//! One native turn over an on-disk session profile, ported from `Agent.run_turn` in
//! `freehand/runtime/agent.py`.
//!
//! The turn loads the legacy `config.json`, renders `prompt.md` through [`prompt::load`], resumes
//! `transcript.json`, and repeats: serialize the request for the configured provider
//! (`openai-responses`, `openai-chat` or `anthropic`), POST it through the cancellable [`HttpClient`] with that
//! provider's path, headers and JSON/SSE decoder, digest ordinary text/function-call/reasoning output, run each call
//! in order, pair every call with the provider's native tool result, persist the transcript, and stop when a response
//! carries no tool call. Model attempts own the original request, stream, connection and empty-reply budgets, with
//! cancellable backoff and the service's Retry-After advice. An enabled compaction policy may roll
//! old whole tool groups into the original summary prompt before a call; the live transcript changes
//! only after a complete, non-refused summary, and any failure or cancellation keeps it untouched.
//!
//! The Copilot provider is handed to its official runtime adapter; provider fallback, WebSocket steering, OAuth
//! token refresh and the CLI stay in their own lanes. This module only keeps the transport and loop errors visible.

use std::fmt;
use std::fs::DirBuilder;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use super::Cancel;
use super::auth;
use super::bash::{self, Bash};
use super::calltrace::{self, Trace};
use super::compaction;
use super::config;
use super::prompt;
use super::providers::http::{HttpClient, HttpError, Post};
use super::providers::responses::{self, Context};
use super::providers::{
    anthropic, anthropic_stream, chat, chat_stream, copilot, responses_stream, responses_ws,
};
use super::user_hooks::UserHooks;
use crate::storage::transcript::{self, Item};
use crate::storage::write_private;

/// The Responses wording for an attached image in the harness prompt.
const IMAGE_PART: &str = "an input_image part";
const DEFAULT_IDLE_TIMEOUT_MS: f64 = 300_000.0;
const RETRY_DELAY_S: f64 = 0.2;
const CONNECTION_RETRY_DELAY_S: f64 = 5.0;
const LOCAL_REFUSED_TRIES: u32 = 3;
const EMPTY_REPLY_LIMIT: u32 = 3;

/// Error codes that retrying cannot fix (sign-in recovery, API quota exhaustion, bad requests).
const NON_RETRYABLE_CODES: [&str; 18] = [
    "subscription_sharing_usage_limit_exceeded",
    "subscription_sharing_user_not_eligible",
    "subscription_sharing_unsupported_capability",
    "subscription_sharing_route_not_supported",
    "subscription_sharing_invalid_user",
    "chatpass_v2_scope_not_authorized",
    "chatpass_v2_invalid_authorization_context",
    "insufficient_quota",
    "quota_exceeded",
    "usage_limit_reached",
    "billing_hard_limit_reached",
    "invalid_api_key",
    "authentication_error",
    "permission_error",
    "invalid_request_error",
    "context_length_exceeded",
    "model_not_found",
    "content_policy_violation",
];

/// The API a session's config selects; the transcript is native to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Provider {
    Responses,
    Chat,
    Anthropic,
    Copilot,
}

impl Provider {
    pub(crate) fn from_config(config: &Map<String, Value>) -> Result<Self, Error> {
        let name = config
            .get("provider")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(config::RESPONSES);
        match name {
            config::RESPONSES => Ok(Self::Responses),
            config::CHAT => Ok(Self::Chat),
            config::ANTHROPIC => Ok(Self::Anthropic),
            config::COPILOT => Ok(Self::Copilot),
            other => Err(Error::Provider(format!(
                "the native turn loop does not support provider {other}"
            ))),
        }
    }

    fn image_part(self) -> &'static str {
        match self {
            Self::Responses => IMAGE_PART,
            Self::Chat | Self::Copilot => chat::IMAGE_PART,
            Self::Anthropic => anthropic::IMAGE_PART,
        }
    }

    /// The first user message a staged task starts from, in this API's transcript shape.
    pub(crate) fn user_text(self, text: &str) -> Item {
        let parts = [json!({"type": "input_text", "text": text})];
        match self {
            Self::Responses => {
                let mut item = Item::new();
                item.insert("type".to_owned(), json!("message"));
                item.insert("role".to_owned(), json!("user"));
                item.insert("content".to_owned(), Value::Array(parts.to_vec()));
                item
            }
            Self::Chat | Self::Copilot => chat::user(&parts),
            Self::Anthropic => anthropic::user(&parts),
        }
    }

    fn url(self, api_base: &str) -> String {
        match self {
            Self::Responses => format!("{}/responses", api_base.trim_end_matches('/')),
            Self::Chat => chat::url(api_base),
            Self::Anthropic => anthropic::url(api_base),
            Self::Copilot => String::new(),
        }
    }

    fn headers(
        self,
        config: &Map<String, Value>,
        api_key: Option<&str>,
        session_id: &str,
    ) -> Result<Vec<(&'static str, String)>, Error> {
        let api_key = api_key.filter(|key| !key.is_empty());
        match self {
            Self::Responses => {
                let mut headers = vec![("Content-Type", "application/json".to_owned())];
                if let Some(key) = api_key {
                    headers.push(("Authorization", format!("Bearer {key}")));
                }
                Ok(headers)
            }
            Self::Chat => chat::headers(
                config.get("api_base").and_then(Value::as_str).unwrap_or(""),
                api_key,
                session_id,
            )
            .map_err(Error::Request),
            Self::Anthropic => {
                let token = api_key.ok_or_else(|| {
                    Error::Provider("anthropic needs a resolved API key".to_owned())
                })?;
                Ok(anthropic::headers(token)
                    .iter()
                    .map(|(name, value)| (*name, (*value).to_owned()))
                    .collect())
            }
            Self::Copilot => Ok(Vec::new()),
        }
    }

    fn request<'a>(
        self,
        config: &'a Map<String, Value>,
        context: Context<'a>,
        request_ends: &[usize],
        chatgpt: bool,
    ) -> Result<Prepared<'a>, Error> {
        match self {
            Self::Responses => responses::body(config, context, chatgpt)
                .map(Prepared::Responses)
                .map_err(Error::Request),
            Self::Chat => chat::body(config, &context, false)
                .map(Prepared::Chat)
                .map_err(Error::Request),
            Self::Anthropic => anthropic::body(config, context, request_ends)
                .map(Prepared::Anthropic)
                .map_err(Error::Request),
            Self::Copilot => Err(Error::Provider(
                "Copilot does not build an HTTP request".to_owned(),
            )),
        }
    }

    fn digest(self, response: &Value, keep_reasoning: bool) -> TurnDigest {
        let turn_call = |call_id: Value, name: Option<String>, arguments: String| TurnCall {
            call_id,
            name,
            arguments,
            invalid: None,
        };
        match self {
            Self::Responses => {
                let digest = digest(response, keep_reasoning);
                TurnDigest {
                    items: digest.items,
                    calls: digest
                        .calls
                        .into_iter()
                        .map(|call| turn_call(call.call_id, call.name, call.arguments))
                        .collect(),
                    reply: digest.reply,
                }
            }
            Self::Chat | Self::Copilot => {
                let digest = chat::digest(response, keep_reasoning);
                TurnDigest {
                    items: digest.items,
                    calls: digest
                        .calls
                        .into_iter()
                        .map(|call| turn_call(call.call_id, call.name, call.arguments))
                        .collect(),
                    reply: digest.reply,
                }
            }
            Self::Anthropic => {
                let (items, calls, reply) = anthropic_stream::digest(response, keep_reasoning);
                TurnDigest {
                    items,
                    calls: calls
                        .into_iter()
                        .map(|call| TurnCall {
                            call_id: call.get("call_id").cloned().unwrap_or(Value::Null),
                            name: call.get("name").and_then(Value::as_str).map(str::to_owned),
                            arguments: call
                                .get("arguments")
                                .and_then(Value::as_str)
                                .unwrap_or("{}")
                                .to_owned(),
                            invalid: call
                                .get("invalid")
                                .and_then(Value::as_str)
                                .filter(|message| !message.is_empty())
                                .map(str::to_owned),
                        })
                        .collect(),
                    reply,
                }
            }
        }
    }

    fn tool_result(self, call_id: &Value, output: String) -> Item {
        match self {
            Self::Responses => {
                let mut item = Item::new();
                item.insert("type".to_owned(), json!("function_call_output"));
                item.insert("call_id".to_owned(), call_id.clone());
                item.insert("output".to_owned(), Value::String(output));
                item
            }
            Self::Chat | Self::Copilot => chat::tool_result(call_id, &output),
            Self::Anthropic => anthropic::tool_result(call_id, &output),
        }
    }
}

/// Send one prepared body and normalize the reply to the response object the loop digests.
async fn post(
    client: &HttpClient,
    wire: &Prepared<'_>,
    url: &str,
    headers: &[(&str, &str)],
    cancel: &Cancel,
    timeout: Duration,
) -> Result<Value, HttpError> {
    match wire {
        Prepared::Responses(request) => {
            client
                .post(
                    Post {
                        url,
                        headers,
                        body: request,
                        stream: request.stream,
                        timeout,
                    },
                    cancel,
                    complete,
                    |reader| responses_stream::read_stream(reader, |_, _| {}),
                )
                .await
        }
        Prepared::Chat(body) => {
            let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(true);
            let response = client
                .post(
                    Post {
                        url,
                        headers,
                        body,
                        stream,
                        timeout,
                    },
                    cancel,
                    chat::complete,
                    |reader| chat_stream::read_stream(reader, |_, _| {}),
                )
                .await?;
            Ok(if response.get("output").is_some() {
                response
            } else {
                chat::from_json(&response)
            })
        }
        Prepared::Anthropic(request) => {
            let response = client
                .post(
                    Post {
                        url,
                        headers,
                        body: request,
                        stream: request.stream,
                        timeout,
                    },
                    cancel,
                    anthropic_complete,
                    |reader| anthropic_stream::read_stream(reader, |_, _| {}),
                )
                .await?;
            Ok(if response.get("output").is_some() {
                response
            } else {
                anthropic_stream::from_json(&response)
            })
        }
    }
}

/// A non-streamed Messages body is finished only with a stop reason, like the SDK's final message.
fn anthropic_complete(data: &Value) -> bool {
    data.get("content").is_some_and(Value::is_array) && data.get("stop_reason").is_some_and(truthy)
}

/// The token counts the Responses API reports for one call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
}

impl Usage {
    fn add(&mut self, other: Self) {
        self.input_tokens += other.input_tokens;
        self.cached_tokens += other.cached_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.output_tokens += other.output_tokens;
        self.reasoning_tokens += other.reasoning_tokens;
    }
}

/// A tool call as the response carried it.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// The wire value: a string for a normal call, `null` when the service sent none.
    pub call_id: Value,
    pub name: Option<String>,
    /// JSON text; `"{}"` when the service sent no usable argument text.
    pub arguments: String,
}

