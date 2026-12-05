//! Live session routes over the native binary, a temporary profile and a scripted localhost
//! provider. No real profile, credential, model or provider is touched.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use freehand::storage::session_lock;
use serde_json::{Value, json};

#[path = "support/ws.rs"]
mod ws;

const TIMEOUT: Duration = Duration::from_secs(10);

struct Workspace {
    _root: tempfile::TempDir,
    home: PathBuf,
    project: PathBuf,
}

impl Workspace {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("profile");
        let project = root.path().join("work");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&project).unwrap();
        Self {
            _root: root,
            home,
            project,
        }
    }

    fn project_path(&self) -> PathBuf {
        fs::canonicalize(&self.project).unwrap()
    }

    fn set_session_titles(&self, value: &str) {
        let path = self.home.join("config.json");
        let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        config["session_titles"] = json!(value);
        fs::write(path, config.to_string()).unwrap();
    }

    fn write_settings(&self, api_base: &str) {
        fs::write(
            self.home.join("config.json"),
            json!({
                "provider": "openai-responses",
                "api_base": api_base,
                "model": "fixture-model",
                "session_titles": "off",
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            self.home.join("auth.json"),
            json!({"api_keys": {"OPENAI_API_KEY": "sk-fixture-not-a-real-key"}}).to_string(),
        )
        .unwrap();
    }
}

#[derive(Debug, Clone)]
struct Captured {
    path: String,
    headers: Vec<(String, String)>,
    body: Value,
}

impl Captured {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

enum Reply {
    Stream(Value),
    Gate {
        release: Arc<AtomicBool>,
        response: Value,
    },
    Hold,
}

struct Scripted {
    url: String,
    captured: Arc<Mutex<Vec<Captured>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Scripted {
    fn start(script: Vec<Reply>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture");
        listener.set_nonblocking(true).expect("nonblocking fixture");
        let url = format!("http://{}", listener.local_addr().expect("fixture address"));
        let captured = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let captured = Arc::clone(&captured);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                let mut answered = 0;
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(TIMEOUT));
                            let _ = stream.set_write_timeout(Some(TIMEOUT));
                            let Ok(hit) = read_request(&mut stream) else {
                                continue;
                            };
                            captured.lock().expect("capture lock").push(hit);
                            if answered < script.len() {
                                match &script[answered] {
                                    Reply::Stream(response) => {
                                        write_stream(&mut stream, response);
                                    }
                                    Reply::Gate { release, response } => {
                                        while !stop.load(Ordering::Relaxed)
                                            && !release.load(Ordering::Relaxed)
                                        {
                                            thread::sleep(Duration::from_millis(10));
                                        }
                                        if !stop.load(Ordering::Relaxed) {
                                            write_stream(&mut stream, response);
                                        }
                                    }
                                    Reply::Hold => {
                                        for _ in 0..1000 {
                                            if stop.load(Ordering::Relaxed) {
                                                break;
                                            }
                                            thread::sleep(Duration::from_millis(10));
                                        }
                                    }
                                }
                                answered += 1;
                            } else {
                                write_json(
                                    &mut stream,
                                    500,
                                    &json!({"error": {"message": "unexpected request"}}),
                                );
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            url,
            captured,
            stop,
            thread: Some(thread),
        }
    }

    fn api_base(&self) -> String {
        format!("{}/v1", self.url)
    }

    fn requests(&self) -> Vec<Captured> {
        self.captured.lock().expect("capture lock").clone()
    }
}

impl Drop for Scripted {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> io::Result<Captured> {
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
        if head.len() > 64 * 1024 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request head"));
        }
    }
    let head = String::from_utf8(head)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split(' ');
    let _method = request_line.next().unwrap_or_default();
    let path = request_line.next().unwrap_or_default().to_owned();
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "header"))?;
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0_u8; length];
    stream.read_exact(&mut body)?;
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Ok(Captured {
        path,
        headers,
        body,
    })
}

