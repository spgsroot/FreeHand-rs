//! Responses WebSocket transport with mid-turn steering, ported from `Responses.send_ws` in
//! `freehand/runtime/providers.py` and from `freehand/runtime/wsclient.py`.
//!
//! [`send`] upgrades the Responses HTTP endpoint to `ws`/`wss`, sends one `response.create`, and reads events until
//! the response ends. While it runs, [`SteerHandle::steer`] sends a `response.steer` into the running response and
//! follows the service's answer: an accepted steer ends the response and continues it in a new response, whose
//! output is appended to the result as the person's user message where it went in. The reply carries the chain's
//! output in order and the last response's status and usage; the earlier responses of a steered chain are returned
//! for accounting. What was steered at a response that ends in a tool call is not consumed and waits for the next
//! call.
//!
//! A failure before the upgrade is classified for the caller: an API status (401, 429, 5xx) stays a
//! [`WsError::Status`], a refused upgrade or an unusable connection is [`WsError::Fallback`] so the caller may retry
//! over HTTP SSE. The caller owns that loop. After the upgrade a close, a read timeout or a `response.failed` /
//! `error` event is a [`WsError::Stream`]; cancel is [`WsError::Cancelled`].
//!
//! Framing, the upgrade handshake, masking, ping/pong and close are [`tokio_tungstenite`]'s; TLS is the platform's
//! through `native-tls`, like `reqwest`'s default elsewhere in the runtime. An HTTP proxy named by `https_proxy`
//! (or `http_proxy`) is reached with `CONNECT`, bracketing an IPv6 destination as `wsclient._connect` does; the
//! loopback hosts and `no_proxy` bypass it. A proxy that refuses the tunnel is a connection failure and falls back
//! to HTTP.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::env;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine;
use futures_util::sink::SinkExt;
use futures_util::stream::{SplitSink, StreamExt};
use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Response;
use tokio_tungstenite::tungstenite::http::header::HeaderName;
use tokio_tungstenite::tungstenite::http::{HeaderValue, Request};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, client_async_tls_with_config};

use super::http::HttpStatusError;
use super::{StreamError, StreamFailure, StreamInterrupted, json_dumps, python_str, truthy};
use crate::runtime::Cancel;

/// Python's default WebSocket handshake deadline.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

trait IoStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> IoStream for T {}

type Socket = WebSocketStream<MaybeTlsStream<Box<dyn IoStream>>>;

/// The HTTP proxy `https_proxy`/`http_proxy` names, parsed as `wsclient._connect` parses it.
struct Proxy {
    host: String,
    port: u16,
    tls: bool,
    username: Option<String>,
    password: Option<String>,
}

impl Proxy {
    /// The proxy for a destination, matching `wsclient._proxy_for`: the loopback hosts and
    /// `no_proxy` bypass it, `wss` reads the secure variable first, then the plain one, and only
    /// `http(s)://` URLs are used.
    fn for_destination(scheme: &str, host: &str) -> Option<Self> {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.is_empty()
            || matches!(
                host.to_ascii_lowercase().as_str(),
                "127.0.0.1" | "localhost" | "::1"
            )
            || bypassed(host)
        {
            return None;
        }
        let name = if matches!(scheme, "wss" | "https") {
            "https_proxy"
        } else {
            "http_proxy"
        };
        let url = variable(name).or_else(|| variable("http_proxy"))?;
        Self::parse(&url)
    }

    fn parse(url: &str) -> Option<Self> {
        let (scheme, rest) = url.split_once("://")?;
        let tls = match scheme.to_ascii_lowercase().as_str() {
            "http" => false,
            "https" => true,
            _ => return None,
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let (userinfo, authority) = match authority.rsplit_once('@') {
            Some((userinfo, authority)) => (Some(userinfo), authority),
            None => (None, authority),
        };
        let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
            let (host, rest) = rest.split_once(']')?;
            let port = rest.strip_prefix(':').and_then(|port| port.parse().ok());
            (host.to_owned(), port)
        } else {
            match authority.rsplit_once(':') {
                Some((host, port))
                    if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) =>
                {
                    (host.to_owned(), port.parse().ok())
                }
                _ => (authority.to_owned(), None),
            }
        };
        if host.is_empty() {
            return None;
        }
        let (username, password) = match userinfo {
            Some(userinfo) => match userinfo.split_once(':') {
                Some((username, password)) => (Some(unquote(username)), Some(unquote(password))),
                None => (Some(unquote(userinfo)), None),
            },
            None => (None, None),
        };
        Some(Self {
            host,
            port: port.unwrap_or(if tls { 443 } else { 8080 }),
            tls,
            username,
            password,
        })
    }
}

