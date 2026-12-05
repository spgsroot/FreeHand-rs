//! The Bash tool's real process execution: `bash -lc` in the configured workdir with the filtered
//! environment, combined output captured under `log/outputs`, and a timeout or cancellation that
//! kills the whole process group. Port of `Agent.tool_bash` and the process part of
//! `Agent.cancel` in `freehand/runtime/agent.py`.
//!
//! Human-side pre and post hooks are a separate slice: this module only calls the [`Hooks`]
//! surface and keeps the legacy refusal text. Approval, shell mode and provider calls are out of
//! scope.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::runtime::Cancel;
use crate::runtime::shellenv::{self, Environment};

pub const DEFAULT_WORKDIR: &str = "/app";
pub const DEFAULT_TIMEOUT_S: i64 = 120;
pub const DEFAULT_MAX_OUTPUT_CHARS: i64 = 40_000;
const MAX_TIMEOUT_S: i64 = 86_400;
const CAPTURE_LIMIT: u64 = 4_000_000;
const CAPTURE_HALF: u64 = 2_000_000;
const POLL: Duration = Duration::from_millis(10);

/// The session state the Bash tool reads.
pub struct Bash {
    /// `$FREEHAND_SESSION`, passed to the command as `FREEHAND_SESSION`.
    pub session: PathBuf,
    /// The session's effective `config.json`.
    pub config: Map<String, Value>,
    /// The parent environment the shell policy filters; `None` reads the process environment each
    /// time a command runs, as the Python original does.
    pub environment: Option<Environment>,
}

impl Bash {
    pub fn new(session: impl Into<PathBuf>, config: Map<String, Value>) -> Self {
        Self {
            session: session.into(),
            config,
            environment: None,
        }
    }

    /// Fix the parent environment instead of reading the process environment per command.
    pub fn with_environment(mut self, environment: Environment) -> Self {
        self.environment = Some(environment);
        self
    }

    /// Run one `bash` call. A refusal is a model-visible result with no process started; an
    /// [`Error`] is a cancelled turn or a failure the caller reports as a failed tool call.
    pub fn run(
        &self,
        args: &Map<String, Value>,
        turn: u64,
        call: u64,
        hooks: &mut impl Hooks,
        cancel: &Cancel,
    ) -> Result<Outcome, Error> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let command = command_arg(args);
        let timeout = match timeout_arg(args, &self.config) {
            Ok(timeout) => timeout,
            Err(message) => return Ok(Outcome::Refused(message)),
        };
        let workdir = self.workdir();
        fs::create_dir_all(&workdir)?;
        let environment = self.command_environment();
        if let Some(reason) = hooks.pre_bash(&command).filter(|reason| !reason.is_empty()) {
            return Ok(Outcome::Refused(format!("bash: blocked by hook: {reason}")));
        }

        let started = Instant::now();
        let output_path = self.output_path(turn, call);
        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let prefix = format!("$ {command}\n");
        let mut capture = File::create(&output_path)?;
        capture.write_all(prefix.as_bytes())?;
        capture.flush()?;
        let stdout = capture.try_clone()?;
        let stderr = capture.try_clone()?;
        let mut child = Command::new(find_shell())
            .arg("-lc")
            .arg(&command)
            .current_dir(&workdir)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .env_clear()
            .envs(&environment)
            .process_group(0)
            .spawn()?;
        drop(capture);

        let stopped = wait(&mut child, Duration::from_secs(timeout as u64), cancel)?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let (exit_code, killed) = match stopped {
            Stopped::Finished(status) => (exit_code(&status), false),
            Stopped::TimedOut(status) => (exit_code(&status), true),
            Stopped::Cancelled => return Err(Error::Cancelled),
        };
        let duration_s = started.elapsed().as_secs_f64();
        hooks.post_bash(&command, exit_code, duration_s);

