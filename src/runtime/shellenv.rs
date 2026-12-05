//! The environment bash commands get (`shell_environment_policy`). Port of
//! `freehand/runtime/shellenv.py`.
//!
//! Freehand does not sandbox commands, so this is not a security boundary; it keeps API keys and
//! tokens out of commands for people who ask for that, so the model does not see them in a
//! command's output by accident.

use std::collections::BTreeMap;
use std::ffi::OsString;

use serde_json::Value;

pub const CORE_ENV: [&str; 13] = [
    "HOME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LOGNAME",
    "PATH",
    "SHELL",
    "TERM",
    "TMPDIR",
    "USER",
    "TZ",
    "FREEHAND_HOME",
    "FREEHAND_SESSION",
];
pub const DEFAULT_ENV_EXCLUDES: [&str; 3] = ["*KEY*", "*SECRET*", "*TOKEN*"];

/// The parent environment a policy filters; values reach the command unchanged.
pub type Environment = BTreeMap<String, OsString>;

/// Subprocess environment filtering according to `shell_environment_policy`.
///
/// Defaults to `inherit="all"` with `ignore_default_excludes=True` so user workflows keep working
/// out of the box; setting `ignore_default_excludes=False` drops variables matching `*KEY*`,
/// `*SECRET*`, `*TOKEN*` (case-insensitive).
pub fn filter_env(env: &Environment, policy: Option<&Value>) -> Environment {
    let Some(Value::Object(policy)) = policy else {
        return env.clone();
    };
    if policy.is_empty() {
        return env.clone();
    }
    let inherit = match policy.get("inherit").filter(|value| truthy(value)) {
        Some(value) => python_str(value).to_lowercase(),
        None => "all".to_owned(),
    };
    let mut out = match inherit.as_str() {
        "none" => Environment::new(),
        "core" => env
            .iter()
            .filter(|(key, _)| CORE_ENV.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        _ => env.clone(),
    };
    let mut excludes = Vec::new();
    if matches!(
        policy.get("ignore_default_excludes"),
        Some(Value::Bool(false))
    ) {
        excludes.extend(
            DEFAULT_ENV_EXCLUDES
                .iter()
                .map(|pattern| (*pattern).to_owned()),
        );
    }
    excludes.extend(policy_strings(policy.get("exclude")));
    if !excludes.is_empty() {
        let patterns: Vec<String> = excludes
            .iter()
            .map(|pattern| pattern.to_uppercase())
            .collect();
        out.retain(|key, _| {
            let key = key.to_uppercase();
            !patterns.iter().any(|pattern| fnmatchcase(&key, pattern))
        });
    }
    let included = policy_strings(policy.get("include_only"));
    if !included.is_empty() {
        let patterns: Vec<String> = included
            .iter()
            .map(|pattern| pattern.to_uppercase())
            .collect();
        out.retain(|key, _| {
            let key = key.to_uppercase();
            patterns.iter().any(|pattern| fnmatchcase(&key, pattern))
        });
    }
    if let Some(Value::Object(set)) = policy.get("set") {
        for (key, value) in set {
            if !value.is_null() {
                out.insert(key.clone(), OsString::from(python_str(value)));
            }
        }
    }
    out
}

/// `fnmatch.fnmatchcase`: `*`, `?` and `[...]`, with no path-separator or case magic of its own.
pub fn fnmatchcase(name: &str, pattern: &str) -> bool {
    matches(
        &name.chars().collect::<Vec<_>>(),
        &pattern.chars().collect::<Vec<_>>(),
    )
}

fn matches(name: &[char], pattern: &[char]) -> bool {
    let (mut name_at, mut pattern_at) = (0, 0);
    let mut star = None;
    let mut resume = 0;
    while name_at < name.len() {
        if pattern_at < pattern.len() {
            if pattern[pattern_at] == '*' {
                star = Some(pattern_at);
                resume = name_at;
                pattern_at += 1;
                continue;
            }
            if let Some(step) = one(pattern, pattern_at, name[name_at]) {
                name_at += 1;
                pattern_at += step;
                continue;
            }
        }
        let Some(star_at) = star else {
            return false;
        };
        pattern_at = star_at + 1;
        resume += 1;
        name_at = resume;
    }
    pattern[pattern_at..]
        .iter()
        .all(|character| *character == '*')
}

/// Pattern characters consumed when `pattern[pattern_at]` matches `character`.
fn one(pattern: &[char], pattern_at: usize, character: char) -> Option<usize> {
    match pattern[pattern_at] {
        '?' => Some(1),
        '[' => match class(pattern, pattern_at, character) {
            Some((matched, length)) if matched => Some(length),
            Some(_) => None,
            None => (character == '[').then_some(1),
        },
        literal => (literal == character).then_some(1),
    }
}

/// A `[...]` class starting at `start`: whether it accepts `character`, and its length.
/// `None` is an unclosed class, which Python treats as a literal `[`.
fn class(pattern: &[char], start: usize, character: char) -> Option<(bool, usize)> {
    let mut at = start + 1;
    let negated = pattern.get(at) == Some(&'!');
    if negated {
        at += 1;
    }
    let body_start = at;
    if pattern.get(at) == Some(&']') {
        at += 1;
    }
    while at < pattern.len() && pattern[at] != ']' {
        at += 1;
    }
    if at == pattern.len() {
        return None;
    }
    let matches = class_contains(&pattern[body_start..at], character);
    Some((matches != negated, at + 1 - start))
}

fn class_contains(body: &[char], character: char) -> bool {
    let mut at = 0;
    while at < body.len() {
        let (first, next) = class_character(body, at);
        if body.get(next) == Some(&'-')
            && let Some((last, after)) = class_character_at(body, next + 1)
        {
            if first <= character && character <= last {
                return true;
            }
            at = after;
            continue;
        }
        if first == character {
            return true;
        }
        at = next;
    }
    false
}

fn class_character(body: &[char], at: usize) -> (char, usize) {
    if body[at] == '\\' && at + 1 < body.len() {
        (body[at + 1], at + 2)
    } else {
        (body[at], at + 1)
    }
}

fn class_character_at(body: &[char], at: usize) -> Option<(char, usize)> {
    (at < body.len()).then(|| class_character(body, at))
}

fn policy_strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => text
            .chars()
            .map(|character| character.to_string())
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Some(Value::Object(fields)) => fields.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

/// Python truthiness, used wherever the original reads a JSON value as a boolean.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

/// `str(value)` for the scalar values a policy or tool argument can hold.
pub(crate) fn python_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(number) => number.to_string(),
        Value::Null => "None".to_owned(),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(value).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::fnmatchcase;

    #[test]
    fn wildcards_and_classes_match_python_fnmatchcase() {
        assert!(fnmatchcase("OPENAI_API_KEY", "*KEY*"));
        assert!(!fnmatchcase("OPENAI_API_KEY", "*TOKEN*"));
        assert!(fnmatchcase("NORMAL_VAR", "NORMAL_?AR"));
        assert!(fnmatchcase("NORMAL_VAR", "NORMAL_*"));
        assert!(fnmatchcase("A", "[A-M]"));
        assert!(fnmatchcase("M", "[A-M]"));
        assert!(!fnmatchcase("N", "[A-M]"));
        assert!(fnmatchcase("N", "[!A-M]"));
        assert!(fnmatchcase("]", "[]]"));
        assert!(fnmatchcase("[x", "[x"));
        assert!(!fnmatchcase("x", "[x"));
        assert!(fnmatchcase("ac", "a*c"));
        assert!(fnmatchcase("", "*"));
    }
}
