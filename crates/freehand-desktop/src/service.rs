//! The CLI contract and the loopback calls the shell makes to the background server.
//!
//! `freehand web --background --json` prints one JSON line and exits; the daemon it leaves behind
//! serves `http://127.0.0.1:<port>/?token=...`. The shell never trusts a URL that is not exactly
//! that shape, and its small HTTP client only ever connects to 127.0.0.1.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use url::Url;

use crate::origin::{self, Origin};
use crate::recovery;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RESPONSE_MAX: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Address {
    pub url: Url,
    pub token: String,
    pub origin: Origin,
}

impl Address {
    pub fn parse(text: &str) -> Result<Self, String> {
        let url = Url::parse(text)
            .map_err(|_| "The CLI returned an invalid local service address.".to_owned())?;
        let (origin, token) = origin::service_origin(&url)?;
        if !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err("The CLI returned an invalid local service token.".to_owned());
        }
        Ok(Self { url, token, origin })
    }

    pub fn page(&self, hash: &str) -> Url {
        let mut url = self.url.clone();
        url.set_fragment(None);
        if let Some(fragment) = hash
            .strip_prefix('#')
            .filter(|fragment| !fragment.is_empty())
        {
            url.set_fragment(Some(fragment));
        }
        url
    }
}

/// The last session fragment of a page URL, `#session/s1`-style.
pub fn hash_of(url: &Url) -> String {
    url.fragment()
        .map(|fragment| format!("#{fragment}"))
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub struct Started {
    pub address: Address,
    pub stale: bool,
}

/// Parse the one JSON line `freehand web --background --json` prints.
pub fn parse_background(stdout: &str) -> Result<Started, String> {
    let line = stdout.lines().next().unwrap_or_default();
    let server: Value = serde_json::from_str(line)
        .map_err(|_| "The CLI returned an invalid local service address.".to_owned())?;
    let url = server
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| "The CLI returned an invalid local service address.".to_owned())?;
    let address = Address::parse(url)?;
    Ok(Started {
        address,
        stale: server.get("stale").and_then(Value::as_bool) == Some(true),
    })
}

