//! Anthropic Messages request encoding, ported from `Anthropic.params`, `sendable`, `materialize_images`,
//! `cache_points` and the request half of `Anthropic.send` in `freehand/runtime/providers.py`.
//!
//! Credentials are resolved by the caller; this module only describes one Messages call: the beta URL, the headers
//! the legacy SDK sent, and the body after unusable blocks are removed, local images are materialized and the
//! prompt-cache breakpoints are placed. The response reducer lives in `anthropic_stream`.

use std::borrow::Cow;
use std::env;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::responses::Context;
use super::{deployment, image_mime};
use crate::storage::transcript::Item;

/// The prompt's wording for an attached image, filling `{image_part}`.
pub const IMAGE_PART: &str = "an image block";

/// The `anthropic-version` value the legacy SDK sent.
pub const API_VERSION: &str = "2023-06-01";

/// `client.beta.messages.stream` posted here; the beta query is part of the path.
const API_PATH: &str = "/v1/messages?beta=true";
const MAX_TOKENS: i64 = 128_000;
const OLD_MAX_TOKENS: i64 = 64_000;
/// The API's limit per request, the top-level automatic breakpoint included.
const CACHE_BREAKPOINTS: usize = 4;
const DEFAULT_WORKDIR: &str = "/app";
const IMAGE_UNAVAILABLE: &str = "[harness] image not sent: ";

/// Models that take mid-conversation system messages; the others get them as user text on the wire.
const SYSTEM_MESSAGES: [&str; 9] = [
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-opus-4-8",
    "claude-sonnet-5-5",
    "claude-haiku-5-5",
    "claude-fable-5-2",
    "claude-fable-5-1",
    "claude-fable-5",
    "claude-mythos",
];

/// Models without adaptive thinking; `claude-3` is the whole generation.
const NO_ADAPTIVE_THINKING: [&str; 7] = [
    "claude-haiku-4-5",
    "claude-sonnet-4-5",
    "claude-opus-4-5",
    "claude-opus-4-1",
    "claude-opus-4-0",
    "claude-sonnet-4-0",
    "claude-3",
];

/// The Messages URL for a configured `api_base`. A trailing slash is dropped, as the SDK's base URL join did.
pub fn url(api_base: &str) -> String {
    format!("{}{API_PATH}", api_base.trim_end_matches('/'))
}

/// The request headers the legacy SDK sent with a resolved key.
///
/// No `anthropic-beta` value is needed by the fields this module encodes; the request body carries the beta
/// `cache_control` and adaptive `thinking` fields, which the beta endpoint accepts without a listed beta name.
pub fn headers(token: &str) -> [(&'static str, &str); 4] {
    [
        ("x-api-key", token),
        ("anthropic-version", API_VERSION),
        ("accept", "application/json"),
        ("content-type", "application/json"),
    ]
}

/// A user message from Responses-style parts: a base64 data URL becomes an image block, anything else text.
pub fn user(parts: &[Value]) -> Item {
    let content = parts
        .iter()
        .map(|part| {
            if part.get("type").and_then(Value::as_str) == Some("input_image")
                && let Some(Value::String(url)) = part.get("image_url")
                && let Some((media_type, data)) = data_url(url)
            {
                return json!({
                    "type": "image",
                    "source": {"type": "base64", "media_type": media_type, "data": data},
                });
            }
            json!({"type": "text", "text": part.get("text").cloned().unwrap_or_else(|| json!(""))})
        })
        .collect();
    let mut message = Item::new();
    message.insert("role".to_owned(), json!("user"));
    message.insert("content".to_owned(), Value::Array(content));
    message
}

/// The result of one tool call, in the user message this API expects after the assistant's `tool_use` block.
pub fn tool_result(call_id: &Value, output: &str) -> Item {
    let mut message = Item::new();
    message.insert("role".to_owned(), json!("user"));
    message.insert(
        "content".to_owned(),
        json!([{"type": "tool_result", "tool_use_id": call_id, "content": output}]),
    );
    message
}

fn data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    rest.split_once(";base64,")
}

