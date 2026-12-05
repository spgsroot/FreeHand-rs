//! Reducer for the streamed OpenAI-compatible Chat Completions API, ported from `Chat.read_stream` in
//! `freehand/runtime/providers.py`.
//!
//! Chunks, the assembled assistant message and usage stay [`Value`]s so vendor extras (encrypted reasoning,
//! Gemini tool signatures, cost) survive unchanged. A stream is only a result when `[DONE]` arrived or a chunk
//! carried a finish reason; a connection cut before either is an interruption, and an error chunk is a
//! [`super::StreamFailure`].

use std::collections::BTreeMap;
use std::io::BufRead;

use serde_json::{Map, Value, json};

use super::{StreamError, StreamInterrupted, check_json_reply, python_str, truthy};
use crate::runtime::sse::SseEvents;

/// Assemble a streamed Chat Completions call into the response object a non-streamed call returns.
///
/// `listener` sees the Responses-style progress events in stream order: a reasoning part opens on the first
/// reasoning delta, deltas follow, and the final `done`/`completed` events are emitted only once the stream is
/// known to be complete. An `[DONE]` marker, a finish reason or an error ends the loop; anything else is an
/// interruption, never a partial reply.
pub fn read_stream(
    reader: impl BufRead,
    mut listener: impl FnMut(&str, &Value),
) -> Result<Value, StreamError> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut model = None;
    let mut finish: Option<Value> = None;
    let mut reasoning_details: Vec<Value> = Vec::new();
    let mut calls: BTreeMap<i64, Value> = BTreeMap::new();
    let mut usage_value = Value::Object(Map::new());
    let mut done = false;
    let mut started_reasoning = false;
    let mut refused = false;

    for event in SseEvents::new(reader) {
        let event = event.map_err(StreamError::Io)?;
        if event.data.trim() == "[DONE]" {
            done = true;
            break;
        }
        let Ok(Value::Object(mut chunk)) = serde_json::from_str::<Value>(&event.data) else {
            continue;
        };
        if chunk.get("error").is_some_and(truthy) {
            // A chunk that carries an error is the same reply body check_json_reply already converts.
            let failure = check_json_reply(Value::Object(chunk), |_| true)
                .expect_err("an error chunk is a stream failure");
            return Err(failure);
        }
        if let Some(value) = chunk.remove("model")
            && truthy(&value)
        {
            model = Some(value);
        }
        if let Some(value) = chunk.remove("usage")
            && truthy(&value)
        {
            usage_value = value;
        }
        let Some(Value::Array(choices)) = chunk.remove("choices") else {
            continue;
        };
        for choice in choices {
            let Value::Object(mut choice) = choice else {
                continue;
            };
            let mut delta = match choice.remove("delta") {
                Some(Value::Object(delta)) => delta,
                _ => Map::new(),
            };
            if let Some(refusal) = delta.get("refusal") {
                refused |= truthy(refusal);
            }
            if let Some(details) = delta.remove("reasoning_details") {
                merge_stream_list(&mut reasoning_details, details);
            }
            if let Some(Value::String(piece)) = delta
                .get("reasoning_content")
                .filter(|piece| truthy(piece))
                .or_else(|| delta.get("reasoning").filter(|piece| truthy(piece)))
            {
                if !started_reasoning {
                    started_reasoning = true;
                    listener("response.reasoning_summary_part.added", &json!({}));
                }
                reasoning.push_str(piece);
                listener(
                    "response.reasoning_summary_text.delta",
                    &json!({"delta": piece}),
                );
            }
            if let Some(Value::String(piece)) = delta.get("content").filter(|piece| truthy(piece)) {
                content.push_str(piece);
                listener("response.output_text.delta", &json!({"delta": piece}));
            }
            if let Some(Value::Array(tool_calls)) = delta.remove("tool_calls") {
                for tool_call in tool_calls {
                    apply_tool_call_delta(&mut calls, tool_call);
                }
            }
            if let Some(reason) = choice.remove("finish_reason")
                && truthy(&reason)
            {
                finish = Some(reason);
            }
        }
    }

    if !done && finish.is_none() {
        return Err(StreamInterrupted::new("the stream ended before its final chunk").into());
    }
    let done_event = json!({});
    if started_reasoning {
        listener("response.reasoning_summary_part.done", &done_event);
    }
    listener("response.output_item.done", &done_event);
    listener("response.completed", &done_event);

    let mut message = Map::new();
    message.insert("role".to_owned(), Value::String("assistant".to_owned()));
    message.insert(
        "content".to_owned(),
        if !content.is_empty() {
            Value::String(content)
        } else if calls.is_empty() {
            Value::Null
        } else {
            Value::String(String::new())
        },
    );
    if !calls.is_empty() {
        let mut tool_calls = Vec::with_capacity(calls.len());
        for (position, (_, mut call)) in calls.into_iter().enumerate() {
            if call.get("id").is_none_or(|id| !truthy(id)) {
                call["id"] = Value::String(format!("call_{position}"));
            }
            tool_calls.push(call);
        }
        message.insert("tool_calls".to_owned(), Value::Array(tool_calls));
    }
    if !reasoning.is_empty() {
        message.insert("reasoning_content".to_owned(), Value::String(reasoning));
    }
    if !reasoning_details.is_empty() {
        message.insert(
            "reasoning_details".to_owned(),
            Value::Array(reasoning_details),
        );
    }

    let finish_reason = finish.as_ref().and_then(Value::as_str);
    let length_finish = finish_reason == Some("length");
    let mut response = Map::new();
    response.insert("output".to_owned(), Value::Object(message));
    response.insert("usage".to_owned(), usage(&usage_value));
    response.insert("model".to_owned(), model.unwrap_or(Value::Null));
    response.insert(
        "status".to_owned(),
        json!(if length_finish {
            "incomplete"
        } else {
            "completed"
        }),
    );
    response.insert(
        "refusal".to_owned(),
        if refused || finish_reason == Some("content_filter") {
            json!({"type": "refusal"})
        } else {
            Value::Null
        },
    );
    response.insert(
        "incomplete_details".to_owned(),
        if length_finish {
            json!({"reason": "length"})
        } else {
            Value::Null
        },
    );
    Ok(Value::Object(response))
}

