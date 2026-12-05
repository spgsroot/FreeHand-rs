//! Offline checks for the profile-only lifecycle hooks: event payloads, pre_bash refusal through
//! the Bash tool, timeout kill, cwd rules and the profile-only config path. No network, no model
//! API and no real profile.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use freehand::runtime::Cancel;
use freehand::runtime::bash::{Bash, Hooks, Outcome};
use freehand::runtime::user_hooks::{self, TurnStatus, UserHooks};
use serde_json::{Map, Value, json};

struct Fixture {
    root: tempfile::TempDir,
    home: PathBuf,
    session: PathBuf,
    cwd: PathBuf,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("temporary root");
    let home = root.path().join("home");
    let session = root.path().join("sessions/20260101-000000-abc123");
    let cwd = root.path().join("work");
    for path in [&home, &session, &cwd] {
        fs::create_dir_all(path).expect("fixture directory");
    }
    Fixture {
        root,
        home,
        session,
        cwd,
    }
}

fn write_settings(fixture: &Fixture, hooks: Value) {
    write_hooks(&fixture.home, hooks);
}

fn write_hooks(home: &Path, hooks: Value) {
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({"hooks": hooks})).expect("settings JSON"),
    )
    .expect("settings file");
}

fn script(fixture: &Fixture, name: &str, body: &str) -> String {
    let path = fixture.root.path().join(name);
    fs::write(&path, body).expect("hook script");
    path.display().to_string()
}

fn command(script: &str, log: &Path) -> String {
    format!("sh {script} {}", log.display())
}

fn record(fixture: &Fixture) -> String {
    script(fixture, "record.sh", "#!/bin/sh\ncat >> \"$1\"\n")
}

fn log_path(fixture: &Fixture) -> PathBuf {
    fixture.root.path().join("hook.log")
}

fn events(fixture: &Fixture) -> Vec<Value> {
    fs::read_to_string(log_path(fixture))
        .expect("hook log")
        .lines()
        .map(|line| serde_json::from_str(line).expect("hook event JSON"))
        .collect()
}

fn args(command: &str) -> Map<String, Value> {
    json!({"command": command})
        .as_object()
        .expect("argument object")
        .clone()
}

fn bash_config(cwd: &Path) -> Map<String, Value> {
    json!({"workdir": cwd.to_str().unwrap_or_default()})
        .as_object()
        .expect("config object")
        .clone()
}

#[test]
fn only_the_profile_config_supplies_hooks() {
    let fixture = fixture();
    let home_log = log_path(&fixture);
    let record = record(&fixture);
    write_settings(
        &fixture,
        json!({"pre_bash": [{"command": command(&record, &home_log), "timeout_s": 5}]}),
    );
    let deny = script(
        &fixture,
        "deny.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'session blocked' >&2\nexit 2\n",
    );
    write_hooks(
        &fixture.session,
        json!({"pre_bash": [command(&deny, &home_log)]}),
    );

    let specs = user_hooks::configured(&fixture.home, "pre_bash");
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].command, command(&record, &home_log));
    assert_eq!(specs[0].timeout_s, 5.0);

    let mut hooks = UserHooks::new(&fixture.home, &fixture.session, &fixture.cwd);
    assert_eq!(hooks.pre_bash("echo hi"), None);
    let events = events(&fixture);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "pre_bash");
    assert_eq!(events[0]["session"], "20260101-000000-abc123");
    assert_eq!(events[0]["command"], "echo hi");
}

#[test]
fn pre_bash_refusal_reaches_bash_and_post_bash_records() {
    let fixture = fixture();
    let log = log_path(&fixture);
    let deny = script(
        &fixture,
        "deny.sh",
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> \"$1\"\n\
         case \"$body\" in *forbidden*) echo 'blocked by policy' >&2; exit 2;; esac\n",
    );
    let record = record(&fixture);
    write_settings(
        &fixture,
        json!({
            "pre_bash": [command(&deny, &log)],
            "post_bash": [command(&record, &log)],
        }),
    );
    let mut hooks = UserHooks::new(&fixture.home, &fixture.session, &fixture.cwd);
    let bash = Bash::new(fixture.session.clone(), bash_config(&fixture.cwd));

    let outcome = bash
        .run(&args("echo forbidden"), 1, 1, &mut hooks, &Cancel::new())
        .expect("bash result");
    assert_eq!(
        outcome,
        Outcome::Refused("bash: blocked by hook: blocked by policy".to_owned())
    );
    assert!(!fixture.session.join("log/outputs/t001_c1.txt").exists());

    let outcome = bash
        .run(&args("printf allowed"), 1, 2, &mut hooks, &Cancel::new())
        .expect("bash result");
    assert!(matches!(outcome, Outcome::Ran(_)));

    let events = events(&fixture);
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["event"], "pre_bash");
    assert_eq!(events[0]["command"], "echo forbidden");
    assert_eq!(events[1]["event"], "pre_bash");
    assert_eq!(events[1]["command"], "printf allowed");
    assert_eq!(events[2]["event"], "post_bash");
    assert_eq!(events[2]["command"], "printf allowed");
    assert_eq!(events[2]["exit_code"], 0);
    assert!(
        events[2]["duration_s"]
            .as_f64()
            .is_some_and(|value| value >= 0.0)
    );
}

