//! Localhost fixtures for the native Responses turn. They drive the real prompt/transcript, HTTP and Bash code; no
//! real profile, credential or provider is touched.

#[path = "support/oauth.rs"]
mod oauth;

use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use freehand::runtime::Cancel;
use freehand::runtime::calltrace;
use freehand::runtime::compaction;
use freehand::runtime::providers::StreamError;
use freehand::runtime::providers::http::HttpError;
use freehand::runtime::providers::responses_ws::Steering;
use freehand::runtime::responses_turn::{
    self, CompactionEvent, CompactionReason, CredentialKind, Event, Outcome, RetryLayer, Usage,
};
use freehand::storage::auth::Store;
use freehand::storage::{transcript, write_private};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpListener as TokioTcpListener;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::http::Request;
use tokio_tungstenite::{WebSocketStream, accept_hdr_async};

const LIMIT: Duration = Duration::from_secs(5);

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

#[derive(Debug, Clone)]
struct Reply {
    response: Value,
    terminal: bool,
    events: Option<Vec<Value>>,
    json: bool,
    status: u16,
    headers: Vec<(String, String)>,
}

impl Reply {
    fn completed(response: Value) -> Self {
        Self {
            response,
            terminal: true,
            events: None,
            json: false,
            status: 200,
            headers: Vec::new(),
        }
    }

    fn interrupted(response: Value) -> Self {
        Self {
            response,
            terminal: false,
            events: None,
            json: false,
            status: 200,
            headers: Vec::new(),
        }
    }

    fn events(events: Vec<Value>) -> Self {
        Self {
            response: Value::Null,
            terminal: true,
            events: Some(events),
            json: false,
            status: 200,
            headers: Vec::new(),
        }
    }

    fn json(response: Value) -> Self {
        Self {
            response,
            terminal: true,
            events: None,
            json: true,
            status: 200,
            headers: Vec::new(),
        }
    }

    fn status(status: u16, response: Value) -> Self {
        Self {
            status,
            ..Self::json(response)
        }
    }

    fn status_with(status: u16, response: Value, name: &str, value: &str) -> Self {
        let mut reply = Self::status(status, response);
        reply.headers.push((name.to_owned(), value.to_owned()));
        reply
    }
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
                            let _ = stream.set_read_timeout(Some(LIMIT));
                            let _ = stream.set_write_timeout(Some(LIMIT));
                            let Ok(hit) = read_request(&mut stream) else {
                                continue;
                            };
                            let streamed = hit
                                .body
                                .get("stream")
                                .and_then(Value::as_bool)
                                .unwrap_or(true);
                            captured.lock().expect("capture lock").push(hit);
                            if answered < script.len() {
                                let reply = &script[answered];
                                answered += 1;
                                if reply.json {
                                    write_json_with(
                                        &mut stream,
                                        reply.status,
                                        &reply.headers,
                                        &reply.response,
                                    );
                                } else if let Some(events) = &reply.events {
                                    write_events(&mut stream, events);
                                } else if streamed {
                                    write_stream(&mut stream, reply);
                                } else {
                                    write_json(&mut stream, 200, &reply.response);
                                }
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

    fn url(&self) -> &str {
        &self.url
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
    let mut byte = [0u8; 1];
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
        headers.push((name.to_owned(), value.trim().to_owned()));
    }
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body)?;
    let body = serde_json::from_slice(&body)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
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
    stream.write_all(head.as_bytes()).expect("fixture head");
}

fn write_event(stream: &mut TcpStream, event: &Value) {
    let kind = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("message");
    let line = format!("event: {kind}\ndata: {event}\n\n");
    stream.write_all(line.as_bytes()).expect("fixture event");
}

fn write_stream(stream: &mut TcpStream, reply: &Reply) {
    write_head(
        stream,
        200,
        &[
            ("Content-Type", "text/event-stream"),
            ("Connection", "close"),
        ],
    );
    let response = &reply.response;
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
    if reply.terminal {
        let mut final_response = response.clone();
        final_response["output"] = json!([]);
        write_event(
            stream,
            &json!({"type": "response.completed", "response": final_response}),
        );
    }
    stream.flush().expect("fixture flush");
}

fn write_events(stream: &mut TcpStream, events: &[Value]) {
    write_head(
        stream,
        200,
        &[
            ("Content-Type", "text/event-stream"),
            ("Connection", "close"),
        ],
    );
    for event in events {
        write_event(stream, event);
    }
    stream.flush().expect("fixture flush");
}

fn write_json(stream: &mut TcpStream, status: u16, body: &Value) {
    write_json_with(stream, status, &[], body);
}

fn write_json_with(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(String, String)],
    body: &Value,
) {
    let body = body.to_string();
    let length = body.len().to_string();
    let mut all: Vec<(&str, &str)> = vec![
        ("Content-Type", "application/json"),
        ("Content-Length", &length),
    ];
    for (name, value) in headers {
        all.push((name.as_str(), value.as_str()));
    }
    all.push(("Connection", "close"));
    write_head(stream, status, &all);
    stream.write_all(body.as_bytes()).expect("fixture body");
    stream.flush().expect("fixture flush");
}

fn profile(root: &Path, api_base: &str, progress_updates: Option<Value>) -> io::Result<PathBuf> {
    let transcript = json!({"items": [
        {"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": "Create the note."}
        ]},
        {"type": "reasoning", "id": "unsigned", "summary": []},
        {"type": "reasoning", "id": "rs0", "summary": [], "encrypted_content": "enc0"}
    ]});
    profile_with(
        root,
        &format!("{api_base}/v1"),
        "openai-responses",
        transcript,
        progress_updates,
    )
}

fn profile_with(
    root: &Path,
    api_base: &str,
    provider: &str,
    transcript: Value,
    progress_updates: Option<Value>,
) -> io::Result<PathBuf> {
    let session = root.join("session");
    fs::create_dir_all(&session)?;
    let mut config = json!({
        "provider": provider,
        "model": "fixture-model",
        "reasoning_effort": "high",
        "workdir": root.join("work").to_string_lossy(),
        "api_base": api_base,
        "stream": true,
        "prompt_cache_key": true,
        "keep_reasoning_items": true,
        "stream_idle_timeout_ms": 5000,
    });
    if let Some(progress_updates) = progress_updates {
        config["progress_updates"] = progress_updates;
    }
    fs::write(
        session.join("config.json"),
        serde_json::to_vec_pretty(&config)?,
    )?;
    fs::write(
        session.join("prompt.md"),
        "Fixture prompt. Your editable context is stored in {transcript_path}.\n",
    )?;
    fs::write(
        session.join("transcript.json"),
        serde_json::to_vec_pretty(&transcript)?,
    )?;
    Ok(session)
}

fn set_config(session: &Path, patch: Value) -> io::Result<()> {
    let mut config: Value = serde_json::from_slice(&fs::read(session.join("config.json"))?)?;
    let settings = config.as_object_mut().expect("profile config object");
    for (key, value) in patch.as_object().expect("config patch object") {
        settings.insert(key.clone(), value.clone());
    }
    fs::write(session.join("config.json"), config.to_string())
}

fn compaction_transcript() -> Value {
    json!({"items": [
        {"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": "First task"}
        ]},
        {"type": "message", "role": "assistant", "id": "msg_first", "content": [
            {"type": "output_text", "text": "First answer"}
        ]},
        {"type": "function_call", "id": "fc_first", "call_id": "call_compaction_1",
         "name": "bash", "arguments": json!({"command": "ls"}).to_string()},
        {"type": "function_call_output", "call_id": "call_compaction_1", "output": "ok"},
        {"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": "Second task"}
        ]}
    ]})
}

fn compaction_events(events: &[Event]) -> Vec<&CompactionEvent> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Compaction { event, .. } => Some(event),
            _ => None,
        })
        .collect()
}

fn text_response(id: &str, text: &str, usage: Value) -> Value {
    json!({
        "id": id,
        "status": "completed",
        "model": "fixture-model",
        "output": [{
            "type": "message",
            "id": format!("msg_{id}"),
            "role": "assistant",
            "content": [{"type": "output_text", "text": text, "annotations": []}]
        }],
        "usage": usage,
    })
}

