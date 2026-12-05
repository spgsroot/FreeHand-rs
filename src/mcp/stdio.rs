//! The stdio transport: a server started as a process, one JSON message per line.
//!
//! Port of `Stdio` in `freehand/mcp.py`. The process gets the caller's environment plus the
//! spec's expanded `env` and its `cwd`; stdin, stdout and stderr are piped. One thread reads
//! stdout as JSON lines, another keeps the last 40 stderr lines (and stdout lines that are not
//! messages) for diagnostics. A client owns the process: closing the transport closes stdin,
//! waits three seconds and kills what is left, so a failed or abandoned call leaves no server.
//!
//! Values taken from the spec's `env` are redacted from the diagnostic tail, and the tail keeps
//! only its last 2000 characters, so a token printed by a server is not repeated to the person.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio as Process};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use super::{Error, Transport, expand, text};

const DIAGNOSTIC_LINES: usize = 40;
const DIAGNOSTIC_CHARS: usize = 2000;
const CLOSE_WAIT: Duration = Duration::from_secs(3);
const STOP_WAIT: Duration = Duration::from_secs(5);
const DRAIN_WAIT: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(10);

/// A server started as a process and spoken to over its standard input and output.
pub struct Stdio {
    child: Child,
    stdin: Option<ChildStdin>,
    inbox: Receiver<Option<Value>>,
    diagnostics: Arc<Mutex<VecDeque<String>>>,
    drained: Arc<AtomicBool>,
    secrets: Vec<String>,
    closed: bool,
}

impl Stdio {
    /// Start the command *spec* names; an `OSError` from the spawn becomes a [`Error`] naming the
    /// command line.
    pub fn spawn(spec: &Map<String, Value>) -> Result<Self, Error> {
        let argv = argv(spec);
        let program = argv.first().cloned().unwrap_or_default();
        let mut command = Command::new(&program);
        command
            .args(&argv[1..])
            .stdin(Process::piped())
            .stdout(Process::piped())
            .stderr(Process::piped());
        let mut secrets = Vec::new();
        if let Some(env) = spec.get("env").and_then(Value::as_object) {
            for (key, value) in env {
                let value = expand(value);
                if !value.is_empty() {
                    secrets.push(value.clone());
                }
                command.env(key, value);
            }
        }
        // Longest first so a secret that contains another is masked whole.
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        if let Some(cwd) = spec
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|cwd| !cwd.is_empty())
        {
            command.current_dir(cwd);
        }
        let mut child = command.spawn().map_err(|error| {
            Error::new(format!("could not start `{}` ({error})", argv.join(" ")))
        })?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let (sender, inbox) = mpsc::channel();
        let diagnostics = Arc::new(Mutex::new(VecDeque::new()));
        let drained = Arc::new(AtomicBool::new(false));
        read_messages(stdout, sender, Arc::clone(&diagnostics));
        read_diagnostics(stderr, Arc::clone(&diagnostics), Arc::clone(&drained));
        Ok(Self {
            child,
            stdin,
            inbox,
            diagnostics,
            drained,
            secrets,
            closed: false,
        })
    }

    /// Write one JSON message and a newline. A server that has stopped is reported with its tail.
    pub fn send(&mut self, message: &Value) -> Result<(), Error> {
        let mut line = serde_json::to_string(message).expect("a JSON value always serializes");
        line.push('\n');
        let written = match self.stdin.as_mut() {
            Some(stdin) => stdin
                .write_all(line.as_bytes())
                .and_then(|()| stdin.flush()),
            None => return Err(self.stopped()),
        };
        match written {
            Ok(()) => Ok(()),
            Err(_) => Err(Error::new(format!("the server stopped{}", self.said()))),
        }
    }

    /// The next message, waiting at most *timeout*. A timeout or EOF closes the process and keeps
    /// what it said, redacted, as the error's diagnostic tail.
    pub fn receive(&mut self, timeout: Duration) -> Result<Value, Error> {
        match self.inbox.recv_timeout(timeout) {
            Ok(Some(message)) => Ok(message),
            Ok(None) => Err(self.closed_output(timeout)),
            Err(RecvTimeoutError::Disconnected) => Err(self.stopped()),
            Err(RecvTimeoutError::Timeout) => {
                let error = Error::new(format!(
                    "no answer from the server in {} seconds{}",
                    timeout.as_secs_f64(),
                    self.said()
                ));
                self.close();
                Err(error)
            }
        }
    }

    /// Close stdin, wait [`CLOSE_WAIT`] for the server to exit, then kill it. Idempotent.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        drop(self.stdin.take());
        if wait(&mut self.child, CLOSE_WAIT).is_some() {
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn stopped(&mut self) -> Error {
        let status = self.exit_status();
        self.drain_diagnostics();
        Error::new(format!(
            "the server stopped (exit status {status}){}",
            self.said()
        ))
    }

    /// A server that ended its stdout may be exiting or may have closed only that pipe. Python
    /// gives it a moment to exit, so a live process is a transport error instead of a false status.
    fn closed_output(&mut self, timeout: Duration) -> Error {
        match wait(&mut self.child, timeout.min(Duration::from_millis(100))) {
            Some(status) => {
                self.drain_diagnostics();
                Error::new(format!(
                    "the server stopped (exit status {}){}",
                    status_text(status),
                    self.said()
                ))
            }
            None => Error::new(format!(
                "the server closed its output before replying{}",
                self.said()
            )),
        }
    }

    /// Reap the process, killing it if the stdout EOF did not come with an exit; return Python's
    /// `returncode` text (`3`, or `-9` for a signal).
    fn exit_status(&mut self) -> String {
        if let Some(status) = wait(&mut self.child, STOP_WAIT) {
            return status_text(status);
        }
        let _ = self.child.kill();
        match self.child.wait() {
            Ok(status) => status_text(status),
            Err(_) => "unknown".to_owned(),
        }
    }

    /// After the process is gone its stderr pipe closes; wait for the reader to reach EOF so the
    /// final lines are in the tail.
    fn drain_diagnostics(&self) {
        let deadline = Instant::now() + DRAIN_WAIT;
        while !self.drained.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(POLL);
        }
    }

    /// `; it said:` plus the last diagnostic lines, with the spec's `env` values redacted.
    fn said(&self) -> String {
        let diagnostics = match self.diagnostics.lock() {
            Ok(diagnostics) => diagnostics,
            Err(poisoned) => poisoned.into_inner(),
        };
        let joined = diagnostics
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        let tail = joined.trim();
        if tail.is_empty() {
            return String::new();
        }
        let mut hidden = tail.to_owned();
        for secret in &self.secrets {
            hidden = hidden.replace(secret.as_str(), "[redacted]");
        }
        format!("; it said:\n{}", last_chars(&hidden, DIAGNOSTIC_CHARS))
    }
}

