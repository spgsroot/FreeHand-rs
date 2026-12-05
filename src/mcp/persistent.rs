//! The persistent stdio daemon: one server process kept alive behind a Unix socket, ported from
//! `PersistentClient`, `_socket_path`, `_sock_call` and `serve_daemon` in `freehand/mcp.py`.
//!
//! A server spec with `"persistent": true` is reached through a socket under `<profile>/mcp/`.
//! The socket name carries a hash of the command, arguments, working directory and expanded
//! environment, so changing any of them starts a new server instead of speaking to the old one.
//! The directory is 0700 and the socket 0600: only the owner can connect, which is the same-user
//! scope the daemon offers.
//!
//! The daemon reads one JSON request per connection (`{"op": "ping" | "tools" | "call" |
//! "stop"}`), answers one JSON line, and keeps a single [`Client`] alive so server state lasts
//! between commands. It exits after [`DAEMON_IDLE`] without a connection and removes its socket.
//! Tools and calls are serialized through that one client; a connection is closed on a timeout,
//! a malformed request, or a server error without taking the daemon down.
//!
//! The client pings the socket, starts the daemon with [`Launch`] when nothing answers, and waits
//! for it. Startup is serialized with a lock file so concurrent commands start one daemon, not
//! several. The default launch is this executable with the hidden `mcp _serve <server>` command,
//! the caller's working directory and profile; tests inject another command through
//! [`PersistentClient::connect_with`].
//!
//! This module does not add tools to a model's context, does not render results and does not
//! speak HTTP: the CLI owns which servers are persistent and what is done with an answer.

use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio as Process};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::stdio::Stdio;
use super::{Client, DEFAULT_TIMEOUT, Error, text, truthy};

/// How long a daemon with no connection stays up, Python's `DAEMON_IDLE_S`.
pub const DAEMON_IDLE: Duration = Duration::from_secs(300);

/// How long [`PersistentClient`] waits for a spawned daemon to answer.
const START_LIMIT: Duration = Duration::from_secs(15);
/// How long one control request (`ping`, `tools`, `call`) may take.
const PING_TIMEOUT: Duration = Duration::from_secs(2);
const START_POLL: Duration = Duration::from_millis(50);
const ACCEPT_POLL: Duration = Duration::from_millis(50);
const READ_CHUNK: usize = 65_536;
/// Unix socket paths are limited (~104 bytes on macOS); longer profiles fall back to the temp dir.
const SOCKET_PATH_LIMIT: usize = 96;

/// Run as the daemon: keep one stdio MCP server alive behind its socket until *idle* passes with
/// no connection, then close the server and remove the socket.
///
/// The CLI's hidden `mcp _serve <server>` wires this to a server from the profile.
pub fn serve(name: &str, spec: &Map<String, Value>, idle: Duration) -> Result<(), Error> {
    let home = crate::storage::home()
        .map_err(|error| Error::new(format!("could not find the profile ({error})")))?;
    serve_in(&home, name, spec, idle)
}

/// [`serve`] with an explicit profile root, for tests that must not read the caller's profile.
#[doc(hidden)]
pub fn serve_in(
    home: &Path,
    name: &str,
    spec: &Map<String, Value>,
    idle: Duration,
) -> Result<(), Error> {
    let socket = socket_path_in(home, name, spec)?;
    let bind_lock = open_lock(&socket, "bind")?;
    match bind_lock.try_lock() {
        Ok(()) => {}
        // Another daemon already serves this spec; it owns the socket and the server process.
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(error)) => {
            return Err(Error::new(format!(
                "could not lock the persistent MCP socket ({error})"
            )));
        }
    }
    // Declared after the lock so this unlink happens before the lock is released: a replacement
    // daemon cannot bind the path between the two.
    let _published = Published(socket.clone());
    remove_if_exists(&socket)?;
    let listener = bind_private(&socket)?;
    listener.set_nonblocking(true).map_err(|error| {
        Error::new(format!(
            "could not poll the persistent MCP socket ({error})"
        ))
    })?;
    let mut client = Client::connect(Stdio::spawn(spec)?, DEFAULT_TIMEOUT)?;
    let mut last_active = Instant::now();
    loop {
        if last_active.elapsed() >= idle {
            break;
        }
        match listener.accept() {
            Ok((connection, _)) => {
                if handle(connection, &mut client) == Control::Stop {
                    break;
                }
                last_active = Instant::now();
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return Err(Error::new(format!(
                    "the persistent MCP socket stopped accepting ({error})"
                )));
            }
        }
    }
    Ok(())
}