fn replies(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Reply { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn chat_tool_call(id: &str, arguments: &str) -> Value {
    json!({
        "index": 0,
        "id": id,
        "type": "function",
        "function": {"name": "bash", "arguments": arguments},
    })
}

fn chat_events(content: &str, tool_call: Option<Value>, finish: &str) -> Vec<Value> {
    let mut events = vec![json!({
        "model": "fixture-model",
        "choices": [{"index": 0, "delta": {"role": "assistant", "content": content}}],
    })];
    if let Some(tool_call) = tool_call {
        events.push(json!({
            "choices": [{"index": 0, "delta": {"tool_calls": [tool_call]}}],
        }));
    }
    events.push(json!({
        "choices": [{"index": 0, "delta": {}, "finish_reason": finish}],
    }));
    events.push(json!({
        "choices": [],
        "usage": {"prompt_tokens": 10, "completion_tokens": 2},
    }));
    events
}

fn anthropic_events(
    text: &str,
    tool: Option<(&str, &str, String)>,
    stop_reason: &str,
) -> Vec<Value> {
    let mut events = vec![json!({
        "type": "message_start",
        "message": {
            "id": "msg_fixture",
            "type": "message",
            "role": "assistant",
            "model": "fixture-model",
            "content": [],
            "stop_reason": null,
            "usage": {"input_tokens": 10, "output_tokens": 1},
        },
    })];
    let mut index = 0;
    if !text.is_empty() {
        events.push(json!({
            "type": "content_block_start",
            "index": index,
            "content_block": {"type": "text", "text": ""},
        }));
        events.push(json!({
            "type": "content_block_delta",
            "index": index,
            "delta": {"type": "text_delta", "text": text},
        }));
        events.push(json!({"type": "content_block_stop", "index": index}));
        index += 1;
    }
    if let Some((id, name, arguments)) = tool {
        events.push(json!({
            "type": "content_block_start",
            "index": index,
            "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}},
        }));
        events.push(json!({
            "type": "content_block_delta",
            "index": index,
            "delta": {"type": "input_json_delta", "partial_json": arguments},
        }));
        events.push(json!({"type": "content_block_stop", "index": index}));
    }
    events.push(json!({
        "type": "message_delta",
        "delta": {"stop_reason": stop_reason},
        "usage": {"output_tokens": 5},
    }));
    events.push(json!({"type": "message_stop"}));
    events
}

async fn run_fixture(
    session: &Path,
    cancel: &Cancel,
    observe: impl FnMut(Event) -> io::Result<()>,
) -> Result<responses_turn::Report, responses_turn::Error> {
    run_fixture_with_key(session, None, cancel, observe).await
}

async fn run_fixture_with_key(
    session: &Path,
    api_key: Option<&str>,
    cancel: &Cancel,
    observe: impl FnMut(Event) -> io::Result<()>,
) -> Result<responses_turn::Report, responses_turn::Error> {
    let config = serde_json::from_slice(&fs::read(session.join("config.json")).unwrap()).unwrap();
    responses_turn::run_turn(
        responses_turn::Turn {
            session,
            config: &config,
            start_turn: 0,
            api_key,
            home: session,
            auth_base: "http://127.0.0.1:1",
            steering: None,
            hooks: None,
        },
        cancel,
        observe,
    )
    .await
}

#[tokio::test]
async fn two_requests_run_one_printf_tool_and_persist_the_transcript()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let arguments = json!({
        "command": "printf 'hello from rust fixture' > note.txt && cat note.txt",
        "description": "Create the fixture note"
    })
    .to_string();
    let first = json!({
        "id": "resp-1",
        "status": "completed",
        "model": "fixture-model",
        "output": [
            {"type": "reasoning", "id": "rs1", "summary": [], "encrypted_content": "enc1"},
            {"type": "message", "id": "msg1", "role": "assistant", "content": [
                {"type": "output_text", "text": "Let me create the file.", "annotations": []}
            ]},
            {"type": "function_call", "id": "fc1", "call_id": "call_bash_1", "name": "bash",
             "arguments": arguments}
        ],
        "usage": {
            "input_tokens": 1000,
            "input_tokens_details": {"cached_tokens": 900},
            "output_tokens": 50,
            "output_tokens_details": {"reasoning_tokens": 20}
        }
    });
    let second = text_response(
        "resp-2",
        "hello.txt written",
        json!({
            "input_tokens": 1001,
            "input_tokens_details": {"cached_tokens": 900},
            "output_tokens": 50,
            "output_tokens_details": {"reasoning_tokens": 20}
        }),
    );
    let server = Scripted::start(vec![Reply::completed(first), Reply::completed(second)]);
    let session = profile(root.path(), server.url(), None)?;
    let mut events = Vec::new();
    let report = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "hello.txt written".to_owned()
        }
    );
    assert_eq!(
        report.usage,
        Usage {
            input_tokens: 2001,
            cached_tokens: 1800,
            cache_write_tokens: 0,
            output_tokens: 100,
            reasoning_tokens: 40,
        }
    );
    assert_eq!(
        replies(&events),
        vec!["Let me create the file.", "hello.txt written"]
    );
    assert!(events.iter().any(
        |event| matches!(event, Event::ToolCall { call: 1, name: Some(name), .. } if name == "bash")
    ));
    assert!(events.iter().any(|event| matches!(
        event,
        Event::ToolResult { call: 1, output, .. } if output.text().contains("hello from rust fixture")
    )));

    let requests = server.requests();
    assert_eq!(
        requests.len(),
        2,
        "a reply without a tool call ends the turn"
    );
    assert_eq!(requests[0].path, "/v1/responses");
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    assert_eq!(requests[0].header("authorization"), None);
    assert_eq!(requests[0].body["store"], false);
    assert_eq!(requests[0].body["stream"], true);
    assert_eq!(requests[0].body["reasoning"], json!({"effort": "high"}));
    assert_eq!(requests[0].body["tools"][0]["name"], "bash");
    let instructions = requests[0].body["instructions"]
        .as_str()
        .expect("instructions");
    assert!(instructions.contains(&format!("{}/transcript.json", session.display())));
    assert!(!instructions.contains("{transcript_path}"));
    assert_eq!(
        requests[0].body["input"],
        json!([
            {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "Create the note."}
            ]},
            {"type": "reasoning", "summary": [], "encrypted_content": "enc0"}
        ])
    );

    let input = requests[1].body["input"].as_array().expect("second input");
    assert_eq!(input.len(), 6);
    assert_eq!(input[0], requests[0].body["input"][0]);
    assert_eq!(
        input[1],
        json!({"type": "reasoning", "summary": [], "encrypted_content": "enc0"})
    );
    assert_eq!(
        input[2],
        json!({"type": "reasoning", "summary": [], "encrypted_content": "enc1"})
    );
    assert_eq!(
        input[3],
        json!({"type": "message", "role": "assistant", "content": [
            {"type": "output_text", "text": "Let me create the file.", "annotations": []}
        ]})
    );
    assert_eq!(
        input[4],
        json!({"type": "function_call", "call_id": "call_bash_1", "name": "bash", "arguments": arguments})
    );
    assert_eq!(input[5]["type"], "function_call_output");
    assert_eq!(input[5]["call_id"], "call_bash_1");
    let output = input[5]["output"].as_str().expect("tool output");
    assert!(output.contains("hello from rust fixture"));
    assert!(output.contains("[exit 0"));
    assert!(!input.iter().any(|item| {
        matches!(
            item.get("id").and_then(Value::as_str),
            Some("msg1" | "unsigned")
        )
    }));

    assert_eq!(
        fs::read_to_string(root.path().join("work/note.txt"))?,
        "hello from rust fixture"
    );
    let raw: Value = serde_json::from_slice(&fs::read(session.join("transcript.json"))?)?;
    let items = raw["items"].as_array().expect("saved items");
    assert!(
        items
            .iter()
            .any(|item| { item.get("id").and_then(Value::as_str) == Some("msg1") })
    );
    assert!(
        items
            .iter()
            .any(|item| { item.get("id").and_then(Value::as_str) == Some("unsigned") })
    );
    assert!(items.iter().any(|item| {
        item["type"] == "function_call_output" && item["call_id"] == "call_bash_1"
    }));
    assert!(items.iter().any(|item| {
        item["type"] == "message" && item["content"][0]["text"] == "hello.txt written"
    }));
    let resumed = transcript::resume(&session)?.expect("saved transcript");
    assert_eq!(resumed.items.len(), items.len());
    let last_good: Value =
        serde_json::from_slice(&fs::read(session.join(".state/transcript.last_good.json"))?)?;
    assert_eq!(last_good, raw);
    Ok(())
}

#[tokio::test]
async fn progress_prompt_is_added_only_for_exactly_true() -> Result<(), Box<dyn std::error::Error>>
{
    for (value, expected) in [
        (json!("true"), false),
        (json!(1), false),
        (json!(true), true),
    ] {
        let root = tempfile::tempdir()?;
        let server = Scripted::start(vec![Reply::completed(text_response(
            "resp",
            "ok",
            json!({"input_tokens": 1, "output_tokens": 1}),
        ))]);
        let session = profile(root.path(), server.url(), Some(value.clone()))?;
        let report = run_fixture(&session, &Cancel::new(), |_| Ok(())).await?;
        assert_eq!(
            report.outcome,
            Outcome::Done {
                reply: "ok".to_owned()
            }
        );
        let instructions = server.requests()[0].body["instructions"]
            .as_str()
            .expect("instructions")
            .to_owned();
        assert_eq!(
            instructions.contains("## Progress updates"),
            expected,
            "progress_updates={value}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn safety_refusal_keeps_nothing_and_runs_no_tool() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let arguments = json!({
        "command": "printf refused > refused.txt",
        "description": "Write a refused note"
    })
    .to_string();
    let response = json!({
        "id": "resp-refusal",
        "status": "completed",
        "model": "fixture-model",
        "refusal": {"type": "refusal", "category": "cyber"},
        "output": [
            {"type": "function_call", "id": "fc1", "call_id": "call_refused", "name": "bash",
             "arguments": arguments},
            {"type": "message", "role": "assistant", "content": [
                {"type": "refusal", "refusal": "Declined."}
            ]}
        ],
        "usage": {"input_tokens": 10, "output_tokens": 0}
    });
    let server = Scripted::start(vec![Reply::completed(response)]);
    let session = profile(root.path(), server.url(), None)?;
    let before = fs::read(session.join("transcript.json"))?;
    let mut events = Vec::new();
    let report = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Refused {
            message: "the model's safety classifier declined this turn (cyber); nothing from that \
                      response was kept or run"
                .to_owned(),
            category: Some("cyber".to_owned()),
        }
    );
    assert_eq!(report.usage.input_tokens, 10);
    assert_eq!(fs::read(session.join("transcript.json"))?, before);
    assert!(!root.path().join("work/refused.txt").exists());
    assert_eq!(server.requests().len(), 1);
    assert!(events.iter().any(
        |event| matches!(event, Event::Refusal { category: Some(category) } if category == "cyber")
    ));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::ToolCall { .. } | Event::ToolResult { .. }))
    );
    Ok(())
}