/// An environment variable as `urllib.getproxies_environment` reads it: the lowercase name wins,
/// and an empty value is unset.
fn variable(name: &str) -> Option<String> {
    [name.to_owned(), name.to_ascii_uppercase()]
        .into_iter()
        .find_map(|name| env::var(name).ok().filter(|value| !value.is_empty()))
}

/// `urllib.proxy_bypass_environment`: a comma-separated suffix list, `*` for everything.
fn bypassed(host: &str) -> bool {
    let Some(no_proxy) = variable("no_proxy") else {
        return false;
    };
    if no_proxy.trim() == "*" {
        return true;
    }
    let host = host.to_ascii_lowercase();
    no_proxy.split(',').any(|name| {
        let name = name.trim().trim_start_matches('.').to_ascii_lowercase();
        !name.is_empty() && (host == name || host.ends_with(&format!(".{name}")))
    })
}

/// The `CONNECT` target: an IPv6 literal is bracketed so its colons cannot be read as the port.
fn connect_authority(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// `urllib.parse.unquote` for proxy credentials.
fn unquote(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            decoded.push(high * 16 + low);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn connect_error(error: impl fmt::Display) -> WsError {
    WsError::Fallback(format!("WebSocket connection failed ({error})."))
}

/// One Responses call over the WebSocket transport.
pub struct Call<'a> {
    /// The Responses endpoint as the HTTP transport would see it; `http`/`https` becomes `ws`/`wss`.
    pub url: &'a str,
    /// Request headers appended to the upgrade, such as `Authorization` and `session_id`.
    pub headers: &'a [(&'a str, &'a str)],
    /// The serialized `responses::body` map. `stream`, `background` and `type` are replaced for this transport.
    pub body: &'a Map<String, Value>,
    /// The idle deadline for the handshake and for every later frame or write, like Python's stream idle timeout.
    pub timeout: Duration,
}

/// The response of one steered chain.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// The last response's fields, with `output` replaced by the whole chain's output in order.
    pub response: Value,
    /// Accepted steer texts that became user messages, in the order they went in.
    pub steered: Vec<String>,
    /// The caller tags of `steered`, aligned by index; `None` for an untagged steer.
    pub steered_tags: Vec<Option<String>>,
    /// Responses of the chain before the last one, for the caller to account like Python's `agent.account`.
    pub earlier: Vec<Value>,
}

/// Why a WebSocket call has no reply.
#[derive(Debug)]
pub enum WsError {
    /// The upgrade answered 401, 429 or 5xx: an API answer to retry, not a transport fallback.
    Status(HttpStatusError),
    /// The upgrade was refused with another status, or the connection could not be established.
    Fallback(String),
    Cancelled,
    /// The response failed after the upgrade, or the socket ended before it finished.
    Stream(StreamError),
    /// The caller's URL or header is unusable.
    Request(String),
    /// The service sent a frame that is not the JSON object this transport reads.
    Protocol(String),
}

impl WsError {
    /// Server advice for a retry delay, when the API or handshake carried one.
    pub fn retry_after(&self) -> Option<f64> {
        match self {
            Self::Status(error) => error.retry_after,
            Self::Stream(error) => error.retry_after(),
            Self::Fallback(_) | Self::Cancelled | Self::Request(_) | Self::Protocol(_) => None,
        }
    }
}

impl From<StreamError> for WsError {
    fn from(error: StreamError) -> Self {
        Self::Stream(error)
    }
}

impl From<StreamFailure> for WsError {
    fn from(error: StreamFailure) -> Self {
        Self::Stream(error.into())
    }
}

impl From<StreamInterrupted> for WsError {
    fn from(error: StreamInterrupted) -> Self {
        Self::Stream(error.into())
    }
}