/// The stable socket path for *name* under the caller's profile.
pub fn socket_path(name: &str, spec: &Map<String, Value>) -> Result<PathBuf, Error> {
    let home = crate::storage::home()
        .map_err(|error| Error::new(format!("could not find the profile ({error})")))?;
    socket_path_in(&home, name, spec)
}

/// [`socket_path`] with an explicit profile root. Creates the 0700 `mcp` directory.
#[doc(hidden)]
pub fn socket_path_in(
    home: &Path,
    name: &str,
    spec: &Map<String, Value>,
) -> Result<PathBuf, Error> {
    let root = home.join("mcp");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)
        .map_err(|error| {
            Error::new(format!(
                "could not create the MCP directory {} ({error})",
                root.display()
            ))
        })?;
    let signature = config_hash(spec);
    let short: String = name
        .chars()
        .take(20)
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect();
    let path = root.join(format!("{short}-{signature}.sock"));
    if path.as_os_str().as_bytes().len() > SOCKET_PATH_LIMIT {
        return Ok(
            env::temp_dir().join(format!("fh-mcp-{}-{signature}.sock", unsafe {
                libc::getuid()
            })),
        );
    }
    Ok(path)
}

/// How a [`PersistentClient`] starts a daemon when none answers.
///
/// [`Launch::native`] is the production command: this executable, `mcp _serve <server>`, the
/// caller's working directory and profile. Tests pass another program to [`Launch::new`].
#[derive(Clone, Debug)]
pub struct Launch {
    program: PathBuf,
    args: Vec<std::ffi::OsString>,
}

impl Launch {
    /// The hidden command of the same native executable, inheriting the caller's cwd and environment.
    pub fn native(server: &str) -> Result<Self, Error> {
        let program = env::current_exe()
            .map_err(|error| Error::new(format!("could not find this executable ({error})")))?;
        Ok(Self {
            program,
            args: ["mcp", "_serve", server]
                .into_iter()
                .map(std::ffi::OsString::from)
                .collect(),
        })
    }

    pub fn new(
        program: impl Into<PathBuf>,
        args: impl IntoIterator<Item = impl Into<std::ffi::OsString>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .stdin(Process::null())
            .stdout(Process::null())
            .stderr(Process::null());
        // Its own session, like Python's `start_new_session`: it outlives the command that started it.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        command
    }
}

/// Talks to the persistent daemon for one server, starting it on demand. Same surface as
/// [`Client`]: [`Self::tools`] and [`Self::call`].
pub struct PersistentClient {
    socket: PathBuf,
    launch: Launch,
    timeout: Duration,
}

impl PersistentClient {
    /// Connect to the daemon for *spec*, starting it from this executable when none answers.
    pub fn connect(
        name: &str,
        spec: &Map<String, Value>,
        timeout: Duration,
    ) -> Result<Self, Error> {
        let home = crate::storage::home()
            .map_err(|error| Error::new(format!("could not find the profile ({error})")))?;
        Self::connect_with(&home, Launch::native(name)?, name, spec, timeout)
    }

    /// [`Self::connect`] with an explicit profile and launch command, for tests.
    #[doc(hidden)]
    pub fn connect_with(
        home: &Path,
        launch: Launch,
        name: &str,
        spec: &Map<String, Value>,
        timeout: Duration,
    ) -> Result<Self, Error> {
        let client = Self {
            socket: socket_path_in(home, name, spec)?,
            launch,
            timeout,
        };
        client.ensure()?;
        Ok(client)
    }