        let raw = read_capture(&output_path)?;
        let captured = String::from_utf8_lossy(&raw).into_owned();
        let text = captured.strip_prefix(&prefix).unwrap_or(&captured);
        let chars = text.chars().count();
        let shown = truncate_middle(text, self.max_output_chars(), Some(&output_path));
        let tail = if killed {
            format!("[killed after {timeout}s timeout]")
        } else {
            format!("[exit {exit_code}, {duration_s:.1}s]")
        };
        let text = if shown.trim().is_empty() {
            tail
        } else {
            format!("{}\n{tail}", shown.trim_end_matches('\n'))
        };
        Ok(Outcome::Ran(Run {
            text,
            exit_code,
            killed,
            duration_s,
            output_path,
            chars,
        }))
    }

    fn command_environment(&self) -> Environment {
        let parent = self.environment.clone().unwrap_or_else(|| {
            std::env::vars_os()
                .map(|(key, value)| (key.to_string_lossy().into_owned(), value))
                .collect()
        });
        let mut environment =
            shellenv::filter_env(&parent, self.config.get("shell_environment_policy"));
        environment.insert(
            "FREEHAND_SESSION".to_owned(),
            self.session.as_os_str().to_os_string(),
        );
        environment
    }

    fn workdir(&self) -> PathBuf {
        self.config
            .get("workdir")
            .filter(|value| shellenv::truthy(value))
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
            .map_or_else(|| PathBuf::from(DEFAULT_WORKDIR), PathBuf::from)
    }

    fn output_path(&self, turn: u64, call: u64) -> PathBuf {
        self.session
            .join("log")
            .join("outputs")
            .join(format!("t{turn:03}_c{call}.txt"))
    }

    fn max_output_chars(&self) -> i64 {
        match self.config.get("tool_output_max_chars") {
            Some(value) if shellenv::truthy(value) => {
                python_int(value).unwrap_or(DEFAULT_MAX_OUTPUT_CHARS)
            }
            _ => DEFAULT_MAX_OUTPUT_CHARS,
        }
    }
}

/// The human-side hook surface. `pre_bash` refuses a command with the reason the model sees;
/// `post_bash` is observational and its result is discarded, as in the Python original.
pub trait Hooks {
    fn pre_bash(&mut self, _command: &str) -> Option<String> {
        None
    }

    fn post_bash(&mut self, _command: &str, _exit_code: i32, _duration_s: f64) {}
}

impl Hooks for () {}

/// A command that ran, with the facts the journal records.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// What the model sees: captured output (middle-truncated) and the elapsed/status tail.
    pub text: String,
    pub exit_code: i32,
    pub killed: bool,
    pub duration_s: f64,
    /// The full capture, prefixed with `$ {command}`.
    pub output_path: PathBuf,
    /// Code points in the command's output before transcript truncation.
    pub chars: usize,
}

/// A tool result that did not start a process, or a command that ran.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The model sees this refusal; no command ran and no output file exists.
    Refused(String),
    Ran(Run),
}

#[derive(Debug)]
pub enum Error {
    /// The turn was cancelled while the command ran: its process group was killed and reaped.
    Cancelled,
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("cancelled"),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Cancelled => None,
            Self::Io(error) => Some(error),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Keep `limit` code points, split between the head and the tail, and name the full capture.
pub fn truncate_middle(text: &str, limit: i64, full_path: Option<&Path>) -> String {
    if limit <= 0 {
        return text.to_owned();
    }
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let length = text.chars().count();
    if length <= limit {
        return text.to_owned();
    }
    let head = limit / 2;
    let tail = limit - head;
    let where_ = full_path
        .map(|path| format!("; full output: {}", path.display()))
        .unwrap_or_default();
    let mut out = String::new();
    out.extend(text.chars().take(head));
    out.push_str(&format!(
        "\n…[{} chars truncated{}]…\n",
        length - head - tail,
        where_
    ));
    out.extend(text.chars().skip(length - tail));
    out
}

enum Stopped {
    Finished(ExitStatus),
    TimedOut(ExitStatus),
    Cancelled,
}

fn wait(child: &mut Child, limit: Duration, cancel: &Cancel) -> io::Result<Stopped> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Stopped::Finished(status));
        }
        if cancel.is_cancelled() {
            kill_group(child.id());
            child.wait()?;
            return Ok(Stopped::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            kill_group(child.id());
            let status = child.wait()?;
            return Ok(Stopped::TimedOut(status));
        }
        std::thread::sleep(POLL.min(deadline.saturating_duration_since(now)));
    }
}