impl fmt::Display for WsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status(error) => error.fmt(formatter),
            Self::Fallback(detail) => formatter.write_str(detail),
            Self::Cancelled => formatter.write_str("the call was cancelled"),
            Self::Stream(error) => error.fmt(formatter),
            Self::Request(message) => write!(formatter, "invalid WebSocket request: {message}"),
            Self::Protocol(message) => write!(formatter, "invalid WebSocket message: {message}"),
        }
    }
}

impl std::error::Error for WsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Stream(error) => Some(error),
            Self::Status(_)
            | Self::Fallback(_)
            | Self::Cancelled
            | Self::Request(_)
            | Self::Protocol(_) => None,
        }
    }
}

/// One message handed to the running call. The tag is local to the caller and never goes on the wire.
#[derive(Debug, Clone, PartialEq)]
pub struct SteerRequest {
    pub tag: Option<String>,
    pub text: String,
}

/// The steering side of one call: a message typed while the response runs.
#[derive(Clone)]
pub struct SteerHandle {
    sender: mpsc::UnboundedSender<SteerRequest>,
    open: Arc<AtomicBool>,
}

impl SteerHandle {
    /// Hand a message to the running call. It steers the current response, or waits for the response to get an id
    /// and is sent right after it. False means the call is over and the message waits for the next call instead.
    pub fn steer(&self, text: impl Into<String>) -> bool {
        self.steer_tagged(None::<String>, text)
    }

    /// Like [`SteerHandle::steer`], with a caller tag returned by [`Reply::steered_tags`] when the call accepts it.
    pub fn steer_tagged(&self, tag: Option<impl Into<String>>, text: impl Into<String>) -> bool {
        if !self.open.load(Ordering::Acquire) {
            return false;
        }
        let request = SteerRequest {
            tag: tag.map(Into::into),
            text: text.into(),
        };
        self.sender.send(request).is_ok()
    }
}

/// A fresh steering channel. Take the [`SteerHandle`] before starting [`send`] so a message typed at once is not
/// lost; the handle becomes inert when the [`Steering`] side is dropped, which the turn does when it ends.
pub struct Steering {
    sender: mpsc::UnboundedSender<SteerRequest>,
    receiver: mpsc::UnboundedReceiver<SteerRequest>,
    open: Arc<AtomicBool>,
}