/// Usage in the Responses shape: prompt and completion counts, the cache split, reasoning tokens and an optional
/// vendor cost. Falsy fields fall back the way `or 0` does in Python, including the `prompt_cache_hit_tokens`
/// fallback for a missing `cached_tokens`.
pub fn usage(raw: &Value) -> Value {
    let details = raw
        .get("prompt_tokens_details")
        .filter(|value| truthy(value));
    let cached = details
        .and_then(|details| details.get("cached_tokens"))
        .filter(|value| truthy(value))
        .or_else(|| {
            raw.get("prompt_cache_hit_tokens")
                .filter(|value| truthy(value))
        })
        .and_then(python_int)
        .unwrap_or(0);
    let written = details
        .and_then(|details| details.get("cache_write_tokens"))
        .filter(|value| truthy(value))
        .and_then(python_int)
        .unwrap_or(0);
    let reasoning = raw
        .get("completion_tokens_details")
        .filter(|value| truthy(value))
        .and_then(|details| details.get("reasoning_tokens"))
        .filter(|value| truthy(value))
        .and_then(python_int)
        .unwrap_or(0);
    let mut mapped = json!({
        "input_tokens": raw.get("prompt_tokens").filter(|value| truthy(value)).and_then(python_int).unwrap_or(0),
        "input_tokens_details": {"cached_tokens": cached, "cache_write_tokens": written},
        "output_tokens": raw.get("completion_tokens").filter(|value| truthy(value)).and_then(python_int).unwrap_or(0),
        "output_tokens_details": {"reasoning_tokens": reasoning},
    });
    if let Some(Value::Number(number)) = raw.get("cost")
        && let Some(cost) = number.as_f64()
    {
        mapped["cost_usd"] = Value::from(cost);
    }
    mapped
}

/// Accumulate streamed indexed dicts (OpenRouter `reasoning_details` and similar vendor lists).
///
/// An item merges into the accumulator slot with the same non-negative `index` and `type`; `text`, `summary`,
/// `data` and `signature` concatenate, other non-null fields replace, and absent fields stay. Everything else
/// is appended in arrival order without copying.
fn merge_stream_list(acc: &mut Vec<Value>, incoming: Value) {
    let Value::Array(items) = incoming else {
        return;
    };
    for item in items {
        let Value::Object(fields) = item else {
            continue;
        };
        let position = match fields.get("index") {
            Some(Value::Number(number)) => number
                .as_i64()
                .and_then(|index| usize::try_from(index).ok()),
            Some(Value::Bool(flag)) => Some(if *flag { 1 } else { 0 }),
            _ => None,
        };
        let mergeable = position.is_some_and(|position| {
            position < acc.len() && acc[position].get("type") == fields.get("type")
        });
        let Some(position) = position.filter(|_| mergeable) else {
            acc.push(Value::Object(fields));
            continue;
        };
        let Value::Object(existing) = &mut acc[position] else {
            acc.push(Value::Object(fields));
            continue;
        };
        for (key, value) in fields {
            let text_field = matches!(key.as_str(), "text" | "summary" | "data" | "signature");
            match value {
                Value::String(piece) if text_field => {
                    let mut joined = match existing.get(&key) {
                        Some(previous) if truthy(previous) => python_str(previous),
                        _ => String::new(),
                    };
                    joined.push_str(&piece);
                    existing.insert(key, Value::String(joined));
                }
                Value::Null => {}
                value => {
                    existing.insert(key, value);
                }
            }
        }
    }
}