/// One Messages request body. `messages` already carry the explicit prompt-cache breakpoints; `cache_points`
/// names their indexes so a trace can store the same items unmarked.
#[derive(Debug, Serialize)]
pub struct Request<'a> {
    model: Cow<'a, str>,
    max_tokens: i64,
    system: &'a str,
    messages: Vec<Value>,
    tools: Vec<Value>,
    cache_control: CacheControl,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Thinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<OutputConfig<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<ToolChoice>,
    /// Messages calls are always streamed; the caller passes this to the transport.
    pub stream: bool,
    #[serde(skip)]
    pub cache_points: Vec<usize>,
    /// The number of messages sent before explicit cache marks, as `request_ends` records them.
    #[serde(skip)]
    pub message_count: usize,
}

#[derive(Debug, Serialize)]
struct CacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(Debug, Serialize)]
struct Thinking {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    display: Option<&'static str>,
}

#[derive(Debug, Serialize)]
struct OutputConfig<'a> {
    effort: Cow<'a, str>,
}

#[derive(Debug, Serialize)]
struct ToolChoice {
    #[serde(rename = "type")]
    kind: &'static str,
    disable_parallel_tool_use: bool,
}

/// Encode one Messages request. `request_ends` are the message counts of the last sent requests, newest last.
pub fn body<'a>(
    config: &'a Map<String, Value>,
    context: Context<'a>,
    request_ends: &[usize],
) -> io::Result<Request<'a>> {
    let model = context.model;
    let old = no_adaptive_thinking(model);
    let max_tokens = match config
        .get("max_output_tokens")
        .filter(|value| truthy(value))
    {
        Some(value) => output_limit(value)?,
        None if old => OLD_MAX_TOKENS,
        None => MAX_TOKENS,
    };
    let workdir = config
        .get("workdir")
        .filter(|value| truthy(value))
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_WORKDIR);
    let messages = sendable(context.items);
    let messages = materialize_images(messages, Path::new(workdir));
    let messages = place_system(messages, takes_system(model));
    let message_count = messages.len();
    let cache_points = cache_points(request_ends, &messages);
    let messages = mark_cache_points(&messages, &cache_points);
    let summarized = config
        .get("reasoning_summary")
        .is_some_and(truthy)
        .then_some("summarized");
    Ok(Request {
        model: deployment(model, config.get("accounts")),
        max_tokens,
        system: context.instructions,
        messages,
        tools: tools(context.tools)?,
        cache_control: CacheControl { kind: "ephemeral" },
        thinking: (!old).then_some(Thinking {
            kind: "adaptive",
            display: summarized,
        }),
        output_config: (!old).then(|| OutputConfig {
            effort: effort(config),
        }),
        tool_choice: (!config.get("parallel_tool_calls").is_none_or(truthy)).then_some(
            ToolChoice {
                kind: "auto",
                disable_parallel_tool_use: true,
            },
        ),
        stream: true,
        cache_points,
        message_count,
    })
}

/// Whether *model* takes a mid-conversation system message: the named generations and Claude 6+.
pub fn takes_system(model: &str) -> bool {
    let name = claude_name(model).to_lowercase();
    SYSTEM_MESSAGES
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || ["opus", "sonnet", "haiku", "fable"].iter().any(|family| {
            let Some(rest) = name.strip_prefix(&format!("claude-{family}-")) else {
                return false;
            };
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.len() >= 2 || matches!(digits.as_str(), "6" | "7" | "8" | "9")
        })
}

/// The Claude name inside a gateway's prefix (`my-gateway-claude-opus-5-5` -> `claude-opus-5-5`).
fn claude_name(model: &str) -> &str {
    model.find("claude-").map_or(model, |start| &model[start..])
}

fn no_adaptive_thinking(model: &str) -> bool {
    let name = claude_name(model);
    NO_ADAPTIVE_THINKING
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

fn effort<'a>(config: &'a Map<String, Value>) -> Cow<'a, str> {
    match config.get("reasoning_effort").filter(|value| truthy(value)) {
        None => Cow::Borrowed("medium"),
        Some(Value::String(effort)) => Cow::Borrowed(effort),
        Some(other) => Cow::Owned(python_scalar(other)),
    }
}

