//! A session's history from its journal: the replay `export.timeline` builds and the Markdown
//! `session.export_markdown` writes.
//!
//! The journal records everything that happened, including what the model later removed from its
//! own context, so a history differs from the transcript. Stored events stay opaque maps because
//! their shape varies by kind; timeline entries are typed because the display consumers share that
//! contract. `timeline` applies rewinds (a rewind takes back everything from the message it went
//! back before); `export_markdown` deliberately does not, as Python's export writes the whole
//! journal.
//!
//! Journals written before 0.1 cut a tool call's arguments at 3000 characters of Python's
//! `json.dumps` (non-ASCII escaped) and a reply at 4000 characters. A truncated call is restored
//! from `transcript.json` while its arguments are still there; without them its first string value
//! is read as far as it goes and marked `_partial`. A truncated reply is restored from the
//! transcript's assistant text and marked `partial` when it cannot be.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::{Map, Value};

use super::sessions;

/// Before 0.1 the journal kept this many characters of a reply.
pub const OLD_TEXT_CUT: usize = 4000;
/// The default cap `export_markdown` puts on one command's output.
pub const MARKDOWN_OUTPUT_LINES: usize = 60;

/// A journal event as stored: fields vary by kind, so callers read the keys they know.
pub type Event = Map<String, Value>;

/// The journal's lines, parsed as they are read; malformed lines are skipped. A missing journal
/// yields nothing.
pub struct Journal {
    lines: io::Lines<Box<dyn BufRead>>,
}

impl Iterator for Journal {
    type Item = Event;

    fn next(&mut self) -> Option<Self::Item> {
        for line in self.lines.by_ref() {
            let Ok(line) = line else { continue };
            if let Ok(Value::Object(event)) = serde_json::from_str::<Value>(&line) {
                return Some(event);
            }
        }
        None
    }
}

/// Stream `log/journal.jsonl` from `dir`. The file is read line by line, not loaded whole.
pub fn journal(dir: &Path) -> Journal {
    let reader: Box<dyn BufRead> = match fs::File::open(dir.join("log").join("journal.jsonl")) {
        Ok(file) => Box::new(BufReader::new(file)),
        Err(_) => Box::new(io::empty()),
    };
    Journal {
        lines: reader.lines(),
    }
}

/// Open the append-only user history while the caller owns the session lock.
pub struct JournalWriter(fs::File);

impl JournalWriter {
    pub fn open(dir: &Path) -> io::Result<Self> {
        let log = dir.join("log");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&log)?;
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(log.join("journal.jsonl"))
            .map(Self)
    }

    pub fn record(&mut self, mut event: Value) -> io::Result<()> {
        event["ts"] = Value::from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs_f64(),
        );
        let mut line = serde_json::to_vec(&event)?;
        line.push(b'\n');
        self.0.write_all(&line)
    }
}

/// A tool call's arguments in the order the journal stored them.
///
/// The order matters: a legacy journal's 3000-character cut has to match the same prefix of
/// Python's `json.dumps`, and that dump keeps a dict's insertion order. Nested objects are held as
/// `serde_json::Value`, whose maps are ordered by key; a nested object in a cut argument's first
/// string value is far past the old cut in practice.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Args(Vec<(String, Value)>);

impl Args {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0.iter().map(|(key, value)| (key.as_str(), value))
    }

    /// Python's `json.dumps(args)`: ASCII-escaped strings, `", "` between items and `": "` after
    /// an object key, keys in the order stored.
    pub fn to_json_string(&self) -> String {
        let mut out = String::from("{");
        for (index, (key, value)) in self.0.iter().enumerate() {
            if index > 0 {
                out.push_str(", ");
            }
            push_json_string(key, &mut out);
            out.push_str(": ");
            push_json(value, &mut out);
        }
        out.push('}');
        out
    }
}

impl<'de> Deserialize<'de> for Args {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ObjectVisitor;

        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = Args;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut args = Args::default();
                while let Some((key, value)) = map.next_entry::<String, Value>()? {
                    // Python's json.loads keeps the first position and the last value.
                    match args.0.iter_mut().find(|(name, _)| *name == key) {
                        Some((_, old)) => *old = value,
                        None => args.0.push((key, value)),
                    }
                }
                Ok(args)
            }
        }

        deserializer.deserialize_map(ObjectVisitor)
    }
}

fn push_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => push_json_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                push_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                push_json_string(key, out);
                out.push_str(": ");
                push_json(item, out);
            }
            out.push('}');
        }
    }
}

fn push_json_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 || (ch as u32) > 0x7e => {
                push_escaped(ch, out);
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}

fn push_escaped(ch: char, out: &mut String) {
    let code = ch as u32;
    if code <= 0xffff {
        out.push_str(&format!("\\u{code:04x}"));
        return;
    }
    let code = code - 0x10000;
    let high = 0xd800 + (code >> 10);
    let low = 0xdc00 + (code & 0x3ff);
    out.push_str(&format!("\\u{high:04x}\\u{low:04x}"));
}

struct KnownCalls {
    /// Assistant texts longer than `OLD_TEXT_CUT`, keyed by their first `OLD_TEXT_CUT` characters.
    texts: HashMap<String, String>,
    /// Tool arguments still in the transcript, keyed by Python's dump cut like the old journal.
    args: HashMap<String, Args>,
}