/// The transcript items, tool calls and reply text of one Responses response, in output order.
#[derive(Debug, Clone, PartialEq)]
pub struct Digest {
    pub items: Vec<Item>,
    pub calls: Vec<Call>,
    pub reply: String,
}

/// One tool call after a provider's digest, including a provider rule that forbids running it.
struct TurnCall {
    call_id: Value,
    name: Option<String>,
    arguments: String,
    invalid: Option<String>,
}

struct TurnDigest {
    items: Vec<Item>,
    calls: Vec<TurnCall>,
    reply: String,
}

/// One encoded request body, kept typed so the transport serializes it straight from its fields.
enum Prepared<'a> {
    Responses(responses::Request<'a>),
    Chat(Value),
    Anthropic(anthropic::Request<'a>),
}

/// Digest ordinary Responses output the way the Python runtime does. Unsigned reasoning stays out of the digest; the
/// request serializer separately keeps it out of the wire body while the editable transcript may retain it.
pub fn digest(response: &Value, keep_reasoning: bool) -> Digest {
    let mut items = Vec::new();
    let mut calls = Vec::new();
    let mut reply = String::new();
    let output = response
        .get("output")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for item in output {
        match item.get("type").and_then(Value::as_str) {
            Some("reasoning") => {
                if keep_reasoning && item.get("encrypted_content").is_some_and(truthy) {
                    items.push(select(
                        item,
                        &["type", "id", "summary", "encrypted_content", "content"],
                    ));
                }
            }
            Some("message") if item.get("role").and_then(Value::as_str) == Some("user") => {
                if let Some(fields) = item.as_object() {
                    items.push(fields.clone());
                }
            }
            Some("message") => {
                let mut kept = Item::new();
                kept.insert("type".to_owned(), json!("message"));
                kept.insert(
                    "role".to_owned(),
                    item.get("role")
                        .cloned()
                        .unwrap_or_else(|| json!("assistant")),
                );
                kept.insert(
                    "id".to_owned(),
                    item.get("id").cloned().unwrap_or(Value::Null),
                );
                kept.insert(
                    "content".to_owned(),
                    item.get("content").cloned().unwrap_or_else(|| json!([])),
                );
                reply.push_str(&text_of(item.get("content")));
                items.push(kept);
            }
            Some("function_call") => {
                items.push(select(
                    item,
                    &["type", "id", "call_id", "name", "arguments"],
                ));
                calls.push(Call {
                    call_id: item.get("call_id").cloned().unwrap_or(Value::Null),
                    name: item.get("name").and_then(Value::as_str).map(str::to_owned),
                    arguments: call_arguments(item.get("arguments")),
                });
            }
            _ => {
                if let Some(fields) = item.as_object() {
                    items.push(fields.clone());
                }
            }
        }
    }
    Digest {
        items,
        calls,
        reply,
    }
}

fn select(item: &Value, keys: &[&str]) -> Item {
    let mut kept = Item::new();
    for key in keys {
        if let Some(value) = item.get(key) {
            kept.insert((*key).to_owned(), value.clone());
        }
    }
    kept
}

fn call_arguments(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(value) if truthy(value) => {
            serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned())
        }
        _ => "{}".to_owned(),
    }
}

fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| {
                let kind = part.get("type").and_then(Value::as_str)?;
                matches!(kind, "text" | "output_text")
                    .then(|| part.get("text").and_then(Value::as_str))
                    .flatten()
            })
            .collect(),
        _ => String::new(),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Refusal {
    category: Option<String>,
}

impl Refusal {
    fn message(&self) -> String {
        let mut message = "the model's safety classifier declined this turn".to_owned();
        if let Some(category) = &self.category {
            message.push_str(&format!(" ({category})"));
        }
        message.push_str("; nothing from that response was kept or run");
        message
    }
}

/// A refusal is either an explicit top-level `refusal` or a message part of type `refusal`.
fn refusal(response: &Value) -> Option<Refusal> {
    if let Some(details) = response.get("refusal").filter(|value| !value.is_null()) {
        return Some(Refusal {
            category: details
                .as_object()
                .and_then(|details| details.get("category"))
                .and_then(Value::as_str)
                .map(str::to_owned),
        });
    }
    let refused = response
        .get("output")
        .and_then(Value::as_array)
        .is_some_and(|output| output.iter().any(message_refusal));
    refused.then_some(Refusal { category: None })
}

fn message_refusal(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("message")
        && item
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part.get("type").and_then(Value::as_str) == Some("refusal"))
            })
}

/// What one turn ended as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A completed response without tool calls: `reply` is its text.
    Done { reply: String },
    /// A safety classifier refused the response; nothing from it was kept or run.
    Refused {
        message: String,
        category: Option<String>,
    },
    /// The turn's [`Cancel`] was signalled before the turn finished.
    Cancelled,
    /// The configured per-run model call limit was reached.
    StoppedMaxTurns { limit: i64 },
}

/// Which retry budget a backoff spends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryLayer {
    Request,
    Stream,
    Connection,
    Empty,
}

impl RetryLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Stream => "stream",
            Self::Connection => "connection",
            Self::Empty => "empty",
        }
    }
}

/// Why the context was compacted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionReason {
    Threshold,
    Overflow,
}

impl CompactionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Threshold => "threshold",
            Self::Overflow => "overflow",
        }
    }
}

/// The distinct compaction observations the Python agent journalled.
#[derive(Debug, Clone, PartialEq)]
pub enum CompactionEvent {
    Start {
        tokens_before: u64,
        reason: CompactionReason,
    },
    /// One isolated summary model call; accounted like a regular call but marked compaction.
    Usage {
        usage: Usage,
        latency: Duration,
    },
    Done {
        tokens_before: u64,
        estimated_tokens_after: u64,
        old_items: usize,
        new_items: usize,
        archive: String,
        reason: CompactionReason,
    },
    Failed {
        error: String,
    },
}

impl CompactionEvent {
    /// An observer event besides the summary request's usage accounting.
    pub fn fields(&self) -> Option<(&'static str, Value)> {
        Some(match self {
            Self::Start {
                tokens_before,
                reason,
            } => (
                "compaction_start",
                json!({
                    "tokens_before": tokens_before, "reason": reason.as_str(),
                }),
            ),
            Self::Done {
                tokens_before,
                estimated_tokens_after,
                old_items,
                new_items,
                archive,
                reason,
            } => (
                "compaction",
                json!({"tokens_before": tokens_before, "estimated_tokens_after": estimated_tokens_after,
                    "old_items": old_items, "new_items": new_items, "archive": archive, "reason": reason.as_str()}),
            ),
            Self::Failed { error } => ("compaction_failed", json!({"error": error})),
            Self::Usage { .. } => return None,
        })
    }

    pub fn note(&self) -> Option<String> {
        Some(match self {
            Self::Done {
                tokens_before,
                estimated_tokens_after,
                ..
            } => format!(
                "Context compacted: {tokens_before} → ~{estimated_tokens_after} tokens; original transcript archived"
            ),
            Self::Failed { error } => format!("Context compaction skipped: {error}"),
            _ => return None,
        })
    }
}

/// What a caller can observe while the turn runs, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    ModelCall {
        turn: u64,
    },
    Usage {
        turn: u64,
        usage: Usage,
        latency: Duration,
    },
    /// A backoff before another model attempt; mirrors the Python observer's `retry` event.
    Retry {
        reason: String,
        status: Option<u16>,
        wait: Duration,
        /// One-based retry number within `layer`.
        attempt: u32,
        /// The service detail, at most 2000 characters.
        detail: String,
        layer: RetryLayer,
        /// `None` for an unbounded connection wait.
        max_retries: Option<u32>,
        /// Unix seconds when the wait should end.
        retry_at: f64,
        waiting_for_network: bool,
    },
    /// Compaction telemetry; the turn's transcript and usage are already accounted separately.
    Compaction {
        turn: u64,
        event: CompactionEvent,
    },
    Reply {
        turn: u64,
        text: String,
    },
    ToolCall {
        turn: u64,
        call: u64,
        name: Option<String>,
        arguments: Value,
    },
    ToolResult {
        turn: u64,
        call: u64,
        name: Option<String>,
        output: ToolOutput,
    },
    /// The service moved this call from the WebSocket transport to HTTP SSE.
    TransportFallback {
        detail: String,
    },
    /// Steer texts the running response accepted, in the order they went in.
    Steered {
        texts: Vec<String>,
        /// Caller tags aligned with `texts`, `None` for an untagged steer.
        ids: Vec<Option<String>>,
    },
    /// The credential that signed the current model call.
    Auth {
        kind: &'static str,
    },
    Refusal {
        category: Option<String>,
    },
    TranscriptSaved {
        sha256: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToolOutput {
    Text(String),
    Bash(bash::Run),
}

impl ToolOutput {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Bash(run) => &run.text,
        }
    }
}

impl Event {
    /// Retry information shared by the terminal, browser and benchmark journal.
    pub fn retry_fields(&self) -> Option<Value> {
        let Self::Retry {
            reason,
            status,
            wait,
            attempt,
            detail,
            layer,
            max_retries,
            retry_at,
            waiting_for_network,
        } = self
        else {
            return None;
        };
        Some(json!({
            "reason": reason, "status": status, "wait_s": wait.as_secs_f64(), "attempt": attempt,
            "detail": detail, "layer": layer.as_str(), "max_retries": max_retries,
            "retry_at": retry_at, "waiting_for_network": waiting_for_network,
        }))
    }
}

/// A turn's outcome and summed response usage. Events go directly to the observer.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub outcome: Outcome,
    pub usage: Usage,
}

pub struct Turn<'a> {
    pub session: &'a Path,
    pub config: &'a Map<String, Value>,
    pub start_turn: u64,
    pub api_key: Option<&'a str>,
    /// The profile home holding `auth.json`; read only for a Responses sign-in.
    pub home: &'a Path,
    /// The ChatGPT auth host; callers pass [`auth::auth_base`].
    pub auth_base: &'a str,
    /// A live interface's steering channel: its presence enables the WebSocket transport for this turn.
    pub steering: Option<responses_ws::Steering>,
    /// Profile-only lifecycle hooks for the common Bash dispatch; `None` keeps benchmarks and
    /// provider checks free of profile hooks.
    pub hooks: Option<UserHooks>,
}

