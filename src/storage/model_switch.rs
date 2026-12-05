//! A gateway model change that crosses transcript formats.
//!
//! The session's transcript is native to its API, so moving from a gateway's GPT model to its Claude
//! or Gemini model converts the items with [`transcode`] before either `config.json` or the
//! transcript changes. The caller holds the session lock; this module writes the converted
//! transcript, config, metadata fingerprint and the legacy `api_switch` journal entry together.

use std::fs;
use std::io;
use std::path::Path;

use serde::Serialize;
use serde_json::ser::{PrettyFormatter, Serializer};
use serde_json::{Map, Value, json};

use super::history::JournalWriter;
use super::session_lock::SessionLock;
use super::{settings, transcript, write_private};
use crate::runtime::config;
use crate::runtime::providers::{anthropic, chat, transcode};

/// The result of a model switch that the caller can show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switched {
    pub provider: String,
    pub note: Option<String>,
    pub items_before: usize,
    pub items_after: usize,
}

#[derive(Debug)]
pub enum Error {
    /// The old or new provider has no transcript conversion, as `Agent.switch_api` refuses it.
    Refused(String),
    /// A file could not be read, converted or written; nothing is switched.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(message) | Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

/// Switch a session's model, converting the transcript when the gateway route selects another API.
///
/// `lock` is the caller's held [`SessionLock`]; this function never takes it itself because the
/// web route and `/model` already own it while they validate and save the setting.
pub fn switch_model(
    home: &Path,
    session: &Path,
    model: &str,
    _lock: &SessionLock,
) -> Result<Switched, Error> {
    if model.is_empty() {
        return Err(Error::Refused("model cannot be empty".to_owned()));
    }
    let effective = config::load_config(session).map_err(failed)?;
    let old_provider = provider_name(&effective);
    let gateway = settings::gateway(&effective);
    let route = gateway.map_or_else(Map::new, |gateway| config::gateway_route(model, gateway));
    let new_provider = route
        .get("provider")
        .and_then(Value::as_str)
        .filter(|provider| !provider.is_empty())
        .unwrap_or(&old_provider)
        .to_owned();

    let mut changes = route;
    changes.insert("model".to_owned(), Value::String(model.to_owned()));
    for (key, value) in config::model_changes(home, &effective, model) {
        changes.insert(key, value);
    }

    if new_provider == old_provider {
        write_config(session, &effective, &changes).map_err(failed)?;
        return Ok(Switched {
            provider: new_provider,
            note: None,
            items_before: 0,
            items_after: 0,
        });
    }

    let source = transcode::Format::parse(&old_provider)
        .ok_or_else(|| refused(&old_provider, &new_provider))?;
    let destination = transcode::Format::parse(&new_provider)
        .ok_or_else(|| refused(&old_provider, &new_provider))?;
    let saved = transcript::read_edit(session).map_err(failed)?;
    let items: Vec<transcript::Item> = saved.map(|transcript| transcript.items).unwrap_or_default();
    let before = items.len();
    if before == 0 {
        write_config(session, &effective, &changes).map_err(failed)?;
        return Ok(Switched {
            provider: new_provider,
            note: None,
            items_before: 0,
            items_after: 0,
        });
    }
    let values: Vec<Value> = items.into_iter().map(Value::Object).collect();
    let converted = transcode::convert(&values, source, destination);
    let after = converted.len();
    let mut items: Vec<transcript::Item> = converted
        .into_iter()
        .filter_map(|item| item.as_object().cloned())
        .collect();
    let note = (before > 0).then(|| {
        format!(
            "[harness] the person switched the model from {previous} to {model}. {path} was converted to the \
             {format} API format; earlier reasoning could not be carried over.",
            previous = effective
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("None"),
            path = session.join("transcript.json").display(),
            format = format_name(destination),
        )
    });
    if let Some(note) = &note {
        append_note(&mut items, destination, model, note);
    }

    let transcript_path = session.join("transcript.json");
    let config_path = session.join("config.json");
    let meta_path = session.join(".state").join("meta.json");
    let old_transcript = fs::read(&transcript_path).ok();
    let old_config = fs::read(&config_path).ok();
    let old_meta = fs::read(&meta_path).ok();

    let result = (|| {
        let fingerprint = transcript::save(session, &items, false).map_err(failed)?;
        write_meta(session, &fingerprint.sha256).map_err(failed)?;
        write_config(session, &effective, &changes).map_err(failed)?;
        if before > 0 {
            let mut journal = JournalWriter::open(session).map_err(failed)?;
            journal
                .record(json!({
                    "kind": "api_switch",
                    "model": model,
                    "before": old_provider,
                    "after": new_provider,
                    "items_before": before,
                    "items_after": after,
                }))
                .map_err(failed)?;
        }
        transcript::mark_good(session).map_err(failed)?;
        Ok(())
    })();
    if let Err(error) = result {
        restore(&transcript_path, old_transcript);
        restore(&config_path, old_config);
        restore(&meta_path, old_meta);
        return Err(error);
    }
    Ok(Switched {
        provider: new_provider,
        note,
        items_before: before,
        items_after: after,
    })
}

fn provider_name(config: &Map<String, Value>) -> String {
    config
        .get("provider")
        .and_then(Value::as_str)
        .filter(|provider| !provider.is_empty())
        .unwrap_or(config::RESPONSES)
        .to_owned()
}

fn refused(old: &str, new: &str) -> Error {
    Error::Refused(format!(
        "a session cannot move from {old} to {new}; start a new one with /new"
    ))
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Failed(error.to_string())
}

fn format_name(format: transcode::Format) -> &'static str {
    match format {
        transcode::Format::Responses => "OpenAI Responses",
        transcode::Format::Anthropic => "Anthropic Messages",
        transcode::Format::Chat => "Chat Completions",
        transcode::Format::Copilot => "copilot",
    }
}

