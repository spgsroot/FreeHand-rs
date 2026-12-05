//! `freehand sessions rm`, `doctor`, `gc` and `stats` against isolated profiles. No provider, network
//! or real personal log is reached: HOME and FREEHAND_HOME both point into a temporary directory.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::json;

fn run(
    home: &Path,
    cwd: &Path,
    args: &[&str],
    answer: Option<&str>,
    envs: &[(&str, &str)],
) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_freehand"));
    command
        .env_clear()
        .env("FREEHAND_HOME", home)
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in envs {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("spawn the CLI");
    if let Some(answer) = answer {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(answer.as_bytes())
            .unwrap();
    }
    child.wait_with_output().expect("wait for the CLI")
}

fn session(home: &Path, id: &str, title: &str) -> PathBuf {
    let dir = home.join("sessions").join(id);
    fs::create_dir_all(dir.join(".state")).unwrap();
    fs::write(
        dir.join("session.json"),
        json!({"id": id, "cwd": "/work", "title": title, "interactive": true}).to_string(),
    )
    .unwrap();
    fs::write(dir.join("messages.json"), r#"[{"time":1}]"#).unwrap();
    fs::write(dir.join("config.json"), r#"{"model":"gpt-6-astra"}"#).unwrap();
    fs::write(
        dir.join(".state/meta.json"),
        json!({
            "turn": 1,
            "model_calls": 2,
            "input_tokens": 1_000_000,
            "cached_tokens": 0,
            "cache_write_tokens": 0,
            "output_tokens": 0,
            "cost_known": false,
        })
        .to_string(),
    )
    .unwrap();
    dir
}

#[test]
fn removal_asks_first_and_a_no_keeps_the_session() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let dir = session(home.path(), "keep", "A title");
    let output = run(
        home.path(),
        cwd.path(),
        &["sessions", "rm", "keep"],
        Some("n\n"),
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Delete session keep (A title)? [y/N] "),
        "{stdout}"
    );
    assert!(dir.is_dir());
}

#[test]
fn an_ambiguous_prefix_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let first = session(home.path(), "dup-one", "One");
    let second = session(home.path(), "dup-two", "Two");
    let output = run(
        home.path(),
        cwd.path(),
        &["sessions", "rm", "dup", "--yes"],
        None,
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("No single session matches 'dup'"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(first.is_dir() && second.is_dir());
}

#[test]
fn a_busy_session_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let dir = session(home.path(), "busy", "Busy");
    fs::create_dir_all(dir.join(".state")).unwrap();
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(".state/session.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["sessions", "rm", "busy", "--yes"],
        None,
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("working"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dir.is_dir());
}

#[test]
fn removal_deletes_the_session_and_its_trace_but_not_a_symlink_target() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let dir = session(home.path(), "gone", "Gone");
    let trace = home.path().join("trace/gone");
    fs::create_dir_all(&trace).unwrap();
    fs::write(trace.join("blobs.jsonl"), "blob\n").unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["sessions", "rm", "gone", "--yes"],
        None,
        &[],
    );
    assert_eq!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Deleted gone"));
    assert!(!dir.exists() && !trace.exists());

    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("session.json"), r#"{"id":"outside"}"#).unwrap();
    fs::create_dir_all(home.path().join("sessions")).unwrap();
    std::os::unix::fs::symlink(outside.path(), home.path().join("sessions/link")).unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["sessions", "rm", "link", "--yes"],
        None,
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Refusing"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(outside.path().join("session.json").is_file());
    assert!(home.path().join("sessions/link").is_symlink());

    let linked_home = tempfile::tempdir().unwrap();
    let linked_outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(linked_outside.path().join("outside-session")).unwrap();
    fs::write(
        linked_outside.path().join("outside-session/session.json"),
        r#"{"id":"outside-session"}"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(linked_outside.path(), linked_home.path().join("sessions")).unwrap();
    let output = run(
        linked_home.path(),
        cwd.path(),
        &["sessions", "rm", "outside-session", "--yes"],
        None,
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("symlink"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        linked_outside
            .path()
            .join("outside-session/session.json")
            .is_file()
    );

    let profile_target = tempfile::tempdir().unwrap();
    let profile_link = tempfile::tempdir().unwrap();
    session(profile_target.path(), "through-link", "Through link");
    std::os::unix::fs::symlink(profile_target.path(), profile_link.path().join("profile")).unwrap();
    let output = run(
        &profile_link.path().join("profile"),
        cwd.path(),
        &["sessions", "rm", "through-link", "--yes"],
        None,
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("profile directory is a symlink"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        profile_target
            .path()
            .join("sessions/through-link/session.json")
            .is_file()
    );
}

#[test]
fn gc_dry_run_changes_nothing_and_gc_removes_the_reported_items() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let trash = home.path().join("trash/old-session");
    fs::create_dir_all(&trash).unwrap();
    fs::write(trash.join("a.txt"), "trash").unwrap();
    let marker = fs::File::create(trash.join(".trashed-at")).unwrap();
    marker
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000))
        .unwrap();
    let trace = home.path().join("trace/deleted-session");
    fs::create_dir_all(&trace).unwrap();
    fs::write(trace.join("blobs.jsonl"), "blob\n").unwrap();
    let snapshot = home.path().join("snapshots/gone");
    fs::create_dir_all(&snapshot).unwrap();
    fs::write(snapshot.join("workdir"), "/definitely/not/here\n").unwrap();
    fs::write(home.path().join("web.log.1"), "old\n").unwrap();

    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join("trash")).unwrap();
    std::os::unix::fs::symlink(outside.path(), home.path().join("trash/linked")).unwrap();

    let output = run(home.path(), cwd.path(), &["gc", "--dry-run"], None, &[]);
    assert_eq!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stdout).contains("would remove"));
    assert!(
        trash.exists()
            && trace.exists()
            && snapshot.exists()
            && home.path().join("web.log.1").exists()
    );

    let output = run(home.path(), cwd.path(), &["gc", "--days", "30"], None, &[]);
    assert_eq!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Freed"));
    assert!(
        !trash.exists()
            && !trace.exists()
            && !snapshot.exists()
            && !home.path().join("web.log.1").exists()
    );
    assert!(outside.path().is_dir());
    assert!(home.path().join("trash/linked").is_symlink());

    let linked_home = tempfile::tempdir().unwrap();
    let linked_outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(linked_outside.path().join("linked-trash")).unwrap();
    fs::write(linked_outside.path().join("linked-trash/keep.txt"), "keep").unwrap();
    std::os::unix::fs::symlink(linked_outside.path(), linked_home.path().join("trash")).unwrap();
    let output = run(linked_home.path(), cwd.path(), &["gc"], None, &[]);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        linked_outside
            .path()
            .join("linked-trash/keep.txt")
            .is_file()
    );
}

