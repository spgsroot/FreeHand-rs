//! The MCP commands: list, add and remove servers in the profile, and reach one from a command.
//!
//! Port of `cmd_mcp` in `freehand/cli.py` and `result_text` in `freehand/mcp.py`. A model still
//! has one tool, bash; nothing here adds a server's tools to a model's context. `freehand mcp
//! tools` and `freehand mcp call` are commands for bash, and the hidden `_serve` command is the
//! daemon behind a `"persistent": true` stdio server.
//!
//! Mutations go through [`crate::storage::settings::update`]: the file is read under its lock,
//! only `mcp_servers` changes, and unknown keys survive. A URL is spoken to over HTTP, an opted-in
//! persistent server through its daemon, and everything else as a fresh stdio process. Image and
//! audio parts are saved beside a private temporary directory with an extension derived from the
//! MIME type and a fixed name, so a server cannot choose the path.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use clap::{Args, Subcommand};
use serde_json::{Map, Value};

use super::http::Http;
use super::persistent::{self, DAEMON_IDLE, PersistentClient};
use super::stdio::Stdio;
use super::{Client, Error, describe, servers, text, truthy};
use crate::storage::{self, settings};

/// `freehand mcp`: what is configured, and what a session reaches from bash.
#[derive(Debug, Subcommand)]
pub enum Action {
    /// The servers in config.json.
    List,
    /// Add a server: `add NAME -- COMMAND [ARGS...]` or `add NAME --url URL`.
    Add(Add),
    /// Remove a server.
    Remove {
        /// The server's name.
        #[arg(value_name = "NAME")]
        server: String,
    },
    /// A server's tools; with a tool's name, its description and input schema.
    Tools(Tools),
    /// Call a tool: `call NAME TOOL '{"key": "value"}'` (`-` reads the JSON from stdin).
    Call(Call),
    /// The persistent stdio proxy; PersistentClient starts it, so it is hidden.
    #[command(name = "_serve", hide = true)]
    Serve {
        /// The server's name.
        #[arg(value_name = "NAME")]
        server: String,
    },
}

#[derive(Debug, Args)]
pub struct Add {
    /// The server's name.
    #[arg(value_name = "NAME")]
    pub server: String,
    /// A server reached over HTTP.
    #[arg(long)]
    pub url: Option<String>,
    /// A header for --url; ${VAR} is taken from the environment at each call.
    #[arg(long = "header", value_name = "NAME=VALUE")]
    pub headers: Vec<String>,
    /// A variable for the server's process; ${VAR} is taken from the environment at each call.
    #[arg(long = "env", value_name = "NAME=VALUE")]
    pub env: Vec<String>,
    /// Keep a stdio server running in the background across calls (idle timeout 5 min).
    #[arg(long)]
    pub persistent: bool,
    /// After `--`: the command that starts the server.
    #[arg(value_name = "COMMAND")]
    pub argv: Vec<String>,
}

#[derive(Debug, Args)]
pub struct Tools {
    /// The server's name.
    #[arg(value_name = "NAME")]
    pub server: String,
    /// A tool's name.
    #[arg(value_name = "TOOL")]
    pub tool: Option<String>,
    /// Every tool with its schema, as JSON.
    #[arg(long)]
    pub json: bool,
    /// Seconds to wait for the server (default 120).
    #[arg(long, default_value_t = 120.0, value_name = "SECONDS")]
    pub timeout: f64,
}

#[derive(Debug, Args)]
pub struct Call {
    /// The server's name.
    #[arg(value_name = "NAME")]
    pub server: String,
    /// The tool's name.
    #[arg(value_name = "TOOL")]
    pub tool: String,
    /// A JSON object of arguments, or `-` to read it from stdin.
    #[arg(value_name = "ARGUMENTS", default_value = "{}")]
    pub arguments: String,
    /// Seconds to wait for the server (default 120).
    #[arg(long, default_value_t = 120.0, value_name = "SECONDS")]
    pub timeout: f64,
}

/// Run one command and return the process exit code: 0 for success, 1 for a server or its answer,
/// 2 for the command line or settings.
pub fn run(action: Option<Action>, mut out: impl Write, mut err: impl Write) -> u8 {
    match execute(action, &mut out) {
        Ok(code) => code,
        Err(failure) => {
            let _ = writeln!(err, "{}", failure.message);
            failure.code
        }
    }
}

