//! `freehand stats`: token use over a period, from Freehand's own sessions and the local Codex and
//! Claude Code logs. Ported from `freehand/stats.py`.
//!
//! Nothing here calls a provider or the network. Freehand numbers come from `.state/meta.json`
//! (written by the turn loop), Codex from the last `token_count` in each rollout, and Claude Code
//! from assistant usage entries deduplicated by message and request id. Prices are the legacy
//! built-in table, or the per-token prices `freehand models --sync` saved in `models.json`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::error::Error;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use freehand::storage::sessions;
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub sessions: BTreeSet<String>,
    pub calls: i64,
    pub input: i64,
    pub cached: i64,
    pub written: i64,
    pub output: i64,
    pub cost: f64,
    pub unpriced: i64,
}

struct Usage {
    calls: i64,
    input: i64,
    cached: i64,
    written: i64,
    output: i64,
}

impl Totals {
    fn add(
        &mut self,
        home: &Path,
        sid: &str,
        model: Option<&str>,
        usage: Usage,
        cost: Option<f64>,
    ) {
        self.sessions.insert(sid.to_owned());
        self.calls += usage.calls;
        self.input += usage.input;
        self.cached += usage.cached;
        self.written += usage.written;
        self.output += usage.output;
        match cost.or_else(|| {
            estimate(
                home,
                model,
                usage.input,
                usage.cached,
                usage.written,
                usage.output,
            )
        }) {
            Some(cost) => self.cost += cost,
            None => self.unpriced += usage.input,
        }
    }

    fn merge(&mut self, other: &Self) {
        self.sessions.extend(other.sessions.iter().cloned());
        self.calls += other.calls;
        self.input += other.input;
        self.cached += other.cached;
        self.written += other.written;
        self.output += other.output;
        self.cost += other.cost;
        self.unpriced += other.unpriced;
    }
}

/// Collected totals in first-seen order, as Python's dict keeps them; `report` sorts stably by
/// input size and equal rows therefore stay in collection order.
#[derive(Debug, Default)]
pub struct Groups {
    entries: Vec<(String, Totals)>,
    index: HashMap<String, usize>,
}

impl Groups {
    fn entry(&mut self, key: impl Into<String>) -> &mut Totals {
        let key = key.into();
        if let Some(index) = self.index.get(&key) {
            return &mut self.entries[*index].1;
        }
        let index = self.entries.len();
        self.index.insert(key.clone(), index);
        self.entries.push((key, Totals::default()));
        &mut self.entries[index].1
    }

    #[cfg(test)]
    fn push(&mut self, key: impl Into<String>, totals: Totals) {
        let key = key.into();
        let index = self.entries.len();
        self.index.insert(key.clone(), index);
        self.entries.push((key, totals));
    }

    fn iter(&self) -> impl Iterator<Item = (&String, &Totals)> {
        self.entries.iter().map(|(key, totals)| (key, totals))
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// `freehand stats`: print the period heading and one row per tool (or tool and model).
pub fn stats(
    home: &Path,
    days: f64,
    by_model: bool,
    out: &mut dyn Write,
) -> Result<i32, Box<dyn Error>> {
    let by = collect(home, days)?;
    writeln!(
        out,
        "Token use in the last {} days (Freehand sessions; Codex and Claude Code from their local logs)",
        number_text(days)
    )?;
    for line in report(&by, by_model) {
        writeln!(out, "{line}")?;
    }
    if by.is_empty() {
        writeln!(out, "Nothing recorded in this period.")?;
    }
    Ok(0)
}

/// Collect from the profile and the real `~/.codex` and `~/.claude` logs. Tests call
/// [`collect_with_roots`] with their own roots instead.
pub fn collect(home: &Path, days: f64) -> Result<Groups, Box<dyn Error>> {
    let user = std::env::home_dir();
    let codex = user
        .as_ref()
        .map(|home| home.join(".codex").join("sessions"));
    let claude = user
        .as_ref()
        .map(|home| home.join(".claude").join("projects"));
    collect_with_roots(home, days, codex.as_deref(), claude.as_deref())
}

pub fn collect_with_roots(
    home: &Path,
    days: f64,
    codex_root: Option<&Path>,
    claude_root: Option<&Path>,
) -> Result<Groups, Box<dyn Error>> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64());
    collect_since(home, now - days * 86_400.0, codex_root, claude_root)
}