#[test]
fn doctor_runs_offline_and_never_echoes_a_secret() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("auth.json"),
        r#"{"api_keys":{"OPENAI_API_KEY":"sk-fixture-secret"}}"#,
    )
    .unwrap();
    fs::set_permissions(
        home.path().join("auth.json"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    fs::write(home.path().join("web.json"), "{}").unwrap();
    fs::set_permissions(
        home.path().join("web.json"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["doctor"],
        None,
        &[
            ("OPENAI_API_KEY", "sk-fixture-secret"),
            ("HTTPS_PROXY", "http://user:proxy-secret@example.invalid"),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Freehand"), "{stdout}");
    assert!(stdout.contains("git"), "{stdout}");
    assert!(stdout.contains("disk"), "{stdout}");
    assert!(!stdout.contains("sk-fixture-secret"), "{stdout}");
    assert!(!stdout.contains("proxy-secret"), "{stdout}");
}

#[test]
fn stats_is_repeatable_over_freehand_codex_and_claude_logs() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    session(home.path(), "s1", "Stats");
    let codex = home.path().join(".codex/sessions/2026/rollout-abc.jsonl");
    fs::create_dir_all(codex.parent().unwrap()).unwrap();
    fs::write(
        &codex,
        concat!(
            "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-astra\"}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":",
            "{\"total_token_usage\":{\"input_tokens\":1000000,\"output_tokens\":0}}}}\n"
        ),
    )
    .unwrap();
    let claude = home.path().join(".claude/projects/project/one.jsonl");
    fs::create_dir_all(claude.parent().unwrap()).unwrap();
    fs::write(
        &claude,
        concat!(
            "{\"type\":\"assistant\",\"requestId\":\"r1\",\"message\":{\"id\":\"m1\",",
            "\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":250000,",
            "\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":0}}}\n"
        ),
    )
    .unwrap();

    let first = run(
        home.path(),
        cwd.path(),
        &["stats", "--days", "7"],
        None,
        &[],
    );
    let second = run(
        home.path(),
        cwd.path(),
        &["stats", "--days", "7"],
        None,
        &[],
    );
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(first.stdout, second.stdout);
    let stdout = String::from_utf8_lossy(&first.stdout);
    assert!(stdout.contains("Freehand"), "{stdout}");
    assert!(stdout.contains("Codex"), "{stdout}");
    assert!(stdout.contains("Claude Code"), "{stdout}");
    assert!(stdout.contains("$10.00"), "{stdout}");
    assert!(stdout.contains("$1.00"), "{stdout}");

    let by_model = run(
        home.path(),
        cwd.path(),
        &["stats", "--days", "7", "--by-model"],
        None,
        &[],
    );
    assert!(
        String::from_utf8_lossy(&by_model.stdout).contains("Freehand · gpt-6-astra"),
        "{}",
        String::from_utf8_lossy(&by_model.stdout)
    );
}