fn execute(action: Option<Action>, out: &mut impl Write) -> Result<u8, Failure> {
    let home = storage::home().map_err(|error| Failure::new(1, error.to_string()))?;
    let settings = settings::read(&home).map_err(|error| Failure::new(2, error.to_string()))?;
    let raw = raw_servers(&settings);
    let known = servers(&settings);
    match action.unwrap_or(Action::List) {
        Action::List => list(&known, out).map(|()| 0),
        Action::Add(add) => add_server(&home, add, out),
        Action::Remove { server } => remove(&home, &raw, &server, out),
        Action::Tools(tools) => list_tools(&known, tools, out),
        Action::Call(call) => call_tool(&known, call, out),
        Action::Serve { server } => serve(&known, &server).map(|()| 0),
    }
}

fn list(known: &Map<String, Value>, out: &mut impl Write) -> Result<(), Failure> {
    for (name, spec) in known {
        let Some(spec) = spec.as_object() else {
            continue;
        };
        let tag = if truthy(spec.get("persistent")) {
            " (persistent)"
        } else {
            ""
        };
        writeln!(out, "{name}  {}{tag}", describe(spec)).map_err(Failure::write)?;
    }
    if known.is_empty() {
        writeln!(
            out,
            "No MCP servers. Add one with `freehand mcp add NAME -- COMMAND [ARGS...]` or \
             `freehand mcp add NAME --url URL`."
        )
        .map_err(Failure::write)?;
    }
    Ok(())
}

fn add_server(home: &Path, add: Add, out: &mut impl Write) -> Result<u8, Failure> {
    let environment = pairs(&add.env)?;
    let headers = pairs(&add.headers)?;
    if !valid_name(&add.server) {
        return Err(Failure::new(
            2,
            "A server's name is letters, digits, `_`, `.` and `-`.",
        ));
    }
    let url = add.url.as_deref().filter(|url| !url.is_empty());
    if url.is_some() == !add.argv.is_empty() {
        return Err(Failure::new(
            2,
            "Give either --url URL or, after `--`, the command that starts the server.",
        ));
    }
    let spec = if let Some(url) = url {
        let mut spec = Map::new();
        spec.insert("url".to_owned(), Value::String(url.to_owned()));
        if !headers.is_empty() {
            spec.insert("headers".to_owned(), Value::Object(headers));
        }
        spec
    } else {
        let mut spec = Map::new();
        spec.insert("command".to_owned(), Value::String(add.argv[0].clone()));
        spec.insert(
            "args".to_owned(),
            Value::Array(add.argv[1..].iter().cloned().map(Value::String).collect()),
        );
        if !environment.is_empty() {
            spec.insert("env".to_owned(), Value::Object(environment));
        }
        if add.persistent {
            spec.insert("persistent".to_owned(), Value::Bool(true));
        }
        spec
    };
    let name = add.server.clone();
    let saved = spec.clone();
    settings::update(home, |settings| {
        let mut raw = raw_servers(settings);
        raw.insert(name.clone(), Value::Object(saved.clone()));
        settings.insert("mcp_servers".to_owned(), Value::Object(raw));
        Ok(())
    })
    .map_err(|error| Failure::new(1, error.to_string()))?;
    writeln!(
        out,
        "Added {}: {}\nNew sessions are told about it; `freehand mcp tools {}` checks that it answers.",
        add.server,
        describe(&spec),
        add.server
    )
    .map_err(Failure::write)?;
    Ok(0)
}

fn remove(
    home: &Path,
    raw: &Map<String, Value>,
    server: &str,
    out: &mut impl Write,
) -> Result<u8, Failure> {
    if !raw.contains_key(server) {
        return Err(Failure::new(
            1,
            format!("No MCP server is called {}.", repr(server)),
        ));
    }
    settings::update(home, |settings| {
        let mut raw = raw_servers(settings);
        // shift_remove keeps the order of the servers that stay, like a Python dict.
        raw.shift_remove(server);
        settings.insert("mcp_servers".to_owned(), Value::Object(raw));
        Ok(())
    })
    .map_err(|error| Failure::new(1, error.to_string()))?;
    writeln!(out, "Removed {server}.").map_err(Failure::write)?;
    Ok(0)
}

