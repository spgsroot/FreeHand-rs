//! The person's MCP configuration and JSON-RPC client over stdio or Streamable HTTP.
//!
//! Only the caller's settings define a server, and nothing here adds a tool to a model's context:
//! a session reaches a server through `freehand mcp` in bash. [`Transport`] separates the connection
//! from the request and response protocol. There is no fallback transport.
//!
//! A server with a `command` is started as a process with the caller's environment plus the
//! spec's expanded `env`, one JSON message per line in and out. Its stderr, and any stray stdout
//! line, stays as a short diagnostic tail with values supplied through `env` redacted.

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use serde_json::{Map, Value, json};

pub mod cli;
pub mod http;
pub mod persistent;
pub mod stdio;

use stdio::Stdio;

/// The protocol version asked for in `initialize`.
pub const PROTOCOL: &str = "2025-06-18";

/// Python's `TIMEOUT_S`: how long any one answer may take.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// Python stops after this many `tools/list` pages; no real server has this many.
const MAX_TOOL_PAGES: usize = 50;

/// What went wrong with a server, in words for whoever ran the command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl Error {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// `${NAME}` from the environment; a name that is not set becomes nothing. The environment is
/// read at every call, so no secret has to be in `config.json`.
pub fn expand(value: &Value) -> String {
    let text = text(value);
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    loop {
        let Some(offset) = text[index..].find("${") else {
            out.push_str(&text[index..]);
            break;
        };
        let start = index + offset;
        out.push_str(&text[index..start]);
        let name_start = start + 2;
        let named = bytes
            .get(name_start)
            .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_');
        let mut name_end = name_start + usize::from(named);
        while named
            && bytes
                .get(name_end)
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            name_end += 1;
        }
        if named && bytes.get(name_end) == Some(&b'}') {
            out.push_str(&std::env::var(&text[name_start..name_end]).unwrap_or_default());
            index = name_end + 1;
        } else {
            out.push('$');
            index = start + 1;
        }
    }
    out
}

