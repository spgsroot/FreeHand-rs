//! Human-side UI state, independent of the HTTP port. Never part of a model's context.
//!
//! Rust port of `freehand/workbench_state.py`. The SQLite schema, the `\x1f`-separated revision keys,
//! the per-draft merge rules and the limits are kept compatible with the Python module, so a database
//! written by either implementation can be read and continued by the other. Draft JSON keeps Python's
//! json.dumps separators (", " and ": "), so both byte limits count the same bytes.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde_json::ser::{Formatter, Serializer};

/// Keys that do not need the `freehand.` prefix.
const KEYS: [&str; 8] = [
    "folded", "next", "theme", "sidebar", "drawer", "codeWrap", "wide", "noside",
];
/// Largest single string value, in UTF-8 bytes.
const LIMIT: usize = 48_000_000;
/// Largest sum of all stored values, in bytes.
const TOTAL_LIMIT: i64 = 96_000_000;
/// Longest client identifier and key, in Unicode code points (Python counts code points, not bytes).
const CLIENT_MAX_CHARS: usize = 80;
const KEY_MAX_CHARS: usize = 200;

#[derive(Debug)]
pub enum Error {
    /// The request itself is malformed: caller should answer 400, not 500.
    InvalidArgument(&'static str),
    Io(std::io::Error),
    Sqlite(rusqlite::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidArgument(message) => f.write_str(message),
            Error::Io(error) => write!(f, "I/O error: {error}"),
            Error::Sqlite(error) => write!(f, "SQLite error: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::InvalidArgument(_) => None,
            Error::Io(error) => Some(error),
            Error::Sqlite(error) => Some(error),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Error::Sqlite(error)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Create the home 0700 for the owner at creation, and never re-permission one that already exists.
fn create_home(home: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(home)
}

fn open(home: &Path) -> Result<Connection> {
    create_home(home)?;
    let path = home.join("workbench.sqlite3");
    // Create the file 0600 before SQLite can write: letting SQLite create it would publish bytes under the umask.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            // Never truncate: an existing database must survive; mode applies only to a new file.
            .truncate(false)
            .mode(0o600)
            .open(&path)?;
    }
    let db = Connection::open(&path)?;
    db.busy_timeout(Duration::from_secs(10))?;
    // Tighten a database left by an older or concurrent process, as the Python module does on every connect.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    db.execute(
        "CREATE TABLE IF NOT EXISTS ui (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        [],
    )?;
    db.execute(
        "CREATE TABLE IF NOT EXISTS revisions (key TEXT, client TEXT, seq INTEGER, PRIMARY KEY (key, client))",
        [],
    )?;
    Ok(db)
}

// Spaces count toward the legacy byte limits. Emit them in the serializer rather than copying the draft.
struct DraftFormatter;

impl Formatter for DraftFormatter {
    fn begin_array_value<W: Write + ?Sized>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W: Write + ?Sized>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.begin_array_value(writer, first)
    }

    fn begin_object_value<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }
}

fn draft_json(merged: &serde_json::Map<String, serde_json::Value>) -> Result<String> {
    let mut buffer = Vec::new();
    merged
        .serialize(&mut Serializer::with_formatter(&mut buffer, DraftFormatter))
        .map_err(|_| Error::InvalidArgument("UI state is too large or invalid."))?;
    Ok(String::from_utf8(buffer).expect("JSON serializer emits UTF-8"))
}

/// The stored UI state, keyed exactly as the browser's localStorage keys.
pub fn read(home: &Path) -> Result<BTreeMap<String, String>> {
    let db = open(home)?;
    let mut statement = db.prepare("SELECT key, value FROM ui")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut state = BTreeMap::new();
    for row in rows {
        let (key, value) = row?;
        state.insert(key, value);
    }
    Ok(state)
}

