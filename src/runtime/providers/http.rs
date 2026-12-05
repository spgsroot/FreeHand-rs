//! Native HTTP transport for provider calls, ported from `_post` and `_retry_after` in
//! `freehand/runtime/providers.py`.
//!
//! One [`HttpClient`] is shared by future runtime and CLI callers. It sends a JSON body and classifies the reply the
//! way Python does: a non-success status becomes [`HttpStatusError`] with the body and the server's Retry-After
//! advice, an event-stream reply (by Content-Type or by the caller's requested stream flag) goes through a reducer
//! supplied by the caller, and any other success body must be JSON. A 200 JSON body that reports an error, or one
//! that `complete` rejects, becomes a [`StreamError`] instead of a partial reply.
//!
//! The reducers in this module tree are synchronous [`BufRead`] consumers, so a streamed body is pumped through a
//! bounded channel and reduced on a blocking task. Cancellation or an idle deadline aborts the pump, which drops the
//! response and closes the connection; the blocked reducer then sees end of input, so nothing keeps waiting.

use std::io::{self, BufRead, BufReader, Read};
use std::time::{Duration, SystemTime};

use bytes::{Buf, Bytes};
use reqwest::Response;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, RETRY_AFTER, USER_AGENT};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::{StreamError, check_json_reply};
use crate::runtime::Cancel;

/// Python's default for `stream_idle_timeout_ms`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);

/// Python clamps `response_timeout` to at least one millisecond.
const MIN_TIMEOUT: Duration = Duration::from_millis(1);

/// A POST body plus the caller's transport choices. Headers are appended verbatim; in particular no Content-Type is
/// added, because the ChatGPT sign-in route sends none.
pub struct Post<'a, B> {
    pub url: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a B,
    /// The caller's requested streaming flag, mirroring the body's `stream` field. A requested stream is read as SSE
    /// when the response is not JSON.
    pub stream: bool,
    /// Deadline for the response headers and for every later body read, in the spirit of `stream_idle_timeout_ms`.
    pub timeout: Duration,
}

/// The API answered with an error status. The caller decides whether and when to retry.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpStatusError {
    pub status: u16,
    pub body: String,
    /// Seconds from `Retry-After`, numeric or HTTP-date, clamped at zero.
    pub retry_after: Option<f64>,
}

impl std::fmt::Display for HttpStatusError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "HTTP {}", self.status)
    }
}

/// Why a provider call has no reply. The variants separate what retry logic may treat differently.
#[derive(Debug)]
pub enum HttpError {
    Status(HttpStatusError),
    /// A stream failure, or a 200 reply that `check_json_reply` rejected.
    Stream(StreamError),
    /// The 200 body was not JSON.
    Decode(serde_json::Error),
    /// The caller's body could not be serialized.
    Encode(serde_json::Error),
    /// The caller configured an unreadable or invalid CA bundle.
    TlsConfig(io::Error),
    /// The connection or TLS handshake failed, or the request body could not be sent.
    Transport(reqwest::Error),
    /// The connection failed while reading a successful reply body, after the response headers arrived.
    Body(reqwest::Error),
    /// A caller-provided header name or value is not valid.
    Header(String),
    /// The deadline passed before the response headers arrived.
    Timeout,
    /// The deadline passed between body chunks after the response headers arrived.
    BodyTimeout,
    /// The caller cancelled the call.
    Cancelled,
}

impl HttpError {
    /// Server advice for a retry delay, when the response carried one.
    pub fn retry_after(&self) -> Option<f64> {
        match self {
            Self::Status(error) => error.retry_after,
            Self::Stream(error) => error.retry_after(),
            _ => None,
        }
    }
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status(error) => error.fmt(formatter),
            Self::Stream(error) => error.fmt(formatter),
            Self::Decode(error) => write!(formatter, "the reply could not be parsed: {error}"),
            Self::Encode(error) => {
                write!(formatter, "the request body could not be encoded: {error}")
            }
            Self::TlsConfig(error) => error.fmt(formatter),
            Self::Transport(error) | Self::Body(error) => error.fmt(formatter),
            Self::Header(message) => write!(formatter, "invalid header: {message}"),
            Self::Timeout => formatter.write_str("the request timed out"),
            Self::BodyTimeout => formatter.write_str("the reply body timed out"),
            Self::Cancelled => formatter.write_str("the request was cancelled"),
        }
    }
}

