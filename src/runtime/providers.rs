//! Provider-neutral stream failures, retry hints and JSON-reply validation, ported from
//! `freehand/runtime/providers.py`.
//!
//! HTTP requests, timeouts, WebSocket transport and retry scheduling stay out of this slice: callers match
//! [`StreamError`] to decide whether an attempt may be retried.

pub mod anthropic;
pub mod anthropic_stream;
pub mod chat;
pub mod chat_stream;
pub mod copilot;
pub mod http;
pub mod responses;
pub mod responses_stream;
pub mod responses_ws;
pub mod transcode;

use std::borrow::Cow;
use std::fmt;
use std::io;

use serde_json::{Value, json};

/// Sniff a supported image format before using bytes supplied by a file or a tool.
pub(crate) fn image_mime(data: &[u8]) -> &'static str {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        "image/gif"
    } else if data.starts_with(b"RIFF") && data.get(8..12).is_some_and(|chunk| chunk == b"WEBP") {
        "image/webp"
    } else {
        ""
    }
}

/// The stream reported a failure (`response.failed` or an `error` event) after the HTTP 200.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamFailure {
    pub code: Option<String>,
    pub body: String,
    /// Seconds from the body's `error.retry_after_ms`, clamped at zero; `None` when absent or unusable.
    pub retry_after: Option<f64>,
}

impl StreamFailure {
    pub fn new(code: Option<String>, body: impl Into<String>) -> Self {
        let body = body.into();
        let retry_after = embedded_retry_after(&body);
        Self {
            code,
            body,
            retry_after,
        }
    }
}

impl fmt::Display for StreamFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = self
            .code
            .as_deref()
            .filter(|code| !code.is_empty())
            .unwrap_or("error");
        write!(formatter, "{code}: {}", truncate_chars(&self.body, 2000))
    }
}

/// The stream ended before its final event; the request did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInterrupted(pub String);

impl StreamInterrupted {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for StreamInterrupted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Why a streamed call has no result. The variants separate what downstream retry logic may treat differently:
/// an API failure (with its own code), an interrupted stream, and a transport read error.
#[derive(Debug)]
pub enum StreamError {
    Failure(StreamFailure),
    Interrupted(StreamInterrupted),
    Io(io::Error),
}

impl StreamError {
    /// Server advice for a retry delay, when the API sent one.
    pub fn retry_after(&self) -> Option<f64> {
        match self {
            Self::Failure(failure) => failure.retry_after,
            Self::Interrupted(_) | Self::Io(_) => None,
        }
    }
}

impl From<StreamFailure> for StreamError {
    fn from(failure: StreamFailure) -> Self {
        Self::Failure(failure)
    }
}

impl From<StreamInterrupted> for StreamError {
    fn from(interrupted: StreamInterrupted) -> Self {
        Self::Interrupted(interrupted)
    }
}

impl From<io::Error> for StreamError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl fmt::Display for StreamError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failure(failure) => failure.fmt(formatter),
            Self::Interrupted(interrupted) => interrupted.fmt(formatter),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for StreamError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Failure(_) | Self::Interrupted(_) => None,
        }
    }
}

/// A non-streamed reply that came with HTTP 200. Some services report failures in a 200 body, and a connection cut
/// short can leave a body that parses but is not a finished response: an `error` body is a [`StreamFailure`],
/// and anything `complete` rejects is a [`StreamInterrupted`], so the call is retried rather than a partial reply
/// kept in the transcript.
pub fn check_json_reply(
    data: Value,
    complete: impl FnOnce(&Value) -> bool,
) -> Result<Value, StreamError> {
    let Value::Object(_) = &data else {
        return Err(StreamInterrupted::new(format!(
            "the API returned {} instead of a response object",
            python_type_name(&data)
        ))
        .into());
    };
    if let Some(error) = data.get("error").filter(|error| truthy(error)) {
        let error = match error {
            Value::Object(_) => error.clone(),
            other => json!({"message": python_str(other)}),
        };
        let code = ["code", "type"]
            .into_iter()
            .filter_map(|key| error.get(key))
            .find(|value| truthy(value))
            .map(python_str);
        return Err(StreamFailure::new(code, json_dumps(&json!({"error": error}))).into());
    }
    if !complete(&data) {
        return Err(StreamInterrupted::new(format!(
            "the API returned an unfinished response: {}",
            truncate_chars(&json_dumps(&data), 500)
        ))
        .into());
    }
    Ok(data)
}

