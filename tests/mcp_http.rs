//! Offline checks for the ported MCP HTTP transport: JSON and event-stream answers, header and
//! session rules, order, timeouts and failures. Every exchange is a local scripted listener; no
//! real server, profile or credential is touched.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use freehand::mcp::Client;
use freehand::mcp::http::Http;
use serde_json::{Map, Value, json};

const LIMIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(5);

#[derive(Debug, Clone)]
struct Hit {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Value,
}

impl Hit {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

struct Fixture {
    url: String,
    hits: Arc<Mutex<Vec<Hit>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Fixture {
    fn start(mut script: impl FnMut(usize, &mut TcpStream) + Send + 'static) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture");
        listener.set_nonblocking(true).expect("nonblocking fixture");
        let url = format!("http://{}", listener.local_addr().expect("fixture address"));
        let hits = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let hits = Arc::clone(&hits);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(LIMIT));
                            let _ = stream.set_write_timeout(Some(LIMIT));
                            let Ok(hit) = read_request(&mut stream) else {
                                continue;
                            };
                            let index = {
                                let mut hits = hits.lock().expect("capture lock");
                                hits.push(hit);
                                hits.len() - 1
                            };
                            script(index, &mut stream);
                            let _ = stream.shutdown(Shutdown::Both);
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(POLL);
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            url,
            hits,
            stop,
            thread: Some(thread),
        }
    }

    fn url(&self) -> &str {
        &self.url
    }