/// Start or reuse the background server. The CLI exits after printing its one line; a detached
/// daemon keeps serving, which is what lets turns outlive the window.
pub fn start_server(bin: &Path, cwd: &Path, timeout: Duration) -> Result<Started, String> {
    let mut child = Command::new(bin)
        .args(["web", "--background", "--json"])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not start {}: {error}", bin.display()))?;

    let stdout = child.stdout.take().expect("stdout was piped");
    let stderr = child.stderr.take().expect("stderr was piped");
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let read = reader.read_line(&mut line);
        let _ = sender.send(if read.unwrap_or(0) == 0 {
            None
        } else {
            Some(line)
        });
        let _ = std::io::copy(&mut reader, &mut std::io::sink());
    });
    let tail = Arc::new(Mutex::new(Vec::new()));
    let stderr_tail = Arc::clone(&tail);
    thread::spawn(move || {
        let mut reader = stderr;
        let mut block = [0_u8; 8192];
        while let Ok(read) = reader.read(&mut block) {
            if read == 0 {
                break;
            }
            let mut tail = stderr_tail
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            tail.extend_from_slice(&block[..read]);
            if tail.len() > 4000 {
                let excess = tail.len() - 4000;
                tail.drain(..excess);
            }
        }
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.to_string());
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Local service startup timed out (45 seconds).".to_owned());
        }
        thread::sleep(Duration::from_millis(20));
    };

    let line = receiver
        .recv_timeout(Duration::from_millis(500))
        .ok()
        .flatten()
        .filter(|line| !line.trim().is_empty());
    let tail = tail.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let stderr = String::from_utf8_lossy(&tail).trim().to_owned();
    match line {
        Some(line) => parse_background(&line).map_err(|error| {
            if stderr.is_empty() {
                error
            } else {
                stderr.clone()
            }
        }),
        None => Err(if stderr.is_empty() {
            match status.code() {
                Some(code) => format!("freehand web --background exited with status {code}"),
                None => "freehand web --background exited without a status".to_owned(),
            }
        } else {
            stderr
        }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ping {
    /// The service answered and says a turn or terminal is running.
    Busy,
    /// The service answered and says nothing is running.
    Idle,
    /// The service answered but did not give a boolean.
    Unknown,
}

/// A failed heartbeat is `None`; `Ping::Idle` alone may replace an older, idle build.
pub fn ping(address: &Address) -> Option<Ping> {
    let (status, body) = request(address, "GET", "/api/ping", None).ok()?;
    if status != 200 {
        return None;
    }
    Some(match body.get("busy").and_then(Value::as_bool) {
        Some(true) => Ping::Busy,
        Some(false) => Ping::Idle,
        None => Ping::Unknown,
    })
}

/// Stop the background server. A busy server refuses with 409, matching `/api/shutdown`.
pub fn shutdown(address: &Address) -> Result<(), String> {
    let (status, body) = request(address, "POST", "/api/shutdown", Some(&json!({})))?;
    if status == 200 {
        return Ok(());
    }
    let error = body
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("The local service refused this operation.");
    Err(error.to_owned())
}

/// Replay the last-mile recovery copy after a new server answers, then acknowledge it.
pub fn replay_recovery(address: &Address, path: &Path) -> Result<(), String> {
    let changes = recovery::read(path);
    if changes.is_empty() {
        return Ok(());
    }
    let body = json!({ "changes": Value::Object(changes.clone()) });
    let (status, reply) = request(address, "POST", "/api/workbench/state", Some(&body))?;
    if status != 200 {
        let error = reply
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("The local service refused this operation.");
        return Err(error.to_owned());
    }
    recovery::ack(path, &changes)
}

fn request(
    address: &Address,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, Value), String> {
    let port = address
        .url
        .port()
        .ok_or_else(|| "The local service address has no port.".to_owned())?;
    let socket = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&socket, CONNECT_TIMEOUT)
        .map_err(|error| format!("The local service is not answering: {error}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(|error| error.to_string())?;
    let body = body.map(|body| body.to_string()).unwrap_or_default();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {}\r\nAccept: application/json\r\nConnection: close\r\n",
        address.token
    );
    if !body.is_empty() {
        head.push_str("Content-Type: application/json\r\n");
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(body.as_bytes()))
        .map_err(|error| format!("The local service is not answering: {error}"))?;

    let mut raw = Vec::new();
    stream
        .take(RESPONSE_MAX)
        .read_to_end(&mut raw)
        .map_err(|error| format!("The local service is not answering: {error}"))?;
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "The local service returned an invalid response.".to_owned())?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| "The local service returned an invalid response.".to_owned())?;
    let mut payload = raw[split + 4..].to_vec();
    if let Some(length) = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())
            .flatten()
    }) {
        payload.truncate(length);
    }
    let value = if payload.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&payload)
            .map_err(|_| "The local service returned invalid JSON.".to_owned())?
    };
    Ok((status, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_json_is_parsed_and_validated() {
        let started =
            parse_background("{\"url\":\"http://127.0.0.1:8123/?token=t\",\"stale\":true}\n")
                .unwrap();
        assert_eq!(started.address.url.port(), Some(8123));
        assert_eq!(started.address.token, "t");
        assert!(started.stale);
        assert!(parse_background("{\"url\":\"http://localhost:8123/?token=t\"}").is_err());
        for bad in [
            "not json",
            "{}",
            "{\"url\":\"https://127.0.0.1:8123/?token=t\"}",
            "{\"url\":\"http://127.0.0.1:8123/\"}",
            "{\"url\":\"http://127.0.0.1:8123/?token=t%0Aevil\"}",
        ] {
            assert!(parse_background(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn page_urls_keep_the_token_and_the_session_fragment() {
        let address = Address::parse("http://127.0.0.1:8123/?token=t").unwrap();
        assert_eq!(
            address.page("#session/s1").as_str(),
            "http://127.0.0.1:8123/?token=t#session/s1"
        );
        assert_eq!(address.page("").as_str(), "http://127.0.0.1:8123/?token=t");
        assert_eq!(hash_of(&address.page("#session/s1")), "#session/s1");
        assert_eq!(hash_of(&address.page("")), "");
    }
}