/// SIGKILL the group led by `pid`. Errors are ignored like the Python original: a group that
/// already exited is the outcome the caller wanted.
fn kill_group(pid: u32) {
    // SAFETY: a negated pid addresses that process group; the child was started as its leader.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

fn exit_code(status: &ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| -status.signal().unwrap_or(0))
}

fn find_shell() -> PathBuf {
    which("bash")
        .or_else(|| which("sh"))
        .unwrap_or_else(|| PathBuf::from("bash"))
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/bin:/usr/bin"));
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if let Ok(metadata) = candidate.metadata()
            && metadata.is_file()
            && metadata.permissions().mode() & 0o111 != 0
        {
            return Some(candidate);
        }
    }
    None
}

fn read_capture(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut raw = Vec::new();
    if size <= CAPTURE_LIMIT {
        file.read_to_end(&mut raw)?;
        return Ok(raw);
    }
    raw.resize(CAPTURE_HALF as usize, 0);
    file.read_exact(&mut raw)?;
    raw.extend_from_slice(
        format!(
            "\n…[{} bytes omitted here; full output: {}]…\n",
            size - CAPTURE_LIMIT,
            path.display()
        )
        .as_bytes(),
    );
    file.seek(SeekFrom::Start(size - CAPTURE_HALF))?;
    file.read_to_end(&mut raw)?;
    Ok(raw)
}

fn command_arg(args: &Map<String, Value>) -> String {
    match args.get("command") {
        None | Some(Value::Null) => String::new(),
        Some(value) if !shellenv::truthy(value) => String::new(),
        Some(value) => shellenv::python_str(value),
    }
}

fn timeout_arg(args: &Map<String, Value>, config: &Map<String, Value>) -> Result<i64, String> {
    let raw = args
        .get("timeout_s")
        .filter(|value| !value.is_null())
        .or_else(|| {
            config
                .get("bash_timeout_s")
                .filter(|value| shellenv::truthy(value))
        })
        .cloned()
        .unwrap_or(Value::from(DEFAULT_TIMEOUT_S));
    let seconds = match &raw {
        Value::Bool(flag) => Some(f64::from(u8::from(*flag))),
        Value::Number(number) => number.as_f64(),
        Value::String(text) => python_float(text),
        _ => None,
    }
    .filter(|seconds| seconds.is_finite())
    .map(|seconds| seconds.trunc() as i64);
    let Some(seconds) = seconds else {
        return Err(format!(
            "bash: timeout_s must be a number of seconds, got {}; the command was not run",
            json_text(&raw)
        ));
    };
    if !(1..=MAX_TIMEOUT_S).contains(&seconds) {
        return Err(format!(
            "bash: timeout_s must be between 1 and 86400 seconds, got {seconds}; the command was not run"
        ));
    }
    Ok(seconds)
}

fn python_float(text: &str) -> Option<f64> {
    let text = text.trim();
    text.parse()
        .ok()
        .or_else(|| text.replace('_', "").parse().ok())
}

fn python_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => number.as_f64().map(|number| number as i64),
        Value::String(text) => text.trim().parse::<f64>().ok().map(|number| number as i64),
        _ => None,
    }
}

fn json_text(value: &Value) -> String {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned());
    text.chars().take(200).collect()
}
