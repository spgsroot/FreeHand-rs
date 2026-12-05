//! `src/freehand/model-icons.json`: brand icons and the index that maps model names to them.
//!
//! The index rules follow `freehand/modelicons.py`. The icon set is a maintainer-supplied JSON
//! manifest (`version`, `icons`, `svg`), so upstream JavaScript is never executed and the network
//! is never touched.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::Result;

const SERVICE_WORDS: [&str; 5] = ["openai", "claude", "moonshot", "ollama", "lmstudio"];
/// `session.SERVICES` / `runtime::config::SERVICES` ids; a service's brand is its id without `-cn`.
const SERVICE_IDS: [&str; 16] = [
    "openai",
    "anthropic",
    "openrouter",
    "gemini",
    "deepseek",
    "kimi",
    "kimi-cn",
    "qwen",
    "qwen-cn",
    "zai",
    "zhipu",
    "minimax",
    "minimax-cn",
    "xai",
    "groq",
    "mistral",
];
const MAX_SVG_BYTES: usize = 200_000;

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub icons: Vec<String>,
    #[serde(default)]
    pub svg: BTreeMap<String, String>,
}

/// The lookup data, equivalent to the Python `modelicons.build` result plus its icon set.
#[derive(Debug, Clone, Default)]
pub struct IconIndex {
    pub version: String,
    pub icons: BTreeSet<String>,
    pub models: BTreeMap<String, String>,
    pub families: BTreeMap<String, String>,
    pub family_of: BTreeMap<String, String>,
    pub heads: BTreeSet<String>,
}

impl IconIndex {
    /// The icon slug for a model name, or `""` when neither the catalog nor a brand word knows it.
    pub fn icon_for(&self, model: &str) -> String {
        if self.icons.is_empty() || model.is_empty() {
            return String::new();
        }
        let parts: Vec<&str> = model.split('/').collect();
        let hints: Vec<String> = parts[..parts.len().saturating_sub(1)]
            .iter()
            .map(|part| norm(part))
            .collect();
        let name = base(model);
        let words: Vec<&str> = name.split('-').collect();
        let named: Vec<&str> = words
            .iter()
            .copied()
            .filter(|word| self.heads.contains(without_digits(word)))
            .collect();
        let mut found: Option<(usize, String, String)> = None;
        for i in 0..words.len() {
            let suffix = words[i..].join("-");
            if let Some(maker) = self.models.get(&suffix) {
                found = Some((
                    i,
                    maker.clone(),
                    self.family_of.get(&suffix).cloned().unwrap_or_default(),
                ));
                break;
            }
            let end = (i + 3).min(words.len());
            let family = (i + 1..=end).rev().find_map(|j| {
                let family = words[i..j].join("-");
                self.families
                    .get(&family)
                    .map(|maker| (maker.clone(), family))
            });
            if let Some((maker, family)) = family {
                found = Some((i, maker, family));
                break;
            }
        }
        let Some((found_at, maker, family)) = found else {
            for word in named.iter().chain(words.iter()) {
                if letters(word, 3) {
                    let icon = self.brand(word, false);
                    if !icon.is_empty() {
                        return icon;
                    }
                }
            }
            return hints
                .iter()
                .find_map(|hint| {
                    let icon = self.brand(hint, false);
                    (!icon.is_empty()).then_some(icon)
                })
                .unwrap_or_default();
        };
        let mut tries: Vec<(&str, bool)> = vec![(words[found_at], false)];
        tries.extend(named.iter().map(|word| (*word, false)));
        if let Some(first) = family.split('-').next() {
            tries.push((first, false));
        }
        if let Some(maker) = self.families.get(&family) {
            tries.push((maker, true));
        }
        tries.push((&maker, true));
        tries.extend(hints.iter().map(|hint| (hint.as_str(), true)));
        for (word, loose) in tries {
            if !word.is_empty() && letters(word, 2) {
                let icon = self.brand(word, loose);
                if !icon.is_empty() {
                    return icon;
                }
            }
        }
        String::new()
    }