impl Steering {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::unbounded_channel();
        Self {
            sender,
            receiver,
            open: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn handle(&self) -> SteerHandle {
        SteerHandle {
            sender: self.sender.clone(),
            open: Arc::clone(&self.open),
        }
    }
}

impl Default for Steering {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Steering {
    fn drop(&mut self) {
        self.open.store(false, Ordering::Release);
    }
}

/// Whether a call goes over the WebSocket mode. Python's `Responses.steerable`: `mid_turn_steering` is `auto` by
/// default, which is only the GPT-6 family at OpenAI itself, and only for an interface someone types into.
pub fn steerable(config: &Map<String, Value>, interactive: bool, ws_off: bool) -> bool {
    let setting = config.get("mid_turn_steering");
    let off = matches!(setting, Some(Value::Bool(false)))
        || setting.and_then(Value::as_str) == Some("off");
    if off || !interactive || ws_off {
        return false;
    }
    let on =
        matches!(setting, Some(Value::Bool(true))) || setting.and_then(Value::as_str) == Some("on");
    if on {
        return true;
    }
    let host = config
        .get("api_base")
        .and_then(Value::as_str)
        .and_then(host_of);
    let slug = config
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host.as_deref() == Some("api.openai.com") && gpt_six_or_later(&slug)
}

/// The hostname `urllib.parse.urlparse(...).hostname` would report: no scheme means no hostname, the host is
/// lowercased and the port and userinfo are dropped.
fn host_of(url: &str) -> Option<String> {
    let (_, authority) = url.split_once("://")?;
    let authority = authority.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit('@').next().unwrap_or_default();
    if let Some(rest) = authority.strip_prefix('[') {
        return rest
            .split_once(']')
            .map(|(host, _)| host.to_ascii_lowercase());
    }
    let host = authority.split(':').next().unwrap_or_default();
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

fn gpt_six_or_later(slug: &str) -> bool {
    let Some(rest) = slug.strip_prefix("gpt-") else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || (digits == 1 && !matches!(rest.as_bytes()[0], b'6'..=b'9')) {
        return false;
    }
    let tail = &rest[digits..];
    tail.is_empty() || tail.starts_with('.') || tail.starts_with('-')
}

/// Open the WebSocket, through the proxy when one is configured. The stream is boxed so the direct
/// and tunneled connections produce the same [`Socket`].
async fn connect(
    request: Request<()>,
    proxy: Option<Proxy>,
) -> Result<(Socket, Response), WsError> {
    let host = request
        .uri()
        .host()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    if host.is_empty() {
        return Err(connect_error("the URL has no host"));
    }
    let port = request
        .uri()
        .port_u16()
        .unwrap_or(if request.uri().scheme_str() == Some("wss") {
            443
        } else {
            80
        });
    let stream: Box<dyn IoStream> = match proxy {
        Some(proxy) => tunnel(&proxy, &host, port).await?,
        None => Box::new(
            TcpStream::connect((host.as_str(), port))
                .await
                .map_err(|error| {
                    classify_connect(tokio_tungstenite::tungstenite::Error::Io(error))
                })?,
        ),
    };
    client_async_tls_with_config(request, stream, None, None)
        .await
        .map_err(classify_connect)
}

/// Send `CONNECT`, read its header a byte at a time so no tunneled byte is consumed, and hand the
/// stream back for the upgrade.
async fn tunnel(proxy: &Proxy, host: &str, port: u16) -> Result<Box<dyn IoStream>, WsError> {
    let tcp = TcpStream::connect((proxy.host.as_str(), proxy.port))
        .await
        .map_err(connect_error)?;
    let mut stream: Box<dyn IoStream> = if proxy.tls {
        let connector = tokio_native_tls::native_tls::TlsConnector::new().map_err(connect_error)?;
        let connector = tokio_native_tls::TlsConnector::from(connector);
        Box::new(
            connector
                .connect(&proxy.host, tcp)
                .await
                .map_err(connect_error)?,
        )
    } else {
        Box::new(tcp)
    };
    let target = connect_authority(host, port);
    let mut head = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(username) = &proxy.username {
        let credentials = format!(
            "{username}:{}",
            proxy.password.as_deref().unwrap_or_default()
        );
        head.push_str("Proxy-Authorization: Basic ");
        head.push_str(&base64::engine::general_purpose::STANDARD.encode(credentials));
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(connect_error)?;
    stream.flush().await.map_err(connect_error)?;
    let mut response = Vec::with_capacity(128);
    let mut byte = [0_u8; 1];
    while !response.ends_with(b"\r\n\r\n") {
        if response.len() >= 65_536 {
            return Err(connect_error("the proxy CONNECT response is too large"));
        }
        if stream.read(&mut byte).await.map_err(connect_error)? == 0 {
            return Err(connect_error("the proxy closed during CONNECT"));
        }
        response.push(byte[0]);
    }
    let response = String::from_utf8_lossy(&response);
    let line = response.lines().next().unwrap_or_default();
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    if status != 200 {
        return Err(connect_error(format!(
            "the proxy refused CONNECT ({status})"
        )));
    }
    Ok(stream)
}

/// One model call over a WebSocket, steerable while it runs, ported from `Responses.send_ws`.
///
/// `listener` sees every parsed event with a type other than `response.steer.*`, before this function acts on it.
/// The same `steering` channel can serve the next call of the turn: messages that arrive between calls wait in it.
pub async fn send(
    call: Call<'_>,
    steering: &mut Steering,
    mut listener: impl FnMut(&str, &Value),
    cancel: &Cancel,
) -> Result<Reply, WsError> {
    let timeout = call.timeout.max(Duration::from_millis(1));
    let handshake_timeout = timeout.min(HANDSHAKE_TIMEOUT);

    let url = ws_url(call.url);
    let request_url: &str = url.as_ref();
    let mut request = request_url
        .into_client_request()
        .map_err(|error| WsError::Request(format!("the URL is unusable: {error}")))?;
    for &(name, value) in call.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| WsError::Request(format!("a header name is unusable: {error}")))?;
        let value = HeaderValue::from_str(value)
            .map_err(|error| WsError::Request(format!("a header value is unusable: {error}")))?;
        request.headers_mut().append(name, value);
    }

    let proxy = {
        let uri = request.uri();
        Proxy::for_destination(
            uri.scheme_str().unwrap_or_default(),
            uri.host().unwrap_or_default(),
        )
    };
    let connected = tokio::select! {
        _ = cancel.cancelled() => return Err(WsError::Cancelled),
        result = tokio::time::timeout(handshake_timeout, connect(request, proxy)) => result,
    };
    let socket = match connected {
        Ok(Ok((socket, _))) => socket,
        Ok(Err(error)) => {
            if cancel.is_cancelled() {
                return Err(WsError::Cancelled);
            }
            return Err(error);
        }
        Err(_) => {
            if cancel.is_cancelled() {
                return Err(WsError::Cancelled);
            }
            return Err(WsError::Fallback(
                "WebSocket connection failed (the handshake timed out).".to_owned(),
            ));
        }
    };

    let (sink, mut stream) = socket.split();
    let (outgoing, writes) = mpsc::unbounded_channel();
    let _writer = AbortOnDrop(tokio::spawn(write_loop(
        sink,
        writes,
        timeout,
        cancel.clone(),
    )));

    let request = serde_json::to_string(&ClientRequest { body: call.body })
        .expect("a Responses body always serializes");
    if let Err(error) = deliver(&outgoing, request, cancel).await {
        return Err(match error {
            WriteError::Cancelled => WsError::Cancelled,
            WriteError::Failed(reason) => {
                WsError::Fallback(format!("WebSocket connection failed ({reason})."))
            }
        });
    }

    let mut chain = Chain {
        streaming: true,
        ..Chain::default()
    };
    loop {
        let received = tokio::select! {
            _ = cancel.cancelled() => return Err(WsError::Cancelled),
            text = steering.receiver.recv() => {
                let Some(steer) = text else {
                    continue;
                };
                if chain.current.is_none() {
                    chain.early.push_back(steer);
                } else {
                    let message = serde_json::to_string(&steer_value(&chain.current, &steer.text))
                        .expect("a JSON value always serializes");
                    match deliver(&outgoing, message, cancel).await {
                        Ok(()) => chain.pending.push_back(steer),
                        Err(WriteError::Cancelled) => return Err(WsError::Cancelled),
                        Err(WriteError::Failed(_)) => {} // not steered: it waits for the next call
                    }
                }
                continue;
            }
            result = tokio::time::timeout(timeout, stream.next()) => result,
        };
        let message = match received {
            Ok(Some(Ok(message))) => message,
            Ok(Some(Err(error))) => return Err(closed(format!("{error}"))),
            Ok(None) => return Err(closed("the connection closed")),
            Err(_) => return Err(closed("the connection timed out")),
        };
        let data = match message {
            Message::Text(text) => match serde_json::from_str::<Value>(&text) {
                Ok(data) if data.is_object() => data,
                Ok(_) => continue,
                Err(error) => {
                    return Err(WsError::Protocol(format!(
                        "the service sent a frame that is not JSON: {error}"
                    )));
                }
            },
            Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {
                continue;
            }
            Message::Close(frame) => return Err(closed(close_reason(frame))),
        };
        let kind = data.get("type").and_then(Value::as_str).unwrap_or("");
        let mut ended = false;
        if kind == "response.steer.accepted" {
            if let Some(steer) = chain.pending.pop_front() {
                chain.accepted.push(steer);
            }
        } else if kind == "response.steer.failed" {
            chain.pending.pop_front(); // rejected: it waits for the next call
        } else {
            if kind == "response.created" {
                if chain.current.is_some() {
                    // A continuation carries what was steered in before it.
                    for steer in chain.accepted.drain(..) {
                        chain.output.push(user_message(&steer.text));
                        chain.consumed.push(steer);
                    }
                }
                chain.current = data
                    .get("response")
                    .and_then(Value::as_object)
                    .and_then(|response| response.get("id"))
                    .cloned();
                chain.items.clear();
                chain.streaming = true;
            }
            listener(kind, &data);
            if kind == "response.output_item.done" {
                if let Some(item) = data.get("item").filter(|item| item.is_object()) {
                    let index = data
                        .get("output_index")
                        .and_then(python_int)
                        .unwrap_or(chain.items.len() as i64);
                    chain.items.push((index, item.clone()));
                }
            } else if kind == "response.completed" || kind == "response.incomplete" {
                let mut final_response = data
                    .get("response")
                    .filter(|response| response.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if !chain.items.is_empty() {
                    chain.items.sort_by_key(|(index, _)| *index);
                    final_response["output"] =
                        Value::Array(chain.items.drain(..).map(|(_, item)| item).collect());
                }
                if let Some(output) = final_response.get("output").and_then(Value::as_array) {
                    chain.output.extend(output.iter().cloned());
                }
                if let Some(previous) = chain.last.replace(final_response) {
                    chain.earlier.push(previous);
                }
                chain.streaming = false;
                ended = true;
            } else if kind == "response.failed" {
                let error = data
                    .get("response")
                    .and_then(Value::as_object)
                    .and_then(|response| response.get("error"))
                    .filter(|error| truthy(error) && error.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let code = error
                    .get("code")
                    .filter(|code| truthy(code))
                    .map(python_str);
                return Err(StreamFailure::new(code, json_dumps(&json!({"error": error}))).into());
            } else if kind == "error" {
                let code = data
                    .get("code")
                    .filter(|code| truthy(code))
                    .or_else(|| {
                        data.get("error")
                            .filter(|error| truthy(error))
                            .and_then(|error| error.get("code"))
                            .filter(|code| truthy(code))
                    })
                    .map(python_str);
                return Err(StreamFailure::new(code, json_dumps(&data)).into());
            }
            let early = std::mem::take(&mut chain.early);
            for steer in early {
                let message = serde_json::to_string(&steer_value(&chain.current, &steer.text))
                    .expect("a JSON value always serializes");
                match deliver(&outgoing, message, cancel).await {
                    Ok(()) => chain.pending.push_back(steer),
                    Err(WriteError::Cancelled) => return Err(WsError::Cancelled),
                    Err(WriteError::Failed(_)) => {} // not steered: it waits for the next call
                }
            }
        }
        if !chain.streaming && (ended || kind.starts_with("response.steer.")) {
            let calls = chain
                .last
                .as_ref()
                .and_then(|response| response.get("output"))
                .and_then(Value::as_array)
                .is_some_and(|output| {
                    output.iter().any(|item| {
                        item.get("type").and_then(Value::as_str) == Some("function_call")
                    })
                });
            if calls || (chain.pending.is_empty() && chain.accepted.is_empty()) {
                // What is left waits in the inbox for the next call.
                break;
            }
        }
    }
    Ok(chain.finish())
}

#[derive(Default)]
struct Chain {
    output: Vec<Value>,
    consumed: Vec<SteerRequest>,
    items: Vec<(i64, Value)>,
    last: Option<Value>,
    earlier: Vec<Value>,
    current: Option<Value>,
    pending: VecDeque<SteerRequest>,
    accepted: Vec<SteerRequest>,
    early: VecDeque<SteerRequest>,
    streaming: bool,
}

impl Chain {
    fn finish(self) -> Reply {
        let Self {
            output,
            consumed,
            mut last,
            earlier,
            ..
        } = self;
        let mut response = last.take().unwrap_or_else(|| json!({}));
        response["output"] = Value::Array(output);
        let (steered, steered_tags) = consumed
            .into_iter()
            .map(|steer| (steer.text, steer.tag))
            .unzip();
        Reply {
            response,
            steered,
            steered_tags,
            earlier,
        }
    }
}

/// The request body for this transport: the HTTP body without its stream flags, as `response.create`.
struct ClientRequest<'a> {
    body: &'a Map<String, Value>,
}

impl Serialize for ClientRequest<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.body.len() + 1))?;
        for (key, value) in self.body {
            if !matches!(key.as_str(), "stream" | "background" | "type") {
                map.serialize_entry(key, value)?;
            }
        }
        map.serialize_entry("type", "response.create")?;
        map.end()
    }
}