#[tokio::test]
async fn an_interrupted_stream_is_a_visible_transport_error()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![Reply::interrupted(text_response(
        "resp-cut",
        "half an answer",
        json!({"input_tokens": 5, "output_tokens": 1}),
    ))]);
    let session = profile(root.path(), server.url(), None)?;
    let mut config: Value = serde_json::from_slice(&fs::read(session.join("config.json"))?)?;
    config["stream_max_retries"] = json!(0);
    fs::write(session.join("config.json"), config.to_string())?;
    let before = fs::read(session.join("transcript.json"))?;
    let error = run_fixture(&session, &Cancel::new(), |_| Ok(()))
        .await
        .expect_err("interrupted stream");
    assert!(matches!(
        &error,
        responses_turn::Error::Http(HttpError::Stream(StreamError::Interrupted(_)))
    ));
    assert!(error.to_string().contains("before response.completed"));
    assert_eq!(fs::read(session.join("transcript.json"))?, before);
    assert_eq!(server.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn cancelling_the_turn_kills_the_running_bash_command()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let arguments = json!({
        "command": "sleep 30; printf late > late.txt",
        "description": "Wait before writing"
    })
    .to_string();
    let response = json!({
        "id": "resp-cancel",
        "status": "completed",
        "model": "fixture-model",
        "output": [
            {"type": "function_call", "id": "fc1", "call_id": "call_cancel", "name": "bash",
             "arguments": arguments}
        ],
        "usage": {"input_tokens": 5, "output_tokens": 1}
    });
    let server = Scripted::start(vec![Reply::completed(response)]);
    let session = profile(root.path(), server.url(), None)?;
    let before = fs::read(session.join("transcript.json"))?;
    let cancel = Cancel::new();
    let session_for_turn = session.clone();
    let cancel_for_turn = cancel.clone();
    let task =
        tokio::spawn(
            async move { run_fixture(&session_for_turn, &cancel_for_turn, |_| Ok(())).await },
        );
    let capture = session.join("log/outputs/t001_c1.txt");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !capture.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("bash started");
    cancel.cancel();
    let report = task.await.expect("turn task")?;

    assert_eq!(report.outcome, Outcome::Cancelled);
    assert_eq!(fs::read(session.join("transcript.json"))?, before);
    assert!(!root.path().join("work/late.txt").exists());
    assert_eq!(server.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn chat_tool_continuation_uses_native_messages_and_tool_results()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let arguments = json!({
        "command": "printf 'hello from chat fixture' > chat-note.txt && cat chat-note.txt",
        "description": "Create the chat note"
    })
    .to_string();
    let server = Scripted::start(vec![
        Reply::events(chat_events(
            "Let me create the file.",
            Some(chat_tool_call("call_chat_1", &arguments)),
            "tool_calls",
        )),
        Reply::events(chat_events("chat note written", None, "stop")),
    ]);
    let session = profile_with(
        root.path(),
        &format!("{}/v1", server.url()),
        "openai-chat",
        json!({"items": [{"role": "user", "content": "Create the note."}]}),
        None,
    )?;
    fs::write(
        session.join("prompt.md"),
        "Images arrive as {image_part}.\n",
    )?;
    let mut events = Vec::new();
    let report = run_fixture_with_key(&session, Some("fixture-key"), &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "chat note written".to_owned()
        }
    );
    assert_eq!(
        replies(&events),
        vec!["Let me create the file.", "chat note written"]
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/v1/chat/completions");
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer fixture-key")
    );
    assert_eq!(requests[0].body["stream"], true);
    assert_eq!(requests[0].body["tools"][0]["function"]["name"], "bash");
    assert_eq!(
        requests[0].body["messages"][0]["content"],
        "Images arrive as an image_url part.\n"
    );
    assert_eq!(
        requests[0].body["messages"][1],
        json!({"role": "user", "content": "Create the note."})
    );

    let messages = requests[1].body["messages"]
        .as_array()
        .expect("second messages");
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[2]["role"], "assistant");
    assert_eq!(messages[2]["content"], "Let me create the file.");
    assert_eq!(messages[2]["tool_calls"][0]["function"]["name"], "bash");
    assert_eq!(
        messages[2]["tool_calls"][0]["function"]["arguments"],
        arguments
    );
    assert_eq!(messages[3]["role"], "tool");
    assert_eq!(messages[3]["tool_call_id"], "call_chat_1");
    let output = messages[3]["content"].as_str().expect("chat tool output");
    assert!(output.contains("hello from chat fixture"));
    assert!(output.contains("[exit 0"));

    assert_eq!(
        fs::read_to_string(root.path().join("work/chat-note.txt"))?,
        "hello from chat fixture"
    );
    let saved = transcript::resume(&session)?.expect("saved transcript");
    assert_eq!(saved.items[1]["role"], "assistant");
    assert_eq!(saved.items[2]["role"], "tool");
    assert_eq!(saved.items[2]["tool_call_id"], "call_chat_1");
    Ok(())
}

#[tokio::test]
async fn anthropic_tool_continuation_marks_cache_points_and_uses_native_blocks()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let arguments = json!({
        "command": "printf 'hello from anthropic fixture' > anthropic-note.txt && cat anthropic-note.txt",
        "description": "Create the Anthropic note"
    })
    .to_string();
    let server = Scripted::start(vec![
        Reply::events(anthropic_events(
            "Let me create the file.",
            Some(("toolu_fixture_1", "bash", arguments)),
            "tool_use",
        )),
        Reply::events(anthropic_events("anthropic note written", None, "end_turn")),
    ]);
    let session = profile_with(
        root.path(),
        server.url(),
        "anthropic",
        json!({"items": [
            {"role": "user", "content": [{"type": "text", "text": "Create the note."}]}
        ]}),
        None,
    )?;
    fs::write(
        session.join("prompt.md"),
        "Images arrive as {image_part}.\n",
    )?;
    let mut events = Vec::new();
    let report = run_fixture_with_key(&session, Some("fixture-key"), &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "anthropic note written".to_owned()
        }
    );
    assert_eq!(
        replies(&events),
        vec!["Let me create the file.", "anthropic note written"]
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/v1/messages?beta=true");
    assert_eq!(requests[0].header("x-api-key"), Some("fixture-key"));
    assert_eq!(requests[0].header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    assert_eq!(requests[0].header("accept"), Some("application/json"));
    assert_eq!(requests[0].header("authorization"), None);
    assert_eq!(
        requests[0].body["system"],
        "Images arrive as an image block.\n"
    );
    assert_eq!(
        requests[0].body["messages"][0],
        json!({"role": "user", "content": [{"type": "text", "text": "Create the note."}]})
    );
    assert_eq!(requests[0].body["tools"][0]["name"], "bash");
    assert_eq!(
        requests[0].body["tools"][0]["input_schema"]["type"],
        "object"
    );
    assert!(
        requests[0].body["messages"][0]["content"][0]
            .get("cache_control")
            .is_none()
    );

    let messages = requests[1].body["messages"]
        .as_array()
        .expect("second messages");
    assert_eq!(messages.len(), 3);
    assert_eq!(
        messages[0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["content"][1]["type"], "tool_use");
    assert_eq!(messages[1]["content"][1]["id"], "toolu_fixture_1");
    assert_eq!(messages[2]["role"], "user");
    assert_eq!(messages[2]["content"][0]["type"], "tool_result");
    assert_eq!(messages[2]["content"][0]["tool_use_id"], "toolu_fixture_1");
    let output = messages[2]["content"][0]["content"]
        .as_str()
        .expect("anthropic tool output");
    assert!(output.contains("hello from anthropic fixture"));
    assert!(output.contains("[exit 0"));

    assert_eq!(
        fs::read_to_string(root.path().join("work/anthropic-note.txt"))?,
        "hello from anthropic fixture"
    );
    let saved = transcript::resume(&session)?.expect("saved transcript");
    assert_eq!(saved.items[1]["role"], "assistant");
    assert_eq!(saved.items[1]["content"][1]["type"], "tool_use");
    assert_eq!(saved.items[2]["role"], "user");
    assert_eq!(saved.items[2]["content"][0]["type"], "tool_result");
    Ok(())
}

#[tokio::test]
async fn anthropic_json_reply_is_normalized_and_accounted() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![Reply::json(json!({
        "id": "msg_json",
        "type": "message",
        "role": "assistant",
        "model": "fixture-model",
        "content": [{"type": "text", "text": "json reply"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 7, "output_tokens": 3},
    }))]);
    let session = profile_with(
        root.path(),
        server.url(),
        "anthropic",
        json!({"items": [
            {"role": "user", "content": [{"type": "text", "text": "Create the note."}]}
        ]}),
        None,
    )?;
    let report =
        run_fixture_with_key(&session, Some("fixture-key"), &Cancel::new(), |_| Ok(())).await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "json reply".to_owned()
        }
    );
    assert_eq!(
        report.usage,
        Usage {
            input_tokens: 7,
            cached_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 3,
            reasoning_tokens: 0,
        }
    );
    assert_eq!(server.requests().len(), 1);
    let saved = transcript::resume(&session)?.expect("saved transcript");
    assert_eq!(saved.items[1]["role"], "assistant");
    assert_eq!(saved.items[1]["content"][0]["text"], "json reply");
    Ok(())
}

#[tokio::test]
async fn anthropic_cut_off_tool_is_answered_but_never_run() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let arguments = json!({
        "command": "printf cut > cut.txt",
        "description": "Write a cut-off note"
    })
    .to_string();
    let server = Scripted::start(vec![
        Reply::events(anthropic_events(
            "",
            Some(("toolu_cut", "bash", arguments)),
            "max_tokens",
        )),
        Reply::events(anthropic_events("The call was cut off.", None, "end_turn")),
    ]);
    let session = profile_with(
        root.path(),
        server.url(),
        "anthropic",
        json!({"items": [
            {"role": "user", "content": [{"type": "text", "text": "Create the note."}]}
        ]}),
        None,
    )?;
    let mut events = Vec::new();
    let report = run_fixture_with_key(&session, Some("fixture-key"), &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "The call was cut off.".to_owned()
        }
    );
    assert!(!root.path().join("work/cut.txt").exists());
    assert!(events.iter().any(|event| matches!(
        event,
        Event::ToolResult { output, .. } if output.text().contains("cut off before this call was complete")
    )));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let messages = requests[1].body["messages"]
        .as_array()
        .expect("second messages");
    assert_eq!(messages[2]["content"][0]["type"], "tool_result");
    assert_eq!(
        messages[2]["content"][0]["content"],
        "the response was cut off before this call was complete; it was not run"
    );
    Ok(())
}

