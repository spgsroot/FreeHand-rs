//! A headless Chrome DevTools Protocol client for the native-page acceptance tests.
//!
//! Chrome is launched with a temporary profile; the page target is reached over a masked WebSocket text
//! connection using only the standard library plus this package's `base64` and `serde_json`. The client keeps the
//! `Runtime` exceptions and console errors the page reports and exposes the small input surface the acceptance
//! test uses: real pointer clicks, key events and inserted text.

#![allow(dead_code)]

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};

const START: Duration = Duration::from_secs(30);
const CALL: Duration = Duration::from_secs(45);
const POLL: Duration = Duration::from_millis(80);

/// Whether a missing browser is an error rather than a skip. CI sets this for the required browser gate.
pub fn require_browser() -> bool {
    matches!(
        env::var("FREEHAND_REQUIRE_BROWSER").as_deref(),
        Ok("1" | "true" | "yes" | "on")
    )
}

/// The executable to launch, or `None` when no browser is installed and a skip is allowed.
pub fn chrome_or_skip(what: &str) -> Option<PathBuf> {
    if let Some(chrome) = find_chrome() {
        return Some(chrome);
    }
    let message = format!(
        "{what}: Chrome/Chromium is not installed. Install Chrome or set FREEHAND_CHROME to its executable; \
set FREEHAND_REQUIRE_BROWSER=1 to fail instead of skipping."
    );
    if require_browser() {
        panic!("{message}");
    }
    eprintln!("skipping {message}");
    None
}

