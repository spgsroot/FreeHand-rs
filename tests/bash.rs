//! Offline checks for the ported Bash tool: the policy filter, real `bash -lc` execution in the
//! configured workdir, the capture/truncation rules, and process-group cleanup on timeout and
//! cancel. Only `printf`, `pwd`, `touch`, `dd` and `sleep` run; no network and no real profile.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use freehand::runtime::Cancel;
use freehand::runtime::bash::{Bash, Error, Hooks, Outcome, truncate_middle};
use freehand::runtime::shellenv::{self, Environment};
use serde_json::{Map, Value, json};

#[derive(Default)]
struct Recorder {
    pre: Vec<String>,
    post: Vec<(String, i32, f64)>,
    block: Option<String>,
}

impl Hooks for Recorder {
    fn pre_bash(&mut self, command: &str) -> Option<String> {
        self.pre.push(command.to_owned());
        self.block.clone()
    }

    fn post_bash(&mut self, command: &str, exit_code: i32, duration_s: f64) {
        self.post.push((command.to_owned(), exit_code, duration_s));
    }
}

struct Fixture {
    #[allow(dead_code)]
    root: tempfile::TempDir,
    work: PathBuf,
    session: PathBuf,
    bash: Bash,
}

fn fixture(configure: impl FnOnce(&mut Map<String, Value>)) -> Fixture {
    let root = tempfile::tempdir().expect("temp session");
    let work = root.path().join("work");
    fs::create_dir_all(&work).expect("workdir");
    let home = root.path().join("home");
    fs::create_dir_all(&home).expect("home");
    let session = root.path().join("session");
    let mut config = Map::new();
    config.insert("workdir".to_owned(), json!(work));
    configure(&mut config);
    let environment = environment(&[
        ("PATH", "/usr/bin:/bin"),
        ("HOME", home.to_str().expect("home path")),
        ("OPENAI_API_KEY", "sk-1"),
        ("MY_TOKEN", "token"),
        ("NORMAL_VAR", "ok"),
    ]);
    let bash = Bash::new(session.clone(), config).with_environment(environment);
    Fixture {
        root,
        work,
        session,
        bash,
    }
}

fn environment(pairs: &[(&str, &str)]) -> Environment {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), OsString::from(value)))
        .collect()
}

fn strings(environment: &Environment) -> BTreeMap<String, String> {
    environment
        .iter()
        .map(|(key, value)| (key.clone(), value.to_string_lossy().into_owned()))
        .collect()
}

fn expected(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().expect("argument object").clone()
}

#[test]
fn truncate_middle_keeps_head_and_tail() {
    let text = format!("{}{}", "a".repeat(100), "b".repeat(100));
    let shown = truncate_middle(&text, 50, Some(Path::new("/x/out.txt")));
    assert!(
        shown.starts_with(&"a".repeat(25)) && shown.ends_with(&"b".repeat(25)),
        "{shown}"
    );
    assert!(
        shown.contains("150 chars truncated; full output: /x/out.txt"),
        "{shown}"
    );
    assert_eq!(truncate_middle("short", 50, None), "short");
}

#[test]
fn shell_environment_policy_filters_like_python() {
    let base = environment(&[
        ("PATH", "/usr/bin"),
        ("HOME", "/tmp/u"),
        ("OPENAI_API_KEY", "sk-1"),
        ("MY_TOKEN", "t"),
        ("AWS_SECRET_ACCESS_KEY", "s"),
        ("NORMAL_VAR", "ok"),
    ]);
    assert_eq!(strings(&shellenv::filter_env(&base, None)), strings(&base));

    let scrubbed = shellenv::filter_env(
        &base,
        Some(&json!({"inherit": "all", "ignore_default_excludes": false})),
    );
    assert!(scrubbed.contains_key("NORMAL_VAR") && scrubbed.contains_key("PATH"));
    for key in ["OPENAI_API_KEY", "MY_TOKEN", "AWS_SECRET_ACCESS_KEY"] {
        assert!(
            !scrubbed.contains_key(key),
            "{key} survived the default excludes"
        );
    }

    let core = shellenv::filter_env(
        &base,
        Some(&json!({"inherit": "core", "exclude": ["HOME"], "set": {"CUSTOM": "1"}})),
    );
    assert_eq!(
        strings(&core),
        expected(&[("PATH", "/usr/bin"), ("CUSTOM", "1")])
    );

    let only = shellenv::filter_env(
        &base,
        Some(&json!({"inherit": "all", "include_only": ["NORMAL_*"]})),
    );
    assert_eq!(strings(&only), expected(&[("NORMAL_VAR", "ok")]));

    let none = shellenv::filter_env(
        &base,
        Some(&json!({"inherit": "none", "set": {"CUSTOM": "1"}})),
    );
    assert_eq!(strings(&none), expected(&[("CUSTOM", "1")]));

    let folded = shellenv::filter_env(
        &base,
        Some(&json!({"inherit": "all", "exclude": ["*token*"]})),
    );
    assert!(!folded.contains_key("MY_TOKEN") && folded.contains_key("OPENAI_API_KEY"));

    let bracketed = shellenv::filter_env(
        &base,
        Some(&json!({"inherit": "all", "exclude": ["[A-M]*"]})),
    );
    for key in ["AWS_SECRET_ACCESS_KEY", "HOME", "MY_TOKEN"] {
        assert!(!bracketed.contains_key(key), "{key} should match [A-M]*");
    }
    for key in ["NORMAL_VAR", "OPENAI_API_KEY", "PATH"] {
        assert!(bracketed.contains_key(key), "{key} should not match [A-M]*");
    }
}