#[tokio::test]
async fn chat_content_filter_refusal_keeps_nothing_and_runs_no_tool()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![Reply::events(chat_events(
        "I cannot help with that.",
        None,
        "content_filter",
    ))]);
    let session = profile_with(
        root.path(),
        &format!("{}/v1", server.url()),
        "openai-chat",
        json!({"items": [{"role": "user", "content": "Create the note."}]}),
        None,
    )?;
    let before = fs::read(session.join("transcript.json"))?;
    let mut events = Vec::new();
    let report = run_fixture_with_key(&session, Some("fixture-key"), &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Refused {
            message:
                "the model's safety classifier declined this turn; nothing from that response \
                      was kept or run"
                    .to_owned(),
            category: None,
        }
    );
    assert_eq!(fs::read(session.join("transcript.json"))?, before);
    assert_eq!(server.requests().len(), 1);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Refusal { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::ToolCall { .. } | Event::ToolResult { .. }))
    );
    Ok(())
}

#[tokio::test]
async fn request_retries_end_without_spending_the_stream_budget()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let busy = || {
        Reply::status_with(
            503,
            json!({"error": {"message": "busy"}}),
            "Retry-After",
            "0",
        )
    };
    let server = Scripted::start(vec![busy(), busy(), busy(), busy(), busy()]);
    let session = profile(root.path(), server.url(), None)?;
    set_config(
        &session,
        json!({"request_max_retries": 4, "stream_max_retries": 0}),
    )?;
    let mut events = Vec::new();
    let error = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await
    .expect_err("the request budget is spent");

    match &error {
        responses_turn::Error::Http(HttpError::Status(status)) => {
            assert_eq!(status.status, 503);
        }
        other => panic!("expected the last HTTP status, got {other:?}"),
    }
    assert_eq!(server.requests().len(), 5);
    let retries: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Retry {
                layer,
                attempt,
                max_retries,
                wait,
                ..
            } => Some((*layer, *attempt, *max_retries, wait.as_secs_f64())),
            _ => None,
        })
        .collect();
    assert_eq!(retries.len(), 4);
    for (index, retry) in retries.iter().enumerate() {
        assert_eq!(
            *retry,
            (RetryLayer::Request, index as u32 + 1, Some(4), 0.0),
            "{index}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_retryable_status_recovers_with_accurate_usage() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![
        Reply::status_with(
            503,
            json!({"error": {"message": "busy"}}),
            "Retry-After",
            "0",
        ),
        Reply::completed(text_response(
            "recovered",
            "recovered",
            json!({"input_tokens": 10, "output_tokens": 2}),
        )),
    ]);
    let session = profile(root.path(), server.url(), None)?;
    set_config(
        &session,
        json!({"request_max_retries": 1, "stream_max_retries": 0}),
    )?;
    let mut events = Vec::new();
    let report = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "recovered".to_owned()
        }
    );
    assert_eq!(
        report.usage,
        Usage {
            input_tokens: 10,
            cached_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 2,
            reasoning_tokens: 0,
        }
    );
    assert_eq!(server.requests().len(), 2);
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Retry {
            status: Some(503),
            layer: RetryLayer::Request,
            attempt: 1,
            ..
        }
    )));
    Ok(())
}

#[tokio::test]
async fn authentication_and_hard_limits_never_retry() -> Result<(), Box<dyn std::error::Error>> {
    for (status, code, classification) in [
        (401, "invalid_api_key", "error"),
        (429, "insufficient_quota", "stopped_usage_limit"),
        (400, "context_length_exceeded", "context_full"),
    ] {
        let root = tempfile::tempdir()?;
        let server = Scripted::start(vec![Reply::status_with(
            status,
            json!({"error": {"message": "terminal", "code": code}}),
            "Retry-After",
            "10",
        )]);
        let session = profile(root.path(), server.url(), None)?;
        set_config(
            &session,
            json!({"request_max_retries": 4, "stream_max_retries": 5}),
        )?;
        let mut events = Vec::new();
        let error = run_fixture(&session, &Cancel::new(), |event| {
            events.push(event);
            Ok(())
        })
        .await
        .expect_err("a terminal status");
        assert_eq!(error.status(), classification);

        match &error {
            responses_turn::Error::Http(HttpError::Status(returned)) => {
                assert_eq!(returned.status, status);
            }
            other => panic!("expected HTTP {status}, got {other:?}"),
        }
        assert_eq!(server.requests().len(), 1, "HTTP {status}");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Retry { .. })),
            "HTTP {status} must not back off"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_retry_budget_stops_more_waits() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![Reply::status_with(
        503,
        json!({"error": {"message": "busy"}}),
        "Retry-After",
        "60",
    )]);
    let session = profile(root.path(), server.url(), None)?;
    set_config(
        &session,
        json!({
            "request_max_retries": 4,
            "stream_max_retries": 5,
            "retry_budget_s": 0.1,
        }),
    )?;
    let mut events = Vec::new();
    let error = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await
    .expect_err("the wait exceeds the budget");

    assert!(matches!(
        error,
        responses_turn::Error::Http(HttpError::Status(_))
    ));
    assert_eq!(server.requests().len(), 1);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Retry { .. }))
    );
    Ok(())
}

#[tokio::test]
async fn cancelling_during_a_backoff_stops_the_turn() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![Reply::status_with(
        503,
        json!({"error": {"message": "busy"}}),
        "Retry-After",
        "60",
    )]);
    let session = profile(root.path(), server.url(), None)?;
    set_config(
        &session,
        json!({"request_max_retries": 4, "stream_max_retries": 0}),
    )?;
    let cancel = Cancel::new();
    let task = tokio::spawn({
        let session = session.clone();
        let cancel = cancel.clone();
        async move { run_fixture(&session, &cancel, |_| Ok(())).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while server.requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the request reached the fixture");
    cancel.cancel();
    let report = task.await.expect("turn task")?;

    assert_eq!(report.outcome, Outcome::Cancelled);
    assert_eq!(server.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn stream_failures_spend_the_stream_budget_only() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let failed = || {
        Reply::events(vec![json!({
            "type": "response.failed",
            "response": {"error": {
                "code": "server_error",
                "message": "busy",
                "retry_after_ms": 0,
            }},
        })])
    };
    let server = Scripted::start(vec![
        failed(),
        failed(),
        failed(),
        failed(),
        failed(),
        failed(),
    ]);
    let session = profile(root.path(), server.url(), None)?;
    set_config(
        &session,
        json!({"request_max_retries": 0, "stream_max_retries": 5}),
    )?;
    let mut events = Vec::new();
    let error = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await
    .expect_err("the stream budget is spent");

    match &error {
        responses_turn::Error::Http(HttpError::Stream(StreamError::Failure(failure))) => {
            assert_eq!(failure.code.as_deref(), Some("server_error"));
        }
        other => panic!("expected a stream failure, got {other:?}"),
    }
    assert_eq!(server.requests().len(), 6);
    let retries: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Retry {
                layer,
                attempt,
                max_retries,
                wait,
                ..
            } => Some((*layer, *attempt, *max_retries, wait.as_secs_f64())),
            _ => None,
        })
        .collect();
    assert_eq!(retries.len(), 5);
    for (index, retry) in retries.iter().enumerate() {
        assert_eq!(*retry, (RetryLayer::Stream, index as u32 + 1, Some(5), 0.0));
    }
    Ok(())
}

#[tokio::test]
async fn empty_reply_after_a_tool_keeps_the_context_and_usage()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let arguments = json!({
        "command": "printf 'once\\n' >> empty.txt",
        "description": "Append once"
    })
    .to_string();
    let tool = json!({
        "id": "resp-tool",
        "status": "completed",
        "model": "fixture-model",
        "output": [{
            "type": "function_call",
            "id": "fc1",
            "call_id": "call_empty_1",
            "name": "bash",
            "arguments": arguments,
        }],
        "usage": {"input_tokens": 10, "output_tokens": 2},
    });
    let empty = json!({
        "id": "resp-empty",
        "status": "completed",
        "model": "fixture-model",
        "output": [],
        "usage": {"input_tokens": 5, "output_tokens": 1},
    });
    let final_reply = text_response(
        "resp-final",
        "Finished after the empty reply",
        json!({"input_tokens": 20, "output_tokens": 3}),
    );
    let server = Scripted::start(vec![
        Reply::completed(tool),
        Reply::completed(empty),
        Reply::completed(final_reply),
    ]);
    let session = profile(root.path(), server.url(), None)?;
    let mut events = Vec::new();
    let report = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "Finished after the empty reply".to_owned()
        }
    );
    assert_eq!(
        report.usage,
        Usage {
            input_tokens: 35,
            cached_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 6,
            reasoning_tokens: 0,
        }
    );
    assert_eq!(server.requests().len(), 3);
    assert_eq!(
        server.requests()[1].body["input"],
        server.requests()[2].body["input"]
    );
    assert_eq!(
        fs::read_to_string(root.path().join("work/empty.txt"))?,
        "once\n"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::ToolCall { .. }))
            .count(),
        1
    );
    let retries: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Retry {
                layer,
                attempt,
                max_retries,
                wait,
                ..
            } => Some((*layer, *attempt, *max_retries, wait.as_secs_f64())),
            _ => None,
        })
        .collect();
    assert_eq!(retries, vec![(RetryLayer::Empty, 1, Some(2), 0.2)]);
    Ok(())
}