/// The period starts at *since* (Unix seconds). Split from [`collect_with_roots`] so a test can use
/// a fixed instant and get the same answer every run.
pub fn collect_since(
    home: &Path,
    since: f64,
    codex_root: Option<&Path>,
    claude_root: Option<&Path>,
) -> Result<Groups, Box<dyn Error>> {
    let mut by = Groups::default();
    freehand(home, since, &mut by)?;
    if let Some(root) = codex_root {
        codex(home, root, since, &mut by);
    }
    if let Some(root) = claude_root {
        claude_code(home, root, since, &mut by);
    }
    Ok(by)
}

fn freehand(home: &Path, since: f64, by: &mut Groups) -> Result<(), Box<dyn Error>> {
    for session in sessions::all_sessions(home)? {
        if session.updated < since {
            continue;
        }
        let model = fs::read(session.dir.join("config.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|config| {
                config
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        let meta = &session.state;
        let cost = if meta.get("cost_known").map(truthy).unwrap_or(true) {
            Some(meta.get("cost_usd").map(number).unwrap_or(0.0))
        } else {
            None
        };
        let label = model.as_deref().unwrap_or("None");
        by.entry(format!("Freehand|{label}")).add(
            home,
            &session.id,
            model.as_deref(),
            Usage {
                calls: integer(meta.get("model_calls")),
                input: integer(meta.get("input_tokens")),
                cached: integer(meta.get("cached_tokens")),
                written: integer(meta.get("cache_write_tokens")),
                output: integer(meta.get("output_tokens")),
            },
            cost,
        );
    }
    Ok(())
}

fn codex(home: &Path, root: &Path, since: f64, by: &mut Groups) {
    let mut files = Vec::new();
    collect_files(root, &mut files, &|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("rollout-") && name.ends_with(".jsonl"))
    });
    files.sort();
    for path in files {
        if modified(&path).is_none_or(|time| time < since) {
            continue;
        }
        let mut model = None;
        let mut total: Option<Map<String, Value>> = None;
        let mut calls = 0;
        for event in json_lines(&path) {
            let payload = event.get("payload");
            if event.get("type").and_then(Value::as_str) == Some("turn_context") {
                if let Some(name) = payload
                    .and_then(|payload| payload.get("model"))
                    .and_then(Value::as_str)
                {
                    model = Some(name.to_owned());
                }
            } else if event.get("type").and_then(Value::as_str) == Some("event_msg")
                && payload
                    .and_then(|payload| payload.get("type"))
                    .and_then(Value::as_str)
                    == Some("token_count")
                && payload
                    .and_then(|payload| payload.get("info"))
                    .is_some_and(truthy)
            {
                calls += 1;
                if let Some(counts) = payload
                    .and_then(|payload| payload.get("info"))
                    .and_then(|info| info.get("total_token_usage"))
                    .and_then(Value::as_object)
                {
                    total = Some(counts.clone());
                }
            }
        }
        let Some(total) = total else {
            continue;
        };
        let sid = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        let label = model.as_deref().unwrap_or("None");
        by.entry(format!("Codex|{label}")).add(
            home,
            sid,
            model.as_deref(),
            Usage {
                calls,
                input: integer(total.get("input_tokens")),
                cached: integer(total.get("cached_input_tokens")),
                written: integer(total.get("cache_write_input_tokens")),
                output: integer(total.get("output_tokens")),
            },
            None,
        );
    }
}