/// Python `str()` for the scalar values a misconfigured effort can carry.
fn python_scalar(value: &Value) -> String {
    match value {
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// `Anthropic.sendable`: what of the transcript may go out. The API rejects a thinking block without its signature,
/// redacted thinking without data and an empty text block; a message left with no blocks must not be sent either.
fn sendable(items: &[Map<String, Value>]) -> Vec<Value> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(content) = item.get("content") else {
            continue;
        };
        if let Value::Array(blocks) = content {
            let kept: Vec<Value> = blocks
                .iter()
                .filter(|block| sendable_block(block))
                .cloned()
                .collect();
            if kept.is_empty() {
                continue;
            }
            if kept.len() == blocks.len() {
                out.push(Value::Object(item.clone()));
            } else {
                let mut item = item.clone();
                item.insert("content".to_owned(), Value::Array(kept));
                out.push(Value::Object(item));
            }
        } else if truthy(content) {
            out.push(Value::Object(item.clone()));
        }
    }
    out
}

fn sendable_block(block: &Value) -> bool {
    let Some(fields) = block.as_object() else {
        return true;
    };
    match fields.get("type").and_then(Value::as_str) {
        Some("thinking") => fields.get("signature").is_some_and(truthy),
        Some("redacted_thinking") => fields.get("data").is_some_and(truthy),
        Some("text") => fields.get("text").is_some_and(truthy),
        _ => true,
    }
}

/// Resolve local image blocks only on the wire, so a bad attachment cannot poison later turns. The transcript keeps
/// its `path` blocks and a failed read becomes a text note the model can see and work around.
fn materialize_images(messages: Vec<Value>, workdir: &Path) -> Vec<Value> {
    messages
        .into_iter()
        .map(|message| {
            let Value::Object(mut fields) = message else {
                return message;
            };
            if let Some(Value::Array(content)) = fields.get_mut("content") {
                let blocks = std::mem::take(content);
                *content = image_blocks(blocks, workdir);
            }
            Value::Object(fields)
        })
        .collect()
}

fn image_blocks(blocks: Vec<Value>, workdir: &Path) -> Vec<Value> {
    blocks
        .into_iter()
        .map(|block| {
            let Value::Object(mut fields) = block else {
                return block;
            };
            if fields.get("type").and_then(Value::as_str) == Some("image") {
                return image_block(fields, workdir);
            }
            if fields.get("type").and_then(Value::as_str) == Some("tool_result")
                && let Some(Value::Array(content)) = fields.get_mut("content")
            {
                let nested = std::mem::take(content);
                *content = image_blocks(nested, workdir);
            }
            Value::Object(fields)
        })
        .collect()
}

fn image_block(fields: Map<String, Value>, workdir: &Path) -> Value {
    if fields.get("source").is_some_and(valid_image_source) {
        return Value::Object(fields);
    }
    let cache = fields.get("cache_control").cloned();
    let unavailable = |reason: String| {
        let mut block = Map::new();
        block.insert("type".to_owned(), Value::String("text".to_owned()));
        block.insert(
            "text".to_owned(),
            Value::String(format!("{IMAGE_UNAVAILABLE}{reason}")),
        );
        if let Some(cache) = &cache {
            block.insert("cache_control".to_owned(), cache.clone());
        }
        Value::Object(block)
    };
    let Some(Value::String(raw)) = fields.get("path") else {
        return unavailable("missing or invalid source and no local image path.".to_owned());
    };
    if raw.is_empty() {
        return unavailable("missing or invalid source and no local image path.".to_owned());
    }
    if raw.contains('\0') {
        return unavailable("local image path contains a NUL byte.".to_owned());
    }
    let path = expand_user(Path::new(raw));
    let path = if path.is_absolute() {
        path
    } else {
        workdir.join(path)
    };
    if !path.is_file() {
        return unavailable(format!(
            "{} does not exist or is not a regular file.",
            python_repr(raw)
        ));
    }
    match read_image(&path) {
        Err(ImageError::Unreadable(error)) => {
            unavailable(format!("could not read {}: {error}", python_repr(raw)))
        }
        Err(ImageError::Unsupported) => unavailable(format!(
            "{} is not a supported PNG, JPEG, GIF or WEBP image.",
            python_repr(raw)
        )),
        Ok((media_type, data)) => {
            let mut block = Map::new();
            block.insert("type".to_owned(), json!("image"));
            block.insert(
                "source".to_owned(),
                json!({"type": "base64", "media_type": media_type, "data": data}),
            );
            if let Some(cache) = cache.clone() {
                block.insert("cache_control".to_owned(), cache);
            }
            Value::Object(block)
        }
    }
}