#[test]
fn bash_inherits_the_workdir_and_combines_stdout_with_stderr() {
    let fixture = fixture(|_| {});
    let command =
        "pwd -P; printf 'out\\n'; printf 'err\\n' >&2; printf '%s' \"$FREEHAND_SESSION\"; exit 3";
    let mut hooks = Recorder::default();
    let outcome = fixture
        .bash
        .run(
            &args(json!({"command": command})),
            0,
            1,
            &mut hooks,
            &Cancel::new(),
        )
        .expect("bash run");
    let Outcome::Ran(run) = outcome else {
        panic!("unexpected refusal: {outcome:?}");
    };
    let work = fs::canonicalize(&fixture.work).expect("canonical workdir");
    let body = format!(
        "{}\nout\nerr\n{}",
        work.display(),
        fixture.session.display()
    );
    let (shown, tail) = run.text.rsplit_once('\n').expect("status tail");
    assert_eq!(shown, body);
    assert!(
        tail.starts_with("[exit 3, ") && tail.ends_with("s]"),
        "{tail}"
    );
    assert_eq!(run.exit_code, 3);
    assert!(!run.killed);
    assert_eq!(run.chars, body.chars().count());
    assert_eq!(
        run.output_path,
        fixture.session.join("log/outputs/t000_c1.txt")
    );
    assert_eq!(
        fs::read_to_string(&run.output_path).expect("capture"),
        format!("$ {command}\n{body}")
    );
    assert_eq!(hooks.pre, vec![command]);
    assert_eq!(hooks.post.len(), 1);
    assert_eq!(hooks.post[0].0, command);
    assert_eq!(hooks.post[0].1, 3);
    assert!(hooks.post[0].2 >= 0.0);
}

#[test]
fn refuses_invalid_timeouts_and_blocked_commands_before_starting_a_process() {
    let fixture = fixture(|_| {});
    let marker = fixture.work.join("started");
    for (timeout, message) in [
        (
            json!("soon"),
            "bash: timeout_s must be a number of seconds, got \"soon\"; the command was not run",
        ),
        (
            json!(0),
            "bash: timeout_s must be between 1 and 86400 seconds, got 0; the command was not run",
        ),
        (
            json!(86_401),
            "bash: timeout_s must be between 1 and 86400 seconds, got 86401; the command was not run",
        ),
    ] {
        let outcome = fixture
            .bash
            .run(
                &args(json!({"command": "touch started", "timeout_s": timeout})),
                0,
                1,
                &mut (),
                &Cancel::new(),
            )
            .expect("refusal");
        assert_eq!(outcome, Outcome::Refused(message.to_owned()));
    }
    assert!(!marker.exists(), "a refused command ran");

    let mut hooks = Recorder {
        block: Some("blocked by policy".to_owned()),
        ..Recorder::default()
    };
    let outcome = fixture
        .bash
        .run(
            &args(json!({"command": "touch started"})),
            0,
            2,
            &mut hooks,
            &Cancel::new(),
        )
        .expect("blocked");
    assert_eq!(
        outcome,
        Outcome::Refused("bash: blocked by hook: blocked by policy".to_owned())
    );
    assert!(hooks.post.is_empty());
    assert!(!marker.exists(), "a blocked command ran");

    let mut allowing = Recorder {
        block: Some(String::new()),
        ..Recorder::default()
    };
    let outcome = fixture
        .bash
        .run(
            &args(json!({"command": "touch started"})),
            0,
            3,
            &mut allowing,
            &Cancel::new(),
        )
        .expect("empty refusal");
    assert!(matches!(outcome, Outcome::Ran(_)));
    assert!(marker.exists(), "an empty hook reason must not block");

    assert!(!fixture.session.join("log/outputs/t000_c1.txt").exists());
}

