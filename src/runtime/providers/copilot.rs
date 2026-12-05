//! GitHub Copilot through the official runtime's published JSON-RPC protocol.
//!
//! Port of `freehand/copilot_bridge.py` and the transport in `freehand/runtime/copilot.py`, without the
//! Python adapter: the native `copilot-runtime` is started as a child process and driven over stdio with
//! `Content-Length`-framed JSON-RPC 2.0, the protocol spoken by the official SDKs
//! (`github/copilot-sdk` v2.0.6, protocol version 4). No Copilot inference endpoint is called directly and
//! no credential is read: the runtime owns sign-in, its credential store and managed policy.
//!
//! One turn creates a disposable session with Freehand's prompt and declaration-only tools, imports the
//! editable transcript, sends exactly one `session.sendMessages` request with `maxToolTurns: 1`, maps the
//! reply/tool/usage events back, then aborts and deletes the session. Managed settings fail closed, and a
//! policy change during the turn releases no tool calls. Cancellation aborts the session.
//!
//! The shared turn loop and the CLI/web readiness boundaries call this module; the runtime process itself is the
//! official one, never a Python adapter.

use std::collections::VecDeque;
use std::collections::hash_map::RandomState;
use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::hash::BuildHasher;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::runtime::Cancel;
use crate::storage::{self, write_private};

/// The protocol version the pinned official SDK speaks (`_sdk_protocol_version.py`, v2.0.6).
pub const PROTOCOL_VERSION: i64 = 4;
/// How long one model turn may wait without a runtime event; the timer restarts on every event.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);
/// Actionable text for a missing runtime. The CLI decides where to print it.
pub const INSTALL: &str =
    "Install the official GitHub Copilot runtime and set COPILOT_CLI_PATH; see docs/copilot.md.";

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);
const MAX_FRAME: usize = 256 * 1024 * 1024;
const OFFICIAL_API_BASE: &str = "https://api.githubcopilot.com";
const MANAGED_POLICY: &str = "This Copilot connection has managed settings or unresolved policy. \
Freehand's external tool loop cannot enforce those controls; use an approved Copilot client instead.";

/// Why a Copilot operation produced no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The runtime or the adapter rejected the operation; `status` is the HTTP-like provider status.
    Message { status: i32, message: String },
    /// The caller's [`Cancel`] ended the turn after its session was aborted.
    Cancelled,
}

impl Error {
    fn message(status: i32, message: impl Into<String>) -> Self {
        Self::Message {
            status,
            message: message.into(),
        }
    }

    pub fn status(&self) -> i32 {
        match self {
            Self::Message { status, .. } => *status,
            Self::Cancelled => 499,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    fn timeout() -> Self {
        Self::message(408, "Copilot timed out; retry or check your connection.")
    }

    fn stopped() -> Self {
        Self::message(
            400,
            format!("The Copilot runtime stopped. Check its installation. {INSTALL}"),
        )
    }

    fn install() -> Self {
        Self::message(400, INSTALL)
    }

    fn refused_rpc() -> Self {
        Self::message(
            400,
            "The Copilot runtime could not complete this operation. Check its installation, sign-in, \
model access and network; see docs/copilot.md.",
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message { message, .. } => formatter.write_str(message),
            Self::Cancelled => formatter.write_str("cancelled"),
        }
    }
}

impl std::error::Error for Error {}

/// One declaration-only tool the runtime may ask the model to call.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// One provider call: Freehand's prompt, the editable transcript and the tool declarations.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub model: String,
    pub prompt: String,
    pub items: Vec<Value>,
    pub tools: Vec<Tool>,
    /// Sent only to a model whose Copilot capabilities allow reasoning effort.
    pub effort: Option<String>,
}

/// The editable transcript as the runtime's history-import events. The input is left untouched.
pub fn history(items: &[Value]) -> Result<Vec<Value>, Error> {
    let mut events = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            return Err(unsupported_role());
        };
        let role = object.get("role").and_then(Value::as_str).unwrap_or("");
        let (content, attachments) = content(object.get("content"))?;
        match role {
            "user" => events.push(json!({
                "type": "user.message",
                "data": {"content": content, "attachments": attachments},
            })),
            "assistant" => {
                let mut calls = Vec::new();
                if let Some(Value::Array(requests)) = object.get("tool_calls") {
                    for request in requests {
                        calls.push(tool_request(request)?);
                    }
                }
                events.push(json!({
                    "type": "assistant.message",
                    "data": {
                        "messageId": format!("freehand-{index}"),
                        "content": content,
                        "toolRequests": calls,
                    },
                }));
                for call in &calls {
                    events.push(json!({
                        "type": "tool.execution_start",
                        "data": {
                            "toolCallId": call["toolCallId"],
                            "toolName": call["name"],
                            "arguments": call["arguments"],
                        },
                    }));
                }
            }
            "tool" => {
                let call_id = object
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        Error::message(400, "Unsupported Copilot transcript tool result.")
                    })?;
                events.push(json!({
                    "type": "tool.execution_complete",
                    "data": {"toolCallId": call_id, "success": true, "result": {"content": content}},
                }));
            }
            _ => return Err(unsupported_role()),
        }
    }
    Ok(events)
}

fn unsupported_role() -> Error {
    Error::message(
        400,
        "Unsupported Copilot transcript role; expected user, assistant or tool.",
    )
}

fn tool_request(request: &Value) -> Result<Value, Error> {
    let call_error = || Error::message(400, "Unsupported Copilot transcript tool call.");
    let request = request.as_object().ok_or_else(call_error)?;
    let id = request
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(call_error)?;
    let function = request
        .get("function")
        .and_then(Value::as_object)
        .ok_or_else(call_error)?;
    let name = function
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(call_error)?;
    let raw = function
        .get("arguments")
        .and_then(Value::as_str)
        .unwrap_or("{}");
    let arguments = if raw.is_empty() {
        json!({})
    } else {
        serde_json::from_str(raw).map_err(|_| call_error())?
    };
    Ok(json!({"toolCallId": id, "name": name, "arguments": arguments}))
}

/// Text and inline images from one message part list.
fn content(raw: Option<&Value>) -> Result<(String, Vec<Value>), Error> {
    match raw {
        None | Some(Value::Null) => Ok((String::new(), Vec::new())),
        Some(Value::String(text)) => Ok((text.clone(), Vec::new())),
        Some(Value::Array(parts)) => {
            let mut text = String::new();
            let mut attachments = Vec::new();
            for part in parts {
                let Some(part) = part.as_object() else {
                    return Err(unsupported_content());
                };
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        text.push_str(part.get("text").and_then(Value::as_str).unwrap_or(""));
                    }
                    Some("image_url") => {
                        let url = part
                            .get("image_url")
                            .and_then(Value::as_object)
                            .and_then(|image| image.get("url"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let Some((mime, data)) = url
                            .strip_prefix("data:")
                            .and_then(|rest| rest.split_once(";base64,"))
                        else {
                            return Err(Error::message(
                                400,
                                "Copilot image inputs must be inline data URLs, not remote URLs or paths.",
                            ));
                        };
                        attachments.push(json!({
                            "type": "blob",
                            "mimeType": mime,
                            "data": data,
                            "displayName": "image",
                        }));
                    }
                    _ => return Err(unsupported_content()),
                }
            }
            Ok((text, attachments))
        }
        Some(_) => Err(unsupported_content()),
    }
}