    fn requests(&self) -> Vec<Hit> {
        self.hits.lock().expect("capture lock").clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> io::Result<Hit> {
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
    let method = request_line.next().unwrap_or_default().to_owned();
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
    Ok(Hit {
        method,
        path,
        headers,
        body,
    })
}

fn headers(content_type: &str, session: Option<&str>) -> Vec<(String, String)> {
    let mut headers = vec![("Content-Type".to_owned(), content_type.to_owned())];
    if let Some(session) = session {
        headers.push(("Mcp-Session-Id".to_owned(), session.to_owned()));
    }
    headers
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    headers: Vec<(String, String)>,
    body: &[u8],
) {
    let mut head = format!("HTTP/1.1 {status} X\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes()).expect("fixture head");
    stream.write_all(body).expect("fixture body");
    stream.flush().expect("fixture flush");
}

fn write_json(stream: &mut TcpStream, status: u16, session: Option<&str>, body: &Value) {
    write_response(
        stream,
        status,
        headers("application/json", session),
        body.to_string().as_bytes(),
    );
}

fn write_sse(stream: &mut TcpStream, session: Option<&str>, payloads: &[&str]) {
    let mut body = String::new();
    for payload in payloads {
        body.push_str("event: message\ndata: ");
        body.push_str(payload);
        body.push_str("\n\n");
    }
    write_response(
        stream,
        200,
        headers("text/event-stream; charset=utf-8", session),
        body.as_bytes(),
    );
}

/// An event stream with no end: the connection stays open until *release* is set.
fn write_held_sse(stream: &mut TcpStream, payloads: &[&str], release: &AtomicBool) {
    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        )
        .expect("fixture head");
    for payload in payloads {
        let event = format!("data: {payload}\n\n");
        stream.write_all(event.as_bytes()).expect("fixture event");
        stream.flush().expect("fixture flush");
    }
    let deadline = Instant::now() + LIMIT;
    while !release.load(Ordering::Relaxed) && Instant::now() < deadline {
        thread::sleep(POLL);
    }
}

fn spec(url: &str) -> Map<String, Value> {
    json!({"url": url}).as_object().expect("object").clone()
}

fn http(url: &str, timeout: Duration) -> Http {
    Http::new(&spec(url), timeout).expect("http transport")
}

fn names(tools: &[Map<String, Value>]) -> Vec<String> {
    tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

#[test]
fn a_json_answer_queues_every_object_in_order() {
    let fixture = Fixture::start(|index, stream| match index {
        0 => write_response(
            stream,
            200,
            headers("text/plain; charset=utf-8", None),
            json!([
                {"jsonrpc": "2.0", "id": 1, "result": {"value": 1}},
                "ignored",
                7,
                [1, 2],
                {"jsonrpc": "2.0", "id": 2, "result": {"value": 2}}
            ])
            .to_string()
            .as_bytes(),
        ),
        1 => write_response(stream, 200, headers("application/json", None), b" \n\t"),
        2 => write_response(stream, 200, headers("application/json", None), b"not json"),
        _ => write_response(stream, 500, headers("text/plain", None), b"unexpected"),
    });
    let mut http = http(fixture.url(), LIMIT);
    http.send(&json!({"jsonrpc": "2.0", "method": "ping"}))
        .expect("first send");
    assert_eq!(http.receive(Duration::ZERO).expect("first")["id"], 1);
    assert_eq!(http.receive(Duration::ZERO).expect("second")["id"], 2);
    assert!(http.receive(Duration::ZERO).is_err());

    http.send(&json!({"jsonrpc": "2.0", "method": "ping"}))
        .expect("blank send");
    assert!(http.receive(Duration::ZERO).is_err());

    http.send(&json!({"jsonrpc": "2.0", "method": "ping"}))
        .expect("invalid send");
    assert!(http.receive(Duration::ZERO).is_err());
}

#[test]
fn an_event_stream_queues_data_in_order_and_ignores_noise() {
    let fixture = Fixture::start(|_index, stream| {
        write_sse(
            stream,
            None,
            &[
                r#"{"jsonrpc": "2.0", "id": 1, "result": {}}"#,
                "not json",
                r#"{"jsonrpc": "2.0", "id": 2, "result": {}}"#,
                r#"[{"jsonrpc": "2.0", "id": 3, "result": {}}, 4]"#,
                "[DONE]",
            ],
        )
    });
    let mut http = http(fixture.url(), LIMIT);
    http.send(&json!({"jsonrpc": "2.0", "method": "ping"}))
        .expect("send");
    assert_eq!(http.receive(Duration::ZERO).expect("first")["id"], 1);
    assert_eq!(http.receive(Duration::ZERO).expect("second")["id"], 2);
    assert_eq!(http.receive(Duration::ZERO).expect("third")["id"], 3);
    assert!(http.receive(Duration::ZERO).is_err());
}

#[test]
fn an_http_error_keeps_the_status_and_a_trimmed_body() {
    let fixture = Fixture::start(|index, stream| match index {
        0 => write_response(
            stream,
            503,
            headers("text/plain", None),
            b"  the server is busy\n",
        ),
        1 => write_response(stream, 502, headers("text/plain", None), &[b'x'; 600]),
        _ => write_response(stream, 500, headers("text/plain", None), b"unexpected"),
    });
    let mut http = http(fixture.url(), LIMIT);
    let error = http
        .send(&json!({"jsonrpc": "2.0", "method": "ping"}))
        .expect_err("status")
        .to_string();
    assert_eq!(error, "the server answered HTTP 503: the server is busy");

    let error = http
        .send(&json!({"jsonrpc": "2.0", "method": "ping"}))
        .expect_err("status")
        .to_string();
    let prefix = "the server answered HTTP 502: ";
    assert!(error.starts_with(prefix), "{error}");
    assert_eq!(error[prefix.len()..].chars().count(), 500);
}

#[test]
fn an_unreachable_server_is_named() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("reserve port");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    drop(listener);
    let mut http = http(&url, Duration::from_secs(1));
    let error = http
        .send(&json!({"jsonrpc": "2.0", "method": "ping"}))
        .expect_err("unreachable")
        .to_string();
    assert!(
        error.starts_with(&format!("could not reach {url} (")),
        "{error}"
    );
}

#[test]
fn a_silent_server_times_out_within_the_bound() {
    let fixture = Fixture::start(|_index, _stream| {
        thread::sleep(Duration::from_millis(400));
    });
    let mut http = http(fixture.url(), Duration::from_millis(100));
    let started = Instant::now();
    let error = http
        .send(&json!({"jsonrpc": "2.0", "method": "ping"}))
        .expect_err("timeout")
        .to_string();
    assert!(
        error.starts_with(&format!("could not reach {} (", fixture.url())),
        "{error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "timeout waited too long"
    );
}

#[test]
fn a_rejected_initialize_reports_the_http_answer() {
    let fixture = Fixture::start(|_index, stream| {
        write_response(stream, 500, headers("text/plain", None), b"no tools here")
    });
    let error = Client::connect(http(fixture.url(), LIMIT), LIMIT)
        .err()
        .expect("handshake fails")
        .to_string();
    assert_eq!(error, "the server answered HTTP 500: no tools here");
}

#[test]
fn configured_headers_expand_and_replace_the_defaults() {
    let path = std::env::var("PATH").expect("PATH is set");
    let fixture = Fixture::start(|_index, stream| {
        write_response(stream, 202, headers("text/plain", None), b"")
    });
    let mut spec = spec(fixture.url());
    spec.insert(
        "headers".to_owned(),
        json!({
            "Accept": "application/json",
            "User-Agent": "fixture-agent",
            "Content-Type": "application/vnd.fixture+json",
            "Authorization": "Bearer ${PATH}"
        }),
    );
    let mut http = Http::new(&spec, LIMIT).expect("http transport");
    http.send(&json!({"jsonrpc": "2.0", "method": "ping"}))
        .expect("send");

    let hits = fixture.requests();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].header("accept"), Some("application/json"));
    assert_eq!(hits[0].header("user-agent"), Some("fixture-agent"));
    assert_eq!(
        hits[0].header("content-type"),
        Some("application/vnd.fixture+json")
    );
    let expected = format!("Bearer {path}");
    assert_eq!(hits[0].header("authorization"), Some(expected.as_str()));
}

