//! On-disk auth state: `auth.json`, the API keys beside it, the per-install host ID, and the
//! cross-process lock that serializes token refreshes.
//!
//! Rust port of `freehand/runtime/auth.py`'s `Store`. The schema is Python's: `active`,
//! `accounts`, optional `api_keys`, and any fields this version does not know are preserved.
//! Credentials are written atomically with owner-only permissions through
//! [`crate::storage::write_private`].

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::ser::PrettyFormatter;
use serde_json::{Map, Value};

use crate::storage::write_private;

/// A failed read or write of the auth state. Messages and `Debug` output never contain a token or
/// key value: `Corrupt` is intentionally opaque.
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Corrupt,
    Schema(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "auth storage I/O error: {error}"),
            Error::Corrupt => f.write_str("auth.json is malformed or not a JSON object"),
            Error::Schema(field) => write!(f, "auth.json has an invalid {field} field"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            Error::Corrupt | Error::Schema(_) => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Error::Io(error)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Parsed `auth.json`.
///
/// The original map is kept so unknown top-level keys and unknown account fields survive a
/// load/save round trip. `Debug` is redacted: it shows the active subject and record counts only.
pub struct AuthFile {
    data: Map<String, Value>,
}

impl fmt::Debug for AuthFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let accounts = self.account_count();
        let api_keys = self
            .data
            .get("api_keys")
            .and_then(Value::as_object)
            .map_or(0, Map::len);
        f.debug_struct("AuthFile")
            .field("active", &self.active_subject())
            .field("accounts", &accounts)
            .field("api_keys", &api_keys)
            .finish()
    }
}

impl AuthFile {
    pub fn as_map(&self) -> &Map<String, Value> {
        &self.data
    }

    pub fn as_map_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.data
    }

    /// The active account's subject, or `None` when no account is selected.
    pub fn active_subject(&self) -> Option<&str> {
        self.data
            .get("active")
            .and_then(Value::as_str)
            .filter(|subject| !subject.is_empty())
    }

    /// The active account record. An `accounts` or account value of the wrong type is an error,
    /// not an empty result, so a caller cannot overwrite records it failed to understand.
    pub fn active_account(&self) -> Result<Option<&Map<String, Value>>> {
        let Some(subject) = self.active_subject() else {
            return Ok(None);
        };
        self.account(subject)
    }

    pub fn active_account_mut(&mut self) -> Result<Option<&mut Map<String, Value>>> {
        let Some(subject) = self.active_subject().map(str::to_owned) else {
            return Ok(None);
        };
        self.account_mut(&subject)
    }

    pub fn account(&self, subject: &str) -> Result<Option<&Map<String, Value>>> {
        let accounts = match self.data.get("accounts") {
            Some(Value::Object(accounts)) => accounts,
            Some(_) | None => return Err(Error::Schema("accounts")),
        };
        match accounts.get(subject) {
            Some(Value::Object(account)) => Ok(Some(account)),
            Some(_) => Err(Error::Schema("account")),
            None => Ok(None),
        }
    }

    pub fn account_mut(&mut self, subject: &str) -> Result<Option<&mut Map<String, Value>>> {
        let accounts = match self.data.get_mut("accounts") {
            Some(Value::Object(accounts)) => accounts,
            Some(_) | None => return Err(Error::Schema("accounts")),
        };
        match accounts.get_mut(subject) {
            Some(Value::Object(account)) => Ok(Some(account)),
            Some(_) => Err(Error::Schema("account")),
            None => Ok(None),
        }
    }

    /// Whether the active account has a refresh token and plan usage, as `Store.has_login` did.
    pub fn has_login(&self) -> Result<bool> {
        Ok(self.active_account()?.is_some_and(|account| {
            account
                .get("refresh_token")
                .and_then(Value::as_str)
                .is_some_and(|token| !token.is_empty())
                && account
                    .get("plan_usage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
        }))
    }

    /// Saved API keys by the environment variable name they stand in for, skipping non-string or
    /// empty values the way `Store.api_keys` did.
    pub fn api_keys(&self) -> Result<BTreeMap<&str, &str>> {
        let Some(keys) = self.data.get("api_keys") else {
            return Ok(BTreeMap::new());
        };
        let keys = keys.as_object().ok_or(Error::Schema("api_keys"))?;
        Ok(keys
            .iter()
            .filter_map(|(name, value)| {
                value
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .map(|value| (name.as_str(), value))
            })
            .collect())
    }

    /// Save a key under `name`, or remove it with `None`. Returns whether anything changed.
    pub fn set_api_key(&mut self, name: &str, value: Option<&str>) -> Result<bool> {
        if value.is_none() && !self.has_api_key(name)? {
            return Ok(false);
        }
        let keys = match self.data.get_mut("api_keys") {
            Some(Value::Object(keys)) => keys,
            Some(_) => return Err(Error::Schema("api_keys")),
            None => {
                self.data
                    .insert("api_keys".into(), Value::Object(Map::new()));
                self.data
                    .get_mut("api_keys")
                    .and_then(Value::as_object_mut)
                    .expect("api_keys was just inserted as an object")
            }
        };
        match value {
            None => {
                keys.remove(name);
                Ok(true)
            }
            Some(value) => {
                keys.insert(name.into(), Value::String(value.into()));
                Ok(true)
            }
        }
    }

    fn has_api_key(&self, name: &str) -> Result<bool> {
        let Some(keys) = self.data.get("api_keys") else {
            return Ok(false);
        };
        let keys = keys.as_object().ok_or(Error::Schema("api_keys"))?;
        Ok(keys.contains_key(name))
    }

    fn account_count(&self) -> usize {
        self.data
            .get("accounts")
            .and_then(Value::as_object)
            .map_or(0, Map::len)
    }
}