impl std::error::Error for HttpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Stream(error) => Some(error),
            Self::Decode(error) | Self::Encode(error) => Some(error),
            Self::TlsConfig(error) => Some(error),
            Self::Transport(error) | Self::Body(error) => Some(error),
            Self::Status(_)
            | Self::Header(_)
            | Self::Timeout
            | Self::BodyTimeout
            | Self::Cancelled => None,
        }
    }
}

/// Seconds from a `Retry-After` response header, numeric or HTTP-date, clamped at zero. Like Python's `headers.get`,
/// only the first value is considered.
pub fn retry_after(headers: &HeaderMap) -> Option<f64> {
    retry_after_at(headers, SystemTime::now())
}

fn retry_after_at(headers: &HeaderMap, now: SystemTime) -> Option<f64> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?;
    retry_after_value(raw, now)
}

fn retry_after_value(raw: &str, now: SystemTime) -> Option<f64> {
    let raw = raw.trim();
    if let Ok(seconds) = raw.parse::<f64>() {
        return seconds.is_finite().then(|| seconds.max(0.0));
    }
    let date = httpdate::parse_http_date(raw).ok()?;
    Some(
        date.duration_since(now)
            .map_or(0.0, |ahead| ahead.as_secs_f64()),
    )
}

/// A shared native client using the platform TLS store and the caller's additional HTTP trust roots.
#[derive(Clone)]
pub struct HttpClient {
    client: reqwest::Client,
    user_agent: String,
}

impl HttpClient {
    pub fn new(user_agent: impl Into<String>) -> Result<Self, HttpError> {
        let client = reqwest::Client::builder()
            .tls_certs_merge(crate::runtime::tls::ca_certificates().map_err(HttpError::TlsConfig)?)
            .build()
            .map_err(HttpError::Transport)?;
        Ok(Self {
            client,
            user_agent: user_agent.into(),
        })
    }

    /// POST a JSON body and return the provider's reply.
    ///
    /// `complete` validates a JSON reply, as `check_json_reply` does in the Python providers; streamed replies are
    /// validated by their reducer. `read_stream` receives the SSE body through a [`BufRead`] and must return only a
    /// completed reply, exactly like [`super::responses_stream::read_stream`] and
    /// [`super::chat_stream::read_stream`].
    pub async fn post<B, R>(
        &self,
        post: Post<'_, B>,
        cancel: &Cancel,
        complete: impl FnOnce(&Value) -> bool,
        read_stream: R,
    ) -> Result<Value, HttpError>
    where
        B: Serialize,
        R: FnOnce(&mut dyn BufRead) -> Result<Value, StreamError> + Send + 'static,
    {
        let timeout = post.timeout.max(MIN_TIMEOUT);
        let mut response = self.send(&post, cancel, timeout).await?;
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_owned();
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let body = read_body(&mut response, cancel, timeout).await?;
            return Err(HttpError::Status(HttpStatusError {
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
                retry_after: retry_after(response.headers()),
            }));
        }
        if content_type.contains("event-stream") || (post.stream && !content_type.contains("json"))
        {
            return read_event_stream(response, cancel, timeout, read_stream).await;
        }
        let body = read_body(&mut response, cancel, timeout).await?;
        let value = serde_json::from_slice(&body).map_err(HttpError::Decode)?;
        check_json_reply(value, complete).map_err(HttpError::Stream)
    }

    async fn send<B>(
        &self,
        post: &Post<'_, B>,
        cancel: &Cancel,
        timeout: Duration,
    ) -> Result<Response, HttpError>
    where
        B: Serialize,
    {
        let mut headers = HeaderMap::with_capacity(post.headers.len() + 1);
        for &(name, value) in post.headers {
            headers.append(header_name(name)?, header_value(value)?);
        }
        if !headers.contains_key(USER_AGENT) {
            headers.insert(USER_AGENT, header_value(&self.user_agent)?);
        }
        let body = serde_json::to_vec(post.body).map_err(HttpError::Encode)?;
        let request = self.client.post(post.url).headers(headers).body(body);
        tokio::select! {
            _ = cancel.cancelled() => Err(HttpError::Cancelled),
            result = tokio::time::timeout(timeout, request.send()) => match result {
                Ok(Ok(response)) => Ok(response),
                Ok(Err(error)) => Err(HttpError::Transport(error)),
                Err(_) => Err(HttpError::Timeout),
            },
        }
    }
}