    fn brand(&self, word: &str, loose: bool) -> String {
        let word = norm(word);
        let compact = word.replace('-', "");
        let mut tries = vec![
            word.clone(),
            without_digits(&word).to_owned(),
            compact.clone(),
            word.split('-').next().unwrap_or_default().to_owned(),
        ];
        let extra: Vec<String> = tries
            .iter()
            .filter(|candidate| candidate.ends_with("ai") && candidate.len() > 4)
            .map(|candidate| candidate[..candidate.len() - 2].to_owned())
            .collect();
        tries.extend(extra);
        let mut seen = BTreeSet::new();
        for candidate in tries.into_iter().filter(|candidate| !candidate.is_empty()) {
            if !seen.insert(candidate.clone()) {
                continue;
            }
            let colored = format!("{candidate}-color");
            if self.icons.contains(&colored) {
                return colored;
            }
            if self.icons.contains(&candidate) {
                return candidate;
            }
        }
        if !loose || word.len() < 4 {
            return String::new();
        }
        if let Some(icon) = self
            .icons
            .iter()
            .find(|icon| icon.starts_with(&compact) && icon.ends_with("-color"))
        {
            return icon.clone();
        }
        self.icons
            .iter()
            .find(|icon| icon.starts_with(&compact))
            .cloned()
            .unwrap_or_default()
    }

    /// Load a committed asset, for tests that hold the generator against the existing table.
    pub fn from_asset(value: &Value) -> Result<Self> {
        let object = value
            .as_object()
            .ok_or("the model-icons asset must be a JSON object")?;
        Ok(Self {
            version: object
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            icons: string_set(object.get("icons"))?,
            models: string_map(object.get("models"))?,
            families: string_map(object.get("families"))?,
            family_of: string_map(object.get("family_of"))?,
            heads: string_set(object.get("heads"))?,
        })
    }
}

/// Build the index from a models.dev catalog and the available icon slugs.
pub fn build_index(catalog: &Value, icons: &[String], version: &str) -> IconIndex {
    let mut providers: Vec<(String, &Value)> = Vec::new();
    if let Some(object) = catalog.as_object() {
        for (name, provider) in object {
            if provider.get("models").is_some_and(Value::is_object) {
                let normalized = norm(name);
                if let Some(slot) = providers.iter_mut().find(|(name, _)| *name == normalized) {
                    slot.1 = provider;
                } else {
                    providers.push((normalized, provider));
                }
            }
        }
    }

    let mut makers: Vec<(String, u32)> = Vec::new();
    for (_, provider) in &providers {
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        for key in models.keys() {
            if key.contains('/') && !key.starts_with('@') {
                let maker = norm(key.trim_start_matches('~').split('/').next().unwrap_or(""));
                bump(&mut makers, &maker);
            }
        }
    }

    let mut model_votes = Votes::default();
    let mut family_votes = Votes::default();
    let mut family_of = Votes::default();
    for (pid, provider) in &providers {
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        for (key, info) in models {
            let (maker, own) = if key.contains('/') && !key.starts_with('@') {
                (
                    norm(key.trim_start_matches('~').split('/').next().unwrap_or("")),
                    String::new(),
                )
            } else {
                let count = makers
                    .iter()
                    .find(|(name, _)| name == pid)
                    .map_or(0, |(_, count)| *count);
                (
                    String::new(),
                    if count >= 2 {
                        pid.clone()
                    } else {
                        String::new()
                    },
                )
            };
            let name = base(key);
            let family = info
                .get("family")
                .and_then(Value::as_str)
                .map(norm)
                .unwrap_or_default();
            model_votes.vote(&name, &maker, 1);
            family_votes.vote(&family, &maker, 1);
            model_votes.vote(&name, &own, 3);
            family_votes.vote(&family, &own, 3);
            if !family.is_empty() {
                family_of.vote(&name, &family, 1);
            }
        }
    }

    let mut heads = BTreeSet::new();
    for (family, _) in &family_votes.table {
        if let Some(first) = family.split('-').next() {
            heads.insert(first.to_owned());
        }
    }
    for (_, families) in &family_of.table {
        for (family, _) in families {
            if let Some(first) = family.split('-').next() {
                heads.insert(first.to_owned());
            }
        }
    }
    heads.retain(|head| letters(head, 3));

    IconIndex {
        version: version.to_owned(),
        icons: icons.iter().cloned().collect(),
        models: model_votes.pick(),
        families: family_votes.pick(),
        family_of: family_of.pick(),
        heads,
    }
}