fn list_tools(
    known: &Map<String, Value>,
    tools: Tools,
    out: &mut impl Write,
) -> Result<u8, Failure> {
    let spec = spec_for(known, &tools.server)?;
    let timeout = timeout(tools.timeout, &tools.server)?;
    let mut client = open(&tools.server, spec, timeout)
        .map_err(|error| Failure::server(&tools.server, error))?;
    let found = client
        .tools()
        .map_err(|error| Failure::server(&tools.server, error))?;
    if tools.json {
        let found = Value::Array(found.into_iter().map(Value::Object).collect());
        writeln!(out, "{}", python_json(&found, Some(" "))).map_err(Failure::write)?;
    } else if let Some(wanted) = tools.tool {
        let found_tool = found
            .iter()
            .find(|tool| tool.get("name").and_then(Value::as_str) == Some(wanted.as_str()));
        let Some(tool) = found_tool else {
            return Err(Failure::new(
                1,
                format!(
                    "{} has no tool {}; it has: {}.",
                    tools.server,
                    repr(&wanted),
                    tool_names(&found).join(", ")
                ),
            ));
        };
        let name = tool.get("name").map(text).unwrap_or_default();
        let description = stripped(tool.get("description"));
        let schema = tool
            .get("inputSchema")
            .filter(|value| truthy(Some(value)))
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        writeln!(
            out,
            "{name}\n{description}\n\nInput schema:\n{}",
            python_json(&schema, Some(" "))
        )
        .map_err(Failure::write)?;
    } else {
        for tool in &found {
            let name = tool.get("name").map(text).unwrap_or_default();
            let description = stripped(tool.get("description"));
            let first: String = first_line(&description).chars().take(160).collect();
            writeln!(out, "{name}  {first}").map_err(Failure::write)?;
        }
        if found.is_empty() {
            writeln!(out, "{} offers no tools.", tools.server).map_err(Failure::write)?;
        }
    }
    Ok(0)
}

fn call_tool(known: &Map<String, Value>, call: Call, out: &mut impl Write) -> Result<u8, Failure> {
    let spec = spec_for(known, &call.server)?;
    let timeout = timeout(call.timeout, &call.server)?;
    let text = if call.arguments == "-" {
        let mut stdin = String::new();
        io::stdin()
            .read_to_string(&mut stdin)
            .map_err(|error| Failure::new(1, error.to_string()))?;
        stdin
    } else {
        call.arguments.clone()
    };
    let text = if text.is_empty() {
        "{}".to_owned()
    } else {
        text
    };
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| Failure::new(2, format!("The arguments are not valid JSON ({error}).")))?;
    let Value::Object(arguments) = value else {
        return Err(Failure::new(
            2,
            "The arguments must be a JSON object, e.g. '{\"path\": \"README.md\"}'.",
        ));
    };
    let mut client =
        open(&call.server, spec, timeout).map_err(|error| Failure::server(&call.server, error))?;
    let result = client
        .call(&call.tool, &arguments)
        .map_err(|error| Failure::server(&call.server, error))?;
    writeln!(out, "{}", result_text(&result, None)).map_err(Failure::write)?;
    Ok(if truthy(result.get("isError")) { 1 } else { 0 })
}

fn serve(known: &Map<String, Value>, server: &str) -> Result<(), Failure> {
    let spec = spec_for(known, server)?;
    persistent::serve(server, spec, DAEMON_IDLE).map_err(|error| Failure::server(server, error))
}

/// The server a command names, or the error Python prints for an unknown one.
fn spec_for<'a>(
    known: &'a Map<String, Value>,
    server: &str,
) -> Result<&'a Map<String, Value>, Failure> {
    if let Some(spec) = known.get(server).and_then(Value::as_object) {
        return Ok(spec);
    }
    let message = if known.is_empty() {
        format!(
            "No MCP server is called {}; none is set up (`freehand mcp add`).",
            repr(server)
        )
    } else {
        let names = known.keys().map(String::as_str).collect::<Vec<_>>();
        format!(
            "No MCP server is called {}; there are: {}.",
            repr(server),
            names.join(", ")
        )
    };
    Err(Failure::new(2, message))
}

/// A URL first, an opted-in persistent stdio server second, a fresh stdio process last. This is
/// Python's `open_client` together with `Client`'s own HTTP/stdio choice.
pub(crate) fn open(
    name: &str,
    spec: &Map<String, Value>,
    timeout: Duration,
) -> Result<Session, Error> {
    if truthy(spec.get("url")) {
        return Client::connect(Http::new(spec, timeout)?, timeout).map(Session::Http);
    }
    if truthy(spec.get("persistent")) {
        return PersistentClient::connect(name, spec, timeout).map(Session::Persistent);
    }
    Client::spawn(spec, timeout).map(Session::Stdio)
}