fn unsupported_content() -> Error {
    Error::message(
        400,
        "Unsupported Copilot message content; use text or inline images.",
    )
}

/// Managed settings fail closed: missing, empty or unresolved policy is a refusal, as is any key the
/// external tool loop cannot enforce.
pub fn check_policy(snapshot: Option<&Value>) -> Result<(), Error> {
    let Some(Value::Object(data)) = snapshot else {
        return Err(Error::message(403, MANAGED_POLICY));
    };
    if data.is_empty()
        || data
            .get("failClosed")
            .is_none_or(|value| truthy(Some(value)))
        || truthy(data.get("managedKeys"))
        || truthy(data.get("bypassPermissionsDisabled"))
        || truthy(data.get("policyHelperFailure"))
        || truthy(data.get("sandboxEnabledByUndeterminedPolicy"))
    {
        return Err(Error::message(403, MANAGED_POLICY));
    }
    Ok(())
}

/// Routes the legacy provider rejected instead of silently changing the Copilot connection.
pub fn check_routing(config: &Map<String, Value>) -> Result<(), Error> {
    let api_base = config
        .get("api_base")
        .filter(|value| truthy(Some(*value)))
        .map_or_else(|| OFFICIAL_API_BASE.to_owned(), |value| text(Some(value)));
    let auth_ok = match config.get("auth") {
        None | Some(Value::Null) => true,
        Some(Value::String(mode)) => mode == "auto",
        Some(_) => false,
    };
    if truthy(config.get("gateway"))
        || api_base.trim_end_matches('/') != OFFICIAL_API_BASE
        || !auth_ok
        || truthy(config.get("request_extra"))
        || truthy(config.get("max_output_tokens"))
    {
        return Err(Error::message(
            400,
            "Copilot uses the official SDK sign-in; custom endpoints, authentication modes, request_extra \
and max_output_tokens are not supported.",
        ));
    }
    Ok(())
}

/// One session's streamed reply. The turn is complete once a message chunk ends and usage arrived.
pub struct Turn {
    messages: Vec<Value>,
    usage: Option<Value>,
    error: Option<Error>,
    finish: String,
    refusal: bool,
    reasoning: bool,
    active: bool,
    complete: bool,
    done: bool,
}

impl Turn {
    pub fn new() -> Self {
        Self {
            messages: Vec::new(),
            usage: None,
            error: None,
            finish: String::new(),
            refusal: false,
            reasoning: false,
            active: false,
            complete: false,
            done: false,
        }
    }

    pub fn done(&self) -> bool {
        self.done
    }

    /// Apply one session event and emit the Responses-style progress events it carries.
    pub fn event(&mut self, event: &Value, emit: &mut impl FnMut(Value)) {
        let data = event.get("data").and_then(Value::as_object);
        let get = |key: &str| data.and_then(|data| data.get(key));
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        if truthy(event.get("agentId")) || data.is_some_and(|data| truthy(data.get("agentId"))) {
            return;
        }
        if kind == "assistant.turn_start" {
            self.active = true;
        }
        if kind == "session.managed_settings_resolved"
            && let Err(error) = check_policy(event.get("data"))
        {
            self.error = Some(error);
            self.done = true;
        }
        if !self.active && kind != "session.error" {
            return;
        }
        match kind {
            "assistant.message_delta" => emit(json!({
                "event": "response.output_text.delta",
                "data": {"delta": text(get("deltaContent"))},
            })),
            "assistant.reasoning_delta" => {
                if !self.reasoning {
                    emit(json!({"event": "response.reasoning_summary_part.added", "data": {}}));
                    self.reasoning = true;
                }
                emit(json!({
                    "event": "response.reasoning_summary_text.delta",
                    "data": {"delta": text(get("deltaContent"))},
                }));
            }
            "assistant.message" => {
                self.messages
                    .push(Value::Object(data.cloned().unwrap_or_default()));
            }
            "assistant.usage" => {
                self.usage = Some(json!({
                    "input_tokens": or_zero(get("inputTokens")),
                    "output_tokens": or_zero(get("outputTokens")),
                    "input_tokens_details": {
                        "cached_tokens": or_zero(get("cacheReadTokens")),
                        "cache_write_tokens": or_zero(get("cacheWriteTokens")),
                    },
                }));
                self.finish = text(get("finishReason"));
                self.refusal =
                    truthy(get("contentFilterTriggered")) || self.finish == "content_filter";
            }
            "session.error" => {
                // The deliberate one-turn limit is the handoff to Freehand, not a failed model response.
                if text(get("errorType")) == "max_tool_turns" && self.complete {
                    return;
                }
                let status = get("statusCode")
                    .filter(|value| truthy(Some(value)))
                    .and_then(Value::as_i64)
                    .unwrap_or(400)
                    .clamp(0, i64::from(i32::MAX)) as i32;
                // Service exceptions can contain headers, URLs or tokens. Only a fixed explanation crosses.
                self.error = Some(Error::message(
                    status,
                    "Copilot could not complete the request. Check the selected model, subscription, \
organization policies and network.",
                ));
                self.done = true;
            }
            "session.idle" => self.done = true,
            _ => {}
        }
        if !self.messages.is_empty() && self.usage.is_some() {
            let last = self.messages.last().expect("a message was just checked");
            let index = last.get("chunkIndex").and_then(Value::as_i64).unwrap_or(0);
            let count = last.get("chunkCount").and_then(Value::as_i64).unwrap_or(1);
            if index + 1 >= count {
                self.complete = true;
                self.done = true;
            }
        }
    }

    /// The normalized Responses-shaped result, or the error the runtime reported.
    pub fn result(&mut self, model: &str, emit: &mut impl FnMut(Value)) -> Result<Value, Error> {
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        if self.refusal {
            return Ok(json!({
                "output": {},
                "usage": self.usage.clone().unwrap_or_else(empty_object),
                "status": "completed",
                "model": model,
                "refusal": {"type": "content_filter"},
            }));
        }
        if self.messages.is_empty() {
            return Err(Error::message(
                400,
                "Copilot ended the request without an assistant response.",
            ));
        }
        let mut calls = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for message in &self.messages {
            let Some(requests) = message.get("toolRequests").and_then(Value::as_array) else {
                continue;
            };
            for request in requests {
                let Some(id) = request.get("toolCallId").and_then(Value::as_str) else {
                    continue;
                };
                if !seen.insert(id.to_owned()) {
                    continue;
                }
                let name = request.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = request
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(empty_object);
                calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": arguments.to_string()},
                }));
            }
        }
        let reply: String = self
            .messages
            .iter()
            .map(|message| message.get("content").and_then(Value::as_str).unwrap_or(""))
            .collect();
        let mut output = json!({"role": "assistant", "content": reply});
        if !calls.is_empty() {
            output["tool_calls"] = Value::Array(calls);
        }
        if self.reasoning {
            emit(json!({"event": "response.reasoning_summary_part.done", "data": {}}));
        }
        emit(json!({"event": "response.output_item.done", "data": {}}));
        emit(json!({"event": "response.completed", "data": {}}));
        let incomplete = matches!(self.finish.as_str(), "length" | "max_tokens");
        Ok(json!({
            "output": output,
            "usage": self.usage.clone().unwrap_or_else(empty_object),
            "model": model,
            "status": if incomplete { "incomplete" } else { "completed" },
            "incomplete_details": if incomplete {
                json!({"reason": "max_output_tokens"})
            } else {
                Value::Null
            },
        }))
    }
}

