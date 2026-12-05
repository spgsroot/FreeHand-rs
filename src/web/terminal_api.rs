//! The integrated terminal routes of `freehand web`, ported from `freehand/workbench.py`.
//!
//! The wire format is the legacy one: `GET /api/workbench/terminals` answers `{"items": [...]}` with
//! one `Terminal.read` snapshot per terminal of the asking session, and
//! `POST /api/workbench/terminal` starts, types into, resizes, or closes one. A terminal belongs to
//! the session that opened it (`owner` is the session directory's name); another session neither
//! sees it nor may drive it. The folder comes from the saved `session.json`, as `Controller` reads
//! it, because these routes never create or hold a live controller.
//!
//! A start opens the person's shell in a real PTY through [`super::terminal`]; the session and its
//! process group are owned by the server, so `Hub::terminals_running` keeps the daemon up while a
//! shell runs without marking an agent turn busy. Mounting follows [`super::state_api`]: [`router`]
//! reads `FREEHAND_HOME`, [`router_at`] takes a profile and the shell a test or supervisor wants,
//! and the caller composes it under [`super::http::router`] so the Host/Origin/token guard applies.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Extension, Request, State};
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::Hub;
use super::http::{error, json as json_response, query_value, read_json};
use super::terminal::{Error as TerminalError, Snapshot, Terminal};
use crate::storage::sessions::SessionMeta;

/// The legacy cap: one server keeps at most this many terminals, whether or not they still run.
const MAX_TERMINALS: usize = 12;
/// `Terminal(command=...)` is one command line, as in `workbench.py`.
const MAX_COMMAND_CHARS: usize = 4000;
const MAX_NAME_CHARS: usize = 60;

const NO_SESSION: &str = "Open or create a conversation first.";
const NO_SESSION_RECORD: &str = "No such session.";
const MISSING_FOLDER: &str =
    "The working folder is missing. Restore it or start a conversation in another folder.";

/// The profile and shell these routes read. The home is the `FREEHAND_HOME` directory.
#[derive(Debug)]
struct Profile {
    home: PathBuf,
    shell: PathBuf,
}

/// A `WorkbenchError` as the page receives it: a status, a message and the legacy `workbench` code.
struct Refused {
    status: StatusCode,
    message: String,
    code: &'static str,
}

impl Refused {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
            code: "workbench",
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
            code: "workbench",
        }
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: message.into(),
            code: "workbench",
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
            code: "error",
        }
    }

    fn response(self) -> Response {
        error(self.status, &self.message, self.code)
    }
}

#[derive(Serialize)]
struct Items {
    items: Vec<Snapshot>,
}

/// Mount the terminal routes for the profile `FREEHAND_HOME` names.
pub fn router() -> Router<Arc<Hub>> {
    match crate::storage::home() {
        Ok(home) => router_at(home, super::terminal::default_shell()),
        Err(_) => Router::new(),
    }
}

/// Mount the routes for an explicit profile and shell; tests and supervisors use this.
pub fn router_at(home: impl Into<PathBuf>, shell: impl Into<PathBuf>) -> Router<Arc<Hub>> {
    let profile = Arc::new(Profile {
        home: home.into(),
        shell: shell.into(),
    });
    Router::new()
        .route("/api/workbench/terminals", get(terminals))
        .route("/api/workbench/terminal", post(terminal_op))
        .layer(Extension(profile))
}

async fn terminals(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    match tokio::task::spawn_blocking(move || list(&hub, &profile, &query)).await {
        Ok(Ok(items)) => json_response(StatusCode::OK, &Items { items }),
        Ok(Err(refused)) => refused.response(),
        Err(failure) => unexpected(&format!("JoinError: {failure}")),
    }
}