/// Fold one streamed tool-call delta into its index slot. Ids and names accumulate, `extra_content`-style vendor
/// objects merge shallowly, and the default slot keeps the wire order stable until the map is read sorted.
fn apply_tool_call_delta(calls: &mut BTreeMap<i64, Value>, tool_call: Value) {
    let Value::Object(mut tool_call) = tool_call else {
        return;
    };
    let index = tool_call
        .get("index")
        .and_then(python_int)
        .unwrap_or(calls.len() as i64);
    let slot = calls.entry(index).or_insert_with(
        || json!({"id": null, "type": "function", "function": {"name": "", "arguments": ""}}),
    );
    if let Some(id) = tool_call.remove("id").filter(truthy) {
        slot["id"] = id;
    }
    let mut function = match tool_call.remove("function") {
        Some(Value::Object(function)) => function,
        _ => Map::new(),
    };
    append_stream_text(&mut slot["function"]["name"], function.remove("name"));
    append_stream_text(
        &mut slot["function"]["arguments"],
        function.remove("arguments"),
    );
    let Value::Object(slot) = slot else {
        return;
    };
    for (key, value) in tool_call {
        if matches!(key.as_str(), "index" | "type") || value.is_null() {
            continue;
        }
        match (slot.get_mut(&key), value) {
            (Some(Value::Object(existing)), Value::Object(incoming)) => existing.extend(incoming),
            (_, value) => {
                slot.insert(key, value);
            }
        }
    }
}

fn append_stream_text(target: &mut Value, piece: Option<Value>) {
    if let Some(Value::String(piece)) = piece
        && let Value::String(target) = target
    {
        target.push_str(&piece);
    }
}

