//! Offline CLI maintenance: removing a saved session, `freehand doctor`, and `freehand gc`.
//! Ported from `freehand/cli.py`.
//!
//! These commands never call a provider. Deletes stay under the profile they were given, never follow
//! a symlinked session, trash entry, trace, output or snapshot, and refuse a session another process
//! is working in. `doctor` prints file modes, never file contents or credential values, and redacts
//! proxy values to their variable names.

use std::error::Error;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use freehand::runtime::config;
use freehand::storage::sessions;
use freehand::storage::{auth, session_lock};

const PROFILE_FILES: [&str; 2] = ["auth.json", "web.json"];
const PROXY_VARIABLES: [&str; 4] = ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "NO_PROXY"];

/// `freehand sessions rm`: confirm, take the session's lock, then remove its directory and trace.
/// A negative answer, no match, a busy session or a symlinked session leaves everything in place.
pub fn sessions_rm(
    home: &Path,
    id: Option<&str>,
    yes: bool,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Box<dyn Error>> {
    if fs::symlink_metadata(home).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        writeln!(
            err,
            "Refusing to delete a session: the profile directory is a symlink."
        )?;
        return Ok(1);
    }
    let root = sessions::sessions_dir(home);
    if fs::symlink_metadata(&root).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        writeln!(
            err,
            "Refusing to delete a session: the profile's sessions directory is a symlink."
        )?;
        return Ok(1);
    }
    let found = match id {
        Some(id) => sessions::resolve(home, id)?,
        None => None,
    };
    let Some(dir) = found else {
        let wanted = id.map_or_else(|| "None".to_owned(), |id| format!("'{id}'"));
        writeln!(
            err,
            "No single session matches {wanted} (see `freehand sessions`)."
        )?;
        return Ok(1);
    };
    let name = file_name(&dir);
    if dir.parent() != Some(root.as_path()) || !plain_directory(&dir) {
        writeln!(
            err,
            "Refusing to delete {name}: a session directory must be a real folder under {}.",
            root.display()
        )?;
        return Ok(1);
    }
    let title = sessions::load(&dir)
        .ok()
        .map(|session| session.title)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| "untitled".to_owned());

    if !yes {
        write!(out, "Delete session {name} ({title})? [y/N] ")?;
        out.flush()?;
        let mut answer = String::new();
        stdin.read_line(&mut answer)?;
        let answer = answer.trim_end_matches(['\n', '\r']).to_lowercase();
        if answer != "y" {
            return Ok(1);
        }
    }

    let trace = trace_dir(home, &dir);
    let _lock = match session_lock::acquire(&dir.join(".state")) {
        Ok(lock) => lock,
        Err(session_lock::Error::Busy) => {
            writeln!(
                err,
                "the model is working in that session in another Freehand; stop it there first"
            )?;
            return Ok(1);
        }
        Err(error) => return Err(error.into()),
    };
    fs::remove_dir_all(&dir)?;
    remove_if_plain(&trace);
    writeln!(out, "Deleted {name}")?;
    Ok(0)
}

/// One doctor row: the mark, the label and the detail; a failed check clears *ok*.
fn report_row(
    out: &mut dyn Write,
    ok: &mut bool,
    passed: Option<bool>,
    label: &str,
    detail: &str,
) -> io::Result<()> {
    if passed == Some(false) {
        *ok = false;
    }
    let mark = match passed {
        Some(true) => "✓",
        Some(false) => "✗",
        None => "!",
    };
    writeln!(out, "  {mark} {label:<16} {detail}")
}

