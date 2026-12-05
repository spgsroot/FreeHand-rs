//! Transcript conversion between the three provider formats, ported from `providers.py`'s
//! `convert` and its helpers (`to_responses`, `to_anthropic`, `responses_to_chat`,
//! `chat_to_responses`).
//!
//! The six non-identity directions keep the page's message order: assistant text collects before a
//! `tool_use`/`function_call`, paired results follow their calls, images inside a tool result become
//! the user image message Responses needs, and reasoning/thinking blocks are dropped because only the
//! model that wrote them can verify them. Anthropic tool IDs are sanitized consistently for a call
//! and its result. No HTTP or provider client lives here.

use std::io::{self, Write};

use serde::Serialize;
use serde_json::ser::{Formatter, Serializer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const RESPONSES: &str = "openai-responses";
pub const ANTHROPIC: &str = "anthropic";
pub const CHAT: &str = "openai-chat";
pub const COPILOT: &str = "copilot";

/// The page's sentence for an image that could not cross formats as inline data.
pub const OTHER_URL_IMAGE: &str =
    "[harness] an image that was not inline data was left out when the transcript changed format";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Responses,
    Anthropic,
    Chat,
    Copilot,
}

impl Format {
    pub fn parse(name: &str) -> Option<Format> {
        Some(match name {
            RESPONSES => Format::Responses,
            ANTHROPIC => Format::Anthropic,
            CHAT => Format::Chat,
            COPILOT => Format::Copilot,
            _ => return None,
        })
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Responses => RESPONSES,
            Format::Anthropic => ANTHROPIC,
            Format::Chat => CHAT,
            Format::Copilot => COPILOT,
        }
    }
}

/// `convert(items, src, dst)`: the transcript in `dst`'s format, or `None` for an unknown direction.
pub fn convert(items: &[Value], src: Format, dst: Format) -> Vec<Value> {
    if src == dst {
        return items.to_vec();
    }
    let responses = match src {
        Format::Responses => items.to_vec(),
        Format::Anthropic => to_responses(items),
        Format::Chat | Format::Copilot => chat_to_responses(items),
    };
    match dst {
        Format::Responses => responses,
        Format::Anthropic => to_anthropic(&responses),
        Format::Chat | Format::Copilot => responses_to_chat(&responses),
    }
}

pub fn convert_named(items: &[Value], src: &str, dst: &str) -> Option<Vec<Value>> {
    Some(convert(items, Format::parse(src)?, Format::parse(dst)?))
}

/// Responses items as Messages API messages.
pub fn to_anthropic(items: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut id_map: std::collections::BTreeMap<String, String> = Default::default();
    let push = |role: &str, blocks: Vec<Value>, out: &mut Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        if role == "assistant"
            && let Some(last) = out.last_mut()
            && last.get("role").and_then(Value::as_str) == Some("assistant")
            && let Some(content) = last.get_mut("content").and_then(Value::as_array_mut)
        {
            content.extend(blocks);
            return;
        }
        out.push(json!({"role": role, "content": blocks}));
    };
    for item in items {
        let kind = item.get("type").and_then(Value::as_str);
        let role = item.get("role").and_then(Value::as_str);
        match kind {
            Some("function_call") => {
                let arguments = item
                    .get("arguments")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .unwrap_or("{}");
                let input = serde_json::from_str::<Value>(arguments)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                push(
                    "assistant",
                    vec![json!({
                        "type": "tool_use",
                        "id": anthropic_id(item.get("call_id"), &mut id_map),
                        "name": item.get("name").and_then(Value::as_str).filter(|name| !name.is_empty())
                        .unwrap_or(""),
                        "input": input,
                    })],
                    &mut out,
                );
            }
            Some("function_call_output") => {
                let output = item.get("output");
                let content = match output {
                    Some(Value::String(text)) => Value::String(text.clone()),
                    Some(value) => {
                        let parts = anthropic_parts(Some(value));
                        if parts.is_empty() {
                            Value::String(String::new())
                        } else {
                            Value::Array(parts)
                        }
                    }
                    None => Value::String(String::new()),
                };
                push(
                    "user",
                    vec![json!({
                        "type": "tool_result",
                        "tool_use_id": anthropic_id(item.get("call_id"), &mut id_map),
                        "content": content,
                    })],
                    &mut out,
                );
            }
            Some("reasoning") => {}
            _ if matches!(role, Some("developer" | "system")) => {
                out.push(json!({"role": "system", "content": plain(item.get("content"))}));
            }
            _ if matches!(role, Some("user" | "assistant")) => {
                let role = role.unwrap_or_default();
                push(role, anthropic_parts(item.get("content")), &mut out);
            }
            _ => {}
        }
    }
    out
}