#[test]
fn transcript_output_is_truncated_in_the_middle_and_names_the_capture() {
    let fixture = fixture(|config| {
        config.insert("tool_output_max_chars".to_owned(), json!(20));
    });
    let outcome = fixture
        .bash
        .run(
            &args(json!({"command": "printf '0123456789%.0s' {1..12}"})),
            0,
            1,
            &mut (),
            &Cancel::new(),
        )
        .expect("bash run");
    let Outcome::Ran(run) = outcome else {
        panic!("unexpected refusal: {outcome:?}");
    };
    assert_eq!(run.chars, 120);
    let marker = format!(
        "…[100 chars truncated; full output: {}]…",
        run.output_path.display()
    );
    assert!(run.text.contains(&marker), "{}", run.text);
    let (shown, tail) = run.text.rsplit_once('\n').expect("status tail");
    assert!(tail.starts_with("[exit 0, "), "{tail}");
    assert!(shown.starts_with("0123456789\n…["), "{shown}");
    assert!(shown.ends_with("0123456789"), "{shown}");
}

#[test]
fn captures_over_four_megabytes_keep_the_first_and_last_two_megabytes() {
    let fixture = fixture(|config| {
        config.insert("tool_output_max_chars".to_owned(), json!(4_100_000));
    });
    let outcome = fixture
        .bash
        .run(
            &args(json!({"command": "dd if=/dev/zero bs=100000 count=45 2>/dev/null"})),
            0,
            1,
            &mut (),
            &Cancel::new(),
        )
        .expect("bash run");
    let Outcome::Ran(run) = outcome else {
        panic!("unexpected refusal: {outcome:?}");
    };
    assert!((4_000_000..4_100_000).contains(&run.chars), "{}", run.chars);
    assert!(run.text.contains("bytes omitted here; full output:"));
    assert!(run.text.starts_with('\0'));
}

#[test]
fn timeout_kills_the_process_group_and_reaps_the_child() {
    let fixture = fixture(|config| {
        config.insert("bash_timeout_s".to_owned(), json!(120));
    });
    let started = Instant::now();
    let outcome = fixture
        .bash
        .run(
            &args(json!({"command": "sleep 30 & echo $! > child.pid; wait", "timeout_s": 1})),
            0,
            1,
            &mut (),
            &Cancel::new(),
        )
        .expect("bash run");
    let elapsed = started.elapsed();
    let Outcome::Ran(run) = outcome else {
        panic!("unexpected refusal: {outcome:?}");
    };
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    assert!(run.killed);
    assert_eq!(run.exit_code, -9);
    assert!(
        run.text.ends_with("[killed after 1s timeout]"),
        "{}",
        run.text.escape_debug()
    );
    let child = child_pid(&fixture.work);
    assert!(
        wait_gone(child),
        "the sleep process {child} survived the process-group kill"
    );
}

#[test]
fn cancelling_an_interrupt_kills_the_process_group_and_reaps_the_child() {
    let fixture = fixture(|_| {});
    let cancel = Cancel::new();
    let signal = cancel.clone();
    let pid_path = fixture.work.join("child.pid");
    let interrupt = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pid_path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        signal.cancel();
        pid_path.exists()
    });
    let started = Instant::now();
    let outcome = fixture.bash.run(
        &args(json!({"command": "sleep 30 & echo $! > child.pid; wait", "timeout_s": 60})),
        0,
        1,
        &mut (),
        &cancel,
    );
    let started_command = interrupt.join().expect("interrupt thread");
    assert!(started_command, "the command did not start before cancel");
    assert!(matches!(outcome, Err(Error::Cancelled)), "{outcome:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
    let child = child_pid(&fixture.work);
    assert!(
        wait_gone(child),
        "the sleep process {child} survived the process-group kill"
    );
}

#[test]
fn commands_receive_the_filtered_environment_and_the_session_variable() {
    let fixture = fixture(|config| {
        config.insert(
            "shell_environment_policy".to_owned(),
            json!({"inherit": "all", "ignore_default_excludes": false, "set": {"CUSTOM": "kept"}}),
        );
    });
    let command = "printf '%s|%s|%s|%s' \"$CUSTOM\" \"${OPENAI_API_KEY-unset}\" \"${NORMAL_VAR-unset}\" \"$FREEHAND_SESSION\"";
    let outcome = fixture
        .bash
        .run(
            &args(json!({"command": command})),
            0,
            1,
            &mut (),
            &Cancel::new(),
        )
        .expect("bash run");
    let Outcome::Ran(run) = outcome else {
        panic!("unexpected refusal: {outcome:?}");
    };
    let (body, tail) = run.text.rsplit_once('\n').expect("status tail");
    assert_eq!(
        body,
        format!("kept|unset|ok|{}", fixture.session.display()),
        "{tail}"
    );
}

fn child_pid(work: &Path) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(text) = fs::read_to_string(work.join("child.pid"))
            && let Ok(pid) = text.trim().parse()
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "the command did not write child.pid"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn gone(pid: i32) -> bool {
    // SAFETY: signal 0 only checks whether the process exists.
    let result = unsafe { libc::kill(pid, 0) };
    result == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

fn wait_gone(pid: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if gone(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}