pub fn find_chrome() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = env::var_os("FREEHAND_CHROME") {
        candidates.push(PathBuf::from(path));
    }
    candidates.extend([
        PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
        PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
        PathBuf::from("/usr/bin/google-chrome"),
        PathBuf::from("/usr/bin/google-chrome-stable"),
        PathBuf::from("/usr/bin/chromium"),
        PathBuf::from("/usr/bin/chromium-browser"),
    ]);
    if let Some(paths) = env::var_os("PATH") {
        for directory in env::split_paths(&paths) {
            for name in [
                "google-chrome",
                "google-chrome-stable",
                "chromium",
                "chromium-browser",
            ] {
                candidates.push(directory.join(name));
            }
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

pub struct Chrome {
    child: Child,
    _profile: tempfile::TempDir,
    socket: Socket,
    next_id: u64,
    pub exceptions: Vec<String>,
    pub console_errors: Vec<String>,
}

impl Chrome {
    pub fn launch(chrome: &Path) -> Result<Self, String> {
        let profile = tempfile::Builder::new()
            .prefix("freehand-cdp-")
            .tempdir()
            .map_err(|error| format!("Chrome profile: {error}"))?;
        let mut command = Command::new(chrome);
        command
            .args([
                "--headless=new",
                "--remote-debugging-port=0",
                "--remote-allow-origins=*",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-gpu",
                "--js-flags=--stack-trace-limit=32",
                "--disable-extensions",
                "--window-size=1280,860",
                "--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,\
availablePointerTypes=4",
                "about:blank",
            ])
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if cfg!(target_os = "linux")
            && (env::var_os("CI").is_some() || env::var_os("FREEHAND_CHROME_NO_SANDBOX").is_some())
        {
            command.args(["--no-sandbox", "--disable-dev-shm-usage"]);
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("start {}: {error}", chrome.display()))?;
        let ws_url = match wait_ws_url(profile.path(), &mut child) {
            Ok(url) => url,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let socket = match Socket::connect(&ws_url) {
            Ok(socket) => socket,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let mut chrome = Self {
            child,
            _profile: profile,
            socket,
            next_id: 0,
            exceptions: Vec::new(),
            console_errors: Vec::new(),
        };
        chrome.call("Runtime.enable", json!({}))?;
        chrome.call("Page.enable", json!({}))?;
        chrome.call(
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled": true}),
        )?;
        chrome.call("Page.bringToFront", json!({}))?;
        chrome.call(
            "Emulation.setEmulatedMedia",
            json!({"features": [{"name": "prefers-reduced-motion", "value": "no-preference"}]}),
        )?;
        Ok(chrome)
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.socket
            .send(&json!({"id": id, "method": method, "params": params}))
            .map_err(|error| format!("CDP {method}: {error}"))?;
        loop {
            let message = self
                .socket
                .recv()
                .map_err(|error| format!("CDP {method}: {error}"))?;
            if let Some(event) = message.get("method").and_then(Value::as_str) {
                self.record(event, message.get("params").cloned().unwrap_or(Value::Null));
                continue;
            }
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                return Err(format!("CDP {method} failed: {error}"));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    pub fn eval(&mut self, expression: &str) -> Result<Value, String> {
        let result = self.call(
            "Runtime.evaluate",
            json!({"expression": expression, "awaitPromise": true, "returnByValue": true}),
        )?;
        if let Some(details) = result.get("exceptionDetails") {
            return Err(format!("JS eval error: {details}"));
        }
        Ok(result
            .get("result")
            .and_then(|value| value.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub fn wait_for(&mut self, expression: &str, timeout: Duration) -> Result<Value, String> {
        let deadline = Instant::now() + timeout;
        let mut last = String::new();
        while Instant::now() < deadline {
            match self.eval(expression) {
                Ok(value) if truthy(&value) => return Ok(value),
                Ok(_) => {}
                Err(error) => {
                    last = error.clone();
                    if !is_navigation_error(&error) {
                        return Err(error);
                    }
                }
            }
            thread::sleep(POLL);
        }
        let state = self
            .eval(
                "[document.getElementById('notice')?.textContent || '', \
document.activeElement?.id || '']",
            )
            .unwrap_or(Value::Null);
        Err(format!(
            "timed out waiting for: {expression} (notice, focus: {state}; JS errors: {:?}; last: {last})",
            self.exceptions
        ))
    }

    pub fn navigate(&mut self, url: &str) -> Result<(), String> {
        self.call("Page.navigate", json!({"url": url}))?;
        self.wait_for(
            "document.readyState === 'complete' && Boolean(document.getElementById('app'))",
            Duration::from_secs(20),
        )?;
        Ok(())
    }

    pub fn click(&mut self, selector: &str) -> Result<(), String> {
        const HIT: &str = r#"(async () => {
  let node = document.querySelector(SELECTOR);
  if (!node) return null;
  const settling = node.getAnimations().filter(a => {
    const end = a.effect?.getComputedTiming().endTime;
    const target = a.effect?.target;
    return a.playState === 'running' && Number.isFinite(end) && end <= 1000
      && target?.contains?.(node) && getComputedStyle(target).transform !== 'none';
  });
  if (settling.length) await Promise.all(settling.map(a => a.finished.catch(() => {})));
  node = document.querySelector(SELECTOR);
  if (!node || !node.checkVisibility() || node.disabled) return null;
  node.scrollIntoView({block: 'nearest', inline: 'nearest'});
  // A control that is still settling when the point is measured can move before the press arrives,
  // and a click whose press and release land on different elements never reaches the control.
  let r = node.getBoundingClientRect();
  for (let tries = 0; tries < 12; tries++) {
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    node = document.querySelector(SELECTOR);
    if (!node || !node.checkVisibility() || node.disabled) return null;
    const next = node.getBoundingClientRect();
    const stable = next.x === r.x && next.y === r.y && next.width === r.width && next.height === r.height;
    r = next;
    if (stable) break;
  }
  for (const fx of [.5, .1, .9]) for (const fy of [.5, .1, .9]) {
    const x = r.x + r.width * fx, y = r.y + r.height * fy;
    if (node.contains(document.elementFromPoint(x, y))) {
      window.__pressTarget = null;
      document.addEventListener("mousedown", (event) => { window.__pressTarget = event.target; },
        {capture: true, once: true});
      return [x, y, r.x, r.y, r.width, r.height];
    }
  }
  return null;
})()"#;
        let script = HIT.replace("SELECTOR", &json!(selector).to_string());
        for attempt in 0..2 {
            let point = self.eval(&script)?;
            let x = point[0]
                .as_f64()
                .ok_or_else(|| format!("control is hidden, disabled or covered: {selector}"))?;
            let y = point[1]
                .as_f64()
                .ok_or_else(|| format!("control is hidden, disabled or covered: {selector}"))?;
            self.call(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": x, "y": y}),
            )?;
            self.call(
                "Input.dispatchMouseEvent",
                json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1}),
            )?;
            // The press can land on another element when the page settles under the pointer, and a
            // press already under way can see the control move before the release.
            const HELD: &str = r#"(() => {
  const node = document.querySelector(__SELECTOR__);
  const x = __X__, y = __Y__;
  const pressed = window.__pressTarget;
  const hit = Boolean(node && pressed && (node === pressed || node.contains(pressed)));
  if (!node || !node.checkVisibility() || node.disabled || !hit) return [false, x, y];
  const r = node.getBoundingClientRect();
  const moved = Math.abs(r.x - __RX__) > .5 || Math.abs(r.y - __RY__) > .5
    || Math.abs(r.width - __RW__) > .5 || Math.abs(r.height - __RH__) > .5;
  if (!moved) return [true, x, y];
  for (const fx of [.5, .1, .9]) for (const fy of [.5, .1, .9]) {
    const px = r.x + r.width * fx, py = r.y + r.height * fy;
    if (node.contains(document.elementFromPoint(px, py))) return [true, px, py];
  }
  return [true, x, y];
})()"#;
            let held = HELD
                .replace("__SELECTOR__", &json!(selector).to_string())
                .replace("__RX__", &point[2].to_string())
                .replace("__RY__", &point[3].to_string())
                .replace("__RW__", &point[4].to_string())
                .replace("__RH__", &point[5].to_string())
                .replace("__X__", &x.to_string())
                .replace("__Y__", &y.to_string());
            let outcome = self.eval(&held)?;
            if outcome[0].as_bool().unwrap_or(false) {
                self.call(
                    "Input.dispatchMouseEvent",
                    json!({"type": "mouseReleased", "x": outcome[1], "y": outcome[2],
                           "button": "left", "clickCount": 1}),
                )?;
                return Ok(());
            }
            // Cancel the press on the other element, then measure the control again.
            self.call(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseReleased", "x": -1, "y": -1, "button": "left", "clickCount": 1}),
            )?;
            if attempt == 1 {
                return Err(format!(
                    "the control moved away from the pointer: {selector}"
                ));
            }
        }
        Ok(())
    }

    pub fn key(&mut self, name: &str, modifiers: u8) -> Result<(), String> {
        let code = match name {
            "Tab" => 9,
            "Enter" => 13,
            "Escape" => 27,
            "Home" => 36,
            "End" => 35,
            "ArrowLeft" => 37,
            "ArrowUp" => 38,
            "ArrowRight" => 39,
            "ArrowDown" => 40,
            single if single.len() == 1 => single.to_ascii_uppercase().as_bytes()[0] as u32,
            _ => 0,
        };
        let physical = if name.len() == 1 && name.chars().all(char::is_alphabetic) {
            format!("Key{}", name.to_ascii_uppercase())
        } else {
            name.to_owned()
        };
        for kind in ["keyDown", "keyUp"] {
            let mut event = json!({
                "type": kind, "key": name, "code": physical,
                "windowsVirtualKeyCode": code, "modifiers": modifiers,
            });
            if kind == "keyDown" && modifiers & 0b111 == 0 {
                if name == "Enter" {
                    event["text"] = json!("\r");
                } else if name.len() == 1 {
                    event["text"] = json!(name);
                }
            }
            self.call("Input.dispatchKeyEvent", event)?;
        }
        Ok(())
    }

    pub fn insert_text(&mut self, text: &str) -> Result<(), String> {
        self.call("Input.insertText", json!({"text": text}))?;
        Ok(())
    }

    pub fn enter_text(&mut self, text: &str, replace: bool) -> Result<(), String> {
        for _ in 0..3 {
            let before = self
                .eval("document.getElementById('input').value")?
                .as_str()
                .unwrap_or_default()
                .to_owned();
            self.click("#input")?;
            if self
                .wait_for(
                    "document.activeElement === document.getElementById('input')",
                    Duration::from_secs(5),
                )
                .is_err()
            {
                self.eval("document.getElementById('input').focus()")?;
            }
            if replace {
                self.call(
                    "Input.dispatchKeyEvent",
                    json!({"type": "keyDown", "commands": ["selectAll"]}),
                )?;
            }
            self.insert_text(text)?;
            let expected = if replace {
                text.to_owned()
            } else {
                format!("{before}{text}")
            };
            if self
                .eval("document.getElementById('input').value")?
                .as_str()
                == Some(expected.as_str())
            {
                return Ok(());
            }
        }
        Err(format!("the input did not take {text:?}"))
    }

    fn record(&mut self, event: &str, params: Value) {
        match event {
            "Runtime.exceptionThrown" => {
                let details = params
                    .get("exceptionDetails")
                    .cloned()
                    .unwrap_or(Value::Null);
                let description = details
                    .get("exception")
                    .and_then(|exception| exception.get("description"))
                    .or_else(|| details.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown exception");
                self.exceptions.push(description.to_owned());
            }
            "Runtime.consoleAPICalled"
                if params.get("type").and_then(Value::as_str) == Some("error") =>
            {
                let text = params
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|args| {
                        args.iter()
                            .map(|arg| {
                                arg.get("value")
                                    .and_then(Value::as_str)
                                    .or_else(|| arg.get("description").and_then(Value::as_str))
                                    .unwrap_or("")
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                self.console_errors.push(text);
            }
            _ => {}
        }
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn is_navigation_error(error: &str) -> bool {
    [
        "Inspected target navigated",
        "Execution context was destroyed",
        "Cannot find context",
        "Cannot find default execution context",
    ]
    .iter()
    .any(|needle| error.contains(needle))
}

fn wait_ws_url(profile: &Path, child: &mut Child) -> Result<String, String> {
    let port_file = profile.join("DevToolsActivePort");
    let deadline = Instant::now() + START;
    let mut port = None;
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(&port_file)
            && let Some(line) = text.lines().next()
            && let Ok(value) = line.trim().parse::<u16>()
        {
            port = Some(value);
            break;
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|error| format!("Chrome status: {error}"))?
        {
            return Err(format!("Chrome exited early: {status}"));
        }
        thread::sleep(Duration::from_millis(50));
    }
    let port = port.ok_or_else(|| "Chrome did not write DevToolsActivePort".to_owned())?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut last = String::new();
    while Instant::now() < deadline {
        match get_json(port, "/json/list") {
            Ok(targets) => {
                if let Some(url) = targets.as_array().and_then(|targets| {
                    targets.iter().find_map(|target| {
                        (target.get("type").and_then(Value::as_str) == Some("page"))
                            .then(|| target.get("webSocketDebuggerUrl").and_then(Value::as_str))
                            .flatten()
                    })
                }) {
                    return Ok(url.to_owned());
                }
                last = format!("no page target in {targets}");
            }
            Err(error) => last = error.to_string(),
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "Chrome page target did not appear on {port}: {last}"
    ))
}

fn get_json(port: u16, path: &str) -> io::Result<Value> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                raw.extend_from_slice(&chunk[..read]);
                if let Some((end, expected)) = http_body(&raw)?
                    && raw.len() >= end + expected
                {
                    break;
                }
            }
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut =>
            {
                break;
            }
            Err(error) => return Err(error),
        }
    }
    let end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the DevTools HTTP answer"))?
        + 4;
    let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
    let mut body = raw[end..].to_vec();
    if head.contains("transfer-encoding: chunked") {
        body = dechunk(&body)?;
    }
    serde_json::from_slice(&body).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn http_body(raw: &[u8]) -> io::Result<Option<(usize, usize)>> {
    let Some(end) = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|end| end + 4)
    else {
        return Ok(None);
    };
    let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
    if head.contains("transfer-encoding: chunked") {
        return Ok(None);
    }
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok());
    Ok(length.map(|length| (end, length)))
}
fn dechunk(mut data: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = data
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "a chunk length"))?;
        let text = std::str::from_utf8(&data[..line_end]).unwrap_or("0");
        let size = usize::from_str_radix(text.split(';').next().unwrap_or("0").trim(), 16)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if data.len() < size + 2 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "a chunk"));
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