impl Drop for Stdio {
    fn drop(&mut self) {
        self.close();
    }
}

impl Transport for Stdio {
    fn send(&mut self, message: &Value) -> Result<(), Error> {
        Stdio::send(self, message)
    }

    fn receive(&mut self, timeout: Duration) -> Result<Value, Error> {
        Stdio::receive(self, timeout)
    }

    fn close(&mut self) {
        Stdio::close(self);
    }
}

fn argv(spec: &Map<String, Value>) -> Vec<String> {
    let mut argv = vec![spec.get("command").map(text).unwrap_or_default()];
    if let Some(Value::Array(args)) = spec.get("args") {
        argv.extend(args.iter().map(text));
    }
    argv
}

fn read_messages(
    stdout: impl Read + Send + 'static,
    sender: Sender<Option<Value>>,
    diagnostics: Arc<Mutex<VecDeque<String>>>,
) {
    let _ = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&line);
                    let text = text.trim();
                    if text.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<Value>(text) {
                        Ok(message @ Value::Object(_)) => {
                            let _ = sender.send(Some(message));
                        }
                        _ => record(&diagnostics, text),
                    }
                }
                Err(_) => break,
            }
        }
        let _ = sender.send(None);
    });
}

fn read_diagnostics(
    stderr: impl Read + Send + 'static,
    diagnostics: Arc<Mutex<VecDeque<String>>>,
    drained: Arc<AtomicBool>,
) {
    let _ = thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&line);
                    record(&diagnostics, text.trim_end());
                }
                Err(_) => break,
            }
        }
        drained.store(true, Ordering::Release);
    });
}

fn record(diagnostics: &Mutex<VecDeque<String>>, line: &str) {
    let mut lines = match diagnostics.lock() {
        Ok(lines) => lines,
        Err(poisoned) => poisoned.into_inner(),
    };
    if lines.len() == DIAGNOSTIC_LINES {
        lines.pop_front();
    }
    lines.push_back(line.to_owned());
}

fn wait(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL),
            Ok(None) => return None,
            Err(_) => return None,
        }
    }
}

fn status_text(status: ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match status.code() {
        Some(code) => code.to_string(),
        None => status
            .signal()
            .map(|signal| format!("-{signal}"))
            .unwrap_or_else(|| "unknown".to_owned()),
    }
}

fn last_chars(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_owned();
    }
    text.chars().skip(count - limit).collect()
}
