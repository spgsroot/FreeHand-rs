//! The HTTP transport: a server at a URL, one POST per message, answered as JSON or as an event
//! stream.
//!
//! Port of `Http` in `freehand/mcp.py`. Each send posts one JSON-RPC message and queues every
//! JSON-RPC object the answer holds, in the order it arrived: a JSON body is one message or an
//! array of them, and an event stream contributes one message per `data` block. `Accept` offers
//! both forms. A session id in `Mcp-Session-Id` is repeated on later requests until the server
//! sends another; the protocol version from the `initialize` reply is repeated in
//! `MCP-Protocol-Version`. The spec's `headers` are expanded from the environment and replace the
//! defaults, except that the session and protocol values are inserted last.
//!
//! The request timeout bounds one POST and every read of its body, like Python's
//! `urlopen(timeout=...)`; [`Transport::receive`] only drains what the last answer queued.

use std::collections::VecDeque;
use std::io::{BufReader, Read};
use std::time::Duration;

use reqwest::blocking::{Client as Agent, Response};
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use reqwest::{Url, redirect};
use serde_json::{Map, Value};

use crate::runtime::sse::SseEvents;

use super::{Error, PROTOCOL, Transport, expand, text, truthy};

/// A server at a URL spoken to with one POST per message.
pub struct Http {
    url: String,
    headers: HeaderMap,
    session: Option<String>,
    version: Option<String>,
    inbox: VecDeque<Value>,
    initialize: Option<u64>,
    timeout: Duration,
    client: Agent,
}

