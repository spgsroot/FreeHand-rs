//! Human-side lifecycle hooks, ported from `freehand/hooks.py`.
//!
//! Hooks are configured only in the profile's `<home>/config.json` (`hooks`), never in a session's
//! or a repository's config. They run with a JSON event on stdin from the session's working
//! directory; `pre_bash` can refuse a command, while the other events only observe it.
//!
//! The [`Hooks`] implementation is what [`crate::runtime::bash::Bash`] calls; the session-start
//! and turn-end events are explicit methods because the Bash tool has no seam for them.
//!
//! Integration: construct one `UserHooks::new(home, session_dir, workdir)` per session, call
//! `on_session_start()` after it opens, put a clone in `Turn.hooks` so the common Bash dispatch
//! uses it, and call `post_turn(TurnStatus, elapsed_s)` when the turn settles. `main.rs` and
//! `web/live.rs` own those calls; `Turn.hooks = None` keeps benchmarks and provider checks free of
//! profile hooks.

use std::io::{self, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Number, Value};

use super::bash::Hooks;
use crate::storage::settings;

pub const EVENTS: [&str; 4] = ["on_session_start", "pre_bash", "post_bash", "post_turn"];
pub const DEFAULT_TIMEOUT_S: f64 = 15.0;
pub const MAX_TIMEOUT_S: f64 = 120.0;

const POLL: Duration = Duration::from_millis(10);
const REFUSAL_MAX_CHARS: usize = 1000;

/// One configured hook command.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub command: String,
    pub timeout_s: f64,
}

/// The status a turn-end hook sees: the three outcomes the interface shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStatus {
    Replied,
    Interrupted,
    Error,
}

impl TurnStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Replied => "replied",
            Self::Interrupted => "interrupted",
            Self::Error => "error",
        }
    }
}

/// Hooks for one session: the profile home, the session id and the trusted working directory.
///
/// The config is read from `home/config.json` on every event, exactly like the Python module, so
/// edits take effect without reopening a session.
#[derive(Debug, Clone)]
pub struct UserHooks {
    home: PathBuf,
    session: String,
    cwd: PathBuf,
}

impl UserHooks {
    pub fn new(home: &Path, session_dir: &Path, cwd: &Path) -> Self {
        let session = session_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            home: home.to_path_buf(),
            session,
            cwd: cwd.to_path_buf(),
        }
    }

    /// Run `on_session_start` once, after the session is open and before its first model call.
    pub fn on_session_start(&mut self) {
        self.run("on_session_start", self.base_payload(), false);
    }

    /// Run `post_turn` after the turn has settled. `elapsed_s` is the value the interface reports.
    pub fn post_turn(&mut self, status: TurnStatus, elapsed_s: f64) {
        let mut payload = self.base_payload();
        payload.insert(
            "status".to_owned(),
            Value::String(status.as_str().to_owned()),
        );
        payload.insert("elapsed_s".to_owned(), number(elapsed_s));
        self.run("post_turn", payload, false);
    }

    fn base_payload(&self) -> Map<String, Value> {
        let mut payload = Map::new();
        payload.insert("session".to_owned(), Value::String(self.session.clone()));
        payload.insert(
            "cwd".to_owned(),
            Value::String(self.cwd.to_string_lossy().into_owned()),
        );
        payload
    }

    fn run(&self, event: &str, payload: Map<String, Value>, blocking: bool) -> Option<String> {
        run_event(&self.home, event, &payload, Some(&self.cwd), blocking)
    }
}

impl Hooks for UserHooks {
    fn pre_bash(&mut self, command: &str) -> Option<String> {
        let mut payload = self.base_payload();
        payload.insert("command".to_owned(), Value::String(command.to_owned()));
        self.run("pre_bash", payload, true)
    }

    fn post_bash(&mut self, command: &str, exit_code: i32, duration_s: f64) {
        let mut payload = self.base_payload();
        payload.insert("command".to_owned(), Value::String(command.to_owned()));
        payload.insert(
            "exit_code".to_owned(),
            Value::Number(Number::from(exit_code)),
        );
        payload.insert(
            "duration_s".to_owned(),
            number((duration_s * 1000.0).round() / 1000.0),
        );
        self.run("post_bash", payload, false);
    }
}

