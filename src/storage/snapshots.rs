//! Per-turn snapshots of a working directory and the restore operations `/undo` and rewind use.
//!
//! Rust port of `freehand/snapshots.py`. Every folder gets one private Git repository under
//! `<home>/snapshots/`, shared by all sessions working in it: its work tree is the folder, and a
//! checkpoint commits the files as they are. A session keeps only its own checkpoints in
//! `snapshots.json`, so a second session adds what changed instead of another copy. In a Git
//! repository the private store borrows the project's object store through
//! `objects/info/alternates`; nothing is written to the project's repository, index or branches.
//!
//! Entries keep unknown JSON keys, so a profile written by either implementation can be continued
//! by the other. The index is replaced atomically, and every operation takes the folder's
//! `freehand.lock` (across threads and processes) before touching Git or files.
//!
//! The turn handshake (`checkpoint_async` and the event that gates the agent's commands) belongs
//! to the caller; this module provides the synchronous checkpoint and the restore guards. Every
//! function takes the Freehand home explicitly; `crate::storage::home()` belongs to entry points.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::ser::{PrettyFormatter, Serializer};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

pub const TIMEOUT: Duration = Duration::from_secs(30);
/// Largest file a checkpoint stores; larger files are excluded for good, so undo never mistakes a
/// later shrink for a new file.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Folders and files that can be made again and are never snapshotted.
pub const ALWAYS_LEFT_OUT: [&str; 10] = [
    "node_modules/",
    ".venv/",
    "venv/",
    "__pycache__/",
    "*.pyc",
    ".mypy_cache/",
    ".pytest_cache/",
    ".ruff_cache/",
    ".tox/",
    ".DS_Store",
];

const GIT: [&str; 4] = ["-c", "core.fsmonitor=false", "-c", "core.quotePath=false"];
const IDENTITY: [&str; 6] = [
    "-c",
    "user.name=freehand",
    "-c",
    "user.email=freehand@localhost",
    "-c",
    "commit.gpgsign=false",
];
const POLL: Duration = Duration::from_millis(10);
const CHECKOUT_CHUNK: usize = 200;

/// A checkpoint's status and path, as `git diff --name-status` reports them.
pub type Change = (String, String);

#[derive(Debug)]
pub enum Error {
    /// Git refused or failed: its message, or the timeout wording.
    Git(String),
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Git(message) => f.write_str(message),
            Error::Io(error) => write!(f, "I/O error: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Git(_) => None,
            Error::Io(error) => Some(error),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Error::Io(error)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// One checkpoint in a session's `snapshots.json`. Unknown fields survive a rewrite.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub commit: String,
    #[serde(default)]
    pub label: String,
    /// Seconds since the Unix epoch, as Python's `time.time()`.
    #[serde(default)]
    pub time: f64,
    /// The session directory name that owns the checkpoint.
    #[serde(default)]
    pub owner: String,
    /// The commit at the end of the turn; absent while the turn is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<f64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Entry {
    fn ended(&self) -> bool {
        self.end.as_deref().is_some_and(|end| !end.is_empty())
    }
}

/// One file in a diff, matching the object `Snapshots.diff` returns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub status: String,
    pub binary: bool,
    pub added: u64,
    pub deleted: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Diff {
    pub commit: String,
    pub to: String,
    pub files: Vec<FileChange>,
    pub patch: String,
    pub cut: bool,
}

/// The folder's snapshot repository, shared by every session that works in it.
pub fn store_for(home: &Path, workdir: &Path) -> PathBuf {
    let workdir = resolved(workdir);
    let key = format!("{:x}", Sha256::digest(workdir.to_string_lossy().as_bytes()));
    let name = workdir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "root".to_owned());
    home.join("snapshots")
        .join(format!("{name}-{}", &key[..16]))
}

