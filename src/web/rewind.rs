//! Snapshot checkpoints, changes and rewind for one web session.
//!
//! A turn's files are committed to the session's private snapshot store before its input is
//! appended, and the checkpoint's commit is written into `messages.json`; the end of the turn is
//! recorded after it, so undo and rewind can tell which files that turn owned. The routes that read
//! and restore those checkpoints live in [`super::live`]; this module keeps the storage rules and
//! the transcript/messages edits testable without HTTP.
//!
//! Rewind cuts the provider-native transcript at the item of the message and keeps the
//! `messages.json` prefix, so a legacy Python record and a native one are truncated the same way
//! and unknown fields survive. Only normal relative paths from the diff are ever given to a
//! restore; the handlers reject absolute and parent-relative names before they reach storage.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::runtime::config;
use crate::storage::history::{self, Entry};
use crate::storage::snapshots::{self, Change, Snapshots};
use crate::storage::{session_start, transcript};

#[derive(Debug)]
pub enum Error {
    /// The request asks for something this session cannot do: answer 409 as `ControlError` does.
    Refused(String),
    /// A local file could not be read or written: answer 500 with the detail.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Refused(message) | Error::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The snapshots and messages files of one session. Holds one [`Snapshots`] so a Git failure that
/// disables undo stays disabled for this session, as Python's controller keeps it.
pub struct Store {
    snapshots: Snapshots,
    dir: PathBuf,
    workdir: PathBuf,
}

impl Store {
    pub fn new(home: &Path, dir: &Path, cwd: &Path) -> Self {
        let workdir = config::load_config(dir)
            .ok()
            .and_then(|config| {
                config
                    .get("workdir")
                    .and_then(Value::as_str)
                    .filter(|path| !path.is_empty())
                    .map(PathBuf::from)
            })
            .filter(|_| dir.join("config.json").is_file())
            .unwrap_or_else(|| cwd.to_path_buf());
        Self {
            snapshots: Snapshots::new(home, dir, &workdir),
            dir: dir.to_path_buf(),
            workdir,
        }
    }

    /// The folder the files belong to: the session's configured `workdir`, or its cwd.
    pub fn workdir(&self) -> &Path {
        &self.workdir
    }

    pub fn disabled(&self) -> Option<String> {
        self.snapshots.disabled()
    }

    /// Commit the files as they are before a turn. A Git failure disables undo for this session and
    /// returns `None`, as `Snapshots.checkpoint` does.
    pub fn checkpoint(&self, label: &str) -> Result<Option<String>> {
        self.snapshots
            .checkpoint(label)
            .map_err(|error| Error::Failed(error.to_string()))
    }

    /// Record the end of a turn and return the diff the conversation shows for it.
    pub fn finish(&self, commit: &str) -> Result<snapshots::Diff> {
        let diff = self
            .snapshots
            .diff(commit, None, 0, "")
            .map_err(|error| Error::Failed(error.to_string()))?;
        self.snapshots
            .finish(commit, &diff.to)
            .map_err(|error| Error::Failed(error.to_string()))?;
        Ok(diff)
    }

    /// The changes drawer's data: the last checkpoint unless a commit is named.
    pub fn changes(&self, commit: Option<&str>, to: Option<&str>) -> Result<Value> {
        if let Some(reason) = self.snapshots.disabled() {
            return Ok(json!({"off": reason, "files": [], "patch": "", "label": ""}));
        }
        let (commit, label) = match commit.filter(|commit| !commit.is_empty()) {
            Some(commit) => (commit.to_owned(), String::new()),
            None => match self.snapshots.entries().last() {
                Some(entry) => (entry.commit.clone(), entry.label.clone()),
                None => return Ok(json!({"files": [], "patch": "", "label": ""})),
            },
        };
        match self.snapshots.diff(&commit, to, 400_000, "") {
            Ok(diff) => Ok(json!({
                "commit": diff.commit,
                "to": diff.to,
                "files": diff.files,
                "patch": diff.patch,
                "cut": diff.cut,
                "label": label,
            })),
            Err(_) => Err(Error::Refused(
                "The saved checkpoint for these changes could not be read, so they cannot be shown \
                 here. The Git panel still shows the folder's uncommitted changes."
                    .to_owned(),
            )),
        }
    }

