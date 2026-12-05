//! `freehand trace`: what each model call of a session was sent and got back, from the lossless
//! trace beside the session. Ported from `freehand/runtime/calltrace.py` and `cmd_trace`.
//!
//! The trace format is the legacy digest/journal: `blobs.jsonl` holds each distinct JSON value
//! once, keyed by the sha256 of its compact JSON; `requests.jsonl` holds a request as a frame plus
//! the previous item list's kept prefix and the new hashes. A request is rebuilt by putting the
//! item list back into the frame, restoring prompt-cache breakpoints, and hashing the result with
//! Python's `json.dumps` spelling. No request header or credential is part of the trace.

use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::ser::{PrettyFormatter, Serializer};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use freehand::runtime::calltrace::{python_dumps, trace_dir};
use freehand::storage::sessions;

/// One rebuilt request, plus the record the digest names.
#[derive(Clone, Debug)]
pub struct Request {
    pub record: Map<String, Value>,
    pub list: Vec<String>,
}

/// The legacy call trace, read from beside a session directory.
#[derive(Debug)]
pub struct Reader {
    pub dir: PathBuf,
    pub blobs: HashMap<String, Value>,
    pub requests: BTreeMap<i64, Request>,
    pub responses: BTreeMap<i64, Vec<Map<String, Value>>>,
    pub edits: Vec<Map<String, Value>>,
    /// Summary and other notes kept beside requests; not needed by the three command views.
    #[allow(dead_code)]
    pub notes: Vec<Map<String, Value>>,
}

impl Reader {
    pub fn load(dir: &Path) -> Self {
        let blobs = lines(&dir.join("blobs.jsonl"))
            .into_iter()
            .filter_map(|record| {
                let hash = record.get("h")?.as_str()?.to_owned();
                let value = record.get("v")?.clone();
                Some((hash, value))
            })
            .collect();
        let mut requests = BTreeMap::new();
        let mut responses: BTreeMap<i64, Vec<Map<String, Value>>> = BTreeMap::new();
        let mut edits = Vec::new();
        let mut notes = Vec::new();
        let mut last: Vec<String> = Vec::new();
        for record in lines(&dir.join("requests.jsonl")) {
            match record.get("kind").and_then(Value::as_str) {
                Some("request") => {
                    let Some(number) = record.get("n").and_then(Value::as_i64) else {
                        continue;
                    };
                    let keep = record.get("keep").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let add: Vec<String> = record
                        .get("add")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| item.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut list = last;
                    list.truncate(keep.min(list.len()));
                    list.extend(add);
                    last = list.clone();
                    requests.insert(number, Request { record, list });
                }
                Some("response") => {
                    if let Some(number) = record.get("n").and_then(Value::as_i64) {
                        responses.entry(number).or_default().push(record);
                    }
                }
                Some("edit") => edits.push(record),
                _ => notes.push(record),
            }
        }
        Self {
            dir: dir.to_path_buf(),
            blobs,
            requests,
            responses,
            edits,
            notes,
        }
    }

    /// Request `n` exactly as it was sent.
    pub fn body(&self, n: i64) -> Result<Value, String> {
        let request = self
            .requests
            .get(&n)
            .ok_or_else(|| format!("no request {n}"))?;
        let frame = self
            .blobs
            .get(
                request
                    .record
                    .get("frame")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "request has no frame".to_owned())?,
            )
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(|| "request frame is missing".to_owned())?;
        let key = request
            .record
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or("input");
        let mut items = Vec::with_capacity(request.list.len());
        for hash in &request.list {
            items.push(
                self.blobs
                    .get(hash)
                    .cloned()
                    .ok_or_else(|| "request item is missing".to_owned())?,
            );
        }
        let points: Vec<usize> = request
            .record
            .get("cache_points")
            .and_then(Value::as_array)
            .map(|points| {
                points
                    .iter()
                    .filter_map(|point| point.as_u64().map(|point| point as usize))
                    .collect()
            })
            .unwrap_or_default();
        let items = mark_cache_points(items, &points)?;
        let mut body = frame;
        body.insert(key.to_owned(), Value::Array(items));
        Ok(Value::Object(body))
    }

    /// Whether the rebuilt request hashes to the sha the run recorded.
    pub fn check(&self, n: i64) -> Result<bool, String> {
        let Some(record) = self.requests.get(&n) else {
            return Ok(false);
        };
        let body = self.body(n)?;
        let expected = record
            .record
            .get("sha")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let actual = format!("{:x}", Sha256::digest(python_dumps(&body).as_bytes()));
        Ok(actual == expected)
    }

    pub fn failed(&self) -> usize {
        self.responses
            .values()
            .flatten()
            .filter(|record| record.get("ok").and_then(Value::as_bool) == Some(false))
            .count()
    }

    pub fn trace_size(&self) -> u64 {
        fs::read_dir(&self.dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|entry| entry.metadata().ok())
                    .map(|metadata| metadata.len())
                    .sum()
            })
            .unwrap_or(0)
    }
}