fn header_name(name: &str) -> Result<HeaderName, HttpError> {
    HeaderName::from_bytes(name.as_bytes()).map_err(|error| HttpError::Header(error.to_string()))
}

fn header_value(value: &str) -> Result<HeaderValue, HttpError> {
    HeaderValue::from_str(value).map_err(|error| HttpError::Header(error.to_string()))
}

/// Read a non-streamed body without buffering it before it arrives. Each chunk must arrive within the idle timeout.
async fn read_body(
    response: &mut Response,
    cancel: &Cancel,
    timeout: Duration,
) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => return Err(HttpError::Cancelled),
            next = tokio::time::timeout(timeout, response.chunk()) => next,
        };
        match next {
            Ok(Ok(Some(chunk))) => body.extend_from_slice(&chunk),
            Ok(Ok(None)) => return Ok(body),
            Ok(Err(error)) => return Err(HttpError::Body(error)),
            Err(_) => return Err(HttpError::BodyTimeout),
        }
    }
}

/// Pump an event stream through a bounded channel and reduce it on a blocking thread. The channel keeps memory flat;
/// aborting the pump drops the response, which closes the connection, and drops the sender, which unblocks the
/// reducer with end of input.
async fn read_event_stream<R>(
    response: Response,
    cancel: &Cancel,
    timeout: Duration,
    read_stream: R,
) -> Result<Value, HttpError>
where
    R: FnOnce(&mut dyn BufRead) -> Result<Value, StreamError> + Send + 'static,
{
    let retry_after_header = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let (sender, receiver) = mpsc::channel(16);
    let pump = Pump::new(tokio::spawn(pump_body(
        response,
        sender,
        cancel.clone(),
        timeout,
    )));
    let mut reducer = tokio::task::spawn_blocking(move || {
        let mut reader = BufReader::new(ChannelRead::new(receiver));
        read_stream(&mut reader)
    });
    let reduced = tokio::select! {
        _ = cancel.cancelled() => {
            pump.stop().await;
            let _ = reducer.await;
            return Err(HttpError::Cancelled);
        }
        reduced = &mut reducer => reduced,
    };
    pump.stop().await;
    match reduced {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(StreamError::Failure(mut failure))) => {
            if failure.retry_after.is_none() {
                failure.retry_after = retry_after_header
                    .as_deref()
                    .and_then(|raw| retry_after_value(raw, SystemTime::now()));
            }
            Err(HttpError::Stream(StreamError::Failure(failure)))
        }
        Ok(Err(StreamError::Io(error))) if error.kind() == io::ErrorKind::TimedOut => {
            Err(HttpError::BodyTimeout)
        }
        Ok(Err(error)) => Err(HttpError::Stream(error)),
        Err(error) => Err(HttpError::Stream(StreamError::Io(io::Error::other(error)))),
    }
}

/// Aborts the body pump when the call ends, even if the caller drops the future without cancelling: the pump's
/// sender is then dropped and the blocking reducer sees end of input instead of waiting on an open stream.
struct Pump {
    handle: Option<JoinHandle<()>>,
}