fn ws_url(url: &str) -> Cow<'_, str> {
    match url.strip_prefix("http") {
        Some(rest) => Cow::Owned(format!("ws{rest}")),
        None => Cow::Borrowed(url),
    }
}

fn steer_value(current: &Option<Value>, text: &str) -> Value {
    json!({
        "type": "response.steer",
        "previous_response_id": current,
        "input": text,
    })
}

fn user_message(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "user",
        "content": [{"type": "input_text", "text": text}],
    })
}

fn classify_connect(error: tokio_tungstenite::tungstenite::Error) -> WsError {
    match error {
        tokio_tungstenite::tungstenite::Error::Http(response) => classify_handshake(*response),
        other => WsError::Fallback(format!("WebSocket connection failed ({other}).")),
    }
}

fn classify_handshake(
    response: tokio_tungstenite::tungstenite::http::Response<Option<Vec<u8>>>,
) -> WsError {
    let status = response.status().as_u16();
    if status == 401 || status == 429 || status >= 500 {
        return WsError::Status(HttpStatusError {
            status,
            body: response
                .body()
                .as_deref()
                .map(|body| String::from_utf8_lossy(body).into_owned())
                .unwrap_or_default(),
            retry_after: super::http::retry_after(response.headers()),
        });
    }
    WsError::Fallback(format!("WebSocket mode refused (HTTP {status})."))
}