fn append_note(
    items: &mut Vec<transcript::Item>,
    format: transcode::Format,
    model: &str,
    text: &str,
) {
    match format {
        transcode::Format::Responses => items.push(object(json!({
            "type": "message",
            "role": "developer",
            "content": [{"type": "input_text", "text": text}],
        }))),
        transcode::Format::Chat | transcode::Format::Copilot => {
            items.push(chat::note(text));
        }
        transcode::Format::Anthropic => {
            let takes_system = anthropic::takes_system(model);
            if takes_system
                && let Some(last) = items.last_mut()
                && last.get("role").and_then(Value::as_str) == Some("system")
                && let Some(Value::String(content)) = last.get_mut("content")
            {
                content.push('\n');
                content.push_str(text);
                return;
            }
            if takes_system
                && items
                    .last()
                    .and_then(|item| item.get("role"))
                    .and_then(Value::as_str)
                    == Some("user")
            {
                items.push(object(json!({"role": "system", "content": text})));
            } else {
                items.push(object(json!({
                    "role": "user",
                    "content": [{"type": "text", "text": text}],
                })));
            }
        }
    }
}

fn object(value: Value) -> transcript::Item {
    value
        .as_object()
        .cloned()
        .expect("a JSON object literal is an object")
}

fn write_config(
    session: &Path,
    effective: &Map<String, Value>,
    changes: &Map<String, Value>,
) -> io::Result<()> {
    let path = session.join("config.json");
    let mut raw = match fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice::<Map<String, Value>>(&bytes).map_err(io::Error::other)?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => effective.clone(),
        Err(error) => return Err(error),
    };
    for (key, value) in changes {
        raw.insert(key.clone(), value.clone());
    }
    write_json(&path, &Value::Object(raw))
}

fn write_meta(session: &Path, sha256: &str) -> io::Result<()> {
    let path = session.join(".state").join("meta.json");
    let mut meta = match fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice::<Map<String, Value>>(&bytes).map_err(io::Error::other)?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(error) => return Err(error),
    };
    meta.insert(
        "transcript_sha".to_owned(),
        Value::String(sha256.to_owned()),
    );
    meta.insert("transcript_edit_pending".to_owned(), Value::Bool(false));
    write_json(&path, &Value::Object(meta))
}

fn write_json(path: &Path, value: &Value) -> io::Result<()> {
    let mut bytes = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut bytes, PrettyFormatter::with_indent(b" "));
    value.serialize(&mut serializer).map_err(io::Error::other)?;
    bytes.push(b'\n');
    write_private(path, &bytes)
}

fn restore(path: &Path, old: Option<Vec<u8>>) {
    match old {
        Some(bytes) => {
            let _ = write_private(path, &bytes);
        }
        None => {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_note_wording_names_the_new_api() {
        assert_eq!(
            format_name(transcode::Format::Responses),
            "OpenAI Responses"
        );
        assert_eq!(
            format_name(transcode::Format::Anthropic),
            "Anthropic Messages"
        );
        assert_eq!(format_name(transcode::Format::Chat), "Chat Completions");
        assert_eq!(format_name(transcode::Format::Copilot), "copilot");
    }
}