fn write_head(stream: &mut TcpStream, status: u16, headers: &[(&str, &str)]) {
    let mut head = format!("HTTP/1.1 {status} X\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
}

fn write_event(stream: &mut TcpStream, event: &Value) {
    let kind = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("message");
    let line = format!("event: {kind}\ndata: {event}\n\n");
    let _ = stream.write_all(line.as_bytes());
}

fn write_stream(stream: &mut TcpStream, response: &Value) {
    write_head(
        stream,
        200,
        &[
            ("Content-Type", "text/event-stream"),
            ("Connection", "close"),
        ],
    );
    let id = response.get("id").and_then(Value::as_str).unwrap_or("resp");
    write_event(
        stream,
        &json!({"type": "response.created", "response": {"id": id, "status": "in_progress", "output": []}}),
    );
    if let Some(output) = response.get("output").and_then(Value::as_array) {
        for (index, item) in output.iter().enumerate() {
            write_event(
                stream,
                &json!({"type": "response.output_item.done", "output_index": index, "item": item}),
            );
        }
    }
    let mut final_response = response.clone();
    final_response["output"] = json!([]);
    write_event(
        stream,
        &json!({"type": "response.completed", "response": final_response}),
    );
    let _ = stream.flush();
}

fn write_json(stream: &mut TcpStream, status: u16, body: &Value) {
    let body = body.to_string();
    write_head(
        stream,
        status,
        &[
            ("Content-Type", "application/json"),
            ("Content-Length", &body.len().to_string()),
            ("Connection", "close"),
        ],
    );
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn tool_response(arguments: Value) -> Value {
    json!({
        "id": "resp-tool",
        "status": "completed",
        "model": "fixture-model",
        "output": [
            {"type": "message", "id": "msg_1", "role": "assistant", "content": [
                {"type": "output_text", "text": "Working.", "annotations": []}
            ]},
            {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "bash",
             "arguments": arguments.to_string()}
        ],
        "usage": {"input_tokens": 10, "output_tokens": 5}
    })
}

fn reply_response(text: &str) -> Value {
    json!({
        "id": "resp-reply",
        "status": "completed",
        "model": "fixture-model",
        "output": [{"type": "message", "id": "msg_2", "role": "assistant", "content": [
            {"type": "output_text", "text": text, "annotations": []}
        ]}],
        "usage": {"input_tokens": 20, "output_tokens": 8}
    })
}

struct Web {
    child: Child,
    port: u16,
    token: String,
}

impl Web {
    fn start(home: &Path, project: &Path) -> Self {
        Self::start_with_env(home, project, &[])
    }

    fn start_with_env(home: &Path, project: &Path, envs: &[(&str, &str)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_freehand"));
        command
            .env("FREEHAND_HOME", home)
            .env_remove("OPENAI_API_KEY")
            .env_remove("ANTHROPIC_API_KEY")
            .current_dir(project)
            .args(["web", "--json", "--no-open"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (name, value) in envs {
            command.env(name, value);
        }
        let mut child = command.spawn().expect("spawn the native CLI");
        let stdout = child.stdout.take().expect("the address line");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).expect("the address line");
        let value: Value = serde_json::from_str(line.trim()).expect("one JSON address line");
        let url = value["url"].as_str().expect("the address").to_owned();
        let rest = url
            .strip_prefix("http://127.0.0.1:")
            .expect("a loopback address");
        let (authority, query) = rest.split_once('/').expect("a path");
        let port: u16 = authority.parse().expect("a port");
        let token = query
            .strip_prefix("?token=")
            .expect("the per-server token")
            .to_owned();
        let web = Self { child, port, token };
        web.wait_until_listening();
        web
    }

    fn wait_until_listening(&self) {
        let address = format!("127.0.0.1:{}", self.port).parse().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if TcpStream::connect_timeout(&address, Duration::from_millis(50)).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("the native server did not start listening");
    }

    fn get(&self, path: &str) -> Answer {
        self.request("GET", path, None, &[])
    }

    fn post(&self, path: &str, body: &Value) -> Answer {
        self.request("POST", path, Some(body), &[])
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        extra: &[(&str, &str)],
    ) -> Answer {
        request_at(self.port, &self.token, method, path, body, extra)
    }
}

fn request_at(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    extra: &[(&str, &str)],
) -> Answer {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\
Connection: close\r\n"
    );
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    let mut bytes = head.into_bytes();
    if let Some(body) = body {
        let body = body.to_string();
        bytes.extend_from_slice(
            format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        );
    } else {
        bytes.extend_from_slice(b"\r\n");
    }
    stream.write_all(&bytes).expect("write request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    parse(&raw)
}

impl Drop for Web {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Answer {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| {
            panic!(
                "status {} body {}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

fn parse(raw: &[u8]) -> Answer {
    let end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("a complete HTTP response")
        + 4;
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    Answer {
        status,
        headers,
        body: raw[end..].to_vec(),
    }
}

struct Sse {
    id: Option<u64>,
    data: Value,
}

struct Stream {
    reader: BufReader<TcpStream>,
    pending: Vec<u8>,
    chunk_left: usize,
    chunked: bool,
}

impl Stream {
    fn open(web: &Web, path: &str, last_event_id: Option<u64>) -> Self {
        let mut stream = TcpStream::connect(("127.0.0.1", web.port)).expect("connect stream");
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut head = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n\
Accept: text/event-stream\r\nConnection: keep-alive\r\n",
            web.port, web.token
        );
        if let Some(id) = last_event_id {
            head.push_str(&format!("Last-Event-ID: {id}\r\n"));
        }
        head.push_str("\r\n");
        stream
            .write_all(head.as_bytes())
            .expect("write stream request");
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).expect("status line");
        assert!(line.contains("200"), "{line}");
        let mut chunked = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).expect("header line");
            if header == "\r\n" || header == "\n" || header.is_empty() {
                break;
            }
            let lower = header.to_ascii_lowercase();
            if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
                chunked = true;
            }
        }
        Self {
            reader,
            pending: Vec::new(),
            chunk_left: 0,
            chunked,
        }
    }

    fn read_more(&mut self) -> bool {
        if !self.chunked {
            let mut buf = [0_u8; 8192];
            return match self.reader.read(&mut buf) {
                Ok(0) | Err(_) => false,
                Ok(read) => {
                    self.pending.extend_from_slice(&buf[..read]);
                    true
                }
            };
        }
        if self.chunk_left == 0 {
            let mut line = String::new();
            if self.reader.read_line(&mut line).unwrap_or(0) == 0 {
                return false;
            }
            let Ok(size) = usize::from_str_radix(line.trim(), 16) else {
                return false;
            };
            if size == 0 {
                return false;
            }
            self.chunk_left = size;
        }
        let mut buf = vec![0_u8; self.chunk_left];
        if self.reader.read_exact(&mut buf).is_err() {
            return false;
        }
        self.pending.extend_from_slice(&buf);
        self.chunk_left = 0;
        let mut crlf = [0_u8; 2];
        if self.reader.read_exact(&mut crlf).is_err() {
            return false;
        }
        true
    }

    fn next(&mut self) -> Option<Sse> {
        loop {
            if let Some(end) = self.pending.windows(2).position(|window| window == b"\n\n") {
                let frame: Vec<u8> = self.pending.drain(..end + 2).collect();
                let text = String::from_utf8_lossy(&frame);
                let mut id = None;
                let mut data = String::new();
                for line in text.lines() {
                    if let Some(value) = line.strip_prefix("id: ") {
                        id = value.trim().parse().ok();
                    } else if let Some(value) = line.strip_prefix("data: ") {
                        data.push_str(value);
                    }
                }
                if data.is_empty() {
                    continue;
                }
                return Some(Sse {
                    id,
                    data: serde_json::from_str(&data).expect("SSE data is JSON"),
                });
            }
            if !self.read_more() {
                return None;
            }
        }
    }

    fn wait_for(&mut self, kind: &str) -> Sse {
        for _ in 0..200 {
            let event = self.next().expect("the event stream ended");
            if event.data.get("type").and_then(Value::as_str) == Some(kind) {
                return event;
            }
        }
        panic!("no {kind} event");
    }
}

fn create_session(web: &Web, project: &Path) -> String {
    let trusted = web.post("/api/trust", &json!({"cwd": project, "trusted": true}));
    assert_eq!(trusted.status, 200, "{}", trusted.text());
    let created = web.post("/api/sessions", &json!({"cwd": project}));
    assert_eq!(created.status, 200, "{}", created.text());
    created.json()["id"]
        .as_str()
        .expect("a session id")
        .to_owned()
}

/// A local Git repository for a real snapshot store, with background maintenance off so the
/// project's object store stays byte-for-byte unchanged.
fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
        ])
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn project_repository(workspace: &Workspace) -> PathBuf {
    let project = workspace.project_path();
    git(&project, &["init", "-q"]);
    fs::write(project.join("a.txt"), "original\n").unwrap();
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-qm", "initial"]);
    project
}

fn session_dir(workspace: &Workspace, id: &str) -> PathBuf {
    workspace.home.join("sessions").join(id)
}

fn send_and_wait(web: &Web, id: &str, text: &str) -> Vec<Value> {
    let mut stream = Stream::open(web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": text}),
    );
    assert_eq!(sent.status, 200, "{}", sent.text());
    assert_eq!(sent.json()["result"], "started");
    let mut events = Vec::new();
    loop {
        let event = stream.next().expect("the event stream ended");
        let done = event.data["type"] == "idle";
        events.push(event.data);
        if done {
            break;
        }
    }
    events
}

fn users(history: &[Value]) -> Vec<String> {
    history
        .iter()
        .filter(|event| event["type"] == "user")
        .filter_map(|event| event["text"].as_str().map(str::to_owned))
        .collect()
}

fn transcript_texts(dir: &Path) -> Vec<String> {
    let value: Value =
        serde_json::from_slice(&fs::read(dir.join("transcript.json")).unwrap()).unwrap();
    value["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .flat_map(|item| match item["content"].clone() {
            Value::String(text) => vec![text],
            Value::Array(parts) => parts
                .into_iter()
                .filter_map(|part| part["text"].as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn trust_create_message_tool_reply_replay_and_history() {
    let provider = Scripted::start(vec![
        Reply::Stream(tool_response(json!({
            "command": "printf 'from the fixture' > note.txt && cat note.txt; exit 7",
            "description": "Write the note"
        }))),
        Reply::Stream(reply_response("The note is written.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();

    let refused = web.post("/api/sessions", &json!({"cwd": project}));
    assert_eq!(refused.status, 409, "{}", refused.text());
    assert_eq!(refused.json()["code"], "needs_trust");
    assert_eq!(
        refused.json()["project"],
        project.to_string_lossy().as_ref()
    );

    let id = create_session(&web, &project);
    let loaded = web.get(&format!("/api/sessions/{id}"));
    assert_eq!(loaded.status, 200);
    assert_eq!(loaded.json()["state"]["busy"], false);
    assert_eq!(loaded.json()["history"], json!([]));

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    let hello = stream.next().expect("hello");
    assert_eq!(hello.data["type"], "hello");
    assert_eq!(hello.data["state"]["id"], id);
    assert_eq!(hello.data["state"]["busy"], false);
    assert_eq!(hello.data["resumed"], false);
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Write the note."}),
    );
    assert_eq!(sent.status, 200, "{}", sent.text());
    assert_eq!(sent.json()["result"], "started");

    let user = stream.wait_for("user");
    assert_eq!(user.data["text"], "Write the note.");
    assert_eq!(user.data["n"], 0);
    let last = user.id.expect("the user event has a sequence");
    drop(stream);
    let ping = web.get("/api/ping");
    assert_eq!(ping.status, 200, "{}", ping.text());

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), Some(last));
    let hello = stream.next().expect("hello");
    assert_eq!(hello.data["resumed"], true);

    let mut events = Vec::new();
    loop {
        let event = stream.next().expect("the event stream ended");
        let done = event.data["type"] == "idle";
        events.push(event.data);
        if done {
            break;
        }
    }
    let idle = events.last().expect("the idle event");
    assert_eq!(idle["type"], "idle");
    assert_eq!(idle["state"]["busy"], false);
    assert!(events.iter().any(|event| event["type"] == "model_call"));
    let start = events
        .iter()
        .find(|event| event["type"] == "tool_start")
        .expect("a tool started");
    assert_eq!(start["name"], "bash");
    assert!(
        start["args"]["command"]
            .as_str()
            .unwrap()
            .contains("note.txt")
    );
    let end = events
        .iter()
        .find(|event| event["type"] == "tool_end")
        .expect("the tool result is visible");
    assert!(end["output"].as_str().unwrap().contains("from the fixture"));
    assert_eq!(end["ok"], false);
    assert!(end["status"].as_str().unwrap().starts_with("exit 7 · "));
    assert!(
        events.iter().any(|event| {
            event["type"] == "assistant" && event["text"] == "The note is written."
        })
    );
    assert!(
        events
            .iter()
            .any(|event| { event["type"] == "turn_end" && event["status"] == "replied" })
    );

    let note = fs::read_to_string(project.join("note.txt")).expect("the tool wrote its file");
    assert_eq!(note, "from the fixture");

    let requests = provider.requests();
    assert_eq!(requests[0].path, "/v1/responses");
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer sk-fixture-not-a-real-key")
    );

    let reloaded = web.get(&format!("/api/sessions/{id}"));
    assert_eq!(reloaded.status, 200);
    assert_eq!(reloaded.json()["state"]["busy"], false);
    let history = reloaded.json()["history"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        history
            .iter()
            .any(|event| { event["type"] == "user" && event["text"] == "Write the note." })
    );
    let tool = history
        .iter()
        .find(|event| event["type"] == "tool")
        .expect("the tool call is in the journal");
    assert_eq!(tool["name"], "bash");
    assert_eq!(tool["done"], true);
    assert_eq!(tool["ok"], false);
    assert_eq!(tool["status"], end["status"]);
    assert!(
        tool["output"]
            .as_str()
            .unwrap()
            .contains("from the fixture")
    );
    assert!(
        history.iter().any(|event| {
            event["type"] == "assistant" && event["text"] == "The note is written."
        })
    );
}

#[test]
fn busy_ping_stream_disconnect_interrupt_and_single_session_concurrency() {
    let provider = Scripted::start(vec![Reply::Hold]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    let hello = stream.next().expect("hello");
    assert_eq!(hello.data["type"], "hello");
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Take your time."}),
    );
    assert_eq!(sent.status, 200, "{}", sent.text());
    stream.wait_for("model_call");
    drop(stream);

    let ping = web.get("/api/ping");
    assert_eq!(ping.status, 200);
    assert_eq!(ping.json()["busy"], true);

    let again = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "A second turn."}),
    );
    assert_eq!(again.status, 200, "{}", again.text());
    assert_eq!(again.json()["result"], "queued");

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    let hello = stream.next().expect("hello");
    assert_eq!(hello.data["state"]["busy"], true);
    assert_eq!(hello.data["state"]["queued"], json!(["A second turn."]));

    let interrupted = web.post(&format!("/api/sessions/{id}/interrupt"), &json!({}));
    assert_eq!(interrupted.status, 200, "{}", interrupted.text());
    assert_eq!(interrupted.json()["ok"], true);

    let mut events = Vec::new();
    loop {
        let event = stream.next().expect("the event stream ended");
        let done = event.data["type"] == "idle";
        events.push(event.data);
        if done {
            break;
        }
    }
    assert!(events.iter().any(|event| event["type"] == "stopping"));
    assert!(
        events
            .iter()
            .any(|event| { event["type"] == "turn_end" && event["status"] == "interrupted" })
    );
    let idle = events.last().expect("the idle event");
    assert_eq!(idle["type"], "idle");
    assert_eq!(idle["state"]["busy"], false);

    let ping = web.get("/api/ping");
    assert_eq!(ping.json()["busy"], false);
    let loaded = web.get(&format!("/api/sessions/{id}"));
    assert_eq!(loaded.json()["state"]["busy"], false);
    let history = loaded.json()["history"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        history
            .iter()
            .any(|event| { event["type"] == "user" && event["text"] == "Take your time." })
    );
}

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII=";

fn png() -> Vec<u8> {
    BASE64.decode(PNG).expect("the fixture PNG")
}

fn history(web: &Web, id: &str) -> Vec<Value> {
    web.get(&format!("/api/sessions/{id}")).json()["history"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[test]
fn queued_turns_wait_deliver_duplicates_and_images() {
    let gate = Arc::new(AtomicBool::new(false));
    let second_gate = Arc::new(AtomicBool::new(false));
    let provider = Scripted::start(vec![
        Reply::Gate {
            release: Arc::clone(&gate),
            response: reply_response("First done."),
        },
        Reply::Gate {
            release: Arc::clone(&second_gate),
            response: reply_response("Queued done."),
        },
        Reply::Stream(reply_response("Third done.")),
        Reply::Stream(reply_response("Again done.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let state_dir = workspace.home.join("sessions").join(&id).join(".state");

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let first = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "First"}),
    );
    assert_eq!(first.status, 200, "{}", first.text());
    assert_eq!(first.json()["result"], "started");
    stream.wait_for("model_call");

    let second = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "queue", "text": "same", "images": [{"name": "shot.png", "data": PNG}]}),
    );
    assert_eq!(second.status, 200, "{}", second.text());
    assert_eq!(second.json()["result"], "queued");
    let changed = stream.wait_for("queue_changed");
    let messages = changed.data["state"]["queued_messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(messages.len(), 1);
    let first_id = messages[0]["id"].as_str().expect("a queue id").to_owned();
    let picture = messages[0]["images"][0]["picture"]
        .as_str()
        .expect("a queued picture")
        .to_owned();
    assert_eq!(picture, "0001.png");
    assert_eq!(changed.data["state"]["queued"], json!(["same"]));
    assert_eq!(changed.data["state"]["busy"], true);

    let third = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "queue", "text": "same", "images": [{"name": "shot.png", "data": PNG}]}),
    );
    assert_eq!(third.json()["result"], "queued");
    let changed = stream.wait_for("queue_changed");
    let messages = changed.data["state"]["queued_messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(messages.len(), 2);
    let second_id = messages[1]["id"]
        .as_str()
        .expect("a second queue id")
        .to_owned();
    assert_ne!(first_id, second_id);
    assert_eq!(messages[1]["images"][0]["picture"], "0002.png");
    let state = web.get(&format!("/api/sessions/{id}"));
    assert_eq!(
        state.json()["state"]["queued_messages"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );

    let taken = web.post(
        &format!("/api/sessions/{id}/unqueue"),
        &json!({"text": "same", "queue_id": second_id}),
    );
    assert_eq!(taken.status, 200, "{}", taken.text());
    let remaining = taken.json()["state"]["queued_messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["id"], first_id.as_str());
    assert_eq!(remaining[0]["text"], "same");
    let unqueued = stream.wait_for("unqueued");
    assert_eq!(unqueued.data["queue_id"], second_id.as_str());
    assert_eq!(unqueued.data["text"], "same");
    assert_eq!(
        unqueued.data["state"]["queued_messages"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    let last = unqueued.id.expect("the unqueued event has a sequence");

    let queued_image = web.get(&format!("/api/sessions/{id}/queued-images/{picture}"));
    assert_eq!(queued_image.status, 200, "{}", queued_image.text());
    assert_eq!(queued_image.header("content-type"), Some("image/png"));
    assert_eq!(queued_image.body, png());
    assert_eq!(
        web.get(&format!("/api/sessions/{id}/queued-images/notes.txt"))
            .status,
        404
    );

    drop(stream);
    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), Some(last));
    let hello = stream.next().expect("hello");
    assert_eq!(hello.data["resumed"], true);
    assert_eq!(hello.data["state"]["busy"], true);
    let queued = hello.data["state"]["queued_messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["id"], first_id.as_str());
    assert_eq!(queued[0]["images"][0]["picture"], picture.as_str());
    assert!(matches!(
        session_lock::acquire(&state_dir),
        Err(session_lock::Error::Busy)
    ));

    gate.store(true, Ordering::Relaxed);
    let mut events = Vec::new();
    let mut second_waiting = false;
    loop {
        let event = stream.next().expect("the event stream ended");
        let kind = event.data["type"].clone();
        let text = event.data["text"].clone();
        let done = kind == "idle";
        events.push(event.data);
        if kind == "user" && text == "same" && !second_waiting {
            let next = stream.next().expect("the queued turn started");
            assert_eq!(next.data["type"], "model_call");
            events.push(next.data);
            assert!(matches!(
                session_lock::acquire(&state_dir),
                Err(session_lock::Error::Busy)
            ));
            second_gate.store(true, Ordering::Relaxed);
            second_waiting = true;
        }
        if done {
            break;
        }
    }
    let ended = events
        .iter()
        .position(|event| event["type"] == "turn_end" && event["status"] == "replied")
        .expect("the first turn ended");
    let delivered = events
        .iter()
        .position(|event| event["type"] == "user" && event["text"] == "same")
        .expect("the queued message was delivered");
    assert!(delivered > ended, "the queued message waited for the turn");
    assert!(
        !events[..delivered]
            .iter()
            .any(|event| event["type"] == "idle"),
        "the session never went idle between turns"
    );
    let user = &events[delivered];
    assert_eq!(user["queue_id"], first_id.as_str());
    assert_eq!(user["n"], 1);
    assert_eq!(user["pictures"][0], "0001.png");
    assert!(
        events
            .iter()
            .any(|event| { event["type"] == "assistant" && event["text"] == "Queued done." })
    );
    let idle = events.last().expect("the idle event");
    assert_eq!(idle["state"]["busy"], false);
    assert_eq!(idle["state"]["queued_messages"], json!([]));
    let free = session_lock::acquire(&state_dir).expect("the lock is released at idle");
    drop(free);

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].body.to_string().contains("same"));

    let listed = history(&web, &id);
    let users: Vec<&Value> = listed
        .iter()
        .filter(|event| event["type"] == "user")
        .collect();
    assert_eq!(users.len(), 2);
    assert_eq!(users[0]["text"], "First");
    assert_eq!(users[0]["n"], 0);
    assert_eq!(users[1]["text"], "same");
    assert_eq!(users[1]["n"], 1);
    assert_eq!(users[1]["pictures"][0], "0001.png");

    let original = web.get(&format!("/api/sessions/{id}/images/0001.png"));
    assert_eq!(original.status, 200, "{}", original.text());
    assert_eq!(original.header("content-type"), Some("image/png"));
    assert_eq!(original.body, png());
    assert_eq!(
        web.get(&format!("/api/sessions/{id}/images/notes.txt"))
            .status,
        404
    );
    let other = create_session(&web, &project);
    assert_eq!(
        web.get(&format!("/api/sessions/{other}/images/0001.png"))
            .status,
        404
    );
    assert_eq!(
        web.get(&format!("/api/sessions/{other}/queued-images/{picture}"))
            .status,
        404
    );

    let inactive = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "queue", "text": "Third", "images": [{"name": "third.png", "data": PNG}]}),
    );
    assert_eq!(inactive.json()["result"], "started");
    loop {
        let event = stream.next().expect("the event stream ended");
        if event.data["type"] == "idle" {
            break;
        }
    }
    let latest = history(&web, &id);
    let users: Vec<&Value> = latest
        .iter()
        .filter(|event| event["type"] == "user")
        .collect();
    assert_eq!(users.len(), 3);
    assert_eq!(users[2]["text"], "Third");
    assert_eq!(users[2]["n"], 2);
    assert_eq!(users[2]["pictures"][0], "0002.png");
    assert_eq!(
        web.get(&format!("/api/sessions/{id}/images/0002.png"))
            .status,
        200
    );

    let again = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Again", "pictures": ["0001.png"]}),
    );
    assert_eq!(again.json()["result"], "started");
    loop {
        let event = stream.next().expect("the event stream ended");
        if event.data["type"] == "idle" {
            break;
        }
    }
    let latest = history(&web, &id);
    let users: Vec<&Value> = latest
        .iter()
        .filter(|event| event["type"] == "user")
        .collect();
    assert_eq!(users.len(), 4);
    assert_eq!(users[3]["text"], "Again");
    assert_eq!(users[3]["pictures"][0], "0003.png");
    assert_eq!(
        web.get(&format!("/api/sessions/{id}/images/0003.png"))
            .status,
        200
    );

    let oversized = workspace
        .home
        .join("sessions")
        .join(&id)
        .join("images")
        .join("9999.png");
    fs::File::create(&oversized)
        .unwrap()
        .set_len(4_000_001)
        .unwrap();
    assert_eq!(
        web.get(&format!("/api/sessions/{id}/images/9999.png"))
            .status,
        413
    );
    let queued_oversized = workspace
        .home
        .join("sessions")
        .join(&id)
        .join(".state/queue/images")
        .join("9998.png");
    fs::File::create(&queued_oversized)
        .unwrap()
        .set_len(4_000_001)
        .unwrap();
    assert_eq!(
        web.get(&format!("/api/sessions/{id}/queued-images/9998.png"))
            .status,
        413
    );
}