impl Pump {
    fn new(handle: JoinHandle<()>) -> Self {
        Self {
            handle: Some(handle),
        }
    }

    async fn stop(mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
            let _ = handle.await;
        }
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

async fn pump_body(
    mut response: Response,
    sender: mpsc::Sender<io::Result<Bytes>>,
    cancel: Cancel,
    timeout: Duration,
) {
    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => return,
            next = tokio::time::timeout(timeout, response.chunk()) => next,
        };
        let chunk = match next {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => return,
            Ok(Err(error)) => {
                let _ = sender.send(Err(io::Error::other(error))).await;
                return;
            }
            Err(_) => {
                let _ = sender
                    .send(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the response timed out",
                    )))
                    .await;
                return;
            }
        };
        if sender.send(Ok(chunk)).await.is_err() {
            return;
        }
    }
}

/// A blocking [`Read`] over the pump's channel. `None` means the pump stopped (normal end, cancellation or close),
/// so the reducer finishes with its usual interrupted-stream result instead of waiting forever.
struct ChannelRead {
    chunks: mpsc::Receiver<io::Result<Bytes>>,
    current: Bytes,
}

impl ChannelRead {
    fn new(chunks: mpsc::Receiver<io::Result<Bytes>>) -> Self {
        Self {
            chunks,
            current: Bytes::new(),
        }
    }
}

impl Read for ChannelRead {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.current.is_empty() {
            match self.chunks.blocking_recv() {
                Some(Ok(chunk)) => self.current = chunk,
                Some(Err(error)) => return Err(error),
                None => return Ok(0),
            }
        }
        let len = out.len().min(self.current.len());
        out[..len].copy_from_slice(&self.current[..len]);
        self.current.advance(len);
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc::{self, Receiver};
    use std::thread::{self, JoinHandle};

    use serde_json::json;

    use super::*;
    use crate::runtime::providers::{chat_stream, responses_stream};

    const LIMIT: Duration = Duration::from_secs(5);

    #[derive(Debug, Clone)]
    struct Hit {
        method: String,
        path: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl Hit {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }

        fn header_values(&self, name: &str) -> Vec<&str> {
            self.headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
                .collect()
        }
    }

    struct Fixture {
        url: String,
        request: Receiver<Hit>,
        thread: JoinHandle<()>,
    }