    /// What a rewind would restore, with the same ownership checks but no writes.
    pub fn preview(&self, n: i64) -> Result<Value> {
        let shown = asked(&self.dir);
        let Some(n) = index(n, shown.len()) else {
            return Err(Error::Refused(
                "There is no such message to go back to.".to_owned(),
            ));
        };
        if let Some(reason) = self.snapshots.disabled() {
            return Ok(json!({"files": [], "off": reason}));
        }
        let records = session_start::messages(&self.dir);
        let offset = shown.len() as i64 - records.len() as i64;
        let record = records.get((n as i64 - offset) as usize);
        let Some(commit) = record
            .and_then(|record| record.get("commit"))
            .and_then(Value::as_str)
            .filter(|commit| !commit.is_empty())
        else {
            return Ok(json!({
                "files": [],
                "off": "No saved file checkpoint for this message.",
            }));
        };
        match self.snapshots.preview_restore_to(commit) {
            Ok(files) => Ok(json!({"files": files})),
            Err(error) => Ok(json!({"files": [], "off": error.to_string()})),
        }
    }

    /// Restore the last turn's files and drop its checkpoint.
    pub fn undo(&self) -> Result<Value> {
        if let Some(reason) = self.snapshots.disabled() {
            return Err(Error::Refused(reason));
        }
        let entries = self.snapshots.entries();
        let Some(last) = entries.last().cloned() else {
            return Err(Error::Refused(
                "Nothing to undo in this session.".to_owned(),
            ));
        };
        let (entry, done) = match self.snapshots.undo(true) {
            Ok(Some(found)) => found,
            Ok(None) => (last, Vec::new()),
            Err(error) => {
                return Err(Error::Refused(format!(
                    "The files could not be restored: {error}"
                )));
            }
        };
        Ok(json!({"label": entry.label, "files": files_json(&done)}))
    }

    /// Restore only the named files from the last turn; the checkpoint stays.
    pub fn revert(&self, paths: &[String]) -> Result<Value> {
        if let Some(reason) = self.snapshots.disabled() {
            return Err(Error::Refused(reason));
        }
        let entries = self.snapshots.entries();
        let Some(last) = entries.last() else {
            return Err(Error::Refused(
                "There is no checkpoint to put these files back to.".to_owned(),
            ));
        };
        match self.snapshots.restore_paths(&last.commit, paths) {
            Ok(done) => Ok(json!({"label": last.label, "files": files_json(&done)})),
            Err(error) => Err(Error::Refused(format!(
                "The files could not be restored: {error}"
            ))),
        }
    }

    /// Go back to before message `n`: its text for the input, the number of files put back, and
    /// whether the conversation was cut. `what` is `conversation`, `code` or `both`.
    pub fn rewind(&self, n: i64, what: &str) -> Result<Value> {
        if !matches!(what, "conversation" | "code" | "both") {
            return Err(Error::Refused(
                "There is no such message to go back to.".to_owned(),
            ));
        }
        let shown = asked(&self.dir);
        let Some(n) = index(n, shown.len()) else {
            return Err(Error::Refused(
                "There is no such message to go back to.".to_owned(),
            ));
        };
        let records = session_start::messages(&self.dir);
        let offset = shown.len() as i64 - records.len() as i64;
        let record = records.get((n as i64 - offset) as usize);
        let text = shown[n].clone();
        let firsts: Vec<String> = shown.iter().map(|text| first_line(text)).collect();
        let nth = firsts[..n]
            .iter()
            .filter(|line| **line == firsts[n])
            .count();
        let items = transcript::read_edit(&self.dir)
            .map_err(|error| Error::Failed(error.to_string()))?
            .map(|transcript| transcript.items)
            .unwrap_or_default();
        let cut = cut_point(&items, record, &text, nth);

        let mut changes: Vec<Change> = Vec::new();
        if self.snapshots.disabled().is_none()
            && let Some(commit) = record
                .and_then(|record| record.get("commit"))
                .and_then(Value::as_str)
                .filter(|commit| !commit.is_empty())
        {
            changes = self.snapshots.changes_since(commit).unwrap_or_default();
        }
        let talk = matches!(what, "conversation" | "both");
        let code = matches!(what, "code" | "both");
        if talk && cut.is_none() {
            return Err(Error::Refused(
                "A context edit took this message out of the transcript; only the files can go \
                 back."
                    .to_owned(),
            ));
        }
        if code && !talk && changes.is_empty() {
            return Err(Error::Refused(
                "The files have not changed since this message.".to_owned(),
            ));
        }
        if code
            && !changes.is_empty()
            && let Some(commit) = record
                .and_then(|record| record.get("commit"))
                .and_then(Value::as_str)
        {
            changes = self.snapshots.restore_to(commit, true).map_err(|error| {
                Error::Refused(format!("The files could not be restored: {error}"))
            })?;
        }
        if talk {
            let cut = cut.expect("checked above");
            let kept: Vec<_> = items.into_iter().take(cut).collect();
            transcript::save(&self.dir, &kept, true)
                .map_err(|error| Error::Failed(error.to_string()))?;
            super::live::journal(&self.dir, json!({"kind": "rewind", "users": n}));
            let keep = (n as i64 - offset).max(0) as usize;
            session_start::save_messages(&self.dir, &records[..keep.min(records.len())])
                .map_err(|error| Error::Failed(error.to_string()))?;
        }
        Ok(json!({
            "text": if talk { text } else { String::new() },
            "files": if code { changes.len() } else { 0 },
            "conversation": talk,
        }))
    }
}

/// The journal's user messages, oldest first: what a rewind names by number.
pub(crate) fn asked(dir: &Path) -> Vec<String> {
    history::timeline(dir)
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::User {
                text,
                queued: false,
                ..
            } => Some(text),
            _ => None,
        })
        .collect()
}

