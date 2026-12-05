//! `src/freehand/model-metadata.json`: the offline model-capability snapshot.
//!
//! The build rules are the ones `freehand/modelmetadata.py` had: exact IDs are kept, a bare alias
//! is added only when it cannot shadow an exact ID, conflicting limits take the smallest value,
//! input modalities are intersected and reasoning survives only when every host agrees.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::Result;

pub const SOURCE_URL: &str = "https://models.dev/api.json";
const LIMITS: [&str; 2] = ["context_window", "max_output_tokens"];
const MAX_LIMIT: i64 = 100_000_000;

#[derive(Serialize)]
struct Document<'a> {
    models: &'a BTreeMap<String, BTreeMap<String, Value>>,
    sha256: &'a str,
    source: &'a str,
}

/// Build the `models` object from a models.dev catalog.
pub fn build(catalog: &Value) -> BTreeMap<String, BTreeMap<String, Value>> {
    let Some(providers) = catalog.as_object() else {
        return BTreeMap::new();
    };
    let mut groups: BTreeMap<String, Vec<BTreeMap<String, Value>>> = BTreeMap::new();
    for provider in providers.values() {
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        for (name, info) in models {
            if name.is_empty() {
                continue;
            }
            let Some(info) = info.as_object() else {
                continue;
            };
            let entry = capabilities(info);
            if !entry.is_empty() {
                groups.entry(name.clone()).or_default().push(entry);
            }
        }
    }

    let mut aliases: BTreeMap<String, Vec<BTreeMap<String, Value>>> = BTreeMap::new();
    for (name, entries) in &groups {
        let bare = name.rsplit('/').next().unwrap_or_default();
        if !bare.is_empty() && !groups.contains_key(bare) {
            aliases
                .entry(bare.to_owned())
                .or_default()
                .extend(entries.iter().cloned());
        }
    }

    let names: BTreeSet<&String> = groups.keys().chain(aliases.keys()).collect();
    let mut result = BTreeMap::new();
    for name in names {
        let entries = groups
            .get(name)
            .or_else(|| aliases.get(name))
            .expect("a merged name comes from one of the two tables");
        result.insert(name.clone(), merge(entries));
    }
    result
}

/// Render the snapshot for the exact catalog bytes that were read.
pub fn render(catalog_bytes: &[u8], catalog: &Value) -> Result<Vec<u8>> {
    if !catalog.is_object() {
        return Err("the catalog must be a JSON object".to_owned());
    }
    let models = build(catalog);
    if models.is_empty() {
        return Err("No model metadata found; the bundled snapshot was not changed.".to_owned());
    }
    let digest = Sha256::digest(catalog_bytes);
    let mut sha256 = String::with_capacity(64);
    for byte in digest {
        write!(sha256, "{byte:02x}").expect("writing to a String cannot fail");
    }
    render_document(&models, &sha256, SOURCE_URL)
}

/// Render an already built model map; split out so the committed snapshot can be checked.
pub fn render_document(
    models: &BTreeMap<String, BTreeMap<String, Value>>,
    sha256: &str,
    source: &str,
) -> Result<Vec<u8>> {
    let document = Document {
        models,
        sha256,
        source,
    };
    let mut text = serde_json::to_string_pretty(&document)
        .map_err(|error| format!("cannot serialize model metadata: {error}"))?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn merge(entries: &[BTreeMap<String, Value>]) -> BTreeMap<String, Value> {
    let mut merged = Map::new();
    for key in LIMITS {
        let smallest = entries
            .iter()
            .filter_map(|entry| entry.get(key).and_then(Value::as_i64))
            .min();
        if let Some(value) = smallest {
            merged.insert(key.to_owned(), Value::from(value));
        }
    }
    let inputs: Vec<BTreeSet<&str>> = entries
        .iter()
        .filter_map(|entry| entry.get("input_modalities").and_then(Value::as_array))
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<BTreeSet<_>>()
        })
        .collect();
    if let Some((first, rest)) = inputs.split_first() {
        let common = rest.iter().fold(first.clone(), |common, next| {
            common.intersection(next).copied().collect()
        });
        if !common.is_empty() {
            merged.insert(
                "input_modalities".to_owned(),
                Value::Array(
                    common
                        .into_iter()
                        .map(|item| Value::String(item.to_owned()))
                        .collect(),
                ),
            );
        }
    }
    let reasoning: Vec<bool> = entries
        .iter()
        .filter_map(|entry| entry.get("reasoning").and_then(Value::as_bool))
        .collect();
    if !reasoning.is_empty() {
        merged.insert(
            "reasoning".to_owned(),
            Value::Bool(reasoning.iter().all(|v| *v)),
        );
    }
    clean(&merged)
}