/// A turn without profile hooks (`None`) is the no-op implementation the Bash tool already uses.
impl Hooks for Option<UserHooks> {
    fn pre_bash(&mut self, command: &str) -> Option<String> {
        self.as_mut().and_then(|hooks| hooks.pre_bash(command))
    }

    fn post_bash(&mut self, command: &str, exit_code: i32, duration_s: f64) {
        if let Some(hooks) = self.as_mut() {
            hooks.post_bash(command, exit_code, duration_s);
        }
    }
}

/// The hook specs for `event` from the profile config, in file order.
pub fn configured(home: &Path, event: &str) -> Vec<Spec> {
    let settings = settings::load(home);
    let Some(hooks) = settings.get("hooks").and_then(Value::as_object) else {
        return Vec::new();
    };
    let entries: Vec<&Value> = match hooks.get(event) {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(value @ (Value::String(_) | Value::Object(_))) => vec![value],
        _ => return Vec::new(),
    };
    let mut specs = Vec::new();
    for entry in entries {
        if let Some(command) = entry
            .as_str()
            .map(str::trim)
            .filter(|command| !command.is_empty())
        {
            specs.push(Spec {
                command: command.to_owned(),
                timeout_s: DEFAULT_TIMEOUT_S,
            });
            continue;
        }
        let Some(item) = entry.as_object() else {
            continue;
        };
        let Some(command) = item
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|command| !command.is_empty())
        else {
            continue;
        };
        specs.push(Spec {
            command: command.to_owned(),
            timeout_s: item
                .get("timeout_s")
                .map_or(DEFAULT_TIMEOUT_S, timeout_value),
        });
    }
    specs
}

/// Run every configured hook for `event`; `blocking` returns the first refusal reason.
///
/// `cwd` is used only when it is an existing directory, as the Python original did. A hook that
/// times out is killed; non-blocking hooks never fail the caller.
pub fn run_event(
    home: &Path,
    event: &str,
    payload: &Map<String, Value>,
    cwd: Option<&Path>,
    blocking: bool,
) -> Option<String> {
    let specs = configured(home, event);
    if specs.is_empty() {
        return None;
    }
    let body = event_body(event, payload);
    for spec in specs {
        match execute(&spec, &body, cwd) {
            Ok(done) => {
                if blocking && !done.status.success() {
                    let chosen = if done.stderr.is_empty() {
                        &done.stdout
                    } else {
                        &done.stderr
                    };
                    let message = String::from_utf8_lossy(chosen);
                    let message = message.trim();
                    if message.is_empty() {
                        return Some(format!(
                            "hook exited with status {}",
                            exit_code(done.status)
                        ));
                    }
                    return Some(message.chars().take(REFUSAL_MAX_CHARS).collect());
                }
            }
            Err(Failure::Timeout) if blocking => {
                return Some(format!("hook timed out after {}s", spec.timeout_s));
            }
            Err(Failure::Run(error)) if blocking => {
                return Some(format!("hook could not run ({error})"));
            }
            Err(_) => {}
        }
    }
    None
}

fn timeout_value(value: &Value) -> f64 {
    let seconds = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        Value::Bool(value) => Some(if *value { 1.0 } else { 0.0 }),
        _ => None,
    };
    match seconds {
        Some(seconds) if seconds.is_nan() => 1.0,
        Some(seconds) => seconds.clamp(1.0, MAX_TIMEOUT_S),
        None => DEFAULT_TIMEOUT_S,
    }
}