/// `freehand doctor`: offline environment and security rows. Exit 1 when a checked item fails.
pub fn doctor(home: &Path, cwd: &Path, out: &mut dyn Write) -> Result<i32, Box<dyn Error>> {
    let mut ok = true;
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    writeln!(
        out,
        "Freehand {} doctor ({platform})",
        env!("CARGO_PKG_VERSION")
    )?;

    match which("git") {
        Some(git) => match Command::new(git).arg("--version").output() {
            Ok(output) if output.status.success() => {
                report_row(
                    out,
                    &mut ok,
                    Some(true),
                    "git",
                    String::from_utf8_lossy(&output.stdout).trim(),
                )?;
            }
            _ => report_row(
                out,
                &mut ok,
                None,
                "git",
                "git found but `git --version` failed",
            )?,
        },
        None => report_row(
            out,
            &mut ok,
            None,
            "git",
            "not found (/undo snapshots disabled)",
        )?,
    }

    let shell = which("bash").or_else(|| which("sh"));
    report_row(
        out,
        &mut ok,
        Some(shell.is_some()),
        "shell",
        &shell.as_ref().map_or_else(
            || "neither bash nor sh found on PATH".to_owned(),
            |path| path.display().to_string(),
        ),
    )?;

    let config = config::effective(home, cwd, true, None)?;
    let configured = credentials_configured(home, &config);
    report_row(
        out,
        &mut ok,
        Some(configured),
        "credentials",
        if configured {
            "configured"
        } else {
            "not configured — run `freehand login` or set an API key"
        },
    )?;

    for name in PROFILE_FILES {
        let path = home.join(name);
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            report_row(out, &mut ok, None, name, "symlink (not followed)")?;
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        let mode = file_mode(&metadata);
        let safe = mode & 0o077 == 0;
        let detail = if safe {
            format!("mode 0o{mode:o}")
        } else {
            format!(
                "mode 0o{mode:o} (too open; run `chmod 600 {}`)",
                path.display()
            )
        };
        report_row(out, &mut ok, Some(safe), name, &detail)?;
    }

    let proxies: Vec<&str> = PROXY_VARIABLES
        .into_iter()
        .filter(|name| std::env::var_os(*name).is_some_and(|value| !value.is_empty()))
        .collect();
    let proxy_detail = if proxies.is_empty() {
        "none".to_owned()
    } else {
        proxies.join(", ")
    };
    report_row(out, &mut ok, Some(true), "proxy", &proxy_detail)?;

    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "unset".to_owned());
    let clipboard = if cfg!(target_os = "macos") {
        "osascript".to_owned()
    } else {
        which("wl-paste")
            .or_else(|| which("xclip"))
            .map_or_else(|| "none".to_owned(), |path| path.display().to_string())
    };
    let node = if which("node").is_some() { "yes" } else { "no" };
    report_row(
        out,
        &mut ok,
        Some(true),
        "tools",
        &format!("editor={editor}, clipboard={clipboard}, node={node}"),
    )?;

    let mut sizes = Vec::new();
    for name in ["sessions", "trace", "snapshots", "trash", "web.log"] {
        sizes.push((name, dir_bytes(&home.join(name))));
    }
    let total: u64 = sizes.iter().map(|(_, size)| *size).sum();
    let parts = sizes
        .iter()
        .filter(|(_, size)| *size > 0)
        .map(|(name, size)| format!("{name} {}", bytes_text(*size)))
        .collect::<Vec<_>>()
        .join(", ");
    let detail = if parts.is_empty() {
        "0 B (empty)".to_owned()
    } else {
        format!("{} ({parts})", bytes_text(total))
    };
    let warn = total > 1_000_000_000;
    report_row(
        out,
        &mut ok,
        if warn { None } else { Some(true) },
        "disk",
        &if warn {
            format!("{detail} — run `freehand gc`")
        } else {
            detail
        },
    )?;
    Ok(if ok { 0 } else { 1 })
}

struct Cleanup {
    dry_run: bool,
    freed: u64,
    actions: Vec<String>,
}

impl Cleanup {
    fn remove(&mut self, path: &Path, label: String) {
        let size = dir_bytes(path);
        self.freed += size;
        self.actions.push(format!(
            "  {} {label} ({})",
            if self.dry_run {
                "would remove"
            } else {
                "removed"
            },
            bytes_text(size)
        ));
        if !self.dry_run {
            remove_entry(path);
        }
    }
}