fn claude_code(home: &Path, root: &Path, since: f64, by: &mut Groups) {
    let mut files = Vec::new();
    if let Ok(projects) = fs::read_dir(root) {
        for project in projects.flatten() {
            let Ok(kind) = project.file_type() else {
                continue;
            };
            if !kind.is_dir() {
                continue;
            }
            let Ok(entries) = fs::read_dir(project.path()) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|kind| kind.is_file())
                    && path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
                {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    let mut seen: HashSet<(Option<String>, Option<String>)> = HashSet::new();
    for path in files {
        if modified(&path).is_none_or(|time| time < since) {
            continue;
        }
        seen.clear();
        for event in json_lines(&path) {
            if event.get("type").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let Some(message) = event.get("message").and_then(Value::as_object) else {
                continue;
            };
            let Some(usage) = message.get("usage").and_then(Value::as_object) else {
                continue;
            };
            let key = (
                message.get("id").and_then(Value::as_str).map(str::to_owned),
                event
                    .get("requestId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            );
            if !seen.insert(key) {
                continue;
            }
            let read = integer(usage.get("cache_read_input_tokens"));
            let written = integer(usage.get("cache_creation_input_tokens"));
            let model = message.get("model").and_then(Value::as_str);
            let input = integer(usage.get("input_tokens")) + read + written;
            let sid = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default();
            let label = model.unwrap_or("None");
            by.entry(format!("Claude Code|{label}")).add(
                home,
                sid,
                model,
                Usage {
                    calls: 1,
                    input,
                    cached: read,
                    written,
                    output: integer(usage.get("output_tokens")),
                },
                None,
            );
        }
    }
}

/// One row per tool (or tool and model), largest input first. The same inputs produce the same
/// strings, including the order of equal rows.
pub fn report(by: &Groups, by_model: bool) -> Vec<String> {
    let mut groups = Groups::default();
    for (key, totals) in by.iter() {
        let (tool, model) = key.split_once('|').unwrap_or((key.as_str(), ""));
        let name = if by_model {
            format!("{tool} · {model}")
        } else {
            tool.to_owned()
        };
        groups.entry(name).merge(totals);
    }
    let width = groups
        .iter()
        .map(|(name, _)| name.chars().count())
        .chain(std::iter::once(8))
        .max()
        .unwrap_or(8);
    let mut rows = vec![format!(
        "{:width$}  sessions   calls     input  cached    output  est. cost at API prices",
        "",
        width = width
    )];
    let mut entries: Vec<_> = groups.iter().collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.1.input));
    for (name, totals) in entries {
        let cached = if totals.input == 0 {
            "-".to_owned()
        } else {
            format!("{:.0}%", 100.0 * totals.cached as f64 / totals.input as f64)
        };
        let cost = format!(
            "{}{}",
            money(totals.cost),
            if totals.unpriced == 0 {
                ""
            } else {
                " + unpriced"
            }
        );
        rows.push(format!(
            "{name:<width$}  {:>8}  {:>6}  {:>7.2}M  {:>6}  {:>7.3}M  {cost}",
            totals.sessions.len(),
            totals.calls,
            totals.input as f64 / 1e6,
            cached,
            totals.output as f64 / 1e6,
            width = width
        ));
    }
    rows
}

pub fn estimate(
    home: &Path,
    model: Option<&str>,
    input: i64,
    cached: i64,
    written: i64,
    output: i64,
) -> Option<f64> {
    let name = model.unwrap_or("");
    let base = base_model(name);
    let pricing = builtin_pricing(name)
        .or_else(|| builtin_pricing(&base))
        .or_else(|| cached_pricing(home, name))?;
    let plain = (input - cached - written).max(0) as f64;
    Some(
        plain * pricing[0]
            + cached as f64 * pricing[1]
            + written as f64 * pricing[2]
            + output as f64 * pricing[3],
    )
}

/// The model's own name without a gateway or provider prefix, as `agent.base_model` does it.
pub fn base_model(model: &str) -> String {
    let name = model.split('@').next().unwrap_or_default();
    let slug = name
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default();
    let low = slug.to_lowercase();
    if builtin_pricing(&low).is_some() {
        return low;
    }
    for family in [
        "claude-",
        "gemini-",
        "deepseek-",
        "kimi-",
        "qwen",
        "glm-",
        "minimax-",
        "grok-",
    ] {
        if let Some(index) = low.find(family) {
            return low[index..].to_owned();
        }
    }
    let mut best = "";
    for key in PRICING_NAMES.iter().copied() {
        if low.ends_with(&format!("-{key}")) && key.len() > best.len() {
            best = key;
        }
    }
    if best.is_empty() {
        slug.to_owned()
    } else {
        best.to_owned()
    }
}

fn cached_pricing(home: &Path, model: &str) -> Option<[f64; 4]> {
    let data: Value = serde_json::from_slice(&fs::read(home.join("models.json")).ok()?).ok()?;
    let models = data.get("models")?.as_object()?;
    let base = base_model(model);
    let lower = base.to_lowercase();
    for key in [model, base.as_str(), lower.as_str()] {
        let Some(pricing) = models
            .get(key)
            .and_then(|entry| entry.get("pricing"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let Some(input) = pricing.get("input").and_then(Value::as_f64) else {
            continue;
        };
        let Some(output) = pricing.get("output").and_then(Value::as_f64) else {
            continue;
        };
        let cached = pricing
            .get("cached_input")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let written = pricing
            .get("cache_write")
            .and_then(Value::as_f64)
            .unwrap_or(input);
        return Some([input, cached, written, output]);
    }
    None
}

fn builtin_pricing(name: &str) -> Option<[f64; 4]> {
    let (input, cached, written, output) = match name {
        "gpt-6.2-astra" => (8.0, 0.40, 10.0, 40.0),
        "gpt-6.2-sol" => (2.0, 0.10, 2.50, 10.0),
        "gpt-6.1-sol" => (2.0, 0.10, 2.50, 10.0),
        "gpt-6.1-terra" => (1.0, 0.05, 1.25, 5.0),
        "gpt-6-astra" => (10.0, 1.0, 12.50, 50.0),
        "gpt-6-sol" => (2.0, 0.20, 2.50, 10.0),
        "gpt-6-luna" => (0.10, 0.01, 0.125, 0.50),
        "gpt-5.6-sol" => (4.0, 0.40, 5.0, 20.0),
        "gpt-5.6-terra" => (2.0, 0.20, 2.50, 12.0),
        "gpt-5.6-luna" => (0.20, 0.02, 0.25, 1.20),
        "claude-fable-5-2" => (8.0, 0.20, 10.0, 40.0),
        "claude-fable-5-1" => (10.0, 0.25, 12.50, 50.0),
        "claude-fable-5" => (10.0, 1.0, 12.50, 50.0),
        "claude-opus-5-5" => (4.0, 0.20, 5.0, 20.0),
        "claude-opus-5" => (5.0, 0.50, 6.25, 25.0),
        "claude-opus-4-8" => (5.0, 0.50, 6.25, 25.0),
        "claude-opus-4-7" => (5.0, 0.50, 6.25, 25.0),
        "claude-opus-4-6" => (5.0, 0.50, 6.25, 25.0),
        "claude-sonnet-4-6" => (3.0, 0.30, 3.75, 15.0),
        "claude-sonnet-5-5" => (2.0, 0.20, 2.50, 10.0),
        "claude-sonnet-5" => (2.0, 0.20, 2.50, 10.0),
        "claude-haiku-5-5" => (0.10, 0.01, 0.125, 0.50),
        "claude-haiku-4-5" => (1.0, 0.10, 1.25, 5.0),
        "claude-sonnet-4-5" => (3.0, 0.30, 3.75, 15.0),
        "claude-opus-4-5" => (5.0, 0.50, 6.25, 25.0),
        "gemini-4-neon" => (3.0, 0.15, 3.0, 15.0),
        "gemini-4-hydrogen" => (1.50, 0.075, 1.50, 7.50),
        "gemini-4-carbon" => (2.0, 0.10, 2.0, 10.0),
        "gemini-4-argon" => (2.0, 0.10, 2.0, 10.0),
        "gemini-2.5-pro" => (1.25, 0.125, 1.25, 10.0),
        "gemini-2.5-flash" => (0.30, 0.03, 0.30, 2.50),
        "gemini-2.5-flash-lite" => (0.10, 0.01, 0.10, 0.40),
        "deepseek-v4-pro" => (0.66, 0.022, 0.66, 1.98),
        "deepseek-v4.1-flash" => (0.15, 0.003, 0.15, 0.60),
        "deepseek-v4-flash" => (0.15, 0.003, 0.15, 0.60),
        "deepseek-chat" => (0.28, 0.028, 0.28, 0.42),
        "deepseek-reasoner" => (0.28, 0.028, 0.28, 0.42),
        "kimi-k3.1-pro" => (2.0, 0.20, 2.0, 10.0),
        "kimi-k3" => (2.0, 0.20, 3.0, 10.0),
        "kimi-k2.7-code" => (0.60, 0.10, 0.60, 3.50),
        "kimi-k2.6" => (0.60, 0.10, 0.60, 3.0),
        "qwen3.8-max" => (2.0, 0.25, 2.50, 6.0),
        "qwen3.8-flash" => (0.15, 0.016, 0.20, 0.47),
        "glm-5.3" => (1.40, 0.26, 1.40, 4.40),
        "glm-5" => (1.0, 0.20, 1.0, 3.20),
        "glm-4.7" => (0.60, 0.11, 0.60, 2.20),
        "minimax-m3" => (0.30, 0.06, 0.30, 1.20),
        "minimax-m3.1-flash" => (0.15, 0.015, 0.15, 0.60),
        "mistral-large-4" => (0.70, 0.07, 0.70, 2.10),
        "gpt-oss-120b" => (0.15, 0.075, 0.15, 0.60),
        "grok-4.7" => (2.0, 0.50, 2.0, 6.0),
        "grok-4" => (3.0, 0.75, 3.0, 15.0),
        _ => return None,
    };
    Some([input / 1e6, cached / 1e6, written / 1e6, output / 1e6])
}

const PRICING_NAMES: &[&str] = &[
    "gpt-6.2-astra",
    "gpt-6.2-sol",
    "gpt-6.1-sol",
    "gpt-6.1-terra",
    "gpt-6-astra",
    "gpt-6-sol",
    "gpt-6-luna",
    "gpt-5.6-sol",
    "gpt-5.6-terra",
    "gpt-5.6-luna",
    "claude-fable-5-2",
    "claude-fable-5-1",
    "claude-fable-5",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-opus-4-8",
    "claude-opus-4-7",
    "claude-opus-4-6",
    "claude-sonnet-4-6",
    "claude-sonnet-5-5",
    "claude-sonnet-5",
    "claude-haiku-5-5",
    "claude-haiku-4-5",
    "claude-sonnet-4-5",
    "claude-opus-4-5",
    "gemini-4-neon",
    "gemini-4-hydrogen",
    "gemini-4-carbon",
    "gemini-4-argon",
    "gemini-2.5-pro",
    "gemini-2.5-flash",
    "gemini-2.5-flash-lite",
    "deepseek-v4-pro",
    "deepseek-v4.1-flash",
    "deepseek-v4-flash",
    "deepseek-chat",
    "deepseek-reasoner",
    "kimi-k3.1-pro",
    "kimi-k3",
    "kimi-k2.7-code",
    "kimi-k2.6",
    "qwen3.8-max",
    "qwen3.8-flash",
    "glm-5.3",
    "glm-5",
    "glm-4.7",
    "minimax-m3",
    "minimax-m3.1-flash",
    "mistral-large-4",
    "gpt-oss-120b",
    "grok-4.7",
    "grok-4",
];

fn json_lines(path: &Path) -> Vec<Value> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>, matches: &dyn Fn(&Path) -> bool) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            collect_files(&entry.path(), out, matches);
        } else if kind.is_file() && matches(&entry.path()) {
            out.push(entry.path());
        }
    }
}