impl Default for Turn {
    fn default() -> Self {
        Self::new()
    }
}

/// The official runtime's credential-free display status, kept in `copilot-status.json`.
pub fn cached_status() -> Map<String, Value> {
    storage::home()
        .ok()
        .map(|home| cached_status_at(&home))
        .unwrap_or_default()
}

pub fn cached_status_at(home: &Path) -> Map<String, Value> {
    fs::read(home.join("copilot-status.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

/// Persist only display metadata. Credentials stay in the runtime's credential store.
pub fn remember(status: &Value) {
    if let Ok(home) = storage::home() {
        remember_at(&home, status);
    }
}

pub fn remember_at(home: &Path, status: &Value) {
    let data = json!({
        "authenticated": truthy(status.get("authenticated")),
        "login": text(status.get("login")),
    });
    if let Ok(bytes) = serde_json::to_vec(&data) {
        let _ = write_private(&home.join("copilot-status.json"), &bytes);
    }
}

/// Whether the official runtime can be found; what the legacy `available()` checked.
pub fn available() -> bool {
    runtime_path().is_some()
}

/// A cached sign-in or one of the runtime's supported environment tokens, plus a usable runtime.
pub fn ready() -> bool {
    storage::home().ok().is_some_and(|home| ready_at(&home))
}

/// [`ready`] against a profile's own status file, for routes that serve a profile other than the process one.
pub fn ready_at(home: &Path) -> bool {
    available()
        && (truthy(cached_status_at(home).get("authenticated"))
            || ["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"]
                .iter()
                .any(|key| env::var_os(key).is_some_and(|value| !value.is_empty())))
}

/// The native runtime the official protocol requires, resolved like the SDK does.
pub fn runtime_path() -> Option<PathBuf> {
    resolve_runtime_path(None, &|name| env::var_os(name))
}

fn resolve_runtime_path(
    explicit: Option<&Path>,
    env_get: &dyn Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    if let Some(path) = explicit
        && let Some(found) = bundle(path)
    {
        return Some(found);
    }
    for name in [
        "COPILOT_CLI_PATH",
        "FREEHAND_COPILOT_RUNTIME",
        "COPILOT_CLI_EXTRACT_DIR",
    ] {
        if let Some(path) = env_get(name)
            && let Some(found) = bundle(Path::new(&path))
        {
            return Some(found);
        }
    }
    cached_root(env_get)
        .and_then(|root| fs::read_dir(root.join("cli")).ok())
        .and_then(|entries| {
            let mut versions: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect();
            // shortcut: the newest cached bundle wins instead of the SDK's pinned release; pin a
            // runtime when the port ships one.
            versions.sort();
            versions
                .into_iter()
                .rev()
                .find_map(|version| bundle(&version))
        })
}

/// A runtime package: either its executable or a bundle directory that holds one.
fn bundle(path: &Path) -> Option<PathBuf> {
    if is_runtime(path) {
        return Some(path.to_path_buf());
    }
    let platform = runtime_platform()?;
    let prebuilds = path.join("prebuilds").join(&platform);
    [
        prebuilds.join("copilot-runtime"),
        prebuilds.join("copilot"),
        path.join("copilot-runtime"),
        path.join("copilot"),
    ]
    .into_iter()
    .find(|candidate| is_runtime(candidate))
}

fn is_runtime(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
}

fn runtime_platform() -> Option<String> {
    let os = match env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "win32",
        _ => return None,
    };
    let arch = match env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return None,
    };
    Some(format!("{os}-{arch}"))
}

/// `$COPILOT_CLI_EXTRACT_DIR` or the SDK's per-platform cache root.
fn cached_root(env_get: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(root) = env_get("COPILOT_CLI_EXTRACT_DIR") {
        return Some(PathBuf::from(root));
    }
    let home = env_get("HOME").map(PathBuf::from)?;
    Some(if cfg!(target_os = "macos") {
        home.join("Library").join("Caches").join("copilot-sdk")
    } else {
        env_get("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache"))
            .join("copilot-sdk")
    })
}

/// The provider calls the official runtime's own authentication and model inventory.
pub struct Client {
    runtime: Option<Runtime>,
    path: Option<PathBuf>,
    home: Option<PathBuf>,
    /// Idle time one turn may wait without an event; the runtime resets it per event.
    pub timeout: Duration,
}