/// One connected server behind the same two calls, whichever transport it uses.
pub(crate) enum Session {
    Http(Client<Http>),
    Persistent(PersistentClient),
    Stdio(Client<Stdio>),
}

impl Session {
    pub(crate) fn tools(&mut self) -> Result<Vec<Map<String, Value>>, Error> {
        match self {
            Self::Http(client) => client.tools(),
            Self::Persistent(client) => client.tools(),
            Self::Stdio(client) => client.tools(),
        }
    }

    fn call(
        &mut self,
        tool: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Map<String, Value>, Error> {
        match self {
            Self::Http(client) => client.call(tool, arguments),
            Self::Persistent(client) => client.call(tool, arguments),
            Self::Stdio(client) => client.call(tool, arguments),
        }
    }
}

/// A tool's result as text, ported from `result_text`: text parts as they are, an image or audio
/// part saved to a file whose path is returned, and anything else as its JSON.
///
/// *save_dir* is where attachments go; without it a new private directory is made. The file name
/// is fixed by the part's kind and position, and the extension is taken from the MIME subtype only
/// when it is 1-10 lowercase letters or digits, so a server cannot write outside the directory.
pub fn result_text(result: &Map<String, Value>, save_dir: Option<&Path>) -> String {
    let mut out: Vec<String> = Vec::new();
    let parts = result
        .get("content")
        .filter(|value| truthy(Some(value)))
        .and_then(Value::as_array);
    if let Some(parts) = parts {
        for part in parts {
            let Some(part) = part.as_object() else {
                continue;
            };
            let kind = part.get("type").map(text).unwrap_or_default();
            if kind == "text" {
                out.push(part.get("text").map(text).unwrap_or_default());
            } else if matches!(kind.as_str(), "image" | "audio")
                && part.get("data").is_some_and(|value| truthy(Some(value)))
            {
                let number = out.len() + 1;
                out.push(saved_part(&kind, part, save_dir, number));
            } else if kind == "resource" {
                match part.get("resource").and_then(Value::as_object) {
                    Some(resource) => match resource.get("text").filter(|value| !value.is_null()) {
                        Some(text_value) => out.push(text(text_value)),
                        None => out.push(format!(
                            "[resource {}]",
                            resource
                                .get("uri")
                                .map(text)
                                .unwrap_or_else(|| "None".to_owned())
                        )),
                    },
                    None => out.push(python_json(&Value::Object(part.clone()), None)),
                }
            } else if kind == "resource_link" {
                out.push(format!(
                    "[resource {}]",
                    part.get("uri")
                        .map(text)
                        .unwrap_or_else(|| "None".to_owned())
                ));
            } else {
                out.push(python_json(&Value::Object(part.clone()), None));
            }
        }
    }
    if out.is_empty()
        && let Some(structured) = result
            .get("structuredContent")
            .filter(|value| !value.is_null())
    {
        out.push(python_json(structured, Some(" ")));
    }
    out.join("\n")
}

fn saved_part(
    kind: &str,
    part: &Map<String, Value>,
    save_dir: Option<&Path>,
    number: usize,
) -> String {
    let mime = part
        .get("mimeType")
        .filter(|value| truthy(Some(value)))
        .map(text)
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    let extension = extension(&mime);
    let directory = match save_dir {
        Some(directory) => directory.to_path_buf(),
        None => match private_directory() {
            Ok(directory) => directory,
            Err(error) => return format!("[{kind} ({mime}) could not be saved: {error}]"),
        },
    };
    let path = directory.join(format!("{kind}-{number}.{extension}"));
    let data = part.get("data").map(text).unwrap_or_default();
    let bytes = match decode(&data) {
        Ok(bytes) => bytes,
        Err(error) => return format!("[{kind} ({mime}) could not be saved: {error}]"),
    };
    match storage::write_private(&path, &bytes) {
        Ok(()) => format!("[{kind} ({mime}) saved to {}]", path.display()),
        Err(error) => format!("[{kind} ({mime}) could not be saved: {error}]"),
    }
}

/// The extension Python accepts: the MIME subtype up to `+` or `;`, lowercased, and only when it
/// is 1-10 ASCII lowercase letters or digits. Anything else is `bin`.
fn extension(mime: &str) -> String {
    let subtype = mime.split_once('/').map_or(mime, |(_, subtype)| subtype);
    let raw = subtype.split('+').next().unwrap_or_default();
    let raw = raw
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if !raw.is_empty()
        && raw.chars().count() <= 10
        && raw
            .chars()
            .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
    {
        raw
    } else {
        "bin".to_owned()
    }
}

fn decode(data: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let compact: String = data
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD.decode(compact)
}

/// A new attachment directory that only the owner can read; it outlives this command so the model
/// can read the path the result names.
fn private_directory() -> io::Result<PathBuf> {
    let directory = tempfile::Builder::new().prefix("freehand-mcp-").tempdir()?;
    let path = directory.keep();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

fn raw_servers(settings: &Map<String, Value>) -> Map<String, Value> {
    settings
        .get("mcp_servers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn pairs(items: &[String]) -> Result<Map<String, Value>, Failure> {
    let mut found = Map::new();
    for item in items {
        let Some((name, value)) = item.split_once('=') else {
            return Err(Failure::new(
                2,
                format!("{} is not NAME=VALUE.", repr(item)),
            ));
        };
        found.insert(name.to_owned(), Value::String(value.to_owned()));
    }
    Ok(found)
}

fn valid_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-')
        })
}