/// `freehand gc`: remove old trash, orphaned traces, old session outputs, stale snapshot stores and
/// rotated web logs. Dry-run reports the same actions and sizes without changing anything.
pub fn gc(
    home: &Path,
    days: f64,
    dry_run: bool,
    out: &mut dyn Write,
) -> Result<i32, Box<dyn Error>> {
    if fs::symlink_metadata(home).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        writeln!(
            out,
            "Nothing to clean (the profile directory is a symlink)."
        )?;
        return Ok(0);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64());
    let cutoff = now - days.max(0.0) * 86_400.0;
    let mut cleanup = Cleanup {
        dry_run,
        freed: 0,
        actions: Vec::new(),
    };

    if let Some(entries) = plain_entries(&home.join("trash")) {
        for entry in sorted(entries) {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            let trashed_at = fs::metadata(path.join(sessions::TRASHED_AT))
                .and_then(|marker| marker.modified())
                .ok()
                .and_then(system_seconds)
                .or_else(|| metadata.modified().ok().and_then(system_seconds));
            if trashed_at.is_some_and(|time| time < cutoff) {
                cleanup.remove(&path, format!("trash/{}", file_name(&path)));
            }
        }
    }

    if let Some(known) = session_names(home)
        && let Some(entries) = plain_entries(&home.join("trace"))
    {
        for entry in sorted(entries) {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                continue;
            }
            let name = file_name(&path);
            if !known.contains(&name) {
                cleanup.remove(&path, format!("trace/{name} (orphaned)"));
            }
        }
    }

    if let Some(entries) = plain_entries(&sessions::sessions_dir(home)) {
        for entry in sorted(entries) {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                continue;
            }
            let outputs = path.join("log").join("outputs");
            let Ok(output_metadata) = fs::symlink_metadata(&outputs) else {
                continue;
            };
            if !output_metadata.is_dir() || output_metadata.file_type().is_symlink() {
                continue;
            }
            let has_outputs = fs::read_dir(&outputs)
                .ok()
                .is_some_and(|mut entries| entries.next().is_some());
            if !has_outputs {
                continue;
            }
            let updated = plain_file_modified(&path.join(".state").join("meta.json"))
                .or_else(|| metadata.modified().ok().and_then(system_seconds));
            if updated.is_some_and(|time| time < cutoff) {
                cleanup.remove(
                    &outputs,
                    format!("sessions/{}/log/outputs", file_name(&path)),
                );
            }
        }
    }

    if let Some(entries) = plain_entries(&home.join("snapshots")) {
        for entry in sorted(entries) {
            let repo = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&repo) else {
                continue;
            };
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                continue;
            }
            let workdir = repo.join("workdir");
            if let Some(target) = plain_file_text(&workdir)
                && !Path::new(target.trim()).exists()
            {
                cleanup.remove(
                    &repo,
                    format!("snapshots/{} (missing workdir)", file_name(&repo)),
                );
                continue;
            }
            if !dry_run && which("git").is_some() && repo.join("HEAD").exists() {
                let _ = Command::new("git")
                    .arg(format!("--git-dir={}", repo.display()))
                    .args(["gc", "--auto", "--quiet"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .output();
            }
        }
    }

    if let Some(entries) = plain_entries(home) {
        for entry in sorted(entries) {
            let name = file_name(&entry.path());
            if name.starts_with("web.log.") {
                cleanup.remove(&entry.path(), name);
            }
        }
    }

    if cleanup.actions.is_empty() {
        writeln!(
            out,
            "Nothing to clean (threshold: {} days).",
            number_text(days)
        )?;
    } else {
        for action in cleanup.actions {
            writeln!(out, "{action}")?;
        }
        writeln!(
            out,
            "{} {}.",
            if dry_run { "Would free" } else { "Freed" },
            bytes_text(cleanup.freed)
        )?;
    }
    Ok(0)
}