/// Tool calls and replies still in `transcript.json`, keyed the way the old journal cut them, so
/// "a truncated `_args`" can be replaced by the whole argument object.
fn known_calls(dir: &Path) -> KnownCalls {
    let mut known = KnownCalls {
        texts: HashMap::new(),
        args: HashMap::new(),
    };
    let Ok(bytes) = fs::read(dir.join("transcript.json")) else {
        return known;
    };
    let Ok(data) = serde_json::from_slice::<Value>(&bytes) else {
        return known;
    };
    let items = match &data {
        Value::Object(map) => map.get("items"),
        other => Some(other),
    };
    let Some(items) = items.and_then(Value::as_array) else {
        return known;
    };
    for item in items {
        let Some(item) = item.as_object() else {
            continue;
        };
        if item.get("role").and_then(Value::as_str) == Some("assistant")
            && let Some(content) = item.get("content").and_then(Value::as_array)
        {
            let text: String = content
                .iter()
                .filter_map(Value::as_object)
                .map(|part| text_or_empty(part.get("text")))
                .collect();
            if text.chars().count() > OLD_TEXT_CUT {
                let prefix: String = text.chars().take(OLD_TEXT_CUT).collect();
                known.texts.insert(format!("text:{prefix}"), text);
            }
        }
        let Some(raw) = item.get("arguments").and_then(Value::as_str) else {
            continue;
        };
        if let Ok(args) = serde_json::from_str::<Args>(raw) {
            let dump: String = args.to_json_string().chars().take(3000).collect();
            known.args.insert(dump, args);
        }
    }
    known
}

/// A tool call's arguments from the journal. Before 0.1 the journal kept only the first 3000
/// characters of their JSON; such a call is found whole in the transcript when it is still there,
/// otherwise its first string value is read as far as it goes.
fn parse_args(raw: &str, known: Option<&HashMap<String, Args>>) -> Args {
    let text = if raw.is_empty() { "{}" } else { raw };
    if let Ok(args) = serde_json::from_str::<Args>(text) {
        return args;
    }
    // Valid JSON that is not an object is no arguments at all, not a truncated record.
    if serde_json::from_str::<Value>(text).is_ok() {
        return Args::default();
    }
    if let Some(args) = known.and_then(|known| known.get(raw)) {
        return args.clone();
    }
    if let Some((key, body)) = partial_prefix(raw) {
        for cut in 0..8 {
            let head = drop_last_chars(body, cut);
            let quoted = format!("\"{head}\"");
            if let Ok(value) = serde_json::from_str::<String>(&quoted) {
                let mut args = Args::default();
                args.0.push((key.to_owned(), Value::String(value)));
                args.0.push(("_partial".to_owned(), Value::Bool(true)));
                return args;
            }
        }
    }
    let mut args = Args::default();
    args.0
        .push(("_truncated".to_owned(), Value::String(raw.to_owned())));
    args
}

/// The `{"key": "` prefix Python's partial-argument recovery matches, split at the string body.
fn partial_prefix(raw: &str) -> Option<(&str, &str)> {
    let rest = raw.strip_prefix("{\"")?;
    let end = rest.find('"')?;
    let key = &rest[..end];
    if key.is_empty() || !key.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
        return None;
    }
    let body = rest[end + 1..].strip_prefix(": \"")?;
    Some((key, body))
}

/// `body` without its last `count` characters, as Python's slice does with a negative stop.
fn drop_last_chars(body: &str, count: usize) -> &str {
    if count == 0 {
        return body;
    }
    let end = body
        .char_indices()
        .rev()
        .nth(count - 1)
        .map_or(0, |(index, _)| index);
    &body[..end]
}

/// A message as the person wrote it: without the project context Freehand put before the first
/// one. A `</context>` inside a pasted text stays, as the cut is only taken at the start.
pub fn user_text(text: &str) -> String {
    let mut text = text;
    if let Some(rest) = text.strip_prefix("<context>") {
        text = rest.split_once("</context>").map_or("", |(_, rest)| rest);
    }
    text.trim().to_owned()
}

/// One entry of the replay.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    User {
        text: String,
        queued: bool,
        images: i64,
        ts: Option<f64>,
    },
    /// The model's own context, shown as shared output rather than as a message from the person.
    Shared {
        text: String,
    },
    Assistant {
        text: String,
        partial: bool,
        ts: Option<f64>,
    },
    Reasoning {
        text: String,
        ts: Option<f64>,
    },
    /// Any tool call but `finish`; `result` is the journal event of its output, when one arrived.
    Tool(Tool),
    Finish {
        summary: String,
        partial: bool,
        ts: Option<f64>,
    },
    Edit(Edit),
    Compaction {
        failed: bool,
        tokens_before: Option<i64>,
        estimated_tokens_after: Option<i64>,
        error: Option<Value>,
        archive: Option<Value>,
    },
    Interrupt {
        ts: Option<f64>,
    },
    Changes {
        files: Vec<Value>,
        commit: Option<Value>,
        to: Option<Value>,
    },
    Refusal {
        details: Option<Value>,
    },
    TurnEnd {
        status: Option<String>,
        summary: Option<String>,
        ts: Option<f64>,
    },
    Step {
        model: Option<String>,
        input_tokens: Option<i64>,
        cached_tokens: Option<i64>,
        output_tokens: Option<i64>,
    },
}

/// A tool call in the replay: the name as the journal wrote it, its arguments, and the result
/// event paired by tool name in journal order.
#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub tool: String,
    pub args: Args,
    pub result: Option<Event>,
    /// Whether the turn was interrupted while the call had no result; `None` while one may still
    /// arrive and after a result.
    pub stopped: Option<bool>,
}

/// A context edit in the replay. `before`/`after` are item counts as stored, not token counts.
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub you: bool,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub tokens_before: Option<i64>,
    pub tokens_after_est: Option<i64>,
    pub images_before: i64,
    pub images_after: i64,
    pub viewed: Option<Value>,
}