impl Client {
    pub fn new() -> Self {
        Self {
            runtime: None,
            path: None,
            home: storage::home().ok(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn with_runtime_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub fn with_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.home = Some(home.into());
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn close(&mut self) {
        self.runtime = None;
    }

    /// `auth.getStatus`, with only the login and authenticated flag crossing.
    pub fn status(&mut self) -> Result<Value, Error> {
        let status = self.auth_status(&Cancel::new())?;
        self.remember_status(&status);
        Ok(status)
    }

    /// The signed-in account and its `slug`/`name` models, as the legacy adapter returned them.
    pub fn models(&mut self) -> Result<Value, Error> {
        let timeout = self.timeout;
        let status = self.auth_status(&Cancel::new())?;
        if !truthy(status.get("authenticated")) {
            return Err(not_signed_in());
        }
        let list = self
            .runtime()?
            .request("models.list", json!({}), timeout, &Cancel::new())?;
        let models: Vec<Value> = list
            .get("models")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .filter_map(|model| {
                        Some(json!({
                            "slug": model.get("id")?.as_str()?,
                            "name": model.get("name").and_then(Value::as_str).unwrap_or(""),
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(json!({"status": status, "models": models}))
    }

    /// Delegate device authorization to the runtime and show only its verification fields.
    pub fn login(&mut self, mut emit: impl FnMut(Value)) -> Result<Value, Error> {
        let timeout = self.timeout;
        let session = session_id();
        let runtime = self.runtime()?;
        if let Err(error) = runtime.request(
            "session.create",
            login_payload(&session),
            timeout,
            &Cancel::new(),
        ) {
            delete(runtime, &session);
            return Err(error);
        }
        if let Err(error) = runtime.request(
            "session.options.update",
            session_patch(&session),
            timeout,
            &Cancel::new(),
        ) {
            delete(runtime, &session);
            return Err(error);
        }
        let outcome = login_flow(runtime, &session, &mut emit, timeout);
        cleanup_login(runtime, &session);
        outcome.inspect(|status| {
            self.remember_status(status);
        })
    }

    /// Sign out the runtime-owned identity; environment and GitHub CLI credentials are untouched.
    pub fn logout(&mut self) -> Result<Value, Error> {
        let timeout = self.timeout;
        self.runtime()?
            .request("account.logoutCurrent", json!({}), timeout, &Cancel::new())?;
        let status = self.auth_status(&Cancel::new())?;
        self.remember_status(&status);
        Ok(status)
    }

    /// One declaration-only turn over the imported editable transcript.
    pub fn call(
        &mut self,
        request: &Request,
        cancel: &Cancel,
        mut emit: impl FnMut(Value),
    ) -> Result<Value, Error> {
        let timeout = self.timeout;
        self.require_auth(cancel)?;
        let effort = if request
            .effort
            .as_deref()
            .is_some_and(|effort| !effort.is_empty())
            && self.supports_reasoning(&request.model, cancel)?
        {
            request.effort.clone()
        } else {
            None
        };
        let session = session_id();
        let runtime = self.runtime()?;
        if let Err(error) = runtime.request(
            "session.create",
            call_payload(&session, request, effort.as_deref()),
            timeout,
            cancel,
        ) {
            delete(runtime, &session);
            return Err(error);
        }
        if let Err(error) = runtime.request(
            "session.options.update",
            session_patch(&session),
            timeout,
            cancel,
        ) {
            delete(runtime, &session);
            return Err(error);
        }
        let outcome = run_turn(runtime, &session, request, cancel, &mut emit, timeout);
        cleanup_call(runtime, &session);
        outcome
    }

    fn runtime(&mut self) -> Result<&mut Runtime, Error> {
        let dead = self
            .runtime
            .as_mut()
            .is_some_and(|runtime| !runtime.is_alive());
        if dead {
            self.runtime = None;
        }
        if self.runtime.is_none() {
            let Some(path) = resolve_runtime_path(self.path.as_deref(), &|name| env::var_os(name))
            else {
                return Err(Error::install());
            };
            let Some(home) = self.home.clone() else {
                return Err(Error::message(400, "Could not find the home directory."));
            };
            fs::create_dir_all(&home).map_err(|_| {
                Error::message(400, "Could not create the Copilot state directory.")
            })?;
            self.runtime = Some(Runtime::spawn(&path, &home)?);
        }
        Ok(self.runtime.as_mut().expect("the runtime was just started"))
    }

    fn remember_status(&self, status: &Value) {
        match &self.home {
            Some(home) => remember_at(home, status),
            None => remember(status),
        }
    }

    fn auth_status(&mut self, cancel: &Cancel) -> Result<Value, Error> {
        let timeout = self.timeout;
        let result = self
            .runtime()?
            .request("auth.getStatus", json!({}), timeout, cancel)?;
        Ok(json!({
            "authenticated": truthy(result.get("isAuthenticated")),
            "login": text(result.get("login")),
        }))
    }

    fn require_auth(&mut self, cancel: &Cancel) -> Result<(), Error> {
        let status = self.auth_status(cancel)?;
        if truthy(status.get("authenticated")) {
            Ok(())
        } else {
            Err(not_signed_in())
        }
    }

    fn supports_reasoning(&mut self, model: &str, cancel: &Cancel) -> Result<bool, Error> {
        let timeout = self.timeout;
        let list = self
            .runtime()?
            .request("models.list", json!({}), timeout, cancel)?;
        Ok(list
            .get("models")
            .and_then(Value::as_array)
            .and_then(|models| {
                models
                    .iter()
                    .find(|candidate| candidate.get("id").and_then(Value::as_str) == Some(model))
            })
            .and_then(|candidate| candidate.get("capabilities"))
            .and_then(|capabilities| capabilities.get("supports"))
            .and_then(|supports| supports.get("reasoningEffort"))
            .is_some_and(|supported| truthy(Some(supported))))
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

fn run_turn(
    runtime: &mut Runtime,
    session: &str,
    request: &Request,
    cancel: &Cancel,
    emit: &mut impl FnMut(Value),
    timeout: Duration,
) -> Result<Value, Error> {
    let policy = runtime.request(
        "session.managedSettings.get",
        json!({"sessionId": session}),
        timeout,
        cancel,
    )?;
    check_policy(Some(&policy))?;
    let events = history(&request.items)?;
    runtime.request(
        "session.history.importConversation",
        json!({"sessionId": session, "events": events}),
        timeout,
        cancel,
    )?;
    // One declaration-only request per Freehand turn; the runtime must not run tools for us.
    runtime.request(
        "session.sendMessages",
        json!({"sessionId": session, "messages": [], "maxToolTurns": 1}),
        timeout,
        cancel,
    )?;
    let mut turn = Turn::new();
    while !turn.done() {
        let event = runtime.next_event(session, timeout, cancel)?;
        turn.event(&event, emit);
    }
    let policy = runtime.request(
        "session.managedSettings.get",
        json!({"sessionId": session}),
        timeout,
        cancel,
    )?;
    // A policy applied after the turn still withholds the tool calls it produced.
    check_policy(Some(&policy))?;
    turn.result(&request.model, emit)
}

fn login_flow(
    runtime: &mut Runtime,
    session: &str,
    emit: &mut impl FnMut(Value),
    timeout: Duration,
) -> Result<Value, Error> {
    let cancel = Cancel::new();
    let begun = runtime.request(
        "session.accounts.login.begin",
        json!({"sessionId": session, "kind": "gitHub", "method": "device-code"}),
        timeout,
        &cancel,
    )?;
    let Some(flow) = begun.get("flowId").and_then(Value::as_str) else {
        return Err(Error::refused_rpc());
    };
    runtime.active_flow = Some(flow.to_owned());
    let mut step = begun.get("step").cloned().unwrap_or_else(empty_object);
    loop {
        let kind = step.get("kind").and_then(Value::as_str).unwrap_or("");
        let completed = step
            .get("result")
            .and_then(|result| result.get("status"))
            .and_then(Value::as_str)
            == Some("completed");
        if kind == "completed" && completed {
            return auth_status_for(runtime, timeout);
        }
        if kind == "device-code" {
            let uri = text(step.get("verificationUri"));
            if uri.trim_end_matches('/') != "https://github.com/login/device" {
                return Err(Error::message(
                    400,
                    "Copilot returned an unexpected GitHub verification address.",
                ));
            }
            emit(json!({
                "login": {"url": uri, "code": text(step.get("userCode"))},
            }));
        } else if kind != "awaiting" {
            if kind == "error" {
                return Err(Error::message(
                    400,
                    "GitHub authorization failed or expired. Run `freehand login copilot` again.",
                ));
            }
            return Err(Error::message(
                403,
                "Copilot login requires an account or secure-storage decision. Check your system keychain, \
or use a supported environment token; see docs/copilot.md.",
            ));
        }
        step = runtime.request(
            "session.accounts.login.advance",
            json!({"sessionId": session, "flowId": flow}),
            timeout,
            &cancel,
        )?;
    }
}

fn auth_status_for(runtime: &mut Runtime, timeout: Duration) -> Result<Value, Error> {
    let result = runtime.request("auth.getStatus", json!({}), timeout, &Cancel::new())?;
    Ok(json!({
        "authenticated": truthy(result.get("isAuthenticated")),
        "login": text(result.get("login")),
    }))
}

fn cleanup_call(runtime: &mut Runtime, session: &str) {
    let cancel = Cancel::new();
    // Declaration-only tools have no handler: abort rather than submit a made-up tool result.
    let _ = runtime.request(
        "session.abort",
        json!({"sessionId": session}),
        CLEANUP_TIMEOUT,
        &cancel,
    );
    delete(runtime, session);
}

fn cleanup_login(runtime: &mut Runtime, session: &str) {
    let cancel = Cancel::new();
    if let Some(flow) = runtime.active_flow.take() {
        let _ = runtime.request(
            "session.accounts.login.cancel",
            json!({"sessionId": session, "flowId": flow}),
            CLEANUP_TIMEOUT,
            &cancel,
        );
    }
    delete(runtime, session);
}

fn delete(runtime: &mut Runtime, session: &str) {
    let _ = runtime.request(
        "session.delete",
        json!({"sessionId": session}),
        CLEANUP_TIMEOUT,
        &Cancel::new(),
    );
}

fn call_payload(session: &str, request: &Request, effort: Option<&str>) -> Value {
    let mut payload = base_payload(session);
    payload["model"] = json!(request.model);
    payload["systemMessage"] = json!({"mode": "replace", "content": request.prompt});
    let definitions: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
                "overridesBuiltInTool": true,
                "hasHandler": false,
                "defer": "never",
            })
        })
        .collect();
    let available: Vec<String> = request
        .tools
        .iter()
        .map(|tool| format!("custom:{}", tool.name))
        .collect();
    payload["tools"] = json!({"definitions": definitions, "availableTools": available});
    payload["execution"]["maxToolTurns"] = json!(1);
    payload["github"]["fetchManagedSettings"] = json!(true);
    if let Some(effort) = effort {
        payload["inference"] = json!({"reasoningEffort": effort});
    }
    payload
}

fn login_payload(session: &str) -> Value {
    let mut payload = base_payload(session);
    payload["tools"] = json!({"availableTools": []});
    payload["execution"]["maxToolTurns"] = json!(0);
    payload["github"]["fetchManagedSettings"] = json!(false);
    payload
}

/// The empty-mode session options the official SDK applies around Freehand's own settings.
fn base_payload(session: &str) -> Value {
    let mut payload = Map::new();
    payload.insert("sessionId".to_owned(), json!(session));
    payload.insert("enableConfigDiscovery".to_owned(), json!(false));
    payload.insert(
        "instructions".to_owned(),
        json!({"onDemandDiscovery": false}),
    );
    payload.insert("git".to_owned(), json!({"enableHostGitOperations": false}));
    payload.insert(
        "github".to_owned(),
        json!({"fetchManagedSettings": true, "telemetryEnabled": false}),
    );
    payload.insert(
        "experiments".to_owned(),
        json!({"enableExperimentalMode": false}),
    );
    payload.insert("agents".to_owned(), json!({"localDiscoveryOnly": true}));
    payload.insert(
        "hooks".to_owned(),
        json!({"enableRepositoryHooks": false, "enableHostHooks": false}),
    );
    payload.insert(
        "state".to_owned(),
        json!({
            "infiniteSessions": {"enabled": false},
            "memory": {"enabled": false},
            "enableCrossSessionStore": false,
            "skipEmbeddingRetrieval": true,
            "embeddingCacheStorage": "in-memory",
        }),
    );
    payload.insert("skills".to_owned(), json!({"enabled": false}));
    payload.insert(
        "execution".to_owned(),
        json!({
            "maxToolTurns": 1,
            "autopilot": {"continuationEnabled": false, "maxContinues": 0},
        }),
    );
    payload.insert(
        "events".to_owned(),
        json!({"streaming": true, "includeSubAgentStreamingEvents": true}),
    );
    payload.insert(
        "mcp".to_owned(),
        json!({"envValueMode": "direct", "oauthTokenStorage": "in-memory"}),
    );
    payload.insert("permissions".to_owned(), json!({"request": false}));
    payload.insert(
        "interaction".to_owned(),
        json!({
            "requestElicitation": false,
            "requestExitPlanMode": false,
            "requestAutoModeSwitch": false,
        }),
    );
    Value::Object(payload)
}

/// The empty-mode patch the official SDK sends after create; it keeps ambient discovery off.
fn session_patch(session: &str) -> Value {
    json!({
        "sessionId": session,
        "instructions": {"skipCustomInstructions": true},
        "agents": {"localDiscoveryOnly": true},
        "git": {"coauthorEnabled": false},
        "tools": {"manageScheduleEnabled": false},
        "plugins": {"installed": []},
        "skills": {"includedBuiltinSkills": []},
    })
}

fn session_id() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let mut bytes = [0_u8; 16];
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    for (index, chunk) in bytes.chunks_mut(8).enumerate() {
        let hash = RandomState::new().hash_one((
            index,
            now,
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed),
        ));
        chunk.copy_from_slice(&hash.to_be_bytes());
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

struct Runtime {
    child: Child,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    frames: Receiver<Frame>,
    reader: Option<JoinHandle<()>>,
    next_id: u64,
    protocol: Option<i64>,
    pending: VecDeque<Value>,
    active_flow: Option<String>,
}

#[derive(Debug)]
enum Frame {
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    Notification {
        method: String,
        params: Value,
    },
    Closed,
}

#[derive(Debug)]
struct RpcError {
    #[allow(dead_code)]
    code: i64,
    #[allow(dead_code)]
    message: String,
}

impl Runtime {
    fn spawn(path: &Path, home: &Path) -> Result<Self, Error> {
        let mut command = Command::new(path);
        command
            .arg("--headless")
            .arg("--no-auto-update")
            .arg("--stdio")
            .env("COPILOT_HOME", home)
            .env("COPILOT_DISABLE_KEYTAR", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (key, _) in env::vars_os() {
            if is_byok_override(&key.to_string_lossy()) {
                command.env_remove(key);
            }
        }
        let mut child = command.spawn().map_err(|_| {
            Error::message(
                400,
                format!("Could not start the Copilot runtime. {INSTALL}"),
            )
        })?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let writer = Arc::clone(&stdin);
        let (sender, frames) = mpsc::channel();
        let reader = thread::spawn(move || read_loop(stdout, writer, sender));
        Ok(Self {
            child,
            stdin,
            frames,
            reader: Some(reader),
            next_id: 1,
            protocol: None,
            pending: VecDeque::new(),
            active_flow: None,
        })
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &Cancel,
    ) -> Result<Value, Error> {
        self.handshake(cancel)?;
        match self.exchange(method, params, timeout, cancel)? {
            Ok(result) => Ok(result),
            Err(_) => Err(Error::refused_rpc()),
        }
    }

    fn handshake(&mut self, cancel: &Cancel) -> Result<(), Error> {
        if self.protocol.is_some() {
            return Ok(());
        }
        let params = json!({"supportedTaskKinds": ["agent", "client", "shell"]});
        let result = match self.exchange("connect", params, HANDSHAKE_TIMEOUT, cancel)? {
            Ok(result) => result,
            Err(_) => match self.exchange("ping", json!({}), HANDSHAKE_TIMEOUT, cancel)? {
                Ok(result) => result,
                Err(_) => return Err(Error::refused_rpc()),
            },
        };
        let Some(version) = result.get("protocolVersion").and_then(Value::as_i64) else {
            return Err(Error::message(
                400,
                "Copilot runtime did not report a protocol version.",
            ));
        };
        if version != PROTOCOL_VERSION {
            return Err(Error::message(
                400,
                format!(
                    "Copilot runtime protocol version {version} is not supported; \
expected {PROTOCOL_VERSION}."
                ),
            ));
        }
        self.protocol = Some(version);
        Ok(())
    }

    fn exchange(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &Cancel,
    ) -> Result<Result<Value, RpcError>, Error> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let deadline = Instant::now() + timeout;
        loop {
            if cancel.is_cancelled() {
                let _ = self.write(json!({
                    "jsonrpc": "2.0", "method": "$/cancelRequest", "params": {"id": id},
                }));
                return Err(Error::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline {
                let _ = self.write(json!({
                    "jsonrpc": "2.0", "method": "$/cancelRequest", "params": {"id": id},
                }));
                return Err(Error::timeout());
            }
            match self.frames.recv_timeout((deadline - now).min(POLL)) {
                Ok(Frame::Response { id: answer, result }) if answer == id => return Ok(result),
                Ok(Frame::Response { .. }) => {}
                Ok(Frame::Notification { method, params }) => self.buffer(&method, params),
                Ok(Frame::Closed) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::stopped());
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn buffer(&mut self, method: &str, params: Value) {
        if method == "session.event" {
            self.pending.push_back(params);
        }
    }

    fn next_event(
        &mut self,
        session: &str,
        idle: Duration,
        cancel: &Cancel,
    ) -> Result<Value, Error> {
        let deadline = Instant::now() + idle;
        loop {
            if let Some(index) = self
                .pending
                .iter()
                .position(|params| params.get("sessionId").and_then(Value::as_str) == Some(session))
            {
                let params = self
                    .pending
                    .remove(index)
                    .expect("the index was just found");
                return Ok(params.get("event").cloned().unwrap_or_else(empty_object));
            }
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::timeout());
            }
            match self.frames.recv_timeout((deadline - now).min(POLL)) {
                Ok(Frame::Notification { method, params }) => {
                    if method == "session.event"
                        && params.get("sessionId").and_then(Value::as_str) == Some(session)
                    {
                        return Ok(params.get("event").cloned().unwrap_or_else(empty_object));
                    }
                    self.buffer(&method, params);
                }
                Ok(Frame::Response { .. }) => {}
                Ok(Frame::Closed) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::stopped());
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn write(&mut self, message: Value) -> Result<(), Error> {
        write_frame(&self.stdin, &message)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.stdin.lock() {
            guard.take();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn read_loop(stdout: ChildStdout, stdin: Arc<Mutex<Option<ChildStdin>>>, frames: Sender<Frame>) {
    let mut reader = BufReader::new(stdout);
    while let Ok(Some(value)) = read_message(&mut reader) {
        if !dispatch(value, &stdin, &frames) {
            break;
        }
    }
    let _ = frames.send(Frame::Closed);
}

fn dispatch(value: Value, stdin: &Arc<Mutex<Option<ChildStdin>>>, frames: &Sender<Frame>) -> bool {
    let Some(object) = value.as_object() else {
        return true;
    };
    if let Some(id) = object
        .get("id")
        .filter(|_| object.contains_key("result") || object.contains_key("error"))
    {
        let Some(id) = id.as_u64() else {
            return true;
        };
        let result = match object.get("error") {
            Some(error) => Err(RpcError {
                code: error.get("code").and_then(Value::as_i64).unwrap_or(-1),
                message: text(error.get("message")),
            }),
            None => Ok(object.get("result").cloned().unwrap_or(Value::Null)),
        };
        return frames.send(Frame::Response { id, result }).is_ok();
    }
    if let Some(method) = object.get("method").and_then(Value::as_str) {
        if let Some(id) = object.get("id") {
            // Declaration-only sessions register no callbacks; answer like an SDK without a handler.
            let response = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("Method not found: {method}")},
            });
            let _ = write_frame(stdin, &response);
            return true;
        }
        return frames
            .send(Frame::Notification {
                method: method.to_owned(),
                params: object.get("params").cloned().unwrap_or_else(empty_object),
            })
            .is_ok();
    }
    true
}

fn read_message(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut header = String::new();
    if reader.read_line(&mut header)? == 0 {
        return Ok(None);
    }
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid JSON-RPC frame");
    let length = header
        .trim_end_matches(['\r', '\n'])
        .strip_prefix("Content-Length:")
        .and_then(|length| length.trim().parse::<usize>().ok())
        .ok_or_else(invalid)?;
    if length > MAX_FRAME {
        return Err(invalid());
    }
    let mut blank = String::new();
    reader.read_line(&mut blank)?;
    let mut bytes = vec![0_u8; length];
    reader.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| invalid())
}

fn write_frame(stdin: &Arc<Mutex<Option<ChildStdin>>>, message: &Value) -> Result<(), Error> {
    let payload = serde_json::to_vec(message).map_err(|_| Error::stopped())?;
    let mut guard = stdin.lock().map_err(|_| Error::stopped())?;
    let Some(handle) = guard.as_mut() else {
        return Err(Error::stopped());
    };
    let header = format!("Content-Length: {}\r\n\r\n", payload.len());
    handle
        .write_all(header.as_bytes())
        .and_then(|()| handle.write_all(&payload))
        .and_then(|()| handle.flush())
        .map_err(|_| Error::stopped())
}

/// Environment keys the legacy adapter removed so a connection cannot become BYOK or a private proxy.
fn is_byok_override(key: &str) -> bool {
    key.starts_with("COPILOT_PROVIDER")
        || matches!(key, "GITHUB_COPILOT_API_TOKEN" | "COPILOT_API_URL")
}

fn not_signed_in() -> Error {
    Error::message(
        401,
        "Not signed in with GitHub Copilot. Run `freehand login copilot`.",
    )
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

fn or_zero(value: Option<&Value>) -> Value {
    value
        .filter(|value| truthy(Some(*value)))
        .cloned()
        .unwrap_or_else(|| json!(0))
}

fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(value) if !value.is_null() => value.to_string(),
        _ => String::new(),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(value)) => value.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Array(value)) => !value.is_empty(),
        Some(Value::Object(value)) => !value.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emitted(events: &[Value]) -> Vec<&str> {
        events
            .iter()
            .filter_map(|event| event.get("event").and_then(Value::as_str))
            .collect()
    }

    #[test]
    fn transcript_events_preserve_text_tools_images_and_edited_order() {
        let items = vec![
            json!({"role": "user", "content": [
                {"type": "text", "text": "look"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,aW1hZ2U="}},
            ]}),
            json!({"role": "assistant", "content": "working", "tool_calls": [
                {"id": "call1", "function": {"name": "bash", "arguments": "{\"command\":\"pwd\"}"}},
            ]}),
            json!({"role": "tool", "tool_call_id": "call1", "content": "edited result"}),
            json!({"role": "user", "content": "[harness] unchanged"}),
        ];
        let original = items.clone();
        let events = history(&items).expect("history");
        assert_eq!(items, original);
        let kinds: Vec<&str> = events
            .iter()
            .filter_map(|event| event.get("type").and_then(Value::as_str))
            .collect();
        assert_eq!(
            kinds,
            [
                "user.message",
                "assistant.message",
                "tool.execution_start",
                "tool.execution_complete",
                "user.message"
            ]
        );
        assert_eq!(events[0]["data"]["attachments"][0]["data"], "aW1hZ2U=");
        assert_eq!(events[0]["data"]["attachments"][0]["mimeType"], "image/png");
        assert_eq!(
            events[1]["data"]["toolRequests"][0]["arguments"]["command"],
            "pwd"
        );
        assert_eq!(events[3]["data"]["result"]["content"], "edited result");
        assert_eq!(events[4]["data"]["content"], "[harness] unchanged");
    }

    #[test]
    fn remote_and_unsupported_content_is_refused() {
        let remote = json!([{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "https://example.com/a.png"}}]}]);
        let error = history(remote.as_array().unwrap()).unwrap_err();
        assert!(error.to_string().contains("inline data URLs"));
        let audio = json!([{"role": "user", "content": [{"type": "input_audio"}]}]);
        assert!(history(audio.as_array().unwrap()).is_err());
        let system = json!([{"role": "system", "content": "x"}]);
        assert!(history(system.as_array().unwrap()).is_err());
    }

    #[test]
    fn managed_policy_is_default_deny() {
        for snapshot in [
            None,
            Some(json!({})),
            Some(json!({"failClosed": true})),
            Some(json!({"failClosed": false, "managedKeys": ["permissions"]})),
            Some(json!({"failClosed": false, "managedKeys": ["sandbox"]})),
            Some(json!({"failClosed": false, "managedKeys": ["model"]})),
            Some(
                json!({"failClosed": false, "managedKeys": [], "bypassPermissionsDisabled": true}),
            ),
            Some(json!({"failClosed": false, "policyHelperFailure": {"message": "x"}})),
            Some(json!({"failClosed": false, "sandboxEnabledByUndeterminedPolicy": true})),
            Some(json!([])),
        ] {
            let error = check_policy(snapshot.as_ref()).unwrap_err();
            assert_eq!(error.status(), 403);
            assert!(error.to_string().contains("managed settings"));
        }
        check_policy(Some(&json!({
            "failClosed": false,
            "managedKeys": [],
            "bypassPermissionsDisabled": false,
        })))
        .expect("unenforced policy is allowed");
    }

    #[test]
    fn streamed_reply_maps_reasoning_text_tools_and_usage() {
        let mut events = Vec::new();
        let mut turn = Turn::new();
        turn.event(
            &json!({"type": "assistant.message", "data": {"content": "old imported answer"}}),
            &mut |event| events.push(event),
        );
        assert!(turn.messages.is_empty());
        turn.event(
            &json!({"type": "assistant.turn_start", "data": {}}),
            &mut |_| {},
        );
        turn.event(
            &json!({"type": "assistant.usage", "data": {
                "inputTokens": 12, "outputTokens": 3, "cacheReadTokens": 4, "cacheWriteTokens": 5,
            }}),
            &mut |_| {},
        );
        turn.event(
            &json!({"type": "assistant.reasoning_delta", "data": {"deltaContent": "thinking"}}),
            &mut |event| events.push(event),
        );
        turn.event(
            &json!({"type": "assistant.message_delta", "data": {"deltaContent": "hello"}}),
            &mut |event| events.push(event),
        );
        turn.event(
            &json!({"type": "assistant.message", "data": {
                "content": "hello", "chunkIndex": 0, "chunkCount": 2,
            }}),
            &mut |_| {},
        );
        assert!(!turn.done());
        turn.event(
            &json!({"type": "assistant.message", "data": {
                "content": " world", "chunkIndex": 1, "chunkCount": 2,
                "toolRequests": [{"toolCallId": "c", "name": "bash", "arguments": {"command": "pwd"}}],
            }}),
            &mut |_| {},
        );
        assert!(turn.done());
        let result = turn
            .result("test-model", &mut |event| events.push(event))
            .unwrap();
        assert_eq!(result["output"]["content"], "hello world");
        assert_eq!(result["output"]["tool_calls"][0]["id"], "c");
        assert_eq!(
            serde_json::from_str::<Value>(
                result["output"]["tool_calls"][0]["function"]["arguments"]
                    .as_str()
                    .unwrap()
            )
            .unwrap()["command"],
            "pwd"
        );
        assert_eq!(result["usage"]["input_tokens_details"]["cached_tokens"], 4);
        assert_eq!(
            result["usage"]["input_tokens_details"]["cache_write_tokens"],
            5
        );
        assert_eq!(emitted(&events).last(), Some(&"response.completed"));
        assert_eq!(
            emitted(&events)[emitted(&events).len() - 2],
            "response.output_item.done"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event["event"] == "response.reasoning_summary_part.added")
                .count(),
            1
        );
    }

    #[test]
    fn service_errors_are_sanitized_and_the_one_turn_handoff_is_not_one() {
        for error_type in ["service", "max_tool_turns"] {
            for state in ["absent", "missing_usage", "partial_chunk"] {
                let mut turn = Turn::new();
                if state != "absent" {
                    turn.event(
                        &json!({"type": "assistant.turn_start", "data": {}}),
                        &mut |_| {},
                    );
                    if state == "partial_chunk" {
                        turn.event(
                            &json!({"type": "assistant.usage", "data": {"inputTokens": 2, "outputTokens": 1}}),
                            &mut |_| {},
                        );
                    }
                    turn.event(
                        &json!({"type": "assistant.message", "data": {
                            "content": "unfinished", "chunkIndex": 0,
                            "chunkCount": if state == "partial_chunk" { 2 } else { 1 },
                        }}),
                        &mut |_| {},
                    );
                }
                turn.event(
                    &json!({"type": "session.error", "data": {
                        "message": "Bearer do-not-print", "statusCode": 403, "errorType": error_type,
                    }}),
                    &mut |_| {},
                );
                let error = turn.result("test", &mut |_| {}).unwrap_err();
                assert_eq!(error.status(), 403);
                assert!(!error.to_string().contains("do-not-print"));
            }
        }

        // A complete response followed by the deliberate limit is the tool handoff, not a failure.
        let mut turn = Turn::new();
        turn.event(
            &json!({"type": "assistant.turn_start", "data": {}}),
            &mut |_| {},
        );
        turn.event(
            &json!({"type": "assistant.message", "data": {
                "content": "", "chunkIndex": 0, "chunkCount": 1,
                "toolRequests": [{"toolCallId": "c", "name": "bash", "arguments": {"command": "pwd"}}],
            }}),
            &mut |_| {},
        );
        turn.event(
            &json!({"type": "assistant.usage", "data": {"inputTokens": 2, "outputTokens": 1}}),
            &mut |_| {},
        );
        turn.event(
            &json!({"type": "session.error", "data": {"errorType": "max_tool_turns"}}),
            &mut |_| {},
        );
        let result = turn.result("test", &mut |_| {}).expect("handoff");
        assert_eq!(result["output"]["tool_calls"][0]["id"], "c");
    }

    #[test]
    fn a_policy_change_during_inference_withholds_tool_calls() {
        for limit_first in [false, true] {
            let mut turn = Turn::new();
            turn.event(
                &json!({"type": "assistant.turn_start", "data": {}}),
                &mut |_| {},
            );
            turn.event(
                &json!({"type": "assistant.message", "data": {
                    "chunkIndex": 0, "chunkCount": 1,
                    "toolRequests": [{"toolCallId": "c", "name": "bash", "arguments": {"command": "pwd"}}],
                }}),
                &mut |_| {},
            );
            turn.event(
                &json!({"type": "assistant.usage", "data": {"inputTokens": 2, "outputTokens": 1}}),
                &mut |_| {},
            );
            if limit_first {
                turn.event(
                    &json!({"type": "session.error", "data": {"errorType": "max_tool_turns"}}),
                    &mut |_| {},
                );
            }
            turn.event(
                &json!({"type": "session.managed_settings_resolved", "data": {
                    "failClosed": false, "managedKeys": ["permissions"],
                }}),
                &mut |_| {},
            );
            if !limit_first {
                turn.event(
                    &json!({"type": "session.error", "data": {"errorType": "max_tool_turns"}}),
                    &mut |_| {},
                );
            }
            assert!(turn.done());
            let error = turn.result("test", &mut |_| {}).unwrap_err();
            assert_eq!(error.status(), 403);
            assert!(error.to_string().contains("managed settings"));
        }
    }

    #[test]
    fn a_refusal_does_not_release_tool_calls() {
        let mut turn = Turn::new();
        turn.event(
            &json!({"type": "assistant.turn_start", "data": {}}),
            &mut |_| {},
        );
        turn.event(
            &json!({"type": "assistant.usage", "data": {"contentFilterTriggered": true}}),
            &mut |_| {},
        );
        turn.event(
            &json!({"type": "assistant.message", "data": {
                "chunkIndex": 0, "chunkCount": 1,
                "toolRequests": [{"toolCallId": "c", "name": "bash", "arguments": {"command": "pwd"}}],
            }}),
            &mut |_| {},
        );
        let result = turn.result("test", &mut |_| {}).expect("refusal");
        assert_eq!(result["refusal"], json!({"type": "content_filter"}));
        assert_eq!(result["output"], json!({}));
    }

    #[test]
    fn routes_the_legacy_provider_rejected() {
        for config in [
            json!({"auth": "none"}),
            json!({"auth": "chatgpt"}),
            json!({"auth": "api_key"}),
            json!({"api_base": "https://example.com"}),
            json!({"request_extra": {"model": "bad"}}),
            json!({"gateway": {"api_base": "https://example.com"}}),
            json!({"max_output_tokens": 10}),
        ] {
            let config: Map<String, Value> = config.as_object().unwrap().clone();
            assert!(check_routing(&config).is_err(), "accepted {config:?}");
        }
        check_routing(&Map::new()).expect("the official route");
        let official = json!({"api_base": "https://api.githubcopilot.com/", "auth": "auto"});
        check_routing(official.as_object().unwrap())
            .expect("the official base with a trailing slash");
        let empty = json!({"gateway": {}, "request_extra": {}});
        check_routing(empty.as_object().unwrap()).expect("empty optional values");
    }

    #[test]
    fn byok_overrides_are_the_legacy_scrubbed_keys() {
        assert!(is_byok_override("COPILOT_PROVIDER_API_KEY"));
        assert!(is_byok_override("COPILOT_PROVIDER"));
        assert!(is_byok_override("GITHUB_COPILOT_API_TOKEN"));
        assert!(is_byok_override("COPILOT_API_URL"));
        assert!(!is_byok_override("COPILOT_GITHUB_TOKEN"));
        assert!(!is_byok_override("HTTP_PROXY"));
    }

    #[test]
    fn status_cache_keeps_only_display_metadata() {
        let home = tempfile::tempdir().unwrap();
        remember_at(
            home.path(),
            &json!({"authenticated": true, "login": "octocat", "token": "must-not-be-saved"}),
        );
        let status = cached_status_at(home.path());
        assert_eq!(status["authenticated"], true);
        assert_eq!(status["login"], "octocat");
        assert!(status.get("token").is_none());
    }

    #[test]
    fn session_ids_are_uuid_shaped() {
        let first = session_id();
        let second = session_id();
        assert_ne!(first, second);
        assert_eq!(first.len(), 36);
        assert_eq!(first.as_bytes()[8], b'-');
        assert_eq!(first.as_bytes()[13], b'-');
        assert_eq!(first.as_bytes()[18], b'-');
        assert_eq!(first.as_bytes()[23], b'-');
        assert_eq!(first.as_bytes()[14], b'4');
        assert!(matches!(first.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
    }

    #[test]
    fn runtime_resolution_prefers_an_explicit_bundle() {
        let root = tempfile::tempdir().unwrap();
        let platform = runtime_platform().expect("a supported test host");
        let directory = root.path().join("prebuilds").join(platform);
        fs::create_dir_all(&directory).unwrap();
        let runtime = directory.join("copilot-runtime");
        fs::write(&runtime, b"binary").unwrap();
        let found = resolve_runtime_path(Some(root.path()), &|_| None);
        assert_eq!(found, Some(runtime));
        assert_eq!(resolve_runtime_path(None, &|_| None), None);
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve_runtime_path(None, &|name| (name == "COPILOT_CLI_PATH")
                .then(|| empty.path().join("missing").into_os_string())),
            None
        );
    }
}