/// Apply one client's changes atomically; an invalid value rolls back every write, revisions included.
///
/// `changes` keys are either `freehand.*` or one of `KEYS`. A JSON object value patches individual drafts: each
/// member is gated by its own `key + "\x1f" + name` revision, and `null` removes that draft. Any other value is
/// gated by `key` itself before it is validated. An empty `client` bypasses revisions (manual edits); a `seq` that
/// is not newer than the stored one is ignored. A value or serialized draft map over 48 MB is rejected, and the
/// whole store over 96 MB, with Python's JSON spacing counted in both.
pub fn patch(home: &Path, changes: &serde_json::Value, client: &str, seq: i64) -> Result<()> {
    let changes = changes
        .as_object()
        .ok_or(Error::InvalidArgument("Invalid UI state patch."))?;
    if changes.len() > 100 {
        return Err(Error::InvalidArgument("Invalid UI state patch."));
    }
    if client.chars().count() > CLIENT_MAX_CHARS || seq < 0 {
        return Err(Error::InvalidArgument("Invalid draft revision."));
    }

    let mut db = open(home)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (key, value) in changes {
        if key.chars().count() > KEY_MAX_CHARS
            || (!key.starts_with("freehand.") && !KEYS.contains(&key.as_str()))
        {
            return Err(Error::InvalidArgument("Unknown UI state key."));
        }
        match value {
            serde_json::Value::Object(items) => {
                // Patch individual drafts, not the whole dictionary: two tabs can save different sessions safely.
                let old: Option<String> = tx
                    .query_row("SELECT value FROM ui WHERE key = ?1", [key], |row| {
                        row.get(0)
                    })
                    .optional()?;
                let mut merged = match old {
                    Some(text) => match serde_json::from_str::<serde_json::Value>(&text) {
                        Ok(serde_json::Value::Object(map)) => map,
                        _ => serde_json::Map::new(),
                    },
                    None => serde_json::Map::new(),
                };
                for (name, item) in items {
                    if !newer(&tx, &format!("{key}\u{1f}{name}"), client, seq)? {
                        continue;
                    }
                    if item.is_null() {
                        merged.remove(name);
                    } else {
                        merged.insert(name.clone(), item.clone());
                    }
                }
                let text = draft_json(&merged)?;
                if text.len() > LIMIT {
                    return Err(Error::InvalidArgument("UI state is too large or invalid."));
                }
                tx.execute(
                    "INSERT OR REPLACE INTO ui VALUES (?1, ?2)",
                    params![key, text],
                )?;
            }
            other => {
                // Python checks the revision before validating, so a stale client's bad value is a no-op.
                if !newer(&tx, key, client, seq)? {
                    continue;
                }
                match other {
                    serde_json::Value::Null => {
                        tx.execute("DELETE FROM ui WHERE key = ?1", [key])?;
                    }
                    serde_json::Value::String(text) if text.len() <= LIMIT => {
                        tx.execute(
                            "INSERT OR REPLACE INTO ui VALUES (?1, ?2)",
                            params![key, text],
                        )?;
                    }
                    _ => return Err(Error::InvalidArgument("UI state is too large or invalid.")),
                }
            }
        }
    }
    let total: i64 = tx.query_row(
        "SELECT COALESCE(SUM(length(CAST(value AS BLOB))), 0) FROM ui",
        [],
        |row| row.get(0),
    )?;
    if total > TOTAL_LIMIT {
        return Err(Error::InvalidArgument(
            "Saved drafts exceed 96 MB. Remove some attachments before saving more.",
        ));
    }
    tx.commit()?;
    Ok(())
}

/// Report whether this client's write is newer than the stored one, recording it when it is.
fn newer(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    client: &str,
    seq: i64,
) -> rusqlite::Result<bool> {
    if client.is_empty() {
        return Ok(true);
    }
    let old: Option<i64> = tx
        .query_row(
            "SELECT seq FROM revisions WHERE key = ?1 AND client = ?2",
            params![key, client],
            |row| row.get(0),
        )
        .optional()?;
    if old.is_some_and(|old| old >= seq) {
        return Ok(false);
    }
    tx.execute(
        "INSERT OR REPLACE INTO revisions VALUES (?1, ?2, ?3)",
        params![key, client, seq],
    )?;
    Ok(true)
}