#[test]
fn an_interrupted_turn_returns_queued_messages_and_images() {
    let gate = Arc::new(AtomicBool::new(false));
    let provider = Scripted::start(vec![
        Reply::Gate {
            release: Arc::clone(&gate),
            response: reply_response("Never seen."),
        },
        Reply::Stream(reply_response("After cancel.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let state_dir = workspace.home.join("sessions").join(&id).join(".state");

    let invalid = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "sideways", "text": "x"}),
    );
    assert_eq!(invalid.status, 409);
    assert_eq!(invalid.json()["code"], "refused");

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let first = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "First"}),
    );
    assert_eq!(first.status, 200, "{}", first.text());
    stream.wait_for("model_call");
    assert!(matches!(
        session_lock::acquire(&state_dir),
        Err(session_lock::Error::Busy)
    ));

    let steer = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "no steer"}),
    );
    assert_eq!(steer.status, 200, "{}", steer.text());
    assert_eq!(steer.json()["result"], "queued");
    let changed = stream.wait_for("queue_changed");
    assert_eq!(changed.data["state"]["queued"], json!(["no steer"]));

    let queued = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "queue", "text": "E", "images": [{"name": "shot.png", "data": PNG}]}),
    );
    assert_eq!(queued.json()["result"], "queued");
    let changed = stream.wait_for("queue_changed");
    let picture = changed.data["state"]["queued_messages"]
        .as_array()
        .and_then(|messages| messages.iter().find(|message| message["text"] == "E"))
        .and_then(|message| message["images"][0]["picture"].as_str())
        .expect("a queued picture")
        .to_owned();
    assert_eq!(changed.data["state"]["queued"], json!(["no steer", "E"]));
    let queued = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "queue", "text": "F"}),
    );
    assert_eq!(queued.json()["result"], "queued");
    stream.wait_for("queue_changed");

    let pending = web.post(
        &format!("/api/sessions/{id}/config"),
        &json!({"key": "model", "value": "after-cancel"}),
    );
    assert_eq!(pending.json()["state"]["pending"]["model"], "after-cancel");
    let interrupted = web.post(&format!("/api/sessions/{id}/interrupt"), &json!({}));
    assert_eq!(interrupted.status, 200, "{}", interrupted.text());
    let mut events = Vec::new();
    loop {
        let event = stream.next().expect("the event stream ended");
        let done = event.data["type"] == "idle";
        events.push(event.data);
        if done {
            break;
        }
    }
    let ended = events
        .iter()
        .find(|event| event["type"] == "turn_end" && event["status"] == "interrupted")
        .expect("the interrupted turn");
    assert_eq!(ended["not_sent"], json!(["no steer", "E", "F"]));
    assert_eq!(ended["give_back"], json!(["no steer", "E", "F"]));
    let returned = ended["returned_images"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(returned.len(), 1);
    assert_eq!(returned[0]["name"], "image");
    assert_eq!(returned[0]["data"], PNG);
    assert_eq!(returned[0]["url"], format!("data:image/png;base64,{PNG}"));
    assert_eq!(ended["state"]["busy"], false);
    assert_eq!(ended["state"]["queued_messages"], json!([]));
    let idle = events.last().expect("the idle event");
    assert_eq!(idle["type"], "idle");
    assert_eq!(idle["state"]["queued_messages"], json!([]));
    assert_eq!(web.get("/api/ping").json()["busy"], false);
    let settled = web.get(&format!("/api/sessions/{id}")).json();
    assert_eq!(settled["state"]["model"], "after-cancel");
    assert_eq!(settled["state"]["pending"], json!({}));
    assert_eq!(
        web.get(&format!("/api/sessions/{id}/queued-images/{picture}"))
            .status,
        200
    );
    let free = session_lock::acquire(&state_dir).expect("the lock is released on cancel");
    drop(free);

    gate.store(true, Ordering::Relaxed);
    let after = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "G"}),
    );
    assert_eq!(after.json()["result"], "started");
    loop {
        let event = stream.next().expect("the event stream ended");
        if event.data["type"] == "idle" {
            break;
        }
    }
    assert!(
        history(&web, &id)
            .iter()
            .any(|event| { event["type"] == "assistant" && event["text"] == "After cancel." })
    );
    let history = history(&web, &id);
    let users: Vec<&str> = history
        .iter()
        .filter(|event| event["type"] == "user")
        .filter_map(|event| event["text"].as_str())
        .collect();
    assert_eq!(users, ["First", "G"]);
}