fn modified(path: &Path) -> Option<f64> {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs_f64())
}

fn integer(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value as i64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.parse().unwrap_or(0),
        _ => 0,
    }
}

fn number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(0.0),
        Value::String(text) => text.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn money(value: f64) -> String {
    let text = format!("{value:.2}");
    let (whole, fraction) = text.split_once('.').unwrap_or((text.as_str(), "00"));
    let negative = whole.starts_with('-');
    let digits = whole.trim_start_matches('-');
    let mut grouped = String::new();
    for (index, character) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(character);
    }
    let grouped: String = grouped.chars().rev().collect();
    format!("${}{grouped}.{fraction}", if negative { "-" } else { "" })
}

fn number_text(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e16 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    fn put(path: &Path, value: &Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn old(path: &Path, seconds: u64) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }

    #[test]
    fn estimates_use_the_builtin_table_and_models_json() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(
            estimate(home.path(), Some("gw-gpt-6-astra"), 1_000_000, 0, 0, 0),
            Some(10.0)
        );
        assert_eq!(base_model("gw-gpt-6-astra"), "gpt-6-astra");
        assert_eq!(
            base_model("deepseek/deepseek-reasoner"),
            "deepseek-reasoner"
        );
        put(
            &home.path().join("models.json"),
            &serde_json::json!({"models": {"acme-coder-9": {"pricing": {
                "input": 0.000002, "cached_input": 0.0000002,
                "cache_write": 0.0000025, "output": 0.000008,
            }}}}),
        );
        assert_eq!(
            estimate(
                home.path(),
                Some("acme-coder-9"),
                1_000_000,
                0,
                0,
                1_000_000
            ),
            Some(10.0)
        );
        assert_eq!(
            estimate(home.path(), Some("unknown-model"), 10, 0, 0, 0),
            None
        );
    }

    #[test]
    fn collectors_read_the_three_log_formats_and_repeat_exactly() {
        let home = tempfile::tempdir().unwrap();
        let session = home.path().join("sessions").join("s1");
        fs::create_dir_all(session.join(".state")).unwrap();
        put(
            &session.join("session.json"),
            &serde_json::json!({"id": "s1", "cwd": "/work", "interactive": true}),
        );
        put(
            &session.join("config.json"),
            &serde_json::json!({"model": "gpt-6-astra"}),
        );
        put(
            &session.join(".state/meta.json"),
            &serde_json::json!({"turn": 1, "model_calls": 2, "input_tokens": 1_000_000,
                "cost_known": false}),
        );
        let codex = home.path().join("codex");
        let rollout = codex.join("2026/rollout-abc.jsonl");
        fs::create_dir_all(rollout.parent().unwrap()).unwrap();
        fs::write(
            &rollout,
            concat!(
                "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-astra\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":",
                "{\"input_tokens\":1000000,\"output_tokens\":0}}}}\n"
            ),
        )
        .unwrap();
        let claude = home.path().join("claude").join("project");
        let log = claude.join("one.jsonl");
        fs::create_dir_all(&claude).unwrap();
        fs::write(
            &log,
            concat!(
                "{\"type\":\"assistant\",\"requestId\":\"r1\",\"message\":{\"id\":\"m1\",",
                "\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":250000,",
                "\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":0}}}\n",
                "{\"type\":\"assistant\",\"requestId\":\"r1\",\"message\":{\"id\":\"m1\",",
                "\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":250000,",
                "\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":0}}}\n"
            ),
        )
        .unwrap();

        let by = collect_since(
            home.path(),
            0.0,
            Some(&codex),
            Some(&home.path().join("claude")),
        )
        .unwrap();
        let first = report(&by, false);
        assert!(
            first
                .iter()
                .any(|row| row.starts_with("Freehand") && row.ends_with("$10.00"))
        );
        assert!(
            first
                .iter()
                .any(|row| row.starts_with("Codex") && row.ends_with("$10.00"))
        );
        assert!(
            first
                .iter()
                .any(|row| row.starts_with("Claude Code") && row.ends_with("$1.00"))
        );
        assert_eq!(
            first,
            report(
                &collect_since(
                    home.path(),
                    0.0,
                    Some(&codex),
                    Some(&home.path().join("claude"))
                )
                .unwrap(),
                false
            )
        );
        let by_model = report(&by, true);
        assert!(
            by_model
                .iter()
                .any(|row| row.contains("Freehand · gpt-6-astra"))
        );
    }

    #[test]
    fn report_keeps_equal_rows_in_a_stable_order() {
        let mut by = Groups::default();
        by.push(
            "A|x",
            Totals {
                input: 10,
                ..Totals::default()
            },
        );
        by.push(
            "B|y",
            Totals {
                input: 10,
                ..Totals::default()
            },
        );
        assert_eq!(report(&by, false)[1].split_whitespace().next(), Some("A"));
        assert_eq!(report(&by, false)[2].split_whitespace().next(), Some("B"));
    }

    #[test]
    fn old_logs_are_ignored() {
        let home = tempfile::tempdir().unwrap();
        let codex = home.path().join("codex");
        let rollout = codex.join("rollout-old.jsonl");
        fs::create_dir_all(&codex).unwrap();
        fs::write(&rollout, "").unwrap();
        old(&rollout, 1);
        let by = collect_since(home.path(), 10.0, Some(&codex), None).unwrap();
        assert!(by.is_empty());
    }
}