pub struct Args<'a> {
    pub id: Option<&'a str>,
    pub request: Option<i64>,
    pub verify: bool,
    pub output: Option<&'a Path>,
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
}

/// `freehand trace`: summary, `--request N` output, or `--verify`.
pub fn trace(home: &Path, cwd: &Path, args: Args<'_>) -> Result<i32, Box<dyn Error>> {
    let Args {
        id,
        request,
        verify,
        output,
        out,
        err,
    } = args;
    let session = match id {
        Some(id) => sessions::resolve(home, id)?,
        None => sessions::for_cwd(home, cwd, false)?
            .into_iter()
            .next()
            .map(|session| session.dir),
    };
    let Some(session) = session else {
        if let Some(id) = id {
            writeln!(
                err,
                "No single session matches '{id}' (see `freehand sessions`)."
            )?;
        } else {
            writeln!(err, "No session here yet (pass a session ID).")?;
        }
        return Ok(1);
    };
    let name = session
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let reader = Reader::load(&trace_dir(&session));
    if reader.requests.is_empty() {
        writeln!(
            err,
            "{name} has no call trace: sessions record one from this version of Freehand on."
        )?;
        return Ok(1);
    }

    if let Some(request) = request {
        if !reader.requests.contains_key(&request) {
            let max = reader.requests.keys().next_back().copied().unwrap_or(0);
            writeln!(err, "No request {request}; this session has 1 to {max}.")?;
            return Ok(1);
        }
        let body = reader.body(request)?;
        let text = format!("{}\n", pretty_json(&body)?);
        if let Some(path) = output {
            fs::write(path, text)?;
            write!(out, "Request {request} written to {}", path.display())?;
            if !reader.check(request)? {
                write!(out, " (it does NOT match the recorded hash)")?;
            }
            writeln!(out)?;
        } else {
            write!(out, "{text}")?;
        }
        return Ok(0);
    }

    if verify {
        let bad: Vec<i64> = reader
            .requests
            .keys()
            .copied()
            .filter(|request| !reader.check(*request).unwrap_or(false))
            .collect();
        let passed = reader.requests.len() - bad.len();
        write!(
            out,
            "{passed} of {} requests rebuild exactly as sent",
            reader.requests.len()
        )?;
        if !bad.is_empty() {
            write!(
                out,
                "; these do not: {}",
                bad.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )?;
        }
        writeln!(out)?;
        return Ok(if bad.is_empty() { 0 } else { 1 });
    }

    writeln!(
        out,
        "{name} · {} requests ({} failed) · {} context edits · trace {:.1} MB",
        reader.requests.len(),
        reader.failed(),
        reader.edits.len(),
        reader.trace_size() as f64 / 1e6
    )?;
    Ok(0)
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

fn mark_cache_points(mut items: Vec<Value>, points: &[usize]) -> Result<Vec<Value>, String> {
    for point in points {
        let item = items
            .get_mut(*point)
            .ok_or_else(|| "a cache point is outside the item list".to_owned())?;
        let object = item
            .as_object_mut()
            .ok_or_else(|| "a cache point item is not an object".to_owned())?;
        let content = object
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| "a cache point item has no content list".to_owned())?;
        let last = content
            .last_mut()
            .ok_or_else(|| "a cache point item has no content block".to_owned())?;
        let block = last
            .as_object_mut()
            .ok_or_else(|| "a cache point block is not an object".to_owned())?;
        block.insert("cache_control".to_owned(), json!({"type": "ephemeral"}));
    }
    Ok(items)
}