#[tokio::test]
async fn three_empty_replies_fail_instead_of_reporting_success()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let arguments = json!({
        "command": "printf 'once\\n' >> empty-three.txt",
        "description": "Append once"
    })
    .to_string();
    let tool = json!({
        "id": "resp-tool",
        "status": "completed",
        "model": "fixture-model",
        "output": [{
            "type": "function_call",
            "id": "fc1",
            "call_id": "call_empty_3",
            "name": "bash",
            "arguments": arguments,
        }],
        "usage": {"input_tokens": 10, "output_tokens": 2},
    });
    let empty = || {
        json!({
            "id": "resp-empty",
            "status": "completed",
            "model": "fixture-model",
            "output": [],
            "usage": {"input_tokens": 5, "output_tokens": 1},
        })
    };
    let server = Scripted::start(vec![
        Reply::completed(tool),
        Reply::completed(empty()),
        Reply::completed(empty()),
        Reply::completed(empty()),
    ]);
    let session = profile(root.path(), server.url(), None)?;
    let mut events = Vec::new();
    let error = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await
    .expect_err("three empty replies");

    assert_eq!(
        error.to_string(),
        "the model returned no assistant text or tool calls in 3 consecutive responses; no final answer was received"
    );
    assert!(matches!(error, responses_turn::Error::EmptyReplies));
    assert_eq!(server.requests().len(), 4);
    assert_eq!(
        fs::read_to_string(root.path().join("work/empty-three.txt"))?,
        "once\n"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::ToolCall { .. }))
            .count(),
        1
    );
    let retry_attempts: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Retry { layer, attempt, .. } => Some((*layer, *attempt)),
            _ => None,
        })
        .collect();
    assert_eq!(
        retry_attempts,
        vec![(RetryLayer::Empty, 1), (RetryLayer::Empty, 2)]
    );
    Ok(())
}

#[tokio::test]
async fn a_local_refused_connection_stops_after_its_request_retries()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    drop(listener);
    let session = profile(root.path(), &format!("http://{address}"), None)?;
    set_config(
        &session,
        json!({
            "request_max_retries": 4,
            "stream_max_retries": 5,
            "unbounded_connection_retries": true,
        }),
    )?;
    let mut events = Vec::new();
    let error = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await
    .expect_err("nothing listens at the fixture address");

    assert!(matches!(
        error,
        responses_turn::Error::Http(HttpError::Transport(_))
    ));
    let retries: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Retry {
                layer,
                attempt,
                max_retries,
                ..
            } => Some((*layer, *attempt, *max_retries)),
            _ => None,
        })
        .collect();
    assert_eq!(
        retries,
        vec![
            (RetryLayer::Request, 1, Some(2)),
            (RetryLayer::Request, 2, Some(2))
        ]
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            Event::Retry {
                layer: RetryLayer::Connection,
                ..
            }
        )),
        "a refused local address must not enter network recovery"
    );
    Ok(())
}

#[tokio::test]
async fn compaction_roundtrip_summarizes_old_tool_groups_before_the_main_call()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![
        Reply::completed(text_response(
            "summary",
            "SUMMARY",
            json!({"input_tokens": 20, "output_tokens": 5}),
        )),
        Reply::completed(text_response(
            "final",
            "Finished",
            json!({"input_tokens": 30, "output_tokens": 2}),
        )),
    ]);
    let session = profile_with(
        root.path(),
        server.url(),
        "openai-responses",
        compaction_transcript(),
        None,
    )?;
    set_config(
        &session,
        json!({
            "stream": false,
            "compaction": {"enabled": true, "threshold_tokens": 1, "keep_recent_tokens": 1},
        }),
    )?;
    let mut events = Vec::new();
    let report = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "Finished".to_owned()
        }
    );
    assert_eq!(
        report.usage,
        Usage {
            input_tokens: 50,
            cached_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 7,
            reasoning_tokens: 0,
        }
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body["instructions"], compaction::SYSTEM);
    assert_eq!(requests[0].body["tools"], json!([]));
    assert_eq!(requests[0].body["max_output_tokens"], 16384);
    let prompt = requests[0].body["input"][0]["content"][0]["text"]
        .as_str()
        .expect("summary prompt");
    assert!(prompt.starts_with("<conversation>\n[User]: First task"));
    assert!(prompt.contains("[Assistant tool call]: bash("));
    assert!(prompt.contains("[Tool result]: ok"));
    assert!(prompt.ends_with(compaction::FORMAT));

    let main = &requests[1].body["input"];
    assert_eq!(main.as_array().expect("main input").len(), 2);
    assert_eq!(
        main[0]["content"][0]["text"],
        format!("{}{}{}", compaction::PREFIX, "SUMMARY", compaction::SUFFIX)
    );
    assert_eq!(main[1]["content"][0]["text"], "Second task");
    assert!(
        !serde_json::to_string(main)
            .expect("main input serializes")
            .contains("First task")
    );

    let saved = transcript::resume(&session)?.expect("saved transcript");
    assert_eq!(saved.items.len(), 3);
    assert!(
        saved.items[0]["content"][0]["text"]
            .as_str()
            .expect("summary item")
            .starts_with(compaction::PREFIX)
    );
    assert_eq!(saved.items[1]["content"][0]["text"], "Second task");
    assert_eq!(saved.items[2]["content"][0]["text"], "Finished");

    let compacted = compaction_events(&events);
    let start = match compacted.first().copied().expect("compaction start") {
        CompactionEvent::Start {
            tokens_before,
            reason,
        } => (*tokens_before, *reason),
        other => panic!("expected compaction start, got {other:?}"),
    };
    assert!(start.0 > 0);
    assert_eq!(start.1, CompactionReason::Threshold);
    assert!(
        compacted
            .iter()
            .any(|event| matches!(event, CompactionEvent::Usage { .. }))
    );
    let done = match compacted.last().copied().expect("compaction done") {
        CompactionEvent::Done {
            old_items,
            new_items,
            archive,
            reason,
            ..
        } => (*old_items, *new_items, archive.clone(), *reason),
        other => panic!("expected compaction done, got {other:?}"),
    };
    assert_eq!(done.0, 5);
    assert_eq!(done.1, 2);
    assert_eq!(done.3, CompactionReason::Threshold);
    let archive: Value = serde_json::from_slice(&fs::read(done.2.as_str())?)?;
    assert_eq!(archive["items"].as_array().expect("archive items").len(), 5);
    Ok(())
}

#[tokio::test]
async fn disabled_compaction_leaves_the_payload_unchanged() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![Reply::completed(text_response(
        "final",
        "Finished",
        json!({"input_tokens": 30, "output_tokens": 2}),
    ))]);
    let session = profile_with(
        root.path(),
        server.url(),
        "openai-responses",
        compaction_transcript(),
        None,
    )?;
    set_config(
        &session,
        json!({
            "stream": false,
            "compaction": {"enabled": false, "threshold_tokens": 1, "keep_recent_tokens": 1},
        }),
    )?;
    let mut events = Vec::new();
    let report = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "Finished".to_owned()
        }
    );
    assert_eq!(server.requests().len(), 1);
    assert_ne!(
        server.requests()[0].body["instructions"],
        compaction::SYSTEM
    );
    assert_eq!(
        server.requests()[0].body["input"]
            .as_array()
            .expect("original input")
            .len(),
        5
    );
    assert!(compaction_events(&events).is_empty());
    let saved = transcript::resume(&session)?.expect("saved transcript");
    assert_eq!(saved.items.len(), 6);
    assert_eq!(saved.items[0]["content"][0]["text"], "First task");
    Ok(())
}