/// Seconds from a numeric `Retry-After` value (`"600"`, `"0"`), clamped at zero; non-finite values are unusable.
///
/// Only the numeric form is needed for embedded `retry_after_ms` hints. The HTTP-date form of a real
/// `Retry-After` header belongs to the HTTP layer, which is outside this slice.
pub fn retry_after(raw: Option<&str>) -> Option<f64> {
    clamp_retry_after(raw?.trim().parse().ok()?)
}

fn clamp_retry_after(seconds: f64) -> Option<f64> {
    seconds.is_finite().then(|| seconds.max(0.0))
}

/// `StreamFailure` reads its hint the way Python does: the truthy `error` object (or the body itself) may carry
/// `retry_after_ms`, and a hint that does not convert or is not finite is ignored.
fn embedded_retry_after(body: &str) -> Option<f64> {
    let data: Value = serde_json::from_str(body).ok()?;
    let object = data.as_object()?;
    let error = match object.get("error") {
        Some(error) if truthy(error) => error,
        _ => &data,
    };
    let milliseconds = match error.get("retry_after_ms")? {
        Value::Number(number) => number.as_f64()?,
        Value::String(raw) => raw.trim().parse::<f64>().ok()?,
        Value::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        _ => return None,
    };
    clamp_retry_after(milliseconds / 1000.0)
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

/// A LiteLLM gateway uses the first matching account prefix in configuration order.
pub fn deployment<'a>(model: &'a str, accounts: Option<&Value>) -> Cow<'a, str> {
    let Some(accounts) = accounts.and_then(Value::as_object) else {
        return Cow::Borrowed(model);
    };
    for (prefix, account) in accounts {
        if prefix.is_empty() || !truthy(account) {
            continue;
        }
        let Some(suffix) = model
            .strip_prefix(prefix.as_str())
            .filter(|suffix| !suffix.is_empty())
        else {
            continue;
        };
        let prefix = prefix.trim_end_matches('-');
        let account = account
            .as_str()
            .map_or_else(|| Cow::Owned(python_str(account)), Cow::Borrowed);
        return Cow::Owned(format!("{prefix}/{suffix}@{account}"));
    }
    Cow::Borrowed(model)
}

fn python_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(number) if number.is_i64() || number.is_u64() => "int",
        Value::Number(_) => "float",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `str(value)` as Python would render it in an error message.
