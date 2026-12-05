//! Which models the picker shows, in which section, for one search.
//!
//! The page still draws the buttons; this model keeps the favorites/recent/all precedence and the
//! deliberate typed model ID, so the list cannot drift between the chip and the dialog.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use regex::Regex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize)]
pub struct Input {
    #[serde(default)]
    pub models: Option<Vec<String>>,
    #[serde(default)]
    pub configured: Option<String>,
    #[serde(default)]
    pub recent: Vec<String>,
    #[serde(default)]
    pub favorites: Vec<String>,
    #[serde(default)]
    pub query: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Row {
    pub name: String,
    pub listed: bool,
    pub group: &'static str,
    pub label: String,
    pub source: String,
    pub favorite: bool,
}

fn family_regex() -> &'static Regex {
    static FAMILY: OnceLock<Regex> = OnceLock::new();
    FAMILY.get_or_init(|| {
        Regex::new(
            r"(?i)(claude|gpt|gemini|deepseek|qwen|kimi|grok|llama|mistral|glm|o\d)(?:[-.\d]|$)",
        )
        .expect("the model family pattern")
    })
}

fn suffix_regex() -> &'static Regex {
    static SUFFIX: OnceLock<Regex> = OnceLock::new();
    SUFFIX.get_or_init(|| {
        Regex::new(r"(?i)-(?:\d{8}|\d{4}-\d{2}-\d{2}|latest|preview)$")
            .expect("the model date suffix pattern")
    })
}

fn o_regex() -> &'static Regex {
    static O: OnceLock<Regex> = OnceLock::new();
    O.get_or_init(|| Regex::new(r"(?i)^o\d").expect("the o-series pattern"))
}

fn one_or_two_digits() -> &'static Regex {
    static DIGITS: OnceLock<Regex> = OnceLock::new();
    DIGITS.get_or_init(|| Regex::new(r"^\d{1,2}$").expect("the model number pattern"))
}

fn ends_in_number() -> &'static Regex {
    static ENDS: OnceLock<Regex> = OnceLock::new();
    ENDS.get_or_init(|| Regex::new(r"(?:^|\D)\d{1,2}$").expect("the trailing number pattern"))
}

fn gpt_space_digit() -> &'static Regex {
    static GPT: OnceLock<Regex> = OnceLock::new();
    GPT.get_or_init(|| Regex::new(r"^GPT (\d)").expect("the GPT label pattern"))
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_uppercase().collect::<String>() + chars.as_str()
}