/// A profile root: the directory that holds `auth.json`, `auth.lock` and `host_id`.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Store { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self) -> PathBuf {
        self.root.join("auth.json")
    }

    /// Load the auth state. A missing file is an empty store; an unreadable or malformed one is an
    /// error, never an empty store that a later save would write over.
    pub fn load(&self) -> Result<AuthFile> {
        let mut data = match std::fs::read(self.path()) {
            Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(Value::Object(data)) => data,
                _ => return Err(Error::Corrupt),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Map::new(),
            Err(error) => return Err(error.into()),
        };
        data.entry("active").or_insert(Value::Null);
        data.entry("accounts")
            .or_insert_with(|| Value::Object(Map::new()));
        Ok(AuthFile { data })
    }

    /// Write the auth state atomically with mode 0600. Mutations need the lock held, either
    /// through [`Store::lock`] or [`Store::transact`].
    pub fn save(&self, auth: &AuthFile) -> Result<()> {
        let mut bytes = Vec::new();
        let formatter = PrettyFormatter::with_indent(b" ");
        let mut serializer = serde_json::Serializer::with_formatter(&mut bytes, formatter);
        auth.data
            .serialize(&mut serializer)
            .expect("serializing a JSON value into memory cannot fail");
        bytes.push(b'\n');
        write_private(&self.path(), &bytes)?;
        Ok(())
    }

    pub fn has_login(&self) -> Result<bool> {
        self.load()?.has_login()
    }

    pub fn api_keys(&self) -> Result<BTreeMap<String, String>> {
        Ok(self
            .load()?
            .api_keys()?
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect())
    }

    /// Save or remove one API key under the same lock as refreshes, preserving every other record.
    pub fn set_api_key(&self, name: &str, value: Option<&str>) -> Result<bool> {
        let _lock = self.lock()?;
        let mut auth = self.load()?;
        if !auth.set_api_key(name, value)? {
            return Ok(false);
        }
        self.save(&auth)?;
        Ok(true)
    }

    /// Opaque, stable, per-install ID in `urn:uuid:` form, created once before the first sign-in.
    pub fn host_id(&self) -> Result<String> {
        let path = self.root.join("host_id");
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let value = text.trim();
                if value.starts_with("urn:uuid:") {
                    return Ok(value.to_owned());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let value = format!("urn:uuid:{}", uuid_v4()?);
        write_private(&path, format!("{value}\n").as_bytes())?;
        Ok(value)
    }

    /// Transact a read-modify-write under the exclusive `auth.lock`, the way a token refresh does:
    /// load, refresh and save while no other process can rotate the same refresh token. `mutate`
    /// must not call another method that takes the same lock.
    pub fn transact<T>(&self, mutate: impl FnOnce(&mut AuthFile) -> Result<T>) -> Result<T> {
        let _lock = self.lock()?;
        let mut auth = self.load()?;
        let value = mutate(&mut auth)?;
        self.save(&auth)?;
        Ok(value)
    }

    /// Wait for the exclusive `auth.lock`. The lock file is opened append-only, never truncated or
    /// replaced, and the lock is released when the returned guard is dropped.
    pub fn lock(&self) -> Result<Lock> {
        let file = self.open_lock()?;
        loop {
            match file.lock() {
                Ok(()) => return Ok(Lock { _file: file }),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Take the exclusive `auth.lock` without waiting; `None` means another owner holds it.
    pub fn try_lock(&self) -> Result<Option<Lock>> {
        let file = self.open_lock()?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Lock { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    fn open_lock(&self) -> io::Result<File> {
        create_root(&self.root)?;
        // Create 0600 like the credential files; never truncate or replace an existing lock file.
        let mut options = OpenOptions::new();
        options.append(true).create(true).mode(0o600);
        options.open(self.root.join("auth.lock"))
    }
}

/// Exclusive advisory lock on `auth.lock`, held until dropped.
pub struct Lock {
    _file: File,
}

impl fmt::Debug for Lock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Lock")
    }
}

fn create_root(root: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(root)
}

fn uuid_v4() -> io::Result<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut value = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            value.push('-');
        }
        value.push(HEX[(byte >> 4) as usize] as char);
        value.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(value)
}