fn number(value: f64) -> Value {
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

fn event_body(event: &str, payload: &Map<String, Value>) -> Vec<u8> {
    let mut data = Map::new();
    data.insert("event".to_owned(), Value::String(event.to_owned()));
    for (key, value) in payload {
        data.insert(key.clone(), value.clone());
    }
    let compact = serde_json::to_string(&data).expect("an event object is serializable");
    let mut body = python_spaced(&compact);
    body.push('\n');
    body.into_bytes()
}

/// Python's `json.dumps` default separators (`", "` and `": "`), outside string literals.
fn python_spaced(compact: &str) -> String {
    let mut out = String::with_capacity(compact.len() + 16);
    let mut in_string = false;
    let mut escaped = false;
    for character in compact.chars() {
        out.push(character);
        if in_string {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
        } else if character == '"' {
            in_string = true;
        } else if character == ',' || character == ':' {
            out.push(' ');
        }
    }
    out
}

struct Completed {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

enum Failure {
    Timeout,
    Run(io::Error),
}

fn execute(spec: &Spec, body: &[u8], cwd: Option<&Path>) -> Result<Completed, Failure> {
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(&spec.command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    if let Some(cwd) = cwd.filter(|path| path.is_dir()) {
        command.current_dir(cwd);
    }
    let mut child = command.spawn().map_err(Failure::Run)?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| Failure::Run(io::Error::other("hook stdin unavailable")))?;
    let body = body.to_vec();
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(&body);
    });
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| Failure::Run(io::Error::other("hook stdout unavailable")))?;
    let stdout_reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| Failure::Run(io::Error::other("hook stderr unavailable")))?;
    let stderr_reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });

    let deadline = Instant::now() + Duration::from_secs_f64(spec.timeout_s);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                kill_group(child.id());
                let _ = child.wait();
                let _ = writer.join();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(Failure::Timeout);
            }
            Ok(None) => thread::sleep(POLL),
            Err(error) => {
                kill_group(child.id());
                let _ = child.wait();
                let _ = writer.join();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(Failure::Run(error));
            }
        }
    };
    let _ = writer.join();
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(Completed {
        status,
        stdout,
        stderr,
    })
}

/// SIGKILL the hook's process group, as the Bash tool does, so a timeout also stops descendants.
fn kill_group(pid: u32) {
    // SAFETY: a negated pid addresses that process group; the hook was started as its leader.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| -status.signal().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_accepts_strings_objects_and_clamps_timeouts() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            serde_json::to_vec(&serde_json::json!({
                "hooks": {
                    "pre_bash": "  sh one  ",
                    "post_bash": {"command": "sh two", "timeout_s": "0.1"},
                    "post_turn": [
                        {"command": "sh three", "timeout_s": 999},
                        {"command": "  "},
                        5,
                        null,
                        {"command": 7},
                        {"command": "sh four", "timeout_s": "bad"}
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            configured(home.path(), "pre_bash"),
            [Spec {
                command: "sh one".to_owned(),
                timeout_s: DEFAULT_TIMEOUT_S
            }]
        );
        assert_eq!(
            configured(home.path(), "post_bash"),
            [Spec {
                command: "sh two".to_owned(),
                timeout_s: 1.0
            }]
        );
        assert_eq!(
            configured(home.path(), "post_turn"),
            [
                Spec {
                    command: "sh three".to_owned(),
                    timeout_s: MAX_TIMEOUT_S
                },
                Spec {
                    command: "sh four".to_owned(),
                    timeout_s: DEFAULT_TIMEOUT_S
                }
            ]
        );
        assert!(configured(home.path(), "unknown").is_empty());
    }

    #[test]
    fn turn_status_names_match_the_hook_payload() {
        assert_eq!(TurnStatus::Replied.as_str(), "replied");
        assert_eq!(TurnStatus::Interrupted.as_str(), "interrupted");
        assert_eq!(TurnStatus::Error.as_str(), "error");
    }

    #[test]
    fn event_body_keeps_python_spacing_and_order() {
        let mut payload = Map::new();
        payload.insert("session".to_owned(), Value::String("s 1".to_owned()));
        payload.insert(
            "command".to_owned(),
            Value::String("echo \"a,b:c\"".to_owned()),
        );
        let body = String::from_utf8(event_body("pre_bash", &payload)).unwrap();
        assert_eq!(
            body,
            "{\"event\": \"pre_bash\", \"session\": \"s 1\", \"command\": \"echo \\\"a,b:c\\\"\"}\n"
        );
    }

    #[test]
    fn timeout_value_matches_python_float_clamping() {
        assert_eq!(timeout_value(&Value::from(0)), 1.0);
        assert_eq!(timeout_value(&Value::from(500)), MAX_TIMEOUT_S);
        assert_eq!(timeout_value(&Value::from("1.5")), 1.5);
        assert_eq!(timeout_value(&Value::from("bad")), DEFAULT_TIMEOUT_S);
        assert_eq!(timeout_value(&Value::from("NaN")), 1.0);
        assert_eq!(timeout_value(&Value::from("Inf")), MAX_TIMEOUT_S);
        assert_eq!(timeout_value(&Value::from("-Inf")), 1.0);
        assert_eq!(timeout_value(&Value::from(true)), 1.0);
        assert_eq!(timeout_value(&Value::from(false)), 1.0);
        assert_eq!(timeout_value(&Value::Null), DEFAULT_TIMEOUT_S);
    }
}
