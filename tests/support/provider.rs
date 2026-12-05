//! A localhost Responses provider for the native CLI tests: scripted replies, every request kept,
//! and a hold that never answers so a terminal test can cancel a turn. No real profile is read.

#![allow(dead_code)]

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const LIMIT: Duration = Duration::from_secs(5);

pub enum Reply {
    /// One completed Responses reply, streamed the way the API sends it.
    Response(Value),
    /// Answer only after the browser has taken the queued message back.
    Gate {
        release: Arc<AtomicBool>,
        response: Value,
    },
    /// Accept the request, then keep the connection open until the test drops the server.
    Hold,
}

pub fn response(output: Vec<Value>) -> Value {
    json!({
        "id": "resp",
        "status": "completed",
        "output": output,
        "usage": {"input_tokens": 10, "output_tokens": 5},
    })
}

pub fn reasoning(text: &str) -> Value {
    json!({
        "type": "reasoning",
        "id": "rs",
        "summary": [{"type": "summary_text", "text": text}],
        "encrypted_content": "enc",
    })
}

pub fn message(text: &str) -> Value {
    json!({
        "type": "message",
        "id": "msg",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}],
    })
}

pub fn call(command: &str) -> Value {
    json!({
        "type": "function_call",
        "id": "fc1",
        "call_id": "call1",
        "name": "bash",
        "arguments": json!({"command": command}).to_string(),
    })
}

pub struct Provider {
    url: String,
    requests: Arc<Mutex<Vec<Value>>>,
    authorizations: Arc<Mutex<Vec<Option<String>>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Provider {
    pub fn start(script: Vec<Reply>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture");
        listener.set_nonblocking(true).expect("nonblocking fixture");
        let url = format!("http://{}", listener.local_addr().expect("fixture address"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let authorizations = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let requests = Arc::clone(&requests);
            let authorizations = Arc::clone(&authorizations);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                let mut script = script.into_iter();
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(LIMIT));
                            let _ = stream.set_write_timeout(Some(LIMIT));
                            let Ok((body, authorization)) = read_request(&mut stream) else {
                                continue;
                            };
                            requests.lock().expect("capture lock").push(body);
                            authorizations
                                .lock()
                                .expect("authorization lock")
                                .push(authorization);
                            match script.next() {
                                Some(Reply::Response(reply)) => {
                                    let _ = write_stream(&mut stream, &reply);
                                }
                                Some(Reply::Gate { release, response }) => {
                                    while !stop.load(Ordering::Relaxed)
                                        && !release.load(Ordering::Relaxed)
                                    {
                                        thread::sleep(Duration::from_millis(10));
                                    }
                                    if !stop.load(Ordering::Relaxed) {
                                        let _ = write_stream(&mut stream, &response);
                                    }
                                }
                                Some(Reply::Hold) | None => {
                                    while !stop.load(Ordering::Relaxed) {
                                        thread::sleep(Duration::from_millis(20));
                                    }
                                }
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
            requests,
            authorizations,
            stop,
            thread: Some(thread),
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().expect("capture lock").len()
    }

    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().expect("capture lock").clone()
    }

    pub fn authorizations(&self) -> Vec<Option<String>> {
        self.authorizations
            .lock()
            .expect("authorization lock")
            .clone()
    }

    pub fn wait_for_request(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while self.request_count() == 0 {
            assert!(Instant::now() < deadline, "the CLI made no request");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> io::Result<(Value, Option<String>)> {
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
    let mut length = 0;
    let mut authorization = None;
    for line in head.split("\r\n") {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap_or(0);
        } else if name.eq_ignore_ascii_case("authorization") {
            authorization = Some(value.trim().to_owned());
        }
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body)?;
    let body = serde_json::from_slice(&body)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok((body, authorization))
}

fn write_head(stream: &mut TcpStream, headers: &[(&str, &str)]) -> io::Result<()> {
    let mut head = String::from("HTTP/1.1 200 OK\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())
}

fn write_event(stream: &mut TcpStream, event: &Value) -> io::Result<()> {
    let kind = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("message");
    stream.write_all(format!("event: {kind}\ndata: {event}\n\n").as_bytes())
}

fn write_stream(stream: &mut TcpStream, response: &Value) -> io::Result<()> {
    write_head(
        stream,
        &[
            ("Content-Type", "text/event-stream"),
            ("Connection", "close"),
        ],
    )?;
    let id = response.get("id").and_then(Value::as_str).unwrap_or("resp");
    write_event(
        stream,
        &json!({"type": "response.created", "response": {"id": id, "status": "in_progress", "output": []}}),
    )?;
    if let Some(output) = response.get("output").and_then(Value::as_array) {
        for (index, item) in output.iter().enumerate() {
            write_event(
                stream,
                &json!({"type": "response.output_item.done", "output_index": index, "item": item}),
            )?;
        }
    }
    let mut final_response = response.clone();
    final_response["output"] = json!([]);
    write_event(
        stream,
        &json!({"type": "response.completed", "response": final_response}),
    )?;
    stream.flush()
}