/// Render the asset for a catalog, an icon manifest and a fixed catalog date.
pub fn render(catalog: &Value, manifest: &Manifest, catalog_date: &str) -> Result<Vec<u8>> {
    if !catalog.is_object() {
        return Err("the catalog must be a JSON object".to_owned());
    }
    if !valid_date(catalog_date) {
        return Err("--catalog-date must be YYYY-MM-DD".to_owned());
    }
    if manifest.version.trim().is_empty() {
        return Err("the icon manifest needs a version".to_owned());
    }
    let icons: Vec<String> = manifest
        .icons
        .iter()
        .filter(|icon| valid_icon(icon))
        .cloned()
        .collect();
    if icons.is_empty() {
        return Err("the icon manifest has no valid icon slugs".to_owned());
    }
    let mut index = build_index(catalog, &icons, &manifest.version);

    let mut names = BTreeSet::new();
    if let Some(providers) = catalog.as_object() {
        for (pid, provider) in providers {
            let Some(models) = provider.get("models").and_then(Value::as_object) else {
                continue;
            };
            for key in models.keys() {
                let qualified = format!("{pid}/{key}");
                names.insert(qualified.clone());
                if let Some((_, bare)) = qualified.split_once('/') {
                    names.insert(bare.to_owned());
                }
            }
        }
    }
    for word in SERVICE_WORDS {
        names.insert(word.to_owned());
    }
    for id in SERVICE_IDS {
        names.insert(id.trim_end_matches("-cn").to_owned());
    }
    let wanted: BTreeMap<String, String> = names
        .iter()
        .map(|name| (name.clone(), index.icon_for(name)))
        .collect();
    let kept: Vec<String> = wanted
        .values()
        .filter(|icon| !icon.is_empty())
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    index.icons = kept.iter().cloned().collect();
    if let Some((name, expected)) = wanted
        .iter()
        .find(|(name, icon)| index.icon_for(name) != icon.as_str())
    {
        return Err(format!(
            "the kept icon set no longer resolves {name} to {expected}"
        ));
    }

    let mut svg = BTreeMap::new();
    for slug in &kept {
        let body = manifest
            .svg
            .get(slug)
            .ok_or_else(|| format!("the icon manifest has no SVG for the kept icon {slug}"))?;
        if !body.trim_start().starts_with("<svg") {
            return Err(format!("{slug} does not start with <svg"));
        }
        if body.len() >= MAX_SVG_BYTES {
            return Err(format!("{slug} is larger than {MAX_SVG_BYTES} bytes"));
        }
        let lowered = body.to_ascii_lowercase();
        if ["<script", "javascript:", "<foreignobject"]
            .into_iter()
            .any(|needle| lowered.contains(needle))
        {
            return Err(format!("{slug} contains active SVG content"));
        }
        svg.insert(slug.clone(), collapse_svg(body));
    }

    let mut output: BTreeMap<String, Value> = BTreeMap::new();
    output.insert(
        "catalog".to_owned(),
        Value::String(format!("models.dev, {catalog_date}")),
    );
    output.insert("families".to_owned(), map_value(&index.families));
    output.insert("family_of".to_owned(), map_value(&index.family_of));
    output.insert(
        "heads".to_owned(),
        Value::Array(index.heads.iter().cloned().map(Value::String).collect()),
    );
    output.insert(
        "icons".to_owned(),
        Value::Array(kept.iter().cloned().map(Value::String).collect()),
    );
    output.insert("models".to_owned(), map_value(&index.models));
    output.insert("svg".to_owned(), map_value(&svg));
    output.insert(
        "version".to_owned(),
        Value::String(manifest.version.clone()),
    );
    let mut text = serde_json::to_string(&output)
        .map_err(|error| format!("cannot serialize model icons: {error}"))?;
    text.push('\n');
    Ok(text.into_bytes())
}

#[derive(Default)]
struct Votes {
    table: Vec<(String, Vec<(String, u32)>)>,
}

