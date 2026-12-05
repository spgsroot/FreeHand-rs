//! OpenAI-compatible Chat Completions requests, transcript helpers and non-streamed replies, ported from `Chat` and
//! the `_chat_*` helpers in `freehand/runtime/providers.py`.
//!
//! The transcript is the `messages` list without the system message, which comes from the prompt. [`body`] turns the
//! configured name, prompt, transcript and tool specs into the wire body, keeping each vendor's reasoning switches,
//! Mistral's tool-call IDs, OpenRouter's Anthropic cache hints and the configured deployment account. [`from_json`]
//! normalizes a reply a service sent instead of a stream; [`digest`] splits an assembled reply into the transcript
//! items, tool calls and reply text the agent loop consumes. Streaming lives in [`super::chat_stream`].

use std::collections::HashMap;
use std::io;

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::responses::Context;
use super::{deployment, python_str, truthy};

/// The prompt's wording for an attached image, filling `{image_part}`.
pub const IMAGE_PART: &str = "an image_url part";

/// Stands in for an image the API rejected.
pub const IMAGE_REMOVED: &str =
    "[harness] an attached image was removed because the API rejected it as invalid image data]";

const IMAGE_NOT_SENT: &str = "[harness] image not sent: missing or invalid image URL or source.";
const REASONING_KEYS: [&str; 3] = ["reasoning_content", "reasoning", "reasoning_details"];

/// Hosts whose thinking models want earlier `reasoning_content` back during tool-call turns.
const INTERLEAVED_HOSTS: [&str; 12] = [
    "deepseek.com",
    "moonshot.ai",
    "moonshot.cn",
    "kimi.ai",
    "kimi.com",
    "bigmodel.cn",
    "z.ai",
    "minimax.io",
    "minimax.cn",
    "minimaxi.com",
    "aliyuncs.com",
    "qwencloud.com",
];

/// Hosts where a tool-call turn without `reasoning_content` is rejected outright, so an empty field is filled in.
const FILL_HOSTS: [&str; 7] = [
    "deepseek.com",
    "moonshot.ai",
    "moonshot.cn",
    "kimi.ai",
    "kimi.com",
    "bigmodel.cn",
    "z.ai",
];

const MISTRAL_MODELS: [&str; 5] = ["mistral", "codestral", "devstral", "ministral", "pixtral"];

/// A tool call from a normalized reply, in the shape the agent loop consumes.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// The wire value: a string for a normal call, `null` when the service sent none.
    pub call_id: Value,
    pub name: Option<String>,
    /// JSON text; `"{}"` when the service sent no usable argument text.
    pub arguments: String,
}

/// The transcript items, tool calls and reply text of one Chat Completions response.
#[derive(Debug, Clone, PartialEq)]
pub struct Digest {
    pub items: Vec<Item>,
    pub calls: Vec<Call>,
    pub reply: String,
}

type Item = Map<String, Value>;

/// A user message from Responses-style parts (`input_text` and the service's image part).
pub fn user(parts: &[Value]) -> Item {
    let plain = parts
        .iter()
        .all(|part| part.get("type").and_then(Value::as_str) == Some("input_text"));
    let mut message = Item::new();
    message.insert("role".to_owned(), json!("user"));
    if plain {
        let text: String = parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect();
        message.insert("content".to_owned(), Value::String(text));
    } else {
        let content = parts
            .iter()
            .map(|part| {
                if part.get("type").and_then(Value::as_str) == Some("input_image") {
                    json!({
                        "type": "image_url",
                        "image_url": {"url": part.get("image_url").cloned().unwrap_or(Value::Null)},
                    })
                } else {
                    json!({
                        "type": "text",
                        "text": part.get("text").cloned().unwrap_or_else(|| json!("")),
                    })
                }
            })
            .collect();
        message.insert("content".to_owned(), Value::Array(content));
    }
    message
}

/// A harness note or status line: plain user text in this API's transcript.
pub fn note(text: &str) -> Item {
    let mut message = Item::new();
    message.insert("role".to_owned(), json!("user"));
    message.insert("content".to_owned(), Value::String(text.to_owned()));
    message
}

/// The result of one tool call.
pub fn tool_result(call_id: &Value, output: &str) -> Item {
    let mut message = Item::new();
    message.insert("role".to_owned(), json!("tool"));
    message.insert("tool_call_id".to_owned(), call_id.clone());
    message.insert("content".to_owned(), Value::String(output.to_owned()));
    message
}

/// Give every assistant tool call without a result an error result right after its assistant message, where this API
/// expects tool messages. Returns how many were added.
pub fn pair_calls(items: &mut Vec<Item>, text: &str) -> usize {
    let missing = open_calls(items);
    let mut added = 0;
    let mut index = 0;
    while index < items.len() {
        let mut new = Vec::new();
        if items[index].get("role").and_then(Value::as_str) == Some("assistant")
            && let Some(Value::Array(calls)) = items[index].get("tool_calls")
        {
            for call in calls {
                let id = call.get("id").cloned().unwrap_or(Value::Null);
                if missing.contains(&id) {
                    new.push(tool_result(&id, text));
                }
            }
        }
        let count = new.len();
        if count > 0 {
            items.splice(index + 1..index + 1, new);
        }
        added += count;
        index += 1 + count;
    }
    added
}