/// Check the source schema, not the payload: existing API-native images keep their bytes and URLs.
fn valid_image_source(source: &Value) -> bool {
    let Some(source) = source.as_object() else {
        return false;
    };
    match source.get("type").and_then(Value::as_str) {
        Some("url") => source
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|url| !url.is_empty()),
        Some("base64") => {
            matches!(
                source.get("media_type").and_then(Value::as_str),
                Some("image/png" | "image/jpeg" | "image/gif" | "image/webp")
            ) && source
                .get("data")
                .and_then(Value::as_str)
                .is_some_and(|data| !data.is_empty())
        }
        _ => false,
    }
}

enum ImageError {
    Unreadable(String),
    Unsupported,
}

/// Sniff the leading bytes; the extension is not evidence. Only regular files are attached: a pipe or device could
/// block the model call indefinitely.
fn read_image(path: &Path) -> Result<(&'static str, String), ImageError> {
    let mut file = File::open(path).map_err(|error| ImageError::Unreadable(error.to_string()))?;
    let mut data = Vec::with_capacity(12);
    file.by_ref()
        .take(12)
        .read_to_end(&mut data)
        .map_err(|error| ImageError::Unreadable(error.to_string()))?;
    let media_type = image_mime(&data);
    if media_type.is_empty() {
        return Err(ImageError::Unsupported);
    }
    file.read_to_end(&mut data)
        .map_err(|error| ImageError::Unreadable(error.to_string()))?;
    Ok((media_type, STANDARD.encode(data)))
}

/// Python `Path.expanduser` for the harness profiles. shortcut: `~user` is left unexpanded; upgrade when a
/// user-named home directory is configured.
fn expand_user(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    let Some(rest) = raw.strip_prefix('~') else {
        return path.to_path_buf();
    };
    let tail = if rest.is_empty() {
        ""
    } else if let Some(tail) = rest.strip_prefix('/') {
        tail
    } else {
        return path.to_path_buf();
    };
    let Some(home) = env::var_os("HOME") else {
        return path.to_path_buf();
    };
    let mut expanded = PathBuf::from(home);
    if !tail.is_empty() {
        expanded.push(tail);
    }
    expanded
}

/// Python `repr()` for the path strings an image note quotes.
fn python_repr(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if (character as u32) < 0x20 || character as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", character as u32));
            }
            character => out.push(character),
        }
    }
    out.push('\'');
    out
}

/// A system message must precede an assistant message or end the list; one that does not, and every one on a model
/// that takes none, goes as user text on the wire. The transcript keeps it as it is.
fn place_system(messages: Vec<Value>, takes_system: bool) -> Vec<Value> {
    let len = messages.len();
    let mut out = Vec::with_capacity(len);
    let mut messages = messages.into_iter().peekable();
    let mut index = 0;
    while let Some(message) = messages.next() {
        let allowed = takes_system
            && (index + 1 == len
                || messages
                    .peek()
                    .and_then(|next| next.get("role"))
                    .and_then(Value::as_str)
                    == Some("assistant"));
        let rewrite = message.as_object().is_some_and(|fields| {
            fields.get("role").and_then(Value::as_str) == Some("system") && !allowed
        });
        if rewrite {
            let mut fields = message.as_object().cloned().unwrap_or_default();
            fields.insert("role".to_owned(), json!("user"));
            out.push(Value::Object(fields));
        } else {
            out.push(message);
        }
        index += 1;
    }
    out
}

/// Messages that get an explicit prompt-cache breakpoint: where each of the last three requests ended.
///
/// The top-level automatic breakpoint caches every request whole, but a read only finds an entry written at an
/// earlier breakpoint. A breakpoint where each earlier request ended leaves an entry from before an edit near the
/// transcript's end. Breakpoints already in the transcript count against the API's limit.
fn cache_points(request_ends: &[usize], messages: &[Value]) -> Vec<usize> {
    let used = messages
        .iter()
        .filter_map(|message| message.get("content"))
        .filter_map(Value::as_array)
        .flatten()
        .filter(|block| {
            block
                .as_object()
                .is_some_and(|fields| fields.contains_key("cache_control"))
        })
        .count();
    let limit = CACHE_BREAKPOINTS as i64 - 1 - used as i64;
    let mut ends = request_ends.to_vec();
    ends.sort_unstable();
    ends.dedup();
    let mut points: Vec<usize> = Vec::new();
    for end in ends.into_iter().rev() {
        if points.len() as i64 >= limit {
            break;
        }
        let end = i64::try_from(end).map_or(i64::MAX, |end| end - 1);
        let mut index = end.min(messages.len() as i64 - 2);
        while index >= 0 && !cacheable(&messages[index as usize]) {
            index -= 1;
        }
        if index >= 0 && !points.contains(&(index as usize)) {
            points.push(index as usize);
        }
    }
    points.sort_unstable();
    points
}

