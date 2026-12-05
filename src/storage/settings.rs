//! Global user settings in `<home>/config.json` and the `config.lock` that serializes
//! read-modify-write across processes.
//!
//! Rust port of the settings part of `freehand/session.py`: `settings_path`, `read_settings`,
//! `load_settings`, `gateway`, `_settings_lock`, `_atomic_write_json`, `write_settings`,
//! `save_setting` and `sync_connection`. Every function takes the Freehand home explicitly;
//! `crate::storage::home()` belongs to entry points.
//!
//! The file is one JSON object, and unknown keys, including unknown nested values, survive a
//! mutation so another Freehand version can keep using the profile. A missing file is the
//! defaults. A file that cannot be read, is not valid JSON or is not an object is an error rather
//! than an empty map that a later save would write over.
//!
//! An invalid compaction section rejects the file rather than silently defaulting to a new policy.

use std::fmt;
use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::str;

use serde::Serialize;
use serde_json::ser::PrettyFormatter;
use serde_json::{Map, Value};

use crate::storage::write_private;

/// Keys copied from `config.json` into a new session (`USER_SETTINGS` in `session.py`).
pub const USER_SETTINGS: &[&str] = &[
    "model",
    "reasoning_effort",
    "api_base",
    "auth",
    "api_key_env",
    "bash_timeout_s",
    "request_extra",
    "shell_environment_policy",
    "retry_budget_s",
    "request_max_retries",
    "stream_max_retries",
    "unbounded_connection_retries",
    "stream_idle_timeout_ms",
    "compaction",
    "progress_updates",
    "next_question",
    "context_window",
    "max_output_tokens",
    "model_options",
    "service_tier",
];

/// Settings that belong to the active provider (`PROVIDER_SETTINGS` in `session.py`).
pub const PROVIDER_SETTINGS: &[&str] = &[
    "model",
    "api_base",
    "auth",
    "api_key_env",
    "request_extra",
    "context_window",
    "max_output_tokens",
    "model_options",
    "service_tier",
];

/// Top-level keys mirrored into the active connection profile (`CONNECTION_SETTINGS`).
pub const CONNECTION_SETTINGS: &[&str] = &[
    "provider",
    "gateway",
    "reasoning_effort",
    "model",
    "api_base",
    "auth",
    "api_key_env",
    "request_extra",
    "context_window",
    "max_output_tokens",
    "model_options",
    "service_tier",
];