    /// Every tool the daemon's server offers.
    pub fn tools(&self) -> Result<Vec<Map<String, Value>>, Error> {
        let reply = sock_call(&self.socket, &json!({"op": "tools"}), self.timeout)?;
        Ok(reply
            .get("tools")
            .and_then(Value::as_array)
            .map(|tools| tools.iter().filter_map(Value::as_object).cloned().collect())
            .unwrap_or_default())
    }

    /// Call one tool with a JSON object of arguments; a JSON-RPC error is an [`Error`].
    pub fn call(
        &self,
        tool: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Map<String, Value>, Error> {
        let reply = sock_call(
            &self.socket,
            &json!({"op": "call", "tool": tool, "arguments": arguments}),
            self.timeout,
        )?;
        Ok(reply
            .get("result")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default())
    }

    fn ensure(&self) -> Result<(), Error> {
        if self.answers() {
            return Ok(());
        }
        // One command starts the daemon; a concurrent one waits here and then finds it answering.
        let start_lock = open_lock(&self.socket, "start")?;
        loop {
            match start_lock.lock() {
                Ok(()) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    return Err(Error::new(format!(
                        "could not lock the persistent MCP startup ({error})"
                    )));
                }
            }
        }
        if self.answers() {
            return Ok(());
        }
        if !self.socket.exists() || UnixStream::connect(&self.socket).is_err() {
            remove_if_exists(&self.socket)?;
            self.spawn()?;
        }
        let deadline = Instant::now() + START_LIMIT.min(self.timeout);
        loop {
            if self.answers() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Error::new("the persistent server did not start in time"));
            }
            thread::sleep(START_POLL);
        }
    }

    fn answers(&self) -> bool {
        sock_call(&self.socket, &json!({"op": "ping"}), PING_TIMEOUT).is_ok()
    }

    fn spawn(&self) -> Result<(), Error> {
        self.launch.command().spawn().map(|_| ()).map_err(|error| {
            Error::new(format!(
                "could not start the persistent MCP daemon ({error})"
            ))
        })
    }
}

/// What one request asked the daemon loop to do after answering.
#[derive(PartialEq, Eq)]
enum Control {
    Continue,
    Stop,
}

fn handle(mut connection: UnixStream, client: &mut Client<Stdio>) -> Control {
    let _ = connection.set_read_timeout(Some(DEFAULT_TIMEOUT));
    let _ = connection.set_write_timeout(Some(DEFAULT_TIMEOUT));
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK];
    while !buffer.ends_with(b"\n") {
        match connection.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            // A client that went away is its own problem; the daemon and its server stay up.
            Err(_) => return Control::Continue,
        }
    }
    let (reply, control) = match serde_json::from_slice::<Value>(&buffer) {
        Ok(Value::Object(request)) => dispatch(&request, client),
        Ok(_) => (
            json!({"error": "the persistent MCP request is not a JSON object"}),
            Control::Continue,
        ),
        Err(error) => (json!({"error": error.to_string()}), Control::Continue),
    };
    let mut line = serde_json::to_string(&reply).expect("a JSON reply always serializes");
    line.push('\n');
    let _ = connection.write_all(line.as_bytes());
    let _ = connection.shutdown(Shutdown::Write);
    control
}