#[derive(Debug)]
pub enum Error {
    Read {
        what: &'static str,
        source: io::Error,
    },
    Write {
        what: &'static str,
        source: io::Error,
    },
    Setting(&'static str),
    Provider(String),
    Request(io::Error),
    Http(HttpError),
    /// A sign-in could not be acquired or refreshed; messages never contain a token.
    Auth(String),
    /// The official Copilot runtime could not complete the turn.
    Copilot(copilot::Error),
    /// The model returned no assistant text and no tool call three times in a row.
    EmptyReplies,
    Join(tokio::task::JoinError),
}

impl Error {
    /// A terminal failure's session status, after automatic recovery had its chance.
    pub fn status(&self) -> &'static str {
        if error_overflow(self) {
            return "context_full";
        }
        let code = match self {
            Self::Http(HttpError::Status(status)) => error_code(&status.body),
            Self::Http(HttpError::Stream(super::providers::StreamError::Failure(failure))) => {
                failure.code.clone()
            }
            _ => None,
        };
        match code.as_deref() {
            Some(
                "subscription_sharing_usage_limit_exceeded"
                | "usage_limit_reached"
                | "insufficient_quota"
                | "quota_exceeded"
                | "billing_hard_limit_reached",
            ) => "stopped_usage_limit",
            _ => "error",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { what, source } => write!(formatter, "could not read {what}: {source}"),
            Self::Write { what, source } => write!(formatter, "could not write {what}: {source}"),
            Self::Setting(key) => write!(formatter, "config.json is missing {key}"),
            Self::Provider(message) => formatter.write_str(message),
            Self::Request(error) => write!(formatter, "the request could not be built: {error}"),
            Self::Http(error) => error.fmt(formatter),
            Self::Auth(message) => formatter.write_str(message),
            Self::Copilot(error) => error.fmt(formatter),
            Self::EmptyReplies => formatter.write_str(concat!(
                "the model returned no assistant text or tool calls in 3 consecutive responses; ",
                "no final answer was received",
            )),
            Self::Join(error) => write!(formatter, "the tool task failed: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } | Self::Write { source, .. } | Self::Request(source) => {
                Some(source)
            }
            Self::Http(error) => Some(error),
            Self::Copilot(error) => Some(error),
            Self::Join(error) => Some(error),
            Self::Setting(_) | Self::Provider(_) | Self::Auth(_) | Self::EmptyReplies => None,
        }
    }
}

struct WireContext<'a> {
    provider: Provider,
    config: &'a Map<String, Value>,
    instructions: &'a str,
    items: &'a [Item],
    tools: &'a [Value],
    session_id: &'a str,
    request_ends: &'a [usize],
    turn: u64,
}

/// Which credential signed a model call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialKind {
    None,
    ApiKey,
    ChatGpt,
    Copilot,
}

impl CredentialKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ApiKey => "api_key",
            Self::ChatGpt => "chatgpt",
            Self::Copilot => "copilot",
        }
    }
}

/// The secret for one attempt, and which credential it is. Deliberately not `Debug`: it holds a token.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    pub token: Option<String>,
    pub kind: CredentialKind,
}

/// Resolve the credential for the configured provider, ported from `Agent.credentials`.
///
/// The ChatGPT sign-in signs only Responses calls, and only when `api_base` is OpenAI's own address, even when
/// `auth: "chatgpt"` asks for it outright: a configured gateway or proxy origin must never receive the token.
/// The caller's already-resolved API key is the fallback for `auto` and `api_key` modes. An untrusted address in
/// `chatgpt` mode yields no credential rather than a token.
pub async fn credentials(
    config: &Map<String, Value>,
    api_key: Option<&str>,
    home: &Path,
    auth_base: &str,
    force_refresh: bool,
) -> Result<Credential, Error> {
    let provider = Provider::from_config(config)?;
    let caller_key = api_key.filter(|key| !key.is_empty()).map(str::to_owned);
    if provider == Provider::Copilot {
        // The official runtime owns Copilot sign-in and sends its own requests.
        return Ok(Credential {
            token: None,
            kind: CredentialKind::Copilot,
        });
    }
    if provider != Provider::Responses {
        let kind = if caller_key.is_some() {
            CredentialKind::ApiKey
        } else {
            CredentialKind::None
        };
        return Ok(Credential {
            token: caller_key,
            kind,
        });
    }
    let store = crate::storage::auth::Store::new(home);
    let mode = config
        .get("auth")
        .and_then(Value::as_str)
        .filter(|mode| !mode.is_empty())
        .unwrap_or("auto");
    if auth::plan_signs(config, &store) {
        if trusted_api_base(config) {
            let token = auth::access_token(&store, auth_base, force_refresh, auth::HTTP_TIMEOUT)
                .await
                .map_err(|error| Error::Auth(error.to_string()))?;
            return Ok(Credential {
                token: Some(token),
                kind: CredentialKind::ChatGpt,
            });
        }
        if mode == "chatgpt" {
            return Ok(Credential {
                token: None,
                kind: CredentialKind::None,
            });
        }
    }
    if matches!(mode, "auto" | "api_key") {
        let kind = if caller_key.is_some() {
            CredentialKind::ApiKey
        } else {
            CredentialKind::None
        };
        return Ok(Credential {
            token: caller_key,
            kind,
        });
    }
    Ok(Credential {
        token: None,
        kind: CredentialKind::None,
    })
}

/// Whether `api_base` is OpenAI's own address; only that address may receive the ChatGPT sign-in.
fn trusted_api_base(config: &Map<String, Value>) -> bool {
    let base = config
        .get("api_base")
        .and_then(Value::as_str)
        .filter(|base| !base.is_empty())
        .unwrap_or(auth::DEFAULT_API_BASE);
    base.trim_end_matches('/')
        .eq_ignore_ascii_case(auth::DEFAULT_API_BASE)
}

struct Transport<'a> {
    client: &'a HttpClient,
    url: &'a str,
    headers: &'a [(&'a str, &'a str)],
    timeout: Duration,
    cancel: &'a Cancel,
    /// A ChatGPT sign-in forces streaming and rejects a max-output override.
    chatgpt: bool,
    /// The turn's call-trace writer; absent when the trace cannot be opened.
    trace: &'a Mutex<Option<Trace>>,
}

/// The live interface for one turn: its steering channel and whether WebSockets were already refused.
struct Interface<'a> {
    steering: Option<&'a mut responses_ws::Steering>,
    ws_off: bool,
    /// Whether the current model call actually attempted the WebSocket transport.
    used_ws: bool,
}

struct ModelReply {
    response: Value,
    message_count: Option<usize>,
    latency: Duration,
    steered: Vec<String>,
    steered_tags: Vec<Option<String>>,
    earlier: Vec<Value>,
}

enum AttemptError {
    Fatal(Error),
    Terminal(HttpError),
    Http(HttpError),
    /// A WebSocket refusal or connection failure: retry the same attempt over HTTP without spending a retry.
    Fallback(String),
}

enum CallError {
    Cancelled,
    Fatal(Error),
}

impl From<Error> for CallError {
    fn from(error: Error) -> Self {
        Self::Fatal(error)
    }
}

enum Backoff {
    Waited,
    Exhausted,
    Cancelled,
}

struct RetryState {
    waited: f64,
    budget: Option<f64>,
    request_limit: u32,
    stream_limit: u32,
    unbounded_connection: bool,
}