#[tokio::test]
async fn failed_summary_keeps_the_original_context_and_counts_usage()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![
        Reply::completed(json!({
            "id": "summary",
            "status": "completed",
            "model": "fixture-model",
            "output": [],
            "usage": {"input_tokens": 20, "output_tokens": 1},
        })),
        Reply::completed(text_response(
            "final",
            "Finished",
            json!({"input_tokens": 30, "output_tokens": 2}),
        )),
    ]);
    let session = profile_with(
        root.path(),
        server.url(),
        "openai-responses",
        compaction_transcript(),
        None,
    )?;
    set_config(
        &session,
        json!({
            "stream": false,
            "compaction": {"enabled": true, "threshold_tokens": 1, "keep_recent_tokens": 1},
        }),
    )?;
    let mut events = Vec::new();
    let report = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "Finished".to_owned()
        }
    );
    assert_eq!(
        report.usage,
        Usage {
            input_tokens: 50,
            cached_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 3,
            reasoning_tokens: 0,
        }
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].body["input"]
            .as_array()
            .expect("main input")
            .len(),
        5
    );
    let failed: Vec<_> = compaction_events(&events)
        .into_iter()
        .filter_map(|event| match event {
            CompactionEvent::Failed { error } => Some(error.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(failed.len(), 1);
    assert!(failed[0].contains("empty"));
    assert!(
        !compaction_events(&events)
            .iter()
            .any(|event| matches!(event, CompactionEvent::Done { .. }))
    );
    let saved = transcript::resume(&session)?.expect("saved transcript");
    assert_eq!(saved.items.len(), 6);
    assert_eq!(saved.items[0]["content"][0]["text"], "First task");
    Ok(())
}

#[tokio::test]
async fn cancelled_summary_leaves_the_transcript_untouched()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![Reply::status_with(
        503,
        json!({"error": {"message": "busy"}}),
        "Retry-After",
        "60",
    )]);
    let session = profile_with(
        root.path(),
        server.url(),
        "openai-responses",
        compaction_transcript(),
        None,
    )?;
    set_config(
        &session,
        json!({
            "stream": false,
            "request_max_retries": 4,
            "compaction": {"enabled": true, "threshold_tokens": 1, "keep_recent_tokens": 1},
        }),
    )?;
    let before = fs::read(session.join("transcript.json"))?;
    let cancel = Cancel::new();
    let task = tokio::spawn({
        let session = session.clone();
        let cancel = cancel.clone();
        async move { run_fixture(&session, &cancel, |_| Ok(())).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while server.requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the summary request reached the fixture");
    cancel.cancel();
    let report = task.await.expect("turn task")?;

    assert_eq!(report.outcome, Outcome::Cancelled);
    assert_eq!(server.requests().len(), 1);
    assert_eq!(
        server.requests()[0].body["instructions"],
        compaction::SYSTEM
    );
    assert_eq!(fs::read(session.join("transcript.json"))?, before);
    Ok(())
}

#[tokio::test]
async fn overflow_forces_one_compaction_and_retries_the_main_call()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![
        Reply::status(
            400,
            json!({"error": {
                "code": "context_length_exceeded",
                "message": "context length exceeded",
            }}),
        ),
        Reply::completed(text_response(
            "summary",
            "SUMMARY",
            json!({"input_tokens": 20, "output_tokens": 5}),
        )),
        Reply::completed(text_response(
            "final",
            "Finished",
            json!({"input_tokens": 30, "output_tokens": 2}),
        )),
    ]);
    let session = profile_with(
        root.path(),
        server.url(),
        "openai-responses",
        compaction_transcript(),
        None,
    )?;
    set_config(
        &session,
        json!({
            "stream": false,
            "compaction": {"enabled": true, "threshold_tokens": 1_000_000, "keep_recent_tokens": 1},
        }),
    )?;
    let mut events = Vec::new();
    let report = run_fixture(&session, &Cancel::new(), |event| {
        events.push(event);
        Ok(())
    })
    .await?;

    assert_eq!(
        report.outcome,
        Outcome::Done {
            reply: "Finished".to_owned()
        }
    );
    assert_eq!(report.usage.input_tokens, 50);
    assert_eq!(report.usage.output_tokens, 7);
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_ne!(requests[0].body["instructions"], compaction::SYSTEM);
    assert_eq!(requests[1].body["instructions"], compaction::SYSTEM);
    let main = requests[2].body["input"].as_array().expect("retried input");
    assert_eq!(main.len(), 2);
    assert_eq!(main[1]["content"][0]["text"], "Second task");
    let reasons: Vec<_> = compaction_events(&events)
        .into_iter()
        .filter_map(|event| match event {
            CompactionEvent::Start { reason, .. } | CompactionEvent::Done { reason, .. } => {
                Some(*reason)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        reasons,
        vec![CompactionReason::Overflow, CompactionReason::Overflow]
    );
    Ok(())
}

#[test]
fn benchmark_reads_the_staged_task_and_records_native_usage()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![Reply::completed(text_response(
        "bench",
        "task complete",
        json!({"input_tokens": 100, "input_tokens_details": {"cached_tokens": 20},
            "output_tokens": 12}),
    ))]);
    let session = profile(root.path(), server.url(), None)?;
    fs::remove_file(session.join("transcript.json"))?;
    let task = "<environment>\ncwd: /app (the task's container; you are fixture)\n</environment>\n\nCount notes.\n";
    fs::write(session.join("task.md"), task)?;
    let mut config: Value = serde_json::from_slice(&fs::read(session.join("config.json"))?)?;
    let settings = config.as_object_mut().unwrap();
    settings.remove("stream");
    settings.remove("prompt_cache_key");
    config["api_key_env"] = json!("FREEHAND_FIXTURE_KEY");
    config["pricing_per_token"] = json!({"input": 1e-5, "cached_input": 1e-6, "output": 5e-5});
    fs::write(session.join("config.json"), config.to_string())?;
    let home = root.path().join("ignored-home");
    fs::create_dir(&home)?;
    fs::write(home.join("config.json"), b"[")?;
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_freehand"))
            .env("FREEHAND_HOME", &home)
            .env("FREEHAND_FIXTURE_KEY", "offline-fixture")
            .arg("benchmark")
            .arg(&session)
            .output()
    };
    fs::create_dir(session.join(".state"))?;
    let lock = fs::File::create(session.join(".state/session.lock"))?;
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let busy = run()?;
    assert!(!busy.status.success());
    assert!(
        String::from_utf8_lossy(&busy.stderr)
            .contains("already running in another Freehand process")
    );
    assert!(server.requests().is_empty());
    drop(lock);
    let output = run()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("Authorization"),
        Some("Bearer offline-fixture")
    );
    assert_eq!(requests[0].body["stream"], false);
    assert!(requests[0].body.get("prompt_cache_key").is_none());
    assert_eq!(requests[0].body["input"][0]["content"][0]["text"], task);
    let meta: Value = serde_json::from_slice(&fs::read(session.join(".state/meta.json"))?)?;
    assert_eq!(meta["status"], "done");
    assert_eq!(meta["model_calls"], 1);
    assert_eq!(meta["input_tokens"], 100);
    assert_eq!(meta["cached_tokens"], 20);
    assert_eq!(meta["output_tokens"], 12);
    assert_eq!(meta["cost_usd"], 0.00142);
    assert_eq!(
        fs::read_to_string(session.join("log/result.md"))?,
        "# done\n\ntask complete\n"
    );
    let saved = transcript::resume(&session)?.unwrap();
    assert_eq!(meta["transcript_sha"], saved.fingerprint.unwrap().sha256);
    assert_eq!(saved.items[1]["content"][0]["text"], "task complete");
    Ok(())
}

#[test]
fn benchmark_journal_keeps_a_failed_tools_capture_and_exit_code()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let command = "printf 'benchmark output'; exit 7";
    let server = Scripted::start(vec![
        Reply::completed(json!({"id": "tool", "status": "completed", "output": [{
            "type": "function_call", "id": "fc1", "call_id": "c1", "name": "bash",
            "arguments": json!({"command": command}).to_string(),
        }]})),
        Reply::completed(text_response("done", "The tool exited.", json!({}))),
    ]);
    let session = profile(root.path(), server.url(), None)?;
    set_config(&session, json!({"api_key_env": "FREEHAND_BENCH_TEST_KEY"}))?;
    let output = Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env_remove("FREEHAND_BENCH_TEST_KEY")
        .arg("benchmark")
        .arg(&session)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fs::read_to_string(session.join("log/journal.jsonl"))?;
    let result = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["kind"] == "tool_result")
        .expect("tool result survives replay");
    assert_eq!(result["tool"], "bash");
    assert_eq!(result["exit_code"], 7);
    assert_eq!(result["killed"], false);
    assert_eq!(result["chars"], "benchmark output".len());
    let captured = Path::new(result["output"].as_str().unwrap());
    assert_eq!(
        captured.parent(),
        Some(session.join("log/outputs").as_path())
    );
    assert_eq!(
        fs::read_to_string(captured)?,
        format!("$ {command}\nbenchmark output")
    );
    assert_eq!(server.requests().len(), 2);
    Ok(())
}

#[test]
fn benchmark_stops_at_the_configured_call_limit_after_an_incomplete_reply()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let mut incomplete = text_response(
        "bench-cut",
        "partial reply",
        json!({"input_tokens": 5, "output_tokens": 1}),
    );
    incomplete["status"] = json!("incomplete");
    let server = Scripted::start(vec![Reply::completed(incomplete)]);
    let session = profile(root.path(), server.url(), None)?;
    let mut config: Value = serde_json::from_slice(&fs::read(session.join("config.json"))?)?;
    config["stream"] = json!(false);
    config["max_turns"] = json!(1);
    config["api_key_env"] = json!("OFFLINE_FIXTURE_UNSET");
    fs::write(session.join("config.json"), config.to_string())?;
    let output = Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env_remove("OFFLINE_FIXTURE_UNSET")
        .arg("benchmark")
        .arg(&session)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(server.requests().len(), 1);
    assert!(server.requests()[0].header("Authorization").is_none());
    let meta: Value = serde_json::from_slice(&fs::read(session.join(".state/meta.json"))?)?;
    assert_eq!(meta["status"], "stopped_max_turns");
    assert_eq!(meta["finish_summary"], "max_turns=1 reached");
    Ok(())
}

#[test]
fn benchmark_drives_a_staged_chat_session_over_json() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![Reply::completed(json!({
        "model": "fixture-model",
        "choices": [{
            "message": {"role": "assistant", "content": "task complete"},
            "finish_reason": "stop",
        }],
        "usage": {
            "prompt_tokens": 100,
            "prompt_tokens_details": {"cached_tokens": 20},
            "completion_tokens": 12,
            "completion_tokens_details": {"reasoning_tokens": 3},
        },
    }))]);
    let session = profile_with(
        root.path(),
        &format!("{}/v1", server.url()),
        "openai-chat",
        json!({"items": []}),
        None,
    )?;
    fs::remove_file(session.join("transcript.json"))?;
    let task = "Count the notes in the fixture.\n";
    fs::write(session.join("task.md"), task)?;
    let mut config: Value = serde_json::from_slice(&fs::read(session.join("config.json"))?)?;
    let settings = config.as_object_mut().unwrap();
    settings.remove("stream");
    settings.remove("prompt_cache_key");
    config["api_key_env"] = json!("CHAT_BENCH_FIXTURE_KEY");
    fs::write(session.join("config.json"), config.to_string())?;
    let output = Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env("CHAT_BENCH_FIXTURE_KEY", "offline-chat")
        .arg("benchmark")
        .arg(&session)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/chat/completions");
    assert_eq!(
        requests[0].header("Authorization"),
        Some("Bearer offline-chat")
    );
    assert_eq!(requests[0].body["stream"], false);
    assert!(requests[0].body.get("stream_options").is_none());
    assert_eq!(requests[0].body["messages"][0]["role"], "system");
    assert_eq!(requests[0].body["messages"][1]["content"], task);
    let meta: Value = serde_json::from_slice(&fs::read(session.join(".state/meta.json"))?)?;
    assert_eq!(meta["status"], "done");
    assert_eq!(meta["model_calls"], 1);
    assert_eq!(meta["input_tokens"], 100);
    assert_eq!(meta["cached_tokens"], 20);
    assert_eq!(meta["output_tokens"], 12);
    assert_eq!(meta["reasoning_tokens"], 3);
    assert_eq!(
        fs::read_to_string(session.join("log/result.md"))?,
        "# done\n\ntask complete\n"
    );
    Ok(())
}