impl Entry {
    /// The kind name Python's timeline entries use; a tool entry carries its tool name.
    pub fn kind(&self) -> &str {
        match self {
            Entry::User { .. } => "user",
            Entry::Shared { .. } => "shared",
            Entry::Assistant { .. } => "assistant",
            Entry::Reasoning { .. } => "reasoning",
            Entry::Tool(tool) => &tool.tool,
            Entry::Finish { .. } => "finish",
            Entry::Edit(_) => "edit",
            Entry::Compaction { failed: false, .. } => "compaction",
            Entry::Compaction { failed: true, .. } => "compaction_failed",
            Entry::Interrupt { .. } => "interrupt",
            Entry::Changes { .. } => "changes",
            Entry::Refusal { .. } => "refusal",
            Entry::TurnEnd { .. } => "turn_end",
            Entry::Step { .. } => "step",
        }
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

/// Python's `str(value)` for the scalar shapes a journal holds; missing values take `missing`.
fn text_of(value: Option<&Value>, missing: &str) -> String {
    match value {
        None => missing.to_owned(),
        Some(Value::Null) => "None".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => if *flag { "True" } else { "False" }.to_owned(),
        Some(Value::Number(number)) => number.to_string(),
        Some(other) => other.to_string(),
    }
}

/// `str(value or "")`: a falsy value reads as empty, not as Python's repr.
fn text_or_empty(value: Option<&Value>) -> String {
    if truthy(value) {
        text_of(value, "")
    } else {
        String::new()
    }
}

/// `int(value or 0)` for the numbers a journal holds.
fn int_of(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Bool(flag)) => i64::from(*flag),
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|number| number as i64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn int_option(value: Option<&Value>) -> Option<i64> {
    match value {
        None | Some(Value::Null) => None,
        value => Some(int_of(value)),
    }
}

fn number_of(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        _ => 0.0,
    }
}

fn ts_of(event: &Event) -> Option<f64> {
    event.get("ts").and_then(Value::as_f64)
}

fn name_of(event: &Event, key: &str) -> Option<String> {
    event.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// The replay: journal entries in order, with tool results paired to their calls and rewinds
/// applied. A rewind takes back every entry from the non-queued user message it went back before,
/// so a message sent mid-turn stays with the turn that was running.
pub fn timeline(dir: &Path) -> Vec<Entry> {
    let known = known_calls(dir);
    let mut out: Vec<Entry> = Vec::new();
    let mut pending: Option<Tool> = None;
    for event in journal(dir) {
        let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
        if matches!(kind, "user" | "interrupt" | "assistant" | "rewind")
            && let Some(mut tool) = pending.take()
        {
            tool.stopped = Some(kind == "interrupt");
            out.push(Entry::Tool(tool));
        }
        match kind {
            "user" => {
                let text = text_of(event.get("text"), "");
                if truthy(event.get("context_only")) {
                    out.push(Entry::Shared { text });
                } else {
                    out.push(Entry::User {
                        text: user_text(&text),
                        queued: truthy(event.get("queued")),
                        images: int_of(event.get("images")),
                        ts: ts_of(&event),
                    });
                }
            }
            "assistant" => {
                let text = text_of(event.get("text"), "");
                let whole = if text.chars().count() == OLD_TEXT_CUT {
                    known.texts.get(&format!("text:{text}")).cloned()
                } else {
                    None
                };
                out.push(Entry::Assistant {
                    partial: text.chars().count() == OLD_TEXT_CUT && whole.is_none(),
                    text: whole.unwrap_or(text),
                    ts: ts_of(&event),
                });
            }
            "tool_call" => {
                if let Some(tool) = pending.take() {
                    out.push(Entry::Tool(tool));
                }
                let tool = name_of(&event, "tool").unwrap_or_else(|| "None".to_owned());
                let args = parse_args(&text_or_empty(event.get("args")), Some(&known.args));
                if tool == "finish" {
                    out.push(Entry::Finish {
                        summary: text_of(args.get("summary"), ""),
                        partial: truthy(args.get("_partial")),
                        ts: ts_of(&event),
                    });
                } else {
                    pending = Some(Tool {
                        tool,
                        args,
                        result: None,
                        stopped: None,
                    });
                }
            }
            "tool_result" => {
                let Some(mut tool) = pending.take() else {
                    continue;
                };
                if event.get("tool").and_then(Value::as_str) == Some(tool.tool.as_str()) {
                    tool.result = Some(event);
                    out.push(Entry::Tool(tool));
                } else {
                    // Not this call's result: keep waiting for the one that is.
                    pending = Some(tool);
                }
            }
            "transcript_edit" => out.push(Entry::Edit(Edit {
                you: event.get("when").and_then(Value::as_str) == Some("between turns"),
                before: event.get("items_before").cloned(),
                after: event.get("items_after").cloned(),
                tokens_before: int_option(event.get("tokens_before")),
                tokens_after_est: int_option(event.get("tokens_after_est")),
                images_before: int_of(event.get("images_before")),
                images_after: int_of(event.get("images_after")),
                viewed: event.get("viewed").cloned(),
            })),
            "compaction" | "compaction_failed" => out.push(Entry::Compaction {
                failed: kind == "compaction_failed",
                tokens_before: int_option(event.get("tokens_before")),
                estimated_tokens_after: int_option(event.get("estimated_tokens_after")),
                error: event.get("error").cloned(),
                archive: event.get("archive").cloned(),
            }),
            "interrupt" => out.push(Entry::Interrupt { ts: ts_of(&event) }),
            "reasoning" => out.push(Entry::Reasoning {
                text: text_of(event.get("text"), ""),
                ts: ts_of(&event),
            }),
            "changes" => out.push(Entry::Changes {
                files: event
                    .get("files")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                commit: event.get("commit").cloned(),
                to: event.get("to").cloned(),
            }),
            "rewind" => {
                let users: Vec<usize> = out
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| matches!(entry, Entry::User { queued: false, .. }))
                    .map(|(index, _)| index)
                    .collect();
                let n = usize::try_from(int_of(event.get("users"))).unwrap_or(0);
                let cut = users.get(n).copied().unwrap_or(out.len());
                out.truncate(cut);
            }
            "refusal" => out.push(Entry::Refusal {
                details: event.get("details").cloned(),
            }),
            "turn_end" => out.push(Entry::TurnEnd {
                status: name_of(&event, "status"),
                summary: name_of(&event, "summary"),
                ts: ts_of(&event),
            }),
            "model_call" => out.push(Entry::Step {
                model: name_of(&event, "model"),
                input_tokens: int_option(event.get("input_tokens")),
                cached_tokens: int_option(event.get("cached_tokens")),
                output_tokens: int_option(event.get("output_tokens")),
            }),
            _ => {}
        }
    }
    if let Some(tool) = pending {
        out.push(Entry::Tool(tool));
    }
    out
}

/// The whole session as Markdown, from its journal: every message, command, output, patch and
/// context edit, including what the model later removed from its own context. Rewinds are part of
/// the history too, so the document keeps what they took back.
pub fn export_markdown(dir: &Path) -> sessions::Result<String> {
    export_markdown_with_limit(dir, MARKDOWN_OUTPUT_LINES)
}

/// `export_markdown` with a different cap on the lines one command's output may take.
pub fn export_markdown_with_limit(dir: &Path, max_output_lines: usize) -> sessions::Result<String> {
    let session = sessions::load(dir)?;
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let title = if session.title.is_empty() {
        name.clone()
    } else {
        session.title.clone()
    };
    let config = read_object(&dir.join("config.json"));
    let provider = config
        .as_ref()
        .and_then(|config| config.get("provider"))
        .map_or_else(
            || "openai-responses".to_owned(),
            |value| text_of(Some(value), "None"),
        );
    let model = config
        .as_ref()
        .and_then(|config| config.get("model"))
        .map_or_else(|| "None".to_owned(), |value| text_of(Some(value), "None"));
    let cwd = session.meta.cwd.as_deref().unwrap_or("None");
    let created = session.meta.created.as_deref().unwrap_or("None");
    let fence = "````";
    let mut open_console = false;

    let mut out = vec![
        format!("# {title}"),
        String::new(),
        format!("Freehand session `{name}` · {cwd} · {provider} {model} · started {created}"),
        String::new(),
    ];
    let known = known_calls(dir);
    for event in journal(dir) {
        let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
        if open_console
            && matches!(
                kind,
                "user" | "assistant" | "tool_call" | "transcript_edit" | "interrupt"
            )
        {
            out.extend([fence.to_owned(), String::new()]);
            open_console = false;
        }
        match kind {
            "user" => {
                let text = text_of(event.get("text"), "");
                if truthy(event.get("context_only")) {
                    out.extend([
                        "## You (shared)".to_owned(),
                        String::new(),
                        format!("{fence}text"),
                        text,
                        fence.to_owned(),
                        String::new(),
                    ]);
                } else {
                    let queued = if truthy(event.get("queued")) {
                        " (queued while the model worked)"
                    } else {
                        ""
                    };
                    out.extend([
                        format!("## You{queued}"),
                        String::new(),
                        user_text(&text),
                        String::new(),
                    ]);
                }
            }
            "assistant" if truthy(event.get("text")) => out.extend([
                "## Model".to_owned(),
                String::new(),
                text_of(event.get("text"), ""),
                String::new(),
            ]),
            "tool_call" => {
                let args = parse_args(&text_or_empty(event.get("args")), Some(&known.args));
                match event.get("tool").and_then(Value::as_str) {
                    Some("bash") => {
                        out.push(format!("{fence}console"));
                        out.push(format!("$ {}", text_of(args.get("command"), "")));
                        open_console = true;
                    }
                    Some("apply_patch") => {
                        out.extend([
                            format!("{fence}diff"),
                            text_of(args.get("patch"), "").trim().to_owned(),
                            fence.to_owned(),
                            String::new(),
                        ]);
                    }
                    Some("finish") => {
                        out.extend([
                            format!("**Finished:** {}", text_of(args.get("summary"), "")),
                            String::new(),
                        ]);
                    }
                    _ => out.extend([
                        format!(
                            "`{}` {}",
                            text_of(event.get("tool"), "None"),
                            args.to_json_string()
                        ),
                        String::new(),
                    ]),
                }
            }
            "tool_result" if event.get("tool").and_then(Value::as_str) == Some("bash") => {
                if !open_console {
                    out.push(format!("{fence}console"));
                }
                let text = event
                    .get("output")
                    .and_then(Value::as_str)
                    .and_then(|path| fs::read(path).ok())
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .unwrap_or_default();
                let text = text
                    .split_once('\n')
                    .map_or(text.as_str(), |(_, rest)| rest);
                let mut body: Vec<String> = text
                    .trim_end_matches('\n')
                    .lines()
                    .map(str::to_owned)
                    .collect();
                if body.len() > max_output_lines {
                    let half = max_output_lines / 2;
                    let dropped = body.len() - max_output_lines;
                    // Python's `body[-0:]` is the whole list, so a cap below two keeps everything
                    // after the truncation marker.
                    let tail = if half == 0 {
                        body.clone()
                    } else {
                        body.split_off(body.len() - half)
                    };
                    body.truncate(half);
                    body.push(format!("… {dropped} lines …"));
                    body.extend(tail);
                }
                let status = if truthy(event.get("killed")) {
                    "killed (timeout)".to_owned()
                } else {
                    format!("exit {}", text_of(event.get("exit_code"), "None"))
                };
                let duration = text_of(event.get("duration_s"), "None");
                out.extend(body);
                out.extend([
                    format!("[{status}, {duration}s]"),
                    fence.to_owned(),
                    String::new(),
                ]);
                open_console = false;
            }
            "transcript_edit" => match event.get("viewed") {
                Some(Value::Array(viewed)) if !viewed.is_empty() => out.extend([
                    format!("> ◉ The model viewed {}", viewed_note(viewed)),
                    String::new(),
                ]),
                _ => {
                    let who = if event.get("when").and_then(Value::as_str) == Some("between turns")
                    {
                        "You edited"
                    } else {
                        "The model edited"
                    };
                    out.extend([
                        format!("> ↺ {who} the context: {}", edit_note(&event)),
                        String::new(),
                    ]);
                }
            },
            "interrupt" => out.extend(["> ⏹ interrupted".to_owned(), String::new()]),
            _ => {}
        }
    }
    if open_console {
        out.extend([fence.to_owned(), String::new()]);
    }

    let meta = &session.state;
    if !meta.is_empty() {
        let input = int_of(meta.get("input_tokens"));
        let cached = if input != 0 {
            100.0 * int_of(meta.get("cached_tokens")) as f64 / input as f64
        } else {
            0.0
        };
        let cost_known = meta
            .get("cost_known")
            .is_none_or(|value| truthy(Some(value)));
        let cost = if cost_known {
            format!("${:.2} at API prices", number_of(meta.get("cost_usd")))
        } else {
            "cost unknown".to_owned()
        };
        out.extend([
            "---".to_owned(),
            String::new(),
            format!(
                "{} model calls · {} tool calls · input {} tokens ({cached:.0}% cached) · output {} · {cost}",
                text_of(meta.get("model_calls"), "0"),
                text_of(meta.get("tool_calls"), "0"),
                thousands(input),
                thousands(int_of(meta.get("output_tokens"))),
            ),
            String::new(),
        ]);
    }
    Ok(out.join("\n"))
}

fn read_object(path: &Path) -> Option<Map<String, Value>> {
    let bytes = fs::read(path).ok()?;
    match serde_json::from_slice::<Value>(&bytes).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn thousands(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    if number < 0 { format!("-{out}") } else { out }
}

/// `ui.kfmt`: 48_200 reads "48.2K".
fn kfmt(number: f64) -> String {
    if number >= 1e6 {
        format!("{:.1}M", number / 1e6)
    } else if number >= 1e3 {
        format!("{:.1}K", number / 1e3)
    } else {
        format!("{}", number as i64)
    }
}

/// `ui.edit_note`: what a context edit did, in tokens, or in items before usage is known.
fn edit_note(event: &Event) -> String {
    let before_tokens = int_of(event.get("tokens_before"));
    let after_tokens = event.get("tokens_after_est").and_then(Value::as_f64);
    let mut note = match after_tokens {
        Some(after) if before_tokens != 0 => format!(
            "{} → ≈{} tokens ({:+.0}%)",
            kfmt(before_tokens as f64),
            kfmt(after),
            100.0 * (after - before_tokens as f64) / before_tokens as f64
        ),
        _ => format!(
            "{} → {} items",
            text_of(event.get("items_before"), "None"),
            text_of(event.get("items_after"), "None")
        ),
    };
    let images = int_of(event.get("images_after")) - int_of(event.get("images_before"));
    if images != 0 {
        note.push_str(&format!(
            " · {images:+} image{}",
            if images.unsigned_abs() == 1 { "" } else { "s" }
        ));
    }
    note
}

/// `ui.viewed_note`: "2 images · 1400×954, 12 KB".
fn viewed_note(viewed: &[Value]) -> String {
    let sizes: Vec<String> = viewed
        .iter()
        .map(|image| match image.get("w").and_then(Value::as_f64) {
            Some(width) if width != 0.0 => format!(
                "{}×{}",
                text_of(image.get("w"), ""),
                text_of(image.get("h"), "")
            ),
            _ => format!("{} KB", text_of(image.get("kb"), "0")),
        })
        .collect();
    let mut shown = sizes.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if sizes.len() > 3 {
        shown.push_str(&format!(", +{}", sizes.len() - 3));
    }
    format!(
        "{} image{} · {shown}",
        viewed.len(),
        if viewed.len() == 1 { "" } else { "s" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn put(path: &Path, value: Value) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, format!("{value}\n")).unwrap();
    }

    fn session(root: &Path, id: &str, record: Value) -> PathBuf {
        let dir = root.join("sessions").join(id);
        fs::create_dir_all(&dir).unwrap();
        put(&dir.join("session.json"), record);
        dir
    }

    fn journal_file(dir: &Path, events: &[Value]) {
        let body: Vec<String> = events.iter().map(Value::to_string).collect();
        fs::create_dir_all(dir.join("log")).unwrap();
        fs::write(
            dir.join("log").join("journal.jsonl"),
            body.join("\n") + "\n",
        )
        .unwrap();
    }

    fn args(raw: Value) -> Args {
        serde_json::from_str(&raw.to_string()).unwrap()
    }

    fn text_entry(text: &str) -> Value {
        json!({"kind": "assistant", "text": text})
    }

    #[test]
    fn journal_streams_objects_and_skips_broken_lines() {
        let home = tempfile::tempdir().unwrap();
        let dir = session(home.path(), "journal", json!({"cwd": "/work"}));
        fs::create_dir_all(dir.join("log")).unwrap();
        fs::write(
            dir.join("log").join("journal.jsonl"),
            b"{\"kind\": \"user\", \"text\": \"one\"}\nnot json\n[1, 2]\n\n{\"kind\": \"assistant\"}\n",
        )
        .unwrap();
        let events: Vec<Event> = journal(&dir).collect();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["text"], "one");
        assert_eq!(events[1]["kind"], "assistant");
        // A malformed UTF-8 line is a read error, not a crash.
        fs::write(
            dir.join("log").join("journal.jsonl"),
            b"\xff\n{\"kind\":\"user\"}\n",
        )
        .unwrap();
        assert_eq!(journal(&dir).count(), 1);
        assert_eq!(journal(&home.path().join("missing")).count(), 0);
    }

    #[test]
    fn arguments_keep_python_dump_order_and_escaping() {
        let raw = r#"{"z": "先\"\n", "a": [1, true, null], "n": 2.5, "big": "😀\u007f"}"#;
        let args: Args = serde_json::from_str(raw).unwrap();
        assert_eq!(
            args.to_json_string(),
            r#"{"z": "\u5148\"\n", "a": [1, true, null], "n": 2.5, "big": "\ud83d\ude00\u007f"}"#
        );
        // A repeated key keeps its first position, as Python's dict does.
        let repeated: Args = serde_json::from_str(r#"{"b": 1, "a": 2, "b": 3}"#).unwrap();
        assert_eq!(repeated.to_json_string(), r#"{"b": 3, "a": 2}"#);
    }

    #[test]
    fn truncated_arguments_are_restored_from_the_transcript() {
        let home = tempfile::tempdir().unwrap();
        let dir = session(home.path(), "legacy-args", json!({"cwd": "/work"}));
        let summary = "很长的回答。".repeat(100);
        let whole = args(json!({"summary": summary}));
        let dump = whole.to_json_string();
        let cut: String = dump.chars().take(3000).collect();
        assert!(cut.chars().count() == 3000);
        journal_file(
            &dir,
            &[json!({"kind": "tool_call", "tool": "finish", "args": cut})],
        );
        put(
            &dir.join("transcript.json"),
            json!({"items": [{"type": "function_call", "call_id": "c1", "name": "finish", "arguments": dump}]}),
        );
        let entries = timeline(&dir);
        assert_eq!(
            entries,
            vec![Entry::Finish {
                summary: summary.clone(),
                partial: false,
                ts: None,
            }]
        );

        // Edited out of the transcript: the first string value is read as far as it goes.
        put(&dir.join("transcript.json"), json!({"items": []}));
        let entries = timeline(&dir);
        let Entry::Finish {
            summary: partial,
            partial: cut_short,
            ..
        } = &entries[0]
        else {
            panic!("expected a finish entry");
        };
        assert!(*cut_short);
        assert!(summary.starts_with(partial.as_str()));
        assert!(partial.chars().count() > 400);
    }

    #[test]
    fn truncated_replies_are_restored_from_the_transcript() {
        let home = tempfile::tempdir().unwrap();
        let reply = "很长的回答。".repeat(1000);
        let cut: String = reply.chars().take(OLD_TEXT_CUT).collect();
        let dir = session(home.path(), "legacy-reply", json!({"cwd": "/work"}));
        journal_file(&dir, &[text_entry(&cut)]);
        put(
            &dir.join("transcript.json"),
            json!({"items": [{"role": "assistant", "content": [{"type": "output_text", "text": reply}]}]}),
        );
        assert_eq!(
            timeline(&dir),
            vec![Entry::Assistant {
                text: reply.clone(),
                partial: false,
                ts: None,
            }]
        );

        put(&dir.join("transcript.json"), json!({"items": []}));
        assert_eq!(
            timeline(&dir),
            vec![Entry::Assistant {
                text: cut,
                partial: true,
                ts: None,
            }]
        );
    }

    #[test]
    fn timeline_keeps_context_separate_and_results_in_journal_order() {
        let home = tempfile::tempdir().unwrap();
        let dir = session(home.path(), "order", json!({"cwd": "/work"}));
        journal_file(
            &dir,
            &[
                json!({"kind": "user", "text": "<context>\nctx\n</context>\n\nhello", "images": 2, "ts": 1.5}),
                json!({"kind": "user", "text": "shared", "context_only": true}),
                json!({"kind": "user", "text": "queued", "queued": true}),
                json!({"kind": "tool_call", "tool": "bash", "args": args(json!({"command": "one"})).to_json_string()}),
                json!({"kind": "tool_result", "tool": "apply_patch", "exit_code": 9}),
                json!({"kind": "tool_result", "tool": "bash", "exit_code": 0}),
                json!({"kind": "tool_call", "tool": "apply_patch", "args": args(json!({"patch": "p"})).to_json_string(), "ts": 2.0}),
                json!({"kind": "tool_call", "tool": "bash", "args": args(json!({"command": "two"})).to_json_string()}),
                json!({"kind": "interrupt"}),
                json!({"kind": "tool_call", "tool": "bash", "args": args(json!({"command": "three"})).to_json_string()}),
                json!({"kind": "assistant", "text": "done"}),
                json!({"kind": "tool_call", "tool": "bash", "args": args(json!({"command": "four"})).to_json_string()}),
            ],
        );
        let entries = timeline(&dir);
        assert_eq!(entries[0].kind(), "user");
        let Entry::User {
            text,
            images,
            ts,
            queued: false,
        } = &entries[0]
        else {
            panic!("expected a user entry");
        };
        assert_eq!(text, "hello");
        assert_eq!(*images, 2);
        assert_eq!(*ts, Some(1.5));
        assert_eq!(
            entries[1],
            Entry::Shared {
                text: "shared".into()
            }
        );
        assert!(!matches!(&entries[2], Entry::User { queued: false, .. }));

        let Entry::Tool(first) = &entries[3] else {
            panic!("expected the first call");
        };
        assert_eq!(first.tool, "bash");
        assert_eq!(first.result.as_ref().unwrap()["exit_code"], 0);
        assert_eq!(first.stopped, None);

        let Entry::Tool(patch) = &entries[4] else {
            panic!("expected the patch call");
        };
        assert!(patch.result.is_none());

        let Entry::Tool(stopped) = &entries[5] else {
            panic!("expected the interrupted call");
        };
        assert!(stopped.result.is_none());
        assert_eq!(stopped.stopped, Some(true));
        assert_eq!(entries[6].kind(), "interrupt");

        let Entry::Tool(flushed) = &entries[7] else {
            panic!("expected the call flushed by the assistant entry");
        };
        assert_eq!(flushed.stopped, Some(false));

        let Entry::Tool(last) = entries.last().unwrap() else {
            panic!("expected the call still pending at the end");
        };
        assert!(last.result.is_none());
        assert_eq!(last.stopped, None);
        assert_eq!(
            entries.iter().filter(|e| e.kind() == "interrupt").count(),
            1
        );
    }

    #[test]
    fn a_rewind_takes_back_from_its_message_and_keeps_queued_ones() {
        let home = tempfile::tempdir().unwrap();
        let dir = session(home.path(), "rewind", json!({"cwd": "/work"}));
        journal_file(
            &dir,
            &[
                json!({"kind": "user", "text": "first"}),
                json!({"kind": "user", "text": "while busy", "queued": true}),
                json!({"kind": "assistant", "text": "one"}),
                json!({"kind": "user", "text": "second"}),
                json!({"kind": "assistant", "text": "two"}),
                json!({"kind": "rewind", "users": 1}),
                json!({"kind": "user", "text": "after"}),
            ],
        );
        let entries = timeline(&dir);
        let texts: Vec<&str> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::User { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["first", "while busy", "after"]);
        assert_eq!(entries.len(), 4);

        // Rewinding past the first message takes everything back.
        journal_file(
            &dir,
            &[
                json!({"kind": "user", "text": "first"}),
                json!({"kind": "assistant", "text": "one"}),
                json!({"kind": "rewind", "users": 0}),
            ],
        );
        assert!(timeline(&dir).is_empty());
    }

    #[test]
    fn user_text_strips_only_a_leading_context_block() {
        assert_eq!(user_text("<context>\nenv\n</context>\n\nhello \n"), "hello");
        assert_eq!(user_text("<context>no close"), "");
        assert_eq!(
            user_text("pasted </context> stays"),
            "pasted </context> stays"
        );
        assert_eq!(
            user_text("{\"input\": \"<context>x</context>\\n\\nreal\"}"),
            "{\"input\": \"<context>x</context>\\n\\nreal\"}"
        );
    }

    #[test]
    fn timeline_maps_legacy_and_auxiliary_event_types() {
        let home = tempfile::tempdir().unwrap();
        let dir = session(home.path(), "types", json!({"cwd": "/work"}));
        journal_file(
            &dir,
            &[
                json!({"kind": "reasoning", "text": "thinking", "ts": 1}),
                json!({"kind": "model_call", "model": "fixture-model", "input_tokens": 10, "cached_tokens": 4, "output_tokens": 2}),
                json!({"kind": "changes", "files": ["a.txt"], "commit": "abc", "to": "def"}),
                json!({"kind": "refusal", "details": {"reason": "no"}}),
                json!({"kind": "turn_end", "status": "done", "summary": "over"}),
                json!({"kind": "compaction", "tokens_before": 48_200, "estimated_tokens_after": 9_600, "archive": "archive.jsonl"}),
                json!({"kind": "compaction_failed", "error": "summary failed"}),
                json!({"kind": "api_switch", "model": "other"}),
            ],
        );
        let entries = timeline(&dir);
        let kinds: Vec<&str> = entries.iter().map(Entry::kind).collect();
        assert_eq!(
            kinds,
            [
                "reasoning",
                "step",
                "changes",
                "refusal",
                "turn_end",
                "compaction",
                "compaction_failed"
            ]
        );
        assert_eq!(
            entries[0],
            Entry::Reasoning {
                text: "thinking".into(),
                ts: Some(1.0),
            }
        );
        assert_eq!(
            entries[1],
            Entry::Step {
                model: Some("fixture-model".into()),
                input_tokens: Some(10),
                cached_tokens: Some(4),
                output_tokens: Some(2),
            }
        );
        assert_eq!(
            entries[2],
            Entry::Changes {
                files: vec![json!("a.txt")],
                commit: Some(json!("abc")),
                to: Some(json!("def")),
            }
        );
        assert_eq!(
            entries[3],
            Entry::Refusal {
                details: Some(json!({"reason": "no"})),
            }
        );
        assert_eq!(
            entries[4],
            Entry::TurnEnd {
                status: Some("done".into()),
                summary: Some("over".into()),
                ts: None,
            }
        );
        assert_eq!(
            entries[5],
            Entry::Compaction {
                failed: false,
                tokens_before: Some(48_200),
                estimated_tokens_after: Some(9_600),
                error: None,
                archive: Some(json!("archive.jsonl")),
            }
        );
        assert_eq!(
            entries[6],
            Entry::Compaction {
                failed: true,
                tokens_before: None,
                estimated_tokens_after: None,
                error: Some(json!("summary failed")),
                archive: None,
            }
        );
    }

    #[test]
    fn markdown_matches_python_on_the_committed_legacy_profile() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/legacy_profile/home/sessions/20260101-000000-abc123");
        assert_eq!(
            export_markdown(&dir).unwrap(),
            "# Create the fixture note.\n\nFreehand session `20260101-000000-abc123` · /fixture/project · openai-responses fixture-model · started 2026-01-01T00:00:00+0000\n\n````console\n$ printf 'hello from legacy fixture\\n' > note.txt\n[exit 0, 0.1s]\n````\n\n## Model\n\nRecorded the note.\n\n---\n\n2 model calls · 1 tool calls · input 2,001 tokens (90% cached) · output 100 · cost unknown\n"
        );
    }

    #[test]
    fn markdown_export_closes_an_interrupted_command() {
        for continued in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let dir = session(home.path(), "interrupted", json!({"cwd": "/work"}));
            put(
                &dir.join(".state").join("meta.json"),
                json!({"model_calls": 1}),
            );
            let mut events = vec![json!({
                "kind": "tool_call",
                "tool": "bash",
                "args": args(json!({"command": "sleep 10"})).to_json_string(),
            })];
            if continued {
                events.extend([
                    json!({"kind": "interrupt"}),
                    json!({"kind": "assistant", "text": "The command was stopped."}),
                ]);
            }
            journal_file(&dir, &events);

            let markdown = export_markdown(&dir).unwrap();
            assert_eq!(markdown.matches("````console").count(), 1, "{markdown}");
            assert_eq!(markdown.matches("````").count(), 2, "{markdown}");
            assert!(markdown.contains("$ sleep 10\n````\n"), "{markdown}");
            assert!(markdown.contains("1 model calls"), "{markdown}");
            if continued {
                assert!(markdown.contains("````\n\n> ⏹ interrupted"), "{markdown}");
                assert!(markdown.contains("The command was stopped."), "{markdown}");
            }
        }
    }

    #[test]
    fn markdown_is_ordered_and_keeps_hidden_and_truncated_history() {
        let home = tempfile::tempdir().unwrap();
        let dir = session(
            home.path(),
            "20260101-000000-fedcba",
            json!({
                "id": "20260101-000000-fedcba",
                "cwd": "/work/demo",
                "project": "/work/demo",
                "created": "2026-01-01T00:00:00+0000",
                "interactive": true,
                "title": "Synthetic history"
            }),
        );
        put(
            &dir.join("config.json"),
            json!({"provider": "openai-responses", "model": "fixture-model", "reasoning_effort": "high"}),
        );
        put(
            &dir.join(".state").join("meta.json"),
            json!({
                "turn": 2, "model_calls": 2, "tool_calls": 3, "input_tokens": 1000,
                "cached_tokens": 900, "output_tokens": 50, "cost_usd": 0.01,
                "cost_known": true
            }),
        );
        let first_out = dir.join("log").join("outputs").join("t001.txt");
        fs::create_dir_all(first_out.parent().unwrap()).unwrap();
        fs::write(&first_out, "$ printf 'x\\ny\\n'\nline1\nline2\n").unwrap();
        let long_out = dir.join("log").join("outputs").join("t002.txt");
        let rows: Vec<String> = (1..=20).map(|row| format!("row {row}")).collect();
        fs::write(&long_out, format!("$ seq 20\n{}\n", rows.join("\n"))).unwrap();
        let summary = "很长的回答。".repeat(100);
        let dump = args(json!({"summary": summary})).to_json_string();
        let cut: String = dump.chars().take(3000).collect();
        let patch = "*** Begin Patch\n*** Update File: a.txt\n+one\n-two\n*** End Patch";
        journal_file(
            &dir,
            &[
                json!({"kind": "user", "text": "<context>\n<environment>\ncwd: /work/demo\n</environment>\n</context>\n\nAsk one", "images": 0}),
                json!({"kind": "user", "text": "shared output", "context_only": true}),
                json!({"kind": "user", "text": "while busy", "queued": true}),
                json!({"kind": "assistant", "text": "Answer **one**."}),
                json!({"kind": "tool_call", "tool": "bash", "args": args(json!({"command": "printf 'x\\ny\\n'"})).to_json_string()}),
                json!({"kind": "tool_result", "tool": "bash", "exit_code": 0, "killed": false, "duration_s": 0.1, "output": first_out.to_string_lossy()}),
                json!({"kind": "tool_call", "tool": "apply_patch", "args": args(json!({"patch": patch})).to_json_string()}),
                json!({"kind": "tool_call", "tool": "finish", "args": cut}),
                json!({"kind": "tool_call", "tool": "read_file", "args": args(json!({"path": "文件.txt"})).to_json_string()}),
                json!({"kind": "tool_result", "tool": "bash", "exit_code": 3, "killed": false, "duration_s": 1.5, "output": long_out.to_string_lossy()}),
                json!({"kind": "transcript_edit", "when": "between turns", "viewed": [{"w": 1400, "h": 954}, {"kb": 12}]}),
                json!({"kind": "transcript_edit", "when": "between turns", "items_before": 10, "items_after": 2, "tokens_before": 48200, "tokens_after_est": 9600, "images_before": 0, "images_after": 1}),
                json!({"kind": "transcript_edit", "when": "mid-turn", "items_before": 5, "items_after": 2, "tokens_before": 0, "tokens_after_est": null, "images_before": 2, "images_after": 1}),
                json!({"kind": "interrupt"}),
                json!({"kind": "user", "text": "Second question"}),
                json!({"kind": "assistant", "text": "Second answer."}),
                json!({"kind": "rewind", "users": 1}),
                json!({"kind": "user", "text": "After rewind"}),
            ],
        );
        put(
            &dir.join("transcript.json"),
            json!({"items": [
                {"type": "function_call", "call_id": "c1", "name": "finish", "arguments": dump},
                {"role": "assistant", "content": [{"type": "output_text", "text": "Answer **one**."}]}
            ]}),
        );

        let expected = format!(
            "# Synthetic history\n\nFreehand session `20260101-000000-fedcba` · /work/demo · openai-responses fixture-model · started 2026-01-01T00:00:00+0000\n\n## You\n\nAsk one\n\n## You (shared)\n\n````text\nshared output\n````\n\n## You (queued while the model worked)\n\nwhile busy\n\n## Model\n\nAnswer **one**.\n\n````console\n$ printf 'x\\ny\\n'\nline1\nline2\n[exit 0, 0.1s]\n````\n\n````diff\n*** Begin Patch\n*** Update File: a.txt\n+one\n-two\n*** End Patch\n````\n\n**Finished:** {summary}\n\n`read_file` {{\"path\": \"\\u6587\\u4ef6.txt\"}}\n\n````console\nrow 1\nrow 2\nrow 3\nrow 4\nrow 5\n… 10 lines …\nrow 16\nrow 17\nrow 18\nrow 19\nrow 20\n[exit 3, 1.5s]\n````\n\n> ◉ The model viewed 2 images · 1400×954, 12 KB\n\n> ↺ You edited the context: 48.2K → ≈9.6K tokens (-80%) · +1 image\n\n> ↺ The model edited the context: 5 → 2 items · -1 image\n\n> ⏹ interrupted\n\n## You\n\nSecond question\n\n## Model\n\nSecond answer.\n\n## You\n\nAfter rewind\n\n---\n\n2 model calls · 3 tool calls · input 1,000 tokens (90% cached) · output 50 · $0.01 at API prices\n"
        );
        assert_eq!(export_markdown_with_limit(&dir, 10).unwrap(), expected);

        // The replay applies the rewind; the export keeps the whole journal, as Python does.
        let replay = timeline(&dir);
        let users: Vec<&str> = replay
            .iter()
            .filter_map(|entry| match entry {
                Entry::User { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(users, ["Ask one", "while busy", "After rewind"]);
        assert!(!replay.iter().any(|entry| entry.kind() == "rewind"));
    }
}