impl RetryState {
    fn new(config: &Map<String, Value>) -> Self {
        Self {
            waited: 0.0,
            budget: config.get("retry_budget_s").and_then(python_float),
            request_limit: retry_limit(config, "request_max_retries", 4),
            stream_limit: retry_limit(config, "stream_max_retries", 5),
            unbounded_connection: config
                .get("unbounded_connection_retries")
                .is_none_or(truthy),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn backoff(
        &mut self,
        cancel: &Cancel,
        emit: &mut impl FnMut(Event) -> Result<(), Error>,
        wait: f64,
        reason: String,
        attempt: u32,
        status: Option<u16>,
        detail: String,
        layer: RetryLayer,
        max_retries: Option<u32>,
    ) -> Result<Backoff, Error> {
        let wait = if wait.is_finite() { wait.max(0.0) } else { 0.0 };
        if let Some(budget) = self.budget
            && self.waited + wait > budget
        {
            return Ok(Backoff::Exhausted);
        }
        emit(Event::Retry {
            reason,
            status,
            wait: Duration::from_secs_f64(wait),
            attempt,
            detail: truncate_chars(&detail, 2000),
            layer,
            max_retries,
            retry_at: now_unix() + wait,
            waiting_for_network: layer == RetryLayer::Connection,
        })?;
        if !pause(cancel, Duration::from_secs_f64(wait)).await {
            return Ok(Backoff::Cancelled);
        }
        self.waited += wait;
        Ok(Backoff::Waited)
    }
}

struct RequestRetry {
    wait: f64,
    status: Option<u16>,
    reason: String,
    detail: String,
    local: bool,
}

enum StreamDecision {
    Terminal,
    Retry {
        wait: Option<f64>,
        status: Option<u16>,
        reason: String,
        detail: String,
    },
    Connection {
        reason: String,
        detail: String,
    },
}

/// Run one model attempt, building its provider-native request and recovering a non-streamed JSON body.
async fn send_once(
    wire: &WireContext<'_>,
    transport: &Transport<'_>,
    interface: &mut Interface<'_>,
) -> Result<ModelReply, AttemptError> {
    let started = Instant::now();
    let prepared = wire
        .provider
        .request(
            wire.config,
            Context {
                model: setting(wire.config, "model").map_err(AttemptError::Fatal)?,
                instructions: wire.instructions,
                items: wire.items,
                tools: wire.tools,
                session_id: wire.session_id,
            },
            wire.request_ends,
            transport.chatgpt,
        )
        .map_err(AttemptError::Fatal)?;
    let message_count = match &prepared {
        Prepared::Anthropic(request) => Some(request.message_count),
        Prepared::Responses(_) | Prepared::Chat(_) => None,
    };
    let request_number = trace_request(transport, &prepared, wire.turn);
    if let Some(steering) = interface.steering.as_deref_mut()
        && wire.provider == Provider::Responses
        && responses_ws::steerable(wire.config, true, interface.ws_off)
    {
        interface.used_ws = true;
        let Prepared::Responses(request) = &prepared else {
            unreachable!("a Responses provider prepares a Responses request");
        };
        let body = serde_json::to_value(request)
            .map_err(|error| AttemptError::Fatal(Error::Request(io::Error::other(error))))?;
        let Some(body) = body.as_object() else {
            unreachable!("a serialized Responses request is an object");
        };
        let result = match responses_ws::send(
            responses_ws::Call {
                url: transport.url,
                headers: transport.headers,
                body,
                timeout: transport.timeout,
            },
            steering,
            |_, _| {},
            transport.cancel,
        )
        .await
        {
            Ok(reply) => Ok(ModelReply {
                response: reply.response,
                message_count,
                latency: started.elapsed(),
                steered: reply.steered,
                steered_tags: reply.steered_tags,
                earlier: reply.earlier,
            }),
            Err(responses_ws::WsError::Fallback(detail)) => Err(AttemptError::Fallback(detail)),
            Err(responses_ws::WsError::Status(status)) => {
                Err(AttemptError::Http(HttpError::Status(status)))
            }
            Err(responses_ws::WsError::Stream(error)) => {
                Err(AttemptError::Http(HttpError::Stream(error)))
            }
            Err(responses_ws::WsError::Cancelled) => Err(AttemptError::Http(HttpError::Cancelled)),
            Err(
                responses_ws::WsError::Request(message) | responses_ws::WsError::Protocol(message),
            ) => Err(AttemptError::Fatal(Error::Provider(format!(
                "the WebSocket transport failed: {message}"
            )))),
        };
        trace_attempt(transport, request_number, &result, started.elapsed());
        return result;
    }
    let result = post(
        transport.client,
        &prepared,
        transport.url,
        transport.headers,
        transport.cancel,
        transport.timeout,
    )
    .await
    .map_err(AttemptError::Http)
    .map(|response| ModelReply {
        response,
        message_count,
        latency: started.elapsed(),
        steered: Vec::new(),
        steered_tags: Vec::new(),
        earlier: Vec::new(),
    });
    trace_attempt(transport, request_number, &result, started.elapsed());
    result
}

fn trace_request(transport: &Transport<'_>, prepared: &Prepared<'_>, turn: u64) -> Option<i64> {
    let mut guard = transport.trace.lock().ok()?;
    let trace = guard.as_mut()?;
    let (body, key, points) = match prepared {
        Prepared::Responses(request) => (serde_json::to_value(request).ok()?, "input", Vec::new()),
        Prepared::Chat(body) => (body.clone(), "messages", Vec::new()),
        Prepared::Anthropic(request) => {
            let points = request.cache_points.clone();
            let mut body = serde_json::to_value(request).ok()?;
            calltrace::unmark_cache_points(&mut body, "messages", &points);
            (body, "messages", points)
        }
    };
    trace.request(&body, key, turn, &points).ok()
}

fn trace_attempt(
    transport: &Transport<'_>,
    request: Option<i64>,
    result: &Result<ModelReply, AttemptError>,
    latency: Duration,
) {
    let Some(request) = request else {
        return;
    };
    let Ok(mut guard) = transport.trace.lock() else {
        return;
    };
    let Some(trace) = guard.as_mut() else {
        return;
    };
    let fields = match result {
        Ok(reply) => trace_success(&reply.response, latency),
        Err(error) => trace_failure(error, &header_secrets(transport.headers), latency),
    };
    let _ = trace.response(request, result.is_ok(), fields);
}

fn trace_success(response: &Value, latency: Duration) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("latency_s".to_owned(), json!(trace_seconds(latency)));
    fields.insert(
        "status".to_owned(),
        response.get("status").cloned().unwrap_or(Value::Null),
    );
    fields.insert(
        "output".to_owned(),
        response.get("output").cloned().unwrap_or(Value::Null),
    );
    fields.insert(
        "usage".to_owned(),
        response.get("usage").cloned().unwrap_or(Value::Null),
    );
    for key in ["incomplete_details", "refusal", "stop_reason"] {
        if response.get(key).is_some_and(truthy) {
            fields.insert(key.to_owned(), response[key].clone());
        }
    }
    fields
}

fn trace_failure(
    error: &AttemptError,
    secrets: &[String],
    latency: Duration,
) -> Map<String, Value> {
    let (error_type, status, code, message) = match error {
        AttemptError::Http(HttpError::Status(status)) => (
            "HTTPStatusError",
            Some(status.status),
            None,
            status.body.clone(),
        ),
        AttemptError::Http(HttpError::Stream(crate::runtime::providers::StreamError::Failure(
            failure,
        ))) => (
            "StreamFailure",
            None,
            failure.code.clone(),
            failure.body.clone(),
        ),
        AttemptError::Http(HttpError::Stream(
            crate::runtime::providers::StreamError::Interrupted(interrupted),
        )) => ("StreamInterrupted", None, None, interrupted.0.clone()),
        AttemptError::Http(error) => ("HttpError", None, None, error.to_string()),
        AttemptError::Terminal(error) => ("HttpError", None, None, error.to_string()),
        AttemptError::Fallback(detail) => ("TransportFallback", None, None, detail.clone()),
        AttemptError::Fatal(error) => ("Error", None, None, error.to_string()),
    };
    let mut fields = Map::new();
    fields.insert("latency_s".to_owned(), json!(trace_seconds(latency)));
    fields.insert("error_type".to_owned(), json!(error_type));
    fields.insert(
        "status".to_owned(),
        status.map_or(Value::Null, |status| json!(status)),
    );
    fields.insert(
        "code".to_owned(),
        code.map_or(Value::Null, |code| json!(code)),
    );
    fields.insert("error".to_owned(), json!(redact_secrets(&message, secrets)));
    fields
}

fn trace_seconds(latency: Duration) -> f64 {
    (latency.as_secs_f64() * 1000.0).round() / 1000.0
}

fn header_secrets(headers: &[(&str, &str)]) -> Vec<String> {
    let mut secrets = Vec::new();
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        if name == "authorization" {
            secrets.push(
                value
                    .strip_prefix("Bearer ")
                    .or_else(|| value.strip_prefix("bearer "))
                    .unwrap_or(value)
                    .trim()
                    .to_owned(),
            );
        } else if matches!(name.as_str(), "x-api-key" | "api-key") {
            secrets.push(value.trim().to_owned());
        }
    }
    secrets.retain(|secret| !secret.is_empty());
    secrets
}

fn redact_secrets(text: &str, secrets: &[String]) -> String {
    let mut text = text.to_owned();
    for secret in secrets {
        if !secret.is_empty() {
            text = text.replace(secret, "[redacted]");
        }
    }
    text
}

/// The request budget: HTTP status and connection failures before the stream starts.
async fn send_request(
    wire: &WireContext<'_>,
    transport: &Transport<'_>,
    interface: &mut Interface<'_>,
    state: &mut RetryState,
    emit: &mut impl FnMut(Event) -> Result<(), Error>,
) -> Result<ModelReply, AttemptError> {
    let mut attempt = 0;
    loop {
        if transport.cancel.is_cancelled() {
            return Err(AttemptError::Http(HttpError::Cancelled));
        }
        let error = match send_once(wire, transport, interface).await {
            Ok(reply) => return Ok(reply),
            Err(AttemptError::Fatal(error)) => return Err(AttemptError::Fatal(error)),
            Err(AttemptError::Terminal(error)) => return Err(AttemptError::Terminal(error)),
            Err(AttemptError::Http(HttpError::Cancelled)) => {
                return Err(AttemptError::Http(HttpError::Cancelled));
            }
            Err(AttemptError::Fallback(detail)) => {
                interface.ws_off = true;
                emit(Event::TransportFallback { detail }).map_err(AttemptError::Fatal)?;
                continue;
            }
            Err(AttemptError::Http(error)) => error,
        };
        if transport.cancel.is_cancelled() {
            return Err(AttemptError::Http(HttpError::Cancelled));
        }
        let api_base = wire
            .config
            .get("api_base")
            .and_then(Value::as_str)
            .unwrap_or("");
        let local = matches!(
            &error,
            HttpError::Transport(source) if refused_here(source, api_base)
        );
        let Some(retry) = request_retry(&error, attempt, state.request_limit, api_base) else {
            return Err(if local {
                AttemptError::Terminal(error)
            } else {
                AttemptError::Http(error)
            });
        };
        let local_retry = retry.local;
        let max_retries = Some(if retry.local {
            state.request_limit.min(2)
        } else {
            state.request_limit
        });
        match state
            .backoff(
                transport.cancel,
                emit,
                retry.wait,
                retry.reason,
                attempt + 1,
                retry.status,
                retry.detail,
                RetryLayer::Request,
                max_retries,
            )
            .await
        {
            Ok(Backoff::Waited) => attempt += 1,
            Ok(Backoff::Exhausted) => {
                return Err(if local_retry {
                    AttemptError::Terminal(error)
                } else {
                    AttemptError::Http(error)
                });
            }
            Ok(Backoff::Cancelled) => return Err(AttemptError::Http(HttpError::Cancelled)),
            Err(error) => return Err(AttemptError::Fatal(error)),
        }
    }
}

fn request_retry(
    error: &HttpError,
    attempt: u32,
    limit: u32,
    api_base: &str,
) -> Option<RequestRetry> {
    if attempt >= limit {
        return None;
    }
    match error {
        HttpError::Status(status) => {
            let code = error_code(&status.body);
            if status.status < 500 || code.as_deref().is_some_and(non_retryable) {
                return None;
            }
            Some(RequestRetry {
                wait: status.retry_after.unwrap_or_else(|| retry_delay(attempt)),
                status: Some(status.status),
                reason: format!("HTTP {}", status.status),
                detail: error_detail(&status.body),
                local: false,
            })
        }
        HttpError::Transport(source) => {
            if certificate_error(source) || !network_error(source) {
                return None;
            }
            let local = refused_here(source, api_base);
            if local && attempt + 1 >= LOCAL_REFUSED_TRIES {
                return None;
            }
            Some(RequestRetry {
                wait: retry_delay(attempt),
                status: None,
                reason: connection_problem(source),
                detail: source.to_string(),
                local,
            })
        }
        HttpError::Timeout => Some(RequestRetry {
            wait: retry_delay(attempt),
            status: None,
            reason: "the service did not answer in time".to_owned(),
            detail: "the request timed out".to_owned(),
            local: false,
        }),
        HttpError::Stream(_)
        | HttpError::Decode(_)
        | HttpError::Body(_)
        | HttpError::BodyTimeout
        | HttpError::Encode(_)
        | HttpError::TlsConfig(_)
        | HttpError::Header(_)
        | HttpError::Cancelled => None,
    }
}

/// The stream budget: failures after HTTP headers, timeouts and unreadable JSON bodies.
fn stream_decision(error: &HttpError) -> StreamDecision {
    match error {
        HttpError::Status(status) => {
            let code = error_code(&status.body);
            if code.as_deref().is_some_and(non_retryable) {
                return StreamDecision::Terminal;
            }
            let rate_limit = matches!(
                code.as_deref(),
                Some("rate_limit_exceeded" | "rate_limit_error")
            );
            let retryable = status.status == 408
                || status.status == 409
                || (status.status == 429 && rate_limit)
                || ((status.status == 429 || status.status >= 500) && status.retry_after.is_some());
            if !retryable {
                return StreamDecision::Terminal;
            }
            StreamDecision::Retry {
                wait: status.retry_after,
                status: Some(status.status),
                reason: format!("HTTP {}", status.status),
                detail: error_detail(&status.body),
            }
        }
        HttpError::Stream(crate::runtime::providers::StreamError::Failure(failure)) => {
            let code = failure.code.as_deref();
            if code.is_some_and(non_retryable)
                || image_input_error(&failure.body)
                || (matches!(
                    code,
                    Some("server_overloaded" | "policy_capacity_unavailable")
                ) && failure.retry_after.is_none())
            {
                return StreamDecision::Terminal;
            }
            StreamDecision::Retry {
                wait: failure.retry_after,
                status: Some(200),
                reason: format!(
                    "the stream failed ({})",
                    code.filter(|code| !code.is_empty()).unwrap_or("error")
                ),
                detail: error_detail(&failure.body),
            }
        }
        HttpError::Stream(crate::runtime::providers::StreamError::Interrupted(interrupted)) => {
            StreamDecision::Retry {
                wait: None,
                status: None,
                reason: "the connection was cut before the reply was finished".to_owned(),
                detail: interrupted.0.clone(),
            }
        }
        HttpError::Stream(crate::runtime::providers::StreamError::Io(error)) => {
            StreamDecision::Retry {
                wait: None,
                status: None,
                reason: if error.to_string().is_empty() {
                    "the connection failed".to_owned()
                } else {
                    format!("the connection failed ({error})")
                },
                detail: error.to_string(),
            }
        }
        HttpError::Decode(error) => StreamDecision::Retry {
            wait: None,
            status: Some(200),
            reason: "the response could not be read".to_owned(),
            detail: format!("the API returned a response that could not be parsed ({error})"),
        },
        HttpError::Body(source) => StreamDecision::Retry {
            wait: None,
            status: None,
            reason: connection_problem(source),
            detail: source.to_string(),
        },
        HttpError::Transport(source) => {
            if certificate_error(source) {
                return StreamDecision::Terminal;
            }
            let reason = connection_problem(source);
            if connection_failure(source) {
                StreamDecision::Connection {
                    reason,
                    detail: source.to_string(),
                }
            } else {
                StreamDecision::Retry {
                    wait: None,
                    status: None,
                    reason,
                    detail: source.to_string(),
                }
            }
        }
        HttpError::Timeout | HttpError::BodyTimeout => StreamDecision::Retry {
            wait: None,
            status: None,
            reason: "the service did not answer in time".to_owned(),
            detail: "the request timed out".to_owned(),
        },
        HttpError::Encode(_)
        | HttpError::Header(_)
        | HttpError::TlsConfig(_)
        | HttpError::Cancelled => StreamDecision::Terminal,
    }
}