/// Messages API messages as Responses items.
pub fn to_responses(items: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for item in items {
        let role = item.get("role").and_then(Value::as_str);
        let content = item.get("content");
        if role == Some("system") {
            out.push(json!({
                "type": "message", "role": "developer",
                "content": [{"type": "input_text", "text": plain(content)}],
            }));
            continue;
        }
        let blocks: Vec<Value> = match content {
            Some(Value::String(text)) => vec![json!({"type": "text", "text": text})],
            Some(Value::Array(blocks)) => blocks
                .iter()
                .filter(|block| block.is_object())
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        match role {
            Some("assistant") => {
                let mut texts: Vec<Value> = Vec::new();
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") if truthy(block.get("text")) => {
                            texts.push(json!({"type": "output_text", "text": block.get("text")}));
                        }
                        Some("tool_use") => {
                            if !texts.is_empty() {
                                out.push(json!({"type": "message", "role": "assistant",
                                    "content": std::mem::take(&mut texts)}));
                            }
                            out.push(json!({
                                "type": "function_call",
                                "call_id": block.get("id").cloned().unwrap_or(Value::Null),
                                "name": block.get("name").cloned().unwrap_or(Value::Null),
                                "arguments": python_json(block.get("input").filter(|_| truthy(block.get("input")))
                                    .cloned().unwrap_or_else(|| json!({}))),
                            }));
                        }
                        _ => {}
                    }
                }
                if !texts.is_empty() {
                    out.push(json!({"type": "message", "role": "assistant", "content": texts}));
                }
            }
            Some("user") => {
                let mut parts: Vec<Value> = Vec::new();
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let result = block.get("content");
                        let sub = match result {
                            Some(Value::Array(_)) => responses_parts(
                                result
                                    .and_then(Value::as_array)
                                    .map(|items| items.as_slice())
                                    .unwrap_or(&[]),
                            ),
                            _ => Vec::new(),
                        };
                        let text = match result {
                            Some(Value::Array(_)) => plain(result),
                            Some(Value::String(text)) => text.clone(),
                            Some(value) if truthy(Some(value)) => python_str(value),
                            _ => String::new(),
                        };
                        out.push(json!({
                            "type": "function_call_output",
                            "call_id": block.get("tool_use_id").cloned().unwrap_or(Value::Null),
                            "output": text,
                        }));
                        let images: Vec<Value> = sub
                            .into_iter()
                            .filter(|part| {
                                part.get("type").and_then(Value::as_str) == Some("input_image")
                            })
                            .collect();
                        if !images.is_empty() {
                            out.push(json!({"type": "message", "role": "user", "content": images}));
                        }
                    } else {
                        parts.extend(responses_parts(std::slice::from_ref(&block)));
                    }
                }
                if !parts.is_empty() {
                    out.push(json!({"type": "message", "role": "user", "content": parts}));
                }
            }
            _ => {}
        }
    }
    out
}

/// Responses items as Chat Completions messages.
pub fn responses_to_chat(items: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for item in items {
        let kind = item.get("type").and_then(Value::as_str);
        let role = item.get("role").and_then(Value::as_str);
        if kind == Some("reasoning") {
            continue;
        }
        if kind == Some("function_call") {
            let call = json!({
                "id": item.get("call_id").cloned().unwrap_or(Value::Null),
                "type": "function",
                "function": {
                    "name": item.get("name").and_then(Value::as_str).filter(|name| !name.is_empty())
                        .unwrap_or(""),
                    "arguments": item.get("arguments").and_then(Value::as_str)
                        .filter(|text| !text.is_empty()).unwrap_or("{}"),
                },
            });
            if let Some(last) = out.last_mut()
                && last.get("role").and_then(Value::as_str) == Some("assistant")
            {
                let calls = last
                    .as_object_mut()
                    .expect("assistant message is an object")
                    .entry("tool_calls")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(list) = calls.as_array_mut() {
                    list.push(call);
                }
            } else {
                out.push(json!({"role": "assistant", "content": "", "tool_calls": [call]}));
            }
        } else if kind == Some("function_call_output") {
            let output = item.get("output");
            let content = match output {
                Some(Value::String(text)) => Value::String(text.clone()),
                Some(value) => Value::String(plain(Some(value))),
                None => Value::String(String::new()),
            };
            out.push(json!({
                "role": "tool",
                "tool_call_id": item.get("call_id").cloned().unwrap_or(Value::Null),
                "content": content,
            }));
        } else if matches!(role, Some("developer" | "system")) {
            out.push(chat_note(&plain(item.get("content"))));
        } else if role == Some("user") {
            match item.get("content") {
                Some(Value::String(text)) => out.push(json!({"role": "user", "content": text})),
                other => out.push(chat_user(&responses_parts(
                    other
                        .and_then(Value::as_array)
                        .map(|items| items.as_slice())
                        .unwrap_or(&[]),
                ))),
            }
        } else if role == Some("assistant") {
            let text = plain(item.get("content"));
            if !text.is_empty() {
                if let Some(last) = out.last_mut()
                    && last.get("role").and_then(Value::as_str) == Some("assistant")
                    && !truthy(last.get("tool_calls"))
                {
                    let existing = last
                        .as_object_mut()
                        .expect("assistant message is an object")
                        .get("content")
                        .cloned()
                        .unwrap_or(Value::String(String::new()));
                    let before = existing.as_str().unwrap_or("").to_owned();
                    last.as_object_mut()
                        .expect("assistant message is an object")
                        .insert("content".to_owned(), Value::String(before + &text));
                } else {
                    out.push(json!({"role": "assistant", "content": text}));
                }
            }
        }
    }
    out
}