/// Size of the database file, or zero before the first write. Does not create the home directory.
pub fn size(home: &Path) -> Result<u64> {
    match std::fs::metadata(home.join("workbench.sqlite3")) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(Error::Io(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct TempHome(PathBuf);

    impl TempHome {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "freehand-workbench-state-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            TempHome(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn drafts(home: &Path) -> serde_json::Value {
        serde_json::from_str(&read(home).unwrap()["freehand.drafts"]).unwrap()
    }

    #[test]
    fn round_trips_state_with_python_schema_and_draft_merges() {
        let home = TempHome::new();
        assert!(read(home.path()).unwrap().is_empty());
        patch(
            home.path(),
            &json!({"freehand.drafts": {"a": "first"}, "freehand.sideWidth": "333"}),
            "",
            0,
        )
        .unwrap();
        patch(
            home.path(),
            &json!({"freehand.drafts": {"b": "second"}}),
            "",
            0,
        )
        .unwrap();
        patch(
            home.path(),
            &json!({"freehand.drafts": {"a": "new"}}),
            "",
            0,
        )
        .unwrap();

        let state = read(home.path()).unwrap();
        assert_eq!(drafts(home.path()), json!({"a": "new", "b": "second"}));
        assert_eq!(state["freehand.drafts"], r#"{"a": "new", "b": "second"}"#);
        assert_eq!(state["freehand.sideWidth"], "333");

        patch(home.path(), &json!({"freehand.drafts": {"a": null}}), "", 0).unwrap();
        assert_eq!(drafts(home.path()), json!({"b": "second"}));
        patch(home.path(), &json!({"freehand.sideWidth": null}), "", 0).unwrap();
        assert!(
            !read(home.path())
                .unwrap()
                .contains_key("freehand.sideWidth")
        );

        let db = Connection::open(home.path().join("workbench.sqlite3")).unwrap();
        let mut info = db.prepare("PRAGMA table_info(ui)").unwrap();
        let columns: Vec<(String, String)> = info
            .query_map([], |row| Ok((row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(|row| row.unwrap())
            .collect();
        assert_eq!(
            columns,
            [
                ("key".to_owned(), "TEXT".to_owned()),
                ("value".to_owned(), "TEXT".to_owned())
            ]
        );
        let mut info = db.prepare("PRAGMA table_info(revisions)").unwrap();
        let columns: Vec<(String, String)> = info
            .query_map([], |row| Ok((row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(|row| row.unwrap())
            .collect();
        assert_eq!(
            columns,
            [
                ("key".to_owned(), "TEXT".to_owned()),
                ("client".to_owned(), "TEXT".to_owned()),
                ("seq".to_owned(), "INTEGER".to_owned())
            ]
        );
    }

    #[test]
    fn continues_a_database_written_by_the_python_module() {
        let home = TempHome::new();
        std::fs::create_dir_all(home.path()).unwrap();
        let db = Connection::open(home.path().join("workbench.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TABLE ui (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE revisions (key TEXT, client TEXT, seq INTEGER, PRIMARY KEY (key, client));",
        )
        .unwrap();
        // Python's json.dumps(ensure_ascii=False) leaves spaces and raw UTF-8 in the persisted text.
        db.execute(
            "INSERT INTO ui VALUES (?1, ?2)",
            params!["freehand.drafts", "{\"a\": \"first\"}"],
        )
        .unwrap();
        db.execute(
            "INSERT INTO revisions VALUES (?1, ?2, ?3)",
            params!["freehand.drafts\u{1f}a", "tab", 2],
        )
        .unwrap();
        db.execute(
            "INSERT INTO ui VALUES (?1, ?2)",
            params!["freehand.seen", "not json"],
        )
        .unwrap();
        drop(db);

        patch(
            home.path(),
            &json!({"freehand.drafts": {"a": "stale", "b": "второй"}, "freehand.seen": {"x": true}}),
            "tab",
            1,
        )
        .unwrap();

        assert_eq!(drafts(home.path()), json!({"a": "first", "b": "второй"}));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&read(home.path()).unwrap()["freehand.seen"])
                .unwrap(),
            json!({"x": true})
        );
        assert_eq!(
            read(home.path()).unwrap()["freehand.drafts"],
            r#"{"a": "first", "b": "второй"}"#
        );
        let db = Connection::open(home.path().join("workbench.sqlite3")).unwrap();
        let revisions: Vec<(String, String, i64)> = db
            .prepare("SELECT key, client, seq FROM revisions ORDER BY key")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(|row| row.unwrap())
            .collect();
        assert_eq!(
            revisions,
            [
                ("freehand.drafts\u{1f}a".to_owned(), "tab".to_owned(), 2),
                ("freehand.drafts\u{1f}b".to_owned(), "tab".to_owned(), 1),
                ("freehand.seen\u{1f}x".to_owned(), "tab".to_owned(), 1),
            ]
        );
    }

    #[test]
    fn invalid_value_rolls_back_values_and_revisions() {
        let home = TempHome::new();
        patch(
            home.path(),
            &json!({"freehand.drafts": {"A": "kept"}}),
            "tab",
            1,
        )
        .unwrap();
        let error = patch(
            home.path(),
            &json!({"freehand.drafts": {"A": "bad"}, "freehand.large": 123}),
            "tab",
            2,
        )
        .unwrap_err();
        assert!(matches!(
            error,
            Error::InvalidArgument("UI state is too large or invalid.")
        ));
        assert_eq!(drafts(home.path()), json!({"A": "kept"}));
        let db = Connection::open(home.path().join("workbench.sqlite3")).unwrap();
        let seq: i64 = db
            .query_row(
                "SELECT seq FROM revisions WHERE key = ?1 AND client = 'tab'",
                ["freehand.drafts\u{1f}A"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(seq, 1);
    }

    #[test]
    fn out_of_order_writes_cannot_replace_newer_drafts() {
        let home = TempHome::new();
        patch(
            home.path(),
            &json!({"freehand.drafts": {"A": "new"}}),
            "tab",
            2,
        )
        .unwrap();
        patch(
            home.path(),
            &json!({"freehand.drafts": {"A": "old", "B": "other"}}),
            "tab",
            1,
        )
        .unwrap();
        assert_eq!(drafts(home.path()), json!({"A": "new", "B": "other"}));
        patch(
            home.path(),
            &json!({"freehand.drafts": {"A": null}}),
            "tab",
            3,
        )
        .unwrap();
        patch(
            home.path(),
            &json!({"freehand.drafts": {"A": "new"}}),
            "tab",
            2,
        )
        .unwrap();
        assert_eq!(drafts(home.path()), json!({"B": "other"}));
    }

    #[test]
    fn stale_invalid_values_are_ignored_before_validation() {
        let home = TempHome::new();
        patch(home.path(), &json!({"freehand.x": "new"}), "tab", 2).unwrap();
        // Python checks newer() before deciding whether the value is usable: an old tab's bad unload is a no-op.
        patch(home.path(), &json!({"freehand.x": [1]}), "tab", 1).unwrap();
        patch(home.path(), &json!({"freehand.x": 123}), "tab", 1).unwrap();
        patch(home.path(), &json!({"freehand.x": null}), "tab", 1).unwrap();
        assert_eq!(read(home.path()).unwrap()["freehand.x"], "new");
    }

    #[test]
    fn draft_json_matches_python_separator_spacing() {
        let mut merged = serde_json::Map::new();
        merged.insert("a".to_owned(), json!("x, y: z"));
        merged.insert("b".to_owned(), json!({"c": [1, 2], "d": {"e": true}}));
        merged.insert("c".to_owned(), json!("say \"hi\", ok: \\ done"));
        assert_eq!(
            draft_json(&merged).unwrap(),
            r#"{"a": "x, y: z", "b": {"c": [1, 2], "d": {"e": true}}, "c": "say \"hi\", ok: \\ done"}"#
        );
    }

    #[test]
    fn spacing_counts_toward_the_byte_limit() {
        let mut merged = serde_json::Map::new();
        merged.insert("a".to_owned(), json!("x".repeat(64)));
        merged.insert("b".to_owned(), json!("y".repeat(64)));
        let compact = serde_json::to_string(&merged).unwrap();
        let spaced = draft_json(&merged).unwrap();
        // Scale the 48 MB cap down to the compact length: compact fits, Python-spaced does not.
        let scaled_limit = compact.len();
        assert!(spaced.len() > scaled_limit, "{compact} {spaced}");
    }

    #[test]
    fn argument_validation_matches_the_python_limits() {
        let home = TempHome::new();
        assert!(matches!(
            patch(home.path(), &json!([]), "", 0),
            Err(Error::InvalidArgument(_))
        ));
        assert!(matches!(
            patch(home.path(), &json!({}), &"я".repeat(81), 0),
            Err(Error::InvalidArgument("Invalid draft revision."))
        ));
        assert!(matches!(
            patch(home.path(), &json!({}), "", -1),
            Err(Error::InvalidArgument(_))
        ));
        let mut many = serde_json::Map::new();
        for index in 0..101 {
            many.insert(format!("freehand.k{index}"), json!("v"));
        }
        assert!(matches!(
            patch(home.path(), &serde_json::Value::Object(many), "", 0),
            Err(Error::InvalidArgument("Invalid UI state patch."))
        ));
        assert!(
            !home.path().exists(),
            "invalid arguments must not create the home directory"
        );

        // 200 Unicode code points is allowed, 201 is not, even though 200 Cyrillic letters are 400 UTF-8 bytes.
        let key = format!("freehand.{}", "я".repeat(191));
        patch(home.path(), &json!({key: "v"}), &"я".repeat(80), 0).unwrap();
        let key = format!("freehand.{}", "я".repeat(192));
        assert!(matches!(
            patch(home.path(), &json!({key: "v"}), "", 0),
            Err(Error::InvalidArgument("Unknown UI state key."))
        ));
        assert!(matches!(
            patch(home.path(), &json!({"not-a-preference": "x"}), "", 0),
            Err(Error::InvalidArgument("Unknown UI state key."))
        ));
        assert!(matches!(
            patch(home.path(), &json!({"freehand.bad": [1]}), "", 0),
            Err(Error::InvalidArgument("UI state is too large or invalid."))
        ));
    }

    #[test]
    fn aggregate_limit_rolls_back_the_whole_patch() {
        let home = TempHome::new();
        // Prefill more than 96 MB directly, as accumulated drafts would; one byte over is enough.
        {
            let db = open(home.path()).unwrap();
            db.execute(
                "INSERT INTO ui VALUES ('freehand.big', zeroblob(96000001))",
                [],
            )
            .unwrap();
        }
        let error = patch(home.path(), &json!({"freehand.small": "x"}), "tab", 1).unwrap_err();
        assert!(matches!(
            error,
            Error::InvalidArgument(
                "Saved drafts exceed 96 MB. Remove some attachments before saving more."
            )
        ));
        let db = open(home.path()).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM revisions WHERE key = 'freehand.small'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM ui WHERE key = 'freehand.small'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn oversized_merged_draft_rolls_back() {
        let home = TempHome::new();
        patch(
            home.path(),
            &json!({"freehand.drafts": {"kept": "yes"}}),
            "",
            0,
        )
        .unwrap();
        let error = patch(
            home.path(),
            &json!({"freehand.drafts": {"A": "界".repeat(LIMIT / 3)}}),
            "",
            0,
        )
        .unwrap_err();
        assert!(matches!(
            error,
            Error::InvalidArgument("UI state is too large or invalid.")
        ));
        assert_eq!(drafts(home.path()), json!({"kept": "yes"}));
    }

    #[test]
    fn size_does_not_create_the_database() {
        let home = TempHome::new();
        assert_eq!(size(home.path()).unwrap(), 0);
        assert!(!home.path().exists());
        patch(home.path(), &json!({"folded": "[]"}), "", 0).unwrap();
        let bytes = std::fs::metadata(home.path().join("workbench.sqlite3"))
            .unwrap()
            .len();
        assert!(bytes > 0);
        assert_eq!(size(home.path()).unwrap(), bytes);
    }

    #[cfg(unix)]
    #[test]
    fn new_home_is_0700_and_database_is_0600() {
        use std::os::unix::fs::PermissionsExt;
        let home = TempHome::new();
        read(home.path()).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(home.path()), 0o700);
        assert_eq!(mode(&home.path().join("workbench.sqlite3")), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_home_is_left_alone_but_an_existing_database_is_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let home = TempHome::new();
        std::fs::create_dir_all(home.path()).unwrap();
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = home.path().join("workbench.sqlite3");
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        read(home.path()).unwrap();

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode(home.path()),
            0o755,
            "an existing home is not re-permissioned"
        );
        assert_eq!(mode(&path), 0o600, "an existing database is tightened");
    }
}