/// The full model-call state machine: request retries, post-header stream retries, and network recovery.
async fn call_model(
    wire: &WireContext<'_>,
    transport: &Transport<'_>,
    interface: &mut Interface<'_>,
    emit: &mut impl FnMut(Event) -> Result<(), Error>,
) -> Result<ModelReply, CallError> {
    let mut state = RetryState::new(wire.config);
    let mut retries = 0;
    let mut connection_retries = 0;
    let mut unreadable = 0;
    interface.used_ws = false;
    let last = loop {
        if transport.cancel.is_cancelled() {
            return Err(CallError::Cancelled);
        }
        let error = match send_request(wire, transport, interface, &mut state, emit).await {
            Ok(reply) => return Ok(reply),
            Err(AttemptError::Fatal(error)) => return Err(CallError::Fatal(error)),
            Err(AttemptError::Terminal(error)) => {
                return Err(CallError::Fatal(Error::Http(error)));
            }
            Err(AttemptError::Http(HttpError::Cancelled)) => return Err(CallError::Cancelled),
            Err(AttemptError::Fallback(detail)) => {
                return Err(CallError::Fatal(Error::Provider(detail)));
            }
            Err(AttemptError::Http(error)) => error,
        };
        if transport.cancel.is_cancelled() {
            return Err(CallError::Cancelled);
        }
        if matches!(error, HttpError::Decode(_)) {
            unreadable += 1;
            if unreadable > 1 {
                return Err(CallError::Fatal(Error::Http(error)));
            }
        }
        match stream_decision(&error) {
            StreamDecision::Terminal => return Err(CallError::Fatal(Error::Http(error))),
            StreamDecision::Connection { reason, detail } if state.unbounded_connection => {
                let wait = (CONNECTION_RETRY_DELAY_S * 2f64.powi(connection_retries.min(4) as i32))
                    .min(60.0);
                match state
                    .backoff(
                        transport.cancel,
                        emit,
                        wait,
                        reason,
                        connection_retries + 1,
                        None,
                        detail,
                        RetryLayer::Connection,
                        None,
                    )
                    .await
                {
                    Ok(Backoff::Waited) => connection_retries += 1,
                    Ok(Backoff::Exhausted) => break error,
                    Ok(Backoff::Cancelled) => return Err(CallError::Cancelled),
                    Err(error) => return Err(CallError::Fatal(error)),
                }
            }
            StreamDecision::Connection { reason, detail } => {
                if retries >= state.stream_limit {
                    if interface.used_ws && !interface.ws_off {
                        interface.ws_off = true;
                        emit(Event::TransportFallback {
                            detail: detail.clone(),
                        })
                        .map_err(CallError::Fatal)?;
                        retries = 0;
                        continue;
                    }
                    break error;
                }
                let wait = retry_delay(retries);
                match state
                    .backoff(
                        transport.cancel,
                        emit,
                        wait,
                        reason,
                        retries + 1,
                        None,
                        detail,
                        RetryLayer::Stream,
                        Some(state.stream_limit),
                    )
                    .await
                {
                    Ok(Backoff::Waited) => retries += 1,
                    Ok(Backoff::Exhausted) => break error,
                    Ok(Backoff::Cancelled) => return Err(CallError::Cancelled),
                    Err(error) => return Err(CallError::Fatal(error)),
                }
            }
            StreamDecision::Retry {
                wait,
                status,
                reason,
                detail,
            } => {
                if retries >= state.stream_limit {
                    if interface.used_ws && !interface.ws_off {
                        if let Some(wait) = wait {
                            match state
                                .backoff(
                                    transport.cancel,
                                    emit,
                                    wait,
                                    reason.clone(),
                                    retries + 1,
                                    status,
                                    detail.clone(),
                                    RetryLayer::Stream,
                                    Some(state.stream_limit),
                                )
                                .await
                            {
                                Ok(Backoff::Waited) => {}
                                Ok(Backoff::Exhausted) => break error,
                                Ok(Backoff::Cancelled) => return Err(CallError::Cancelled),
                                Err(error) => return Err(CallError::Fatal(error)),
                            }
                        }
                        interface.ws_off = true;
                        let detail = if detail.is_empty() { reason } else { detail };
                        emit(Event::TransportFallback { detail }).map_err(CallError::Fatal)?;
                        retries = 0;
                        continue;
                    }
                    break error;
                }
                let wait = wait.unwrap_or_else(|| retry_delay(retries));
                match state
                    .backoff(
                        transport.cancel,
                        emit,
                        wait,
                        reason,
                        retries + 1,
                        status,
                        detail,
                        RetryLayer::Stream,
                        Some(state.stream_limit),
                    )
                    .await
                {
                    Ok(Backoff::Waited) => retries += 1,
                    Ok(Backoff::Exhausted) => break error,
                    Ok(Backoff::Cancelled) => return Err(CallError::Cancelled),
                    Err(error) => return Err(CallError::Fatal(error)),
                }
            }
        }
    };
    Err(CallError::Fatal(Error::Http(last)))
}

struct CompactionContext<'a> {
    session: &'a Path,
    config: &'a Map<String, Value>,
    provider: Provider,
    instructions: &'a str,
    tools: &'a [Value],
    session_id: &'a str,
    client: &'a HttpClient,
    url: &'a str,
    headers: &'a [(&'a str, &'a str)],
    timeout: Duration,
    cancel: &'a Cancel,
    /// The summary uses the same ChatGPT sign-in policy as the turn's calls.
    chatgpt: bool,
    trace: &'a Mutex<Option<Trace>>,
}

/// One optional rolling summary. Every failure or invalid summary keeps the live transcript unchanged.
#[allow(clippy::too_many_arguments)]
async fn compact_context(
    ctx: &CompactionContext<'_>,
    items: &mut Vec<Item>,
    turn: u64,
    force: bool,
    usage: &mut Usage,
    checkpoint: &mut Option<Map<String, Value>>,
    request_ends: &mut Vec<usize>,
    emit: &mut impl FnMut(Event) -> Result<(), Error>,
) -> Result<bool, CallError> {
    let settings = compaction::settings(ctx.config)
        .map_err(|error| CallError::Fatal(Error::Provider(format!("compaction: {error}"))))?;
    if !settings.get("enabled").is_some_and(truthy) {
        return Ok(false);
    }
    let provider_name = compaction_provider(ctx.config);
    let before = compaction::context_tokens(
        ctx.config
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(""),
        provider_name,
        ctx.instructions,
        ctx.tools,
        items,
        checkpoint.as_ref(),
    );
    let limit = compaction::threshold(ctx.config, &settings);
    if !force && limit.is_none_or(|limit| before <= limit as u64) {
        return Ok(false);
    }
    let keep = settings
        .get("keep_recent_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(20_000);
    let Some(plan) = compaction::prepare(items, keep) else {
        return Ok(false);
    };
    if ctx.cancel.is_cancelled() {
        return Err(CallError::Cancelled);
    }
    let reason = if force {
        CompactionReason::Overflow
    } else {
        CompactionReason::Threshold
    };
    emit(Event::Compaction {
        turn,
        event: CompactionEvent::Start {
            tokens_before: before,
            reason,
        },
    })?;
    let original_sha = transcript_sha(ctx.session).map_err(CallError::Fatal)?;
    let original_estimate = compaction::estimate_items(items);
    let original_count = items.len();
    let mut parts = Vec::new();
    let mut summary_ends: Vec<usize> = Vec::new();
    let mut tasks: Vec<(&[Item], &str, bool)> = vec![(plan.history, plan.previous.as_str(), false)];
    if !plan.prefix.is_empty() {
        tasks.push((plan.prefix, "", true));
    }
    for (messages, previous, split) in tasks {
        if messages.is_empty() && previous.is_empty() {
            continue;
        }
        let content = compaction::prompt(messages, provider_name, previous, split);
        let request_items = vec![ctx.provider.user_text(&content)];
        let cap = match summary_cap(ctx.config, &request_items) {
            Ok(cap) => cap,
            Err(error) => {
                emit(Event::Compaction {
                    turn,
                    event: CompactionEvent::Failed { error },
                })?;
                return Ok(false);
            }
        };
        let summary_config = summary_config(ctx.config, cap);
        let reply = {
            let wire = WireContext {
                provider: ctx.provider,
                config: &summary_config,
                instructions: compaction::SYSTEM,
                items: &request_items,
                tools: &[],
                session_id: ctx.session_id,
                request_ends: &summary_ends,
                turn,
            };
            let transport = Transport {
                client: ctx.client,
                url: ctx.url,
                headers: ctx.headers,
                timeout: ctx.timeout,
                cancel: ctx.cancel,
                chatgpt: ctx.chatgpt,
                trace: ctx.trace,
            };
            let mut interface = Interface {
                steering: None,
                ws_off: true,
                used_ws: false,
            };
            match call_model(&wire, &transport, &mut interface, emit).await {
                Ok(reply) => reply,
                Err(CallError::Cancelled) => return Err(CallError::Cancelled),
                Err(CallError::Fatal(Error::Http(error))) => {
                    emit(Event::Compaction {
                        turn,
                        event: CompactionEvent::Failed {
                            error: error.to_string(),
                        },
                    })?;
                    return Ok(false);
                }
                Err(CallError::Fatal(error)) => return Err(CallError::Fatal(error)),
            }
        };
        if let Some(count) = reply.message_count {
            summary_ends.push(count);
            if summary_ends.len() > 3 {
                summary_ends.remove(0);
            }
        }
        let response_usage = usage_of(&reply.response);
        usage.add(response_usage);
        emit(Event::Compaction {
            turn,
            event: CompactionEvent::Usage {
                usage: response_usage,
                latency: reply.latency,
            },
        })?;
        let digest = ctx.provider.digest(&reply.response, false);
        let status = reply.response.get("status").and_then(Value::as_str);
        if status != Some("completed")
            || !digest.calls.is_empty()
            || digest.reply.trim().is_empty()
            || refusal(&reply.response).is_some()
        {
            emit(Event::Compaction {
                turn,
                event: CompactionEvent::Failed {
                    error: "the summary was empty, incomplete, refused, or contained tool calls"
                        .to_owned(),
                },
            })?;
            return Ok(false);
        }
        let reply = digest.reply.trim();
        parts.push(if split {
            format!("## Current Task (Early Messages)\n{reply}")
        } else {
            reply.to_owned()
        });
    }
    if ctx.cancel.is_cancelled() {
        return Err(CallError::Cancelled);
    }
    let summary = parts.join("\n\n");
    let mut replacement = Vec::with_capacity(1 + plan.kept.len());
    replacement.push(ctx.provider.user_text(&format!(
        "{}{}{}",
        compaction::PREFIX,
        summary,
        compaction::SUFFIX
    )));
    replacement.extend(plan.kept.iter().cloned());
    drop(plan);
    if summary.is_empty() || compaction::estimate_items(&replacement) >= original_estimate {
        emit(Event::Compaction {
            turn,
            event: CompactionEvent::Failed {
                error: "the summary would not reduce the context".to_owned(),
            },
        })?;
        return Ok(false);
    }
    let current_sha = transcript_sha(ctx.session).map_err(CallError::Fatal)?;
    if current_sha != original_sha {
        if let Some(transcript) = transcript::resume(ctx.session).map_err(|source| Error::Read {
            what: "transcript.json",
            source,
        })? {
            *items = transcript.items;
        }
        emit(Event::Compaction {
            turn,
            event: CompactionEvent::Failed {
                error: "the transcript changed while summarizing; kept the edit".to_owned(),
            },
        })?;
        return Ok(false);
    }
    let archive = write_compaction_archive(ctx.session, turn, items)
        .map_err(CallError::Fatal)?
        .to_string_lossy()
        .into_owned();
    *items = replacement;
    request_ends.clear();
    *checkpoint = None;
    let fingerprint =
        transcript::save(ctx.session, items, false).map_err(|source| Error::Write {
            what: "transcript.json",
            source,
        })?;
    emit(Event::TranscriptSaved {
        sha256: fingerprint.sha256,
    })?;
    let estimated_tokens_after = compaction::context_tokens(
        ctx.config
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(""),
        provider_name,
        ctx.instructions,
        ctx.tools,
        items,
        None,
    );
    emit(Event::Compaction {
        turn,
        event: CompactionEvent::Done {
            tokens_before: before,
            estimated_tokens_after,
            old_items: original_count,
            new_items: items.len(),
            archive,
            reason,
        },
    })?;
    Ok(true)
}

fn compaction_provider(config: &Map<String, Value>) -> &str {
    config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES)
}

