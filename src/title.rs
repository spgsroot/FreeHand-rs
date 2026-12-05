//! The one small model call that names or suggests a conversation.
//!
//! It is shared by the interactive terminal and the browser: the same title prompt, cleaning, opt-out
//! setting, one-attempt behavior and provider transport. It holds no session or routing types, so the
//! terminal can call it with a profile, a session directory and that session's config.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::runtime::Cancel;
use crate::runtime::auth;
use crate::runtime::config;
use crate::runtime::providers::http::{HttpClient, Post};
use crate::runtime::providers::{
    anthropic, anthropic_stream, chat, chat_stream, copilot, responses, responses_stream,
};
use crate::runtime::responses_turn;
use crate::storage::history::{self, Entry};
use crate::storage::{session_start, sessions, settings};

/// How long one optional one-shot call may take; it never blocks the turn that started it.
pub const TIMEOUT: Duration = Duration::from_secs(15);
const ASKED_CHARS: usize = 2_000;
const SAID_CHARS: usize = 1_000;

/// The exact legacy `session.TITLE_PROMPT`; model-facing wording does not change here.
pub const PROMPT: &str = "You name conversations. Given the start of one, reply with a title for it and nothing \
else: at most six words, in the language the person writes in, without quotes, Markdown or a full stop. Do not \
call a tool.";

/// Serializes a manual rename and the late write of an automatic title inside one process.
static TITLE_WRITE: Mutex<()> = Mutex::new(());

/// `session.auto_titles`: absent or any value except the exact lower-case `off` means automatic titles.
pub fn enabled(home: &Path) -> bool {
    settings::load(home)
        .get("session_titles")
        .and_then(Value::as_str)
        != Some("off")
}

/// The stored title only; unlike `sessions::load`, an empty record does not fall back to the first message.
pub fn stored_title(dir: &Path) -> Option<String> {
    read_map(dir.join("session.json"))
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
}

/// A manual name; the title worker rechecks the stored title under the same lock before writing.
pub fn rename(dir: &Path, title: &str) -> sessions::Result<()> {
    let _guard = TITLE_WRITE.lock().unwrap_or_else(PoisonError::into_inner);
    sessions::set_title(dir, title)
}

/// Keep an automatic name only when no person has named the conversation meanwhile.
pub fn store_if_untitled(dir: &Path, title: &str) -> sessions::Result<bool> {
    let _guard = TITLE_WRITE.lock().unwrap_or_else(PoisonError::into_inner);
    if stored_title(dir).is_some() {
        return Ok(false);
    }
    sessions::set_title(dir, title)?;
    Ok(true)
}

/// Generate the automatic name without writing it; the caller decides how to publish it.
pub async fn generate(
    home: &Path,
    dir: &Path,
    config: &Map<String, Value>,
    api_key: Option<&str>,
    cancel: &Cancel,
) -> Result<Option<String>, String> {
    let Some(text) = context(dir) else {
        return Ok(None);
    };
    let mut config = config.clone();
    config.insert("status_line".to_owned(), json!(false));
    config.insert("progress_updates".to_owned(), json!(false));
    config.insert("reasoning_effort".to_owned(), json!("low"));
    config.insert("max_turns".to_owned(), json!(1));
    let reply = one_shot(home, dir, &config, PROMPT, text, api_key, cancel).await?;
    let title = clean(&reply);
    Ok((!title.is_empty()).then_some(title))
}

/// Run the optional title on its own thread and runtime, so a blocking terminal read never holds it up.
pub fn spawn_auto_title(
    home: PathBuf,
    dir: PathBuf,
    config: Map<String, Value>,
    api_key: Option<String>,
) {
    let _ = std::thread::Builder::new()
        .name("freehand-title".to_owned())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            let cancel = Cancel::new();
            let _ = runtime.block_on(auto_title(
                &home,
                &dir,
                &config,
                api_key.as_deref(),
                &cancel,
            ));
        });
}

/// The whole optional title behavior: opt-out, first exchange, one call, and manual-wins.
pub async fn auto_title(
    home: &Path,
    dir: &Path,
    config: &Map<String, Value>,
    api_key: Option<&str>,
    cancel: &Cancel,
) -> Result<Option<String>, String> {
    if !enabled(home) || stored_title(dir).is_some() {
        return Ok(None);
    }
    let Some(title) = generate(home, dir, config, api_key, cancel).await? else {
        return Ok(None);
    };
    if !store_if_untitled(dir, &title).map_err(|failure| failure.to_string())? {
        return Ok(None);
    }
    Ok(Some(title))
}