/// Python's `int()` for the values token counts and tool indexes can carry; `None` when it has no numeric reading.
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
    use super::*;
    use crate::runtime::providers::StreamError;
    use serde_json::{Value, json};
    use std::io::Cursor;

    fn sse_bytes(events: &[Value]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for event in events {
            bytes.extend_from_slice(format!("data: {event}\n\n").as_bytes());
        }
        bytes
    }

    fn finish_with_done(events: &[Value]) -> Vec<u8> {
        let mut bytes = sse_bytes(events);
        bytes.extend_from_slice(b"data: [DONE]\n\n");
        bytes
    }

    #[test]
    fn stream_accumulates_reasoning_tool_metadata_and_usage() {
        // The legacy conformance fixture: split tool arguments, a Gemini thought signature, OpenRouter cost.
        let mut bytes = b": keepalive comment\n".to_vec();
        bytes.extend(finish_with_done(&[
            json!({"choices": [{"delta": {"reasoning_content": "step 1 "}}]}),
            json!({"choices": [{"delta": {"reasoning_details": [
                {"index": 0, "type": "reasoning.text", "text": "partA"},
            ]}}]}),
            json!({"choices": [{"delta": {"reasoning_details": [
                {"index": 0, "type": "reasoning.text", "text": "partB"},
            ]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": "call_gem_1", "type": "function",
                "function": {"name": "ba", "arguments": "{\"com"},
                "extra_content": {"google": {"thought_signature": "sig-xyz"}},
            }]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0,
                "function": {"name": "sh", "arguments": "mand\": \"ls\"}"},
            }]}, "finish_reason": "tool_calls"}]}),
            json!({"choices": [], "usage": {
                "prompt_tokens": 1200, "completion_tokens": 45, "cost": 0.0042,
                "prompt_tokens_details": {"cached_tokens": 900},
            }}),
        ]));
        let mut seen: Vec<(String, Value)> = Vec::new();
        let out = read_stream(Cursor::new(bytes), |kind, data| {
            seen.push((kind.to_owned(), data.clone()));
        })
        .expect("complete stream");

        let kinds: Vec<&str> = seen.iter().map(|(kind, _)| kind.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "response.reasoning_summary_part.added",
                "response.reasoning_summary_text.delta",
                "response.reasoning_summary_part.done",
                "response.output_item.done",
                "response.completed",
            ]
        );
        assert_eq!(seen[0].1, json!({}));
        assert_eq!(seen[1].1, json!({"delta": "step 1 "}));

        let message = &out["output"];
        assert_eq!(message["role"], "assistant");
        assert_eq!(message["content"], "");
        assert_eq!(message["reasoning_content"], "step 1 ");
        assert_eq!(
            message["reasoning_details"],
            json!([{"index": 0, "type": "reasoning.text", "text": "partApartB"}])
        );
        assert_eq!(
            message["tool_calls"],
            json!([{
                "id": "call_gem_1", "type": "function",
                "function": {"name": "bash", "arguments": "{\"command\": \"ls\"}"},
                "extra_content": {"google": {"thought_signature": "sig-xyz"}},
            }])
        );
        assert_eq!(out["usage"]["input_tokens"], 1200);
        assert_eq!(out["usage"]["input_tokens_details"]["cached_tokens"], 900);
        assert_eq!(
            out["usage"]["input_tokens_details"]["cache_write_tokens"],
            0
        );
        assert_eq!(out["usage"]["output_tokens"], 45);
        assert_eq!(out["usage"]["output_tokens_details"]["reasoning_tokens"], 0);
        assert_eq!(out["usage"]["cost_usd"], 0.0042);
        assert_eq!(out["status"], "completed");
        assert_eq!(out["refusal"], Value::Null);
        assert_eq!(out["incomplete_details"], Value::Null);
        assert_eq!(out["model"], Value::Null);
    }

    #[test]
    fn usage_maps_prompt_and_completion_details_with_blanks_and_fallbacks() {
        assert_eq!(
            usage(&json!({
                "prompt_tokens": 1200,
                "completion_tokens": 45,
                "cost": 0.0042,
                "prompt_tokens_details": {"cached_tokens": 900},
            })),
            json!({
                "input_tokens": 1200,
                "input_tokens_details": {"cached_tokens": 900, "cache_write_tokens": 0},
                "output_tokens": 45,
                "output_tokens_details": {"reasoning_tokens": 0},
                "cost_usd": 0.0042,
            })
        );
        assert_eq!(
            usage(&json!({
                "prompt_tokens": "1200",
                "completion_tokens": 45.9,
                "prompt_tokens_details": {"cached_tokens": null, "cache_write_tokens": 7},
                "prompt_cache_hit_tokens": 800,
                "completion_tokens_details": {"reasoning_tokens": 2},
            })),
            json!({
                "input_tokens": 1200,
                "input_tokens_details": {"cached_tokens": 800, "cache_write_tokens": 7},
                "output_tokens": 45,
                "output_tokens_details": {"reasoning_tokens": 2},
            })
        );
        assert_eq!(
            usage(&json!({})),
            json!({
                "input_tokens": 0,
                "input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 0},
                "output_tokens": 0,
                "output_tokens_details": {"reasoning_tokens": 0},
            })
        );
    }

    #[test]
    fn blank_and_null_delta_fields_produce_an_empty_reply() {
        let mut bytes = sse_bytes(&[
            json!({"choices": [{"delta": null, "finish_reason": null}]}),
            json!({"choices": [{"delta": {
                "content": null, "reasoning_content": null, "reasoning": null,
                "reasoning_details": null, "tool_calls": null, "refusal": null,
            }}]}),
            json!({"model": null, "usage": null, "choices": []}),
        ]);
        bytes.extend_from_slice(b"data: [DONE] \n\n");
        let mut kinds = Vec::new();
        let out = read_stream(Cursor::new(bytes), |kind, _| kinds.push(kind.to_owned()))
            .expect("blank stream");
        assert_eq!(out["output"], json!({"role": "assistant", "content": null}));
        assert_eq!(out["model"], Value::Null);
        assert_eq!(out["status"], "completed");
        assert_eq!(out["refusal"], Value::Null);
        assert_eq!(out["incomplete_details"], Value::Null);
        assert_eq!(
            out["usage"],
            json!({
                "input_tokens": 0,
                "input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 0},
                "output_tokens": 0,
                "output_tokens_details": {"reasoning_tokens": 0},
            })
        );
        assert_eq!(kinds, ["response.output_item.done", "response.completed"]);
    }

    #[test]
    fn refusal_and_length_finish_are_reported_in_the_normalized_response() {
        let bytes = sse_bytes(&[json!({"choices": [{
            "delta": {"refusal": "I can't help."}, "finish_reason": "stop",
        }]})]);
        let out = read_stream(Cursor::new(bytes), |_, _| {}).expect("refusal stream");
        assert_eq!(out["refusal"], json!({"type": "refusal"}));
        assert_eq!(out["status"], "completed");
        assert_eq!(out["output"]["content"], Value::Null);

        let bytes = sse_bytes(&[json!({"choices": [{
            "delta": {"content": "cut"}, "finish_reason": "content_filter",
        }]})]);
        let out = read_stream(Cursor::new(bytes), |_, _| {}).expect("filtered stream");
        assert_eq!(out["refusal"], json!({"type": "refusal"}));
        assert_eq!(out["status"], "completed");

        let bytes = sse_bytes(&[json!({"choices": [{
            "delta": {"content": "cut"}, "finish_reason": "length",
        }]})]);
        let out = read_stream(Cursor::new(bytes), |_, _| {}).expect("length stream");
        assert_eq!(out["status"], "incomplete");
        assert_eq!(out["incomplete_details"], json!({"reason": "length"}));
        assert_eq!(out["refusal"], Value::Null);
    }

    #[test]
    fn eof_before_a_finish_reason_or_done_is_an_interruption_after_partial_deltas() {
        let bytes = sse_bytes(&[json!({"choices": [{"delta": {"content": "half"}}]})]);
        let mut kinds = Vec::new();
        let error = read_stream(Cursor::new(bytes), |kind, _| kinds.push(kind.to_owned()))
            .expect_err("the stream was cut");
        assert!(matches!(error, StreamError::Interrupted(_)));
        assert_eq!(kinds, ["response.output_text.delta"]);

        let bytes = sse_bytes(&[json!({"choices": [{
            "delta": {"content": "done"}, "finish_reason": "stop",
        }]})]);
        let out =
            read_stream(Cursor::new(bytes), |_, _| {}).expect("a finish reason ends the stream");
        assert_eq!(out["output"]["content"], "done");
        assert_eq!(out["status"], "completed");
    }

    #[test]
    fn a_mid_stream_error_chunk_is_a_stream_failure() {
        let raw = b"data: {\"error\": {\"code\": \"overloaded\", \"message\": \"busy\", \"retry_after_ms\": 2500}}\n\n";
        let error = read_stream(Cursor::new(&raw[..]), |_, _| {}).expect_err("error chunk");
        let StreamError::Failure(failure) = error else {
            panic!("expected a stream failure");
        };
        assert_eq!(failure.code.as_deref(), Some("overloaded"));
        assert_eq!(failure.retry_after, Some(2.5));
        let body: Value = serde_json::from_str(&failure.body).expect("body is JSON");
        assert_eq!(
            body,
            json!({"error": {"code": "overloaded", "message": "busy", "retry_after_ms": 2500}})
        );
    }

    #[test]
    fn tool_calls_keep_index_order_and_generate_missing_ids() {
        let bytes = sse_bytes(&[
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 1, "id": "call_b", "type": "function",
                "function": {"name": "second", "arguments": "{}"},
            }]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "function": {"name": "first", "arguments": "{}"},
            }]}, "finish_reason": "tool_calls"}]}),
        ]);
        let out = read_stream(Cursor::new(bytes), |_, _| {}).expect("tool stream");
        let calls = out["output"]["tool_calls"].as_array().expect("tool calls");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["id"], "call_0");
        assert_eq!(calls[0]["function"]["name"], "first");
        assert_eq!(calls[0]["function"]["arguments"], "{}");
        assert_eq!(calls[1]["id"], "call_b");
        assert_eq!(calls[1]["function"]["name"], "second");
    }

    #[test]
    fn reasoning_details_merge_by_index_and_type_without_losing_vendor_fields() {
        let bytes = finish_with_done(&[
            json!({"choices": [{"delta": {"reasoning_details": [
                {"index": 0, "type": "reasoning.encrypted", "data": "enc-", "vendor": {"id": 7}},
            ]}}]}),
            json!({"choices": [{"delta": {"reasoning_details": [
                {"index": 0, "type": "reasoning.encrypted", "data": "xyz"},
                {"index": 1, "type": "reasoning.text", "text": "tail"},
            ]}}]}),
        ]);
        let out = read_stream(Cursor::new(bytes), |_, _| {}).expect("reasoning stream");
        assert_eq!(
            out["output"]["reasoning_details"],
            json!([
                {"index": 0, "type": "reasoning.encrypted", "data": "enc-xyz", "vendor": {"id": 7}},
                {"index": 1, "type": "reasoning.text", "text": "tail"},
            ])
        );
        assert_eq!(out["output"]["content"], Value::Null);
    }
}