/// Call IDs that have no tool result yet (after an interrupt).
pub fn open_calls(items: &[Item]) -> Vec<Value> {
    let answered: Vec<Option<&Value>> = items
        .iter()
        .filter(|item| item.get("role").and_then(Value::as_str) == Some("tool"))
        .map(|item| item.get("tool_call_id"))
        .collect();
    let mut open = Vec::new();
    for item in items {
        if item.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(Value::Array(calls)) = item.get("tool_calls") else {
            continue;
        };
        for call in calls {
            let id = call.get("id");
            if !answered.contains(&id) {
                open.push(id.cloned().unwrap_or(Value::Null));
            }
        }
    }
    open
}

/// Replace every image part with the harness note, in place. Returns how many were replaced.
pub fn strip_images(items: &mut [Item]) -> usize {
    let mut removed = 0;
    for item in items {
        let Some(Value::Array(parts)) = item.get("content") else {
            continue;
        };
        let mut kept = Vec::with_capacity(parts.len());
        for part in parts {
            let image = part
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| matches!(kind, "image_url" | "input_image" | "image"));
            if image {
                removed += 1;
                kept.push(json!({"type": "text", "text": IMAGE_REMOVED}));
            } else {
                kept.push(part.clone());
            }
        }
        item.insert("content".to_owned(), Value::Array(kept));
    }
    removed
}

/// Remove every reasoning key, in place. Returns how many fields were removed.
pub fn strip_reasoning(items: &mut [Item]) -> usize {
    let mut removed = 0;
    for item in items {
        for key in REASONING_KEYS {
            if item.remove(key).is_some() {
                removed += 1;
            }
        }
    }
    removed
}

/// Convert tool specs into this API's function wrappers.
pub fn tools(specs: &[Value]) -> Vec<Value> {
    specs
        .iter()
        .map(|spec| {
            json!({
                "type": "function",
                "function": {
                    "name": spec.get("name").cloned().unwrap_or(Value::Null),
                    "description": spec.get("description").cloned().unwrap_or(Value::Null),
                    "parameters": spec.get("parameters").cloned().unwrap_or(Value::Null),
                },
            })
        })
        .collect()
}

/// Repair known image wrappers on send; the editable transcript keeps the original attachments.
pub fn normalize_images(items: &[Item]) -> Vec<Item> {
    items
        .iter()
        .map(|item| match item.get("content") {
            Some(Value::Array(blocks)) => {
                let mut message = item.clone();
                message.insert(
                    "content".to_owned(),
                    Value::Array(blocks.iter().map(normalize_image).collect()),
                );
                message
            }
            _ => item.clone(),
        })
        .collect()
}

fn normalize_image(block: &Value) -> Value {
    let Value::Object(fields) = block else {
        return block.clone();
    };
    let Some(kind) = fields.get("type").and_then(Value::as_str) else {
        return block.clone();
    };
    if !matches!(kind, "image_url" | "input_image" | "image") {
        return block.clone();
    }
    let raw_image_url = fields.get("image_url");
    if kind == "image_url"
        && let Some(Value::Object(image_url)) = raw_image_url
        && image_url
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|url| !url.is_empty())
    {
        return block.clone();
    }
    let mut raw = raw_image_url.cloned();
    let mut detail = fields.get("detail").cloned();
    if kind == "image" {
        raw = None;
        let source = fields.get("source");
        if valid_image_source(source) {
            let source = source.expect("a valid source is an object");
            raw = Some(
                if source.get("type").and_then(Value::as_str) == Some("url") {
                    source.get("url").cloned().unwrap_or(Value::Null)
                } else {
                    let media_type = source
                        .get("media_type")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let data = source.get("data").and_then(Value::as_str).unwrap_or("");
                    Value::String(format!("data:{media_type};base64,{data}"))
                },
            );
        }
    }
    // Models sometimes paste an entire image block into its own image_url field.
    while matches!(raw, Some(Value::Object(_))) {
        let Value::Object(nested) = raw.take().expect("matched an object") else {
            unreachable!();
        };
        if let Some(found) = nested.get("detail") {
            detail = Some(found.clone());
        }
        if let Some(url) = nested
            .get("url")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
        {
            raw = Some(Value::String(url.to_owned()));
            break;
        }
        raw = nested.get("image_url").cloned();
    }
    if let Some(Value::String(url)) = raw.filter(truthy) {
        let mut image_url = Map::new();
        image_url.insert("url".to_owned(), Value::String(url));
        if let Some(detail @ Value::String(text)) = detail.as_ref()
            && matches!(text.as_str(), "auto" | "low" | "high")
        {
            image_url.insert("detail".to_owned(), detail.clone());
        }
        let mut image = Map::new();
        image.insert("type".to_owned(), json!("image_url"));
        image.insert("image_url".to_owned(), Value::Object(image_url));
        if let Some(cache) = fields.get("cache_control") {
            image.insert("cache_control".to_owned(), cache.clone());
        }
        return Value::Object(image);
    }
    let mut placeholder = Map::new();
    placeholder.insert("type".to_owned(), json!("text"));
    placeholder.insert("text".to_owned(), json!(IMAGE_NOT_SENT));
    if let Some(cache) = fields.get("cache_control") {
        placeholder.insert("cache_control".to_owned(), cache.clone());
    }
    Value::Object(placeholder)
}

fn valid_image_source(source: Option<&Value>) -> bool {
    let Some(Value::Object(fields)) = source else {
        return false;
    };
    match fields.get("type").and_then(Value::as_str) {
        Some("url") => fields
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|url| !url.is_empty()),
        Some("base64") => {
            matches!(
                fields.get("media_type").and_then(Value::as_str),
                Some("image/png" | "image/jpeg" | "image/gif" | "image/webp")
            ) && fields
                .get("data")
                .and_then(Value::as_str)
                .is_some_and(|data| !data.is_empty())
        }
        _ => false,
    }
}