#[test]
fn benchmark_drives_a_staged_anthropic_session_over_sse() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![Reply::events(anthropic_events(
        "task complete",
        None,
        "end_turn",
    ))]);
    let session = profile_with(
        root.path(),
        server.url(),
        "anthropic",
        json!({"items": []}),
        None,
    )?;
    fs::remove_file(session.join("transcript.json"))?;
    let task = "Count the notes in the fixture.\n";
    fs::write(session.join("task.md"), task)?;
    let mut config: Value = serde_json::from_slice(&fs::read(session.join("config.json"))?)?;
    let settings = config.as_object_mut().unwrap();
    settings.remove("stream");
    settings.remove("prompt_cache_key");
    config["api_key_env"] = json!("ANTHROPIC_BENCH_FIXTURE_KEY");
    fs::write(session.join("config.json"), config.to_string())?;
    let output = Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env("ANTHROPIC_BENCH_FIXTURE_KEY", "offline-anthropic")
        .arg("benchmark")
        .arg(&session)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/messages?beta=true");
    assert_eq!(requests[0].header("x-api-key"), Some("offline-anthropic"));
    assert_eq!(
        requests[0].body["messages"][0],
        json!({"role": "user", "content": [{"type": "text", "text": task}]})
    );
    let meta: Value = serde_json::from_slice(&fs::read(session.join(".state/meta.json"))?)?;
    assert_eq!(meta["status"], "done");
    assert_eq!(meta["model_calls"], 1);
    assert_eq!(meta["input_tokens"], 10);
    assert_eq!(meta["output_tokens"], 5);
    assert_eq!(
        fs::read_to_string(session.join("log/result.md"))?,
        "# done\n\ntask complete\n"
    );
    Ok(())
}

#[test]
fn benchmark_journals_a_retry_and_counts_the_throttle_wait()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![
        Reply::status_with(
            503,
            json!({"error": {"message": "busy"}}),
            "Retry-After",
            "0",
        ),
        Reply::completed(text_response(
            "bench-retry",
            "task complete",
            json!({"input_tokens": 10, "output_tokens": 2}),
        )),
    ]);
    let session = profile(root.path(), server.url(), None)?;
    fs::remove_file(session.join("transcript.json"))?;
    fs::write(session.join("task.md"), "Count notes.\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env_remove("OPENAI_API_KEY")
        .arg("benchmark")
        .arg(&session)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(server.requests().len(), 2);
    let meta: Value = serde_json::from_slice(&fs::read(session.join(".state/meta.json"))?)?;
    assert_eq!(meta["status"], "done");
    assert_eq!(meta["model_calls"], 1);
    assert_eq!(meta["input_tokens"], 10);
    assert_eq!(meta["throttle_waits"], 1);
    assert_eq!(meta["throttle_wait_s"], 0.0);
    let journal = fs::read_to_string(session.join("log/journal.jsonl"))?;
    let retry: Value = journal
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("journal line"))
        .find(|entry| entry["kind"] == "retry")
        .expect("retry journal entry");
    assert_eq!(retry["layer"], "request");
    assert_eq!(retry["status"], 503);
    assert_eq!(retry["attempt"], 1);
    assert_eq!(retry["max_retries"], 4);
    assert_eq!(retry["waiting_for_network"], false);
    Ok(())
}

fn assistant_item(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}],
    })
}

fn seed_login(home: &Path, access_token: &str, expires_at: f64) {
    let store = Store::new(home);
    let record = json!({
        "subject": "user-1",
        "email": "dev@example.com",
        "client_id": "oaiapp_test",
        "access_token": access_token,
        "refresh_token": "refresh-0",
        "expires_at": expires_at,
        "plan_usage": true,
        "scopes": ["chatgpt.tokens.use.direct"],
    });
    let data = json!({"active": "user-1", "accounts": {"user-1": record}});
    write_private(&store.path(), data.to_string().as_bytes()).expect("write credentials");
}

type WsServer = WebSocketStream<tokio::net::TcpStream>;

struct WsFixture {
    base: String,
    task: tokio::task::JoinHandle<()>,
}

impl WsFixture {
    fn start<F, Fut>(handler: F) -> Self
    where
        F: FnOnce(WsServer, Request<()>) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind ws fixture");
        listener
            .set_nonblocking(true)
            .expect("nonblocking ws fixture");
        let base = format!(
            "http://{}",
            listener.local_addr().expect("ws fixture address")
        );
        let task = tokio::spawn(async move {
            let listener = TokioTcpListener::from_std(listener).expect("ws fixture listener");
            let (stream, _) = listener.accept().await.expect("accept ws fixture");
            let (request_tx, request_rx) = oneshot::channel();
            let socket = accept_hdr_async(stream, move |request: &Request<()>, response| {
                let _ = request_tx.send(request.clone());
                Ok(response)
            })
            .await
            .expect("upgrade ws fixture");
            let request = request_rx.await.expect("ws fixture request");
            handler(socket, request).await;
        });
        Self { base, task }
    }

    async fn join(self) {
        tokio::time::timeout(LIMIT, self.task)
            .await
            .expect("ws fixture finished")
            .expect("ws fixture did not panic");
    }
}

async fn ws_next(socket: &mut WsServer) -> Value {
    loop {
        match socket.next().await.expect("ws read").expect("ws message") {
            Message::Text(text) => return serde_json::from_str(&text).expect("ws JSON"),
            Message::Close(_) => panic!("the client closed the ws fixture"),
            _ => continue,
        }
    }
}

async fn ws_send(socket: &mut WsServer, value: Value) {
    socket
        .send(Message::text(value.to_string()))
        .await
        .expect("ws send");
}

#[tokio::test]
async fn a_native_turn_steers_over_the_responses_websocket()
-> Result<(), Box<dyn std::error::Error>> {
    let (holding_tx, holding_rx) = oneshot::channel();
    let (capture_tx, capture_rx) = oneshot::channel();
    let fixture = WsFixture::start(move |mut socket, request| async move {
        let path = request.uri().path().to_owned();
        let create = ws_next(&mut socket).await;
        ws_send(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp1"}}),
        )
        .await;
        ws_send(
            &mut socket,
            json!({"type": "response.output_item.done", "output_index": 0,
                "item": assistant_item("Half.")}),
        )
        .await;
        holding_tx.send(()).expect("holding");
        let steer = ws_next(&mut socket).await;
        ws_send(
            &mut socket,
            json!({"type": "response.steer.accepted", "steer": {"id": "steer1"}}),
        )
        .await;
        ws_send(
            &mut socket,
            json!({"type": "response.completed", "response": {"id": "resp1",
                "status": "completed", "output": [],
                "usage": {"input_tokens": 100, "output_tokens": 5}}}),
        )
        .await;
        ws_send(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp2"}}),
        )
        .await;
        ws_send(
            &mut socket,
            json!({"type": "response.output_item.done", "output_index": 0,
                "item": assistant_item("Steered.")}),
        )
        .await;
        ws_send(
            &mut socket,
            json!({"type": "response.completed", "response": {"id": "resp2",
                "status": "completed", "output": [],
                "usage": {"input_tokens": 120, "output_tokens": 3}}}),
        )
        .await;
        capture_tx.send((path, create, steer)).expect("capture");
    });
    let root = tempfile::tempdir()?;
    let session = profile(root.path(), &fixture.base, None)?;
    set_config(
        &session,
        json!({"mid_turn_steering": true, "model": "gpt-6.1-sol"}),
    )?;
    let config: serde_json::Map<String, Value> =
        serde_json::from_slice(&fs::read(session.join("config.json"))?)?;
    let home = root.path().join("profile");
    let steering = Steering::new();
    let handle = steering.handle();
    let cancel = Cancel::new();
    let mut events = Vec::new();
    let run = responses_turn::run_turn(
        responses_turn::Turn {
            session: &session,
            config: &config,
            start_turn: 0,
            api_key: None,
            home: &home,
            auth_base: "http://127.0.0.1:1",
            steering: Some(steering),
            hooks: None,
        },
        &cancel,
        |event| {
            events.push(event);
            Ok(())
        },
    );
    let steer = async {
        holding_rx.await.expect("holding");
        assert!(handle.steer("stop, say steered"));
    };
    let (report, _) = tokio::join!(run, steer);
    let report = report?;
    let (path, create, steer) = capture_rx.await.expect("capture");
    fixture.join().await;

    match report.outcome {
        Outcome::Done { reply } => assert!(reply.ends_with("Steered."), "{reply}"),
        other => panic!("expected a done turn, got {other:?}"),
    }
    assert_eq!(report.usage.input_tokens, 220);
    assert_eq!(report.usage.output_tokens, 8);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::Usage { .. }))
            .count(),
        2
    );
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Steered { texts, .. }
            if texts == &vec!["stop, say steered".to_owned()]
    )));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::TransportFallback { .. }))
    );
    assert_eq!(path, "/v1/responses");
    assert_eq!(create["type"], "response.create");
    assert!(create.get("stream").is_none());
    assert!(create.get("background").is_none());
    assert_eq!(steer["previous_response_id"], "resp1");
    assert_eq!(steer["input"], "stop, say steered");
    assert!(!handle.steer("after the turn"));
    let transcript: Value = serde_json::from_slice(&fs::read(session.join("transcript.json"))?)?;
    let kinds: Vec<(&str, &str)> = transcript["items"]
        .as_array()
        .expect("transcript items")
        .iter()
        .filter_map(|item| {
            let role = item.get("role").and_then(Value::as_str)?;
            (role != "developer").then(|| (item["type"].as_str().unwrap_or(""), role))
        })
        .collect();
    assert_eq!(
        &kinds[kinds.len() - 3..],
        &[
            ("message", "assistant"),
            ("message", "user"),
            ("message", "assistant")
        ]
    );
    Ok(())
}

type CapturedHttp = (String, Vec<(String, String)>, Value);

