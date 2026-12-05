//! A last-mile write-ahead copy for renderer changes made while the local HTTP service is unavailable.
//!
//! Ported from `desktop/recovery.js`: only `freehand.*` preferences and the three legacy keys are
//! kept, values merge shallowly, writes are atomic and private, and the file stays under 96 MB.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde_json::{Map, Value};

pub const MAX_BYTES: usize = 96_000_000;

fn allowed(key: &str) -> bool {
    key.starts_with("freehand.") || matches!(key, "folded" | "next" | "noside")
}

fn object(value: &Value) -> bool {
    value.is_object()
}

pub fn read(path: &Path) -> Map<String, Value> {
    let Ok(bytes) = fs::read(path) else {
        return Map::new();
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(data)) => data,
        _ => Map::new(),
    }
}

fn write(path: &Path, data: &Map<String, Value>) -> io::Result<()> {
    let encoded = serde_json::to_vec(&Value::Object(data.clone())).map_err(io::Error::other)?;
    if encoded.len() > MAX_BYTES {
        return Err(io::Error::other("Draft recovery storage exceeds 96 MB"));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    let _ = fs::remove_file(&temporary);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(&encoded)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)?;
    Ok(())
}

pub fn save(path: &Path, changes: &Map<String, Value>) -> Result<(), String> {
    let mut data = read(path);
    for (key, value) in changes {
        if !allowed(key) || key.len() > 200 {
            return Err("Invalid UI preference key".to_owned());
        }
        if object(value) {
            let mut merged = data
                .get(key)
                .filter(|current| object(current))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if let Some(parts) = value.as_object() {
                for (part, entry) in parts {
                    merged.insert(part.clone(), entry.clone());
                }
            }
            data.insert(key.clone(), Value::Object(merged));
        } else {
            data.insert(key.clone(), value.clone());
        }
    }
    write(path, &data).map_err(|error| error.to_string())
}

pub fn ack(path: &Path, changes: &Map<String, Value>) -> Result<(), String> {
    let mut data = read(path);
    for (key, value) in changes {
        let mut remove = false;
        if object(value) && data.get(key).is_some_and(object) {
            if let Some(parts) = value.as_object()
                && let Some(current) = data.get_mut(key).and_then(Value::as_object_mut)
            {
                for (part, entry) in parts {
                    if current.get(part) == Some(entry) {
                        current.remove(part);
                    }
                }
                remove = current.is_empty();
            }
        } else if data.get(key) == Some(value) {
            remove = true;
        }
        if remove {
            data.remove(key);
        }
    }
    write(path, &data).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn object(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    }

    #[test]
    fn merged_values_are_acknowledged_piece_by_piece() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recovery.json");
        save(
            &file,
            &object(&[
                ("freehand.drafts", json!({"a": "first", "b": "other"})),
                ("freehand.sideWidth", json!("300")),
            ]),
        )
        .unwrap();
        save(
            &file,
            &object(&[("freehand.drafts", json!({"a": "latest"}))]),
        )
        .unwrap();
        ack(
            &file,
            &object(&[
                ("freehand.drafts", json!({"a": "first", "b": "other"})),
                ("freehand.sideWidth", json!("300")),
            ]),
        )
        .unwrap();
        assert_eq!(
            Value::Object(read(&file)),
            json!({"freehand.drafts": {"a": "latest"}})
        );
        ack(
            &file,
            &object(&[("freehand.drafts", json!({"a": "latest"}))]),
        )
        .unwrap();
        assert!(read(&file).is_empty());
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn foreign_keys_and_oversized_records_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recovery.json");
        assert!(save(&file, &object(&[("credentials", json!("forbidden"))])).is_err());
        assert!(save(&file, &object(&[(&"x".repeat(201), json!(1))])).is_err());
    }
}