fn python_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".to_owned(),
        Value::Bool(flag) => if *flag { "True" } else { "False" }.to_owned(),
        Value::Number(number) => number.to_string(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(python_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(key, value)| format!("{}: {}", python_quoted(key), python_repr(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn python_repr(value: &Value) -> String {
    match value {
        Value::String(text) => python_quoted(text),
        other => python_str(other),
    }
}

fn python_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// Python's `json.dumps` inserts spaces; consumers parse this JSON, so the compact form is equivalent.
pub(super) fn json_dumps(value: &Value) -> String {
    serde_json::to_string(value).expect("a JSON value always serializes")
}

fn truncate_chars(text: &str, limit: usize) -> &str {
    &text[..text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(end, _)| end)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn retry_after_clamps_and_rejects_non_finite_values() {
        assert_eq!(retry_after(Some("600")), Some(600.0));
        assert_eq!(retry_after(Some("0")), Some(0.0));
        assert_eq!(retry_after(Some("-5")), Some(0.0));
        for value in ["nan", "inf", "-inf", "invalid", ""] {
            assert_eq!(retry_after(Some(value)), None);
        }
        assert_eq!(retry_after(None), None);
    }

    #[test]
    fn stream_failure_reads_embedded_retry_hints_like_python() {
        let hint = |body: &str| StreamFailure::new(None, body).retry_after;
        assert_eq!(hint(r#"{"error":{"retry_after_ms":0}}"#), Some(0.0));
        assert_eq!(hint(r#"{"error":{"retry_after_ms":650000}}"#), Some(650.0));
        assert_eq!(hint(r#"{"error":{"retry_after_ms":"2500"}}"#), Some(2.5));
        assert_eq!(hint(r#"{"error":{"retry_after_ms":-500}}"#), Some(0.0));
        assert_eq!(hint(r#"{"error":{"retry_after_ms":"nan"}}"#), None);
        assert_eq!(hint(r#"{"error":{"retry_after_ms":null}}"#), None);
        assert_eq!(hint(r#"{"retry_after_ms":1000}"#), Some(1.0));
        assert_eq!(hint(r#"{"error":{},"retry_after_ms":2000}"#), Some(2.0));
        assert_eq!(
            hint(r#"{"error":{"retry_after_ms":1000},"retry_after_ms":9000}"#),
            Some(1.0)
        );
        assert_eq!(hint(r#"{"error":{"message":"busy"}}"#), None);
        assert_eq!(hint("not json"), None);
        assert_eq!(hint("[1]"), None);
    }

    #[test]
    fn stream_failure_message_truncates_the_body_and_names_anonymous_errors() {
        let failure = StreamFailure::new(Some("busy".to_owned()), "a".repeat(2500));
        assert_eq!(failure.to_string(), format!("busy: {}", "a".repeat(2000)));
        let anonymous = StreamFailure::new(None, "cut".to_owned());
        assert_eq!(anonymous.to_string(), "error: cut");
        assert_eq!(StreamError::from(anonymous).retry_after(), None);
        let hinted = StreamFailure::new(None, r#"{"error":{"retry_after_ms":1500}}"#);
        assert_eq!(StreamError::from(hinted).retry_after(), Some(1.5));
    }

    #[test]
    fn json_reply_passes_a_complete_object_through() {
        let data = json!({"status": "completed", "output": []});
        let checked = check_json_reply(data.clone(), |reply| {
            reply["status"] == "completed" && reply["output"].is_array()
        })
        .expect("complete reply");
        assert_eq!(checked, data);
    }

    #[test]
    fn json_reply_rejects_non_objects_with_python_type_names() {
        for (value, name) in [
            (json!(null), "NoneType"),
            (json!(true), "bool"),
            (json!(1), "int"),
            (json!(1.5), "float"),
            (json!("body"), "str"),
            (json!([1]), "list"),
        ] {
            let error = check_json_reply(value, |_| true).expect_err("not a response object");
            let StreamError::Interrupted(interrupted) = error else {
                panic!("expected an interruption");
            };
            assert_eq!(
                interrupted.0,
                format!("the API returned {name} instead of a response object")
            );
        }
    }

    #[test]
    fn json_reply_wraps_service_errors_and_prefers_code_over_type() {
        let service_error = json!({"type": "invalid_request_error", "code": "", "message": "bad"});
        let error = check_json_reply(json!({"error": service_error.clone()}), |_| true)
            .expect_err("error body");
        let StreamError::Failure(failure) = error else {
            panic!("expected a stream failure");
        };
        assert_eq!(failure.code.as_deref(), Some("invalid_request_error"));
        let body: Value = serde_json::from_str(&failure.body).expect("body is JSON");
        assert_eq!(body, json!({"error": service_error}));
    }

    #[test]
    fn json_reply_turns_an_opaque_error_into_a_message() {
        let error =
            check_json_reply(json!({"error": ["overloaded"]}), |_| true).expect_err("error body");
        let StreamError::Failure(failure) = error else {
            panic!("expected a stream failure");
        };
        assert_eq!(failure.code, None);
        let body: Value = serde_json::from_str(&failure.body).expect("body is JSON");
        assert_eq!(body, json!({"error": {"message": "['overloaded']"}}));
    }

    #[test]
    fn json_reply_ignores_falsy_error_fields() {
        for data in [
            json!({"error": null, "status": "completed"}),
            json!({"error": "", "status": "completed"}),
            json!({"error": {}, "status": "completed"}),
            json!({"error": [], "status": "completed"}),
        ] {
            let checked = check_json_reply(data.clone(), |reply| reply["status"] == "completed")
                .expect("falsy error is not a failure");
            assert_eq!(checked, data);
        }
    }

    #[test]
    fn json_reply_interrupts_an_unfinished_response_and_truncates_it() {
        let data = json!({"status": "in_progress", "noise": "x".repeat(2000)});
        let error = check_json_reply(data, |_| false).expect_err("unfinished response");
        let StreamError::Interrupted(interrupted) = error else {
            panic!("expected an interruption");
        };
        let details = interrupted
            .0
            .strip_prefix("the API returned an unfinished response: ")
            .expect("message prefix");
        assert_eq!(details.chars().count(), 500);
    }
}