impl Http {
    /// The server *spec* names, with *timeout* bounding one exchange. Like the Python
    /// constructor, this contacts nothing; the first send does.
    pub fn new(spec: &Map<String, Value>, timeout: Duration) -> Result<Self, Error> {
        let url = spec.get("url").map(text).unwrap_or_default();
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        headers.insert(
            USER_AGENT,
            HeaderValue::from_str(&format!("freehand/{}", env!("CARGO_PKG_VERSION")))
                .expect("the user agent is ASCII"),
        );
        if let Some(configured) = spec.get("headers").and_then(Value::as_object) {
            for (name, value) in configured {
                let name = HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| Error::new(format!("invalid header name `{name}`")))?;
                let mut value = HeaderValue::from_str(&expand(value))
                    .map_err(|_| Error::new(format!("invalid header value for `{name}`")))?;
                value.set_sensitive(true);
                headers.insert(name, value);
            }
        }
        let client = Agent::builder()
            .redirect(redirect::Policy::custom(|attempt| {
                // Configured headers can carry credentials under any name.
                if attempt.previous().len() >= 10 {
                    attempt.error("too many MCP redirects")
                } else if attempt
                    .previous()
                    .first()
                    .is_some_and(|url| url.origin() != attempt.url().origin())
                {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
            .build()
            .map_err(|error| Error::new(format!("could not prepare the HTTP client ({error})")))?;
        Ok(Self {
            url,
            headers,
            session: None,
            version: None,
            inbox: VecDeque::new(),
            initialize: None,
            timeout,
            client,
        })
    }

    /// Post one message and queue its answer. An HTTP error status, an unreachable server or a
    /// read that fails is reported in words; an answer that is not JSON is simply not a message.
    pub fn send(&mut self, message: &Value) -> Result<(), Error> {
        if message.get("method").and_then(Value::as_str) == Some("initialize") {
            self.initialize = message.get("id").and_then(Value::as_u64);
        }
        let mut headers = self.headers.clone();
        if let Some(session) = self.session.as_deref() {
            insert(&mut headers, "mcp-session-id", session)?;
        }
        if let Some(version) = self.version.as_deref() {
            insert(&mut headers, "mcp-protocol-version", version)?;
        }
        let body = serde_json::to_vec(message).expect("a JSON value always serializes");
        let response = self
            .client
            .post(&self.url)
            .headers(headers)
            .timeout(self.timeout)
            .body(body)
            .send()
            .map_err(|error| unreachable(&self.url, error.without_url()))?;
        let wanted = message
            .get("method")
            .and_then(|_| message.get("id"))
            .filter(|id| !id.is_null());
        self.absorb(response, wanted)
    }

    /// The next queued message. Unlike [`Stdio::receive`](super::stdio::Stdio), the answer already
    /// arrived with the send, so an empty inbox is an error at once.
    pub fn receive(&mut self, _timeout: Duration) -> Result<Value, Error> {
        let Some(message) = self.inbox.pop_front() else {
            return Err(Error::new(
                "the server's answer did not hold the reply that was asked for",
            ));
        };
        if let Some(wanted) = self.initialize {
            let answered = message.get("method").is_none()
                && message.get("id").and_then(Value::as_u64) == Some(wanted);
            if answered {
                self.initialize = None;
                if !truthy(message.get("error")) {
                    let protocol = message
                        .get("result")
                        .and_then(Value::as_object)
                        .and_then(|result| result.get("protocolVersion"))
                        .filter(|value| truthy(Some(value)));
                    self.version = Some(protocol.map_or_else(|| PROTOCOL.to_owned(), text));
                }
            }
        }
        Ok(message)
    }

    /// The transport keeps nothing open between messages.
    pub fn close(&mut self) {}

    fn absorb(&mut self, mut response: Response, wanted: Option<&Value>) -> Result<(), Error> {
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let mut body = Vec::new();
            response
                .take(4096)
                .read_to_end(&mut body)
                .map_err(|error| unreachable(&self.url, error.kind()))?;
            let mut detail = String::from_utf8_lossy(&body);
            let secrets = self
                .headers
                .values()
                .filter(|value| value.is_sensitive())
                .filter_map(|value| value.to_str().ok())
                .chain(self.session.as_deref());
            for secret in secrets {
                let secret = secret
                    .strip_prefix("Bearer ")
                    .or_else(|| secret.strip_prefix("Basic "))
                    .unwrap_or(secret);
                if !secret.is_empty() && detail.contains(secret) {
                    detail = detail.replace(secret, "[redacted]").into();
                }
            }
            let detail: String = detail.trim().chars().take(500).collect();
            let detail = detail.trim_end();
            return Err(Error::new(if detail.is_empty() {
                format!("the server answered HTTP {status}")
            } else {
                format!("the server answered HTTP {status}: {detail}")
            }));
        }
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .filter(|session| !session.is_empty())
        {
            self.session = Some(session.to_owned());
        }
        let kind = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        if kind == "text/event-stream" {
            for event in SseEvents::new(BufReader::new(response)) {
                let event = event.map_err(|error| unreachable(&self.url, error))?;
                self.take(&event.data);
                // The matching reply completes the exchange; a stream that stays open past it
                // must not hold the caller.
                if wanted.is_some_and(|wanted| self.replied(wanted)) {
                    return Ok(());
                }
            }
        } else {
            let body = read_body(&mut response, &self.url)?;
            if body.iter().any(|byte| !is_blank(*byte)) {
                self.take(&String::from_utf8_lossy(&body));
            }
        }
        Ok(())
    }

    /// Queue the messages one body holds. Python keeps dicts only, whether the root is one object
    /// or an array.
    fn take(&mut self, payload: &str) {
        match serde_json::from_str::<Value>(payload) {
            Ok(Value::Array(messages)) => {
                self.inbox
                    .extend(messages.into_iter().filter(Value::is_object));
            }
            Ok(message @ Value::Object(_)) => self.inbox.push_back(message),
            Ok(_) | Err(_) => {}
        }
    }

    /// Whether *wanted* already has a terminal reply, which no later event can change.
    fn replied(&self, wanted: &Value) -> bool {
        self.inbox.iter().any(|message| {
            message.get("id") == Some(wanted)
                && message.get("method").is_none()
                && (message.get("result").is_some() || message.get("error").is_some())
        })
    }
}

impl Transport for Http {
    fn send(&mut self, message: &Value) -> Result<(), Error> {
        Http::send(self, message)
    }

    fn receive(&mut self, timeout: Duration) -> Result<Value, Error> {
        Http::receive(self, timeout)
    }

    fn close(&mut self) {
        Http::close(self);
    }
}

fn insert(headers: &mut HeaderMap, name: &'static str, value: &str) -> Result<(), Error> {
    let value = HeaderValue::from_str(value)
        .map_err(|_| Error::new(format!("invalid value for header `{name}`")))?;
    headers.insert(HeaderName::from_static(name), value);
    Ok(())
}

fn read_body(response: &mut Response, url: &str) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    response
        .read_to_end(&mut body)
        .map_err(|error| unreachable(url, error))?;
    Ok(body)
}

fn unreachable(url: &str, error: impl std::fmt::Display) -> Error {
    let origin = Url::parse(url).ok().map_or_else(
        || "the MCP endpoint".to_owned(),
        |url| url.origin().ascii_serialization(),
    );
    Error::new(format!("could not reach {origin} ({error})"))
}

/// Python's `bytes.strip()`: ASCII whitespace, vertical tab included, and JSON parsing would
/// ignore it anyway — this only decides whether an empty body is worth parsing.
fn is_blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}