/// Chat Completions messages as Responses items.
pub fn chat_to_responses(items: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for item in items {
        let role = item.get("role").and_then(Value::as_str);
        let content = item.get("content");
        match role {
            Some("system" | "developer") => out.push(json!({
                "type": "message", "role": "developer",
                "content": [{"type": "input_text", "text": plain(content)}],
            })),
            Some("user") => {
                let parts = match content {
                    Some(Value::String(text)) => vec![json!({"type": "input_text", "text": text})],
                    other => responses_parts(
                        other
                            .and_then(Value::as_array)
                            .map(|items| items.as_slice())
                            .unwrap_or(&[]),
                    ),
                };
                if !parts.is_empty() {
                    out.push(json!({"type": "message", "role": "user", "content": parts}));
                }
            }
            Some("assistant") => {
                let text = plain(content);
                if !text.is_empty() {
                    out.push(json!({"type": "message", "role": "assistant",
                        "content": [{"type": "output_text", "text": text}]}));
                }
                for call in item
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .map(|items| items.as_slice())
                    .unwrap_or(&[])
                {
                    let function = call.get("function");
                    out.push(json!({
                        "type": "function_call",
                        "call_id": call.get("id").cloned().unwrap_or(Value::Null),
                        "name": function.and_then(|f| f.get("name")).cloned().unwrap_or(Value::Null),
                        "arguments": function.and_then(|f| f.get("arguments")).and_then(Value::as_str)
                            .filter(|text| !text.is_empty()).unwrap_or("{}"),
                    }));
                }
            }
            Some("tool") => {
                let output = match content {
                    Some(Value::String(text)) => text.clone(),
                    other => plain(other),
                };
                out.push(json!({
                    "type": "function_call_output",
                    "call_id": item.get("tool_call_id").cloned().unwrap_or(Value::Null),
                    "output": output,
                }));
            }
            _ => {}
        }
    }
    out
}

// ---- the page's small helpers ------------------------------------------------------------------------------------- #

fn truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Null) | None => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(items)) => !items.is_empty(),
    }
}