pub struct Snapshots {
    pub git_dir: PathBuf,
    pub index: PathBuf,
    pub workdir: PathBuf,
    lock: Mutex<()>,
    disabled: Mutex<Option<String>>,
    left_out: AtomicUsize,
}

impl Snapshots {
    /// A session from before the shared store keeps its own `<session>/snapshots.git`.
    pub fn new(home: &Path, session_dir: &Path, workdir: &Path) -> Self {
        let own = session_dir.join("snapshots.git");
        let git_dir = if own.join("HEAD").exists() {
            own
        } else {
            store_for(home, workdir)
        };
        let workdir = workdir.to_path_buf();
        let disabled = disabled_reason(&workdir);
        Self {
            git_dir,
            index: session_dir.join("snapshots.json"),
            workdir,
            lock: Mutex::new(()),
            disabled: Mutex::new(disabled),
            left_out: AtomicUsize::new(0),
        }
    }

    /// Why undo is unavailable in this session, if it is.
    pub fn disabled(&self) -> Option<String> {
        self.disabled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Files a checkpoint left out for being larger than [`MAX_FILE_BYTES`].
    pub fn left_out(&self) -> usize {
        self.left_out.load(Ordering::Relaxed)
    }

    /// The session's checkpoints. A missing, unreadable or malformed index is empty, as in Python.
    pub fn entries(&self) -> Vec<Entry> {
        self.read_entries().unwrap_or_default()
    }

    /// Replace the session's checkpoint list. Callers use this to drop a checkpoint without a
    /// restore; the write is atomic and takes the folder lock.
    pub fn save(&self, entries: &[Entry]) -> Result<()> {
        let _held = self.lock()?;
        self.write_entries(entries)
    }

    /// Record the files as they are before a turn. Returns the commit, or `None` when undo is
    /// unavailable, setting [`Self::disabled`] with the reason.
    pub fn checkpoint(&self, label: &str) -> Result<Option<String>> {
        let _held = self.lock()?;
        if self.disabled().is_some() {
            return Ok(None);
        }
        let label = clip(label, 200);
        let commit = match self.commit_now(&format!("before: {label}")) {
            Ok(commit) => commit,
            Err(Error::Git(message)) => {
                *self.disabled.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(format!("undo is off for this session: {message}"));
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let mut entries = self.read_entries()?;
        entries.push(Entry {
            commit: commit.clone(),
            label,
            time: now(),
            owner: self.owner(),
            ..Entry::default()
        });
        self.write_entries(&entries)?;
        Ok(Some(commit))
    }

    /// Record the end of a turn, so undo cannot claim later edits as that turn's work.
    pub fn finish(&self, commit: &str, end: &str) -> Result<()> {
        let _held = self.lock()?;
        let mut entries = self.read_entries()?;
        for entry in &mut entries {
            if entry.commit == commit {
                entry.end = Some(end.to_owned());
                entry.end_time = Some(now());
            }
        }
        self.write_entries(&entries)
    }

    /// The files owned by completed checkpoints and still unchanged, or `None` when a checkpoint
    /// has no recorded turn end. Refuses when another session overlapped the turn or when an owned
    /// file changed afterwards.
    pub fn safe_changes(&self, entries: &[Entry]) -> Result<Option<Vec<Change>>> {
        let _held = self.lock()?;
        self.safe_changes_locked(entries)
    }

    /// `(status, path)` for every file that differs between `commit` and the files now: `A` added,
    /// `M` modified, `D` deleted since the checkpoint.
    pub fn changes_since(&self, commit: &str) -> Result<Vec<Change>> {
        let _held = self.lock()?;
        self.changes_since_locked(commit)
    }

    /// What changed between `commit` and `to` (the files now when `None`): each file with status
    /// and line counts, and the unified diff cut at `max_chars`. `path` narrows it to a file or a
    /// folder.
    pub fn diff(
        &self,
        commit: &str,
        to: Option<&str>,
        max_chars: usize,
        path: &str,
    ) -> Result<Diff> {
        let _held = self.lock()?;
        self.diff_locked(commit, to, max_chars, path)
    }

    /// Restore the files to the last checkpoint and drop it. Returns the checkpoint and the changes
    /// undone, or `None` when the session has no checkpoints.
    pub fn undo(&self, require_end: bool) -> Result<Option<(Entry, Vec<Change>)>> {
        let _held = self.lock()?;
        let mut entries = self.read_entries()?;
        if entries.is_empty() {
            return Ok(None);
        }
        let last = entries.last().cloned().expect("checked non-empty");
        let safe = self.safe_changes_locked(std::slice::from_ref(&last))?;
        if require_end && safe.is_none() {
            return Err(Error::Git(
                "This checkpoint has no recorded turn end. Its authorship cannot be established; \
                 inspect the diff and restore individual files in Git instead."
                    .to_owned(),
            ));
        }
        let changes = self.restore_locked(&last.commit, safe)?;
        entries.pop();
        self.write_entries(&entries)?;
        Ok(Some((last, changes)))
    }

    /// The same ownership checks as rewind, without restoring files or dropping checkpoints.
    pub fn preview_restore_to(&self, commit: &str) -> Result<Vec<FileChange>> {
        let _held = self.lock()?;
        let entries = self.read_entries()?;
        let at = entries
            .iter()
            .position(|entry| entry.commit == commit)
            .unwrap_or(entries.len());
        let Some(safe) = self.safe_changes_locked(&entries[at..])? else {
            return Err(Error::Git(
                "These checkpoints have no recorded turn end. Use Git to restore reviewed files."
                    .to_owned(),
            ));
        };
        self.check_restore(&safe)?;
        let paths: HashSet<&str> = safe.iter().map(|(_, path)| path.as_str()).collect();
        let diff = self.diff_locked(commit, None, 0, "")?;
        Ok(diff
            .files
            .into_iter()
            .filter(|file| paths.contains(file.path.as_str()))
            .collect())
    }

    /// Rewind: the files as they were at `commit`, which and the later checkpoints are dropped.
    pub fn restore_to(&self, commit: &str, require_end: bool) -> Result<Vec<Change>> {
        let _held = self.lock()?;
        let entries = self.read_entries()?;
        let at = entries
            .iter()
            .position(|entry| entry.commit == commit)
            .unwrap_or(entries.len());
        let safe = self.safe_changes_locked(&entries[at..])?;
        if require_end && safe.is_none() {
            return Err(Error::Git(
                "These checkpoints have no recorded turn end. Use Git to restore reviewed files."
                    .to_owned(),
            ));
        }
        let changes = self.restore_locked(commit, safe)?;
        self.write_entries(&entries[..at])?;
        Ok(changes)
    }

    /// Put back only `paths`, of the files that changed since `commit`; the checkpoint stays.
    pub fn restore_paths(&self, commit: &str, paths: &[String]) -> Result<Vec<Change>> {
        let _held = self.lock()?;
        let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let changes: Vec<Change> = self
            .changes_since_locked(commit)?
            .into_iter()
            .filter(|(_, path)| wanted.contains(path.as_str()))
            .collect();
        self.restore_locked(commit, Some(changes))
    }

    /// Put back every file that changed since `commit`. Returns those changes.
    pub fn restore(&self, commit: &str) -> Result<Vec<Change>> {
        let _held = self.lock()?;
        self.restore_locked(commit, None)
    }

    fn owner(&self) -> String {
        self.index
            .parent()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn read_entries(&self) -> Result<Vec<Entry>> {
        match fs::read(&self.index) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(Error::Io(error)),
        }
    }

    fn write_entries(&self, entries: &[Entry]) -> Result<()> {
        let parent = self.index.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "snapshots.json needs a parent")
        })?;
        let mut bytes = Vec::new();
        let formatter = PrettyFormatter::with_indent(b" ");
        let mut serializer = Serializer::with_formatter(&mut bytes, formatter);
        entries
            .serialize(&mut serializer)
            .expect("serializing JSON into memory cannot fail");
        bytes.push(b'\n');
        let mut temporary = NamedTempFile::new_in(parent)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(&self.index)
            .map_err(|error| Error::Io(error.error))?;
        Ok(())
    }