fn index(n: i64, len: usize) -> Option<usize> {
    usize::try_from(n).ok().filter(|n| *n < len)
}

/// The checkpoint label: the first line of the person's message, at most 80 characters.
pub fn label(text: &str) -> String {
    text.lines().next().unwrap_or("").chars().take(80).collect()
}

fn first_line(text: &str) -> String {
    text.trim().lines().next().unwrap_or("").to_owned()
}

/// Where the transcript goes back to: before the message's item. `None` when a context edit took
/// the message out of the transcript.
pub(crate) fn cut_point(
    items: &[crate::storage::transcript::Item],
    record: Option<&Value>,
    text: &str,
    nth: usize,
) -> Option<usize> {
    let snippet: String = text.trim().chars().take(200).collect();
    if snippet.is_empty() {
        return None;
    }
    let found: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| user_item_text(item).contains(&snippet))
        .map(|(index, _)| index)
        .collect();
    if let Some(at) = record
        .and_then(|record| record.get("items"))
        .and_then(Value::as_u64)
    {
        let at = at as usize;
        if found.iter().any(|index| *index >= at && *index <= at + 2) {
            return Some(at);
        }
    }
    found.get(nth.min(found.len().saturating_sub(1))).copied()
}

/// The text of a message the person sent, in any provider's transcript format.
fn user_item_text(item: &crate::storage::transcript::Item) -> String {
    if item.get("role").and_then(Value::as_str) != Some("user") {
        return String::new();
    }
    match item.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|part| part.get("text").and_then(Value::as_str).unwrap_or_default())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

fn files_json(changes: &[Change]) -> Value {
    Value::Array(
        changes
            .iter()
            .map(|(status, path)| json!({"status": status, "path": path}))
            .collect(),
    )
}

