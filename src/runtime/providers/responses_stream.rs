//! Reducer for the streamed Responses API, ported from `read_stream` in `freehand/runtime/providers.py`.
//!
//! Wire items and the final response stay [`Value`]s so unknown fields (encrypted reasoning, vendor extras) survive
//! unchanged. Output items are ordered by `output_index`, and nothing is returned unless a terminal
//! `response.completed` or `response.incomplete` event arrived.

use std::io::BufRead;

use serde_json::{Map, Value, json};

use super::{StreamError, StreamFailure, StreamInterrupted, json_dumps, python_str, truthy};
use crate::runtime::sse::SseEvents;

/// Assemble a streamed Responses call into the response object a non-streamed call returns.
///
/// `listener` sees every successfully parsed event before the reducer acts on it. An `[DONE]` marker, a malformed
/// event, or any EOF before the final event leaves an interruption, never a partial response.
pub fn read_stream(
    reader: impl BufRead,
    mut listener: impl FnMut(&str, &Value),
) -> Result<Value, StreamError> {
    let mut items: Vec<(i64, Value)> = Vec::new();
    for event in SseEvents::new(reader) {
        let event = event.map_err(StreamError::Io)?;
        if event.data.trim() == "[DONE]" {
            break;
        }
        let Ok(mut data) = serde_json::from_str::<Value>(&event.data) else {
            continue;
        };
        let kind = data
            .get("type")
            .and_then(Value::as_str)
            .filter(|kind| !kind.is_empty())
            .or(event.event.as_deref())
            .unwrap_or("");
        listener(kind, &data);
        if kind == "response.output_item.done" {
            if data.get("item").is_some_and(Value::is_object) {
                let index = data
                    .get("output_index")
                    .map_or(Some(items.len() as i64), python_int);
                let Some(index) = index else {
                    return Err(StreamInterrupted::new("invalid response output index").into());
                };
                items.push((index, data["item"].take()));
            }
        } else if kind == "response.completed" || kind == "response.incomplete" {
            let mut final_response = match data.get_mut("response").map(Value::take) {
                Some(response @ Value::Object(_)) => response,
                _ => Value::Object(Map::new()),
            };
            if !items.is_empty() {
                items.sort_by_key(|(index, _)| *index);
                final_response["output"] =
                    Value::Array(items.into_iter().map(|(_, item)| item).collect());
            }
            return Ok(final_response);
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
            return Err(StreamFailure::new(code, event.data).into());
        }
    }
    Err(StreamInterrupted::new("the stream ended before response.completed").into())
}

/// Python's `int()` for the values a stream can carry; `None` when the value has no numeric reading.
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

#[cfg(test)]
mod tests {
    use super::read_stream;
    use crate::runtime::providers::{StreamError, StreamFailure};
    use serde_json::{Value, json};
    use std::io::{BufReader, Cursor, ErrorKind, Read};

    fn sse_bytes(events: &[Value]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for event in events {
            let kind = event
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("message");
            bytes.extend_from_slice(format!("event: {kind}\ndata: {event}\n\n").as_bytes());
        }
        bytes
    }

    fn read(events: &[Value]) -> Result<Value, StreamError> {
        read_stream(Cursor::new(sse_bytes(events)), |_, _| {})
    }

    fn failure(result: Result<Value, StreamError>) -> StreamFailure {
        match result {
            Err(StreamError::Failure(failure)) => failure,
            other => panic!("expected a stream failure, got {other:?}"),
        }
    }