    /// One Git at a time in the repository: across threads (the mutex) and across processes (the
    /// file lock).
    fn lock(&self) -> Result<Guard<'_>> {
        let thread = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        fs::create_dir_all(&self.git_dir)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.git_dir.join("freehand.lock"))?;
        loop {
            match file.lock() {
                Ok(()) => {
                    return Ok(Guard {
                        _thread: thread,
                        _file: file,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(Error::Io(error)),
            }
        }
    }

    fn commit_now(&self, message: &str) -> Result<String> {
        if !self.git_dir.join("HEAD").exists() {
            self.git(&["init", "-q"])?;
            fs::create_dir_all(self.git_dir.join("info"))?;
            append(
                &self.git_dir.join("info").join("exclude"),
                &format!("{}\n", ALWAYS_LEFT_OUT.join("\n")),
            )?;
            fs::write(
                self.git_dir.join("workdir"),
                format!("{}\n", resolved(&self.workdir).display()),
            )?;
            self.borrow_objects()?;
        }
        self.leave_out_large()?;
        self.git(&["add", "-A"])?;
        self.git(&[
            "commit",
            "-q",
            "--allow-empty",
            "--no-verify",
            "-m",
            message,
        ])?;
        Ok(self.git(&["rev-parse", "HEAD"])?.trim().to_owned())
    }

    /// In a Git repository: read the project's objects instead of storing a copy (never written to).
    fn borrow_objects(&self) -> Result<()> {
        let Ok(common) = self.run_git(Scope::Project, &["rev-parse", "--git-common-dir"]) else {
            return Ok(());
        };
        let common = common.trim();
        if common.is_empty() {
            return Ok(());
        }
        let objects = resolved(&self.workdir.join(common)).join("objects");
        if !objects.is_dir() || objects == resolved(&self.git_dir.join("objects")) {
            return Ok(());
        }
        let info = self.git_dir.join("objects").join("info");
        fs::create_dir_all(&info)?;
        fs::write(info.join("alternates"), format!("{}\n", objects.display()))?;
        Ok(())
    }

    /// Files not in the snapshots yet that are larger than [`MAX_FILE_BYTES`]: excluded for good.
    fn leave_out_large(&self) -> Result<()> {
        let out = self.git(&["ls-files", "--others", "--exclude-standard", "-z"])?;
        let mut big = Vec::new();
        for path in out.split('\0').filter(|path| !path.is_empty()) {
            match fs::metadata(self.workdir.join(path)) {
                Ok(metadata) if metadata.len() > MAX_FILE_BYTES => big.push(path),
                _ => {}
            }
        }
        if !big.is_empty() {
            let patterns: String = big
                .iter()
                .map(|path| format!("/{}\n", literal(path)))
                .collect();
            append(&self.git_dir.join("info").join("exclude"), &patterns)?;
        }
        self.left_out.fetch_add(big.len(), Ordering::Relaxed);
        Ok(())
    }

    fn safe_changes_locked(&self, entries: &[Entry]) -> Result<Option<Vec<Change>>> {
        if entries.is_empty() || !entries.iter().all(Entry::ended) {
            return Ok(None);
        }
        let first = &entries[0];
        let last = &entries[entries.len() - 1];
        let last_end_time = last.end_time.unwrap_or(f64::INFINITY);
        let own: HashSet<&str> = entries.iter().map(|entry| entry.commit.as_str()).collect();
        if let Some(root) = self.index.parent().and_then(Path::parent)
            && let Ok(items) = fs::read_dir(root)
        {
            for item in items.flatten() {
                let index = item.path().join("snapshots.json");
                if index == self.index {
                    continue;
                }
                let Some(others) = fs::read(&index)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Vec<Entry>>(&bytes).ok())
                else {
                    continue;
                };
                let Some(config) = fs::read(item.path().join("config.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                else {
                    continue;
                };
                let workdir = config
                    .get("workdir")
                    .and_then(Value::as_str)
                    .filter(|path| !path.is_empty())
                    .unwrap_or("/");
                if resolved(Path::new(workdir)) != resolved(&self.workdir) {
                    continue;
                }
                let owner = item.file_name().to_string_lossy().into_owned();
                for other in others {
                    if other.owner != owner
                        || own.contains(other.commit.as_str())
                        || !(other.time < last_end_time
                            && other.end_time.unwrap_or(f64::INFINITY) > first.time)
                    {
                        continue;
                    }
                    return Err(Error::Git(
                        "Another session overlapped this turn in the same folder. Authorship is \
                         ambiguous; review the diff and restore individual changes in Git, or use \
                         separate worktrees for parallel work."
                            .to_owned(),
                    ));
                }
            }
        }

        let mut owned = HashSet::new();
        for entry in entries {
            let end = entry.end.as_deref().unwrap_or_default();
            for (_, path) in self.change_pairs_locked(&entry.commit, end, None)? {
                owned.insert(path);
            }
        }
        let now = self.commit_now("before safe restore")?;
        let last_end = last.end.as_deref().unwrap_or_default();
        let changed: HashSet<String> = self
            .change_pairs_locked(last_end, &now, None)?
            .into_iter()
            .map(|(_, path)| path)
            .collect();
        let mut conflict: Vec<&String> = owned.intersection(&changed).collect();
        if !conflict.is_empty() {
            conflict.sort();
            let listing = conflict
                .iter()
                .take(10)
                .map(|path| path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(Error::Git(format!(
                "These files changed after this session's turn: {listing}. Nothing was restored. \
                 Review the current diff first."
            )));
        }
        let mut safe = Vec::new();
        for (status, path) in self.change_pairs_locked(&first.commit, &now, None)? {
            if owned.contains(&path) {
                safe.push((status, path));
            }
        }
        Ok(Some(safe))
    }

    fn changes_since_locked(&self, commit: &str) -> Result<Vec<Change>> {
        let now = self.commit_now("now")?;
        self.change_pairs_locked(commit, &now, None)
    }

    fn diff_locked(
        &self,
        commit: &str,
        to: Option<&str>,
        max_chars: usize,
        path: &str,
    ) -> Result<Diff> {
        let to = match to {
            Some(to) if !to.is_empty() => to.to_owned(),
            _ => self.commit_now("now")?,
        };
        let mut statuses = HashMap::new();
        for (status, path) in self
            .change_pairs_locked(commit, &to, Some(path))?
            .into_iter()
            .rev()
        {
            statuses.insert(path, status);
        }
        let mut files = Vec::new();
        let mut args = vec![
            "diff",
            "--numstat",
            "--no-renames",
            "-z",
            commit,
            to.as_str(),
        ];
        let spec = path_spec(path);
        args.extend(spec.iter().map(String::as_str));
        for row in self.git(&args)?.split('\0').filter(|row| !row.is_empty()) {
            let mut columns = row.splitn(3, '\t');
            let added = columns.next().unwrap_or_default();
            let deleted = columns.next().unwrap_or_default();
            let path = columns.next().unwrap_or_default();
            if path.is_empty() {
                continue;
            }
            files.push(FileChange {
                path: path.to_owned(),
                status: statuses
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| "M".to_owned()),
                binary: added == "-",
                added: number(added),
                deleted: number(deleted),
            });
        }
        let patch = if max_chars == 0 {
            String::new()
        } else {
            let mut args = vec![
                "diff",
                "--no-renames",
                "--no-color",
                "--no-ext-diff",
                "--unified=3",
                commit,
                to.as_str(),
            ];
            args.extend(spec.iter().map(String::as_str));
            self.git(&args)?
        };
        let (patch, cut) = cut_chars(patch, max_chars);
        Ok(Diff {
            commit: commit.to_owned(),
            to,
            files,
            patch,
            cut,
        })
    }

    /// Gitlinks save commit IDs, not the repositories that a directory replacement would erase.
    fn check_restore(&self, changes: &[Change]) -> Result<()> {
        self.check_restore_raw(changes).map_err(|error| match error {
            Error::Io(error) => Error::Git(format!(
                "Cannot check restore paths: {error}. No files were changed; checkpoints were kept."
            )),
            other => other,
        })
    }

    fn check_restore_raw(&self, changes: &[Change]) -> Result<()> {
        let mut checked: HashSet<PathBuf> = HashSet::new();
        for (_, path) in changes {
            let target = self.workdir.join(path);
            // Old file paths can now be inside a repository, even when that repository is not selected.
            let mut parent = target.parent();
            while let Some(directory) = parent {
                if directory == self.workdir || checked.contains(directory) {
                    break;
                }
                self.check_repository(directory)?;
                checked.insert(directory.to_path_buf());
                parent = directory.parent();
            }
            if fs::symlink_metadata(&target).is_ok_and(|metadata| metadata.is_dir()) {
                // Do not follow links: removing a link does not remove the repository it points to.
                self.check_tree(&target)?;
            }
        }
        Ok(())
    }

    fn check_tree(&self, directory: &Path) -> Result<()> {
        self.check_repository(directory)?;
        for item in fs::read_dir(directory)? {
            let item = item?;
            if item.file_type()?.is_dir() {
                self.check_tree(&item.path())?;
            }
        }
        Ok(())
    }

    fn check_repository(&self, directory: &Path) -> Result<()> {
        match fs::symlink_metadata(directory.join(".git")) {
            Ok(_) => {
                let path = directory
                    .strip_prefix(&self.workdir)
                    .unwrap_or(directory)
                    .to_string_lossy()
                    .replace('\\', "/");
                Err(Error::Git(format!(
                    "Cannot restore files: nested Git repository at {path}. The checkpoint does \
                     not contain its files or history. No files were changed; checkpoints were \
                     kept. Restore other files individually or use Git for this repository."
                )))
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(Error::Io(error)),
        }
    }

    fn restore_locked(&self, commit: &str, changes: Option<Vec<Change>>) -> Result<Vec<Change>> {
        let changes = match changes {
            Some(changes) => changes,
            None => self.changes_since_locked(commit)?,
        };
        self.check_restore(&changes)?;
        let mut to_checkout = Vec::new();
        for (status, path) in &changes {
            let target = self.workdir.join(path);
            if status == "A" {
                match fs::symlink_metadata(&target) {
                    Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(&target)?,
                    Ok(_) => fs::remove_file(&target)?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(Error::Io(error)),
                }
                let mut parent = target.parent().map(Path::to_path_buf);
                while let Some(directory) = parent {
                    if directory == self.workdir || !directory.is_dir() {
                        break;
                    }
                    if fs::read_dir(&directory)?.next().is_some() {
                        break;
                    }
                    fs::remove_dir(&directory)?;
                    parent = directory.parent().map(Path::to_path_buf);
                }
            } else {
                if fs::symlink_metadata(&target).is_ok_and(|metadata| metadata.is_dir()) {
                    fs::remove_dir_all(&target)?;
                }
                to_checkout.push(path.clone());
            }
        }
        for chunk in to_checkout.chunks(CHECKOUT_CHUNK) {
            let mut args = vec!["checkout", commit, "--"];
            args.extend(chunk.iter().map(String::as_str));
            self.git(&args)?;
        }
        Ok(changes)
    }

    fn change_pairs_locked(&self, from: &str, to: &str, path: Option<&str>) -> Result<Vec<Change>> {
        let mut args = vec!["diff", "--name-status", "--no-renames", "-z", from, to];
        let spec = path_spec(path.unwrap_or_default());
        args.extend(spec.iter().map(String::as_str));
        let out = self.git(&args)?;
        let parts: Vec<&str> = out.split('\0').filter(|part| !part.is_empty()).collect();
        let (pairs, _) = parts.as_chunks::<2>();
        Ok(pairs
            .iter()
            .map(|[status, path]| (status.to_string(), path.to_string()))
            .collect())
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        self.run_git(Scope::Snapshot, args)
    }

    fn run_git(&self, scope: Scope, args: &[&str]) -> Result<String> {
        let mut command = Command::new("git");
        command.args(GIT);
        if scope == Scope::Snapshot {
            command
                .arg("--git-dir")
                .arg(&self.git_dir)
                .arg("--work-tree")
                .arg(&self.workdir)
                .args(IDENTITY);
        }
        command.args(args);
        command.current_dir(&self.workdir);
        command.stdin(Stdio::null());
        for (key, _) in env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        let stdout = tempfile::tempfile()?;
        let stderr = tempfile::tempfile()?;
        command.stdout(Stdio::from(stdout.try_clone()?));
        command.stderr(Stdio::from(stderr.try_clone()?));
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(Error::Git("git is not installed".to_owned()));
            }
            Err(error) => return Err(Error::Io(error)),
        };
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = child.try_wait()? {
                let stdout = read_output(&stdout)?;
                let stderr = read_output(&stderr)?;
                let stdout = String::from_utf8_lossy(&stdout).into_owned();
                let stderr = String::from_utf8_lossy(&stderr).into_owned();
                if !status.success() {
                    let message = if stderr.is_empty() {
                        stdout.trim()
                    } else {
                        stderr.trim()
                    };
                    return Err(Error::Git(clip(message, 500)));
                }
                return Ok(stdout);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Git(format!(
                    "snapshot took longer than {}s (too many files?)",
                    TIMEOUT.as_secs()
                )));
            }
            sleep(POLL);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// The private repository: `--git-dir`, `--work-tree` and the fixed identity.
    Snapshot,
    /// The project's repository, asked where the objects are.
    Project,
}