struct Socket {
    stream: TcpStream,
    buffer: Vec<u8>,
}

impl Socket {
    fn connect(url: &str) -> Result<Self, String> {
        let rest = url
            .strip_prefix("ws://")
            .ok_or_else(|| format!("not a ws:// URL: {url}"))?;
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        let (host, port) = authority
            .rsplit_once(':')
            .ok_or_else(|| format!("no port in {authority}"))?;
        let mut stream = TcpStream::connect((
            host,
            port.parse::<u16>().map_err(|error| error.to_string())?,
        ))
        .map_err(|error| format!("connect to Chrome: {error}"))?;
        stream
            .set_read_timeout(Some(CALL))
            .map_err(|error| error.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .map_err(|error| error.to_string())?;
        let key = handshake_key();
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| error.to_string())?;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            stream
                .read_exact(&mut byte)
                .map_err(|error| error.to_string())?;
            head.push(byte[0]);
            if head.len() > 64 * 1024 {
                return Err("the DevTools handshake is too large".to_owned());
            }
        }
        let head = String::from_utf8_lossy(&head);
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(0);
        if status != 101 {
            return Err(format!("the DevTools handshake answered HTTP {status}"));
        }
        Ok(Self {
            stream,
            buffer: Vec::new(),
        })
    }

    fn send(&mut self, value: &Value) -> io::Result<()> {
        self.send_text(&value.to_string())
    }

    fn send_text(&mut self, text: &str) -> io::Result<()> {
        self.send_frame(0x1, text.as_bytes())
    }

    fn recv(&mut self) -> io::Result<Value> {
        let text = self.recv_text()?;
        serde_json::from_str(&text)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    fn recv_text(&mut self) -> io::Result<String> {
        let mut data = Vec::new();
        loop {
            let (fin, opcode, payload) = self.frame()?;
            match opcode {
                0x1 | 0x0 => {
                    data = if opcode == 0x1 {
                        payload
                    } else {
                        let mut joined = data;
                        joined.extend(payload);
                        joined
                    };
                    if fin {
                        return String::from_utf8(data)
                            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error));
                    }
                }
                0x9 => self.send_frame(0xA, &payload)?,
                0xA => {}
                0x8 => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "the DevTools WebSocket closed",
                    ));
                }
                _ => {}
            }
        }
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mask = frame_mask().to_be_bytes();
        let length = payload.len();
        let mut frame = Vec::with_capacity(length + 14);
        frame.push(0x80 | opcode);
        if length < 126 {
            frame.push(0x80 | length as u8);
        } else if length <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ mask[index % 4]),
        );
        self.stream.write_all(&frame)
    }

    fn frame(&mut self) -> io::Result<(bool, u8, Vec<u8>)> {
        let first = self.byte()?;
        let second = self.byte()?;
        let fin = first & 0x80 != 0;
        let opcode = first & 0x0f;
        let masked = second & 0x80 != 0;
        let mut length = (second & 0x7f) as usize;
        if length == 126 {
            let bytes = self.take(2)?;
            length = u16::from_be_bytes([bytes[0], bytes[1]]) as usize;
        } else if length == 127 {
            let bytes = self.take(8)?;
            length = u64::from_be_bytes(bytes.try_into().expect("eight bytes")) as usize;
        }
        let mask = if masked { Some(self.take(4)?) } else { None };
        let mut payload = self.take(length)?;
        if let Some(mask) = mask {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        Ok((fin, opcode, payload))
    }

    fn byte(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn take(&mut self, length: usize) -> io::Result<Vec<u8>> {
        while self.buffer.len() < length {
            let mut chunk = [0u8; 8192];
            let read = self.stream.read(&mut chunk)?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the DevTools WebSocket ended",
                ));
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
        let out = self.buffer[..length].to_vec();
        self.buffer.drain(..length);
        Ok(out)
    }
}

fn handshake_key() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seed = nanos ^ ((std::process::id() as u128) << 64) ^ ((frame_mask() as u128) << 32);
    let mut bytes = [0u8; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = (seed >> ((index % 16) * 8)) as u8 ^ (index as u8).wrapping_mul(31);
    }
    BASE64.encode(bytes)
}

fn frame_mask() -> u32 {
    static MASK: AtomicU32 = AtomicU32::new(0x9e37_79b9);
    MASK.fetch_add(0x9e37_79b9, Ordering::Relaxed)
}