impl Votes {
    fn vote(&mut self, key: &str, maker: &str, weight: u32) {
        if key.is_empty() || maker.is_empty() {
            return;
        }
        let slot = match self.table.iter().position(|(name, _)| name == key) {
            Some(index) => index,
            None => {
                self.table.push((key.to_owned(), Vec::new()));
                self.table.len() - 1
            }
        };
        let votes = &mut self.table[slot].1;
        if let Some((_, count)) = votes.iter_mut().find(|(name, _)| name == maker) {
            *count += weight;
        } else {
            votes.push((maker.to_owned(), weight));
        }
    }

    /// The most-voted maker; ties keep the first maker seen, as Python's Counter does.
    fn pick(&self) -> BTreeMap<String, String> {
        let mut picked = BTreeMap::new();
        for (key, votes) in &self.table {
            let mut best: Option<&(String, u32)> = None;
            for vote in votes {
                if best.is_none_or(|current| vote.1 > current.1) {
                    best = Some(vote);
                }
            }
            if let Some((maker, _)) = best {
                picked.insert(key.clone(), maker.clone());
            }
        }
        picked
    }
}

fn bump(counts: &mut Vec<(String, u32)>, key: &str) {
    if let Some((_, count)) = counts.iter_mut().find(|(name, _)| name == key) {
        *count += 1;
    } else {
        counts.push((key.to_owned(), 1));
    }
}

fn map_value(map: &BTreeMap<String, String>) -> Value {
    Value::Object(
        map.iter()
            .map(|(key, value)| (key.clone(), Value::String(value.clone())))
            .collect::<Map<String, Value>>(),
    )
}

fn string_set(value: Option<&Value>) -> Result<BTreeSet<String>> {
    let items = value
        .and_then(Value::as_array)
        .ok_or("the model-icons asset needs an array of icon slugs")?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "icon slugs must be strings".to_owned())
        })
        .collect()
}

fn string_map(value: Option<&Value>) -> Result<BTreeMap<String, String>> {
    let object = value
        .and_then(Value::as_object)
        .ok_or("the model-icons asset needs a string map")?;
    object
        .iter()
        .map(|(key, value)| {
            value
                .as_str()
                .map(|value| (key.clone(), value.to_owned()))
                .ok_or_else(|| format!("{key} must map to a string"))
        })
        .collect()
}

fn valid_icon(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    (1..=61).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && !slug.contains("-text")
        && !slug.contains("-brand")
}

fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
}

/// Collapse whitespace between tags the way the Python script did (`>\\s+<` -> `><`).
fn collapse_svg(body: &str) -> String {
    let body = body.trim();
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(character) = chars.next() {
        out.push(character);
        if character != '>' {
            continue;
        }
        let mut whitespace = String::new();
        while let Some(next) = chars.peek() {
            if next.is_whitespace() {
                whitespace.push(*next);
                chars.next();
            } else {
                break;
            }
        }
        if chars.peek() != Some(&'<') {
            out.push_str(&whitespace);
        }
    }
    out
}

fn norm(word: &str) -> String {
    let mut name = String::with_capacity(word.len());
    let mut separator = false;
    for character in word.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            if separator && !name.is_empty() {
                name.push('-');
            }
            name.push(character);
            separator = false;
        } else {
            separator = true;
        }
    }
    name
}

fn base(name: &str) -> String {
    let name = name.rsplit('/').next().unwrap_or_default();
    let name = name.split(':').next().unwrap_or_default();
    let name = name.trim_start_matches('~');
    undated(&norm(name)).to_owned()
}

fn undated(mut name: &str) -> &str {
    while let Some((rest, last)) = name.rsplit_once('-') {
        let digits =
            |part: &str, len: usize| part.len() == len && part.bytes().all(|b| b.is_ascii_digit());
        if digits(last, 2)
            && let Some((rest, month)) = rest.rsplit_once('-')
            && let Some((prefix, year)) = rest.rsplit_once('-')
            && digits(month, 2)
            && digits(year, 4)
        {
            name = prefix;
        } else if matches!(last, "latest" | "preview" | "free" | "thinking" | "exp")
            || digits(last, 4)
            || digits(last, 8)
        {
            name = rest;
        } else {
            break;
        }
    }
    name
}

fn letters(word: &str, at_least: usize) -> bool {
    word.as_bytes()
        .windows(at_least)
        .any(|run| run.iter().all(u8::is_ascii_lowercase))
}