/// The first user text and the first reply, in the legacy `auto_title` wording.
fn context(dir: &Path) -> Option<String> {
    let (mut asked, mut said) = transcript_context(dir);
    for entry in history::timeline(dir) {
        match entry {
            Entry::User {
                text,
                queued: false,
                ..
            } if asked.as_deref().is_none_or(|text| text.trim().is_empty()) => {
                asked = Some(text);
            }
            Entry::Assistant { text, .. }
                if said.as_deref().is_none_or(|text| text.trim().is_empty()) =>
            {
                said = Some(text);
            }
            _ => {}
        }
    }
    let asked = asked?.trim().to_owned();
    if asked.is_empty() {
        return None;
    }
    let said = said.unwrap_or_default();
    let said = said.trim();
    let mut text = format!("The person wrote:\n{}", clip(&asked, ASKED_CHARS));
    if !said.is_empty() {
        text.push_str(&format!("\n\nThe reply began:\n{}", clip(said, SAID_CHARS)));
    }
    Some(text)
}

/// The native terminal does not journal the first input; its transcript is the same editable exchange.
fn transcript_context(dir: &Path) -> (Option<String>, Option<String>) {
    let Ok(bytes) = fs::read(dir.join("transcript.json")) else {
        return (None, None);
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return (None, None);
    };
    let Some(items) = value.get("items").and_then(Value::as_array) else {
        return (None, None);
    };
    let mut asked = None;
    let mut said = None;
    for item in items {
        let role = item.get("role").and_then(Value::as_str);
        let content = item.get("content");
        let text = match content {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<String>(),
            _ => continue,
        };
        if role == Some("user") && asked.is_none() {
            let stripped = text
                .rsplit_once("</context>")
                .map(|(_, tail)| tail.to_owned());
            let text = stripped.unwrap_or(text);
            if !text.trim().is_empty() {
                asked = Some(text);
            }
        } else if role == Some("assistant") && said.is_none() && !text.trim().is_empty() {
            said = Some(text);
        }
    }
    (asked, said)
}

/// `session.clean_title`: the first non-empty line, wrappers and a label stripped twice, 80 characters.
pub fn clean(reply: &str) -> String {
    let mut line = reply
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .to_owned();
    for _ in 0..2 {
        line = line
            .trim()
            .trim_start_matches('#')
            .trim()
            .trim_matches(|ch| {
                matches!(
                    ch,
                    '*' | '_'
                        | '`'
                        | '"'
                        | '\''
                        | '“'
                        | '”'
                        | '‘'
                        | '’'
                        | '「'
                        | '」'
                        | '『'
                        | '』'
                )
            })
            .trim()
            .to_owned();
        line = strip_label(&line).to_owned();
    }
    line.trim_end_matches(['.', '。', '!', '！'])
        .trim()
        .chars()
        .take(80)
        .collect()
}

fn strip_label(line: &str) -> &str {
    let trimmed = line.trim_start();
    let rest = if trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("title"))
    {
        &trimmed[5..]
    } else if let Some(rest) = trimmed.strip_prefix("标题") {
        rest
    } else {
        return line;
    };
    let rest = rest.trim_start();
    let Some(after) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('：')) else {
        return line;
    };
    after.trim_start()
}

fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn read_map(path: std::path::PathBuf) -> Map<String, Value> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes).ok())
        .unwrap_or_default()
}