fn cacheable(message: &Value) -> bool {
    let Some(fields) = message.as_object() else {
        return false;
    };
    if !matches!(
        fields.get("role").and_then(Value::as_str),
        Some("user" | "assistant")
    ) {
        return false;
    }
    let Some(Value::Array(content)) = fields.get("content") else {
        return false;
    };
    let Some(last) = content.last().and_then(Value::as_object) else {
        return false;
    };
    let kind = last.get("type").and_then(Value::as_str);
    if matches!(kind, Some("thinking" | "redacted_thinking")) {
        return false;
    }
    if kind == Some("text") && !last.get("text").is_some_and(truthy) {
        return false;
    }
    !last.contains_key("cache_control")
}

/// *messages* with a prompt-cache breakpoint on the last content block of each marked item; the input is unchanged.
fn mark_cache_points(messages: &[Value], points: &[usize]) -> Vec<Value> {
    let mut marked = messages.to_vec();
    for &index in points {
        let Some(message) = marked.get_mut(index).and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(Value::Array(content)) = message.get_mut("content") else {
            continue;
        };
        let Some(last) = content.last_mut().and_then(Value::as_object_mut) else {
            continue;
        };
        last.insert("cache_control".to_owned(), json!({"type": "ephemeral"}));
    }
    marked
}

/// Streamed requests: tool inputs (patches can be long) stream as generated; they are validated before running.
fn tools(specs: &[Value]) -> io::Result<Vec<Value>> {
    specs
        .iter()
        .map(|spec| {
            let fields = spec.as_object().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "a tool spec must be an object")
            })?;
            let field = |name: &str| {
                fields.get(name).cloned().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("a tool spec is missing {name}"),
                    )
                })
            };
            Ok(json!({
                "name": field("name")?,
                "description": field("description")?,
                "input_schema": field("parameters")?,
                "eager_input_streaming": true,
            }))
        })
        .collect()
}

fn output_limit(value: &Value) -> io::Result<i64> {
    let integer = match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|number| number as i64)),
        Value::String(number) => number.trim().parse().ok(),
        Value::Bool(flag) => Some(i64::from(*flag)),
        _ => None,
    };
    integer.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "max_output_tokens must be an integer",
        )
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_system_matches_named_and_future_generations() {
        for model in [
            "claude-opus-5-5",
            "gw-claude-opus-5-5",
            "claude-opus-4-8",
            "claude-fable-5",
            "claude-mythos",
            "claude-opus-6",
            "claude-sonnet-6-5",
            "claude-haiku-10",
        ] {
            assert!(takes_system(model), "{model}");
        }
        for model in [
            "claude-3-5-sonnet",
            "claude-opus-4-7",
            "claude-sonnet-5",
            "gpt-6-astra",
        ] {
            assert!(!takes_system(model), "{model}");
        }
    }

    #[test]
    fn user_parts_and_tool_results_use_native_blocks() {
        let message = user(&[
            json!({"type": "input_text", "text": "look"}),
            json!({"type": "input_image", "image_url": "data:image/png;base64,QQ=="}),
            json!({"type": "input_image", "image_url": "https://example.test/x.png"}),
        ]);
        assert_eq!(
            serde_json::to_value(message).expect("message serializes"),
            json!({"role": "user", "content": [
                {"type": "text", "text": "look"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QQ=="}},
                {"type": "text", "text": ""}
            ]})
        );
        assert_eq!(
            serde_json::to_value(tool_result(&json!("toolu_1"), "done"))
                .expect("tool result serializes"),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "done"}
            ]})
        );
    }
}