fn dispatch(request: &Map<String, Value>, client: &mut Client<Stdio>) -> (Value, Control) {
    match request.get("op").and_then(Value::as_str) {
        Some("ping") => (json!({"ok": true}), Control::Continue),
        Some("tools") => match client.tools() {
            Ok(tools) => (json!({"tools": tools}), Control::Continue),
            Err(error) => (json!({"error": error.to_string()}), Control::Continue),
        },
        Some("call") => {
            let tool = request
                .get("tool")
                .filter(|value| truthy(Some(value)))
                .map(text)
                .unwrap_or_default();
            let arguments = match request.get("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(arguments)) => arguments.clone(),
                Some(value) if !truthy(Some(value)) => Map::new(),
                Some(_) => {
                    return (
                        json!({"error": "the call arguments are not a JSON object"}),
                        Control::Continue,
                    );
                }
            };
            match client.call(&tool, &arguments) {
                Ok(result) => (json!({"result": result}), Control::Continue),
                Err(error) => (json!({"error": error.to_string()}), Control::Continue),
            }
        }
        Some("stop") => (json!({"ok": true}), Control::Stop),
        _ => (
            json!({"error": format!("unknown op {}", value_repr(request.get("op")))}),
            Control::Continue,
        ),
    }
}

/// One control request: connect, write one JSON line, half-close, and read the answer to EOF.
fn sock_call(
    socket: &Path,
    payload: &Value,
    timeout: Duration,
) -> Result<Map<String, Value>, Error> {
    let mut stream = UnixStream::connect(socket).map_err(|error| {
        Error::new(format!(
            "the persistent MCP proxy is not reachable ({error})"
        ))
    })?;
    stream
        .set_read_timeout(Some(timeout))
        .and_then(|()| stream.set_write_timeout(Some(timeout)))
        .map_err(|error| Error::new(format!("could not set the MCP proxy timeout ({error})")))?;
    let mut line = serde_json::to_vec(payload).expect("a JSON value always serializes");
    line.push(b'\n');
    stream
        .write_all(&line)
        .map_err(|error| Error::new(format!("the persistent MCP proxy stopped ({error})")))?;
    stream
        .shutdown(Shutdown::Write)
        .map_err(|error| Error::new(format!("the persistent MCP proxy stopped ({error})")))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|error| match error.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Error::new(format!(
                "the persistent MCP proxy did not answer in {} seconds",
                timeout.as_secs_f64()
            )),
            _ => Error::new(format!("the persistent MCP proxy stopped ({error})")),
        })?;
    let raw = String::from_utf8_lossy(&raw);
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(Error::new(
            "the persistent MCP proxy closed without answering",
        ));
    }
    let reply = serde_json::from_str::<Value>(raw).map_err(|error| {
        Error::new(format!(
            "the persistent MCP proxy answered invalid JSON ({error})"
        ))
    })?;
    let object = reply.as_object().cloned().ok_or_else(|| {
        Error::new("the persistent MCP proxy answered with something other than a JSON object")
    })?;
    if let Some(error) = object.get("error").filter(|value| truthy(Some(value))) {
        return Err(Error::new(text(error)));
    }
    Ok(object)
}

/// Removes the socket on every exit path, including a failed handshake.
struct Published(PathBuf);

impl Drop for Published {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn bind_private(path: &Path) -> Result<UnixListener, Error> {
    // The socket is made 0600 straight after bind. A process-wide umask would avoid that instant,
    // but it also races every other file this process creates; the 0700 directory already keeps
    // other accounts out. The temp-dir fallback is the only path outside that directory.
    let listener = UnixListener::bind(path).map_err(|error| {
        Error::new(format!(
            "could not listen on the persistent MCP socket {} ({error})",
            path.display()
        ))
    })?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|error| {
        Error::new(format!(
            "could not make the persistent MCP socket private ({error})"
        ))
    })?;
    Ok(listener)
}

/// Opens (or creates) a 0600 lock file beside the socket; the returned file is the held lock.
fn open_lock(socket: &Path, extension: &str) -> Result<File, Error> {
    let path = socket.with_extension(extension);
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(&path)
        .map_err(|error| {
            Error::new(format!(
                "could not open the persistent MCP lock {} ({error})",
                path.display()
            ))
        })
}

fn remove_if_exists(path: &Path) -> Result<(), Error> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::new(format!(
            "could not remove the persistent MCP socket {} ({error})",
            path.display()
        ))),
    }
}

