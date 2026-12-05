//! The writer side of the legacy call trace: every request as sent, every attempt's outcome, and
//! context edits, kept beside the session so the model cannot read what it removed.
//!
//! Ported from `freehand/runtime/calltrace.py`. A request is stored as a frame (the body with the
//! item list replaced by `<items>`) plus the kept prefix of the previous item-list hashes and the
//! new hashes; identical JSON values are stored once in `blobs.jsonl`. The request sha is over the
//! exact `json.dumps` spelling Python used, so the `trace --verify` reader can rebuild it.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Where the item list sits in a stored frame.
pub const HOLE: &str = "<items>";

/// The trace directory for a run rooted at *root*: a session under `sessions/` gets the profile's
/// `trace/<id>`; anything else a hidden sibling, `.<name>.trace`.
pub fn trace_dir(root: &Path) -> PathBuf {
    if root.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new("sessions")) {
        root.parent()
            .and_then(Path::parent)
            .unwrap_or(root)
            .join("trace")
            .join(root.file_name().unwrap_or_default())
    } else {
        root.parent()
            .map(|parent| {
                parent.join(format!(
                    ".{}.trace",
                    root.file_name().unwrap_or_default().to_string_lossy()
                ))
            })
            .unwrap_or_else(|| root.join(".trace"))
    }
}

/// An append-only trace file pair for one session.
#[derive(Debug)]
pub struct Trace {
    pub dir: PathBuf,
    blobs: PathBuf,
    requests: PathBuf,
    seen: HashSet<String>,
    n: i64,
    last: Vec<String>,
}

impl Trace {
    pub fn open(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let blobs = dir.join("blobs.jsonl");
        let requests = dir.join("requests.jsonl");
        let mut seen = HashSet::new();
        for record in lines(&blobs) {
            if let Some(hash) = record.get("h").and_then(Value::as_str) {
                seen.insert(hash.to_owned());
            }
        }
        let mut n = 0;
        let mut last = Vec::new();
        for record in lines(&requests) {
            if record.get("kind").and_then(Value::as_str) == Some("request") {
                n = record.get("n").and_then(Value::as_i64).unwrap_or(n);
                let keep = record.get("keep").and_then(Value::as_u64).unwrap_or(0) as usize;
                last.truncate(keep.min(last.len()));
                if let Some(add) = record.get("add").and_then(Value::as_array) {
                    last.extend(
                        add.iter()
                            .filter_map(|value| value.as_str().map(str::to_owned)),
                    );
                }
            }
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            blobs,
            requests,
            seen,
            n,
            last,
        })
    }

    /// Record a request about to be sent. *body* is the exact body minus the provider's own later
    /// prompt-cache marks; *cache_points* names the indexes the send will mark.
    pub fn request(
        &mut self,
        body: &Value,
        key: &str,
        turn: u64,
        cache_points: &[usize],
    ) -> io::Result<i64> {
        let object = body.as_object().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "trace body is not an object")
        })?;
        let items: Vec<Value> = object
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut hashes = Vec::with_capacity(items.len());
        for item in &items {
            hashes.push(self.put(item)?);
        }
        let mut keep = 0;
        while keep < hashes.len().min(self.last.len()) && hashes[keep] == self.last[keep] {
            keep += 1;
        }
        let mut sent = body.clone();
        if !cache_points.is_empty() {
            mark_cache_points(&mut sent, key, cache_points)?;
        }
        let raw = python_dumps(&sent).into_bytes();
        let mut frame = object.clone();
        frame.insert(key.to_owned(), Value::String(HOLE.to_owned()));
        let frame_hash = self.put(&Value::Object(frame))?;
        self.n += 1;
        let mut record = Map::new();
        record.insert("n".to_owned(), json!(self.n));
        record.insert("kind".to_owned(), json!("request"));
        record.insert("ts".to_owned(), json!(now()));
        record.insert("turn".to_owned(), json!(turn));
        record.insert("frame".to_owned(), json!(frame_hash));
        record.insert("key".to_owned(), json!(key));
        record.insert("keep".to_owned(), json!(keep));
        record.insert(
            "add".to_owned(),
            Value::Array(hashes[keep..].iter().cloned().map(Value::String).collect()),
        );
        record.insert("items".to_owned(), json!(hashes.len()));
        record.insert(
            "sha".to_owned(),
            json!(format!("{:x}", Sha256::digest(&raw))),
        );
        record.insert("bytes".to_owned(), json!(raw.len()));
        if !cache_points.is_empty() {
            record.insert("cache_points".to_owned(), json!(cache_points));
        }
        self.write(&record)?;
        self.last = hashes;
        Ok(self.n)
    }

    /// Record one attempt's outcome; an `output` list is replaced by blob hashes first.
    pub fn response(&mut self, n: i64, ok: bool, mut fields: Map<String, Value>) -> io::Result<()> {
        if let Some(Value::Array(output)) = fields.get("output") {
            let mut hashes = Vec::with_capacity(output.len());
            for item in output {
                hashes.push(Value::String(self.put(item)?));
            }
            if let Some(Value::Array(output)) = fields.get_mut("output") {
                *output = hashes;
            }
        }
        let mut record = Map::new();
        record.insert("n".to_owned(), json!(n));
        record.insert("kind".to_owned(), json!("response"));
        record.insert("ts".to_owned(), json!(now()));
        record.insert("ok".to_owned(), json!(ok));
        for (key, value) in fields {
            record.insert(key, value);
        }
        self.write(&record)
    }

    fn put(&mut self, value: &Value) -> io::Result<String> {
        let text = serde_json::to_string(value)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
        if self.seen.insert(hash.clone()) {
            let mut line = String::from("{\"h\":\"");
            line.push_str(&hash);
            line.push_str("\",\"v\":");
            line.push_str(&text);
            line.push_str("}\n");
            append(&self.blobs, line.as_bytes())?;
        }
        Ok(hash)
    }

    fn write(&self, record: &Map<String, Value>) -> io::Result<()> {
        let mut text = serde_json::to_string(record)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        text.push('\n');
        append(&self.requests, text.as_bytes())
    }
}