fn capabilities(info: &Map<String, Value>) -> BTreeMap<String, Value> {
    let mut raw = Map::new();
    if let Some(limit) = info.get("limit").and_then(Value::as_object) {
        raw.insert(
            "context_window".to_owned(),
            limit.get("context").cloned().unwrap_or(Value::Null),
        );
        raw.insert(
            "max_output_tokens".to_owned(),
            limit.get("output").cloned().unwrap_or(Value::Null),
        );
    }
    if let Some(modalities) = info.get("modalities").and_then(Value::as_object) {
        raw.insert(
            "input_modalities".to_owned(),
            modalities.get("input").cloned().unwrap_or(Value::Null),
        );
    }
    if let Some(reasoning) = info.get("reasoning") {
        raw.insert("reasoning".to_owned(), reasoning.clone());
    }
    clean(&raw)
}

/// Keep only public, well-formed capability fields; the output keys are sorted for the snapshot.
pub fn clean(value: &Map<String, Value>) -> BTreeMap<String, Value> {
    let mut result = BTreeMap::new();
    for key in LIMITS {
        if let Some(number) = value.get(key).and_then(limit_value) {
            result.insert(key.to_owned(), Value::from(number));
        }
    }
    if let Some(Value::Array(items)) = value.get("input_modalities")
        && !items.is_empty()
    {
        let mut modalities = BTreeSet::new();
        let mut valid = true;
        for item in items {
            match item.as_str().filter(|name| !name.is_empty()) {
                Some(name) => {
                    modalities.insert(name);
                }
                None => {
                    valid = false;
                    break;
                }
            }
        }
        if valid {
            result.insert(
                "input_modalities".to_owned(),
                Value::Array(
                    modalities
                        .into_iter()
                        .map(|name| Value::String(name.to_owned()))
                        .collect(),
                ),
            );
        }
    }
    if let Some(Value::Bool(reasoning)) = value.get("reasoning") {
        result.insert("reasoning".to_owned(), Value::Bool(*reasoning));
    }
    result
}

fn limit_value(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .filter(|number| (1..=MAX_LIMIT).contains(number))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn conflicts_are_conservative_and_aliases_never_shadow_exact_ids() {
        let catalog = json!({
            "a": {"models": {
                "same": {"limit": {"context": 96000, "output": 12000},
                         "modalities": {"input": ["text", "image"]}, "reasoning": true},
                "maker/same": {"limit": {"context": 64000, "output": 8000},
                               "modalities": {"input": ["text"]}, "reasoning": false},
                "maker/other": {"limit": {"context": 72000, "output": 9000},
                                "modalities": {"input": ["image", "text"]}, "reasoning": true}
            }},
            "b": {"models": {
                "same": {"limit": {"context": 48000, "output": 16000},
                         "modalities": {"input": ["text"]}, "reasoning": false}
            }}
        });
        let result = build(&catalog);
        assert_eq!(
            result["same"],
            BTreeMap::from([
                ("context_window".to_owned(), json!(48000)),
                ("input_modalities".to_owned(), json!(["text"])),
                ("max_output_tokens".to_owned(), json!(12000)),
                ("reasoning".to_owned(), json!(false)),
            ])
        );
        assert_eq!(result["maker/same"]["context_window"], json!(64000));
        assert_eq!(result["other"], result["maker/other"]);
        assert!(result.contains_key("maker/same"));
        assert!(!result.contains_key("exact-absent"));
    }

    #[test]
    fn invalid_and_private_fields_do_not_reach_the_snapshot() {
        let catalog = json!({
            "broken": null,
            "no-models": {"models": []},
            "p": {"models": {
                "invalid": "bad",
                "empty": {"limit": [], "modalities": [], "reasoning": "true"},
                "good": {"limit": {"context": 96000, "output": 12000},
                         "modalities": {"input": ["text", "image"]},
                         "api_key": "not-metadata", "pricing": {"input": 42}, "reasoning": true}
            }}
        });
        let result = build(&catalog);
        assert_eq!(result.keys().collect::<Vec<_>>(), ["good"]);
        assert_eq!(
            result["good"].keys().collect::<Vec<_>>(),
            [
                "context_window",
                "input_modalities",
                "max_output_tokens",
                "reasoning"
            ]
        );
    }

    #[test]
    fn an_empty_catalog_is_an_error_and_render_is_deterministic() {
        assert!(render(b"{}", &json!({})).is_err());
        let bytes = br#"{"p":{"models":{"coder":{"limit":{"context":96000,"output":12000}}}}}"#;
        let catalog = serde_json::from_slice(bytes).unwrap();
        let first = render(bytes, &catalog).unwrap();
        let second = render(bytes, &catalog).unwrap();
        assert_eq!(first, second);
        let text = String::from_utf8(first).unwrap();
        assert!(text.starts_with("{\n  \"models\": {"));
        assert!(text.contains("\"sha256\": "));
        assert!(text.contains("\"source\": \"https://models.dev/api.json\""));
        assert!(text.ends_with("}\n"));
        assert!(!text.contains("1900000000"));
    }
}