/// The model's name as people say it: the family word onward, dates dropped, 4-1 written 4.1.
pub fn label(id: &str) -> String {
    let name = id.rsplit('/').next().unwrap_or("");
    if o_regex().is_match(name) {
        return name.to_owned();
    }
    let name = family_regex()
        .find(name)
        .map(|found| &name[found.start()..])
        .unwrap_or(name);
    let name = suffix_regex().replace(name, "");
    let mut words: Vec<String> = name
        .split('-')
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    let mut at = 0;
    while at < words.len() {
        if at > 0
            && one_or_two_digits().is_match(&words[at])
            && ends_in_number().is_match(&words[at - 1])
            && !words[at - 1].eq_ignore_ascii_case("gpt")
        {
            let number = words.remove(at);
            let previous = words.remove(at - 1);
            words.insert(at - 1, format!("{previous}.{number}"));
        } else {
            at += 1;
        }
    }
    let brand = |word: &str| match word.to_lowercase().as_str() {
        "gpt" => Some("GPT"),
        "glm" => Some("GLM"),
        "deepseek" => Some("DeepSeek"),
        "qwen" => Some("Qwen"),
        _ => None,
    };
    let label = words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            if index == 0 && o_regex().is_match(word) {
                word.to_lowercase()
            } else if index == 0 {
                brand(word)
                    .map(str::to_owned)
                    .unwrap_or_else(|| capitalized(word))
            } else if words
                .get(index - 1)
                .is_some_and(|previous| previous.eq_ignore_ascii_case("gpt"))
                && word.starts_with(|c: char| c.is_ascii_digit())
            {
                word.clone()
            } else {
                capitalized(word)
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    gpt_space_digit().replace(&label, "GPT-$1").into_owned()
}

/// The service prefix a gateway puts before a family name, or the namespace before the slash.
pub fn source(id: &str) -> String {
    let name = id.rsplit('/').next().unwrap_or("");
    let prefix = family_regex()
        .find(name)
        .map(|found| name[..found.start()].trim_end_matches(['-', '_', '.']))
        .unwrap_or("");
    let first = prefix
        .split(['-', '_', '.'])
        .next()
        .unwrap_or("")
        .to_owned();
    if !first.is_empty() {
        first
    } else if id.contains('/') {
        id.split('/').next().unwrap_or("").to_owned()
    } else {
        String::new()
    }
}

pub fn rows(input: &Input) -> Vec<Row> {
    let mut available: BTreeSet<String> = input
        .models
        .as_deref()
        .unwrap_or_default()
        .iter()
        .cloned()
        .collect();
    // Where discovery is unavailable, the configured model still works, not global history.
    if input
        .models
        .as_ref()
        .is_some_and(|models| models.is_empty())
        && let Some(configured) = &input.configured
    {
        available.insert(configured.clone());
    }
    let recent: BTreeSet<String> = input
        .recent
        .iter()
        .filter(|name| available.contains(*name))
        .cloned()
        .collect();
    let favorites: Vec<String> = input
        .favorites
        .iter()
        .filter(|name| available.contains(*name))
        .cloned()
        .collect();
    let query = input.query.trim().to_lowercase();
    let matches = |name: &str| {
        format!("{name} {}", label(name))
            .to_lowercase()
            .contains(&query)
    };
    let mut names = Vec::new();
    let mut seen = BTreeSet::new();
    for name in favorites
        .iter()
        .cloned()
        .chain(recent.iter().cloned())
        .chain(available.iter().cloned())
    {
        if seen.insert(name.clone()) && (query.is_empty() || matches(&name)) {
            names.push(name);
        }
    }
    if !query.is_empty() && names.is_empty() {
        names.push(input.query.trim().to_owned());
    }
    names
        .into_iter()
        .map(|name| {
            let listed = available.contains(&name);
            let group = if listed && favorites.contains(&name) {
                "Favorites"
            } else if recent.contains(&name) {
                "Recent"
            } else {
                "All models"
            };
            Row {
                name: name.clone(),
                listed,
                group,
                label: label(&name),
                source: source(&name),
                favorite: listed && favorites.contains(&name),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(models: &[&str], recent: &[&str], favorites: &[&str], query: &str) -> Input {
        Input {
            models: Some(models.iter().map(|name| (*name).to_owned()).collect()),
            configured: None,
            recent: recent.iter().map(|name| (*name).to_owned()).collect(),
            favorites: favorites.iter().map(|name| (*name).to_owned()).collect(),
            query: query.to_owned(),
        }
    }

    #[test]
    fn favorites_then_recent_then_the_rest_without_duplicates() {
        let rows = rows(&input(&["a", "b", "c"], &["b"], &["c"], ""));
        assert_eq!(
            rows,
            vec![
                Row {
                    name: "c".to_owned(),
                    listed: true,
                    group: "Favorites",
                    label: "C".to_owned(),
                    source: String::new(),
                    favorite: true,
                },
                Row {
                    name: "b".to_owned(),
                    listed: true,
                    group: "Recent",
                    label: "B".to_owned(),
                    source: String::new(),
                    favorite: false,
                },
                Row {
                    name: "a".to_owned(),
                    listed: true,
                    group: "All models",
                    label: "A".to_owned(),
                    source: String::new(),
                    favorite: false,
                },
            ]
        );
    }

    #[test]
    fn search_uses_the_visible_label_and_a_typed_id_is_the_only_row() {
        let labelled = input(&["claude-opus-5"], &[], &[], "opus");
        assert_eq!(rows(&labelled).len(), 1);
        let typed = rows(&input(&[], &[], &[], "my-gateway-model"));
        assert_eq!(
            typed,
            vec![Row {
                name: "my-gateway-model".to_owned(),
                listed: false,
                group: "All models",
                label: "My Gateway Model".to_owned(),
                source: String::new(),
                favorite: false,
            }]
        );
    }

    #[test]
    fn labels_and_sources_follow_the_page_rules() {
        for (id, expected) in [
            ("acme-dev-anthropic-claude-opus-5-5", "Claude Opus 5.5"),
            ("claude-sonnet-4-5-20250929", "Claude Sonnet 4.5"),
            ("gpt-5.1-codex", "GPT-5.1 Codex"),
            ("o4-mini", "o4-mini"),
            ("gemini-2.5-pro", "Gemini 2.5 Pro"),
            ("kimi-k2-0905-preview", "Kimi K2 0905"),
            ("my-own-model", "My Own Model"),
        ] {
            assert_eq!(label(id), expected, "{id}");
        }
        assert_eq!(source("acme-dev-anthropic-claude-opus-5-5"), "acme");
        assert_eq!(source("anthropic/claude-opus-5.5"), "anthropic");
        assert_eq!(source("gpt-5.1"), "");
    }

    #[test]
    fn favorite_flag_and_group_come_from_the_available_set() {
        let rows = rows(&input(&["a", "b"], &[], &["b", "missing"], ""));
        assert_eq!(rows[0].name, "b");
        assert!(rows[0].favorite);
        assert_eq!(rows[0].group, "Favorites");
        assert!(!rows[1].favorite);
    }

    #[test]
    fn an_empty_discovery_keeps_the_configured_model_available() {
        let mut input = input(&[], &[], &[], "");
        input.configured = Some("fixture-model".to_owned());
        assert_eq!(rows(&input)[0].name, "fixture-model");
    }
}