/// Python's `hashlib.sha256(json.dumps({...}, sort_keys=True)).hexdigest()[:12]`, byte for byte:
/// sorted keys, `", "` and `": "` separators, and `ensure_ascii` escapes, so a Rust daemon and a
/// Python daemon for the same spec share one socket.
fn config_hash(spec: &Map<String, Value>) -> String {
    let mut fields = Map::new();
    fields.insert(
        "command".to_owned(),
        spec.get("command").cloned().unwrap_or(Value::Null),
    );
    fields.insert(
        "args".to_owned(),
        spec.get("args")
            .filter(|value| truthy(Some(value)))
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    );
    fields.insert(
        "cwd".to_owned(),
        spec.get("cwd").cloned().unwrap_or(Value::Null),
    );
    let environment: BTreeMap<String, Value> = spec
        .get("env")
        .and_then(Value::as_object)
        .map(|environment| {
            environment
                .iter()
                .map(|(key, value)| (key.clone(), Value::String(super::expand(value))))
                .collect()
        })
        .unwrap_or_default();
    fields.insert(
        "env".to_owned(),
        Value::Object(environment.into_iter().collect()),
    );
    let mut canonical = String::new();
    write_canonical(&mut canonical, &Value::Object(fields));
    let digest = Sha256::digest(canonical.as_bytes());
    format!("{digest:x}")[..12].to_owned()
}

fn write_canonical(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => write_canonical_string(out, text),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_canonical(out, item);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            let mut keys: Vec<&String> = fields.keys().collect();
            keys.sort_unstable();
            out.push('{');
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_canonical_string(out, key);
                out.push_str(": ");
                if let Some(value) = fields.get(key.as_str()) {
                    write_canonical(out, value);
                }
            }
            out.push('}');
        }
    }
}

fn write_canonical_string(out: &mut String, value: &str) {
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            character if (character as u32) < 0x20 || (character as u32) > 0x7e => {
                let code = character as u32;
                if code <= 0xffff {
                    let _ = write!(out, "\\u{code:04x}");
                } else {
                    let code = code - 0x10000;
                    let _ = write!(
                        out,
                        "\\u{:04x}\\u{:04x}",
                        0xd800 + (code >> 10),
                        0xdc00 + (code & 0x3ff)
                    );
                }
            }
            character => out.push(character),
        }
    }
    out.push('"');
}

/// Python's `repr` for the values an `op` can hold, used in the unknown-op error.
fn value_repr(value: Option<&Value>) -> String {
    match value {
        None => "None".to_owned(),
        Some(Value::String(value)) => {
            format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
        }
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Bool(false)) => "False".to_owned(),
        Some(other) => text(other),
    }
}

#[cfg(test)]
mod tests {
    use super::{config_hash, write_canonical};
    use serde_json::{Map, Value, json};

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().expect("object").clone()
    }

    #[test]
    fn the_config_hash_matches_python_json_dumps() {
        assert_eq!(
            config_hash(&map(json!({
                "command": "fixture",
                "args": ["persistent"],
                "env": {"A": "1", "B": "two"}
            }))),
            "1f13ddb86eeb"
        );
        assert_eq!(
            config_hash(&map(json!({
                "command": "npx", "args": ["-y", "server"], "cwd": "/tmp/work", "env": {}
            }))),
            "fc29a86a2213"
        );
        assert_eq!(
            config_hash(&map(json!({
                "command": "uñi", "args": ["a b", "c"], "env": {"Z": "é"}
            }))),
            "ad406e8d2c24"
        );
        assert_eq!(
            config_hash(&map(json!({
                "command": "x", "args": [1, true, null], "env": {"N": 3}
            }))),
            "e274431ed28b"
        );
        assert_eq!(
            config_hash(&map(json!({"command": "only"}))),
            "57df677c03c3"
        );
    }

    #[test]
    fn canonical_json_sorts_keys_and_uses_python_spacing() {
        let mut canonical = String::new();
        write_canonical(&mut canonical, &json!({"b": 1, "a": [true, null]}));
        assert_eq!(canonical, r#"{"a": [true, null], "b": 1}"#);
    }
}
