//! Reducer for the streamed Anthropic Messages API, ported from the SDK path of `Anthropic.send` in
//! `freehand/runtime/providers.py` without the Python SDK.
//!
//! Wire events are folded into the native message the legacy SDK accumulated: `message_start` supplies the receipt
//! (id, model, usage), every `content_block_start` appends its native block, deltas extend text, thinking, signature
//! and tool input, and `message_delta` supplies the stop reason and cumulative usage. A stream with no stop reason is
//! an interruption, never a partial reply. The listener receives the Responses-style event names the display already
//! understands, mapped exactly as `Anthropic.relay` does.
//!
//! The normalized reply keeps Anthropic's `output` blocks rather than Responses items, because the transcript is the
//! Messages list. `digest` turns that reply into the assistant item, tool calls and joined text the agent loop uses.

use std::collections::BTreeMap;
use std::io::BufRead;

use serde_json::{Map, Value, json};

use super::{StreamError, StreamFailure, StreamInterrupted, json_dumps, python_str, truthy};
use crate::runtime::sse::SseEvents;
use crate::storage::transcript::Item;

/// The tool call was emitted by a reply cut off before it finished; it must not run.
const CUT_OFF: &str = "the response was cut off before this call was complete; it was not run";

/// Assemble a streamed Messages call into the normalized response the agent loop consumes.
pub fn read_stream(
    reader: impl BufRead,
    listener: impl FnMut(&str, &Value),
) -> Result<Value, StreamError> {
    let message = read_message(reader, listener)?;
    Ok(reply(&message))
}