/// The Chat Completions wire body.
///
/// `config` is the session config (`api_base`, `model`, `accounts`, `stream`, `send_reasoning`, `reasoning_effort`,
/// `max_output_tokens`, `request_extra`, ...). `no_stream_options` is the fallback a caller sets after a service
/// rejected `stream_options`. The body keeps `model` as configured before [`deployment`] maps a gateway account.
pub fn body(
    config: &Map<String, Value>,
    context: &Context<'_>,
    no_stream_options: bool,
) -> io::Result<Value> {
    let api_base = config.get("api_base").and_then(Value::as_str).unwrap_or("");
    let (host, raw, slug) = target(api_base, context.model);
    let (send_reasoning, fill_empty) =
        sends_reasoning(config.get("send_reasoning"), &host, &slug, context.items);
    let mistral = host.ends_with("mistral.ai") || starts(&slug, &MISTRAL_MODELS);
    let mut ids = HashMap::new();
    let mut messages: Vec<Item> = Vec::with_capacity(context.items.len() + 1);
    let mut system = Item::new();
    system.insert("role".to_owned(), json!("system"));
    system.insert(
        "content".to_owned(),
        Value::String(context.instructions.to_owned()),
    );
    messages.push(system);
    for item in normalize_images(context.items) {
        match item.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                let mut message = item.clone();
                if !send_reasoning {
                    for key in REASONING_KEYS {
                        message.remove(key);
                    }
                }
                let has_reasoning = REASONING_KEYS
                    .iter()
                    .any(|key| message.get(*key).is_some_and(truthy));
                let has_content = message.get("content").is_some_and(truthy);
                let has_calls = message.get("tool_calls").is_some_and(truthy);
                if !has_content && !has_calls && !(send_reasoning && has_reasoning) {
                    continue; // nothing to send (a cut-off reply); most APIs reject it
                }
                if message.get("content").is_none_or(Value::is_null) {
                    message.insert("content".to_owned(), json!(""));
                }
                if send_reasoning
                    && fill_empty
                    && has_calls
                    && !message.contains_key("reasoning_content")
                {
                    let reasoning = message.get("reasoning").filter(|value| truthy(value));
                    message.insert(
                        "reasoning_content".to_owned(),
                        Value::String(reasoning.map(python_str).unwrap_or_default()),
                    );
                }
                if mistral
                    && has_calls
                    && let Some(Value::Array(calls)) = message.get_mut("tool_calls")
                {
                    for call in calls.iter_mut() {
                        if let Value::Object(fields) = call {
                            let id = mistral_id(fields.get("id"), &mut ids);
                            fields.insert("id".to_owned(), Value::String(id));
                        }
                    }
                }
                messages.push(message);
            }
            Some("tool") if mistral => {
                let id = mistral_id(item.get("tool_call_id"), &mut ids);
                let mut message = item.clone();
                message.insert("tool_call_id".to_owned(), Value::String(id));
                messages.push(message);
            }
            _ => {
                let user_after_tool = mistral
                    && item.get("role").and_then(Value::as_str) == Some("user")
                    && messages
                        .last()
                        .and_then(|message| message.get("role"))
                        .and_then(Value::as_str)
                        == Some("tool");
                if user_after_tool {
                    let mut bridge = note("Done.");
                    bridge.insert("role".to_owned(), json!("assistant"));
                    messages.push(bridge);
                }
                messages.push(item);
            }
        }
    }
    if host.contains("openrouter.ai") && (raw.contains("anthropic/") || slug.starts_with("claude-"))
    {
        mark_anthropic_cache(&mut messages);
    }
    let stream = config.get("stream").is_none_or(truthy);
    let mut body = Map::new();
    body.insert(
        "model".to_owned(),
        Value::String(deployment(context.model, config.get("accounts")).into_owned()),
    );
    body.insert(
        "messages".to_owned(),
        Value::Array(messages.into_iter().map(Value::Object).collect()),
    );
    body.insert("tools".to_owned(), Value::Array(tools(context.tools)));
    body.insert("stream".to_owned(), Value::Bool(stream));
    if stream && !no_stream_options {
        body.insert("stream_options".to_owned(), json!({"include_usage": true}));
    }
    if let Some(limit) = config
        .get("max_output_tokens")
        .filter(|value| truthy(value))
    {
        let key = if uses_max_completion_tokens(&slug) {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        body.insert(
            key.to_owned(),
            Value::from(super::responses::output_limit(limit)?),
        );
    }
    body.extend(effort_fields(config.get("reasoning_effort"), &host, &slug));
    if let Some(Value::Object(extra)) = config.get("request_extra").filter(|value| truthy(value)) {
        body.extend(extra.clone());
    }
    Ok(Value::Object(body))
}

/// The request headers in the order the Python dict keeps them. `Authorization` is omitted without a token, and only
/// an OpenRouter host carries the session-affinity header.
pub fn headers(
    api_base: &str,
    token: Option<&str>,
    session_id: &str,
) -> io::Result<Vec<(&'static str, String)>> {
    let mut headers = vec![("Content-Type", "application/json".to_owned())];
    if let Some(token) = token.filter(|token| !token.is_empty()) {
        headers.push(("Authorization", format!("Bearer {token}")));
    }
    if hostname(api_base).contains("openrouter.ai") {
        headers.push(("x-session-id", uuid_text(session_id)?));
    }
    Ok(headers)
}