struct RefusingFixture {
    base: String,
    requests: Arc<Mutex<Vec<CapturedHttp>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl RefusingFixture {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind refusal fixture");
        listener
            .set_nonblocking(true)
            .expect("nonblocking refusal fixture");
        let base = format!(
            "http://{}",
            listener.local_addr().expect("refusal fixture address")
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let requests = Arc::clone(&requests);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => serve_refusing(&mut stream, &requests),
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            base,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    fn requests(&self) -> Vec<CapturedHttp> {
        self.requests.lock().expect("requests lock").clone()
    }
}

impl Drop for RefusingFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_http(stream: &mut TcpStream) -> Option<CapturedHttp> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
        if head.len() > 64 * 1024 {
            return None;
        }
    }
    let head = String::from_utf8(head).ok()?;
    let mut lines = head.split("\r\n");
    let mut request = lines.next()?.split(' ');
    let method = request.next()?.to_owned();
    let _path = request.next()?;
    let mut headers = Vec::new();
    let mut length = 0;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            break;
        };
        let value = value.trim().to_owned();
        if name.eq_ignore_ascii_case("content-length") {
            length = value.parse().unwrap_or(0);
        }
        headers.push((name.to_owned(), value));
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).ok()?;
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    };
    Some((method, headers, body))
}

fn serve_refusing(stream: &mut TcpStream, requests: &Arc<Mutex<Vec<CapturedHttp>>>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(LIMIT));
    let _ = stream.set_write_timeout(Some(LIMIT));
    let Some((method, headers, body)) = read_http(stream) else {
        return;
    };
    requests
        .lock()
        .expect("requests lock")
        .push((method.clone(), headers, body));
    if method == "GET" {
        write_head(
            stream,
            404,
            &[("Content-Length", "0"), ("Connection", "close")],
        );
        let _ = stream.flush();
        return;
    }
    write_stream(
        stream,
        &Reply::completed(text_response(
            "http1",
            "Over HTTP.",
            json!({"input_tokens": 10, "output_tokens": 2}),
        )),
    );
}

#[tokio::test]
async fn a_refused_websocket_falls_back_to_http_for_the_native_turn()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = RefusingFixture::start();
    let root = tempfile::tempdir()?;
    let session = profile(root.path(), &fixture.base, None)?;
    set_config(
        &session,
        json!({"mid_turn_steering": true, "model": "gpt-6.1-sol"}),
    )?;
    let config: serde_json::Map<String, Value> =
        serde_json::from_slice(&fs::read(session.join("config.json"))?)?;
    let home = root.path().join("profile");
    let mut events = Vec::new();
    let report = responses_turn::run_turn(
        responses_turn::Turn {
            session: &session,
            config: &config,
            start_turn: 0,
            api_key: None,
            home: &home,
            auth_base: "http://127.0.0.1:1",
            steering: Some(Steering::new()),
            hooks: None,
        },
        &Cancel::new(),
        |event| {
            events.push(event);
            Ok(())
        },
    )
    .await?;
    assert!(matches!(report.outcome, Outcome::Done { .. }));
    let requests = fixture.requests();
    drop(fixture);

    assert_eq!(requests.len(), 2, "the upgrade and the HTTP retry");
    assert_eq!(requests[0].0, "GET");
    assert_eq!(requests[1].0, "POST");
    assert_eq!(requests[1].2["input"][0]["role"], "user");
    assert!(events.iter().any(|event| matches!(
        event,
        Event::TransportFallback { detail } if detail.contains("HTTP 404")
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Reply { text, .. } if text == "Over HTTP."
    )));
    let trace = calltrace::trace_dir(&session);
    let records: Vec<Value> = fs::read_to_string(trace.join("requests.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let requests: Vec<&Value> = records
        .iter()
        .filter(|record| record["kind"] == "request")
        .collect();
    let responses: Vec<&Value> = records
        .iter()
        .filter(|record| record["kind"] == "response")
        .collect();
    assert_eq!(requests.len(), 2, "{records:?}");
    assert_eq!(responses.len(), 2, "{records:?}");
    assert_eq!(responses[0]["ok"], false);
    assert_eq!(responses[0]["error_type"], "TransportFallback");
    assert_eq!(responses[1]["ok"], true);
    let raw = fs::read_to_string(trace.join("requests.jsonl"))?;
    assert!(
        !raw.contains("Authorization"),
        "trace must not store headers"
    );
    Ok(())
}

#[tokio::test]
async fn a_chatgpt_token_is_never_sent_to_a_custom_api_base()
-> Result<(), Box<dyn std::error::Error>> {
    let server = Scripted::start(vec![Reply::completed(text_response(
        "http1",
        "Over HTTP.",
        json!({"input_tokens": 10, "output_tokens": 2}),
    ))]);
    let root = tempfile::tempdir()?;
    let session = profile(root.path(), server.url(), None)?;
    set_config(&session, json!({"auth": "chatgpt"}))?;
    let config: serde_json::Map<String, Value> =
        serde_json::from_slice(&fs::read(session.join("config.json"))?)?;
    let home = root.path().join("profile");
    seed_login(&home, "leak-token", 9_999_999_999.0);
    let auth_server = oauth::FakeAuth::start();
    let report = responses_turn::run_turn(
        responses_turn::Turn {
            session: &session,
            config: &config,
            start_turn: 0,
            api_key: None,
            home: &home,
            auth_base: auth_server.url(),
            steering: None,
            hooks: None,
        },
        &Cancel::new(),
        |_| Ok(()),
    )
    .await?;
    let requests = server.requests();

    assert!(matches!(report.outcome, Outcome::Done { .. }));
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("authorization"), None);
    assert!(
        requests[0]
            .headers
            .iter()
            .all(|(_, value)| !value.contains("leak-token")),
        "{:?}",
        requests[0].headers
    );
    assert!(auth_server.token_forms().is_empty());
    Ok(())
}

#[tokio::test]
async fn chatgpt_credentials_refresh_and_never_leave_openai()
-> Result<(), Box<dyn std::error::Error>> {
    let fake = oauth::FakeAuth::start();
    let root = tempfile::tempdir()?;
    let home = root.path().join("profile");
    seed_login(&home, "stale", 0.0);
    let config = json!({
        "provider": "openai-responses",
        "api_base": "https://api.openai.com/v1",
        "auth": "auto",
    });
    let config = config.as_object().expect("config object");

    let first = responses_turn::credentials(config, None, &home, fake.url(), false).await?;
    assert_eq!(first.kind, CredentialKind::ChatGpt);
    assert_eq!(first.token.as_deref(), Some("access-1"));
    let forms = fake.token_forms();
    assert_eq!(forms.len(), 1);
    assert_eq!(forms[0]["grant_type"], "refresh_token");

    let forced = responses_turn::credentials(config, None, &home, fake.url(), true).await?;
    assert_eq!(forced.kind, CredentialKind::ChatGpt);
    assert_eq!(forced.token.as_deref(), Some("access-1"));
    assert_eq!(fake.token_forms().len(), 2);

    let guard = oauth::FakeAuth::start();
    let custom = json!({
        "provider": "openai-responses",
        "api_base": "http://127.0.0.1:19999/v1",
        "auth": "chatgpt",
    });
    let credential =
        responses_turn::credentials(custom.as_object().unwrap(), None, &home, guard.url(), false)
            .await?;
    assert_eq!(credential.kind, CredentialKind::None);
    assert!(credential.token.is_none());
    assert!(guard.token_forms().is_empty());
    Ok(())
}

#[test]
fn benchmark_journals_compaction_and_accounts_summary_usage()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Scripted::start(vec![
        Reply::completed(text_response(
            "summary",
            "SUMMARY",
            json!({"input_tokens": 20, "output_tokens": 5}),
        )),
        Reply::completed(text_response(
            "final",
            "Finished",
            json!({"input_tokens": 30, "output_tokens": 2}),
        )),
    ]);
    let session = profile_with(
        root.path(),
        server.url(),
        "openai-responses",
        compaction_transcript(),
        None,
    )?;
    let mut config: Value = serde_json::from_slice(&fs::read(session.join("config.json"))?)?;
    let settings = config.as_object_mut().expect("config object");
    settings.remove("stream");
    settings.remove("prompt_cache_key");
    settings.insert(
        "compaction".to_owned(),
        json!({"enabled": true, "threshold_tokens": 1, "keep_recent_tokens": 1}),
    );
    fs::write(session.join("config.json"), config.to_string())?;
    let output = Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env_remove("OPENAI_API_KEY")
        .arg("benchmark")
        .arg(&session)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(server.requests().len(), 2);
    let meta: Value = serde_json::from_slice(&fs::read(session.join(".state/meta.json"))?)?;
    assert_eq!(meta["status"], "done");
    assert_eq!(meta["model_calls"], 2);
    assert_eq!(meta["input_tokens"], 50);
    assert_eq!(meta["output_tokens"], 7);
    let saved = transcript::resume(&session)?.expect("saved transcript");
    assert_eq!(meta["transcript_sha"], saved.fingerprint.unwrap().sha256);

    let records: Vec<Value> = fs::read_to_string(session.join("log/journal.jsonl"))?
        .lines()
        .map(|line| serde_json::from_str(line).expect("journal line"))
        .collect();
    let start = records
        .iter()
        .find(|record| record["kind"] == "compaction_start")
        .expect("compaction_start");
    assert_eq!(start["reason"], "threshold");
    let compaction_call = records
        .iter()
        .find(|record| record["kind"] == "model_call" && record["purpose"] == "compaction")
        .expect("compaction model_call");
    assert_eq!(compaction_call["output_tokens"], 5);
    let done = records
        .iter()
        .find(|record| record["kind"] == "compaction")
        .expect("compaction");
    assert_eq!(done["old_items"], 5);
    assert_eq!(done["new_items"], 2);
    assert_eq!(done["reason"], "threshold");
    assert!(fs::metadata(done["archive"].as_str().expect("archive path")).is_ok());
    assert_eq!(
        fs::read_to_string(session.join("log/result.md"))?,
        "# done\n\nFinished\n"
    );
    Ok(())
}