fn append(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(bytes)
}

fn lines(path: &Path) -> Vec<Map<String, Value>> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|value| match value {
            Value::Object(record) => Some(record),
            _ => None,
        })
        .collect()
}

pub fn mark_cache_points(body: &mut Value, key: &str, points: &[usize]) -> io::Result<()> {
    let Some(items) = body.get_mut(key).and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for point in points {
        let Some(item) = items.get_mut(*point).and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(content) = item.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        let Some(last) = content.last_mut().and_then(Value::as_object_mut) else {
            continue;
        };
        last.insert("cache_control".to_owned(), json!({"type": "ephemeral"}));
    }
    Ok(())
}

/// Remove the marks the wire adds at *points*, recovering the body the caller traced.
pub fn unmark_cache_points(body: &mut Value, key: &str, points: &[usize]) {
    let Some(items) = body.get_mut(key).and_then(Value::as_array_mut) else {
        return;
    };
    for point in points {
        let Some(item) = items.get_mut(*point).and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(content) = item.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        if let Some(last) = content.last_mut().and_then(Value::as_object_mut) {
            last.remove("cache_control");
        }
    }
}

/// Python's `json.dumps(value)` spelling: spaces after separators, insertion order, and every
/// non-ASCII character escaped. The request sha covers this string.
pub fn python_dumps(value: &Value) -> String {
    let mut out = String::new();
    write_python(value, &mut out);
    out
}

fn write_python(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => write_python_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_python(item, out);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            out.push('{');
            for (index, (key, value)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_python_string(key, out);
                out.push_str(": ");
                write_python(value, out);
            }
            out.push('}');
        }
    }
}

fn write_python_string(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if (character as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", character as u32));
            }
            character if (character as u32) >= 0x7f => {
                let mut units = [0_u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            character => out.push(character),
        }
    }
    out.push('"');
}

fn now() -> f64 {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64());
    (seconds * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_delta_request_and_keeps_cache_marks_out_of_the_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let first =
            json!({"type": "message", "role": "user", "content": [{"type": "text", "text": "hi"}]});
        let second = json!({"type": "message", "role": "assistant", "content": [{"type": "text", "text": "ok"}]});
        let mut trace = Trace::open(dir.path()).unwrap();
        let body = json!({"model": "fixture", "messages": [first.clone()]});
        assert_eq!(trace.request(&body, "messages", 1, &[]).unwrap(), 1);
        let body = json!({"model": "fixture", "messages": [first.clone(), second.clone()]});
        trace.request(&body, "messages", 2, &[1]).unwrap();

        let records = lines(&dir.path().join("requests.jsonl"));
        assert_eq!(records.len(), 2);
        assert_eq!(records[1]["keep"], 1);
        assert_eq!(records[1]["cache_points"], json!([1]));
        let blobs = lines(&dir.path().join("blobs.jsonl"));
        let stored = &blobs[0]["v"];
        assert!(!python_dumps(stored).contains("cache_control"));

        let mut trace = Trace::open(dir.path()).unwrap();
        let body = json!({"model": "fixture", "messages": [first, second]});
        assert_eq!(trace.request(&body, "messages", 3, &[]).unwrap(), 3);
    }

    #[test]
    fn python_spelling_matches_the_saved_digest_convention() {
        assert_eq!(
            python_dumps(&json!({"a": 1, "b": ["é", "😀"], "c": true})),
            "{\"a\": 1, \"b\": [\"\\u00e9\", \"\\ud83d\\ude00\"], \"c\": true}"
        );
    }
}