/// The completions endpoint of `api_base`.
pub fn url(api_base: &str) -> String {
    format!("{}/chat/completions", api_base.trim_end_matches('/'))
}

/// Whether a 200 JSON body is a finished Chat Completions reply: choices carry a message and a finish reason.
pub fn complete(data: &Value) -> bool {
    let Some(Value::Array(choices)) = data.get("choices").filter(|value| truthy(value)) else {
        return false;
    };
    let Some(choice) = choices.first() else {
        return false;
    };
    let Value::Object(fields) = choice else {
        return false;
    };
    matches!(fields.get("message"), Some(Value::Object(_)))
        && fields
            .get("finish_reason")
            .is_some_and(|reason| !reason.is_null())
}

/// Normalize a non-streamed reply into the response object a streamed call returns.
pub fn from_json(data: &Value) -> Value {
    let choice = data
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(Value::as_object);
    let message = choice
        .and_then(|choice| choice.get("message"))
        .and_then(Value::as_object);
    let finish = choice.and_then(|choice| choice.get("finish_reason"));
    let length = finish.and_then(Value::as_str) == Some("length");
    let mut output = Map::new();
    output.insert("role".to_owned(), json!("assistant"));
    output.insert(
        "content".to_owned(),
        message
            .and_then(|message| message.get("content"))
            .filter(|value| truthy(value))
            .cloned()
            .unwrap_or_else(|| json!("")),
    );
    if let Some(calls) = message
        .and_then(|message| message.get("tool_calls"))
        .filter(|value| truthy(value))
    {
        output.insert("tool_calls".to_owned(), calls.clone());
    }
    if let Some(reasoning) = message.and_then(|message| {
        message
            .get("reasoning_content")
            .filter(|value| truthy(value))
            .or_else(|| message.get("reasoning").filter(|value| truthy(value)))
    }) {
        output.insert("reasoning_content".to_owned(), reasoning.clone());
    }
    if let Some(details) = message
        .and_then(|message| message.get("reasoning_details"))
        .filter(|value| truthy(value))
    {
        output.insert("reasoning_details".to_owned(), details.clone());
    }
    let usage_value = data
        .get("usage")
        .filter(|value| truthy(value))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let refused = message
        .and_then(|message| message.get("refusal"))
        .is_some_and(truthy)
        || finish.and_then(Value::as_str) == Some("content_filter");
    let mut response = Map::new();
    response.insert("output".to_owned(), Value::Object(output));
    response.insert("usage".to_owned(), super::chat_stream::usage(&usage_value));
    response.insert(
        "model".to_owned(),
        data.get("model").cloned().unwrap_or(Value::Null),
    );
    response.insert(
        "status".to_owned(),
        json!(if length { "incomplete" } else { "completed" }),
    );
    response.insert(
        "refusal".to_owned(),
        if refused {
            json!({"type": "refusal"})
        } else {
            Value::Null
        },
    );
    response.insert(
        "incomplete_details".to_owned(),
        if length {
            json!({"reason": "length"})
        } else {
            Value::Null
        },
    );
    Value::Object(response)
}