struct Guard<'a> {
    _thread: MutexGuard<'a, ()>,
    _file: File,
}

fn disabled_reason(workdir: &Path) -> Option<String> {
    let home = env::home_dir().map(|home| resolved(&home));
    let workdir = resolved(workdir);
    if workdir == Path::new("/") || home.as_deref() == Some(workdir.as_path()) {
        Some(format!(
            "undo is off when working directly in {}",
            workdir.display()
        ))
    } else {
        None
    }
}

fn resolved(path: &Path) -> PathBuf {
    fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .unwrap_or_default()
}

fn path_spec(path: &str) -> Vec<String> {
    if path.is_empty() {
        Vec::new()
    } else {
        vec!["--".to_owned(), path.to_owned()]
    }
}

fn number(value: &str) -> u64 {
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        value.parse().unwrap_or_default()
    } else {
        0
    }
}

fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn cut_chars(text: String, limit: usize) -> (String, bool) {
    match text.char_indices().nth(limit) {
        Some((at, _)) => (text[..at].to_owned(), true),
        None => (text, false),
    }
}

/// A path as a gitignore pattern that matches only itself.
fn literal(path: &str) -> String {
    let mut out = String::new();
    for character in path.chars() {
        if matches!(character, '*' | '?' | '[' | ']' | '\\' | '!' | '#') {
            out.push('\\');
        }
        out.push(character);
    }
    if out.ends_with(' ') {
        out.pop();
        out.push_str("\\ ");
    }
    out
}

fn append(path: &Path, text: &str) -> io::Result<()> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())
}

fn read_output(file: &File) -> io::Result<Vec<u8>> {
    let mut file = file;
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}