fn timeout(seconds: f64, server: &str) -> Result<Duration, Failure> {
    if seconds.is_finite()
        && seconds >= 0.0
        && let Ok(duration) = Duration::try_from_secs_f64(seconds)
    {
        return Ok(duration);
    }
    Err(Failure::new(
        1,
        format!("{server}: the timeout must be a non-negative number of seconds."),
    ))
}

fn tool_names(tools: &[Map<String, Value>]) -> Vec<String> {
    tools
        .iter()
        .map(|tool| tool.get("name").map(text).unwrap_or_default())
        .collect()
}

fn stripped(value: Option<&Value>) -> String {
    match value {
        Some(value) if truthy(Some(value)) => text(value).trim().to_owned(),
        _ => String::new(),
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

/// Python's `repr` for the names and values the command line echoes back.
fn repr(value: &str) -> String {
    let mut out = String::from("'");
    for character in value.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character => out.push(character),
        }
    }
    out.push('\'');
    out
}

/// `json.dumps(value, ensure_ascii=False)`; *indent* is the indent unit, as `indent=1` uses one
/// space. Python's separators are `", "` and `": "` when compact and a newline when indented.
fn python_json(value: &Value, indent: Option<&str>) -> String {
    fn write(out: &mut String, value: &Value, indent: Option<&str>, level: usize) {
        match value {
            Value::Array(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push_str(if indent.is_some() { ",\n" } else { ", " });
                    } else if indent.is_some() {
                        out.push('\n');
                    }
                    if let Some(unit) = indent {
                        push_indent(out, unit, level + 1);
                    }
                    write(out, item, indent, level + 1);
                }
                if let Some(unit) = indent {
                    out.push('\n');
                    push_indent(out, unit, level);
                }
                out.push(']');
            }
            Value::Object(fields) => {
                if fields.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push('{');
                for (index, (key, item)) in fields.iter().enumerate() {
                    if index > 0 {
                        out.push_str(if indent.is_some() { ",\n" } else { ", " });
                    } else if indent.is_some() {
                        out.push('\n');
                    }
                    if let Some(unit) = indent {
                        push_indent(out, unit, level + 1);
                    }
                    out.push_str(
                        &serde_json::to_string(key).expect("a JSON string always serializes"),
                    );
                    out.push_str(": ");
                    write(out, item, indent, level + 1);
                }
                if let Some(unit) = indent {
                    out.push('\n');
                    push_indent(out, unit, level);
                }
                out.push('}');
            }
            Value::String(text) => {
                out.push_str(
                    &serde_json::to_string(text).expect("a JSON string always serializes"),
                );
            }
            other => out.push_str(&other.to_string()),
        }
    }

    fn push_indent(out: &mut String, unit: &str, level: usize) {
        for _ in 0..level {
            out.push_str(unit);
        }
    }

    let mut out = String::new();
    write(&mut out, value, indent, 0);
    out
}

/// A command that cannot finish: its exit code and the one line to print on stderr.
struct Failure {
    code: u8,
    message: String,
}

impl Failure {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn server(name: &str, error: Error) -> Self {
        Self::new(1, format!("{name}: {error}"))
    }

    fn write(error: io::Error) -> Self {
        Self::new(1, error.to_string())
    }
}