fn credentials_configured(
    home: &Path,
    config: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    use serde_json::Value;
    let name = config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES);
    if name == config::COPILOT {
        return false;
    }
    let Some(provider) = config::PROVIDERS
        .iter()
        .find(|provider| provider.name == name)
    else {
        return false;
    };
    let mode = config.get("auth").and_then(Value::as_str).unwrap_or("auto");
    let env = config
        .get("api_key_env")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(provider.api_key_env);
    if mode == "none" || name == config::CHAT {
        return true;
    }
    let base = config
        .get("api_base")
        .and_then(Value::as_str)
        .unwrap_or(provider.api_base);
    if base.trim_end_matches('/') != provider.api_base.trim_end_matches('/') {
        return true;
    }
    let store = auth::Store::new(home);
    if name == config::RESPONSES
        && matches!(mode, "auto" | "chatgpt")
        && store.has_login().unwrap_or(false)
    {
        return true;
    }
    if matches!(mode, "auto" | "api_key") && key_present(&store, env) {
        return true;
    }
    false
}

fn key_present(store: &auth::Store, env: &str) -> bool {
    std::env::var(env).is_ok_and(|value| !value.is_empty())
        || store
            .api_keys()
            .unwrap_or_default()
            .get(env)
            .is_some_and(|value| !value.is_empty())
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file() && executable(candidate))
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn dir_bytes(path: &Path) -> u64 {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    if metadata.file_type().is_symlink() {
        return metadata.len();
    }
    if metadata.is_file() {
        return metadata.len();
    }
    if !metadata.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_symlink()))
        .map(|entry| dir_bytes(&entry.path()))
        .sum()
}

fn remove_entry(path: &Path) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink() || metadata.is_file() {
        let _ = fs::remove_file(path);
    } else if metadata.is_dir() {
        let _ = fs::remove_dir_all(path);
    }
}

fn remove_if_plain(path: &Path) {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && metadata.is_dir()
        && !metadata.file_type().is_symlink()
    {
        let _ = fs::remove_dir_all(path);
    }
}

fn plain_entries(path: &Path) -> Option<fs::ReadDir> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return None;
    }
    fs::read_dir(path).ok()
}

fn plain_directory(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
}

fn plain_file_modified(path: &Path) -> Option<f64> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    metadata.modified().ok().and_then(system_seconds)
}

fn plain_file_text(path: &Path) -> Option<String> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    fs::read_to_string(path).ok()
}

/// Session ids known to the profile. `None` when the sessions directory is a symlink: its targets
/// must not be mistaken for absent sessions (which would make their traces look orphaned).
fn session_names(home: &Path) -> Option<Vec<String>> {
    let root = sessions::sessions_dir(home);
    let metadata = match fs::symlink_metadata(&root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    if metadata.file_type().is_symlink() {
        return None;
    }
    if !metadata.is_dir() {
        return Some(Vec::new());
    }
    let mut names = Vec::new();
    for entry in sorted(fs::read_dir(root).ok()?) {
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if metadata.is_dir() || metadata.file_type().is_symlink() {
            names.push(file_name(&entry.path()));
        }
    }
    Some(names)
}

fn trace_dir(home: &Path, session: &Path) -> PathBuf {
    if session.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new("sessions")) {
        home.join("trace").join(file_name(session))
    } else {
        session
            .parent()
            .map(|parent| parent.join(format!(".{}.trace", file_name(session))))
            .unwrap_or_else(|| home.join("trace").join(file_name(session)))
    }
}

fn sorted(entries: fs::ReadDir) -> Vec<fs::DirEntry> {
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    entries
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn system_seconds(time: SystemTime) -> Option<f64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs_f64())
}

fn bytes_text(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if value < 1024.0 || unit == "GB" {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.0;
    }
    format!("{bytes} B")
}

