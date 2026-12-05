use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env("FREEHAND_HOME", home)
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn sessions_lists_legacy_history_only_in_the_requested_scope() {
    let cwd = tempfile::tempdir().unwrap();
    let legacy = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/legacy_profile/home"
    ));
    let here = run(legacy, cwd.path(), &["sessions"]);
    assert!(here.status.success());
    assert_eq!(here.stdout, b"No sessions here yet.\n");

    let all = run(legacy, cwd.path(), &["sessions", "list", "--all"]);
    assert!(all.status.success());
    let list = String::from_utf8_lossy(&all.stdout);
    assert!(list.starts_with("20260101-000000-abc123  "), "{list}");
    assert!(
        list.ends_with("  2 calls    0.00M in  Create the fixture note.  /fixture/project\n"),
        "{list}"
    );

    for limit in ["0", "-1"] {
        let empty = run(legacy, cwd.path(), &["sessions", "--all", "--limit", limit]);
        assert!(empty.status.success());
        assert!(empty.stdout.is_empty());
    }
}

#[test]
fn a_negative_session_limit_drops_the_oldest_rows() {
    let profile = tempfile::tempdir().unwrap();
    let home = profile.path();
    for (id, asked) in [("oldest", 1), ("newest", 2)] {
        let session = home.join("sessions").join(id);
        fs::create_dir_all(&session).unwrap();
        fs::write(
            session.join("session.json"),
            format!(r#"{{"id":"{id}","title":"{id}"}}"#),
        )
        .unwrap();
        fs::write(
            session.join("messages.json"),
            format!(r#"[{{"time":{asked}}}]"#),
        )
        .unwrap();
    }
    let output = run(home, home, &["sessions", "--all", "--limit", "-1"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("newest  "), "{stdout}");
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
}

#[test]
fn exports_legacy_sessions_by_prefix_to_stdout_and_an_html_file() {
    let cwd = tempfile::tempdir().unwrap();
    let legacy = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/legacy_profile/home"
    ));
    let md = run(legacy, cwd.path(), &["sessions", "export", "20260101"]);
    assert!(md.status.success());
    let markdown = String::from_utf8_lossy(&md.stdout);
    assert!(markdown.contains("Recorded the note."));
    assert!(!markdown.contains("<context>"));

    let html = run(
        legacy,
        cwd.path(),
        &["sessions", "export", "20260101", "-o", "history.HTML"],
    );
    assert!(html.status.success());
    assert_eq!(html.stdout, b"Exported to history.HTML\n");
    let file = fs::read_to_string(cwd.path().join("history.HTML")).unwrap();
    assert!(file.contains("<main>"));
    assert!(file.contains("Recorded the note."));
}

#[test]
fn corrupt_settings_refuse_a_session_listing_but_not_version() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    std::fs::write(path.join("config.json"), b"[").unwrap();
    let failed = run(path, path, &["sessions", "--all"]);
    assert_eq!(failed.status.code(), Some(2));
    assert!(failed.stdout.is_empty());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("config.json"));
    let version = run(path, path, &["--version"]);
    assert!(version.status.success());
    assert!(version.stdout.starts_with(b"freehand "));
}
