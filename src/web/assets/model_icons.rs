use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use axum::Router;
use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::web::Hub;
use crate::web::http::{error, json as reply_json, read_json};

#[derive(Deserialize)]
struct Index {
    models: HashMap<String, String>,
    families: HashMap<String, String>,
    family_of: HashMap<String, String>,
    heads: HashSet<String>,
    svg: BTreeMap<String, String>,
}

static INDEX: LazyLock<Index> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../freehand/model-icons.json"))
        .expect("the bundled model icon catalog is valid")
});

pub(super) fn router() -> Router<Arc<Hub>> {
    Router::new()
        .route("/api/model-icons", post(icons))
        .route("/api/model-icons/{file}", get(svg))
}

async fn icons(request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let fields = match read_json(&parts.headers, body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let icons: BTreeMap<_, _> = fields
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(1000)
        .filter_map(Value::as_str)
        .filter(|model| !model.is_empty())
        .map(|model| {
            let end = model
                .char_indices()
                .nth(200)
                .map_or(model.len(), |(end, _)| end);
            let name = &model[..end];
            (name, INDEX.icon(name).unwrap_or(""))
        })
        .collect();
    reply_json(StatusCode::OK, &json!({"icons": icons}))
}

async fn svg(Path(file): Path<String>) -> Response {
    let Some(body) = file
        .strip_suffix(".svg")
        .and_then(|slug| INDEX.svg.get(slug))
    else {
        return error(StatusCode::NOT_FOUND, "No such icon.", "error");
    };
    (
        [
            (CONTENT_TYPE, "image/svg+xml"),
            (CACHE_CONTROL, "max-age=604800"),
            (
                CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'; style-src 'unsafe-inline'",
            ),
        ],
        body.as_str(),
    )
        .into_response()
}

fn normalize(word: &str) -> String {
    let mut name = String::with_capacity(word.len());
    let mut separator = false;
    for c in word.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            if separator && !name.is_empty() {
                name.push('-');
            }
            name.push(c);
            separator = false;
        } else {
            separator = true;
        }
    }
    name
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
    word.trim_end_matches(|c: char| c.is_ascii_digit())
}

impl Index {
    fn icon(&self, model: &str) -> Option<&str> {
        let (prefix, name) = model.rsplit_once('/').unwrap_or(("", model));
        let joined = normalize(name.split(':').next().unwrap_or(""));
        let name = undated(&joined);
        let words = || name.split('-');
        let known_heads = || words().filter(|word| self.heads.contains(without_digits(word)));
        let hints = || prefix.split('/').map(normalize);
        let suffixes =
            std::iter::once(name).chain(name.match_indices('-').map(|(i, _)| &name[i + 1..]));
        for suffix in suffixes {
            let full = self
                .models
                .get(suffix)
                .map(|maker| (maker, self.family_of.get(suffix).map_or("", String::as_str)));
            let known = full.or_else(|| {
                // A family contains at most three words; prefer the longest one at this position.
                let mut ends = [suffix.len(); 3];
                for ((i, _), end) in suffix.match_indices('-').zip(&mut ends) {
                    *end = i;
                }
                ends.into_iter().rev().find_map(|end| {
                    let family = &suffix[..end];
                    self.families.get(family).map(|maker| (maker, family))
                })
            });
            if let Some((maker, family)) = known {
                let strict = suffix
                    .split('-')
                    .next()
                    .into_iter()
                    .chain(known_heads())
                    .chain(family.split('-').next());
                return strict
                    .filter(|word| letters(word, 2))
                    .find_map(|word| self.brand(word, false))
                    .or_else(|| {
                        self.families
                            .get(family)
                            .map(String::as_str)
                            .into_iter()
                            .chain(std::iter::once(maker.as_str()))
                            .filter(|word| letters(word, 2))
                            .find_map(|word| self.brand(word, true))
                    })
                    .or_else(|| {
                        hints()
                            .filter(|word| letters(word, 2))
                            .find_map(|word| self.brand(&word, true))
                    });
            }
        }
        known_heads()
            .chain(words())
            .filter(|word| letters(word, 3))
            .find_map(|word| self.brand(word, false))
            .or_else(|| hints().find_map(|word| self.brand(&word, false)))
    }

    fn brand(&self, word: &str, loose: bool) -> Option<&str> {
        let compact = word.replace('-', "");
        let tries = [
            word,
            without_digits(word),
            &compact,
            word.split('-').next().unwrap_or(""),
        ];
        let mut candidate = String::new();
        for word in tries
            .into_iter()
            .chain(
                tries
                    .into_iter()
                    .filter_map(|word| word.strip_suffix("ai").filter(|prefix| prefix.len() > 2)),
            )
            .filter(|word| !word.is_empty())
        {
            candidate.clear();
            candidate.push_str(word);
            candidate.push_str("-color");
            if let Some((key, _)) = self
                .svg
                .get_key_value(&candidate)
                .or_else(|| self.svg.get_key_value(word))
            {
                return Some(key);
            }
        }
        if !loose || word.len() < 4 {
            return None;
        }
        let matches = || self.svg.keys().filter(|icon| icon.starts_with(&compact));
        matches()
            .find(|icon| icon.ends_with("-color"))
            .or_else(|| matches().next())
            .map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::INDEX;

    #[test]
    fn bundled_model_aliases_match_the_legacy_picker() {
        for (model, expected) in [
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
            assert_eq!(INDEX.icon(model).unwrap_or_default(), expected, "{model}");
        }
    }

    #[test]
    fn bundled_svg_drawings_have_no_active_content() {
        for (slug, svg) in &INDEX.svg {
            let body = svg.to_ascii_lowercase();
            assert!(body.starts_with("<svg"), "{slug}");
            assert!(
                !["<script", "javascript:", "<foreignobject"]
                    .into_iter()
                    .any(|tag| body.contains(tag)),
                "{slug}"
            );
            assert!(
                !body.split_ascii_whitespace().any(|word| {
                    word.split_once('=').is_some_and(|(attribute, _)| {
                        attribute.strip_prefix("on").is_some_and(|suffix| {
                            !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_lowercase())
                        })
                    })
                }),
                "{slug}"
            );
        }
    }
}
