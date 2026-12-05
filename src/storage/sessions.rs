//! Session directories under `<home>/sessions`: the `session.json` record, the list metadata from
//! `.state/meta.json` and `messages.json`, and discovery/resolution as `freehand/session.py` does them.
//!
//! Rust port of the on-disk parts of `freehand/session.py`: `info`, `all_sessions`, `find`, `for_cwd`,
//! `create`'s session.json, and the session.json side of `set_title` and the browser `Hub.flag`.
//! Transcript-derived titles are not ported (transcript payloads are out of scope), so a session
//! without a stored `title` has an empty one here where Python would show its first message.
//!
//! Every function takes the Freehand home explicitly; `crate::storage::home()` belongs to entry points.
//!
//! Discovery follows `session.py`: `all_sessions` takes every directory (symlinks followed) that holds
//! `session.json`, `find` takes every directory name prefix, and `for_cwd` reads every directory and
//! filters. `trash/` is outside `sessions/`; a `.trashed-at` marker left inside still lists, as there.
//!
//! Records are written with serde_json's map ordering (sorted keys), not Python's insertion order;
//! every typed and unknown field survives a mutation. A missing or empty stored title falls back to
//! the first user message in the current `transcript.json`; a corrupt transcript yields no title and
//! the last-good copy is never consulted.

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::de::Deserializer;
use serde::{Deserialize, Serialize};
use serde_json::ser::{PrettyFormatter, Serializer};
use serde_json::{Map, Value};

/// Timestamp marker written into a session directory before it moves to `trash/`.
pub const TRASHED_AT: &str = ".trashed-at";