fn closed(reason: impl fmt::Display) -> WsError {
    StreamInterrupted::new(format!(
        "the WebSocket closed before the response finished ({reason})"
    ))
    .into()
}

fn close_reason(frame: Option<tokio_tungstenite::tungstenite::protocol::CloseFrame>) -> String {
    match frame {
        Some(frame) => format!(
            "closed by the server ({}) {}",
            u16::from(frame.code),
            frame.reason
        ),
        None => "closed by the server (0)".to_owned(),
    }
}

/// Python's `int()` for the values a service can carry; `None` when the value has no numeric reading.
fn python_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|number| number.trunc() as i64)),
        Value::String(text) => text.trim().parse().ok(),
        Value::Bool(flag) => Some(i64::from(*flag)),
        _ => None,
    }
}

enum WriteError {
    Cancelled,
    Failed(String),
}

struct Outgoing {
    text: String,
    ack: oneshot::Sender<Result<(), String>>,
}

/// Writes go through one task, so a steer never has to borrow the socket the read loop is waiting on.
async fn write_loop(
    mut sink: SplitSink<Socket, Message>,
    mut outgoing: mpsc::UnboundedReceiver<Outgoing>,
    timeout: Duration,
    cancel: Cancel,
) {
    loop {
        let item = tokio::select! {
            _ = cancel.cancelled() => break,
            item = outgoing.recv() => item,
        };
        let Some(Outgoing { text, ack }) = item else {
            break;
        };
        let sent = tokio::select! {
            _ = cancel.cancelled() => break,
            sent = tokio::time::timeout(timeout, sink.send(Message::Text(text.into()))) => sent,
        };
        let result = match sent {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("the write timed out".to_owned()),
        };
        let failed = result.is_err();
        let _ = ack.send(result);
        if failed {
            break;
        }
    }
}