/// `mcp_servers` entries that can start a server: an object with a non-empty `command` or `url`.
pub fn servers(settings: &Map<String, Value>) -> Map<String, Value> {
    settings
        .get("mcp_servers")
        .and_then(Value::as_object)
        .map(|found| {
            found
                .iter()
                .filter(|(_, spec)| {
                    spec.as_object()
                        .is_some_and(|spec| truthy(spec.get("command")) || truthy(spec.get("url")))
                })
                .map(|(name, spec)| (name.clone(), spec.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// How a server is shown: its URL, or the command and arguments that start it.
pub fn describe(spec: &Map<String, Value>) -> String {
    if truthy(spec.get("url")) {
        return spec.get("url").map(text).unwrap_or_default();
    }
    let mut parts = vec![spec.get("command").map(text).unwrap_or_default()];
    if let Some(Value::Array(args)) = spec.get("args") {
        parts.extend(args.iter().map(text));
    }
    parts.join(" ")
}

/// What [`Client`] needs from a transport. The HTTP and daemon ports implement the same surface.
pub trait Transport {
    fn send(&mut self, message: &Value) -> Result<(), Error>;
    fn receive(&mut self, timeout: Duration) -> Result<Value, Error>;
    fn close(&mut self);
}

/// One MCP server, from `initialize` to the last call. Owns its transport; dropping the client
/// closes it, the stdio process included.
pub struct Client<T: Transport> {
    timeout: Duration,
    next_id: u64,
    transport: T,
}

impl Client<Stdio> {
    /// Start the server *spec* names and complete the MCP handshake.
    pub fn spawn(spec: &Map<String, Value>, timeout: Duration) -> Result<Self, Error> {
        Self::connect(Stdio::spawn(spec)?, timeout)
    }
}

impl<T: Transport> Client<T> {
    /// Complete the MCP handshake over an already connected transport.
    pub fn connect(transport: T, timeout: Duration) -> Result<Self, Error> {
        let mut client = Self {
            timeout,
            next_id: 0,
            transport,
        };
        if let Err(error) = client.initialize() {
            client.transport.close();
            return Err(error);
        }
        Ok(client)
    }

    fn initialize(&mut self) -> Result<(), Error> {
        let params = json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": {"name": "freehand", "version": env!("CARGO_PKG_VERSION")},
        });
        self.request("initialize", params.as_object())?;
        self.transport
            .send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
    }

    /// One JSON-RPC request. The server's notifications and replies to other ids are passed over;
    /// the server's own requests are answered with `ping` or "not supported".
    pub fn request(
        &mut self,
        method: &str,
        params: Option<&Map<String, Value>>,
    ) -> Result<Map<String, Value>, Error> {
        self.next_id += 1;
        let wanted = self.next_id;
        let mut message = Map::new();
        message.insert("jsonrpc".to_owned(), Value::from("2.0"));
        message.insert("id".to_owned(), Value::from(wanted));
        message.insert("method".to_owned(), Value::from(method));
        if let Some(params) = params.filter(|params| !params.is_empty()) {
            message.insert("params".to_owned(), Value::Object(params.clone()));
        }
        self.transport.send(&Value::Object(message))?;
        loop {
            let message = self.transport.receive(self.timeout)?;
            let Some(object) = message.as_object() else {
                continue;
            };
            if object.contains_key("method") {
                if let Some(id) = object.get("id") {
                    let reply = if object.get("method").and_then(Value::as_str) == Some("ping") {
                        json!({"jsonrpc": "2.0", "id": id, "result": {}})
                    } else {
                        json!({"jsonrpc": "2.0", "id": id, "error": {
                            "code": -32601, "message": "not supported by this client"}})
                    };
                    self.transport.send(&reply)?;
                }
                continue;
            }
            if object.get("id") != Some(&Value::from(wanted)) {
                continue;
            }
            if truthy(object.get("error")) {
                let error = object.get("error").expect("checked above");
                return Err(Error::new(error_text(error)));
            }
            return Ok(object
                .get("result")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default());
        }
    }

    /// Every tool on the server, following `nextCursor` for at most [`MAX_TOOL_PAGES`] pages.
    /// A non-string or repeated cursor and an unfinished page limit are errors, never a truncated list.
    pub fn tools(&mut self) -> Result<Vec<Map<String, Value>>, Error> {
        let mut found = Vec::new();
        let mut cursor: Option<String> = None;
        let mut cursors = HashSet::new();
        for _ in 0..MAX_TOOL_PAGES {
            let page = match &cursor {
                Some(cursor) => {
                    let mut params = Map::new();
                    params.insert("cursor".to_owned(), Value::String(cursor.clone()));
                    self.request("tools/list", Some(&params))?
                }
                None => self.request("tools/list", None)?,
            };
            if let Some(tools) = page.get("tools").and_then(Value::as_array) {
                found.extend(
                    tools
                        .iter()
                        .filter_map(Value::as_object)
                        .filter(|tool| truthy(tool.get("name")))
                        .cloned(),
                );
            }
            let next = page.get("nextCursor");
            if !truthy(next) {
                return Ok(found);
            }
            let Some(next) = next.and_then(Value::as_str) else {
                return Err(Error::new(
                    "the server returned an invalid or repeated tools/list cursor",
                ));
            };
            if !cursors.insert(next.to_owned()) {
                return Err(Error::new(
                    "the server returned an invalid or repeated tools/list cursor",
                ));
            }
            cursor = Some(next.to_owned());
        }
        Err(Error::new(
            "the server's tool list exceeded 50 pages; the list is incomplete",
        ))
    }

    /// Call one tool with a JSON object of arguments.
    pub fn call(
        &mut self,
        tool: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Map<String, Value>, Error> {
        let mut params = Map::new();
        params.insert("name".to_owned(), Value::from(tool));
        params.insert("arguments".to_owned(), Value::Object(arguments.clone()));
        self.request("tools/call", Some(&params))
    }
}

impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        self.transport.close();
    }
}

/// Python truthiness for a JSON value, used for the `command`/`url`/`error` checks.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
    }
}

/// `str(value)` for the strings a spec holds: a JSON string as-is, a scalar as Python prints it.
fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".to_owned(),
        Value::Bool(flag) => if *flag { "True" } else { "False" }.to_owned(),
        other => other.to_string(),
    }
}

/// A JSON-RPC error's text: its `message`, or the whole error when it has none.
fn error_text(error: &Value) -> String {
    if let Some(message) = error
        .as_object()
        .and_then(|error| error.get("message"))
        .filter(|message| !message.is_null())
    {
        return text(message);
    }
    match error {
        Value::String(message) => message.clone(),
        other => other.to_string(),
    }
}