/// One provider request with no tools, no retries and no writes to the session transcript or usage.
pub async fn one_shot(
    home: &Path,
    dir: &Path,
    config: &Map<String, Value>,
    prompt: &str,
    text: String,
    api_key: Option<&str>,
    cancel: &Cancel,
) -> Result<String, String> {
    let provider =
        session_start::Provider::from_config(config).map_err(|failure| failure.to_string())?;
    let items = vec![provider.user(&[json!({"type": "input_text", "text": text})])];
    let model = config
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .ok_or_else(|| "the session has no model".to_owned())?;
    let api_base = config
        .get("api_base")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end_matches('/')
        .to_owned();
    let credential = responses_turn::credentials(config, api_key, home, &auth::auth_base(), false)
        .await
        .map_err(|failure| failure.to_string())?;
    let session_id = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = config
        .get("provider")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(config::RESPONSES)
        .to_owned();
    if credential.kind == responses_turn::CredentialKind::Copilot {
        let model = model.to_owned();
        let mut config = config.clone();
        config.remove("max_output_tokens");
        copilot::check_routing(&config).map_err(|failure| failure.to_string())?;
        let request = copilot::Request {
            model,
            prompt: prompt.to_owned(),
            items: items.into_iter().map(Value::Object).collect(),
            tools: Vec::new(),
            effort: Some("low".to_owned()),
        };
        let cancel = cancel.clone();
        let home = home.to_path_buf();
        let joined = tokio::task::spawn_blocking(move || {
            let mut client = copilot::Client::new()
                .with_home(&home)
                .with_timeout(TIMEOUT);
            client.call(&request, &cancel, |_| {})
        })
        .await
        .map_err(|failure| failure.to_string())?;
        let response = joined.map_err(|failure| failure.to_string())?;
        let digest = chat::digest(&response, false);
        return Ok(if digest.calls.is_empty() {
            digest.reply
        } else {
            String::new()
        });
    }
    let client = HttpClient::new(format!("freehand/{}", env!("CARGO_PKG_VERSION")))
        .map_err(|failure| failure.to_string())?;
    let timeout = TIMEOUT;
    let response = match name.as_str() {
        config::RESPONSES => {
            let chatgpt = credential.kind == responses_turn::CredentialKind::ChatGpt;
            let body = responses::body(
                config,
                responses::Context {
                    model,
                    instructions: prompt,
                    items: &items,
                    tools: &[],
                    session_id: &session_id,
                },
                chatgpt,
            )
            .map_err(|failure| failure.to_string())?;
            let mut headers = vec![("Content-Type", "application/json".to_owned())];
            if let Some(key) = credential.token.as_deref().filter(|key| !key.is_empty()) {
                headers.push(("Authorization", format!("Bearer {key}")));
            }
            let headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            let url = format!("{api_base}/responses");
            client
                .post(
                    Post {
                        url: &url,
                        headers: &headers,
                        body: &body,
                        stream: body.stream,
                        timeout,
                    },
                    cancel,
                    |reply| {
                        matches!(
                            reply.get("status").and_then(Value::as_str),
                            Some("completed" | "incomplete")
                        ) && reply.get("output").is_none_or(Value::is_array)
                    },
                    |reader| responses_stream::read_stream(reader, |_, _| {}),
                )
                .await
                .map_err(|failure| failure.to_string())?
        }
        config::CHAT => {
            let context = responses::Context {
                model,
                instructions: prompt,
                items: &items,
                tools: &[],
                session_id: &session_id,
            };
            let body =
                chat::body(config, &context, false).map_err(|failure| failure.to_string())?;
            let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(true);
            let headers = chat::headers(&api_base, credential.token.as_deref(), &session_id)
                .map_err(|failure| failure.to_string())?;
            let headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            let url = chat::url(&api_base);
            let reply = client
                .post(
                    Post {
                        url: &url,
                        headers: &headers,
                        body: &body,
                        stream,
                        timeout,
                    },
                    cancel,
                    chat::complete,
                    |reader| chat_stream::read_stream(reader, |_, _| {}),
                )
                .await
                .map_err(|failure| failure.to_string())?;
            if reply.get("output").is_some() {
                reply
            } else {
                chat::from_json(&reply)
            }
        }
        config::ANTHROPIC => {
            let token = credential
                .token
                .as_deref()
                .filter(|key| !key.is_empty())
                .ok_or_else(|| "anthropic needs a resolved API key".to_owned())?;
            let context = responses::Context {
                model,
                instructions: prompt,
                items: &items,
                tools: &[],
                session_id: &session_id,
            };
            let body =
                anthropic::body(config, context, &[]).map_err(|failure| failure.to_string())?;
            let headers = anthropic::headers(token);
            let url = anthropic::url(&api_base);
            let reply = client
                .post(
                    Post {
                        url: &url,
                        headers: &headers,
                        body: &body,
                        stream: body.stream,
                        timeout,
                    },
                    cancel,
                    |reply| {
                        reply.get("content").is_some_and(Value::is_array)
                            && reply.get("stop_reason").is_some_and(truthy)
                    },
                    |reader| anthropic_stream::read_stream(reader, |_, _| {}),
                )
                .await
                .map_err(|failure| failure.to_string())?;
            if reply.get("output").is_some() {
                reply
            } else {
                anthropic_stream::from_json(&reply)
            }
        }
        other => return Err(format!("unknown provider {other}")),
    };
    let reply = match name.as_str() {
        config::RESPONSES => {
            if response.get("status").and_then(Value::as_str) != Some("completed") {
                String::new()
            } else {
                let digest = responses_turn::digest(&response, false);
                if digest.calls.is_empty() {
                    digest.reply
                } else {
                    String::new()
                }
            }
        }
        config::CHAT => {
            let digest = chat::digest(&response, false);
            if digest.calls.is_empty() {
                digest.reply
            } else {
                String::new()
            }
        }
        _ => {
            let (_, calls, reply) = anthropic_stream::digest(&response, false);
            if calls.is_empty() {
                reply
            } else {
                String::new()
            }
        }
    };
    Ok(reply)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_title_strips_the_legacy_wrappers_and_label() {
        assert_eq!(clean("**Title: \"Fixture Title\"**"), "Fixture Title");
        assert_eq!(clean("标题：测试。"), "测试");
        assert_eq!(clean("\n```\n...\n"), "");
    }

    #[test]
    fn an_automatic_title_never_replaces_a_manual_one() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("session.json"), "{\"id\":\"fixture\"}").unwrap();
        rename(dir.path(), "Manual").unwrap();
        assert!(!store_if_untitled(dir.path(), "Automatic").unwrap());
        assert_eq!(stored_title(dir.path()).as_deref(), Some("Manual"));
    }
}