async fn terminal_op(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let fields = match read_json(&parts.headers, body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    match tokio::task::spawn_blocking(move || operate(&hub, &profile, fields)).await {
        Ok(Ok(answer)) => json_response(StatusCode::OK, &answer),
        Ok(Err(refused)) => refused.response(),
        Err(failure) => unexpected(&format!("JoinError: {failure}")),
    }
}

/// One poll: the snapshots of this session's terminals, from `after` on, optionally one id.
fn list(hub: &Hub, profile: &Profile, query: &str) -> Result<Vec<Snapshot>, Refused> {
    let session = query_value(Some(query), "session")
        .filter(|session| !session.is_empty())
        .ok_or_else(|| Refused::conflict(NO_SESSION))?;
    session_folder(hub, profile, &session)?;
    let after = query_value(Some(query), "after")
        .and_then(|after| after.parse::<usize>().ok())
        .unwrap_or(0);
    let wanted = query_value(Some(query), "id");
    Ok(hub
        .terminals()
        .iter()
        .filter(|terminal| terminal.owner() == session)
        .filter(|terminal| wanted.as_deref().is_none_or(|id| id == terminal.id()))
        .map(|terminal| terminal.read(after))
        .collect())
}

/// One legacy `terminal` action; the start answer is the new snapshot, the rest `{"ok": true}`.
fn operate(hub: &Hub, profile: &Profile, fields: Map<String, Value>) -> Result<Value, Refused> {
    let session = fields
        .get("session")
        .and_then(Value::as_str)
        .filter(|session| !session.is_empty())
        .ok_or_else(|| Refused::conflict(NO_SESSION))?
        .to_owned();
    let cwd = session_folder(hub, profile, &session)?;
    match fields.get("action").and_then(Value::as_str).unwrap_or("") {
        "start" => {
            let command = match fields.get("command") {
                None | Some(Value::Null) => None,
                Some(Value::String(command)) if command.chars().count() <= MAX_COMMAND_CHARS => {
                    Some(command.clone())
                }
                _ => {
                    return Err(Refused::bad_request(
                        "A script is one command line of up to 4000 characters.",
                    ));
                }
            };
            let name = match fields.get("name") {
                Some(Value::String(name)) => name.chars().take(MAX_NAME_CHARS).collect(),
                _ => String::new(),
            };
            let mut terminals = hub.terminals();
            if terminals.len() >= MAX_TERMINALS {
                return Err(Refused::conflict(
                    "Close a terminal before opening another (maximum 12).",
                ));
            }
            let terminal = Arc::new(
                Terminal::open_with(&cwd, &session, &profile.shell)
                    .map_err(|failure| Refused::internal(failure.to_string()))?,
            );
            terminal.set_name(&name);
            terminals.push(Arc::clone(&terminal));
            drop(terminals);
            if let Some(command) = command {
                terminal
                    .write(&format!("{}\r", command.trim()))
                    .map_err(input_error)?;
            }
            Ok(json!(terminal.read(0)))
        }
        action => {
            let id = fields.get("id").and_then(Value::as_str).unwrap_or("");
            let terminal = hub
                .terminals()
                .iter()
                .find(|terminal| terminal.id() == id && terminal.owner() == session)
                .cloned()
                .ok_or_else(|| Refused::not_found("No such terminal in this session."))?;
            match action {
                "input" => {
                    let text = fields
                        .get("text")
                        .and_then(Value::as_str)
                        .ok_or_else(|| Refused::bad_request("Terminal input must be text."))?;
                    terminal.write(text).map_err(input_error)?;
                }
                "resize" => {
                    let rows = fields.get("rows").and_then(Value::as_i64).unwrap_or(30);
                    let cols = fields.get("cols").and_then(Value::as_i64).unwrap_or(100);
                    terminal
                        .resize(clamped(rows, 2, 200), clamped(cols, 10, 500))
                        .map_err(|failure| Refused::internal(failure.to_string()))?;
                }
                "close" => {
                    hub.terminals()
                        .retain(|registered| !Arc::ptr_eq(registered, &terminal));
                    terminal.close();
                }
                _ => return Err(Refused::bad_request("Unknown terminal operation.")),
            }
            Ok(json!({"ok": true}))
        }
    }
}

fn input_error(error: TerminalError) -> Refused {
    match error {
        TerminalError::Io(failure) => Refused::internal(failure.to_string()),
        other => Refused::bad_request(other.to_string()),
    }
}

fn clamped(value: i64, low: u16, high: u16) -> u16 {
    value.clamp(i64::from(low), i64::from(high)) as u16
}

/// The saved session's folder, read as `Hub.controller` reads it: `session.json`'s `cwd`, else the
/// server's own folder. A missing session record is a 404; a folder that is gone is a 409.
fn session_folder(hub: &Hub, profile: &Profile, session: &str) -> Result<PathBuf, Refused> {
    if session.is_empty() {
        return Err(Refused::conflict(NO_SESSION));
    }
    if session.contains('/') || session == "." || session == ".." {
        return Err(Refused::not_found(NO_SESSION_RECORD));
    }
    let directory = profile.home.join("sessions").join(session);
    let record = fs::read(directory.join("session.json"))
        .map_err(|_| Refused::not_found(NO_SESSION_RECORD))?;
    let meta: SessionMeta = serde_json::from_slice(&record).unwrap_or_default();
    let cwd = meta
        .cwd
        .map(PathBuf::from)
        .unwrap_or_else(|| hub.cwd().to_path_buf());
    if !cwd.is_dir() {
        return Err(Refused::conflict(MISSING_FOLDER));
    }
    // `Workbench.context` resolves the saved folder before opening the shell.
    Ok(fs::canonicalize(&cwd).unwrap_or(cwd))
}

fn unexpected(detail: &str) -> Response {
    let detail: String = detail.chars().take(2000).collect();
    json_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({
            "error": "Something went wrong in Freehand's local service. Try again; if it happens again, \
        Service health in Settings has diagnostics to copy.",
            "detail": detail,
            "code": "error",
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::{Profile, Refused, clamped, session_folder};
    use crate::web::Hub;
    use std::fs;
    use std::path::Path;

    fn hub(cwd: &Path) -> Hub {
        Hub::new(cwd, 0).expect("hub")
    }

    #[test]
    fn a_saved_session_supplies_the_folder_and_a_missing_record_is_a_404() {
        let root = tempfile::tempdir().expect("root");
        let saved = root.path().join("saved");
        let server = root.path().join("server");
        fs::create_dir_all(&saved).unwrap();
        fs::create_dir_all(&server).unwrap();
        fs::create_dir_all(root.path().join("sessions").join("s1")).unwrap();
        fs::write(
            root.path().join("sessions").join("s1").join("session.json"),
            format!("{{\"id\": \"s1\", \"cwd\": {:?}}}", saved.to_string_lossy()),
        )
        .unwrap();
        let profile = Profile {
            home: root.path().to_path_buf(),
            shell: "/bin/sh".into(),
        };
        let h = hub(&server);
        assert_eq!(
            session_folder(&h, &profile, "s1")
                .ok()
                .and_then(|folder| fs::canonicalize(folder).ok()),
            Some(fs::canonicalize(&saved).unwrap())
        );
        let missing = session_folder(&h, &profile, "nope").err().unwrap();
        assert_eq!(missing.status.as_u16(), 404);
        assert_eq!(missing.message, "No such session.");
        assert_eq!(missing.code, "workbench");
        assert_eq!(
            session_folder(&h, &profile, "..").err().unwrap().status,
            404
        );
        let empty = session_folder(&h, &profile, "").err().unwrap();
        assert_eq!(empty.status.as_u16(), 409);
        assert_eq!(empty.message, "Open or create a conversation first.");
        assert!(matches!(
            Refused::bad_request("x").response().status(),
            axum::http::StatusCode::BAD_REQUEST
        ));
    }

    #[test]
    fn resize_values_are_clamped_as_the_legacy_terminal_clamps_them() {
        assert_eq!(clamped(-4, 2, 200), 2);
        assert_eq!(clamped(1, 2, 200), 2);
        assert_eq!(clamped(30, 2, 200), 30);
        assert_eq!(clamped(9000, 2, 200), 200);
        assert_eq!(clamped(1, 10, 500), 10);
        assert_eq!(clamped(1000, 10, 500), 500);
    }
}