#[test]
fn a_completed_event_stream_reply_returns_before_the_stream_closes() {
    for (reply, key) in [
        (r#""result": {"ok": true}"#, "result"),
        (
            r#""error": {"code": -32603, "message": "tool failed"}"#,
            "error",
        ),
    ] {
        let release = Arc::new(AtomicBool::new(false));
        let held = Arc::clone(&release);
        let payload = format!(r#"{{"jsonrpc": "2.0", "id": 7, {reply}}}"#);
        let fixture = Fixture::start(move |_index, stream| {
            write_held_sse(
                stream,
                &[
                    r#"{"jsonrpc": "2.0", "method": "notifications/progress"}"#,
                    r#"{"jsonrpc": "2.0", "id": 999, "result": {"wrong": true}}"#,
                    payload.as_str(),
                ],
                &held,
            );
        });
        let mut http = http(fixture.url(), LIMIT);
        let started = Instant::now();
        http.send(&json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call"}))
            .expect("send");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "send waited for the stream to close"
        );
        assert_eq!(
            http.receive(Duration::ZERO).expect("notification")["method"],
            "notifications/progress"
        );
        assert_eq!(http.receive(Duration::ZERO).expect("other id")["id"], 999);
        let answer = http.receive(Duration::ZERO).expect("reply");
        assert_eq!(answer["id"], 7);
        assert!(answer.get(key).is_some(), "{answer}");
        release.store(true, Ordering::Relaxed);
    }
}

#[test]
fn a_handshake_carries_session_headers_and_the_negotiated_protocol() {
    let path = std::env::var("PATH").expect("PATH is set");
    let tools_reply = json!({
        "jsonrpc": "2.0", "id": 2,
        "result": {"tools": [{"name": "echo"}, {"name": ""}, {"name": "fail"}]}
    })
    .to_string();
    let fixture = Fixture::start(move |index, stream| match index {
        0 => write_json(
            stream,
            200,
            Some("s1"),
            &json!({
                "jsonrpc": "2.0", "id": 1,
                "result": {"protocolVersion": "2099-01-01", "capabilities": {}}
            }),
        ),
        1 => write_response(stream, 202, headers("application/json", Some("")), b""),
        2 => write_sse(
            stream,
            Some("s2"),
            &[
                r#"{"jsonrpc": "2.0", "method": "notifications/message", "params": {}}"#,
                r#"{"jsonrpc": "2.0", "id": 99, "result": {"unrelated": true}}"#,
                r#"{"jsonrpc": "2.0", "id": "ping-1", "method": "ping"}"#,
                tools_reply.as_str(),
                "[DONE]",
            ],
        ),
        3 => write_response(stream, 202, headers("application/json", None), b""),
        4 => write_json(
            stream,
            200,
            None,
            &json!({
                "jsonrpc": "2.0", "id": 3,
                "result": {"content": [{"type": "text", "text": "hi"}]}
            }),
        ),
        _ => write_response(stream, 500, headers("text/plain", None), b"unexpected"),
    });
    let url = format!("{}/mcp", fixture.url());
    let mut spec = spec(&url);
    spec.insert("headers".to_owned(), json!({"X-Token": "Bearer ${PATH}"}));
    let mut client = Client::connect(Http::new(&spec, LIMIT).expect("http transport"), LIMIT)
        .expect("handshake");

    let tools = client.tools().expect("tools");
    assert_eq!(names(&tools), ["echo", "fail"]);
    let result = client
        .call("echo", &json!({"text": "hi"}).as_object().unwrap().clone())
        .expect("call");
    assert_eq!(result["content"][0]["text"], "hi");
    drop(client);

    let hits = fixture.requests();
    assert_eq!(hits.len(), 5);
    let agent = format!("freehand/{}", env!("CARGO_PKG_VERSION"));
    let token = format!("Bearer {path}");
    for hit in &hits {
        assert_eq!(hit.method, "POST");
        assert_eq!(hit.path, "/mcp");
        assert_eq!(hit.header("content-type"), Some("application/json"));
        assert_eq!(
            hit.header("accept"),
            Some("application/json, text/event-stream")
        );
        assert_eq!(hit.header("user-agent"), Some(agent.as_str()));
        assert_eq!(hit.header("x-token"), Some(token.as_str()));
    }

    assert_eq!(hits[0].body["method"], "initialize");
    assert!(hits[0].header("mcp-session-id").is_none());
    assert!(hits[0].header("mcp-protocol-version").is_none());

    assert_eq!(hits[1].body["method"], "notifications/initialized");
    assert_eq!(hits[1].header("mcp-session-id"), Some("s1"));
    assert_eq!(hits[1].header("mcp-protocol-version"), Some("2099-01-01"));

    assert_eq!(hits[2].body["method"], "tools/list");
    assert_eq!(hits[2].body["id"], 2);
    assert_eq!(hits[2].header("mcp-session-id"), Some("s1"));
    assert_eq!(hits[2].header("mcp-protocol-version"), Some("2099-01-01"));

    assert_eq!(
        hits[3].body,
        json!({"jsonrpc": "2.0", "id": "ping-1", "result": {}})
    );
    assert_eq!(hits[3].header("mcp-session-id"), Some("s2"));

    assert_eq!(hits[4].body["method"], "tools/call");
    assert_eq!(hits[4].body["id"], 3);
    assert_eq!(hits[4].body["params"]["name"], "echo");
    assert_eq!(hits[4].header("mcp-session-id"), Some("s2"));
    assert_eq!(hits[4].header("mcp-protocol-version"), Some("2099-01-01"));
}

#[test]
fn a_redirect_to_another_origin_never_forwards_a_configured_header() {
    let target =
        Fixture::start(|_, stream| write_response(stream, 200, headers("text/plain", None), b""));
    let destination = target.url().to_owned();
    let source = Fixture::start(move |_, stream| {
        write_response(
            stream,
            307,
            vec![("Location".to_owned(), destination.clone())],
            b"reflected offline-marker",
        );
    });
    let mut config = spec(source.url());
    config.insert("headers".into(), json!({"X-Local-Auth": "offline-marker"}));
    let mut transport = Http::new(&config, LIMIT).unwrap();
    let error = transport
        .send(&json!({"jsonrpc": "2.0", "method": "ping"}))
        .unwrap_err()
        .to_string();
    assert_eq!(error, "the server answered HTTP 307: reflected [redacted]");
    assert_eq!(
        source.requests()[0].header("x-local-auth"),
        Some("offline-marker")
    );
    assert!(target.requests().is_empty());
}