    impl Fixture {
        fn start(respond: impl FnOnce(&mut TcpStream) + Send + 'static) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture");
            let url = format!("http://{}", listener.local_addr().expect("fixture address"));
            let (sender, request) = mpsc::channel();
            let thread = thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept fixture request");
                stream
                    .set_read_timeout(Some(LIMIT))
                    .expect("fixture read timeout");
                stream
                    .set_write_timeout(Some(LIMIT))
                    .expect("fixture write timeout");
                sender
                    .send(read_request(&mut stream))
                    .expect("capture request");
                respond(&mut stream);
            });
            Self {
                url,
                request,
                thread,
            }
        }

        fn hit(&self) -> Hit {
            self.request.recv_timeout(LIMIT).expect("request")
        }

        fn join(self) {
            self.thread.join().expect("fixture thread");
        }
    }

    fn read_request(stream: &mut TcpStream) -> Hit {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).expect("request head");
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).expect("request head is ASCII");
        let mut lines = head.split("\r\n");
        let mut first = lines.next().expect("request line").split(' ');
        let method = first.next().expect("method").to_owned();
        let path = first.next().expect("path").to_owned();
        let mut headers = Vec::new();
        for line in lines {
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').expect("header");
            headers.push((name.to_owned(), value.trim().to_owned()));
        }
        let length = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
            .and_then(|(_, value)| value.parse().ok())
            .unwrap_or(0);
        let mut body = vec![0; length];
        stream.read_exact(&mut body).expect("request body");
        Hit {
            method,
            path,
            headers,
            body,
        }
    }

    fn write_head(stream: &mut TcpStream, status: u16, headers: &[(&str, &str)]) {
        let mut head = format!("HTTP/1.1 {status} X\r\n");
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes()).expect("response head");
        stream.flush().expect("response head flush");
    }

    fn write_json(stream: &mut TcpStream, status: u16, body: &Value) {
        let body = body.to_string();
        let length = body.len().to_string();
        write_head(
            stream,
            status,
            &[
                ("Content-Type", "application/json"),
                ("Content-Length", length.as_str()),
            ],
        );
        stream.write_all(body.as_bytes()).expect("response body");
    }

    fn write_sse(stream: &mut TcpStream, events: &[Value]) {
        let lines: Vec<String> = events.iter().map(Value::to_string).collect();
        write_sse_lines(
            stream,
            &lines.iter().map(String::as_str).collect::<Vec<_>>(),
        );
    }

    fn write_sse_lines(stream: &mut TcpStream, lines: &[&str]) {
        write_head(
            stream,
            200,
            &[
                ("Content-Type", "text/event-stream"),
                ("Connection", "close"),
            ],
        );
        for line in lines {
            stream
                .write_all(format!("data: {line}\n\n").as_bytes())
                .expect("sse event");
        }
        stream.flush().expect("sse flush");
    }

    fn responses_events(text: &str) -> Vec<Value> {
        vec![
            json!({
                "type": "response.output_item.done",
                "output_index": 0,
                "item": {"type": "message", "role": "assistant",
                         "content": [{"type": "output_text", "text": text}]},
            }),
            json!({
                "type": "response.completed",
                "response": {"id": "r1", "status": "completed", "output": []},
            }),
        ]
    }

    fn reducer(reader: &mut dyn BufRead) -> Result<Value, StreamError> {
        responses_stream::read_stream(reader, |_, _| {})
    }

    #[tokio::test]
    async fn post_sends_caller_headers_with_the_user_agent_fallback() {
        let fixture = Fixture::start(|stream| write_json(stream, 200, &json!({"ok": true})));
        let body = json!({"model": "m", "stream": false});
        let value = HttpClient::new("freehand/test")
            .expect("client")
            .post(
                Post {
                    url: &fixture.url,
                    headers: &[
                        ("Content-Type", "application/json"),
                        ("X-Test-Header", "unchanged"),
                    ],
                    body: &body,
                    stream: false,
                    timeout: LIMIT,
                },
                &Cancel::new(),
                |_| true,
                |_| panic!("a JSON reply has no stream"),
            )
            .await
            .expect("reply");
        assert_eq!(value, json!({"ok": true}));
        let hit = fixture.hit();
        assert_eq!(hit.method, "POST");
        assert_eq!(hit.path, "/");
        assert_eq!(hit.header_values("user-agent"), ["freehand/test"]);
        assert_eq!(hit.header("content-type"), Some("application/json"));
        assert_eq!(hit.header("x-test-header"), Some("unchanged"));
        assert_eq!(
            serde_json::from_slice::<Value>(&hit.body).expect("body JSON"),
            body
        );
        fixture.join();
    }

    #[tokio::test]
    async fn a_json_content_type_wins_over_a_requested_stream() {
        let fixture = Fixture::start(|stream| write_json(stream, 200, &json!({"ok": true})));
        let body = json!({"model": "m", "stream": true});
        let value = HttpClient::new("freehand/test")
            .expect("client")
            .post(
                Post {
                    url: &fixture.url,
                    headers: &[("Content-Type", "application/json")],
                    body: &body,
                    stream: true,
                    timeout: LIMIT,
                },
                &Cancel::new(),
                |_| true,
                |_| panic!("a JSON content type must not take the stream path"),
            )
            .await
            .expect("reply");
        assert_eq!(value, json!({"ok": true}));
        fixture.hit();
        fixture.join();
    }

    #[tokio::test]
    async fn the_chat_reducer_reads_a_chunked_reply() {
        let fixture = Fixture::start(|stream| {
            write_sse_lines(
                stream,
                &[
                    r#"{"choices":[{"delta":{"content":"ok"}}]}"#,
                    r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
                    "[DONE]",
                ],
            );
        });
        let body = json!({"model": "m", "stream": true});
        let value = HttpClient::new("freehand/test")
            .expect("client")
            .post(
                Post {
                    url: &fixture.url,
                    headers: &[("Content-Type", "text/event-stream")],
                    body: &body,
                    stream: true,
                    timeout: LIMIT,
                },
                &Cancel::new(),
                |_| true,
                |reader| chat_stream::read_stream(reader, |_, _| {}),
            )
            .await
            .expect("reply");
        assert_eq!(value["output"]["content"], "ok");
        assert_eq!(value["status"], "completed");
        fixture.hit();
        fixture.join();
    }

    #[tokio::test]
    async fn post_keeps_an_explicit_user_agent_and_an_absent_content_type() {
        let fixture = Fixture::start(|stream| write_sse(stream, &responses_events("ok")));
        let body = json!({"model": "m", "stream": true});
        let value = HttpClient::new("freehand/test")
            .expect("client")
            .post(
                Post {
                    url: &fixture.url,
                    headers: &[("User-Agent", "custom-client/1.0")],
                    body: &body,
                    stream: true,
                    timeout: LIMIT,
                },
                &Cancel::new(),
                |_| true,
                reducer,
            )
            .await
            .expect("reply");
        assert_eq!(value["status"], "completed");
        assert_eq!(value["output"][0]["content"][0]["text"], "ok");
        let hit = fixture.hit();
        assert_eq!(hit.header_values("user-agent"), ["custom-client/1.0"]);
        assert_eq!(hit.header("content-type"), None);
        assert_eq!(
            serde_json::from_slice::<Value>(&hit.body).expect("body JSON"),
            body
        );
        fixture.join();
    }

    #[tokio::test]
    async fn a_200_error_body_is_a_stream_failure() {
        let fixture = Fixture::start(|stream| {
            write_json(
                stream,
                200,
                &json!({"error": {"code": "busy", "message": "try later"}}),
            );
        });
        let body = json!({"model": "m"});
        let error = HttpClient::new("freehand/test")
            .expect("client")
            .post(
                Post {
                    url: &fixture.url,
                    headers: &[("Content-Type", "application/json")],
                    body: &body,
                    stream: false,
                    timeout: LIMIT,
                },
                &Cancel::new(),
                |_| true,
                |_| panic!("a JSON reply has no stream"),
            )
            .await
            .expect_err("error body");
        let HttpError::Stream(StreamError::Failure(failure)) = error else {
            panic!("expected a stream failure");
        };
        assert_eq!(failure.code.as_deref(), Some("busy"));
        assert_eq!(
            serde_json::from_str::<Value>(&failure.body).expect("failure body JSON"),
            json!({"error": {"code": "busy", "message": "try later"}})
        );
        fixture.hit();
        fixture.join();
    }

    #[tokio::test]
    async fn a_non_success_status_keeps_the_body_and_retry_after() {
        let fixture = Fixture::start(|stream| {
            let body = r#"{"error":{"message":"wait"}}"#;
            let length = body.len().to_string();
            write_head(
                stream,
                429,
                &[
                    ("Content-Type", "application/json"),
                    ("Retry-After", "7"),
                    ("Content-Length", length.as_str()),
                ],
            );
            stream.write_all(body.as_bytes()).expect("error body");
        });
        let body = json!({"model": "m"});
        let error = HttpClient::new("freehand/test")
            .expect("client")
            .post(
                Post {
                    url: &fixture.url,
                    headers: &[("Content-Type", "application/json")],
                    body: &body,
                    stream: false,
                    timeout: LIMIT,
                },
                &Cancel::new(),
                |_| true,
                |_| panic!("a JSON reply has no stream"),
            )
            .await
            .expect_err("status error");
        let HttpError::Status(status) = error else {
            panic!("expected a status error");
        };
        assert_eq!(status.status, 429);
        assert_eq!(status.body, r#"{"error":{"message":"wait"}}"#);
        assert_eq!(status.retry_after, Some(7.0));
        fixture.hit();
        fixture.join();
    }

    #[tokio::test]
    async fn a_stream_without_its_final_event_is_interrupted() {
        let fixture = Fixture::start(|stream| {
            write_sse(
                stream,
                &[json!({"type": "response.created", "response": {"id": "r1"}})],
            );
        });
        let body = json!({"model": "m", "stream": true});
        let error = HttpClient::new("freehand/test")
            .expect("client")
            .post(
                Post {
                    url: &fixture.url,
                    headers: &[("Content-Type", "text/event-stream")],
                    body: &body,
                    stream: true,
                    timeout: LIMIT,
                },
                &Cancel::new(),
                |_| true,
                reducer,
            )
            .await
            .expect_err("partial stream");
        let HttpError::Stream(StreamError::Interrupted(interrupted)) = error else {
            panic!("expected an interruption");
        };
        assert_eq!(interrupted.0, "the stream ended before response.completed");
        fixture.hit();
        fixture.join();
    }

    #[tokio::test]
    async fn cancellation_interrupts_a_blocked_read_and_closes_the_connection() {
        let (arrived, arrived_rx) = mpsc::channel();
        let (closed, closed_rx) = mpsc::channel();
        let fixture = Fixture::start(move |stream| {
            write_sse(
                stream,
                &[json!({"type": "response.created", "response": {"id": "r1"}})],
            );
            arrived.send(()).expect("arrived");
            let mut byte = [0u8; 1];
            let closed_cleanly = stream.read(&mut byte).map(|read| read == 0).unwrap_or(true);
            closed.send(closed_cleanly).expect("closed");
        });
        let url = fixture.url.clone();
        let body = json!({"model": "m", "stream": true});
        let cancel = Cancel::new();
        let task = {
            let cancel = cancel.clone();
            let client = HttpClient::new("freehand/test").expect("client");
            tokio::spawn(async move {
                client
                    .post(
                        Post {
                            url: &url,
                            headers: &[("Content-Type", "text/event-stream")],
                            body: &body,
                            stream: true,
                            timeout: LIMIT,
                        },
                        &cancel,
                        |_| true,
                        reducer,
                    )
                    .await
            })
        };
        tokio::task::spawn_blocking(move || arrived_rx.recv_timeout(LIMIT))
            .await
            .expect("join waiter")
            .expect("arrived");
        cancel.cancel();
        let result = tokio::time::timeout(LIMIT, task)
            .await
            .expect("post returns after cancel")
            .expect("post task");
        assert!(matches!(&result, Err(HttpError::Cancelled)), "{result:?}");
        let closed_cleanly = tokio::task::spawn_blocking(move || closed_rx.recv_timeout(LIMIT))
            .await
            .expect("join closed")
            .expect("server observed close");
        assert!(
            closed_cleanly,
            "dropping the response closes the connection"
        );
        fixture.join();
    }

    #[tokio::test]
    async fn cancellation_interrupts_a_pending_connection() {
        let (started, started_rx) = mpsc::channel();
        let (closed, closed_rx) = mpsc::channel();
        let fixture = Fixture::start(move |stream| {
            started.send(()).expect("started");
            let mut byte = [0u8; 1];
            let closed_cleanly = stream.read(&mut byte).map(|read| read == 0).unwrap_or(true);
            closed.send(closed_cleanly).expect("closed");
        });
        let url = fixture.url.clone();
        let body = json!({"model": "m", "stream": false});
        let cancel = Cancel::new();
        let task = {
            let cancel = cancel.clone();
            let client = HttpClient::new("freehand/test").expect("client");
            tokio::spawn(async move {
                client
                    .post(
                        Post {
                            url: &url,
                            headers: &[("Content-Type", "application/json")],
                            body: &body,
                            stream: false,
                            timeout: LIMIT,
                        },
                        &cancel,
                        |_| true,
                        |_| panic!("no reply is read"),
                    )
                    .await
            })
        };
        tokio::task::spawn_blocking(move || started_rx.recv_timeout(LIMIT))
            .await
            .expect("join waiter")
            .expect("started");
        cancel.cancel();
        let result = tokio::time::timeout(LIMIT, task)
            .await
            .expect("post returns after cancel")
            .expect("post task");
        assert!(matches!(&result, Err(HttpError::Cancelled)), "{result:?}");
        let closed_cleanly = tokio::task::spawn_blocking(move || closed_rx.recv_timeout(LIMIT))
            .await
            .expect("join closed")
            .expect("server observed close");
        assert!(closed_cleanly, "dropping the request closes the connection");
        fixture.join();
    }

    #[tokio::test]
    async fn dropping_the_call_closes_the_connection() {
        let (arrived, arrived_rx) = mpsc::channel();
        let (closed, closed_rx) = mpsc::channel();
        let fixture = Fixture::start(move |stream| {
            write_sse(
                stream,
                &[json!({"type": "response.created", "response": {"id": "r1"}})],
            );
            arrived.send(()).expect("arrived");
            let mut byte = [0u8; 1];
            let closed_cleanly = stream.read(&mut byte).map(|read| read == 0).unwrap_or(true);
            closed.send(closed_cleanly).expect("closed");
        });
        let url = fixture.url.clone();
        let body = json!({"model": "m", "stream": true});
        let cancel = Cancel::new();
        let task = {
            let client = HttpClient::new("freehand/test").expect("client");
            tokio::spawn(async move {
                client
                    .post(
                        Post {
                            url: &url,
                            headers: &[("Content-Type", "text/event-stream")],
                            body: &body,
                            stream: true,
                            timeout: LIMIT,
                        },
                        &cancel,
                        |_| true,
                        reducer,
                    )
                    .await
            })
        };
        tokio::task::spawn_blocking(move || arrived_rx.recv_timeout(LIMIT))
            .await
            .expect("join waiter")
            .expect("arrived");
        task.abort();
        let _ = task.await;
        let closed_cleanly = tokio::task::spawn_blocking(move || closed_rx.recv_timeout(LIMIT))
            .await
            .expect("join closed")
            .expect("server observed close");
        assert!(closed_cleanly, "dropping the call closes the connection");
        fixture.join();
    }

    #[tokio::test]
    async fn an_idle_timeout_interrupts_a_stalled_body() {
        let fixture = Fixture::start(|stream| {
            write_sse(
                stream,
                &[json!({"type": "response.created", "response": {"id": "r1"}})],
            );
            thread::sleep(Duration::from_millis(300));
        });
        let body = json!({"model": "m", "stream": true});
        let error = HttpClient::new("freehand/test")
            .expect("client")
            .post(
                Post {
                    url: &fixture.url,
                    headers: &[("Content-Type", "text/event-stream")],
                    body: &body,
                    stream: true,
                    timeout: Duration::from_millis(100),
                },
                &Cancel::new(),
                |_| true,
                reducer,
            )
            .await
            .expect_err("stalled body");
        assert!(matches!(&error, HttpError::BodyTimeout), "{error:?}");
        fixture.hit();
        fixture.join();
    }

    #[test]
    fn retry_after_reads_numbers_and_http_dates() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        assert_eq!(retry_after_value("600", now), Some(600.0));
        assert_eq!(retry_after_value("0", now), Some(0.0));
        assert_eq!(retry_after_value("-5", now), Some(0.0));
        for value in ["nan", "inf", "-inf", "invalid", ""] {
            assert_eq!(retry_after_value(value, now), None);
        }
        let future = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600);
        assert_eq!(
            retry_after_value(&httpdate::fmt_http_date(future), now),
            Some(600.0)
        );
        let past = SystemTime::UNIX_EPOCH + Duration::from_secs(900);
        assert_eq!(
            retry_after_value(&httpdate::fmt_http_date(past), now),
            Some(0.0)
        );
    }
}