/// Split an assembled reply into transcript items, tool calls and reply text.
pub fn digest(response: &Value, keep_reasoning: bool) -> Digest {
    let mut message = match response.get("output").filter(|value| truthy(value)) {
        Some(Value::Object(fields)) => fields.clone(),
        _ => {
            let mut fields = Item::new();
            fields.insert("role".to_owned(), json!("assistant"));
            fields.insert("content".to_owned(), json!(""));
            fields
        }
    };
    if !keep_reasoning {
        for key in REASONING_KEYS {
            message.remove(key);
        }
    }
    let mut calls = Vec::new();
    if let Some(Value::Array(tool_calls)) = message.get("tool_calls") {
        for call in tool_calls {
            let function = call.get("function").and_then(Value::as_object);
            calls.push(Call {
                call_id: call.get("id").cloned().unwrap_or(Value::Null),
                name: function
                    .and_then(|function| function.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                arguments: call_arguments(function.and_then(|function| function.get("arguments"))),
            });
        }
    }
    let reply = text_of(message.get("content"));
    Digest {
        items: vec![message],
        calls,
        reply,
    }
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

/// `(send_reasoning, fill_empty_on_tool_calls)` for the configured switch and vendor.
fn sends_reasoning(
    setting: Option<&Value>,
    host: &str,
    slug: &str,
    items: &[Item],
) -> (bool, bool) {
    let slug = slug.to_lowercase();
    let interleaved = INTERLEAVED_HOSTS
        .iter()
        .any(|suffix| host.ends_with(suffix))
        || interleaved_slug(&slug)
        || items
            .iter()
            .any(|item| item.get("reasoning_details").is_some_and(truthy));
    let fill_empty =
        FILL_HOSTS.iter().any(|suffix| host.ends_with(suffix)) || fill_empty_slug(&slug);
    match setting.and_then(switch) {
        Some(true) => (true, fill_empty),
        Some(false) => (false, false),
        None => (interleaved || host.contains("openrouter.ai"), fill_empty),
    }
}

/// `setting in (True, "on", "true", "always")` and its off counterpart, including Python's numeric equality.
fn switch(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => number.as_f64().and_then(|number| {
            if number == 1.0 {
                Some(true)
            } else if number == 0.0 {
                Some(false)
            } else {
                None
            }
        }),
        Value::String(text) => match text.as_str() {
            "on" | "true" | "always" => Some(true),
            "off" | "false" | "never" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn interleaved_slug(slug: &str) -> bool {
    if let Some(rest) = slug.strip_prefix("deepseek-")
        && (rest.starts_with("reasoner")
            || rest.starts_with("flash")
            || rest.starts_with("v3.2")
            || rest.strip_prefix('r').is_some_and(starts_digit)
            || rest
                .strip_prefix('v')
                .is_some_and(|tail| starts_digit_between(tail, 4, 9)))
    {
        return true;
    }
    if let Some(rest) = slug.strip_prefix("kimi-k") {
        return starts_digit_between(rest, 2, 9);
    }
    if let Some(rest) = slug.strip_prefix("glm-") {
        return if let Some(minor) = rest.strip_prefix("4.") {
            starts_digit_between(minor, 5, 9)
        } else {
            starts_digit_between(rest, 5, 9)
        };
    }
    if let Some(rest) = slug.strip_prefix("minimax-m") {
        return starts_digit_between(rest, 2, 9);
    }
    if let Some(rest) = slug.strip_prefix("qwen") {
        return starts_digit_between(rest, 3, 9);
    }
    slug.starts_with("qwq")
}

fn fill_empty_slug(slug: &str) -> bool {
    if let Some(rest) = slug.strip_prefix("deepseek-") {
        rest.starts_with("reasoner")
            || rest.strip_prefix('r').is_some_and(starts_digit)
            || rest
                .strip_prefix('v')
                .is_some_and(|tail| starts_digit_between(tail, 4, 9))
    } else if let Some(rest) = slug.strip_prefix("kimi-k") {
        starts_digit_between(rest, 2, 9)
    } else {
        slug.starts_with("glm-")
    }
}

fn starts_digit(text: &str) -> bool {
    text.as_bytes().first().is_some_and(u8::is_ascii_digit)
}

fn starts_digit_between(text: &str, min: u8, max: u8) -> bool {
    text.as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_digit() && (min..=max).contains(&(byte - b'0')))
}

/// The vendor fields that carry the selected effort, without changing the level.
fn effort_fields(effort: Option<&Value>, host: &str, slug: &str) -> Map<String, Value> {
    if !effort.is_some_and(truthy) {
        return Map::new();
    }
    let effort = python_str(effort.expect("checked truthy"));
    let off = matches!(effort.as_str(), "none" | "off");
    let mut fields = Map::new();
    if host.contains("openrouter.ai") {
        fields.insert(
            "reasoning".to_owned(),
            json!({"effort": if off { "none" } else { effort.as_str() }}),
        );
        return fields;
    }
    if host.ends_with("deepseek.com")
        || starts(slug, &["deepseek-reasoner", "deepseek-v3.2", "deepseek-v4"])
    {
        if off {
            fields.insert("thinking".to_owned(), json!({"type": "disabled"}));
        } else {
            fields.insert("thinking".to_owned(), json!({"type": "enabled"}));
            if starts(slug, &["deepseek-v4", "deepseek-flash"]) {
                fields.insert("reasoning_effort".to_owned(), json!(effort));
            }
        }
    } else if host.ends_with("moonshot.ai")
        || host.ends_with("moonshot.cn")
        || host.ends_with("kimi.ai")
        || host.ends_with("kimi.com")
        || starts(slug, &["kimi-k2", "kimi-k3"])
    {
        if slug.starts_with("kimi-k3") {
            if !off {
                fields.insert("reasoning_effort".to_owned(), json!(effort));
            }
        } else if slug.starts_with("kimi-k2.7") {
            fields.insert("thinking".to_owned(), json!({"type": "enabled"}));
        } else if starts(slug, &["kimi-k2.5", "kimi-k2.6"]) {
            fields.insert(
                "thinking".to_owned(),
                json!({"type": if off { "disabled" } else { "enabled" }}),
            );
        }
    } else if host.ends_with("bigmodel.cn")
        || host.ends_with("z.ai")
        || starts(slug, &["glm-4.5", "glm-4.6", "glm-4.7", "glm-5"])
    {
        if slug.starts_with("glm-5.3") {
            fields.insert("thinking".to_owned(), json!({"type": "enabled"}));
            if !off {
                fields.insert("reasoning_effort".to_owned(), json!(effort));
            }
        } else {
            fields.insert(
                "thinking".to_owned(),
                json!({"type": if off { "disabled" } else { "enabled" }}),
            );
        }
    } else if host.ends_with("minimax.io")
        || host.ends_with("minimax.cn")
        || host.ends_with("minimaxi.com")
        || starts(slug, &["minimax-m2", "minimax-m3"])
    {
        if slug.starts_with("minimax-m3.1") {
            // MiniMax-M3.1-Flash always thinks; disabled/none is a 400.
        } else if slug.starts_with("minimax-m3") {
            fields.insert(
                "thinking".to_owned(),
                json!({"type": if off { "disabled" } else { "adaptive" }}),
            );
        }
    } else if host.ends_with("aliyuncs.com") || host.ends_with("qwencloud.com") {
        if off {
            fields.insert("enable_thinking".to_owned(), json!(false));
        } else {
            fields.insert("enable_thinking".to_owned(), json!(true));
            if starts(slug, &["qwen3.8", "qwen4"]) {
                fields.insert("reasoning_effort".to_owned(), json!(effort));
            }
        }
    } else if host.ends_with("mistral.ai")
        || starts(
            slug,
            &["mistral-large-4", "mistral-medium-26", "mistral-medium-3"],
        )
    {
        if slug.starts_with("mistral-large-4") {
            if !off {
                fields.insert("reasoning_effort".to_owned(), json!(effort));
            }
        } else if starts(slug, &["mistral-medium-26", "mistral-medium-3"]) {
            fields.insert(
                "reasoning_effort".to_owned(),
                json!(if off { "none" } else { effort.as_str() }),
            );
        }
    } else if host.ends_with("groq.com") && starts(slug, &["gpt-oss", "qwen3"]) {
        if off {
            if slug.starts_with("qwen3") {
                fields.insert("reasoning_effort".to_owned(), json!("none"));
            }
        } else {
            fields.insert("reasoning_effort".to_owned(), json!(effort));
        }
    } else if (host.contains("generativelanguage.googleapis.com")
        || starts(
            slug,
            &[
                "gemini-2.5",
                "gemini-3",
                "gemini-4",
                "o1",
                "o3",
                "o4",
                "gpt-5",
                "gpt-6",
                "grok-3-mini",
                "grok-4",
                "qwen3",
                "qwen4",
            ],
        ))
        && !(off && host.contains("generativelanguage.googleapis.com"))
    {
        fields.insert("reasoning_effort".to_owned(), json!(effort));
    }
    fields
}

/// OpenRouter forwards Anthropic `cache_control` breakpoints on `anthropic/*` models.
fn mark_anthropic_cache(messages: &mut [Item]) {
    let Some(last) = messages.len().checked_sub(1) else {
        return;
    };
    let targets: Vec<usize> = if last > 0 { vec![0, last] } else { vec![0] };
    for index in targets {
        let replacement = match messages[index].get("content") {
            Some(Value::String(text)) if !text.is_empty() => Some(json!([{
                "type": "text",
                "text": text,
                "cache_control": {"type": "ephemeral"},
            }])),
            Some(Value::Array(blocks))
                if !blocks.is_empty()
                    && blocks.last().is_some_and(|block| {
                        block.is_object() && block.get("cache_control").is_none()
                    }) =>
            {
                let mut blocks = blocks.clone();
                if let Some(Value::Object(fields)) = blocks.last_mut() {
                    fields.insert("cache_control".to_owned(), json!({"type": "ephemeral"}));
                }
                Some(Value::Array(blocks))
            }
            _ => None,
        };
        if let Some(content) = replacement {
            messages[index].insert("content".to_owned(), content);
        }
    }
}

/// Mistral requires 9-character alphanumeric tool-call IDs and rejects a user message right after a tool message.
fn mistral_id(raw: Option<&Value>, mapping: &mut HashMap<String, String>) -> String {
    let text = raw
        .filter(|value| truthy(value))
        .map(python_str)
        .unwrap_or_default();
    if let Some(mapped) = mapping.get(&text) {
        return mapped.clone();
    }
    let clean: String = text
        .chars()
        .filter(|character| character.is_alphanumeric())
        .collect();
    let digest = sha256_hex(&text);
    let mut candidate: String = if clean.chars().count() >= 9 {
        clean.chars().take(9).collect()
    } else {
        format!("{clean}{digest}").chars().take(9).collect()
    };
    if candidate.is_empty() {
        candidate = "call00001".to_owned();
    }
    while mapping.values().any(|used| used == &candidate) {
        candidate = sha256_hex(&format!("{candidate}x"))
            .chars()
            .take(9)
            .collect();
    }
    mapping.insert(text, candidate.clone());
    candidate
}

fn sha256_hex(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// `(host, raw model, slug)` the vendor checks read.
fn target(api_base: &str, model: &str) -> (String, String, String) {
    let host = hostname(api_base);
    let raw = model.to_lowercase();
    let slug = raw
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .split('@')
        .next()
        .unwrap_or_default()
        .to_owned();
    (host, raw, slug)
}

/// `urllib.parse.urlparse(...).hostname`, lowercased; empty without a scheme, like Python.
fn hostname(api_base: &str) -> String {
    let Some((_, rest)) = api_base.split_once("://") else {
        return String::new();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(inner) = host.strip_prefix('[') {
        inner.split(']').next().unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or_default()
    };
    host.to_ascii_lowercase()
}

/// `str(uuid.UUID(...))`: the lowercase hyphenated form, accepted from a bare hex string or a written-out UUID.
fn uuid_text(raw: &str) -> io::Result<String> {
    let text = raw.trim();
    let text = text
        .strip_prefix('{')
        .and_then(|text| text.strip_suffix('}'))
        .unwrap_or(text);
    let text = text
        .strip_prefix("urn:uuid:")
        .or_else(|| {
            text.strip_prefix("urn:")
                .and_then(|text| text.strip_prefix("uuid:"))
        })
        .unwrap_or(text);
    let mut hex = String::with_capacity(32);
    for character in text.chars() {
        match character {
            '-' => {}
            character if character.is_ascii_hexdigit() => hex.push(character.to_ascii_lowercase()),
            _ => return Err(invalid_uuid(raw)),
        }
    }
    if hex.len() != 32 {
        return Err(invalid_uuid(raw));
    }
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

fn invalid_uuid(raw: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("session_id is not a UUID: {raw}"),
    )
}

fn uses_max_completion_tokens(slug: &str) -> bool {
    starts(slug, &["o1", "o3", "o4", "gpt-5", "gpt-6"])
}

fn starts(text: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|prefix| text.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> Value {
        serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/chat_requests.json"
        )))
        .expect("the Python golden fixture is valid JSON")
    }

    #[test]
    fn request_bodies_match_the_python_goldens() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = fixture();
        for scenario in fixture["scenarios"].as_array().expect("scenarios") {
            let name = scenario["name"].as_str().expect("name");
            let config = scenario["config"].as_object().expect("config");
            let items = serde_json::from_value::<Vec<Item>>(scenario["items"].clone())?;
            let tools = scenario["tools"].as_array().expect("tools");
            let context = Context {
                model: scenario["model"].as_str().expect("model"),
                instructions: scenario["instructions"].as_str().expect("instructions"),
                items: &items,
                tools,
                session_id: "fixture",
            };
            let body = body(
                config,
                &context,
                scenario["no_stream_options"].as_bool().expect("flag"),
            )?;
            assert_eq!(body, scenario["expected"], "{name}");
        }
        Ok(())
    }

    #[test]
    fn nonstream_replies_match_the_python_goldens() {
        for reply in fixture()["replies"].as_array().expect("replies") {
            let name = reply["name"].as_str().expect("name");
            assert_eq!(from_json(&reply["data"]), reply["expected"], "{name}");
        }
    }

    #[test]
    fn digests_match_the_python_goldens() {
        for scenario in fixture()["digests"].as_array().expect("digests") {
            let name = scenario["name"].as_str().expect("name");
            let digest = digest(
                &scenario["response"],
                scenario["keep_reasoning"].as_bool().expect("flag"),
            );
            let calls: Vec<Value> = digest
                .calls
                .iter()
                .map(|call| json!({"call_id": call.call_id, "name": call.name, "arguments": call.arguments}))
                .collect();
            assert_eq!(
                json!({"items": digest.items, "calls": calls, "reply": digest.reply}),
                scenario["expected"],
                "{name}"
            );
        }
    }

    #[test]
    fn transcript_helpers_match_the_python_goldens() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = fixture();
        let helpers = &fixture["helpers"];
        assert_eq!(
            Value::Object(user(&[
                json!({"type": "input_text", "text": "a"}),
                json!({"type": "input_text", "text": "b"}),
            ])),
            helpers["user_plain"],
            "plain user parts"
        );
        assert_eq!(
            Value::Object(user(&[
                json!({"type": "input_text", "text": "see"}),
                json!({"type": "input_image", "image_url": "data:image/png;base64,QQ=="}),
            ])),
            helpers["user_image"]
        );
        assert_eq!(Value::Object(note("[harness] status")), helpers["note"]);
        assert_eq!(
            Value::Object(tool_result(&json!("call_1"), "ok")),
            helpers["tool_result"]
        );
        let specs = helpers["tools_input"].as_array().expect("tool specs");
        assert_eq!(Value::Array(tools(specs)), helpers["tools"]);

        let pair = &helpers["pair_calls"];
        let mut items = serde_json::from_value::<Vec<Item>>(pair["items"].clone())?;
        assert_eq!(
            pair_calls(&mut items, pair["text"].as_str().expect("text")),
            pair["added"]
        );
        assert_eq!(
            Value::Array(items.into_iter().map(Value::Object).collect()),
            pair["expected_items"]
        );

        let open = &helpers["open_calls"];
        let items = serde_json::from_value::<Vec<Item>>(open["items"].clone())?;
        assert_eq!(Value::Array(open_calls(&items)), open["expected"]);

        let stripped = &helpers["strip_images"];
        let mut items = serde_json::from_value::<Vec<Item>>(stripped["items"].clone())?;
        assert_eq!(strip_images(&mut items), stripped["expected_removed"]);
        assert_eq!(
            Value::Array(items.into_iter().map(Value::Object).collect()),
            stripped["expected_items"]
        );

        let reasoning = &helpers["strip_reasoning"];
        let mut items = serde_json::from_value::<Vec<Item>>(reasoning["items"].clone())?;
        assert_eq!(strip_reasoning(&mut items), reasoning["expected_removed"]);
        assert_eq!(
            Value::Array(items.into_iter().map(Value::Object).collect()),
            reasoning["expected_items"]
        );

        let images = &helpers["normalize_images"];
        let items = serde_json::from_value::<Vec<Item>>(images["items"].clone())?;
        assert_eq!(
            Value::Array(
                normalize_images(&items)
                    .into_iter()
                    .map(Value::Object)
                    .collect()
            ),
            images["expected"]
        );
        Ok(())
    }

    #[test]
    fn future_model_generations_keep_interleaved_reasoning() {
        for slug in [
            "deepseek-v5-pro",
            "kimi-k4",
            "glm-6",
            "qwen5-max",
            "minimax-m4",
        ] {
            let (send, _) = sends_reasoning(None, "proxy.local", slug, &[]);
            assert!(send, "{slug}");
        }
        for slug in ["gpt-6-astra", "mistral-large-4", "some-model"] {
            let (send, _) = sends_reasoning(None, "proxy.local", slug, &[]);
            assert!(!send, "{slug}");
        }
    }

    #[test]
    fn selected_effort_reaches_every_vendor_field() -> Result<(), Box<dyn std::error::Error>> {
        let cases = [
            ("https://openrouter.ai/api/v1", "anthropic/claude-opus-5-5"),
            ("https://api.deepseek.com/v1", "deepseek-v4-pro"),
            ("https://api.moonshot.ai/v1", "kimi-k3.1-pro"),
            ("https://api.z.ai/api/paas/v4", "glm-5.3"),
            (
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                "qwen3.8-max",
            ),
            ("https://api.mistral.ai/v1", "mistral-large-4"),
            ("https://api.mistral.ai/v1", "mistral-medium-3"),
            ("https://api.groq.com/openai/v1", "gpt-oss-120b"),
            (
                "https://generativelanguage.googleapis.com/v1beta/openai",
                "gemini-4-carbon",
            ),
            ("https://gateway.invalid/v1", "gpt-6-astra"),
            ("https://gateway.invalid/v1", "gemini-3-pro"),
        ];
        for (host, model) in cases {
            for effort in ["low", "medium", "high", "xhigh", "max"] {
                let config = json!({"api_base": host, "reasoning_effort": effort});
                let body = body(
                    config.as_object().expect("config"),
                    &Context {
                        model,
                        instructions: "test",
                        items: &[],
                        tools: &[],
                        session_id: "fixture",
                    },
                    false,
                )?;
                let sent = if host.contains("openrouter.ai") {
                    &body["reasoning"]["effort"]
                } else {
                    &body["reasoning_effort"]
                };
                assert_eq!(sent, effort, "{model} on {host}");
            }
        }
        Ok(())
    }

    #[test]
    fn headers_follow_the_python_rules() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            headers("https://api.deepseek.com/v1", None, "fixture")?,
            [("Content-Type", "application/json".to_owned())]
        );
        assert_eq!(
            headers("https://api.deepseek.com/v1", Some("secret"), "fixture")?,
            [
                ("Content-Type", "application/json".to_owned()),
                ("Authorization", "Bearer secret".to_owned()),
            ]
        );
        assert_eq!(
            headers(
                "https://openrouter.ai/api/v1",
                Some("secret"),
                "00000000000040008000000000000001"
            )?,
            [
                ("Content-Type", "application/json".to_owned()),
                ("Authorization", "Bearer secret".to_owned()),
                (
                    "x-session-id",
                    "00000000-0000-4000-8000-000000000001".to_owned()
                ),
            ]
        );
        assert!(headers("https://openrouter.ai/api/v1", None, "not-a-uuid").is_err());
        assert_eq!(
            url("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/chat/completions"
        );
        Ok(())
    }

    #[test]
    fn completion_predicate_requires_a_finished_message() {
        assert!(complete(&json!({
            "choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}]
        })));
        assert!(!complete(&json!({
            "choices": [{"message": {"content": "hi"}, "finish_reason": null}]
        })));
        assert!(!complete(&json!({"choices": []})));
        assert!(!complete(&json!({"error": {"message": "busy"}})));
    }

    #[test]
    fn mistral_ids_are_unique_and_consistent_across_call_and_result()
    -> Result<(), Box<dyn std::error::Error>> {
        let items = vec![
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": "", "tool_calls": [
                {"id": "abcdefgh1|first", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}},
                {"id": "abcdefgh1|second", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}},
            ]}),
            json!({"role": "tool", "tool_call_id": "abcdefgh1|first", "content": "a"}),
            json!({"role": "tool", "tool_call_id": "abcdefgh1|second", "content": "b"}),
        ];
        let items = serde_json::from_value::<Vec<Item>>(Value::Array(items))?;
        let body = body(
            json!({"api_base": "https://api.mistral.ai/v1"})
                .as_object()
                .unwrap(),
            &Context {
                model: "mistral-large-4",
                instructions: "test",
                items: &items,
                tools: &[],
                session_id: "fixture",
            },
            false,
        )?;
        let messages = body["messages"].as_array().expect("messages");
        let ids: Vec<&str> = messages[2]["tool_calls"]
            .as_array()
            .expect("calls")
            .iter()
            .map(|call| call["id"].as_str().expect("id"))
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1], "a colliding prefix gets a new digest");
        for id in &ids {
            assert_eq!(id.len(), 9);
            assert!(id.chars().all(char::is_alphanumeric));
        }
        assert_eq!(messages[3]["tool_call_id"], ids[0]);
        assert_eq!(messages[4]["tool_call_id"], ids[1]);
        Ok(())
    }

    #[test]
    fn an_assistant_with_only_reasoning_survives_a_reasoning_turn()
    -> Result<(), Box<dyn std::error::Error>> {
        let items = serde_json::from_value::<Vec<Item>>(json!([
            {"role": "assistant", "content": null, "reasoning_content": "thought"}
        ]))?;
        let config = json!({
            "api_base": "https://api.deepseek.com/v1", "send_reasoning": "auto"
        });
        let body = body(
            config.as_object().unwrap(),
            &Context {
                model: "deepseek-v4-pro",
                instructions: "test",
                items: &items,
                tools: &[],
                session_id: "fixture",
            },
            false,
        )?;
        assert_eq!(body["messages"][1]["content"], "");
        assert_eq!(body["messages"][1]["reasoning_content"], "thought");

        let generic = super::body(
            json!({"api_base": "https://gateway.invalid/v1", "send_reasoning": "auto"})
                .as_object()
                .unwrap(),
            &Context {
                model: "generic-model",
                instructions: "test",
                items: &items,
                tools: &[],
                session_id: "fixture",
            },
            false,
        )?;
        assert_eq!(generic["messages"].as_array().expect("messages").len(), 1);
        Ok(())
    }
}