/// A path relative to the workdir with no root, parent or current-directory component. The routes
/// accept only these before a restore sees them.
pub fn is_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\0')
        && !path.starts_with('/')
        && Path::new(path)
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write as _;

    struct Fixture {
        _root: tempfile::TempDir,
        store: Store,
        session: PathBuf,
        work: PathBuf,
    }

    fn fixture(transcript_shape: Value) -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let session = root.path().join("sessions/s1");
        let work = root.path().join("work");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&session).unwrap();
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("a.txt"), "one\n").unwrap();
        fs::write(
            session.join("config.json"),
            json!({"workdir": work.to_string_lossy()}).to_string(),
        )
        .unwrap();
        let store = Store::new(&home, &session, &work);

        let first = store.checkpoint("First").unwrap().unwrap();
        journal(&session, "First");
        fs::write(work.join("a.txt"), "two\n").unwrap();
        store.finish(&first).unwrap();
        session_start::save_messages(
            &session,
            &[json!({"items": 0, "commit": first, "text": "First", "time": 1.0, "custom": 7})],
        )
        .unwrap();
        transcript::save(
            &session,
            &[
                item(transcript_shape),
                item(json!({"role": "assistant", "content": "One."})),
            ],
            true,
        )
        .unwrap();

        let second = store.checkpoint("Second").unwrap().unwrap();
        journal(&session, "Second");
        fs::write(work.join("a.txt"), "three\n").unwrap();
        store.finish(&second).unwrap();
        let mut records = session_start::messages(&session);
        records.push(json!({"items": 2, "commit": second, "text": "Second", "time": 2.0}));
        session_start::save_messages(&session, &records).unwrap();
        let mut items = transcript::read_edit(&session).unwrap().unwrap().items;
        items.push(item(json!({"role": "user", "content": "Second"})));
        items.push(item(json!({"role": "assistant", "content": "Two."})));
        transcript::save(&session, &items, true).unwrap();

        Fixture {
            _root: root,
            store,
            session,
            work,
        }
    }

    fn item(value: Value) -> crate::storage::transcript::Item {
        value
            .as_object()
            .cloned()
            .expect("a transcript item is an object")
    }

    fn journal(session: &Path, text: &str) {
        fs::create_dir_all(session.join("log")).unwrap();
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(session.join("log/journal.jsonl"))
            .unwrap();
        for event in [
            json!({"ts": 1.0, "kind": "user", "text": text}),
            json!({"ts": 1.1, "kind": "assistant", "text": "answer"}),
        ] {
            writeln!(file, "{}", serde_json::to_string(&event).unwrap()).unwrap();
        }
    }

    fn text_of(items: &[crate::storage::transcript::Item]) -> Vec<String> {
        items
            .iter()
            .filter_map(|item| item.get("content"))
            .filter_map(|content| match content {
                Value::String(text) => Some(text.clone()),
                Value::Array(parts) => Some(
                    parts
                        .iter()
                        .filter_map(|part| part.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
                _ => None,
            })
            .collect()
    }

    fn users(session: &Path) -> Vec<String> {
        history::timeline(session)
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::User { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn conversation_only_rewind_keeps_files_and_truncates_legacy_records() {
        let fixture = fixture(json!({"role": "user", "content": "First"}));
        let value = fixture.store.rewind(1, "conversation").unwrap();
        assert_eq!(value["conversation"], true);
        assert_eq!(value["files"], 0);
        assert_eq!(value["text"], "Second");
        assert_eq!(
            fs::read_to_string(fixture.work.join("a.txt")).unwrap(),
            "three\n"
        );

        let records = session_start::messages(&fixture.session);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["text"], "First");
        assert_eq!(records[0]["custom"], 7);
        let items = transcript::read_edit(&fixture.session)
            .unwrap()
            .unwrap()
            .items;
        assert_eq!(items.len(), 2);
        assert!(!text_of(&items).iter().any(|text| text == "Second"));
        assert_eq!(users(&fixture.session), ["First"]);
    }

    #[test]
    fn files_only_rewind_keeps_the_conversation_and_messages() {
        let fixture = fixture(json!({"role": "user", "content": "First"}));
        let value = fixture.store.rewind(1, "code").unwrap();
        assert_eq!(value["conversation"], false);
        assert_eq!(value["files"], 1);
        assert_eq!(value["text"], "");
        assert_eq!(
            fs::read_to_string(fixture.work.join("a.txt")).unwrap(),
            "two\n"
        );
        assert_eq!(session_start::messages(&fixture.session).len(), 2);
        let items = transcript::read_edit(&fixture.session)
            .unwrap()
            .unwrap()
            .items;
        assert_eq!(items.len(), 4);
        assert_eq!(users(&fixture.session), ["First", "Second"]);
    }

    #[test]
    fn both_rewinds_the_files_and_the_conversation() {
        let fixture = fixture(json!({
            "role": "user",
            "content": [{"type": "text", "text": "First"}],
        }));
        let value = fixture.store.rewind(1, "both").unwrap();
        assert_eq!(value["conversation"], true);
        assert_eq!(value["files"], 1);
        assert_eq!(
            fs::read_to_string(fixture.work.join("a.txt")).unwrap(),
            "two\n"
        );
        assert_eq!(session_start::messages(&fixture.session).len(), 1);
        assert_eq!(users(&fixture.session), ["First"]);
    }

    #[test]
    fn preview_names_only_files_owned_by_completed_turns() {
        let fixture = fixture(json!({"role": "user", "content": "First"}));
        let preview = fixture.store.preview(1).unwrap();
        assert_eq!(preview["files"][0]["path"], "a.txt");
        assert_eq!(preview["files"][0]["status"], "M");
        assert_eq!(
            fs::read_to_string(fixture.work.join("a.txt")).unwrap(),
            "three\n"
        );
        assert_eq!(session_start::messages(&fixture.session).len(), 2);
        assert_eq!(
            fixture.store.preview(2).unwrap_err().to_string(),
            "There is no such message to go back to."
        );
    }

    #[test]
    fn paths_must_be_relative_and_cannot_escape_the_workdir() {
        assert!(is_relative_path("a.txt"));
        assert!(is_relative_path("nested/a.txt"));
        assert!(!is_relative_path("/etc/passwd"));
        assert!(!is_relative_path("../a.txt"));
        assert!(!is_relative_path("nested/../a.txt"));
        assert!(!is_relative_path(""));
    }
}