/// Python's `json.dumps(value, indent=1, ensure_ascii=False)` spelling used by `--request`.
pub fn pretty_json(value: &Value) -> io::Result<String> {
    let mut bytes = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut bytes, PrettyFormatter::with_indent(b" "));
    value
        .serialize(&mut serializer)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn jsonl(path: &Path, values: &[Value]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut text = String::new();
        for value in values {
            text.push_str(&serde_json::to_string(value).unwrap());
            text.push('\n');
        }
        fs::write(path, text).unwrap();
    }

    #[test]
    fn python_dumps_matches_the_legacy_spelling() {
        let value = json!({"a": 1, "b": ["é", "😀"], "c": true, "d": null});
        assert_eq!(
            python_dumps(&value),
            "{\"a\": 1, \"b\": [\"\\u00e9\", \"\\ud83d\\ude00\"], \"c\": true, \"d\": null}"
        );
    }

    #[test]
    fn reader_rebuilds_a_delta_request_and_restores_cache_points() {
        let dir = tempfile::tempdir().unwrap();
        let frame = json!({"model": "fixture", "input": "<items>", "tools": []});
        let frame_hash = "a".repeat(64);
        let first = json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]});
        let first_hash = "b".repeat(64);
        let second = json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "ok"}]});
        let second_hash = "c".repeat(64);
        jsonl(
            &dir.path().join("blobs.jsonl"),
            &[
                json!({"h": frame_hash, "v": frame}),
                json!({"h": first_hash, "v": first}),
                json!({"h": second_hash, "v": second}),
            ],
        );
        let body = json!({"model": "fixture", "input": [first, second], "tools": []});
        jsonl(
            &dir.path().join("requests.jsonl"),
            &[
                json!({"n": 1, "kind": "request", "frame": frame_hash, "key": "input",
                       "keep": 0, "add": [first_hash], "sha": "ignored"}),
                json!({"n": 1, "kind": "response", "ok": false, "status": 503, "error": "overloaded"}),
                json!({"kind": "edit", "turn": 1, "removed": [second_hash], "added": [],
                       "after": [first_hash]}),
                json!({"n": 2, "kind": "request", "frame": frame_hash, "key": "input",
                       "keep": 1, "add": [second_hash], "cache_points": [1], "sha": "ignored"}),
            ],
        );
        let reader = Reader::load(dir.path());
        assert_eq!(reader.requests.len(), 2);
        assert_eq!(reader.failed(), 1);
        assert_eq!(reader.edits.len(), 1);
        let rebuilt = reader.body(2).unwrap();
        assert_eq!(rebuilt["input"][0], first);
        assert_eq!(
            rebuilt["input"][1]["content"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(rebuilt["input"][0], body["input"][0]);
    }

    #[test]
    fn reads_the_saved_legacy_trace_and_verifies_its_hashes() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/trace/20260101-000000-abc123");
        let reader = Reader::load(&dir);
        assert_eq!(reader.requests.len(), 2);
        assert!(
            reader.check(1).unwrap(),
            "the first Python digest must match"
        );
        assert!(reader.check(2).unwrap(), "the delta request must match");
        assert_eq!(reader.failed(), 1);
        assert_eq!(reader.edits.len(), 1);
        let body = reader.body(2).unwrap();
        assert_eq!(body["input"][0]["content"][0]["text"], "hello é 😀");
    }

    #[test]
    fn pretty_output_matches_the_legacy_indent_shape() {
        let value = json!({"a": [1, {"b": "é"}]});
        assert_eq!(
            pretty_json(&value).unwrap(),
            "{\n \"a\": [\n  1,\n  {\n   \"b\": \"é\"\n  }\n ]\n}"
        );
    }
}