fn summary_cap(config: &Map<String, Value>, request_items: &[Item]) -> Result<i64, String> {
    let mut cap = config
        .get("max_output_tokens")
        .filter(|value| truthy(value))
        .and_then(python_int)
        .unwrap_or(16_384);
    if let Some(window) = config
        .get("context_window")
        .filter(|value| truthy(value))
        .and_then(python_int)
        .filter(|window| *window > 0)
    {
        cap = cap.min(
            window
                - compaction::estimate_items(request_items) as i64
                - compaction::estimate_text(compaction::SYSTEM) as i64
                - 1024,
        );
    }
    if cap < 256 {
        return Err("not enough context space to generate a summary".to_owned());
    }
    Ok(cap)
}

fn summary_config(config: &Map<String, Value>, cap: i64) -> Map<String, Value> {
    let mut summary = config.clone();
    summary.insert("max_output_tokens".to_owned(), Value::from(cap));
    summary.insert(
        "mid_turn_steering".to_owned(),
        Value::String("off".to_owned()),
    );
    summary.insert("parallel_tool_calls".to_owned(), Value::Bool(true));
    let mut extra = config
        .get("request_extra")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in [
        "tools",
        "tool_choice",
        "parallel_tool_calls",
        "messages",
        "input",
        "system",
        "instructions",
        "max_tokens",
        "max_completion_tokens",
        "max_output_tokens",
        "response_format",
        "text",
    ] {
        extra.remove(key);
    }
    summary.insert("request_extra".to_owned(), Value::Object(extra));
    summary
}

fn transcript_sha(session: &Path) -> Result<Option<String>, Error> {
    transcript::resume(session)
        .map_err(|source| Error::Read {
            what: "transcript.json",
            source,
        })
        .map(|transcript| {
            transcript
                .and_then(|transcript| transcript.fingerprint)
                .map(|f| f.sha256)
        })
}

fn write_compaction_archive(
    session: &Path,
    turn: u64,
    items: &[Item],
) -> Result<std::path::PathBuf, Error> {
    let directory = session.join("log/outputs");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)
        .map_err(|source| Error::Write {
            what: "log/outputs",
            source,
        })?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    let path = directory.join(format!("compaction-{turn:04}-{nanos:08x}.json"));
    let raw = serde_json::to_vec(&json!({"items": items})).map_err(|source| Error::Write {
        what: "compaction archive",
        source: io::Error::other(source),
    })?;
    write_private(&path, &raw).map_err(|source| Error::Write {
        what: "compaction archive",
        source,
    })?;
    Ok(path)
}

fn error_overflow(error: &Error) -> bool {
    match error {
        Error::Http(HttpError::Status(status)) => compaction::overflow(
            Some(status.status),
            error_code(&status.body).as_deref(),
            &status.body,
        ),
        Error::Http(HttpError::Stream(crate::runtime::providers::StreamError::Failure(
            failure,
        ))) => compaction::overflow(None, failure.code.as_deref(), &failure.body),
        _ => false,
    }
}

fn retry_limit(config: &Map<String, Value>, key: &'static str, default: u32) -> u32 {
    config
        .get(key)
        .and_then(python_int)
        .unwrap_or(i64::from(default))
        .clamp(0, 100) as u32
}

fn python_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|number| number as i64)),
        Value::String(text) => text.trim().parse().ok(),
        Value::Bool(flag) => Some(i64::from(*flag)),
        _ => None,
    }
}

fn retry_delay(attempt: u32) -> f64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    let jitter = 0.9 + f64::from(nanos % 2001) / 10_000.0;
    RETRY_DELAY_S * 2f64.powi(attempt.min(32) as i32) * jitter
}

async fn pause(cancel: &Cancel, duration: Duration) -> bool {
    if cancel.is_cancelled() {
        return false;
    }
    tokio::select! {
        _ = cancel.cancelled() => false,
        _ = tokio::time::sleep(duration) => true,
    }
}

fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn non_retryable(code: &str) -> bool {
    NON_RETRYABLE_CODES.contains(&code)
}