#[test]
fn session_start_bash_and_turn_events_carry_their_payloads() {
    let fixture = fixture();
    let log = log_path(&fixture);
    let record = record(&fixture);
    write_settings(
        &fixture,
        json!({
            "on_session_start": [command(&record, &log)],
            "post_bash": [command(&record, &log)],
            "post_turn": [command(&record, &log)],
        }),
    );
    let mut hooks = UserHooks::new(&fixture.home, &fixture.session, &fixture.cwd);
    hooks.on_session_start();
    hooks.post_bash("echo hi", 3, 0.12345);
    hooks.post_turn(TurnStatus::Replied, 1.25);

    let raw = fs::read_to_string(&log).expect("hook log");
    assert!(raw.contains("\"event\": \"on_session_start\""), "{raw}");
    let events = events(&fixture);
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["event"], "on_session_start");
    assert_eq!(events[0]["session"], "20260101-000000-abc123");
    assert_eq!(events[0]["cwd"], fixture.cwd.to_string_lossy().as_ref());
    assert_eq!(events[1]["event"], "post_bash");
    assert_eq!(events[1]["exit_code"], 3);
    assert_eq!(events[1]["duration_s"], 0.123);
    assert_eq!(events[2]["event"], "post_turn");
    assert_eq!(events[2]["status"], "replied");
    assert_eq!(events[2]["elapsed_s"], 1.25);
}

#[test]
fn a_timed_out_hook_is_killed_and_does_not_stop_non_blocking_events() {
    let fixture = fixture();
    write_settings(
        &fixture,
        json!({
            "pre_bash": [{"command": "exec sleep 5", "timeout_s": 1}],
            "post_bash": [{"command": "exec sleep 5", "timeout_s": 1}],
        }),
    );
    let mut hooks = UserHooks::new(&fixture.home, &fixture.session, &fixture.cwd);
    let started = Instant::now();
    assert_eq!(
        hooks.pre_bash("anything"),
        Some("hook timed out after 1s".to_owned())
    );
    assert!(started.elapsed() < Duration::from_secs(4));
    let started = Instant::now();
    hooks.post_bash("anything", 1, 0.0);
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn a_failing_non_blocking_hook_does_not_stop_later_hooks() {
    let fixture = fixture();
    let log = log_path(&fixture);
    let record = record(&fixture);
    write_settings(
        &fixture,
        json!({"post_bash": ["exit 1", command(&record, &log)]}),
    );
    let mut hooks = UserHooks::new(&fixture.home, &fixture.session, &fixture.cwd);
    hooks.post_bash("echo hi", 0, 0.0);
    assert_eq!(events(&fixture)[0]["event"], "post_bash");
}

#[test]
fn refusal_prefers_stderr_and_falls_back_to_stdout_then_status() {
    let fixture = fixture();
    let stdout = script(
        &fixture,
        "stdout.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'denied on stdout'\nexit 3\n",
    );
    let empty = script(&fixture, "empty.sh", "#!/bin/sh\ncat >/dev/null\nexit 4\n");
    let log = log_path(&fixture);
    write_settings(
        &fixture,
        json!({"pre_bash": [command(&stdout, &log), command(&empty, &log)]}),
    );
    let mut hooks = UserHooks::new(&fixture.home, &fixture.session, &fixture.cwd);
    assert_eq!(
        hooks.pre_bash("echo hi"),
        Some("denied on stdout".to_owned())
    );
    write_settings(&fixture, json!({"pre_bash": [command(&empty, &log)]}));
    assert_eq!(
        hooks.pre_bash("echo hi"),
        Some("hook exited with status 4".to_owned())
    );
}

#[test]
fn cwd_is_used_only_when_it_is_a_directory() {
    let fixture = fixture();
    let log = log_path(&fixture);
    let pwd = script(&fixture, "pwd.sh", "#!/bin/sh\npwd >> \"$1\"\n");
    write_settings(
        &fixture,
        json!({"on_session_start": [{"command": command(&pwd, &log)}]}),
    );

    let missing = fixture.root.path().join("missing");
    user_hooks::run_event(
        &fixture.home,
        "on_session_start",
        &Map::new(),
        Some(&missing),
        false,
    );
    user_hooks::run_event(
        &fixture.home,
        "on_session_start",
        &Map::new(),
        Some(&fixture.cwd),
        false,
    );

    let lines: Vec<PathBuf> = fs::read_to_string(&log)
        .expect("hook log")
        .lines()
        .map(PathBuf::from)
        .collect();
    assert_eq!(lines.len(), 2);
    let current = fs::canonicalize(std::env::current_dir().expect("cwd")).expect("canonical cwd");
    assert_eq!(fs::canonicalize(&lines[0]).expect("first cwd"), current);
    let work = fs::canonicalize(&fixture.cwd).expect("canonical workdir");
    assert_eq!(fs::canonicalize(&lines[1]).expect("second cwd"), work);
}

#[test]
fn an_unreadable_settings_file_supplies_no_hooks() {
    let fixture = fixture();
    fs::write(fixture.home.join("config.json"), "{not json").expect("broken settings");
    assert!(user_hooks::configured(&fixture.home, "pre_bash").is_empty());
    let mut hooks = UserHooks::new(&fixture.home, &fixture.session, &fixture.cwd);
    assert_eq!(hooks.pre_bash("echo hi"), None);
}