/// Assemble a streamed Messages call into the native message receipt: the SDK's `get_final_message().to_dict()`.
///
/// The receipt keeps the wire's block order and shape, including thinking signatures and tool-use inputs, so it can
/// be stored as an assistant transcript item and sent back unchanged.
pub fn read_message(
    reader: impl BufRead,
    mut listener: impl FnMut(&str, &Value),
) -> Result<Value, StreamError> {
    let empty = Value::Object(Map::new());
    let mut message: Option<Map<String, Value>> = None;
    let mut json_bufs: BTreeMap<usize, String> = BTreeMap::new();

    for event in SseEvents::new(reader) {
        let event = event.map_err(StreamError::Io)?;
        let parsed = serde_json::from_str::<Value>(&event.data).ok();
        let data = parsed.as_ref().and_then(Value::as_object);
        let kind = data
            .and_then(|data| {
                data.get("type")
                    .and_then(Value::as_str)
                    .filter(|kind| !kind.is_empty())
            })
            .or(event.event.as_deref())
            .unwrap_or("");
        if kind == "error" {
            return Err(StreamFailure::new(data.and_then(error_code), event.data).into());
        }
        let Some(data) = data else {
            continue;
        };
        match kind {
            "message_start" => {
                if message.is_none()
                    && let Some(Value::Object(start)) = data.get("message")
                {
                    message = Some(start.clone());
                }
            }
            "content_block_start" => {
                let Some(message) = message.as_mut() else {
                    continue;
                };
                let Some(block) = data.get("content_block") else {
                    continue;
                };
                let content = message
                    .entry("content")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(blocks) = content.as_array_mut() {
                    blocks.push(block.clone());
                }
                if block.get("type").and_then(Value::as_str) == Some("thinking") {
                    listener("response.reasoning_summary_part.added", &empty);
                }
            }
            "content_block_delta" => {
                let Some(message) = message.as_mut() else {
                    continue;
                };
                let Some(index) = data.get("index").and_then(stream_index) else {
                    continue;
                };
                let Some(delta) = data.get("delta").and_then(Value::as_object) else {
                    continue;
                };
                let Some(block) = message
                    .get_mut("content")
                    .and_then(Value::as_array_mut)
                    .and_then(|blocks| blocks.get_mut(index))
                else {
                    continue;
                };
                match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text_delta" => {
                        if let Some(piece) = delta.get("text").and_then(Value::as_str) {
                            listener("response.output_text.delta", &json!({"delta": piece}));
                            if block.get("type").and_then(Value::as_str) == Some("text") {
                                append_text(block, "text", piece);
                            }
                        }
                    }
                    "thinking_delta" => {
                        if let Some(piece) = delta.get("thinking").and_then(Value::as_str) {
                            listener(
                                "response.reasoning_summary_text.delta",
                                &json!({"delta": piece}),
                            );
                            if block.get("type").and_then(Value::as_str) == Some("thinking") {
                                append_text(block, "thinking", piece);
                            }
                        }
                    }
                    "signature_delta" => {
                        if block.get("type").and_then(Value::as_str) == Some("thinking")
                            && let Some(signature) = delta.get("signature")
                        {
                            block["signature"] = signature.clone();
                        }
                    }
                    "input_json_delta" => {
                        if is_tool_input(block)
                            && let Some(piece) = delta.get("partial_json").and_then(Value::as_str)
                        {
                            let buffer = json_bufs.entry(index).or_default();
                            apply_tool_input(block, buffer, piece);
                        }
                    }
                    "citations_delta" => {
                        if block.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(citation) = delta.get("citation")
                        {
                            match block.get_mut("citations") {
                                Some(Value::Array(citations)) => citations.push(citation.clone()),
                                _ => block["citations"] = Value::Array(vec![citation.clone()]),
                            }
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let Some(message) = message.as_ref() else {
                    continue;
                };
                let kind = data
                    .get("index")
                    .and_then(stream_index)
                    .and_then(|index| {
                        message
                            .get("content")
                            .and_then(Value::as_array)
                            .and_then(|blocks| blocks.get(index))
                    })
                    .and_then(|block| block.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if kind == "thinking" {
                    listener("response.reasoning_summary_part.done", &empty);
                } else {
                    listener("response.output_item.done", &empty);
                }
            }
            "message_delta" => {
                let Some(message) = message.as_mut() else {
                    continue;
                };
                if let Some(delta) = data.get("delta").and_then(Value::as_object) {
                    for key in ["stop_reason", "stop_sequence", "stop_details"] {
                        message.insert(
                            key.to_owned(),
                            delta.get(key).cloned().unwrap_or(Value::Null),
                        );
                    }
                    if let Some(container) = delta.get("container").filter(|value| !value.is_null())
                    {
                        message.insert("container".to_owned(), container.clone());
                    }
                }
                if let Some(usage) = data.get("usage").and_then(Value::as_object) {
                    merge_usage(message, usage);
                }
                if let Some(transformations) = data
                    .get("input_transformations")
                    .filter(|value| !value.is_null())
                {
                    message.insert("input_transformations".to_owned(), transformations.clone());
                }
            }
            "message_stop" if message.is_some() => {
                listener("response.completed", &empty);
            }
            _ => {}
        }
    }

    let Some(message) = message else {
        return Err(StreamInterrupted::new("the stream ended before message_start").into());
    };
    if !message.get("stop_reason").is_some_and(truthy) {
        // The SDK accepts a stream that stopped after message_delta: the stop reason is what makes a receipt final.
        return Err(StreamInterrupted::new(
            "the stream ended before message_stop (no stop_reason)",
        )
        .into());
    }
    Ok(Value::Object(message))
}

/// Normalize cumulative Anthropic token usage to the Responses-shaped counts the session accounts.
pub fn usage(raw: &Value) -> Value {
    let read = token_count(raw, "cache_read_input_tokens");
    let written = token_count(raw, "cache_creation_input_tokens");
    let input = token_count(raw, "input_tokens");
    let output = token_count(raw, "output_tokens");
    json!({
        "input_tokens": input + read + written,
        "input_tokens_details": {"cached_tokens": read, "cache_write_tokens": written},
        "output_tokens": output,
        "output_tokens_details": {"reasoning_tokens": 0},
    })
}

/// Split a normalized reply into the assistant transcript item, its tool calls and its joined text.
///
/// `keep_reasoning` mirrors the transcript setting: thinking blocks stay in the item only while the person keeps
/// reasoning items. Null block fields are dropped, as `Anthropic.digest` does, and a reply cut off by `max_tokens`
/// or a refusal marks every tool call unrunnable.
pub fn digest(response: &Value, keep_reasoning: bool) -> (Vec<Item>, Vec<Value>, String) {
    let blocks: Vec<Value> = response
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| {
            keep_reasoning
                || !matches!(
                    block.get("type").and_then(Value::as_str),
                    Some("thinking" | "redacted_thinking")
                )
        })
        .filter_map(clean_block)
        .collect();
    let text = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<String>();
    let cut = matches!(
        response.get("stop_reason").and_then(Value::as_str),
        Some("max_tokens" | "refusal")
    );
    let calls = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
        .map(|block| {
            json!({
                "call_id": block.get("id").cloned().unwrap_or(Value::Null),
                "name": block.get("name").cloned().unwrap_or(Value::Null),
                "arguments": json_dumps(block.get("input").unwrap_or(&Value::Null)),
                "invalid": if cut { Value::String(CUT_OFF.to_owned()) } else { Value::Null },
            })
        })
        .collect();
    let items = if blocks.is_empty() {
        Vec::new()
    } else {
        let mut item = Item::new();
        item.insert("role".to_owned(), json!("assistant"));
        item.insert("content".to_owned(), Value::Array(blocks));
        vec![item]
    };
    (items, calls, text)
}

/// Normalize a non-streamed Messages message into the same receipt the streamed reducer returns.
pub fn from_json(message: &Value) -> Value {
    reply(message)
}

/// The normalized reply the agent loop stores and reads, from a native receipt.
fn reply(message: &Value) -> Value {
    let stop = message.get("stop_reason").cloned().unwrap_or(Value::Null);
    let stop_reason = stop.as_str();
    let incomplete = matches!(
        stop_reason,
        Some("max_tokens" | "model_context_window_exceeded")
    );
    let detailed = matches!(
        stop_reason,
        Some("max_tokens" | "refusal" | "model_context_window_exceeded")
    );
    let refused = stop_reason == Some("refusal");
    let stop_details = message.get("stop_details").filter(|value| truthy(value));
    let details = if detailed {
        let mut details = Map::new();
        details.insert("reason".to_owned(), stop.clone());
        if let Some(stop_details) = stop_details {
            details.insert("stop_details".to_owned(), stop_details.clone());
        }
        Value::Object(details)
    } else {
        Value::Null
    };
    let refusal = if refused {
        stop_details
            .cloned()
            .unwrap_or_else(|| json!({"type": "refusal"}))
    } else {
        Value::Null
    };
    let output = message
        .get("content")
        .filter(|value| truthy(value))
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    json!({
        "output": output,
        "model": message.get("model").cloned().unwrap_or(Value::Null),
        "stop_reason": stop,
        "status": if incomplete { "incomplete" } else { "completed" },
        "incomplete_details": details,
        "refusal": refusal,
        "input_transformations": message.get("input_transformations").cloned().unwrap_or(Value::Null),
        "usage": usage(message.get("usage").unwrap_or(&Value::Null)),
    })
}

/// `message_delta` usage counts are cumulative totals: present optional counts overwrite the message_start value,
/// and absent or null ones keep it. `output_tokens` is required but null-safe for tolerant services.
fn merge_usage(message: &mut Map<String, Value>, usage: &Map<String, Value>) {
    let target = message
        .entry("usage")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(target) = target.as_object_mut() else {
        return;
    };
    if let Some(output) = usage.get("output_tokens").filter(|value| !value.is_null()) {
        target.insert("output_tokens".to_owned(), output.clone());
    }
    for key in [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "server_tool_use",
        "output_tokens_details",
        "iterations",
        "fallback_credit",
    ] {
        if let Some(value) = usage.get(key).filter(|value| !value.is_null()) {
            target.insert(key.to_owned(), value.clone());
        }
    }
}

/// Append a streamed text fragment to a block field, treating a missing or null field as empty.
fn append_text(block: &mut Value, key: &str, piece: &str) {
    match block.get_mut(key) {
        Some(Value::String(text)) => text.push_str(piece),
        Some(value) if value.is_null() => *value = Value::String(piece.to_owned()),
        Some(_) => {}
        None => block[key] = Value::String(piece.to_owned()),
    }
}

/// `input_json_delta` fragments build one JSON document; each complete prefix parses into the block's input.
///
/// shortcut: a stream cut inside the JSON keeps the last complete parse, where the legacy SDK's partial parser kept
/// a partial object. Upgrade when a real max_tokens cut must preserve partial tool arguments.
fn apply_tool_input(block: &mut Value, buffer: &mut String, piece: &str) {
    buffer.push_str(piece);
    if buffer.is_empty() {
        return;
    }
    if let Ok(input) = serde_json::from_str::<Value>(buffer) {
        block["input"] = input;
    }
}

fn is_tool_input(block: &Value) -> bool {
    matches!(
        block.get("type").and_then(Value::as_str),
        Some("tool_use" | "server_tool_use" | "mcp_tool_use")
    )
}

fn error_code(data: &Map<String, Value>) -> Option<String> {
    let error = data.get("error").filter(|value| truthy(value));
    data.get("code")
        .filter(|value| truthy(value))
        .or_else(|| {
            error
                .and_then(|error| error.get("code"))
                .filter(|value| truthy(value))
        })
        .or_else(|| {
            error
                .and_then(|error| error.get("type"))
                .filter(|value| truthy(value))
        })
        .map(python_str)
}

fn stream_index(value: &Value) -> Option<usize> {
    usize::try_from(python_int(value)?).ok()
}

fn token_count(raw: &Value, key: &str) -> i64 {
    raw.get(key)
        .filter(|value| truthy(value))
        .and_then(python_int)
        .unwrap_or(0)
}

/// Python's `int()` for the values token counts and content indexes can carry.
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

/// A block as the transcript keeps it: `Anthropic.clean_block` drops keys whose value is null.
fn clean_block(block: &Value) -> Option<Value> {
    let fields = block.as_object()?;
    Some(Value::Object(
        fields
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::{CUT_OFF, digest, read_message, read_stream, usage};
    use crate::runtime::providers::StreamError;
    use serde_json::{Value, json};
    use std::io::Cursor;

    fn sse(events: &[(&str, Value)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (kind, data) in events {
            bytes.extend_from_slice(format!("event: {kind}\ndata: {data}\n\n").as_bytes());
        }
        bytes
    }

    fn thinking(text: &str, signature: &str) -> Value {
        json!({"type": "thinking", "thinking": text, "signature": signature})
    }

    fn text(value: &str) -> Value {
        json!({"type": "text", "text": value})
    }

    fn tool_use(name: &str, n: u8, input: Value) -> Value {
        json!({"type": "tool_use", "id": format!("toolu_{name}_{n}"), "name": name, "input": input})
    }

    /// The event stream `FakeAnthropic.events` writes for one assistant message.
    fn stream_events(
        blocks: &[Value],
        stop: &str,
        details: Option<Value>,
    ) -> Vec<(&'static str, Value)> {
        let mut bootstrap_usage = json!({
            "input_tokens": 100,
            "cache_creation_input_tokens": 50,
            "cache_read_input_tokens": 850,
        });
        bootstrap_usage["output_tokens"] = json!(1);
        let mut events = vec![(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_1", "type": "message", "role": "assistant",
                    "model": "claude-opus-5-5", "content": [],
                    "stop_reason": null, "stop_sequence": null, "usage": bootstrap_usage,
                },
            }),
        )];
        for (index, block) in blocks.iter().enumerate() {
            match block["type"].as_str().unwrap_or("") {
                "text" => {
                    events.push((
                        "content_block_start",
                        json!({
                            "type": "content_block_start", "index": index,
                            "content_block": {"type": "text", "text": ""},
                        }),
                    ));
                    events.push((
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta", "index": index,
                            "delta": {"type": "text_delta", "text": block["text"]},
                        }),
                    ));
                }
                "thinking" => {
                    events.push((
                        "content_block_start",
                        json!({
                            "type": "content_block_start", "index": index,
                            "content_block": {"type": "thinking", "thinking": "", "signature": ""},
                        }),
                    ));
                    events.push((
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta", "index": index,
                            "delta": {"type": "thinking_delta", "thinking": block["thinking"]},
                        }),
                    ));
                    events.push((
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta", "index": index,
                            "delta": {"type": "signature_delta", "signature": block["signature"]},
                        }),
                    ));
                }
                "tool_use" => {
                    events.push((
                        "content_block_start",
                        json!({
                            "type": "content_block_start", "index": index,
                            "content_block": {
                                "type": "tool_use", "id": block["id"], "name": block["name"], "input": {},
                            },
                        }),
                    ));
                    let raw =
                        serde_json::to_string(&block["input"]).expect("tool input serializes");
                    let middle = raw
                        .char_indices()
                        .nth(raw.chars().count() / 2)
                        .map_or(raw.len(), |(at, _)| at);
                    for piece in [&raw[..middle], &raw[middle..]] {
                        events.push((
                            "content_block_delta",
                            json!({
                                "type": "content_block_delta", "index": index,
                                "delta": {"type": "input_json_delta", "partial_json": piece},
                            }),
                        ));
                    }
                }
                _ => {}
            }
            events.push((
                "content_block_stop",
                json!({"type": "content_block_stop", "index": index}),
            ));
        }
        let mut delta = json!({"stop_reason": stop, "stop_sequence": null});
        if let Some(details) = details {
            delta["stop_details"] = details;
        }
        events.push((
            "message_delta",
            json!({
                "type": "message_delta", "delta": delta, "usage": {"output_tokens": 40},
            }),
        ));
        events.push(("message_stop", json!({"type": "message_stop"})));
        events
    }

    #[test]
    fn thinking_and_split_tool_input_match_the_legacy_sdk_receipt() {
        let blocks = [
            thinking("Check the file first.", "sig-abc"),
            tool_use("bash", 1, json!({"command": "echo hi"})),
        ];
        let events = stream_events(&blocks, "tool_use", None);
        let bytes = sse(&events);

        let receipt =
            read_message(Cursor::new(bytes.clone()), |_, _| {}).expect("complete receipt");
        assert_eq!(
            receipt,
            json!({
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "model": "claude-opus-5-5",
                "content": [
                    {"type": "thinking", "thinking": "Check the file first.", "signature": "sig-abc"},
                    {"type": "tool_use", "id": "toolu_bash_1", "name": "bash",
                     "input": {"command": "echo hi"}},
                ],
                "stop_reason": "tool_use",
                "stop_sequence": null,
                "stop_details": null,
                "usage": {
                    "input_tokens": 100,
                    "cache_creation_input_tokens": 50,
                    "cache_read_input_tokens": 850,
                    "output_tokens": 40,
                },
            })
        );

        let mut seen = Vec::new();
        let reply = read_stream(Cursor::new(bytes), |kind, data| {
            seen.push((kind.to_owned(), data.clone()));
        })
        .expect("complete reply");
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
        assert_eq!(seen[1].1, json!({"delta": "Check the file first."}));
        assert_eq!(
            reply,
            json!({
                "output": [
                    {"type": "thinking", "thinking": "Check the file first.", "signature": "sig-abc"},
                    {"type": "tool_use", "id": "toolu_bash_1", "name": "bash",
                     "input": {"command": "echo hi"}},
                ],
                "model": "claude-opus-5-5",
                "stop_reason": "tool_use",
                "status": "completed",
                "incomplete_details": null,
                "refusal": null,
                "input_transformations": null,
                "usage": {
                    "input_tokens": 1000,
                    "input_tokens_details": {"cached_tokens": 850, "cache_write_tokens": 50},
                    "output_tokens": 40,
                    "output_tokens_details": {"reasoning_tokens": 0},
                },
            })
        );

        let (items, calls, text) = digest(&reply, true);
        assert_eq!(text, "");
        assert_eq!(
            Value::Array(items.into_iter().map(Value::Object).collect()),
            json!([{
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": "Check the file first.", "signature": "sig-abc"},
                    {"type": "tool_use", "id": "toolu_bash_1", "name": "bash",
                     "input": {"command": "echo hi"}},
                ],
            }])
        );
        assert_eq!(
            calls,
            vec![json!({
                "call_id": "toolu_bash_1",
                "name": "bash",
                "arguments": "{\"command\":\"echo hi\"}",
                "invalid": null,
            })]
        );

        let (items, calls, text) = digest(&reply, false);
        assert_eq!(text, "");
        assert_eq!(
            items[0]["content"],
            json!([{"type": "tool_use", "id": "toolu_bash_1", "name": "bash",
                    "input": {"command": "echo hi"}}])
        );
        assert_eq!(calls.len(), 1);
    }

    #[test]
    fn text_deltas_stream_and_digest_the_assistant_text() {
        let events = stream_events(&[text("printed hi")], "end_turn", None);
        let mut seen = Vec::new();
        let reply = read_stream(Cursor::new(sse(&events)), |kind, data| {
            seen.push((kind.to_owned(), data.clone()));
        })
        .expect("text reply");

        let kinds: Vec<&str> = seen.iter().map(|(kind, _)| kind.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "response.output_text.delta",
                "response.output_item.done",
                "response.completed",
            ]
        );
        assert_eq!(seen[0].1, json!({"delta": "printed hi"}));
        assert_eq!(
            reply["output"],
            json!([{"type": "text", "text": "printed hi"}])
        );
        assert_eq!(reply["status"], "completed");
        assert_eq!(reply["incomplete_details"], Value::Null);

        let (items, calls, text) = digest(&reply, true);
        assert_eq!(text, "printed hi");
        assert!(calls.is_empty());
        assert_eq!(
            items[0]["content"],
            json!([{"type": "text", "text": "printed hi"}])
        );
    }

    #[test]
    fn refusal_keeps_the_legacy_status_and_carries_stop_details() {
        let details = json!({"type": "refusal", "category": "cyber"});
        let events = stream_events(&[], "refusal", Some(details.clone()));
        let reply = read_stream(Cursor::new(sse(&events)), |_, _| {}).expect("refusal reply");
        assert_eq!(
            reply,
            json!({
                "output": [],
                "model": "claude-opus-5-5",
                "stop_reason": "refusal",
                "status": "completed",
                "incomplete_details": {"reason": "refusal", "stop_details": details},
                "refusal": details,
                "input_transformations": null,
                "usage": {
                    "input_tokens": 1000,
                    "input_tokens_details": {"cached_tokens": 850, "cache_write_tokens": 50},
                    "output_tokens": 40,
                    "output_tokens_details": {"reasoning_tokens": 0},
                },
            })
        );
        let (items, calls, text) = digest(&reply, true);
        assert!(items.is_empty() && calls.is_empty() && text.is_empty());
    }

    #[test]
    fn cut_off_stops_mark_the_reply_incomplete_and_only_max_tokens_calls_unrunnable() {
        for stop in ["max_tokens", "model_context_window_exceeded"] {
            let events = stream_events(
                &[tool_use(
                    "bash",
                    1,
                    json!({"command": "touch should-not-exist"}),
                )],
                stop,
                None,
            );
            let reply = read_stream(Cursor::new(sse(&events)), |_, _| {}).expect("cut reply");
            assert_eq!(reply["status"], "incomplete");
            assert_eq!(reply["stop_reason"], stop);
            assert_eq!(reply["incomplete_details"], json!({"reason": stop}));
            assert_eq!(reply["refusal"], Value::Null);
            let (_, calls, _) = digest(&reply, true);
            // `Anthropic.digest` marks calls cut off by max_tokens or a refusal; a context-window stop is not one.
            let expected = if stop == "max_tokens" {
                json!(CUT_OFF)
            } else {
                Value::Null
            };
            assert_eq!(calls[0]["invalid"], expected);
        }
    }

    #[test]
    fn a_stream_cut_before_message_delta_is_an_interruption() {
        let events = stream_events(
            &[
                thinking("Check the file first.", "sig-abc"),
                tool_use("bash", 1, json!({"command": "echo hi"})),
            ],
            "tool_use",
            None,
        );
        let cut: Vec<_> = events
            .into_iter()
            .filter(|(kind, data)| {
                *kind != "message_delta"
                    && *kind != "message_stop"
                    && data
                        .get("delta")
                        .and_then(|delta| delta.get("type"))
                        .and_then(Value::as_str)
                        != Some("signature_delta")
            })
            .collect();
        let bytes = sse(&cut);

        let mut seen = Vec::new();
        let error = read_stream(Cursor::new(bytes.clone()), |kind, _| {
            seen.push(kind.to_owned());
        })
        .expect_err("no stop reason");
        assert!(matches!(error, StreamError::Interrupted(_)));
        assert_eq!(
            seen,
            [
                "response.reasoning_summary_part.added",
                "response.reasoning_summary_text.delta",
                "response.reasoning_summary_part.done",
                "response.output_item.done",
            ]
        );
        assert!(matches!(
            read_message(Cursor::new(bytes), |_, _| {}).expect_err("no receipt"),
            StreamError::Interrupted(_)
        ));
    }

    #[test]
    fn eof_after_message_delta_keeps_the_finished_receipt_without_completed() {
        let mut events = stream_events(&[text("done")], "end_turn", None);
        events.retain(|(kind, _)| *kind != "message_stop");
        let mut seen = Vec::new();
        let reply = read_stream(Cursor::new(sse(&events)), |kind, _| {
            seen.push(kind.to_owned());
        })
        .expect("the stop reason makes the receipt final");
        assert_eq!(reply["status"], "completed");
        assert_eq!(
            seen,
            ["response.output_text.delta", "response.output_item.done"]
        );
    }

    #[test]
    fn an_error_event_reports_its_code_and_embedded_retry_hint() {
        let raw = b"event: error\n\
data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\",\
\"retry_after_ms\":2500}}\n\n";
        let error = read_stream(Cursor::new(&raw[..]), |_, _| {}).expect_err("error event");
        let StreamError::Failure(failure) = error else {
            panic!("expected a stream failure");
        };
        assert_eq!(failure.code.as_deref(), Some("overloaded_error"));
        assert_eq!(failure.retry_after, Some(2.5));
        let body: Value = serde_json::from_str(&failure.body).expect("body is JSON");
        assert_eq!(
            body,
            json!({
                "type": "error",
                "error": {"type": "overloaded_error", "message": "Overloaded", "retry_after_ms": 2500},
            })
        );
    }

    #[test]
    fn usage_merges_delta_overrides_and_keeps_unmentioned_cache_counts() {
        let mut events = stream_events(&[], "end_turn", None);
        events[0].1["message"]["usage"] = json!({
            "input_tokens": 100,
            "cache_creation_input_tokens": 50,
            "cache_read_input_tokens": 850,
            "output_tokens": 1,
        });
        let delta = events
            .iter()
            .position(|(kind, _)| *kind == "message_delta")
            .expect("message_delta event");
        events[delta].1["usage"] = json!({
            "output_tokens": 7,
            "input_tokens": 200,
            "cache_read_input_tokens": 0,
            "cache_creation_input_tokens": null,
        });
        let bytes = sse(&events);

        let receipt = read_message(Cursor::new(bytes.clone()), |_, _| {}).expect("receipt");
        assert_eq!(
            receipt["usage"],
            json!({
                "input_tokens": 200,
                "cache_creation_input_tokens": 50,
                "cache_read_input_tokens": 0,
                "output_tokens": 7,
            })
        );
        let reply = read_stream(Cursor::new(bytes), |_, _| {}).expect("reply");
        assert_eq!(
            reply["usage"],
            json!({
                "input_tokens": 250,
                "input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 50},
                "output_tokens": 7,
                "output_tokens_details": {"reasoning_tokens": 0},
            })
        );

        assert_eq!(
            usage(&json!({
                "input_tokens": "1200",
                "cache_read_input_tokens": 850,
                "cache_creation_input_tokens": null,
                "output_tokens": 40.9,
            })),
            json!({
                "input_tokens": 2050,
                "input_tokens_details": {"cached_tokens": 850, "cache_write_tokens": 0},
                "output_tokens": 40,
                "output_tokens_details": {"reasoning_tokens": 0},
            })
        );
        assert_eq!(
            usage(&Value::Null),
            json!({
                "input_tokens": 0,
                "input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 0},
                "output_tokens": 0,
                "output_tokens_details": {"reasoning_tokens": 0},
            })
        );
    }

    #[test]
    fn input_transformations_and_container_survive_the_receipt() {
        let mut events = stream_events(&[text("hi")], "end_turn", None);
        events[0].1["message"]["input_transformations"] = json!([{"type": "drop", "count": 1}]);
        let delta = events
            .iter()
            .position(|(kind, _)| *kind == "message_delta")
            .expect("message_delta event");
        events[delta].1["input_transformations"] = json!([{"type": "drop", "count": 2}]);
        events[delta].1["delta"]["container"] = json!({"id": "c1"});
        let bytes = sse(&events);

        let receipt = read_message(Cursor::new(bytes.clone()), |_, _| {}).expect("receipt");
        assert_eq!(
            receipt["input_transformations"],
            json!([{"type": "drop", "count": 2}])
        );
        assert_eq!(receipt["container"], json!({"id": "c1"}));
        let reply = read_stream(Cursor::new(bytes), |_, _| {}).expect("reply");
        assert_eq!(
            reply["input_transformations"],
            json!([{"type": "drop", "count": 2}])
        );
    }

    #[test]
    fn digest_drops_null_block_fields_and_keeps_the_reply_untouched() {
        let reply = json!({
            "stop_reason": "end_turn",
            "output": [
                {"type": "text", "text": "hi", "cache_control": null, "annotations": []},
                {"type": "redacted_thinking", "data": "ciphertext"},
            ],
        });
        let (items, calls, text) = digest(&reply, false);
        assert_eq!(text, "hi");
        assert!(calls.is_empty());
        assert_eq!(
            items[0]["content"],
            json!([{"type": "text", "text": "hi", "annotations": []}])
        );
        assert_eq!(reply["output"][0]["cache_control"], Value::Null);

        let (items, _, _) = digest(&reply, true);
        assert_eq!(items[0]["content"].as_array().expect("blocks").len(), 2);
    }
}