#[derive(Debug)]
pub enum Error {
    /// The request itself is malformed: caller should answer 400, not 500.
    InvalidArgument(&'static str),
    Io(io::Error),
    Json(serde_json::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidArgument(message) => f.write_str(message),
            Error::Io(error) => write!(f, "I/O error: {error}"),
            Error::Json(error) => write!(f, "JSON error: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::InvalidArgument(_) => None,
            Error::Io(error) => Some(error),
            Error::Json(error) => Some(error),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Error::Io(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Error::Json(error)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// `session.json`. Unknown fields are kept in `extra` and written back on save.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionMeta {
    /// The id Python writes in the record; the directory name is authoritative for lookups.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// `None` when the field is absent (older records belong to `cwd`), `Some(None)` for an explicit
    /// `"project": null` (No project), `Some(Some(path))` for a project.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub project: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<Worktree>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SessionMeta {
    /// The record `session.create` writes for a session started in `cwd`. `project` is the folder the
    /// session is listed under, or `None` for No project (stored as an explicit `"project": null`).
    pub fn new(
        id: impl Into<String>,
        cwd: impl Into<String>,
        project: Option<String>,
        interactive: bool,
    ) -> Self {
        Self {
            id: Some(id.into()),
            cwd: Some(cwd.into()),
            project: Some(project),
            created: Some(timestamp()),
            interactive: Some(interactive),
            ..Self::default()
        }
    }

    /// The selected folder, not the working directory; older sessions were always started in a project.
    pub fn project_path(&self) -> Option<&str> {
        match &self.project {
            Some(project) => project.as_deref(),
            None => self.cwd.as_deref(),
        }
    }

    pub fn is_interactive(&self) -> bool {
        self.interactive.unwrap_or(false)
    }
}

/// The `worktree` object `session.create` adds to a session started in a worktree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Worktree {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One session as `session.info` returns it, with the directory used to read it.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub dir: PathBuf,
    /// `session.json`'s id; the directory name only when a record has none, as `info` has no id then.
    pub id: String,
    pub meta: SessionMeta,
    /// The stored title, or the first user message clipped to 80 code points.
    pub title: String,
    /// `.state/meta.json`, `{}` when absent or malformed.
    pub state: Map<String, Value>,
    pub turns: i64,
    pub updated: f64,
    pub asked: f64,
    pub has_messages: bool,
}

impl Session {
    pub fn cwd(&self) -> Option<&str> {
        self.meta.cwd.as_deref()
    }

    pub fn project_path(&self) -> Option<&str> {
        self.meta.project_path()
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn interactive(&self) -> bool {
        self.meta.is_interactive()
    }

    pub fn pinned(&self) -> bool {
        self.meta.pinned
    }

    pub fn archived(&self) -> bool {
        self.meta.archived
    }

    /// A session the person has sent a message in, or that has run a model call: what lists show.
    pub fn has_activity(&self) -> bool {
        self.turns != 0 || self.has_messages
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Pinned,
    Archived,
}

impl Flag {
    fn key(self) -> &'static str {
        match self {
            Flag::Pinned => "pinned",
            Flag::Archived => "archived",
        }
    }
}

/// `<home>/sessions`, without touching the disk.
pub fn sessions_dir(home: &Path) -> PathBuf {
    home.join("sessions")
}

/// Read a session directory as `session.info` does. A missing or malformed `session.json` gives an
/// empty record, exactly as Python returns `{}` before reading anything else; a non-empty
/// `.state/meta.json` supplies `turns` and `updated`, and `messages.json` the last asked time. An
/// absent or empty stored title falls back to the first user message of the current transcript.
pub fn load(dir: &Path) -> Result<Session> {
    let record_path = dir.join("session.json");
    let meta = match fs::read(&record_path) {
        Ok(bytes) => match serde_json::from_slice::<SessionMeta>(&bytes) {
            Ok(meta) => meta,
            Err(_) => return Ok(empty_session(dir)),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(empty_session(dir)),
        Err(error) => return Err(error.into()),
    };

    let state_path = dir.join(".state").join("meta.json");
    let state = match fs::read(&state_path) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(state)) => state,
            _ => Map::new(),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(error) => return Err(error.into()),
    };
    let turns = state
        .get("turn")
        .and_then(|turn| {
            turn.as_i64()
                .or_else(|| turn.as_f64().map(|turn| turn as i64))
        })
        .unwrap_or(0);
    // Python uses meta.json's mtime when it parsed to a non-empty dict, the record's otherwise.
    let updated = if state.is_empty() {
        modified(&record_path)?
    } else {
        modified(&state_path)?
    };

    let (has_messages, asked) = messages(dir)?;
    let id = meta.id.clone().unwrap_or_else(|| directory_id(dir));
    let title = match &meta.title {
        Some(title) if !title.is_empty() => title.clone(),
        _ => first_user_text(dir),
    };
    Ok(Session {
        dir: dir.to_path_buf(),
        id,
        meta,
        title,
        state,
        turns,
        updated,
        asked: if asked == 0.0 { updated } else { asked },
        has_messages,
    })
}

/// What `info` returns before any field is computed: no activity, no cwd, no title, no stored state.
fn empty_session(dir: &Path) -> Session {
    Session {
        dir: dir.to_path_buf(),
        id: directory_id(dir),
        meta: SessionMeta::default(),
        title: String::new(),
        state: Map::new(),
        turns: 0,
        updated: 0.0,
        asked: 0.0,
        has_messages: false,
    }
}

fn directory_id(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Replace `session.json` with `meta`; unknown fields in `meta.extra` are written back.
pub fn save(dir: &Path, meta: &SessionMeta) -> Result<()> {
    write_json(&dir.join("session.json"), meta)
}

/// Write a new `<home>/sessions/<id>/session.json`; callers add prompt, config and transcript files.
/// The directory is created as Python creates it, and an existing session id is refused. A record built
/// without a creation time gets one.
pub fn create(home: &Path, meta: &SessionMeta) -> Result<PathBuf> {
    let id = meta
        .id
        .as_deref()
        .ok_or(Error::InvalidArgument("a session record needs an id"))?;
    if !valid_id(id) {
        return Err(Error::InvalidArgument(
            "a session id is one path name: letters, digits, '.', '_' or '-'",
        ));
    }
    let root = sessions_dir(home);
    fs::create_dir_all(&root)?;
    let dir = root.join(id);
    fs::create_dir(&dir)?;
    let mut record = meta.clone();
    if record.created.is_none() {
        record.created = Some(timestamp());
    }
    write_json(&dir.join("session.json"), &record)?;
    Ok(dir)
}

/// The one session directory whose name starts with `prefix`, as `session.find` resolves an id. Every
/// directory counts, including hidden, symlinked and metadata-less ones, and an exact name is not
/// preferred over a longer one; `None` when nothing matches or more than one does.
pub fn resolve(home: &Path, prefix: &str) -> Result<Option<PathBuf>> {
    let mut found = None;
    for dir in session_dirs(home)? {
        if !dir
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with(prefix))
        {
            continue;
        }
        if found.is_some() {
            return Ok(None);
        }
        found = Some(dir);
    }
    Ok(found)
}

/// Sessions started in `cwd` exactly, most recently asked first (`session.for_cwd`). Every directory
/// is read before filtering, so a hidden, symlinked or marked session participates; headless records
/// are included unless `interactive_only`; archived ones stay in the result.
pub fn for_cwd(home: &Path, cwd: &Path, interactive_only: bool) -> Result<Vec<Session>> {
    let Some(cwd) = cwd.to_str() else {
        return Ok(Vec::new());
    };
    let mut sessions = Vec::new();
    for dir in session_dirs(home)? {
        let session = match load(&dir) {
            Ok(session) => session,
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if session.cwd() != Some(cwd) || !session.has_activity() {
            continue;
        }
        if interactive_only && !session.interactive() {
            continue;
        }
        sessions.push(session);
    }
    sort_by_asked(&mut sessions);
    Ok(sessions)
}

/// The most recently asked session started in `cwd`; the path `freehand resume` picks.
pub fn resolve_cwd(home: &Path, cwd: &Path, interactive_only: bool) -> Result<Option<PathBuf>> {
    Ok(for_cwd(home, cwd, interactive_only)?
        .into_iter()
        .next()
        .map(|session| session.dir))
}

/// Every session with a message or a model call, most recently asked first (`session.all_sessions`).
/// A directory counts when `session.json` exists there, symlinks followed; `trash/` is outside the
/// scan, and a `.trashed-at` marker left inside a not-yet-moved directory still lists.
pub fn all_sessions(home: &Path) -> Result<Vec<Session>> {
    let mut sessions = Vec::new();
    for dir in session_dirs(home)? {
        if !dir.join("session.json").exists() {
            continue;
        }
        let session = match load(&dir) {
            Ok(session) => session,
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if session.has_activity() {
            sessions.push(session);
        }
    }
    sort_by_asked(&mut sessions);
    Ok(sessions)
}

/// A sidebar project's live sessions (`Hub.projects`): interactive sessions whose project path is
/// `project` (`None` for No project), pinned first and each part newest first. Archived sessions are
/// counted and left out; the count is returned with the live rows.
pub fn project_sessions(home: &Path, project: Option<&str>) -> Result<(Vec<Session>, usize)> {
    let mut live = Vec::new();
    let mut archived = 0;
    for session in all_sessions(home)? {
        if !session.interactive() || session.project_path() != project {
            continue;
        }
        if session.archived() {
            archived += 1;
        } else {
            live.push(session);
        }
    }
    sort_pinned_first(&mut live);
    Ok((live, archived))
}

/// The browser's archived view: interactive archived sessions for `project`, newest first.
pub fn archived_sessions(home: &Path, project: Option<&str>) -> Result<Vec<Session>> {
    Ok(all_sessions(home)?
        .into_iter()
        .filter(|session| {
            session.archived() && session.interactive() && session.project_path() == project
        })
        .collect())
}

/// The sidebar's pinned block: interactive pinned sessions that are not archived, newest first.
pub fn pinned_sessions(home: &Path) -> Result<Vec<Session>> {
    Ok(all_sessions(home)?
        .into_iter()
        .filter(|session| session.interactive() && session.pinned() && !session.archived())
        .collect())
}

/// Sort by last asked time, newest first; stable, as Python's `sorted(..., reverse=True)` is.
pub fn sort_by_asked(sessions: &mut [Session]) {
    sessions.sort_by(|left, right| right.asked.total_cmp(&left.asked));
}

/// Move pinned sessions first, keeping the asked order inside each part (`Hub.projects`).
pub fn sort_pinned_first(sessions: &mut [Session]) {
    sessions.sort_by_key(|session| !session.pinned());
}

/// Rename a session in its session.json, keeping every field it already has (`session.set_title`).
pub fn set_title(dir: &Path, title: &str) -> Result<()> {
    update(dir, |record| {
        record.insert("title".to_owned(), Value::String(title.to_owned()));
    })
}

/// Pin or archive a session in its session.json, keeping every field this module does not know
/// (`Hub.flag`). Archiving also removes the pin.
pub fn set_flag(dir: &Path, flag: Flag, on: bool) -> Result<()> {
    update(dir, |record| {
        if on {
            record.insert(flag.key().to_owned(), Value::Bool(true));
        } else {
            record.remove(flag.key());
        }
        if flag == Flag::Archived && on {
            record.remove("pinned");
        }
    })
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Keep a missing `project` field distinguishable from an explicit null, so a No project record is
/// not turned back into a project session when it is saved.
fn present<'de, D, T>(deserializer: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// The person's first words in the session, without the context block that precedes them
/// (`session.first_user_text`). Only the current `transcript.json` is read; a missing or corrupt file
/// yields an empty string and the last-good copy is never consulted.
pub fn first_user_text(dir: &Path) -> String {
    let Ok(bytes) = fs::read(dir.join("transcript.json")) else {
        return String::new();
    };
    let Ok(Value::Object(document)) = serde_json::from_slice::<Value>(&bytes) else {
        return String::new();
    };
    let Some(Value::Array(items)) = document.get("items") else {
        return String::new();
    };
    for item in items {
        let Some(item) = item.as_object() else {
            continue;
        };
        if item.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        // Chat Completions keeps a message without images as a bare string, the other APIs as parts.
        let text = match item.get("content") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|part| part.as_object()?.get("text")?.as_str())
                .collect(),
            _ => String::new(),
        };
        if text.trim().is_empty() {
            return String::new();
        }
        let text = text
            .rsplit_once("</context>")
            .map_or(text.as_str(), |(_, words)| words);
        let line = first_line(text.trim());
        return if line.is_empty() {
            String::new()
        } else {
            clip_title(line, 80)
        };
    }
    String::new()
}

/// A first line too long to be a title, ended at a word with an ellipsis (`session.clip_title`).
/// Lengths count Unicode code points, as Python's `len` does, not UTF-8 bytes.
pub fn clip_title(line: &str, limit: usize) -> String {
    if line.chars().count() <= limit {
        return line.to_owned();
    }
    let cut: String = line.chars().take(limit.saturating_sub(1)).collect();
    let space = cut
        .char_indices()
        .rev()
        .find(|(_, character)| *character == ' ')
        .map(|(index, _)| index);
    let cut = match space {
        Some(index) if cut[..index].chars().count() > limit / 2 => &cut[..index],
        _ => cut.as_str(),
    };
    format!("{}…", cut.trim_end_matches([' ', ',', ';', ':', '-']))
}

/// Python's `str.splitlines`: the first line ends at any of its line boundaries.
fn first_line(text: &str) -> &str {
    let end = text
        .find(|character| {
            matches!(
                character,
                '\n' | '\r'
                    | '\u{000b}'
                    | '\u{000c}'
                    | '\u{001c}'
                    | '\u{001d}'
                    | '\u{001e}'
                    | '\u{0085}'
                    | '\u{2028}'
                    | '\u{2029}'
            )
        })
        .unwrap_or(text.len());
    &text[..end]
}

fn messages(dir: &Path) -> Result<(bool, f64)> {
    let path = dir.join("messages.json");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((false, 0.0)),
        Err(error) => return Err(error.into()),
    };
    let Ok(Value::Array(records)) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok((false, 0.0));
    };
    match records.last() {
        Some(Value::Object(last)) => match last.get("time").and_then(Value::as_f64) {
            Some(time) => Ok((true, time)),
            None => Ok((false, 0.0)),
        },
        _ => Ok((false, 0.0)),
    }
}

fn modified(path: &Path) -> Result<f64> {
    let time = fs::metadata(path)?.modified()?;
    Ok(time.duration_since(UNIX_EPOCH).map_or_else(
        |error| -error.duration().as_secs_f64(),
        |age| age.as_secs_f64(),
    ))
}

/// Every directory under `<home>/sessions`, including dot-prefixed, symlinked, metadata-less and
/// `.trashed-at` ones; `is_dir` follows symlinks as Python's `Path.is_dir` does. `trash/` is not here.
fn session_dirs(home: &Path) -> Result<Vec<PathBuf>> {
    let root = sessions_dir(home);
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut dirs = Vec::new();
    for entry in fs::read_dir(&root)? {
        let dir = entry?.path();
        if dir.is_dir() {
            dirs.push(dir);
        }
    }
    Ok(dirs)
}

fn read_record(dir: &Path) -> Result<Map<String, Value>> {
    match serde_json::from_slice::<Value>(&fs::read(dir.join("session.json"))?)? {
        Value::Object(record) => Ok(record),
        _ => Err(Error::InvalidArgument(
            "session.json must hold a JSON object",
        )),
    }
}

fn update(dir: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> Result<()> {
    let mut record = read_record(dir)?;
    change(&mut record);
    write_json(&dir.join("session.json"), &record)
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut bytes = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut bytes, PrettyFormatter::with_indent(b" "));
    value.serialize(&mut serializer)?;
    bytes.push(b'\n');
    fs::write(path, bytes)?;
    Ok(())
}

/// `session.create`'s local `%Y-%m-%dT%H:%M:%S%z`.
fn timestamp() -> String {
    chrono::Local::now()
        .format("%Y-%m-%dT%H:%M:%S%z")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    const ID: &str = "20260101-000000-abc123";

    fn home() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn put(path: &Path, value: Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
    }

    fn session(home: &Path, id: &str, meta: Value) -> PathBuf {
        let dir = sessions_dir(home).join(id);
        put(&dir.join("session.json"), meta);
        dir
    }

    fn record(dir: &Path) -> Value {
        serde_json::from_slice(&fs::read(dir.join("session.json")).unwrap()).unwrap()
    }

    fn ids(sessions: &[Session]) -> Vec<&str> {
        sessions.iter().map(|session| session.id.as_str()).collect()
    }

    fn age(path: &Path, seconds: u64) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }

    fn close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 0.001, "{actual} != {expected}");
    }

    #[test]
    fn reads_the_generated_legacy_profile() {
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/legacy_profile/home");
        let dir = sessions_dir(&home).join(ID);
        let session = load(&dir).unwrap();
        assert_eq!(session.id, ID);
        assert_eq!(session.cwd(), Some("/fixture/project"));
        assert_eq!(session.project_path(), Some("/fixture/project"));
        assert_eq!(
            session.meta.created.as_deref(),
            Some("2026-01-01T00:00:00+0000")
        );
        assert!(!session.interactive());
        assert_eq!(session.turns, 2);
        assert!(!session.has_messages);
        assert_eq!(session.title(), "Create the fixture note.");
        assert!(session.asked > 0.0);

        assert_eq!(ids(&all_sessions(&home).unwrap()), [ID]);
        assert_eq!(resolve(&home, ID).unwrap().as_deref(), Some(dir.as_path()));
        assert_eq!(
            resolve(&home, "20260101").unwrap().as_deref(),
            Some(dir.as_path())
        );
        assert!(
            for_cwd(&home, Path::new("/fixture/project"), true)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            for_cwd(&home, Path::new("/fixture/project"), false)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn discovery_matches_python_including_hidden_symlinked_and_marked() {
        let home = home();
        let root = sessions_dir(home.path());

        let live = session(
            home.path(),
            "20260101-000000-aaaaaa",
            json!({"id": "20260101-000000-aaaaaa", "cwd": "/work", "project": "/work", "interactive": true}),
        );
        put(&live.join("messages.json"), json!([{"time": 10}]));

        let archived = session(
            home.path(),
            "20260101-000000-bbbbbb",
            json!({"cwd": "/work", "project": "/work", "interactive": true}),
        );
        set_flag(&archived, Flag::Archived, true).unwrap();
        put(&archived.join("messages.json"), json!([{"time": 30}]));

        let headless = session(
            home.path(),
            "20260101-000000-ababab",
            json!({"cwd": "/work", "project": "/work", "interactive": false}),
        );
        put(&headless.join("messages.json"), json!([{"time": 5}]));

        let malformed = session(
            home.path(),
            "20260101-000000-eeeeee",
            json!("not an object"),
        );
        put(&malformed.join("messages.json"), json!([{"time": 20}]));

        let hidden = session(
            home.path(),
            ".hidden",
            json!({"cwd": "/work", "interactive": true}),
        );
        put(&hidden.join("messages.json"), json!([{"time": 99}]));

        let deleted = root.join("20260101-000000-ffffff");
        fs::create_dir_all(&deleted).unwrap();
        put(&deleted.join("messages.json"), json!([{"time": 98}]));

        let marked = session(
            home.path(),
            "20260101-000000-dddddd",
            json!({"cwd": "/work", "interactive": true}),
        );
        fs::write(marked.join(TRASHED_AT), b"").unwrap();
        put(&marked.join("messages.json"), json!([{"time": 97}]));

        let trashed = home.path().join("trash").join("20260101-000000-111111");
        put(
            &trashed.join("session.json"),
            json!({"cwd": "/work", "interactive": true}),
        );
        put(&trashed.join("messages.json"), json!([{"time": 96}]));

        fs::write(root.join("README"), b"not a session").unwrap();
        #[cfg(unix)]
        let linked = root.join("20260101-000000-222222");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&live, &linked).unwrap();
        // find() checks only is_dir and the name prefix; exact names get no preference.
        let exact = root.join("abc");
        fs::create_dir_all(&exact).unwrap();
        let longer = root.join("abcd");
        fs::create_dir_all(&longer).unwrap();

        let all = all_sessions(home.path()).unwrap();
        // Hidden, symlinked and .trashed-at directories list; metadata-less and malformed records do not.
        assert_eq!(all.len(), 6);
        assert_eq!(all[0].dir, hidden);
        assert_eq!(all[1].dir, marked);
        assert_eq!(all[2].dir, archived);
        assert!(all[3..5].iter().all(|session| session.asked == 10.0));
        assert_eq!(all[5].dir, headless);
        assert!(all.iter().any(|session| session.dir == live));
        #[cfg(unix)]
        assert!(all.iter().any(|session| session.dir == linked));
        assert!(all.iter().all(|session| session.dir != malformed));
        assert!(all.iter().all(|session| session.dir != deleted));
        assert!(all.iter().all(|session| session.dir != trashed));
        let corrupt = load(&malformed).unwrap();
        assert_eq!(corrupt.cwd(), None);
        assert_eq!(corrupt.turns, 0);
        assert!(!corrupt.has_messages);
        assert!(corrupt.title().is_empty());

        assert_eq!(
            resolve(home.path(), "20260101-000000-aa")
                .unwrap()
                .as_deref(),
            Some(live.as_path())
        );
        assert_eq!(
            resolve(home.path(), "20260101-000000-aaaaaa").unwrap(),
            Some(live.clone())
        );
        assert_eq!(resolve(home.path(), "20260101-000000-a").unwrap(), None);
        assert_eq!(
            resolve(home.path(), ".hidden").unwrap(),
            Some(hidden.clone())
        );
        assert_eq!(
            resolve(home.path(), "20260101-000000-f").unwrap(),
            Some(deleted.clone())
        );
        assert_eq!(
            resolve(home.path(), "20260101-000000-d").unwrap(),
            Some(marked.clone())
        );
        assert_eq!(resolve(home.path(), "20260101-000000-1").unwrap(), None);
        #[cfg(unix)]
        assert_eq!(
            resolve(home.path(), "20260101-000000-2").unwrap(),
            Some(linked.clone())
        );
        assert_eq!(resolve(home.path(), "abc").unwrap(), None);
        assert_eq!(resolve(home.path(), "abcd").unwrap(), Some(longer.clone()));

        let interactive = for_cwd(home.path(), Path::new("/work"), true).unwrap();
        assert_eq!(interactive.len(), 5);
        assert_eq!(interactive[0].dir, hidden);
        assert_eq!(interactive[1].dir, marked);
        assert_eq!(interactive[2].dir, archived);
        assert!(interactive[3..].iter().all(|session| session.asked == 10.0));
        let every = for_cwd(home.path(), Path::new("/work"), false).unwrap();
        assert_eq!(every.len(), 6);
        assert_eq!(every[5].dir, headless);
        assert_eq!(
            resolve_cwd(home.path(), Path::new("/work"), true).unwrap(),
            Some(hidden.clone())
        );
    }

    #[test]
    fn metadata_turns_asked_and_updated_follow_python() {
        let home = home();
        let dir = session(home.path(), "record", json!({"cwd": "/work"}));
        put(&dir.join(".state").join("meta.json"), json!({"turn": 3}));
        put(
            &dir.join("messages.json"),
            json!([{"time": 0}, {"time": 50.5}]),
        );
        age(&dir.join("session.json"), 1_000);
        age(&dir.join(".state").join("meta.json"), 2_000);

        let loaded = load(&dir).unwrap();
        assert_eq!(loaded.turns, 3);
        assert!(loaded.has_messages);
        close(loaded.asked, 50.5);
        close(loaded.updated, 2_000.0);

        // An empty state is falsy in Python, so the record's mtime is the activity time.
        let empty = session(home.path(), "empty", json!({"cwd": "/work"}));
        put(&empty.join(".state").join("meta.json"), json!({}));
        age(&empty.join("session.json"), 1_100);
        age(&empty.join(".state").join("meta.json"), 2_100);
        close(load(&empty).unwrap().updated, 1_100.0);

        // Time zero still means a message was sent, but the list falls back to the update time.
        let zero = session(home.path(), "zero", json!({"cwd": "/work"}));
        put(&zero.join("messages.json"), json!([{"time": 0}]));
        age(&zero.join("session.json"), 1_200);
        let loaded = load(&zero).unwrap();
        assert!(loaded.has_messages);
        close(loaded.asked, 1_200.0);

        // A malformed last record is not a message; a malformed state is an empty one.
        let broken = session(home.path(), "broken", json!({"cwd": "/work"}));
        put(
            &broken.join("messages.json"),
            json!([{"time": 7}, {"text": "no time"}]),
        );
        put(
            &broken.join(".state").join("meta.json"),
            json!("not an object"),
        );
        age(&broken.join("session.json"), 1_300);
        let loaded = load(&broken).unwrap();
        assert!(!loaded.has_messages);
        assert_eq!(loaded.turns, 0);
        close(loaded.asked, 1_300.0);
        close(loaded.updated, 1_300.0);

        // Invalid JSON is not an activity record.
        let invalid = session(home.path(), "invalid", json!({"cwd": "/work"}));
        fs::write(invalid.join("messages.json"), b"{not json").unwrap();
        assert!(!load(&invalid).unwrap().has_messages);
    }

    #[test]
    fn invalid_record_shapes_do_not_hide_healthy_sessions() {
        let home = home();
        let healthy = session(
            home.path(),
            ID,
            json!({"cwd": "/work", "interactive": true}),
        );
        put(
            &healthy.join(".state").join("meta.json"),
            json!({"turn": 1}),
        );
        for (name, value) in [
            ("null", Value::Null),
            ("array", json!([])),
            ("string", json!("broken")),
            ("number", json!(42)),
        ] {
            let dir = session(home.path(), name, value);
            put(&dir.join("messages.json"), json!([{"time": 1}]));
        }
        assert_eq!(ids(&all_sessions(home.path()).unwrap()), [ID]);
    }

    #[test]
    fn invalid_runtime_metadata_keeps_a_session_available() {
        let home = home();
        let dir = session(
            home.path(),
            ID,
            json!({"cwd": "/work", "interactive": true, "title": "Saved"}),
        );
        put(&dir.join("messages.json"), json!([{"time": 1}]));
        for bad in [Value::Null, json!([]), json!("broken"), json!(42)] {
            put(&dir.join(".state").join("meta.json"), bad);
            let loaded = load(&dir).unwrap();
            assert_eq!(loaded.title(), "Saved");
            assert!(loaded.state.is_empty());
            assert!(loaded.has_messages);
            assert!(
                all_sessions(home.path())
                    .unwrap()
                    .iter()
                    .any(|session| session.dir == dir)
            );
        }
    }

    #[test]
    fn mutations_keep_unknown_fields_and_an_explicit_null_project() {
        let home = home();
        let dir = session(
            home.path(),
            "record",
            json!({
                "id": "record", "cwd": "/work", "project": null, "interactive": true,
                "future": {"nested": [1, 2]}, "unknown": 7,
                "worktree": {"branch": "fh/x", "base": "main", "future": "kept"}
            }),
        );
        put(&dir.join(".state").join("meta.json"), json!({"turn": 1}));
        put(&dir.join("messages.json"), json!([{"time": 9}]));

        set_title(&dir, "renamed").unwrap();
        set_flag(&dir, Flag::Pinned, true).unwrap();
        let raw = record(&dir);
        assert_eq!(raw["title"], "renamed");
        assert_eq!(raw["pinned"], true);
        assert_eq!(raw["project"], Value::Null);
        assert_eq!(raw["future"], json!({"nested": [1, 2]}));
        assert_eq!(raw["worktree"]["future"], "kept");
        let loaded = load(&dir).unwrap();
        assert_eq!(loaded.project_path(), None);
        assert_eq!(loaded.title(), "renamed");
        assert!(loaded.pinned());
        assert_eq!(
            loaded.meta.worktree.as_ref().unwrap().extra["future"],
            json!("kept")
        );

        set_flag(&dir, Flag::Archived, true).unwrap();
        let raw = record(&dir);
        assert_eq!(raw["archived"], true);
        assert!(raw.get("pinned").is_none());
        assert_eq!(raw["unknown"], 7);

        set_flag(&dir, Flag::Archived, false).unwrap();
        let raw = record(&dir);
        assert!(raw.get("archived").is_none());
        assert!(raw.get("pinned").is_none());
        assert_eq!(raw["future"], json!({"nested": [1, 2]}));

        let mut saved = load(&dir).unwrap();
        saved.meta.title = Some("saved".to_owned());
        save(&dir, &saved.meta).unwrap();
        let raw = record(&dir);
        assert_eq!(raw["title"], "saved");
        assert_eq!(raw["project"], Value::Null);
        assert_eq!(raw["future"], json!({"nested": [1, 2]}));
        assert_eq!(raw["worktree"]["future"], "kept");
    }

    #[test]
    fn a_missing_project_field_falls_back_to_cwd_but_null_does_not() {
        let home = home();
        let old = session(home.path(), "old", json!({"cwd": "/work"}));
        assert_eq!(load(&old).unwrap().project_path(), Some("/work"));

        let loose = session(
            home.path(),
            "loose",
            json!({"cwd": "/workspaces/loose", "project": null}),
        );
        assert_eq!(load(&loose).unwrap().project_path(), None);

        let project = session(
            home.path(),
            "project",
            json!({"cwd": "/p", "project": "/p"}),
        );
        assert_eq!(load(&project).unwrap().project_path(), Some("/p"));
    }

    #[test]
    fn titles_fall_back_to_the_current_transcript_and_ignore_last_good() {
        let home = home();
        let dir = session(home.path(), "title", json!({"cwd": "/work"}));
        put(
            &dir.join("transcript.json"),
            json!({"items": [
                {"role": "assistant", "content": [{"text": "not this"}]},
                {"role": "user", "content": "<context>ignored</context>\n\n  First words  \nsecond"}
            ]}),
        );
        assert_eq!(first_user_text(&dir), "First words  ");
        assert_eq!(load(&dir).unwrap().title(), "First words  ");

        // The fallback clips by code point through load, not only in clip_title.
        let long = format!("<context>x</context>\n\n{}", "ж".repeat(81));
        put(
            &dir.join("transcript.json"),
            json!({"items": [{"role": "user", "content": long}]}),
        );
        let clipped = load(&dir).unwrap().title().to_owned();
        assert_eq!(clipped.chars().count(), 80);
        assert!(clipped.ends_with('…'));

        // A stored title wins; an empty stored title falls back, as Python's `or` does.
        put(
            &dir.join("session.json"),
            json!({"cwd": "/work", "title": "Stored"}),
        );
        assert_eq!(load(&dir).unwrap().title(), "Stored");
        put(
            &dir.join("session.json"),
            json!({"cwd": "/work", "title": ""}),
        );
        assert_eq!(load(&dir).unwrap().title(), clipped.as_str());

        // Corrupt current transcript: no title, and the last-good copy is never consulted.
        let corrupt = session(home.path(), "corrupt", json!({"cwd": "/work"}));
        fs::write(corrupt.join("transcript.json"), b"{not json").unwrap();
        put(
            &corrupt.join(".state").join("transcript.last_good.json"),
            json!({"items": [{"role": "user", "content": "from last good"}]}),
        );
        assert_eq!(first_user_text(&corrupt), "");
        assert_eq!(load(&corrupt).unwrap().title(), "");

        // A blank first user item stops the search, as Python returns there.
        let blank = session(home.path(), "blank", json!({"cwd": "/work"}));
        put(
            &blank.join("transcript.json"),
            json!({"items": [
                {"role": "user", "content": [{"text": "   "}]},
                {"role": "user", "content": "later"}
            ]}),
        );
        assert_eq!(first_user_text(&blank), "");
    }

    #[test]
    fn clip_title_counts_unicode_code_points() {
        let eighty = "ж".repeat(80);
        assert_eq!(clip_title(&eighty, 80), eighty);
        let clipped = clip_title(&"ж".repeat(81), 80);
        assert_eq!(clipped.chars().count(), 80);
        assert_eq!(clipped.trim_end_matches('…').chars().count(), 79);
        assert!(clipped.ends_with('…'));

        let words = "word ".repeat(20);
        assert_eq!(
            clip_title(&words, 80),
            format!("{}…", "word ".repeat(14) + "word")
        );

        // A space at code point 30 must not be used just because its byte offset is 60.
        let mixed = format!("{} {}", "ж".repeat(30), "z".repeat(60));
        assert_eq!(
            clip_title(&mixed, 80),
            format!("{}…", mixed.chars().take(79).collect::<String>())
        );
    }

    #[test]
    fn record_id_wins_over_directory_name() {
        let home = home();
        let stored = session(
            home.path(),
            "directory-name",
            json!({"id": "stored-id", "cwd": "/work"}),
        );
        assert_eq!(load(&stored).unwrap().id, "stored-id");
        let fallback = session(home.path(), "only-directory", json!({"cwd": "/work"}));
        assert_eq!(load(&fallback).unwrap().id, "only-directory");
    }

    #[test]
    fn creates_a_compatible_record_and_refuses_duplicates() {
        let home = home();
        let meta = SessionMeta::new(ID, "/work", Some("/work".to_owned()), true);
        let dir = create(home.path(), &meta).unwrap();
        assert_eq!(dir, sessions_dir(home.path()).join(ID));

        let raw = record(&dir);
        assert_eq!(raw["id"], ID);
        assert_eq!(raw["cwd"], "/work");
        assert_eq!(raw["project"], "/work");
        assert_eq!(raw["interactive"], true);
        let created = raw["created"].as_str().unwrap();
        let parsed = chrono::DateTime::parse_from_str(created, "%Y-%m-%dT%H:%M:%S%z").unwrap();
        assert_eq!(
            parsed.offset().local_minus_utc(),
            chrono::Local::now().offset().local_minus_utc()
        );
        assert!(all_sessions(home.path()).unwrap().is_empty());

        let loose = SessionMeta::new("loose", "/workspaces/loose", None, true);
        let loose_dir = create(home.path(), &loose).unwrap();
        assert_eq!(record(&loose_dir)["project"], Value::Null);
        assert_eq!(load(&loose_dir).unwrap().project_path(), None);

        // A hand-built record still gets the creation time Python always writes.
        let hand = SessionMeta {
            id: Some("hand".to_owned()),
            cwd: Some("/hand".to_owned()),
            ..SessionMeta::default()
        };
        let hand_dir = create(home.path(), &hand).unwrap();
        assert!(record(&hand_dir)["created"].is_string());

        let error = create(home.path(), &meta).unwrap_err();
        assert!(matches!(error, Error::Io(error) if error.kind() == io::ErrorKind::AlreadyExists));
        for bad in ["../escape", ".hidden"] {
            let bad = SessionMeta::new(bad, "/work", None, true);
            assert!(matches!(
                create(home.path(), &bad),
                Err(Error::InvalidArgument(_))
            ));
        }
        assert!(matches!(
            create(home.path(), &SessionMeta::default()),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn project_lists_pin_archive_and_sort_like_the_sidebar() {
        let home = home();

        fn listed(home: &Path, id: &str, time: u64, meta: Value) -> PathBuf {
            let dir = session(home, id, meta);
            put(&dir.join("messages.json"), json!([{"time": time}]));
            dir
        }

        listed(
            home.path(),
            "oldest",
            10,
            json!({"cwd": "/work", "project": "/work", "interactive": true, "pinned": true}),
        );
        let middle = listed(
            home.path(),
            "middle",
            20,
            json!({"cwd": "/work", "project": "/work", "interactive": true}),
        );
        set_flag(&middle, Flag::Archived, true).unwrap();
        listed(
            home.path(),
            "late",
            25,
            json!({"cwd": "/work", "project": "/work", "interactive": true}),
        );
        let newest = listed(
            home.path(),
            "newest",
            30,
            json!({"cwd": "/work", "project": "/work", "interactive": true, "pinned": true}),
        );
        listed(
            home.path(),
            "loose",
            40,
            json!({"cwd": "/workspaces/loose", "project": null, "interactive": true}),
        );
        listed(
            home.path(),
            "headless",
            50,
            json!({"cwd": "/work", "project": "/work", "interactive": false}),
        );

        let all = all_sessions(home.path()).unwrap();
        assert_eq!(
            ids(&all),
            ["headless", "loose", "newest", "late", "middle", "oldest"]
        );
        assert_eq!(
            resolve_cwd(home.path(), Path::new("/work"), true).unwrap(),
            Some(newest.clone())
        );

        let (live, archived) = project_sessions(home.path(), Some("/work")).unwrap();
        assert_eq!(archived, 1);
        assert_eq!(ids(&live), ["newest", "oldest", "late"]);
        assert_eq!(
            ids(&archived_sessions(home.path(), Some("/work")).unwrap()),
            ["middle"]
        );

        let (no_project, archived) = project_sessions(home.path(), None).unwrap();
        assert_eq!(archived, 0);
        assert_eq!(ids(&no_project), ["loose"]);

        assert_eq!(
            ids(&pinned_sessions(home.path()).unwrap()),
            ["newest", "oldest"]
        );
    }
}