    #[test]
    fn assembles_output_items_by_index_and_keeps_opaque_fields() {
        let later = json!({
            "type": "message", "id": "msg_later", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "text": "later", "annotations": []}],
            "vendor_extra": {"nested": [1, {"keep": true}]},
        });
        let earlier = json!({
            "type": "function_call", "id": "fc_early", "call_id": "call_early", "name": "bash",
            "arguments": "{\"command\":\"pwd\"}", "status": "completed", "opaque": "kept",
        });
        let middle = json!({
            "type": "reasoning", "id": "rs_middle",
            "summary": [{"type": "summary_text", "text": "thought"}],
            "encrypted_content": "encrypted", "content": null,
        });
        let final_response = json!({
            "id": "resp_1", "status": "completed", "model": "gpt-test",
            "usage": {"input_tokens": 10, "input_tokens_details": {"cached_tokens": 4}, "output_tokens": 5},
            "output": [], "opaque_final": {"nested": ["kept", {"x": 1}]},
        });
        let events = [
            json!({"type": "response.created", "response": {"id": "resp_1", "status": "in_progress"}}),
            json!({"type": "response.output_item.done", "output_index": 2, "item": later.clone()}),
            json!({"type": "response.output_text.delta", "output_index": 2, "delta": "later"}),
            json!({"type": "response.output_item.done", "output_index": 0, "item": earlier.clone()}),
            json!({"type": "response.output_item.done", "output_index": 1, "item": middle.clone()}),
            json!({"type": "response.completed", "response": final_response.clone()}),
        ];
        let out = read(&events).expect("completed stream");
        assert_eq!(out["output"], json!([earlier, middle, later]));
        assert_eq!(out["status"], "completed");
        assert_eq!(out["model"], "gpt-test");
        assert_eq!(out["usage"], final_response["usage"]);
        assert_eq!(out["opaque_final"], final_response["opaque_final"]);
    }

    #[test]
    fn completed_without_output_items_keeps_the_inline_response_output() {
        let inline =
            json!([{"type": "message", "id": "msg_inline", "role": "assistant", "content": []}]);
        let events = [json!({
            "type": "response.completed",
            "response": {"status": "completed", "output": inline.clone()},
        })];
        let out = read(&events).expect("completed stream");
        assert_eq!(out["output"], inline);
    }

    #[test]
    fn incomplete_final_response_returns_the_assembled_items() {
        let item = json!({"type": "message", "id": "msg", "role": "assistant", "content": []});
        let events = [
            json!({"type": "response.output_item.done", "output_index": 0, "item": item.clone()}),
            json!({"type": "response.incomplete", "response": {
                "id": "resp", "status": "incomplete",
                "incomplete_details": {"reason": "max_output_tokens"}, "output": [],
            }}),
        ];
        let out = read(&events).expect("incomplete stream");
        assert_eq!(out["status"], "incomplete");
        assert_eq!(out["output"], json!([item]));
    }

    #[test]
    fn listener_sees_parsed_events_in_order_and_unknown_payload_fields() {
        let raw = concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp\"}}\n\n",
            "event: response.reasoning_summary_text.delta\n",
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"think\",\"vendor\":{\"x\":1}}\n\n",
            ": keepalive\n\n",
            "data: not-json\n\n",
            "event: pong\n",
            "data: {\"n\":1}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n",
            "event: response.created\n",
            "data: {\"type\":\"response.created\"}\n\n",
        );
        let mut seen: Vec<(String, Value)> = Vec::new();
        let out = read_stream(Cursor::new(raw.as_bytes()), |kind, data| {
            seen.push((kind.to_owned(), data.clone()));
        })
        .expect("completed stream");
        let kinds: Vec<&str> = seen.iter().map(|(kind, _)| kind.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "response.created",
                "response.reasoning_summary_text.delta",
                "pong",
                "response.completed"
            ]
        );
        assert_eq!(
            seen[1].1,
            json!({
                "type": "response.reasoning_summary_text.delta",
                "delta": "think",
                "vendor": {"x": 1},
            })
        );
        assert_eq!(seen[2].1, json!({"n": 1}));
        assert_eq!(out, json!({"status": "completed", "output": []}));
    }

    #[test]
    fn response_failed_reports_structured_error_and_embedded_retry_hint() {
        let service_error = json!({
            "code": "server_overloaded", "message": "busy", "retry_after_ms": 2500,
        });
        let events = [json!({"type": "response.failed", "response": {
            "id": "resp", "status": "failed", "error": service_error.clone(),
        }})];
        let failure = failure(read(&events));
        assert_eq!(failure.code.as_deref(), Some("server_overloaded"));
        assert_eq!(failure.retry_after, Some(2.5));
        let body: Value = serde_json::from_str(&failure.body).expect("body is JSON");
        assert_eq!(body, json!({"error": service_error}));
    }

    #[test]
    fn response_failed_without_an_error_object_uses_an_empty_wrapper() {
        let events = [json!({
            "type": "response.failed",
            "response": {"id": "resp", "status": "failed"},
        })];
        let failure = failure(read(&events));
        assert_eq!(failure.code, None);
        assert_eq!(failure.retry_after, None);
        let body: Value = serde_json::from_str(&failure.body).expect("body is JSON");
        assert_eq!(body, json!({"error": {}}));
    }

    #[test]
    fn error_event_keeps_the_raw_body_and_prefers_the_top_level_code() {
        let data = concat!(
            "{\"type\":\"error\",\"code\":\"top\",",
            "\"error\":{\"code\":\"nested\",\"message\":\"busy\",\"retry_after_ms\":1500}}"
        );
        let raw = format!("event: error\ndata: {data}\n\n");
        let failure = failure(read_stream(Cursor::new(raw.as_bytes()), |_, _| {}));
        assert_eq!(failure.code.as_deref(), Some("top"));
        assert_eq!(failure.body, data);
        assert_eq!(failure.retry_after, Some(1.5));
    }

    #[test]
    fn error_event_falls_back_to_the_nested_code() {
        let data = r#"{"type":"error","error":{"code":"nested"}}"#;
        let raw = format!("event: error\ndata: {data}\n\n");
        let failure = failure(read_stream(Cursor::new(raw.as_bytes()), |_, _| {}));
        assert_eq!(failure.code.as_deref(), Some("nested"));
        assert_eq!(failure.body, data);
    }

    #[test]
    fn truncation_done_marker_and_malformed_json_never_return_partial_output() {
        let item = json!({"type": "message", "id": "msg", "role": "assistant", "content": []});
        let events =
            [json!({"type": "response.output_item.done", "output_index": 0, "item": item})];
        let error = read(&events).expect_err("EOF before the terminal event");
        assert!(matches!(error, StreamError::Interrupted(_)));

        let error = read_stream(Cursor::new(&b"data: [DONE] \n\n"[..]), |_, _| {})
            .expect_err("done marker without a response");
        assert!(matches!(error, StreamError::Interrupted(_)));

        let raw = &b"data: {broken\n\ndata: [DONE]\n\n"[..];
        let error =
            read_stream(Cursor::new(raw), |_, _| {}).expect_err("malformed JSON is not a response");
        assert!(matches!(error, StreamError::Interrupted(_)));
    }

    #[test]
    fn transport_read_errors_are_not_api_failures() {
        struct ResetAfter {
            bytes: Vec<u8>,
            offset: usize,
        }

        impl Read for ResetAfter {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                if self.offset == self.bytes.len() {
                    return Err(std::io::Error::new(
                        ErrorKind::ConnectionReset,
                        "stream reset",
                    ));
                }
                let count = buffer.len().min(self.bytes.len() - self.offset);
                buffer[..count].copy_from_slice(&self.bytes[self.offset..self.offset + count]);
                self.offset += count;
                Ok(count)
            }
        }

        let item = json!({"type": "message", "id": "msg", "role": "assistant", "content": []});
        let bytes = sse_bytes(&[json!({
            "type": "response.output_item.done", "output_index": 0, "item": item,
        })]);
        let error = read_stream(BufReader::new(ResetAfter { bytes, offset: 0 }), |_, _| {})
            .expect_err("the transport cut the stream");
        match error {
            StreamError::Io(error) => assert_eq!(error.kind(), ErrorKind::ConnectionReset),
            other => panic!("expected a transport error, got {other:?}"),
        }
    }

    #[test]
    fn malformed_explicit_output_index_does_not_reorder_items_into_a_success() {
        let bytes = sse_bytes(&[
            json!({"type": "response.output_item.done", "output_index": null, "item": {"id": "x"}}),
            json!({"type": "response.completed", "response": {"status": "completed"}}),
        ]);
        assert!(matches!(
            read_stream(Cursor::new(bytes), |_, _| {}),
            Err(StreamError::Interrupted(_))
        ));
    }
}