async fn deliver(
    outgoing: &mpsc::UnboundedSender<Outgoing>,
    text: String,
    cancel: &Cancel,
) -> Result<(), WriteError> {
    let (ack, received) = oneshot::channel();
    if outgoing.send(Outgoing { text, ack }).is_err() {
        return Err(WriteError::Failed("the writer stopped".to_owned()));
    }
    let ack = tokio::select! {
        _ = cancel.cancelled() => return Err(WriteError::Cancelled),
        ack = received => ack,
    };
    match ack {
        Ok(Ok(())) => Ok(()),
        Ok(Err(reason)) => Err(WriteError::Failed(reason)),
        Err(_) => Err(WriteError::Failed("the writer stopped".to_owned())),
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::{Proxy, connect, connect_authority, steerable, ws_url};
    use serde_json::{Map, Value, json};
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    #[test]
    fn the_http_scheme_becomes_the_websocket_scheme() {
        assert_eq!(
            &*ws_url("https://api.openai.com/v1/responses"),
            "wss://api.openai.com/v1/responses"
        );
        assert_eq!(
            &*ws_url("http://127.0.0.1:1/responses"),
            "ws://127.0.0.1:1/responses"
        );
        assert_eq!(
            &*ws_url("ws://127.0.0.1/responses"),
            "ws://127.0.0.1/responses"
        );
    }

    fn config(model: &str, api_base: &str, steering: Option<Value>) -> Map<String, Value> {
        let mut config = json!({"model": model, "api_base": api_base})
            .as_object()
            .expect("object")
            .clone();
        if let Some(steering) = steering {
            config.insert("mid_turn_steering".to_owned(), steering);
        }
        config
    }

    #[test]
    fn auto_steering_is_the_gpt_six_family_at_openai_and_an_interface() {
        let openai = config("gpt-6.1-sol", "https://api.openai.com/v1", None);
        assert!(!steerable(&openai, false, false));
        assert!(steerable(&openai, true, false));
        assert!(!steerable(&openai, true, true));
        assert!(steerable(
            &config("openai/gpt-6.1-sol", "https://API.OpenAI.com:443/v1", None),
            true,
            false
        ));
        assert!(!steerable(
            &config("gpt-5.6", "https://api.openai.com/v1", None),
            true,
            false
        ));
        assert!(!steerable(
            &config("gpt-6.1-sol", "http://localhost:4000/v1", None),
            true,
            false
        ));
        assert!(!steerable(
            &config(
                "gpt-6.1-sol",
                "https://api.openai.com/v1",
                Some(json!("off"))
            ),
            true,
            false
        ));
        assert!(!steerable(
            &config(
                "gpt-6.1-sol",
                "https://api.openai.com/v1",
                Some(json!(false))
            ),
            true,
            false
        ));
    }

    #[test]
    fn an_explicit_setting_decides_without_the_auto_route() {
        let gateway = config("gpt-6.1-sol", "http://localhost:4000/v1", Some(json!(true)));
        assert!(steerable(&gateway, true, false));
        assert!(!steerable(&gateway, false, false));
        assert!(!steerable(&gateway, true, true));
        assert!(steerable(
            &config("gpt-5.6", "https://api.openai.com/v1", Some(json!("on"))),
            true,
            false
        ));
    }

    #[test]
    fn a_connect_target_brackets_an_ipv6_literal() {
        assert_eq!(connect_authority("2001:db8::1", 443), "[2001:db8::1]:443");
        assert_eq!(
            connect_authority("api.example.test", 443),
            "api.example.test:443"
        );
    }

    #[test]
    fn a_proxy_url_carries_its_tls_port_and_decoded_credentials() {
        let proxy = Proxy::parse("https://user%40name:p%3Ass@[2001:db8::2]:8443").expect("proxy");
        assert_eq!(proxy.host, "2001:db8::2");
        assert_eq!(proxy.port, 8443);
        assert!(proxy.tls);
        assert_eq!(proxy.username.as_deref(), Some("user@name"));
        assert_eq!(proxy.password.as_deref(), Some("p:ss"));

        let proxy = Proxy::parse("http://proxy.example.test").expect("proxy");
        assert_eq!(proxy.port, 8080);
        assert!(!proxy.tls);
        assert!(Proxy::parse("socks5://proxy.example.test").is_none());
    }

    #[tokio::test]
    async fn a_proxy_tunnel_brackets_an_ipv6_destination() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_hdr_async;
        use tokio_tungstenite::tungstenite::http::Request;

        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind proxy");
        let address = listener.local_addr().expect("proxy address");
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept proxy client");
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).await.expect("read CONNECT");
                head.push(byte[0]);
            }
            stream
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .await
                .expect("answer CONNECT");
            let _socket = accept_hdr_async(stream, |_: &Request<()>, response| Ok(response))
                .await
                .expect("upgrade through the tunnel");
            String::from_utf8(head).expect("CONNECT is ASCII")
        });

        let request = "ws://[2001:db8::1]:443/responses"
            .into_client_request()
            .expect("request");
        let proxy = Proxy {
            host: "127.0.0.1".to_owned(),
            port: address.port(),
            tls: false,
            username: None,
            password: None,
        };
        let (socket, _) =
            tokio::time::timeout(Duration::from_secs(5), connect(request, Some(proxy)))
                .await
                .expect("connect finished")
                .expect("tunneled upgrade");
        let head = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("proxy fixture finished")
            .expect("proxy fixture did not panic");
        let lines: Vec<&str> = head.lines().collect();
        assert_eq!(lines[0], "CONNECT [2001:db8::1]:443 HTTP/1.1");
        assert_eq!(lines[1], "Host: [2001:db8::1]:443");
        drop(socket);
    }
}