#[derive(Debug)]
pub enum Error {
    /// The file exists but cannot be read (permissions, a directory, I/O).
    Io { path: PathBuf, source: io::Error },
    /// The bytes are not UTF-8, so the file cannot be read as settings.
    Encoding {
        path: PathBuf,
        source: str::Utf8Error,
    },
    /// The file is not valid JSON.
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    /// The file is valid JSON but not a JSON object.
    Shape { path: PathBuf, kind: &'static str },
    /// The compaction section is invalid.
    Validation { path: PathBuf, message: String },
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => {
                write!(formatter, "{} cannot be read ({source}).", path.display())
            }
            Error::Encoding { path, source } => {
                write!(formatter, "{} cannot be read ({source}).", path.display())
            }
            Error::Json { path, source } => write!(
                formatter,
                "{} is not valid JSON ({source}). Fix it, or move the file away to start from the defaults.",
                path.display()
            ),
            Error::Shape { path, kind } => write!(
                formatter,
                "{} must hold a JSON object ({{...}}), not {kind}. Fix it, or move the file away to start from the defaults.",
                path.display()
            ),
            Error::Validation { path, message } => {
                write!(formatter, "{}: {message}", path.display())
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Encoding { source, .. } => Some(source),
            Error::Json { source, .. } => Some(source),
            Error::Shape { .. } | Error::Validation { .. } => None,
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// `<home>/config.json`.
pub fn path(home: &Path) -> PathBuf {
    home.join("config.json")
}

/// The settings, or an empty map when the file does not exist. Raises [`Error`] for a file that
/// cannot be used, so nothing goes on as if the settings were the defaults.
pub fn read(home: &Path) -> Result<Map<String, Value>> {
    let path = path(home);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(source) => return Err(Error::Io { path, source }),
    };
    let text = str::from_utf8(&bytes).map_err(|source| Error::Encoding {
        path: path.clone(),
        source,
    })?;
    let value: Value = serde_json::from_str(text).map_err(|source| Error::Json {
        path: path.clone(),
        source,
    })?;
    let data = match value {
        Value::Object(data) => data,
        value => {
            return Err(Error::Shape {
                path,
                kind: json_type(&value),
            });
        }
    };
    crate::runtime::compaction::check(&data)
        .map_err(|message| Error::Validation { path, message })?;
    Ok(data)
}

/// The settings, or an empty map when the file cannot be used. A session that is already open
/// keeps working when another writer breaks the file; the command line uses [`read`] instead.
pub fn load(home: &Path) -> Map<String, Value> {
    read(home).unwrap_or_default()
}

/// Replace the settings atomically through a temporary file, as Python's `json.dumps(indent=1)`
/// does: one-space indentation, UTF-8, and a trailing newline. Mutations belong in [`update`].
pub fn save(home: &Path, settings: &Map<String, Value>) -> Result<()> {
    let path = path(home);
    let mut bytes = Vec::new();
    let formatter = PrettyFormatter::with_indent(b" ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut bytes, formatter);
    settings
        .serialize(&mut serializer)
        .expect("serializing JSON into memory cannot fail");
    bytes.push(b'\n');
    write_private(&path, &bytes).map_err(|source| Error::Io { path, source })
}

/// Set one key under the lock and keep the active connection profile in step.
pub fn set(home: &Path, key: &str, value: Value) -> Result<()> {
    update(home, |settings| {
        settings.insert(key.to_owned(), value);
        sync_connection(settings);
        Ok(())
    })
}

/// Read-modify-write under the exclusive `config.lock`, so concurrent CLI and web processes do not
/// lose each other's keys. `mutate` must not call another helper that takes the same lock.
pub fn update<T>(
    home: &Path,
    mutate: impl FnOnce(&mut Map<String, Value>) -> Result<T>,
) -> Result<T> {
    let _lock = lock(home)?;
    let mut settings = read(home)?;
    let value = mutate(&mut settings)?;
    save(home, &settings)?;
    Ok(value)
}

/// Wait for the exclusive `config.lock`. The lock file is opened append-only, so an existing file
/// keeps its inode and bytes, and the lock is released when the returned guard is dropped.
pub fn lock(home: &Path) -> Result<Lock> {
    let path = lock_path(home);
    let file = open_lock(home).map_err(|source| Error::Io {
        path: path.clone(),
        source,
    })?;
    loop {
        match file.lock() {
            Ok(()) => return Ok(Lock { _file: file }),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(source) => return Err(Error::Io { path, source }),
        }
    }
}

/// Take the exclusive `config.lock` without waiting; `None` means another owner holds it.
pub fn try_lock(home: &Path) -> Result<Option<Lock>> {
    let path = lock_path(home);
    let file = open_lock(home).map_err(|source| Error::Io {
        path: path.clone(),
        source,
    })?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Lock { _file: file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(source)) => Err(Error::Io { path, source }),
    }
}

/// The `gateway` setting as Python's `session.gateway` returns it: an object with a truthy
/// `api_base`, else `None`.
pub fn gateway(settings: &Map<String, Value>) -> Option<&Map<String, Value>> {
    let gateway = settings.get("gateway")?.as_object()?;
    gateway.get("api_base").filter(|base| truthy(base))?;
    Some(gateway)
}

/// The `provider` setting, or `None` when it is absent, empty or not a string. The default
/// provider belongs to the provider catalog, not to the settings file.
pub fn provider(settings: &Map<String, Value>) -> Option<&str> {
    settings
        .get("provider")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
}

/// Copy the top-level connection settings into the active profile, as `sync_connection` does, so
/// an older CLI writer, the web settings page and `/model` all continue from the same profile.
pub fn sync_connection(settings: &mut Map<String, Value>) {
    let Some(connection_id) = settings
        .get("active_connection")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
    else {
        return;
    };
    let config = CONNECTION_SETTINGS
        .iter()
        .filter_map(|key| {
            settings
                .get(*key)
                .map(|value| ((*key).to_owned(), value.clone()))
        })
        .collect::<Map<String, Value>>();
    let Some(profiles) = settings
        .get_mut("connections")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    if let Some(profile) = profiles
        .get_mut(&connection_id)
        .and_then(Value::as_object_mut)
    {
        profile.insert("config".to_owned(), Value::Object(config));
    }
}

/// Exclusive advisory lock on `config.lock`, held until dropped.
pub struct Lock {
    _file: File,
}

impl fmt::Debug for Lock {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Lock")
    }
}

fn lock_path(home: &Path) -> PathBuf {
    home.join("config.lock")
}

fn open_lock(home: &Path) -> io::Result<File> {
    DirBuilder::new().recursive(true).mode(0o700).create(home)?;
    // Append-only: create when absent, never truncate or replace an existing lock file.
    let mut options = OpenOptions::new();
    options.append(true).create(true).mode(0o600);
    options.open(lock_path(home))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(values) => !values.is_empty(),
        Value::Object(values) => !values.is_empty(),
    }
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(number) if number.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}