fn without_digits(word: &str) -> &str {
    word.trim_end_matches(|character: char| character.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CATALOG: &str = r#"{
        "anthropic": {"models": {
            "claude-opus-4-5": {"family": "claude-opus"},
            "claude-sonnet-4-5-20250929": {"family": "claude-sonnet"}
        }},
        "openai": {"models": {
            "gpt-5.2": {"family": "gpt"}, "o3-mini": {"family": "o"},
            "gpt-oss-120b": {"family": "gpt-oss"}
        }},
        "openrouter": {"models": {
            "anthropic/claude-opus-4.5": {"family": "claude-opus"},
            "openai/gpt-5.2": {"family": "gpt"},
            "openai/o3-mini": {"family": "o"},
            "meta-llama/llama-4-maverick": {"family": "llama"},
            "x-ai/grok-4": {"family": "grok"},
            "qwen/qwen3-coder": {"family": "qwen3"},
            "mistralai/mistral-large": {"family": "mistral-large"}
        }},
        "vercel": {"models": {
            "anthropic/claude-sonnet-4.5": {"family": "claude-sonnet"},
            "meta/llama-3.3-70b": {"family": "llama"},
            "xai/grok-4": {"family": "grok"}
        }},
        "groq": {"models": {"llama-3.3-70b-versatile": {"family": "llama"}}}
    }"#;
    const ICONS: [&str; 15] = [
        "claude",
        "claude-color",
        "anthropic",
        "openai",
        "meta",
        "meta-color",
        "grok",
        "xai",
        "qwen",
        "qwen-color",
        "mistral",
        "mistral-color",
        "groq",
        "codex",
        "codex-color",
    ];

    fn index() -> IconIndex {
        build_index(
            &serde_json::from_str(CATALOG).unwrap(),
            &ICONS.map(str::to_owned),
            "1.0.0",
        )
    }

    #[test]
    fn a_model_name_gets_the_icon_of_its_family_or_maker() {
        let index = index();
        for (name, expected) in [
            ("claude-opus-4-5", "claude-color"),
            ("claude-opus-9-1", "claude-color"),
            (
                "acme-dev-anthropic-claude-opus-4-5-20260101",
                "claude-color",
            ),
            (
                "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
                "claude-color",
            ),
            ("gpt-5.2", "openai"),
            ("gpt-6.1-codex", "openai"),
            ("acme-gpt-6.1-sol", "openai"),
            ("o3-mini", "openai"),
            ("gpt-oss-120b", "openai"),
            ("llama-3.3-70b-versatile", "meta-color"),
            ("grok-4", "grok"),
            ("qwen3-coder-plus", "qwen-color"),
            ("mistral-large-latest", "mistral-color"),
            ("openrouter/anthropic/claude-opus-4.5", "claude-color"),
            ("totally-unknown-model", ""),
            ("", ""),
        ] {
            assert_eq!(index.icon_for(name), expected, "{name}");
        }
    }

    #[test]
    fn without_a_catalog_a_brand_word_in_the_name_is_used() {
        let catalog = serde_json::json!({});
        let index = build_index(&catalog, &ICONS.map(str::to_owned), "1.0.0");
        assert_eq!(index.icon_for("claude-opus-4-5"), "claude-color");
        assert_eq!(index.icon_for("mystery-7b"), "");
        let index = build_index(&serde_json::from_str(CATALOG).unwrap(), &[], "1.0.0");
        assert_eq!(index.icon_for("gpt-5"), "");
    }

    #[test]
    fn collapsing_svg_whitespace_keeps_other_spaces() {
        assert_eq!(
            collapse_svg(" <svg>\n  <path d=\"a b\"/>\n</svg> "),
            "<svg><path d=\"a b\"/></svg>"
        );
        assert_eq!(
            collapse_svg("<svg>text <b>x</b></svg>"),
            "<svg>text <b>x</b></svg>"
        );
    }

    #[test]
    fn icon_slugs_follow_the_python_pattern() {
        assert!(valid_icon("claude-color"));
        assert!(!valid_icon("Claude"));
        assert!(!valid_icon("-claude"));
        assert!(!valid_icon("claude-text"));
        assert!(!valid_icon("claude-brand"));
        assert!(!valid_icon(&"a".repeat(62)));
    }
}