fn number_text(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e16 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

#[cfg(unix)]
fn file_mode(metadata: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn file_mode(_metadata: &fs::Metadata) -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::time::Duration;

    fn put(path: &Path, value: &serde_json::Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn old(path: &Path, seconds: u64) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }

    fn session(home: &Path, id: &str) -> PathBuf {
        let dir = home.join("sessions").join(id);
        put(
            &dir.join("session.json"),
            &serde_json::json!({"id": id, "cwd": "/work", "title": "A title"}),
        );
        put(
            &dir.join("messages.json"),
            &serde_json::json!([{"time": 1}]),
        );
        dir
    }

    #[test]
    fn negative_confirmation_and_a_busy_lock_leave_the_session() {
        let home = tempfile::tempdir().unwrap();
        let dir = session(home.path(), "keep");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = sessions_rm(
            home.path(),
            Some("keep"),
            false,
            &mut Cursor::new(b"n\n"),
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(code, 1);
        assert!(dir.is_dir());
        assert!(String::from_utf8_lossy(&out).contains("Delete session keep (A title)? [y/N] "));

        fs::create_dir_all(dir.join(".state")).unwrap();
        let lock = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(".state").join("session.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        let code = sessions_rm(
            home.path(),
            Some("keep"),
            true,
            &mut Cursor::new(Vec::<u8>::new()),
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(code, 1);
        assert!(dir.is_dir());
        assert!(String::from_utf8_lossy(&err).contains("working"));
    }

    #[test]
    fn a_symlinked_session_is_refused_and_a_real_one_is_removed_with_its_trace() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        put(
            &outside.path().join("session.json"),
            &serde_json::json!({"id": "target"}),
        );
        fs::create_dir_all(home.path().join("sessions")).unwrap();
        std::os::unix::fs::symlink(outside.path(), home.path().join("sessions/target")).unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = sessions_rm(
            home.path(),
            Some("target"),
            true,
            &mut Cursor::new(Vec::<u8>::new()),
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(code, 1);
        assert!(outside.path().join("session.json").is_file());
        assert!(String::from_utf8_lossy(&err).contains("Refusing"));

        let dir = session(home.path(), "real");
        let trace = home.path().join("trace/real");
        fs::create_dir_all(&trace).unwrap();
        fs::write(trace.join("blobs.jsonl"), "blob\n").unwrap();
        let code = sessions_rm(
            home.path(),
            Some("real"),
            true,
            &mut Cursor::new(Vec::<u8>::new()),
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(code, 0);
        assert!(!dir.exists() && !trace.exists());
        assert!(String::from_utf8_lossy(&out).contains("Deleted real"));
    }

    #[test]
    fn dry_run_reports_without_changing_and_gc_removes_the_same_items() {
        let home = tempfile::tempdir().unwrap();
        let trash = home.path().join("trash/old");
        fs::create_dir_all(&trash).unwrap();
        fs::write(trash.join("a.txt"), "trash").unwrap();
        old(&trash.join("a.txt"), 1_000_000);
        let marker = fs::File::create(trash.join(sessions::TRASHED_AT)).unwrap();
        marker
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000))
            .unwrap();
        let trace = home.path().join("trace/orphan");
        fs::create_dir_all(&trace).unwrap();
        fs::write(trace.join("blobs.jsonl"), "blob\n").unwrap();
        let snapshot = home.path().join("snapshots/gone");
        fs::create_dir_all(&snapshot).unwrap();
        fs::write(snapshot.join("workdir"), "/definitely/not/here\n").unwrap();
        fs::write(home.path().join("web.log.1"), "old\n").unwrap();

        let mut output = Vec::new();
        gc(home.path(), 30.0, true, &mut output).unwrap();
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("would remove"));
        assert!(
            trash.exists()
                && trace.exists()
                && snapshot.exists()
                && home.path().join("web.log.1").exists()
        );

        let mut output = Vec::new();
        gc(home.path(), 30.0, false, &mut output).unwrap();
        assert!(String::from_utf8_lossy(&output).contains("Freed"));
        assert!(
            !trash.exists()
                && !trace.exists()
                && !snapshot.exists()
                && !home.path().join("web.log.1").exists()
        );
    }

    #[test]
    fn doctor_prints_no_credential_value() {
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path()).unwrap();
        fs::write(
            home.path().join("auth.json"),
            br#"{"api_keys":{"OPENAI_API_KEY":"sk-fixture-secret"}}"#,
        )
        .unwrap();
        let mut output = Vec::new();
        let _ = doctor(home.path(), cwd.path(), &mut output).unwrap();
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("Freehand"));
        assert!(text.contains("disk"));
        assert!(!text.contains("sk-fixture-secret"));
    }
}