#[test]
fn an_external_session_lock_is_elsewhere_and_refuses_without_writing_input() {
    let provider = Scripted::start(vec![Reply::Stream(reply_response("After the lock."))]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let session_dir = workspace.home.join("sessions").join(&id);
    let state_dir = session_dir.join(".state");
    fs::create_dir_all(&state_dir).unwrap();
    fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o750)).unwrap();
    let lock = state_dir.join("session.lock");
    fs::write(&lock, b"kept bytes").unwrap();
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o640)).unwrap();
    let inode = fs::metadata(&lock).unwrap().ino();

    let held = session_lock::acquire(&state_dir).expect("the fixture owns the lock");
    let state = web.get(&format!("/api/sessions/{id}"));
    assert_eq!(state.json()["state"]["busy"], false);
    assert_eq!(state.json()["state"]["elsewhere"], true);

    let refused = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Should not persist"}),
    );
    assert_eq!(refused.status, 409, "{}", refused.text());
    assert_eq!(refused.json()["code"], "refused");
    assert!(
        refused.json()["error"]
            .as_str()
            .unwrap()
            .contains("another Freehand window or terminal")
    );
    assert!(!session_dir.join("transcript.json").exists());
    assert!(!session_dir.join("messages.json").exists());
    assert!(!session_dir.join("log").join("journal.jsonl").exists());
    assert_eq!(
        web.get(&format!("/api/sessions/{id}")).json()["history"],
        json!([])
    );

    drop(held);
    let state = web.get(&format!("/api/sessions/{id}"));
    assert_eq!(state.json()["state"]["busy"], false);
    assert_eq!(state.json()["state"]["elsewhere"], false);

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "After the lock"}),
    );
    assert_eq!(sent.json()["result"], "started");
    loop {
        let event = stream.next().expect("the event stream ended");
        if event.data["type"] == "idle" {
            break;
        }
    }
    assert!(
        history(&web, &id)
            .iter()
            .any(|event| { event["type"] == "assistant" && event["text"] == "After the lock." })
    );
    let free = session_lock::acquire(&state_dir).expect("the turn released the lock");
    drop(free);
    assert_eq!(
        fs::metadata(&state_dir).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert_eq!(
        fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(fs::metadata(&lock).unwrap().ino(), inode);
    assert_eq!(fs::read(&lock).unwrap(), b"kept bytes");
}

#[test]
fn changes_preview_and_undo_restore_only_that_turn() {
    let provider = Scripted::start(vec![
        Reply::Stream(tool_response(json!({"command": "echo changed > a.txt"}))),
        Reply::Stream(reply_response("Changed.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let project = project_repository(&workspace);
    let web = Web::start(&workspace.home, &workspace.project);
    let id = create_session(&web, &project);

    let events = send_and_wait(&web, &id, "Change a.txt");
    let event = events
        .iter()
        .find(|event| event["type"] == "changes")
        .expect("the turn reported its changes");
    assert_eq!(event["files"][0]["path"], "a.txt");
    assert_eq!(event["files"][0]["status"], "M");
    assert!(event["commit"].as_str().unwrap().len() >= 7);
    assert!(event["to"].as_str().unwrap().len() >= 7);

    let changes = web.get(&format!("/api/sessions/{id}/changes")).json();
    assert_eq!(changes["label"], "Change a.txt");
    assert_eq!(changes["files"][0]["path"], "a.txt");
    assert_eq!(changes["files"][0]["added"], 1);
    assert_eq!(changes["files"][0]["deleted"], 1);
    let patch = changes["patch"].as_str().unwrap();
    assert!(patch.contains("-original"), "{patch}");
    assert!(patch.contains("+changed"), "{patch}");

    let preview = web
        .get(&format!("/api/sessions/{id}/rewind-preview?n=0"))
        .json();
    assert_eq!(preview["files"][0]["path"], "a.txt");
    assert_eq!(preview["files"][0]["status"], "M");

    let undone = web
        .post(&format!("/api/sessions/{id}/undo"), &json!({}))
        .json();
    assert_eq!(undone["label"], "Change a.txt");
    assert_eq!(undone["files"][0]["path"], "a.txt");
    assert_eq!(undone["files"][0]["status"], "M");
    assert_eq!(undone["state"]["undo_off"], Value::Null);
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "original\n"
    );
    assert_eq!(git(&project, &["status", "--porcelain"]), "");
    let empty = web.get(&format!("/api/sessions/{id}/changes")).json();
    assert_eq!(empty["files"], json!([]));
    assert_eq!(empty["label"], "");
}

#[test]
fn rewind_conversation_only_keeps_files_and_cuts_legacy_messages() {
    let provider = Scripted::start(vec![
        Reply::Stream(reply_response("First done.")),
        Reply::Stream(tool_response(
            json!({"command": "echo second > second.txt"}),
        )),
        Reply::Stream(reply_response("Second done.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let project = project_repository(&workspace);
    let web = Web::start(&workspace.home, &workspace.project);
    let id = create_session(&web, &project);

    send_and_wait(&web, &id, "First");
    send_and_wait(&web, &id, "Second");
    let before = history(&web, &id);
    assert_eq!(users(&before), ["First", "Second"]);
    assert!(project.join("second.txt").exists());

    let answer = web.post(
        &format!("/api/sessions/{id}/rewind"),
        &json!({"n": 1, "what": "conversation"}),
    );
    assert_eq!(answer.status, 200, "{}", answer.text());
    let done = answer.json();
    assert_eq!(done["text"], "Second");
    assert_eq!(done["files"], 0);
    assert_eq!(done["conversation"], true);
    assert_eq!(done["pictures"], json!([]));
    assert_eq!(users(done["history"].as_array().unwrap()), ["First"]);
    assert!(project.join("second.txt").exists());

    let dir = session_dir(&workspace, &id);
    let texts = transcript_texts(&dir);
    assert!(texts.iter().any(|text| text.contains("First")));
    assert!(!texts.iter().any(|text| text.contains("Second")));
    let records: Value =
        serde_json::from_slice(&fs::read(dir.join("messages.json")).unwrap()).unwrap();
    let records = records.as_array().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["text"], "First");
    assert!(
        records[0]["commit"]
            .as_str()
            .is_some_and(|commit| !commit.is_empty())
    );
    assert!(records[0]["items"].as_u64().is_some());
    assert!(records[0]["time"].as_f64().is_some());
}

#[test]
fn rewind_files_only_keeps_the_conversation() {
    let provider = Scripted::start(vec![
        Reply::Stream(tool_response(json!({"command": "echo changed > a.txt"}))),
        Reply::Stream(reply_response("Changed.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let project = project_repository(&workspace);
    let web = Web::start(&workspace.home, &workspace.project);
    let id = create_session(&web, &project);

    send_and_wait(&web, &id, "First");
    let answer = web.post(
        &format!("/api/sessions/{id}/rewind"),
        &json!({"n": 0, "what": "code"}),
    );
    assert_eq!(answer.status, 200, "{}", answer.text());
    let done = answer.json();
    assert_eq!(done["files"], 1);
    assert_eq!(done["conversation"], false);
    assert_eq!(done["text"], "");
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "original\n"
    );
    assert_eq!(users(done["history"].as_array().unwrap()), ["First"]);
    let dir = session_dir(&workspace, &id);
    assert!(
        transcript_texts(&dir)
            .iter()
            .any(|text| text.contains("First"))
    );
    let records: Value =
        serde_json::from_slice(&fs::read(dir.join("messages.json")).unwrap()).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1);
}

#[test]
fn rewind_both_restores_files_and_cuts_the_conversation() {
    let provider = Scripted::start(vec![
        Reply::Stream(tool_response(json!({"command": "echo one > a.txt"}))),
        Reply::Stream(reply_response("First done.")),
        Reply::Stream(tool_response(json!({"command": "echo two > b.txt"}))),
        Reply::Stream(reply_response("Second done.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let project = project_repository(&workspace);
    let web = Web::start(&workspace.home, &workspace.project);
    let id = create_session(&web, &project);

    send_and_wait(&web, &id, "First");
    send_and_wait(&web, &id, "Second");
    assert!(project.join("b.txt").exists());

    let answer = web.post(
        &format!("/api/sessions/{id}/rewind"),
        &json!({"n": 1, "what": "both"}),
    );
    assert_eq!(answer.status, 200, "{}", answer.text());
    let done = answer.json();
    assert_eq!(done["files"], 1);
    assert_eq!(done["conversation"], true);
    assert_eq!(fs::read_to_string(project.join("a.txt")).unwrap(), "one\n");
    assert!(!project.join("b.txt").exists());
    assert_eq!(users(done["history"].as_array().unwrap()), ["First"]);
    let dir = session_dir(&workspace, &id);
    assert!(
        !transcript_texts(&dir)
            .iter()
            .any(|text| text.contains("Second"))
    );
    let records: Value =
        serde_json::from_slice(&fs::read(dir.join("messages.json")).unwrap()).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1);
}

#[test]
fn busy_turn_refuses_restores_without_touching_the_files() {
    let provider = Scripted::start(vec![
        Reply::Stream(tool_response(json!({"command": "echo changed > a.txt"}))),
        Reply::Stream(reply_response("Changed.")),
        Reply::Hold,
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let project = project_repository(&workspace);
    let web = Web::start(&workspace.home, &workspace.project);
    let id = create_session(&web, &project);
    send_and_wait(&web, &id, "First");

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Wait"}),
    );
    assert_eq!(sent.status, 200, "{}", sent.text());
    stream.wait_for("model_call");

    for (route, body) in [
        ("undo", json!({})),
        ("rewind", json!({"n": 0, "what": "conversation"})),
        ("revert-files", json!({"paths": ["a.txt"]})),
    ] {
        let answer = web.post(&format!("/api/sessions/{id}/{route}"), &body);
        assert_eq!(answer.status, 409, "{route}: {}", answer.text());
        assert!(
            answer.json()["error"]
                .as_str()
                .unwrap()
                .contains("This waits until the model is done."),
            "{route}: {}",
            answer.text()
        );
    }
    let preview = web.get(&format!("/api/sessions/{id}/rewind-preview?n=0"));
    assert_eq!(preview.status, 409, "{}", preview.text());
    assert!(
        preview.json()["error"]
            .as_str()
            .unwrap()
            .contains("This waits until the model is done.")
    );
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "changed\n"
    );

    assert_eq!(
        web.post(&format!("/api/sessions/{id}/interrupt"), &json!({}))
            .status,
        200
    );
    loop {
        if stream.next().expect("the event stream ended").data["type"] == "idle" {
            break;
        }
    }
}

#[test]
fn another_processes_session_lock_refuses_file_restores() {
    let provider = Scripted::start(vec![
        Reply::Stream(tool_response(json!({"command": "echo changed > a.txt"}))),
        Reply::Stream(reply_response("Changed.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let project = project_repository(&workspace);
    let web = Web::start(&workspace.home, &workspace.project);
    let id = create_session(&web, &project);
    send_and_wait(&web, &id, "First");

    let state = session_dir(&workspace, &id).join(".state");
    let held = session_lock::acquire(&state).expect("hold the session");
    let preview = web
        .get(&format!("/api/sessions/{id}/rewind-preview?n=0"))
        .json();
    assert_eq!(preview["files"], json!([]));
    assert!(
        preview["off"]
            .as_str()
            .unwrap()
            .contains("Another conversation is working in this folder")
    );

    let undo = web.post(&format!("/api/sessions/{id}/undo"), &json!({}));
    assert_eq!(undo.status, 409, "{}", undo.text());
    assert!(
        undo.json()["error"]
            .as_str()
            .unwrap()
            .contains("A session is working in this folder.")
    );
    let rewind = web.post(
        &format!("/api/sessions/{id}/rewind"),
        &json!({"n": 0, "what": "code"}),
    );
    assert_eq!(rewind.status, 409, "{}", rewind.text());
    assert_eq!(rewind.json()["code"], "folder_busy");
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "changed\n"
    );

    drop(held);
    let undone = web.post(&format!("/api/sessions/{id}/undo"), &json!({}));
    assert_eq!(undone.status, 200, "{}", undone.text());
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "original\n"
    );
}

#[test]
fn revert_files_refuses_absolute_and_escaped_paths() {
    let provider = Scripted::start(vec![
        Reply::Stream(tool_response(json!({"command": "echo changed > a.txt"}))),
        Reply::Stream(reply_response("Changed.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let project = project_repository(&workspace);
    let web = Web::start(&workspace.home, &workspace.project);
    let id = create_session(&web, &project);
    send_and_wait(&web, &id, "First");

    for paths in [json!(["/etc/passwd"]), json!(["../a.txt"]), json!([])] {
        let answer = web.post(
            &format!("/api/sessions/{id}/revert-files"),
            &json!({"paths": paths}),
        );
        assert_eq!(answer.status, 400, "{}", answer.text());
        assert_eq!(answer.json()["error"], "Choose the files to put back.");
        assert_eq!(
            fs::read_to_string(project.join("a.txt")).unwrap(),
            "changed\n"
        );
    }

    let restored = web.post(
        &format!("/api/sessions/{id}/revert-files"),
        &json!({"paths": ["a.txt"]}),
    );
    assert_eq!(restored.status, 200, "{}", restored.text());
    assert_eq!(restored.json()["files"][0]["path"], "a.txt");
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "original\n"
    );
}

#[test]
fn changes_rejects_a_checkpoint_that_is_not_a_hash() {
    let provider = Scripted::start(vec![]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let project = project_repository(&workspace);
    let web = Web::start(&workspace.home, &workspace.project);
    let id = create_session(&web, &project);

    for query in ["commit=ABC", "commit=../../etc/passwd", "to=xyz"] {
        let answer = web.get(&format!("/api/sessions/{id}/changes?{query}"));
        assert_eq!(answer.status, 400, "{query}: {}", answer.text());
        assert_eq!(answer.json()["error"], "That is not a checkpoint.");
    }
}

#[test]
fn context_lists_the_transcript_items_with_tokens() {
    let provider = Scripted::start(vec![
        Reply::Stream(tool_response(json!({
            "command": "printf 'context fixture' > context.txt",
            "description": "Write the context fixture"
        }))),
        Reply::Stream(reply_response("Context is ready.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Show the context."}),
    );
    assert_eq!(sent.json()["result"], "started");
    loop {
        let event = stream.next().expect("the event stream ended");
        if event.data["type"] == "idle" {
            break;
        }
    }

    let context = web.get(&format!("/api/sessions/{id}/context"));
    assert_eq!(context.status, 200, "{}", context.text());
    let data = context.json();
    let items = data["items"].as_array().expect("items");
    assert!(!items.is_empty());
    let kinds: Vec<&str> = items
        .iter()
        .filter_map(|item| item["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"user"));
    assert!(kinds.contains(&"assistant"));
    assert!(kinds.contains(&"call"));
    assert!(kinds.contains(&"result"));
    assert!(items.iter().all(|item| item["tokens"].as_i64().is_some()));
    assert_eq!(data["tokens"], 0);
    assert_eq!(data["window"], Value::Null);
    assert!(data["path"].as_str().unwrap().ends_with("transcript.json"));
}

#[test]
fn title_flags_and_delete_use_the_session_record_and_trash() {
    let provider = Scripted::start(Vec::new());
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);

    let renamed = web.post(
        &format!("/api/sessions/{id}/title"),
        &json!({"title": "  Hello   world  "}),
    );
    assert_eq!(renamed.status, 200, "{}", renamed.text());
    assert_eq!(renamed.json()["state"]["title"], "Hello world");
    let record: Value = serde_json::from_slice(
        &fs::read(
            workspace
                .home
                .join("sessions")
                .join(&id)
                .join("session.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(record["title"], "Hello world");

    let pinned = web.post(
        &format!("/api/sessions/{id}/flag"),
        &json!({"name": "pinned", "on": true}),
    );
    assert_eq!(pinned.status, 200, "{}", pinned.text());
    assert_eq!(pinned.json()["state"]["pinned"], true);
    let archived = web.post(
        &format!("/api/sessions/{id}/flag"),
        &json!({"name": "archived", "on": true}),
    );
    assert_eq!(archived.json()["state"]["archived"], true);
    assert_eq!(archived.json()["state"]["pinned"], false);
    let invalid = web.post(
        &format!("/api/sessions/{id}/flag"),
        &json!({"name": "favorite", "on": true}),
    );
    assert_eq!(invalid.status, 400);
    assert_eq!(invalid.json()["error"], "A session is pinned or archived.");

    let other = create_session(&web, &project);
    let deleted = web.post(&format!("/api/sessions/{other}/delete"), &json!({}));
    assert_eq!(deleted.status, 200, "{}", deleted.text());
    assert_eq!(deleted.json()["ok"], true);
    assert_eq!(web.get(&format!("/api/sessions/{other}")).status, 404);
    assert!(!workspace.home.join("sessions").join(&other).exists());
    let moved = workspace.home.join("trash").join(&other);
    assert!(moved.join("session.json").is_file());
    assert!(moved.join(".trashed-at").is_file());
}

#[test]
fn branch_copies_the_conversation_and_files_up_to_its_message() {
    let provider = Scripted::start(vec![
        Reply::Stream(reply_response("First answer.")),
        Reply::Stream(reply_response("Second answer.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    for text in ["First", "Second"] {
        let sent = web.post(
            &format!("/api/sessions/{id}/message"),
            &json!({"mode": "steer", "text": text}),
        );
        assert_eq!(sent.json()["result"], "started");
        loop {
            let event = stream.next().expect("the event stream ended");
            if event.data["type"] == "idle" {
                break;
            }
        }
    }
    let source_history = history(&web, &id);
    assert_eq!(
        source_history
            .iter()
            .filter(|event| event["type"] == "user")
            .count(),
        2
    );

    let branched = web.post(&format!("/api/sessions/{id}/branch"), &json!({"n": 0}));
    assert_eq!(branched.status, 200, "{}", branched.text());
    let branch = branched.json()["id"]
        .as_str()
        .expect("a branch id")
        .to_owned();
    assert_ne!(branch, id);
    let loaded = web.get(&format!("/api/sessions/{branch}"));
    assert_eq!(loaded.status, 200, "{}", loaded.text());
    let loaded = loaded.json();
    assert_eq!(loaded["state"]["title"], "First (branch)");
    let branch_history = loaded["history"].as_array().unwrap();
    let users: Vec<&str> = branch_history
        .iter()
        .filter(|event| event["type"] == "user")
        .filter_map(|event| event["text"].as_str())
        .collect();
    assert_eq!(users, ["First"]);
    assert!(
        branch_history
            .iter()
            .any(|event| event["type"] == "assistant" && event["text"] == "First answer.")
    );
    assert!(
        !branch_history
            .iter()
            .any(|event| event["type"] == "assistant" && event["text"] == "Second answer.")
    );
    let branch_dir = workspace.home.join("sessions").join(&branch);
    let records: Value =
        serde_json::from_slice(&fs::read(branch_dir.join("messages.json")).unwrap()).unwrap();
    assert_eq!(records.as_array().map(Vec::len), Some(1));
    let journal = fs::read_to_string(branch_dir.join("log").join("journal.jsonl")).unwrap();
    assert!(journal.contains("\"kind\":\"rewind\""));
    assert!(journal.contains("\"users\":1"));
    assert_eq!(
        fs::read_to_string(branch_dir.join("config.json")).unwrap(),
        fs::read_to_string(
            workspace
                .home
                .join("sessions")
                .join(&id)
                .join("config.json")
        )
        .unwrap()
    );
    assert_eq!(
        history(&web, &id)
            .iter()
            .filter(|event| event["type"] == "user")
            .count(),
        2
    );

    let missing = web.post(&format!("/api/sessions/{id}/branch"), &json!({"n": 9}));
    assert_eq!(missing.status, 409, "{}", missing.text());
    assert_eq!(missing.json()["code"], "refused");
}

#[test]
fn config_updates_the_session_and_new_session_defaults() {
    let gate = Arc::new(AtomicBool::new(false));
    let provider = Scripted::start(vec![Reply::Gate {
        release: Arc::clone(&gate),
        response: reply_response("Configured."),
    }]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);

    let model = web.post(
        &format!("/api/sessions/{id}/config"),
        &json!({"key": "model", "value": "other-model"}),
    );
    assert_eq!(model.status, 200, "{}", model.text());
    assert_eq!(model.json()["state"]["model"], "other-model");
    let settings: Value =
        serde_json::from_slice(&fs::read(workspace.home.join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["model"], "other-model");

    let effort = web.post(
        &format!("/api/sessions/{id}/config"),
        &json!({"key": "reasoning_effort", "value": "low"}),
    );
    assert_eq!(effort.json()["state"]["reasoning_effort"], "low");
    let settings: Value =
        serde_json::from_slice(&fs::read(workspace.home.join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["reasoning_effort"], "low");

    let progress = web.post(
        &format!("/api/sessions/{id}/config"),
        &json!({"key": "progress_updates", "value": true}),
    );
    assert_eq!(progress.json()["state"]["progress_updates"], true);
    let settings: Value =
        serde_json::from_slice(&fs::read(workspace.home.join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["progress_updates"], true);

    let bad_effort = web.post(
        &format!("/api/sessions/{id}/config"),
        &json!({"key": "reasoning_effort", "value": "nope"}),
    );
    assert_eq!(bad_effort.status, 409, "{}", bad_effort.text());
    assert!(
        bad_effort.json()["error"]
            .as_str()
            .unwrap()
            .starts_with("The effort is one of")
    );
    let bad_key = web.post(
        &format!("/api/sessions/{id}/config"),
        &json!({"key": "theme", "value": "dark"}),
    );
    assert_eq!(bad_key.status, 409);
    let bad_compaction = web.post(
        &format!("/api/sessions/{id}/config"),
        &json!({"key": "compaction", "value": {"enabled": "yes"}}),
    );
    assert_eq!(bad_compaction.status, 409);

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Configure the busy session."}),
    );
    assert_eq!(sent.json()["result"], "started");
    stream.wait_for("model_call");
    let busy_model = web.post(
        &format!("/api/sessions/{id}/config"),
        &json!({"key": "model", "value": "busy-model"}),
    );
    assert_eq!(busy_model.json()["state"]["busy"], true);
    assert_eq!(busy_model.json()["state"]["model"], "other-model");
    assert_eq!(busy_model.json()["state"]["pending"]["model"], "busy-model");
    let config: Value = serde_json::from_slice(
        &fs::read(
            workspace
                .home
                .join("sessions")
                .join(&id)
                .join("config.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(config["model"], "other-model");
    gate.store(true, Ordering::Relaxed);
    loop {
        let event = stream.next().expect("the event stream ended");
        if event.data["type"] == "idle" {
            break;
        }
    }
    let state = web.get(&format!("/api/sessions/{id}")).json();
    assert_eq!(state["state"]["model"], "busy-model");
    assert_eq!(state["state"]["busy"], false);
}

#[test]
fn shell_runs_in_the_session_workdir_shares_and_stops() {
    let provider = Scripted::start(Vec::new());
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");

    let quiet = web.post(
        &format!("/api/sessions/{id}/shell"),
        &json!({"command": "pwd && printf 'shell-out'", "share": false}),
    );
    assert_eq!(quiet.status, 200, "{}", quiet.text());
    let quiet = quiet.json();
    assert_eq!(quiet["rc"], 0);
    assert_eq!(quiet["shared"], false);
    let output = quiet["output"].as_str().unwrap();
    assert!(output.starts_with(&project.to_string_lossy().into_owned()));
    assert!(output.contains("shell-out"));
    assert_eq!(
        stream.wait_for("shell_start").data["command"],
        "pwd && printf 'shell-out'"
    );
    assert_eq!(stream.wait_for("shell").data["output"], output);
    assert!(!history(&web, &id).iter().any(|event| {
        event["type"] == "shared" && event["text"].as_str().unwrap_or("").contains("shell-out")
    }));

    let shared = web.post(
        &format!("/api/sessions/{id}/shell"),
        &json!({"command": "printf 'shared-out'", "share": true}),
    );
    assert_eq!(shared.json()["shared"], true);
    assert_eq!(shared.json()["output"], "shared-out");
    stream.wait_for("shell_start");
    stream.wait_for("shell");
    assert!(history(&web, &id).iter().any(|event| {
        event["type"] == "shared"
            && event["text"].as_str().unwrap_or("").contains("shared-out")
            && event["text"]
                .as_str()
                .unwrap_or("")
                .contains("I ran this command myself")
    }));

    let port = web.port;
    let token = web.token.clone();
    let path = format!("/api/sessions/{id}/shell");
    let sleeping = thread::spawn(move || {
        request_at(
            port,
            &token,
            "POST",
            &path,
            Some(&json!({"command": "sleep 5", "share": false})),
            &[],
        )
    });
    let started = stream.wait_for("shell_start");
    assert_eq!(started.data["command"], "sleep 5");
    let second = web.post(
        &format!("/api/sessions/{id}/shell"),
        &json!({"command": "printf 'second'", "share": false}),
    );
    assert_eq!(second.status, 409, "{}", second.text());
    assert_eq!(
        second.json()["error"],
        "A shell command is already running. Stop it before starting another."
    );
    let interrupted = web.post(&format!("/api/sessions/{id}/interrupt"), &json!({}));
    assert_eq!(interrupted.status, 200, "{}", interrupted.text());
    let answer = sleeping.join().expect("the shell request");
    assert_eq!(answer.status, 200, "{}", answer.text());
    let stopped = answer.json();
    assert!(stopped["rc"].as_i64().unwrap() < 0);
    assert!(stopped["output"].as_str().unwrap().ends_with("[stopped]"));
    let streamed = stream.wait_for("shell");
    assert_eq!(streamed.data["rc"], stopped["rc"]);
}

#[test]
fn shell_sharing_waits_for_a_running_turn() {
    let gate = Arc::new(AtomicBool::new(false));
    let provider = Scripted::start(vec![Reply::Gate {
        release: Arc::clone(&gate),
        response: reply_response("Turn done."),
    }]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Hold the turn."}),
    );
    assert_eq!(sent.json()["result"], "started");
    stream.wait_for("model_call");

    let shared = web.post(
        &format!("/api/sessions/{id}/shell"),
        &json!({"command": "printf 'pending-out'", "share": true}),
    );
    assert_eq!(shared.json()["shared"], true);
    assert_eq!(shared.json()["output"], "pending-out");
    assert!(!history(&web, &id).iter().any(|event| {
        event["type"] == "shared" && event["text"].as_str().unwrap_or("").contains("pending-out")
    }));

    gate.store(true, Ordering::Relaxed);
    loop {
        let event = stream.next().expect("the event stream ended");
        if event.data["type"] == "idle" {
            break;
        }
    }
    assert!(history(&web, &id).iter().any(|event| {
        event["type"] == "shared" && event["text"].as_str().unwrap_or("").contains("pending-out")
    }));
}

#[test]
fn a_browser_steer_goes_live_and_cannot_be_taken_back() {
    let fixture = ws::SteerWs::start();
    let workspace = Workspace::new();
    workspace.write_settings(&fixture.base);
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    fs::write(
        session_dir(&workspace, &id).join("config.json"),
        json!({
            "provider": "openai-responses",
            "api_base": fixture.base,
            "model": "fixture-model",
            "mid_turn_steering": "on",
        })
        .to_string(),
    )
    .unwrap();

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let first = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "First"}),
    );
    assert_eq!(first.status, 200, "{}", first.text());
    assert_eq!(first.json()["result"], "started");
    stream.wait_for("model_call");

    let state = web.get(&format!("/api/sessions/{id}")).json();
    assert_eq!(state["state"]["busy"], true);
    assert_eq!(state["state"]["steer"], true);

    let steer = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Steer me."}),
    );
    assert_eq!(steer.status, 200, "{}", steer.text());
    assert_eq!(steer.json()["result"], "queued");
    let changed = stream.wait_for("queue_changed");
    let queue_id = changed.data["state"]["queued_messages"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .find(|message| message["text"] == "Steer me.")
        })
        .and_then(|message| message["id"].as_str())
        .expect("the in-flight queue id")
        .to_owned();

    let taken = web.post(
        &format!("/api/sessions/{id}/unqueue"),
        &json!({"queue_id": queue_id}),
    );
    assert_eq!(taken.status, 409, "{}", taken.text());

    let delivered = stream.wait_for("user");
    assert_eq!(delivered.data["text"], "Steer me.");
    assert_eq!(delivered.data["queued"], true);
    assert_eq!(delivered.data["steered"], true);
    assert_eq!(delivered.data["queue_id"], queue_id.as_str());
    let state = web.get(&format!("/api/sessions/{id}")).json();
    assert!(
        state["state"]["queued_messages"]
            .as_array()
            .is_some_and(|messages| messages
                .iter()
                .all(|message| message["id"] != queue_id.as_str()))
    );

    let mut continued = false;
    loop {
        let event = stream.next().expect("the event stream ended");
        if event.data["type"] == "assistant"
            && event.data["text"]
                .as_str()
                .is_some_and(|text| text.ends_with("Steered."))
        {
            continued = true;
        }
        if event.data["type"] == "idle" {
            assert_eq!(event.data["state"]["busy"], false);
            break;
        }
    }
    assert!(continued, "the steer continuation was shown");
}

#[test]
fn a_steer_after_a_websocket_fallback_waits_for_its_own_turn() {
    let gate = Arc::new(AtomicBool::new(false));
    let provider = Scripted::start(vec![
        Reply::Stream(reply_response("Not used.")),
        Reply::Gate {
            release: Arc::clone(&gate),
            response: reply_response("First done."),
        },
        Reply::Stream(reply_response("Not used.")),
        Reply::Stream(reply_response("Deferred done.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    fs::write(
        session_dir(&workspace, &id).join("config.json"),
        json!({
            "provider": "openai-responses",
            "api_base": provider.api_base(),
            "model": "fixture-model",
            "mid_turn_steering": "on",
        })
        .to_string(),
    )
    .unwrap();

    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let first = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "First"}),
    );
    assert_eq!(first.json()["result"], "started");
    stream.wait_for("transport_fallback");
    stream.wait_for("queue_changed");

    let state = web.get(&format!("/api/sessions/{id}")).json();
    assert_eq!(state["state"]["steer"], false);
    let steer = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Deferred."}),
    );
    assert_eq!(steer.status, 200, "{}", steer.text());
    assert_eq!(steer.json()["result"], "queued");
    let changed = stream.wait_for("queue_changed");
    let queue_id = changed.data["state"]["queued_messages"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .find(|message| message["text"] == "Deferred.")
        })
        .and_then(|message| message["id"].as_str())
        .expect("the deferred queue id")
        .to_owned();

    gate.store(true, Ordering::Relaxed);
    let mut delivered = false;
    let mut second = false;
    loop {
        let event = stream.next().expect("the event stream ended");
        if event.data["type"] == "user"
            && event.data["text"] == "Deferred."
            && event.data["queue_id"] == queue_id.as_str()
        {
            delivered = true;
        }
        if event.data["type"] == "assistant"
            && event.data["text"]
                .as_str()
                .is_some_and(|text| text.contains("Deferred done."))
        {
            second = true;
        }
        if event.data["type"] == "idle" {
            break;
        }
    }
    assert!(delivered, "the deferred message was delivered");
    assert!(second, "the deferred message ran its own turn");
    assert!(
        provider
            .requests()
            .iter()
            .any(|request| request.body.to_string().contains("Deferred."))
    );
}

#[test]
fn suggestion_predicts_once_and_cancels() {
    let gate = Arc::new(AtomicBool::new(false));
    let provider = Scripted::start(vec![
        Reply::Stream(reply_response("First answer.")),
        Reply::Gate {
            release: Arc::clone(&gate),
            response: reply_response("Never delivered."),
        },
        Reply::Stream(reply_response("Second answer.")),
        Reply::Stream(reply_response("Next step?")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let enabled = web.post(
        &format!("/api/sessions/{id}/config"),
        &json!({"key": "next_question", "value": true}),
    );
    assert_eq!(enabled.json()["state"]["next_question"], true);
    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");

    let mut turn = |text: &str| {
        let sent = web.post(
            &format!("/api/sessions/{id}/message"),
            &json!({"mode": "steer", "text": text}),
        );
        assert_eq!(sent.json()["result"], "started");
        loop {
            let event = stream.next().expect("the event stream ended");
            if event.data["type"] == "idle" {
                break;
            }
        }
    };
    turn("First");
    let first_turn = web.get(&format!("/api/sessions/{id}")).json()["state"]["suggestion_turn"]
        .as_str()
        .expect("a suggestion turn")
        .to_owned();
    assert!(!first_turn.is_empty());

    let stale = web.post(
        &format!("/api/sessions/{id}/suggestion"),
        &json!({"turn": "not-this-turn"}),
    );
    assert_eq!(stale.json()["status"], "stale");

    let cancelled = web.post(
        &format!("/api/sessions/{id}/suggestion"),
        &json!({"turn": first_turn}),
    );
    assert_eq!(cancelled.json()["status"], "pending");
    for _ in 0..200 {
        if provider.requests().len() >= 2 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let accepted = provider.requests();
    assert_eq!(accepted.len(), 2);
    let suggestion_request = &accepted[1];
    assert!(
        suggestion_request.body["tools"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        suggestion_request.body["instructions"]
            .as_str()
            .unwrap()
            .contains("Predict the person's next message")
    );
    assert!(
        suggestion_request
            .body
            .to_string()
            .contains("First answer.")
    );
    let repeated = web.post(
        &format!("/api/sessions/{id}/suggestion"),
        &json!({"turn": first_turn}),
    );
    assert_eq!(repeated.json()["status"], "pending");
    assert_eq!(provider.requests().len(), 2);
    let stop = web.post(
        &format!("/api/sessions/{id}/suggestion"),
        &json!({"turn": first_turn, "cancel": true}),
    );
    assert_eq!(stop.json()["status"], "cancelled");
    let saved: Value = serde_json::from_slice(
        &fs::read(
            workspace
                .home
                .join("sessions")
                .join(&id)
                .join(".state")
                .join("suggestion.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["status"], "cancelled");
    gate.store(true, Ordering::Relaxed);

    turn("Second");
    let second_turn = web.get(&format!("/api/sessions/{id}")).json()["state"]["suggestion_turn"]
        .as_str()
        .expect("a second suggestion turn")
        .to_owned();
    assert_ne!(second_turn, first_turn);
    let pending = web.post(
        &format!("/api/sessions/{id}/suggestion"),
        &json!({"turn": second_turn}),
    );
    assert_eq!(pending.json()["status"], "pending");
    let ready = stream.wait_for("suggestion");
    assert_eq!(ready.data["turn"], second_turn.as_str());
    assert_eq!(ready.data["status"], "ready");
    assert_eq!(ready.data["text"], "Next step?");
    let saved: Value = serde_json::from_slice(
        &fs::read(
            workspace
                .home
                .join("sessions")
                .join(&id)
                .join(".state")
                .join("suggestion.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["status"], "ready");
    assert_eq!(saved["text"], "Next step?");

    let off = web.post(
        &format!("/api/sessions/{id}/config"),
        &json!({"key": "next_question", "value": false}),
    );
    assert_eq!(off.json()["state"]["next_question"], false);
    let disabled = web.post(
        &format!("/api/sessions/{id}/suggestion"),
        &json!({"turn": second_turn}),
    );
    assert_eq!(disabled.json()["status"], "disabled");
}

#[test]
fn suggestion_uses_copilot_when_the_official_cli_is_configured() {
    let workspace = Workspace::new();
    workspace.write_settings("https://api.githubcopilot.com/v1");
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let dir = workspace.home.join("sessions").join(&id);
    fs::write(
        dir.join("config.json"),
        json!({
            "provider": "copilot",
            "api_base": "https://api.githubcopilot.com",
            "auth": "auto",
            "model": "test-model",
            "next_question": true,
        })
        .to_string(),
    )
    .unwrap();
    fs::create_dir_all(dir.join(".state")).unwrap();
    fs::write(
        dir.join(".state").join("workbench.json"),
        json!({"outcome": "replied", "turn_id": "fixture-copilot-turn"}).to_string(),
    )
    .unwrap();
    drop(web);

    let web = Web::start_with_env(
        &workspace.home,
        &workspace.project,
        &[
            (
                "COPILOT_CLI_PATH",
                env!("CARGO_BIN_EXE_copilot-runtime-fixture"),
            ),
            ("COPILOT_FIXTURE_SCENARIO", "plain"),
            ("COPILOT_FIXTURE_CAPTURE", ""),
        ],
    );
    let state = web.get(&format!("/api/sessions/{id}")).json();
    assert_eq!(state["state"]["suggestion_turn"], "fixture-copilot-turn");
    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let pending = web.post(
        &format!("/api/sessions/{id}/suggestion"),
        &json!({"turn": "fixture-copilot-turn"}),
    );
    assert_eq!(pending.json()["status"], "pending");
    let ready = stream.wait_for("suggestion");
    assert_eq!(ready.data["status"], "ready");
    assert_eq!(ready.data["text"], "done");
}

#[test]
fn the_first_reply_names_the_session_with_the_exact_prompt() {
    let provider = Scripted::start(vec![
        Reply::Stream(reply_response("First answer.")),
        Reply::Stream(reply_response("**Title: \"Fixture Title\"**")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    workspace.set_session_titles("auto");
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Name me"}),
    );
    assert_eq!(sent.json()["result"], "started");
    let titled = stream.wait_for("title");
    assert_eq!(titled.data["title"], "Fixture Title");
    assert_eq!(stream.wait_for("idle").data["type"], "idle");
    let saved: Value = serde_json::from_slice(
        &fs::read(
            workspace
                .home
                .join("sessions")
                .join(&id)
                .join("session.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["title"], "Fixture Title");
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].body["tools"].as_array().unwrap().is_empty());
    assert!(
        requests[1].body["instructions"]
            .as_str()
            .unwrap()
            .starts_with("You name conversations.")
    );
    assert!(requests[1].body.to_string().contains("The person wrote:"));
    let transcript: Value = serde_json::from_slice(
        &fs::read(
            workspace
                .home
                .join("sessions")
                .join(&id)
                .join("transcript.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let replies = transcript["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item.get("role").and_then(Value::as_str) == Some("assistant"))
        .count();
    assert_eq!(replies, 1);
}

#[test]
fn auto_titles_can_be_opted_out() {
    let provider = Scripted::start(vec![Reply::Stream(reply_response("First answer."))]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Do not name me"}),
    );
    assert_eq!(sent.json()["result"], "started");
    assert_eq!(stream.wait_for("idle").data["type"], "idle");
    thread::sleep(Duration::from_millis(200));
    assert_eq!(provider.requests().len(), 1);
    let saved: Value = serde_json::from_slice(
        &fs::read(
            workspace
                .home
                .join("sessions")
                .join(&id)
                .join("session.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(saved.get("title").is_none());
}

#[test]
fn a_manual_title_wins_over_an_in_flight_auto_title() {
    let gate = Arc::new(AtomicBool::new(false));
    let provider = Scripted::start(vec![
        Reply::Stream(reply_response("First answer.")),
        Reply::Gate {
            release: Arc::clone(&gate),
            response: reply_response("Auto Title"),
        },
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    workspace.set_session_titles("auto");
    let web = Web::start(&workspace.home, &workspace.project);
    let project = workspace.project_path();
    let id = create_session(&web, &project);
    let mut stream = Stream::open(&web, &format!("/api/sessions/{id}/events"), None);
    assert_eq!(stream.next().expect("hello").data["type"], "hello");
    let sent = web.post(
        &format!("/api/sessions/{id}/message"),
        &json!({"mode": "steer", "text": "Name me later"}),
    );
    assert_eq!(sent.json()["result"], "started");
    for _ in 0..200 {
        if provider.requests().len() >= 2 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(provider.requests().len(), 2);
    let renamed = web.post(
        &format!("/api/sessions/{id}/title"),
        &json!({"title": "Manual Title"}),
    );
    assert_eq!(renamed.status, 200, "{}", renamed.text());
    assert_eq!(renamed.json()["state"]["title"], "Manual Title");
    gate.store(true, Ordering::Relaxed);
    thread::sleep(Duration::from_millis(200));
    let saved: Value = serde_json::from_slice(
        &fs::read(
            workspace
                .home
                .join("sessions")
                .join(&id)
                .join("session.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["title"], "Manual Title");
}

fn wait_for_hooks(path: &Path, predicate: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let log = fs::read_to_string(path).unwrap_or_default();
        let events: Vec<Value> = log
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .map(|line| serde_json::from_str(line).expect("hook event JSON"))
            .collect();
        if predicate(&events) {
            return events;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for hooks: {events:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn profile_hooks_open_resumed_web_sessions_refuse_bash_and_report_turn_timing() {
    let provider = Scripted::start(vec![
        Reply::Stream(tool_response(json!({"command": "echo forbidden"}))),
        Reply::Stream(reply_response("The command was refused.")),
    ]);
    let workspace = Workspace::new();
    workspace.write_settings(&provider.api_base());
    let root = workspace._root.path();
    let log = root.join("hook.log");
    let record = root.join("record.sh");
    fs::write(&record, "#!/bin/sh\ncat >> \"$1\"\n").unwrap();
    let deny = root.join("deny.sh");
    fs::write(
        &deny,
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> \"$1\"\n\
         case \"$body\" in *forbidden*) echo 'blocked by policy' >&2; exit 2;; esac\n",
    )
    .unwrap();
    let command = |script: &Path| format!("/bin/sh '{}' '{}'", script.display(), log.display());
    let settings_path = workspace.home.join("config.json");
    let mut settings: Value = serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
    settings["hooks"] = json!({
        "on_session_start": [command(&record)],
        "pre_bash": [command(&deny)],
        "post_turn": [command(&record)],
    });
    fs::write(&settings_path, settings.to_string()).unwrap();

    let web = Web::start(&workspace.home, &workspace.project);
    let id = create_session(&web, &workspace.project_path());
    let events = send_and_wait(&web, &id, "run the forbidden command");
    let end = events
        .iter()
        .find(|event| event["type"] == "tool_end")
        .expect("the refused tool result");
    assert!(
        end["output"]
            .as_str()
            .unwrap()
            .contains("bash: blocked by hook: blocked by policy"),
        "{end}"
    );
    let hooks = wait_for_hooks(&log, |events| {
        events.iter().any(|event| event["event"] == "post_turn")
    });
    let names: Vec<_> = hooks
        .iter()
        .filter_map(|event| event["event"].as_str())
        .collect();
    assert_eq!(names, ["on_session_start", "pre_bash", "post_turn"]);
    assert_eq!(hooks[1]["command"], "echo forbidden");
    assert_eq!(hooks[2]["status"], "replied");
    assert_eq!(hooks[2]["session"], id);
    assert!(
        hooks[2]["elapsed_s"]
            .as_f64()
            .is_some_and(|elapsed| elapsed >= 0.0)
    );

    drop(web);
    let web = Web::start(&workspace.home, &workspace.project);
    let loaded = web.get(&format!("/api/sessions/{id}"));
    assert_eq!(loaded.status, 200, "{}", loaded.text());
    wait_for_hooks(&log, |events| {
        events
            .iter()
            .filter(|event| event["event"] == "on_session_start")
            .count()
            == 2
    });
}

fn repository_snapshot(project: &Path) -> (String, String, String, String, String) {
    (
        git(project, &["branch", "--show-current"]),
        git(project, &["rev-parse", "HEAD"]),
        git(
            project,
            &["status", "--porcelain=v1", "--untracked-files=no"],
        ),
        git(project, &["worktree", "list", "--porcelain"]),
        git(
            project,
            &["for-each-ref", "--format=%(refname)", "refs/heads"],
        ),
    )
}

fn worktree_count(home: &Path, project: &Path) -> usize {
    let parent =
        home.join("worktrees")
            .join(project.file_name().unwrap().to_string_lossy().replace(
                |ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-')),
                "-",
            ));
    fs::read_dir(parent)
        .map(|rows| rows.filter_map(Result::ok).count())
        .unwrap_or(0)
}

#[test]
fn a_selected_repository_makes_a_worktree_session_without_touching_the_source() {
    let workspace = Workspace::new();
    workspace.write_settings("http://127.0.0.1:9/v1");
    let project = project_repository(&workspace);
    let base = git(&project, &["branch", "--show-current"]);
    assert!(!base.is_empty());
    let web = Web::start(&workspace.home, &workspace.project);
    let before = repository_snapshot(&project);
    assert_eq!(git(&project, &["remote"]), "", "the fixture has no remote");

    let refused = web.post(
        "/api/sessions",
        &json!({"cwd": project, "worktree": {"branch": "fh/live-test", "base": base}}),
    );
    assert_eq!(refused.status, 409, "{}", refused.text());
    assert_eq!(refused.json()["code"], "needs_trust");
    assert_eq!(
        repository_snapshot(&project),
        before,
        "an untrusted repository is not touched"
    );
    assert!(
        !workspace.home.join("worktrees").exists(),
        "no worktree was made before trust"
    );
    let invalid_untrusted = web.post(
        "/api/sessions",
        &json!({"cwd": project, "worktree": {"branch": "", "base": base}}),
    );
    assert_eq!(
        invalid_untrusted.status,
        409,
        "{}",
        invalid_untrusted.text()
    );
    assert_eq!(invalid_untrusted.json()["code"], "needs_trust");
    assert_eq!(repository_snapshot(&project), before);
    assert!(!workspace.home.join("worktrees").exists());

    let trusted = web.post("/api/trust", &json!({"cwd": project, "trusted": true}));
    assert_eq!(trusted.status, 200, "{}", trusted.text());
    for data in [
        json!({"no_project": true, "worktree": {"branch": "fh/live-test"}}),
        json!({"cwd": project, "worktree": true}),
    ] {
        let invalid = web.post("/api/sessions", &data);
        assert_eq!(invalid.status, 400, "{}", invalid.text());
        assert_eq!(repository_snapshot(&project), before);
    }
    let created = web.post(
        "/api/sessions",
        &json!({"cwd": project, "worktree": {"branch": "fh/live-test", "base": base}}),
    );
    assert_eq!(created.status, 200, "{}", created.text());
    let id = created.json()["id"]
        .as_str()
        .expect("a session id")
        .to_owned();
    let loaded = web.get(&format!("/api/sessions/{id}")).json();
    let state = &loaded["state"];
    let project_text = project.to_string_lossy().into_owned();
    assert_eq!(state["project"], json!(project_text));
    let target = state["cwd"].as_str().expect("the worktree cwd").to_owned();
    assert!(
        Path::new(&target).is_dir(),
        "{target} is the worktree folder"
    );
    let home = fs::canonicalize(&workspace.home).unwrap();
    assert!(Path::new(&target).starts_with(home.join("worktrees")));

    let meta: Value = serde_json::from_slice(
        &fs::read(session_dir(&workspace, &id).join("session.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(meta["cwd"], json!(target));
    assert_eq!(meta["project"], json!(project.to_string_lossy()));
    assert_eq!(meta["worktree"]["branch"], json!("fh/live-test"));
    assert_eq!(meta["worktree"]["base"], json!(base));

    let after = repository_snapshot(&project);
    assert_eq!(after.0, before.0, "the source checkout stays on its branch");
    assert_eq!(after.1, before.1, "the source HEAD stays put");
    assert_eq!(after.2, "", "the source worktree stays clean");
    assert!(
        after.3.contains(&format!("worktree {target}")),
        "the new worktree is linked from the source: {}",
        after.3
    );
    assert_eq!(worktree_count(&workspace.home, &project), 1);

    for (body, expected) in [
        (json!({"branch": "", "base": base}), 400),
        (json!({"branch": "bad..name", "base": base}), 409),
        (json!({"branch": "fh/other", "base": "no-such-ref"}), 409),
        (json!({"branch": "fh/live-test", "base": base}), 409),
        (json!({"branch": "fh/bad-base", "base": "-main"}), 400),
    ] {
        let answer = web.post("/api/sessions", &json!({"cwd": project, "worktree": body}));
        assert_eq!(
            answer.status,
            expected,
            "{}: {}",
            answer.status,
            answer.text()
        );
        assert_eq!(answer.json()["code"], "workbench", "{}", answer.text());
        assert_eq!(repository_snapshot(&project), after, "{}", answer.text());
        assert_eq!(
            worktree_count(&workspace.home, &project),
            1,
            "{}",
            answer.text()
        );
    }
}

#[test]
fn workbench_restore_purge_and_cleanup_use_fresh_test_folders() {
    let workspace = Workspace::new();
    workspace.write_settings("http://127.0.0.1:9");
    let project = workspace.project_path();
    let web = Web::start(&workspace.home, &project);
    let id = create_session(&web, &project);
    let dir = session_dir(&workspace, &id);
    assert!(dir.join("session.json").is_file());

    let deleted = web.post(&format!("/api/sessions/{id}/delete"), &json!({}));
    assert_eq!(deleted.status, 200, "{}", deleted.text());
    assert!(!dir.exists());
    let trash_dir = workspace.home.join("trash").join(&id);
    assert!(trash_dir.join("session.json").is_file());
    let trash = web.get("/api/workbench/trash").json();
    assert!(
        trash["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == id),
        "{trash}"
    );

    let restored = web.post("/api/workbench/restore", &json!({"id": id}));
    assert_eq!(restored.status, 200, "{}", restored.text());
    assert_eq!(restored.json()["id"], id);
    assert!(dir.join("session.json").is_file());
    assert!(!trash_dir.exists());
    assert!(!dir.join(".trashed-at").exists());

    let deleted = web.post(&format!("/api/sessions/{id}/delete"), &json!({}));
    assert_eq!(deleted.status, 200, "{}", deleted.text());
    let wrong = web.post(
        "/api/workbench/purge",
        &json!({"id": id, "confirm": "not-the-id"}),
    );
    assert_eq!(wrong.status, 400, "{}", wrong.text());
    let purged = web.post("/api/workbench/purge", &json!({"id": id, "confirm": id}));
    assert_eq!(purged.status, 200, "{}", purged.text());
    assert!(!trash_dir.exists());

    let workspaces = workspace.home.join("workspaces");
    let loose = workspaces.join("fresh-loose");
    let owned = workspaces.join("fresh-owned");
    fs::create_dir_all(&loose).unwrap();
    fs::create_dir_all(&owned).unwrap();
    fs::write(loose.join("scratch.txt"), "scratch").unwrap();
    fs::write(owned.join("kept.txt"), "kept").unwrap();

    let listed = web.get("/api/workbench/workspaces").json();
    let names: Vec<&str> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert!(names.contains(&"fresh-loose"), "{listed}");
    assert!(names.contains(&"fresh-owned"), "{listed}");

    let cleaned = web.post(
        "/api/workbench/cleanup",
        &json!({"id": "fresh-loose", "confirm": "fresh-loose"}),
    );
    assert_eq!(cleaned.status, 200, "{}", cleaned.text());
    assert!(!loose.exists());

    let trusted = web.post("/api/trust", &json!({"cwd": owned, "trusted": true}));
    assert_eq!(trusted.status, 200, "{}", trusted.text());
    let owned_session = web.post("/api/sessions", &json!({"cwd": owned}));
    assert_eq!(owned_session.status, 200, "{}", owned_session.text());
    let refused = web.post(
        "/api/workbench/cleanup",
        &json!({"id": "fresh-owned", "confirm": "fresh-owned"}),
    );
    assert_eq!(refused.status, 409, "{}", refused.text());
    assert!(owned.join("kept.txt").is_file());
}