fn error_code(body: &str) -> Option<String> {
    let data: Value = serde_json::from_str(body).ok()?;
    let object = data.as_object()?;
    match object.get("error") {
        Some(Value::Object(error)) => error
            .get("code")
            .filter(|value| truthy(value))
            .or_else(|| error.get("type").filter(|value| truthy(value)))
            .map(value_text),
        Some(Value::String(code)) => Some(code.clone()),
        _ => object
            .get("code")
            .filter(|value| truthy(value))
            .map(value_text),
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

fn image_input_error(body: &str) -> bool {
    let body = body.to_ascii_lowercase();
    body.contains("input_image image_url normalization error")
        || body.contains("invalid_image")
        || body.contains("invalid image")
        || (body.contains("image data")
            && (body.contains("invalid")
                || body.contains("valid image")
                || body.contains("decode")))
}

fn connection_problem(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return "the service did not answer in time".to_owned();
    }
    let text = error_text(error);
    let lower = text.to_ascii_lowercase();
    if lower.contains("timed out") {
        return "the service did not answer in time".to_owned();
    }
    if io_kind(error) == Some(io::ErrorKind::ConnectionRefused)
        || lower.contains("connection refused")
        || lower.contains("errno 61")
        || lower.contains("errno 111")
    {
        return "the connection was refused (is the service running at that address?)".to_owned();
    }
    if lower.contains("dns") || lower.contains("name or service") || lower.contains("lookup") {
        return "the service's address could not be found (DNS); check the network or api_base"
            .to_owned();
    }
    if error.is_connect() {
        return format!("could not reach the service: {text}");
    }
    if text.is_empty() {
        "the connection failed".to_owned()
    } else {
        format!("the connection failed ({text})")
    }
}

fn network_error(error: &reqwest::Error) -> bool {
    !certificate_error(error) && !error.is_builder() && !error.is_status()
}

fn connection_failure(error: &reqwest::Error) -> bool {
    if error.is_connect() {
        return true;
    }
    let text = error_text(error).to_ascii_lowercase();
    [
        "connection refused",
        "connection reset",
        "connection aborted",
        "network is unreachable",
        "no route to host",
        "host unreachable",
        "broken pipe",
        "errno 61",
        "errno 111",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

fn certificate_error(error: &reqwest::Error) -> bool {
    let text = error_text(error).to_ascii_lowercase();
    text.contains("certificate") || text.contains("cert verify") || text.contains("tls")
}

fn refused_here(error: &reqwest::Error, api_base: &str) -> bool {
    if !connection_failure(error) {
        return false;
    }
    let text = error_text(error).to_ascii_lowercase();
    let refused = io_kind(error) == Some(io::ErrorKind::ConnectionRefused)
        || text.contains("connection refused")
        || text.contains("errno 61")
        || text.contains("errno 111");
    if !refused {
        return false;
    }
    let host = hostname(api_base);
    matches!(host.as_str(), "localhost" | "::1" | "0.0.0.0") || host.starts_with("127.")
}

fn io_kind(error: &reqwest::Error) -> Option<io::ErrorKind> {
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        if let Some(error) = cause.downcast_ref::<io::Error>() {
            return Some(error.kind());
        }
        source = cause.source();
    }
    None
}

fn error_text(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

fn hostname(api_base: &str) -> String {
    let rest = api_base
        .split_once("://")
        .map_or(api_base, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(inner) = host.strip_prefix('[') {
        inner.split(']').next().unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or_default()
    };
    host.to_ascii_lowercase()
}

fn error_detail(body: &str) -> String {
    let text = body.trim();
    if let Ok(data) = serde_json::from_str::<Value>(text) {
        let first = data
            .as_array()
            .and_then(|items| items.first())
            .unwrap_or(&data);
        if let Some(detail) = message_detail(first) {
            return truncate_chars(detail.trim(), 400);
        }
    }
    if let Some(start) = text.to_ascii_lowercase().find("<title>") {
        let rest = &text[start + 7..];
        if let Some(end) = rest.to_ascii_lowercase().find("</title>") {
            return truncate_chars(rest[..end].trim(), 200);
        }
    }
    let plain = strip_tags(text);
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let plain = truncate_chars(plain.trim(), 400);
    if plain.is_empty() {
        "no details".to_owned()
    } else {
        plain
    }
}

fn message_detail(data: &Value) -> Option<&str> {
    let object = data.as_object()?;
    let inner = object.get("error").unwrap_or(data);
    if let Some(text) = inner.as_str() {
        return Some(text);
    }
    if let Some(error) = inner.as_object() {
        for key in ["message", "detail", "error_description"] {
            if let Some(text) = error.get(key).and_then(Value::as_str)
                && !text.trim().is_empty()
            {
                return Some(text);
            }
        }
    }
    object.get("detail").and_then(Value::as_str)
}

fn strip_tags(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut inside = false;
    for character in text.chars() {
        match character {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => plain.push(character),
            _ => {}
        }
    }
    plain
}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// One Copilot model call inside the shared loop. The official runtime is blocking, so the adapter
/// runs on the blocking pool; the client is kept for the turn so a tool continuation reuses it.
async fn copilot_reply(
    client: Arc<Mutex<copilot::Client>>,
    config: &Map<String, Value>,
    instructions: &str,
    items: &[Item],
    tools: &[Value],
    cancel: &Cancel,
) -> Result<ModelReply, CallError> {
    let model = setting(config, "model").map_err(CallError::Fatal)?;
    let request = copilot::Request {
        model: model.to_owned(),
        prompt: instructions.to_owned(),
        items: items.iter().cloned().map(Value::Object).collect(),
        tools: tools
            .iter()
            .filter_map(|tool| {
                Some(copilot::Tool {
                    name: tool.get("name")?.as_str()?.to_owned(),
                    description: tool
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    parameters: tool
                        .get("parameters")
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object"})),
                })
            })
            .collect(),
        effort: config
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .filter(|effort| !effort.is_empty())
            .map(str::to_owned),
    };
    let started = Instant::now();
    let cancel = cancel.clone();
    let joined = tokio::task::spawn_blocking(move || {
        let mut client = client.lock().map_err(|_| copilot::Error::Message {
            status: 400,
            message: "The Copilot adapter is unavailable.".to_owned(),
        })?;
        client.call(&request, &cancel, |_| {})
    })
    .await;
    match joined {
        Ok(Ok(response)) => Ok(ModelReply {
            response,
            message_count: None,
            latency: started.elapsed(),
            steered: Vec::new(),
            steered_tags: Vec::new(),
            earlier: Vec::new(),
        }),
        Ok(Err(copilot::Error::Cancelled)) => Err(CallError::Cancelled),
        Ok(Err(error)) => Err(CallError::Fatal(Error::Copilot(error))),
        Err(error) => Err(CallError::Fatal(Error::Join(error))),
    }
}

/// Call the model and run its tools until a completed response carries no tool call. `cancel` is shared with the
/// HTTP read and the Bash process group, so signalling it once stops whichever step is running.
pub async fn run_turn(
    turn: Turn<'_>,
    cancel: &Cancel,
    mut observe: impl FnMut(Event) -> io::Result<()>,
) -> Result<Report, Error> {
    let Turn {
        session,
        config,
        start_turn,
        api_key,
        home,
        auth_base,
        steering,
        hooks,
    } = turn;
    let mut steering = steering;
    let mut interface = Interface {
        steering: steering.as_mut(),
        ws_off: false,
        used_ws: false,
    };
    let mut emit = |mut event| {
        if let Event::Retry { reason, detail, .. } = &mut event
            && let Some(key) = api_key.filter(|key| !key.is_empty())
        {
            for text in [reason, detail] {
                if text.contains(key) {
                    *text = text.replace(key, "[redacted]");
                }
            }
        }
        observe(event).map_err(|source| Error::Write {
            what: "turn event",
            source,
        })
    };
    let provider = Provider::from_config(config)?;
    let is_copilot = provider == Provider::Copilot;
    if is_copilot {
        copilot::check_routing(config).map_err(Error::Copilot)?;
    }
    let copilot_client = is_copilot.then(|| Arc::new(Mutex::new(copilot::Client::new())));
    let model = setting(config, "model")?;
    let api_base = setting(config, "api_base")?;
    let progress_updates = matches!(config.get("progress_updates"), Some(Value::Bool(true)));
    let instructions =
        prompt::load(session, provider.image_part(), progress_updates).map_err(|source| {
            Error::Read {
                what: "prompt.md",
                source,
            }
        })?;
    let tools = prompt::tool_specs(&user());
    let session_id = session_name(session);
    let trace = Mutex::new(Trace::open(&calltrace::trace_dir(session)).ok());
    let keep_reasoning = config.get("keep_reasoning_items").is_none_or(truthy);
    let mut items = transcript::resume(session)
        .map_err(|source| Error::Read {
            what: "transcript.json",
            source,
        })?
        .map(|transcript| transcript.items)
        .unwrap_or_default();
    let client =
        HttpClient::new(concat!("freehand/", env!("CARGO_PKG_VERSION"))).map_err(Error::Http)?;
    let url = if is_copilot {
        String::new()
    } else {
        provider.url(api_base)
    };
    let timeout = idle_timeout(config);
    let compaction_credential = if is_copilot {
        None
    } else {
        Some(credentials(config, api_key, home, auth_base, false).await?)
    };
    let headers = provider.headers(
        config,
        compaction_credential
            .as_ref()
            .and_then(|credential| credential.token.as_deref()),
        &session_id,
    )?;
    let headers: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let compaction_settings = compaction::settings(config)
        .map_err(|error| Error::Provider(format!("compaction: {error}")))?;
    let compaction_enabled = !is_copilot && compaction_settings.get("enabled").is_some_and(truthy);
    let compactor = CompactionContext {
        session,
        config,
        provider,
        instructions: &instructions,
        tools: &tools,
        session_id: &session_id,
        client: &client,
        url: &url,
        headers: &headers,
        timeout,
        cancel,
        chatgpt: compaction_credential
            .as_ref()
            .is_some_and(|credential| credential.kind == CredentialKind::ChatGpt),
        trace: &trace,
    };
    let mut compaction_usage: Option<Map<String, Value>> = None;
    let mut overflow_compacted = false;
    let mut request_ends: Vec<usize> = Vec::new();
    let limit = config
        .get("max_turns")
        .and_then(Value::as_i64)
        .filter(|limit| *limit != 0);
    let mut usage = Usage::default();
    let mut empty_replies = 0u32;
    let mut turn = start_turn;
    loop {
        if cancel.is_cancelled() {
            return Ok(Report {
                outcome: Outcome::Cancelled,
                usage,
            });
        }
        if let Some(limit) = limit
            && turn - start_turn >= limit.max(0) as u64
        {
            return Ok(Report {
                outcome: Outcome::StoppedMaxTurns { limit },
                usage,
            });
        }
        turn += 1;
        if compaction_enabled && !overflow_compacted {
            match compact_context(
                &compactor,
                &mut items,
                turn,
                false,
                &mut usage,
                &mut compaction_usage,
                &mut request_ends,
                &mut emit,
            )
            .await
            {
                Ok(_) => {}
                Err(CallError::Cancelled) => {
                    return Ok(Report {
                        outcome: Outcome::Cancelled,
                        usage,
                    });
                }
                Err(CallError::Fatal(error)) => return Err(error),
            }
        }
        emit(Event::ModelCall { turn })?;
        let reply = if let Some(copilot_client) = &copilot_client {
            emit(Event::Auth {
                kind: CredentialKind::Copilot.as_str(),
            })?;
            copilot_reply(
                Arc::clone(copilot_client),
                config,
                &instructions,
                &items,
                &tools,
                cancel,
            )
            .await
        } else {
            let mut refreshed = false;
            let mut credential = credentials(config, api_key, home, auth_base, false).await?;
            emit(Event::Auth {
                kind: credential.kind.as_str(),
            })?;
            loop {
                let headers = provider.headers(config, credential.token.as_deref(), &session_id)?;
                let headers: Vec<(&str, &str)> = headers
                    .iter()
                    .map(|(name, value)| (*name, value.as_str()))
                    .collect();
                let wire = WireContext {
                    provider,
                    config,
                    instructions: &instructions,
                    items: &items,
                    tools: &tools,
                    session_id: &session_id,
                    request_ends: &request_ends,
                    turn,
                };
                let transport = Transport {
                    client: &client,
                    url: &url,
                    headers: &headers,
                    timeout,
                    cancel,
                    chatgpt: credential.kind == CredentialKind::ChatGpt,
                    trace: &trace,
                };
                let reply = call_model(&wire, &transport, &mut interface, &mut emit).await;
                let retry_auth = match &reply {
                    Err(CallError::Fatal(Error::Http(HttpError::Status(status)))) => {
                        status.status == 401
                            && credential.kind == CredentialKind::ChatGpt
                            && !refreshed
                    }
                    _ => false,
                };
                if !retry_auth {
                    break reply;
                }
                refreshed = true;
                credential = credentials(config, api_key, home, auth_base, true).await?;
                emit(Event::Auth {
                    kind: credential.kind.as_str(),
                })?;
            }
        };
        let reply = match reply {
            Ok(reply) => reply,
            Err(CallError::Cancelled) => {
                return Ok(Report {
                    outcome: Outcome::Cancelled,
                    usage,
                });
            }
            Err(CallError::Fatal(error)) => {
                if !overflow_compacted && compaction_enabled && error_overflow(&error) {
                    match compact_context(
                        &compactor,
                        &mut items,
                        turn,
                        true,
                        &mut usage,
                        &mut compaction_usage,
                        &mut request_ends,
                        &mut emit,
                    )
                    .await
                    {
                        Ok(true) => {
                            overflow_compacted = true;
                            continue;
                        }
                        Ok(false) => {}
                        Err(CallError::Cancelled) => {
                            return Ok(Report {
                                outcome: Outcome::Cancelled,
                                usage,
                            });
                        }
                        Err(CallError::Fatal(error)) => return Err(error),
                    }
                }
                return Err(error);
            }
        };
        let ModelReply {
            response,
            message_count,
            latency,
            steered,
            steered_tags,
            earlier,
        } = reply;
        if let Some(message_count) = message_count {
            request_ends.push(message_count);
            if request_ends.len() > 3 {
                request_ends.remove(0);
            }
        }
        for earlier in &earlier {
            let earlier_usage = usage_of(earlier);
            usage.add(earlier_usage);
            emit(Event::Usage {
                turn,
                usage: earlier_usage,
                latency: Duration::ZERO,
            })?;
        }
        if !steered.is_empty() {
            emit(Event::Steered {
                texts: steered,
                ids: steered_tags,
            })?;
        }
        let response_usage = usage_of(&response);
        usage.add(response_usage);
        if compaction_enabled {
            let mut checkpoint = compaction::usage_checkpoint(
                model,
                compaction_provider(config),
                &instructions,
                &tools,
                &items,
            );
            checkpoint.insert("tokens".to_owned(), json!(response_usage.input_tokens));
            compaction_usage = Some(checkpoint);
        }
        emit(Event::Usage {
            turn,
            usage: response_usage,
            latency,
        })?;
        if let Some(refusal) = refusal(&response) {
            emit(Event::Refusal {
                category: refusal.category.clone(),
            })?;
            return Ok(Report {
                outcome: Outcome::Refused {
                    message: refusal.message(),
                    category: refusal.category,
                },
                usage,
            });
        }
        let TurnDigest {
            items: new_items,
            calls,
            reply,
        } = provider.digest(&response, keep_reasoning);
        let status = response.get("status").and_then(Value::as_str).unwrap_or("");
        if calls.is_empty() && reply.trim().is_empty() && status != "incomplete" {
            // Only steered user messages survive an empty reply; an empty assistant item would poison the next call.
            items.extend(
                new_items
                    .into_iter()
                    .filter(|item| item.get("role").and_then(Value::as_str) == Some("user")),
            );
            empty_replies += 1;
            let fingerprint =
                transcript::save(session, &items, true).map_err(|source| Error::Write {
                    what: "transcript.json",
                    source,
                })?;
            emit(Event::TranscriptSaved {
                sha256: fingerprint.sha256,
            })?;
            if empty_replies >= EMPTY_REPLY_LIMIT {
                return Err(Error::EmptyReplies);
            }
            let wait = Duration::from_secs_f64(RETRY_DELAY_S);
            emit(Event::Retry {
                reason: "the model sent an empty reply".to_owned(),
                status: None,
                wait,
                attempt: empty_replies,
                detail: String::new(),
                layer: RetryLayer::Empty,
                max_retries: Some(EMPTY_REPLY_LIMIT - 1),
                retry_at: now_unix() + wait.as_secs_f64(),
                waiting_for_network: false,
            })?;
            if !pause(cancel, wait).await {
                return Ok(Report {
                    outcome: Outcome::Cancelled,
                    usage,
                });
            }
            continue;
        }
        empty_replies = 0;
        if !reply.is_empty() {
            emit(Event::Reply {
                turn,
                text: reply.clone(),
            })?;
        }
        items.extend(new_items);
        for (index, call) in calls.iter().enumerate() {
            if cancel.is_cancelled() {
                return Ok(Report {
                    outcome: Outcome::Cancelled,
                    usage,
                });
            }
            let call_number = index as u64 + 1;
            let name = call.name.clone();
            let displayed = name.as_deref().unwrap_or("None");
            let parsed = serde_json::from_str::<Value>(&call.arguments);
            let arguments = match &parsed {
                Ok(Value::Object(fields)) => Value::Object(fields.clone()),
                Ok(other) => other.clone(),
                Err(_) => json!({}),
            };
            emit(Event::ToolCall {
                turn,
                call: call_number,
                name: name.clone(),
                arguments,
            })?;
            let result = match call.invalid.as_deref() {
                Some(message) => ToolOutput::Text(message.to_owned()),
                None => match parsed {
                    Ok(Value::Object(args)) => match invalid_arguments(displayed, &args) {
                        Some(message) => ToolOutput::Text(message),
                        None if name.as_deref() == Some("bash") => {
                            let bash = Bash::new(session.to_path_buf(), config.clone());
                            let cancel = cancel.clone();
                            let mut hooks = hooks.clone();
                            let outcome = match tokio::task::spawn_blocking(move || {
                                bash.run(&args, turn, call_number, &mut hooks, &cancel)
                            })
                            .await
                            {
                                Ok(outcome) => outcome,
                                Err(error) => return Err(Error::Join(error)),
                            };
                            match outcome {
                                Ok(bash::Outcome::Refused(text)) => ToolOutput::Text(text),
                                Ok(bash::Outcome::Ran(run)) => ToolOutput::Bash(run),
                                Err(bash::Error::Cancelled) => {
                                    return Ok(Report {
                                        outcome: Outcome::Cancelled,
                                        usage,
                                    });
                                }
                                Err(error) => ToolOutput::Text(format!(
                                    "{displayed}: the tool call failed ({error})"
                                )),
                            }
                        }
                        None => ToolOutput::Text(format!("unknown tool {displayed}")),
                    },
                    Ok(_) => ToolOutput::Text(format!(
                        "{displayed}: arguments must be a JSON object; nothing was run"
                    )),
                    Err(error) => ToolOutput::Text(format!(
                        "{displayed}: arguments are not valid JSON ({error})"
                    )),
                },
            };
            items.push(provider.tool_result(&call.call_id, result.text().to_owned()));
            emit(Event::ToolResult {
                turn,
                call: call_number,
                name,
                output: result,
            })?;
        }
        let fingerprint =
            transcript::save(session, &items, true).map_err(|source| Error::Write {
                what: "transcript.json",
                source,
            })?;
        emit(Event::TranscriptSaved {
            sha256: fingerprint.sha256,
        })?;
        if calls.is_empty() && status != "incomplete" {
            return Ok(Report {
                outcome: Outcome::Done { reply },
                usage,
            });
        }
    }
}

fn setting<'a>(config: &'a Map<String, Value>, key: &'static str) -> Result<&'a str, Error> {
    config
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or(Error::Setting(key))
}

fn user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "the current user".to_owned())
}

fn session_name(session: &Path) -> String {
    session
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("freehand-session")
        .to_owned()
}

fn idle_timeout(config: &Map<String, Value>) -> Duration {
    let milliseconds = config
        .get("stream_idle_timeout_ms")
        .and_then(python_float)
        .unwrap_or(DEFAULT_IDLE_TIMEOUT_MS);
    Duration::from_millis(milliseconds.max(0.001) as u64)
}

fn python_float(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        Value::Bool(flag) => Some(f64::from(u8::from(*flag))),
        _ => None,
    }
}

fn complete(reply: &Value) -> bool {
    matches!(
        reply.get("status").and_then(Value::as_str),
        Some("completed" | "incomplete")
    ) && reply.get("output").is_none_or(Value::is_array)
}

fn usage_of(response: &Value) -> Usage {
    let usage = response.get("usage");
    Usage {
        input_tokens: count(usage, &["input_tokens"]),
        cached_tokens: count(usage, &["input_tokens_details", "cached_tokens"]),
        cache_write_tokens: count(usage, &["input_tokens_details", "cache_write_tokens"]),
        output_tokens: count(usage, &["output_tokens"]),
        reasoning_tokens: count(usage, &["output_tokens_details", "reasoning_tokens"]),
    }
}

fn count(usage: Option<&Value>, path: &[&str]) -> u64 {
    let mut value = usage;
    for key in path {
        value = value.and_then(|value| value.get(*key));
    }
    match value {
        Some(Value::Number(number)) => number
            .as_u64()
            .or_else(|| number.as_f64().map(|number| number.max(0.0) as u64))
            .unwrap_or(0),
        Some(Value::String(text)) => text
            .trim()
            .parse::<u64>()
            .or_else(|_| {
                text.trim()
                    .parse::<f64>()
                    .map(|number| number.max(0.0) as u64)
            })
            .unwrap_or(0),
        Some(Value::Bool(flag)) => u64::from(*flag),
        _ => 0,
    }
}

fn invalid_arguments(name: &str, args: &Map<String, Value>) -> Option<String> {
    if name != "bash" {
        return None;
    }
    if !args.get("command").is_some_and(Value::is_string) {
        let received = serde_json::to_string(&Value::Object(args.clone())).unwrap_or_default();
        let received: String = received.chars().take(500).collect();
        return Some(format!(
            "bash: missing or invalid argument(s) command; nothing was run. Received: {received}"
        ));
    }
    match args.get("timeout_s") {
        None | Some(Value::Null) | Some(Value::Number(_)) | Some(Value::Bool(_)) => None,
        Some(Value::String(text))
            if !text.trim().is_empty() && text.trim().chars().all(|c| c.is_ascii_digit()) =>
        {
            None
        }
        Some(_) => Some("bash: timeout_s must be a number of seconds; nothing was run".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn objects(items: Vec<Item>) -> Value {
        Value::Array(items.into_iter().map(Value::Object).collect())
    }

    #[test]
    fn digest_schema_keeps_signed_reasoning_text_and_calls() {
        let response = json!({
            "output": [
                {"type": "reasoning", "id": "unsigned", "summary": []},
                {"type": "reasoning", "id": "rs1", "summary": [], "encrypted_content": "enc1"},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "steered"}]},
                {"type": "message", "id": "msg1", "role": "assistant", "content": [
                    {"type": "output_text", "text": "hello "},
                    {"type": "output_text", "text": "world"}
                ]},
                {"type": "function_call", "id": "fc1", "call_id": "call1", "name": "bash", "arguments": ""},
                {"type": "custom_tool_call", "id": "x", "payload": "kept"}
            ]
        });
        let parsed = digest(&response, true);
        assert_eq!(
            objects(parsed.items),
            json!([
                {"type": "reasoning", "id": "rs1", "summary": [], "encrypted_content": "enc1"},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "steered"}]},
                {"type": "message", "id": "msg1", "role": "assistant", "content": [
                    {"type": "output_text", "text": "hello "},
                    {"type": "output_text", "text": "world"}
                ]},
                {"type": "function_call", "id": "fc1", "call_id": "call1", "name": "bash", "arguments": ""},
                {"type": "custom_tool_call", "id": "x", "payload": "kept"}
            ])
        );
        assert_eq!(parsed.reply, "hello world");
        assert_eq!(
            parsed.calls,
            vec![Call {
                call_id: json!("call1"),
                name: Some("bash".to_owned()),
                arguments: "{}".to_owned(),
            }]
        );
        assert!(
            digest(&response, false)
                .items
                .iter()
                .all(|item| item.get("type").and_then(Value::as_str) != Some("reasoning"))
        );
    }

    #[test]
    fn refusal_schema_accepts_the_top_level_and_message_forms() {
        let top = json!({"refusal": {"type": "refusal", "category": "cyber"}, "output": []});
        assert_eq!(
            refusal(&top),
            Some(Refusal {
                category: Some("cyber".to_owned())
            })
        );
        assert_eq!(
            refusal(&json!({
                "output": [{"type": "message", "role": "assistant", "content": [
                    {"type": "refusal", "refusal": "Declined."}
                ]}]
            })),
            Some(Refusal { category: None })
        );
        assert_eq!(
            refusal(&json!({"output": [{"type": "message", "content": [
                {"type": "output_text", "text": "ok"}
            ]}]})),
            None
        );
        assert_eq!(
            Refusal {
                category: Some("cyber".to_owned())
            }
            .message(),
            "the model's safety classifier declined this turn (cyber); nothing from that response was kept or run"
        );
    }
}