fn plain(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|block| {
                matches!(
                    block.get("type").and_then(Value::as_str),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .map(|block| match block.get("text") {
                Some(value) if truthy(Some(value)) => python_str(value),
                _ => String::new(),
            })
            .collect(),
        _ => String::new(),
    }
}

fn python_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(python_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(key, value)| format!(
                    "{}: {}",
                    python_repr(&Value::String(key.clone())),
                    python_repr(value)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn python_repr(value: &Value) -> String {
    match value {
        Value::String(text) => format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'")),
        other => python_str(other),
    }
}

fn responses_parts(blocks: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for block in blocks {
        let kind = block.get("type").and_then(Value::as_str);
        match kind {
            Some("text" | "input_text" | "output_text") if truthy(block.get("text")) => {
                out.push(json!({"type": "input_text", "text": block.get("text")}));
            }
            Some("image") => {
                let source = block.get("source").filter(|value| value.is_object());
                let media = source
                    .and_then(|value| value.get("media_type"))
                    .map(python_str)
                    .unwrap_or_else(|| "None".to_owned());
                let data = source
                    .and_then(|value| value.get("data"))
                    .map(python_str)
                    .unwrap_or_else(|| "None".to_owned());
                if source
                    .and_then(|value| value.get("type"))
                    .and_then(Value::as_str)
                    == Some("base64")
                {
                    out.push(json!({"type": "input_image",
                        "image_url": format!("data:{media};base64,{data}")}));
                } else {
                    out.push(json!({"type": "input_text", "text": OTHER_URL_IMAGE}));
                }
            }
            Some("image_url") => {
                let url = match block.get("image_url") {
                    Some(Value::Object(map)) => map.get("url"),
                    other => other,
                };
                if truthy(url) {
                    out.push(json!({"type": "input_image", "image_url": python_str(url.unwrap())}));
                }
            }
            Some("input_image") if truthy(block.get("image_url")) => {
                out.push(json!({"type": "input_image",
                    "image_url": python_str(block.get("image_url").unwrap())}));
            }
            _ => {}
        }
    }
    out
}

fn anthropic_parts(content: Option<&Value>) -> Vec<Value> {
    let Some(content) = content else {
        return Vec::new();
    };
    if let Value::String(text) = content {
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![json!({"type": "text", "text": text})]
        };
    }
    let mut out = Vec::new();
    for block in content.as_array().into_iter().flatten() {
        let kind = block.get("type").and_then(Value::as_str);
        match kind {
            Some("input_text" | "output_text" | "text") if truthy(block.get("text")) => {
                out.push(json!({"type": "text", "text": block.get("text")}));
            }
            Some("refusal") if truthy(block.get("refusal")) => {
                out.push(json!({"type": "text", "text": block.get("refusal")}));
            }
            Some("input_image" | "image_url") => {
                let url = match block.get("image_url") {
                    Some(Value::Object(map)) => map.get("url"),
                    other => other,
                };
                let raw = url.map(python_str).unwrap_or_default();
                if let Some((media, data)) = data_url(&raw) {
                    out.push(json!({"type": "image", "source": {
                        "type": "base64", "media_type": media, "data": data,
                    }}));
                } else {
                    out.push(json!({"type": "text", "text": OTHER_URL_IMAGE}));
                }
            }
            _ => {}
        }
    }
    out
}

fn data_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (head, data) = rest.split_once(";base64,")?;
    Some((head.to_owned(), data.to_owned()))
}

fn chat_user(parts: &[Value]) -> Value {
    if parts
        .iter()
        .all(|part| part.get("type").and_then(Value::as_str) == Some("input_text"))
    {
        let text = parts
            .iter()
            .map(|part| part.get("text").and_then(Value::as_str).unwrap_or(""))
            .collect::<String>();
        return json!({"role": "user", "content": text});
    }
    let content: Vec<Value> = parts
        .iter()
        .map(|part| {
            if part.get("type").and_then(Value::as_str) == Some("input_image") {
                json!({"type": "image_url", "image_url": {"url": part.get("image_url")}})
            } else {
                json!({"type": "text", "text": part.get("text").cloned().unwrap_or(Value::String(String::new()))})
            }
        })
        .collect();
    json!({"role": "user", "content": content})
}

fn chat_note(text: &str) -> Value {
    json!({"role": "user", "content": text})
}

fn anthropic_id(
    raw: Option<&Value>,
    mapping: &mut std::collections::BTreeMap<String, String>,
) -> Value {
    let raw = raw.map(python_str).unwrap_or_default();
    if let Some(found) = mapping.get(&raw) {
        return Value::String(found.clone());
    }
    if valid_anthropic_id(&raw) && !mapping.values().any(|value| value == &raw) {
        mapping.insert(raw.clone(), raw.clone());
        return Value::String(raw);
    }
    let stem: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let stem = stem.trim_matches('_');
    let stem = if stem.is_empty() { "call" } else { stem };
    let digest = Sha256::digest(raw.as_bytes());
    let suffix = digest[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let candidate = format!("{stem}_{suffix}");
    let candidate: String = candidate.chars().take(64).collect();
    mapping.insert(raw, candidate.clone());
    Value::String(candidate)
}

fn valid_anthropic_id(value: &str) -> bool {
    (1..=64).contains(&value.chars().count())
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Python `json.dumps` default formatting: `", "` and `": "` separators and ASCII escapes.
fn python_json(value: Value) -> String {
    let mut buffer = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut buffer, PythonFormatter);
    value
        .serialize(&mut serializer)
        .expect("a JSON value serializes without an error");
    String::from_utf8(buffer).expect("serializer writes UTF-8")
}

struct PythonFormatter;

impl Formatter for PythonFormatter {
    fn begin_array_value<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }

    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        for ch in fragment.chars() {
            if ch.is_ascii() {
                writer.write_all(&[ch as u8])?;
            } else {
                let mut units = [0u16; 2];
                for unit in ch.encode_utf16(&mut units) {
                    write!(writer, "\\u{unit:04x}")?;
                }
            }
        }
        Ok(())
    }
}
