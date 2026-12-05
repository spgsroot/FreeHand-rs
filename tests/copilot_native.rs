//! The native Copilot path through the shared turn loop and CLI. A deterministic Rust fixture
//! speaks the official runtime's Content-Length JSON-RPC protocol; no real runtime, sign-in,
//! credential or network is used. The tests cover a tool continuation, cancellation, policy refusal and the
//! nonofficial-route and missing-runtime diagnostics.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct Fixture {
    _dir: tempfile::TempDir,
    runtime: PathBuf,
    scenario: String,
    capture: PathBuf,
}

fn fixture(scenario: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("fixture directory");
    let capture = dir.path().join("capture.jsonl");
    Fixture {
        _dir: dir,
        runtime: PathBuf::from(env!("CARGO_BIN_EXE_copilot-runtime-fixture")),
        scenario: scenario.to_owned(),
        capture,
    }
}

fn home(config: Value, signed_in: bool) -> tempfile::TempDir {
    let home = tempfile::tempdir().expect("home");
    fs::create_dir_all(home.path().join("sessions")).expect("sessions");
    fs::write(home.path().join("config.json"), config.to_string()).expect("config");
    if signed_in {
        fs::write(
            home.path().join("copilot-status.json"),
            json!({"authenticated": true, "login": "octocat"}).to_string(),
        )
        .expect("copilot status");
    }
    home
}

fn copilot_home(signed_in: bool) -> tempfile::TempDir {
    home(
        json!({"provider": "copilot", "model": "test-model"}),
        signed_in,
    )
}

fn command(home: &Path, cwd: &Path, fixture: Option<&Fixture>, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_freehand"));
    command
        .env_clear()
        .env("FREEHAND_HOME", home)
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .current_dir(cwd)
        .args(args);
    if let Some(fixture) = fixture {
        command
            .env("COPILOT_CLI_PATH", &fixture.runtime)
            .env("COPILOT_FIXTURE_SCENARIO", &fixture.scenario)
            .env("COPILOT_FIXTURE_CAPTURE", &fixture.capture);
    }
    command
}

fn run(home: &Path, cwd: &Path, fixture: Option<&Fixture>, args: &[&str]) -> Output {
    command(home, cwd, fixture, args)
        .output()
        .expect("spawn the native CLI")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn records(fixture: &Fixture) -> Vec<Value> {
    let bytes = fs::read(&fixture.capture).unwrap_or_default();
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn methods(fixture: &Fixture) -> Vec<String> {
    records(fixture)
        .iter()
        .filter_map(|record| record["method"].as_str().map(str::to_owned))
        .collect()
}

fn params(fixture: &Fixture, method: &str) -> Vec<Value> {
    records(fixture)
        .into_iter()
        .filter(|record| record["method"] == method)
        .map(|record| record["params"].clone())
        .collect()
}

fn wait_for(fixture: &Fixture, method: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if methods(fixture).iter().any(|seen| seen == method) {
            return;
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("the fixture never saw {method}");
}

fn session_dirs(home: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(home.join("sessions"))
        .unwrap_or_else(|_| panic!("read {}", home.join("sessions").display()))
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    found.sort();
    found
}

fn transcript(dir: &Path) -> Vec<Value> {
    let value: Value =
        serde_json::from_slice(&fs::read(dir.join("transcript.json")).unwrap()).unwrap();
    value["items"].as_array().unwrap().clone()
}

fn meta(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join(".state/meta.json")).unwrap()).unwrap()
}

#[test]
fn a_turn_runs_the_shell_tool_and_continues_with_the_imported_history() {
    let fixture = fixture("turn");
    let home = copilot_home(true);
    let cwd = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        Some(&fixture),
        &["-p", "Use the tool."],
    );
    assert!(
        output.status.success(),
        "status: {:?}\nstderr: {}",
        output.status,
        stderr(&output)
    );
    assert_eq!(stdout(&output), "The tool said hello-from-tool.\n");

    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    let items = transcript(&dirs[0]);
    let assistant_call = items
        .iter()
        .find(|item| {
            item.get("role").and_then(Value::as_str) == Some("assistant")
                && item.get("tool_calls").is_some()
        })
        .expect("the assistant tool call is in the editable transcript");
    assert_eq!(assistant_call["tool_calls"][0]["id"], "call1");
    assert_eq!(assistant_call["tool_calls"][0]["function"]["name"], "bash");
    let result = items
        .iter()
        .find(|item| item.get("role").and_then(Value::as_str) == Some("tool"))
        .expect("the tool result is in the editable transcript");
    assert_eq!(result["tool_call_id"], "call1");
    assert!(
        result["content"]
            .as_str()
            .is_some_and(|text| text.contains("hello-from-tool")),
        "unexpected tool output: {}",
        result["content"]
    );
    assert_eq!(
        items
            .iter()
            .filter(|item| item.get("role").and_then(Value::as_str) == Some("assistant"))
            .count(),
        2
    );
    assert_eq!(meta(&dirs[0])["auth"], "copilot");

    let sent = params(&fixture, "session.sendMessages");
    assert_eq!(sent.len(), 2, "one declaration-only request per model call");
    for request in &sent {
        assert_eq!(request["messages"], json!([]));
        assert_eq!(request["maxToolTurns"], 1);
    }
    let imports = params(&fixture, "session.history.importConversation");
    assert_eq!(imports.len(), 2);
    let second = imports[1]["events"].as_array().expect("imported events");
    let start = second
        .iter()
        .find(|event| event["type"] == "tool.execution_start")
        .expect("the imported assistant call");
    assert_eq!(start["data"]["toolCallId"], "call1");
    assert_eq!(start["data"]["toolName"], "bash");
    let complete = second
        .iter()
        .find(|event| event["type"] == "tool.execution_complete")
        .expect("the edited tool result reaches the next request");
    assert_eq!(complete["data"]["toolCallId"], "call1");
    assert!(
        complete["data"]["result"]["content"]
            .as_str()
            .is_some_and(|text| text.contains("hello-from-tool"))
    );
    let created = params(&fixture, "session.create");
    assert_eq!(created.len(), 2);
    let tool = &created[0]["tools"]["definitions"][0];
    assert_eq!(tool["name"], "bash");
    assert_eq!(tool["hasHandler"], false);
    assert_eq!(
        created[0]["tools"]["availableTools"],
        json!(["custom:bash"])
    );
    assert_eq!(created[0]["github"]["fetchManagedSettings"], true);
}

#[test]
fn cancellation_stops_the_turn_without_a_partial_tool_output() {
    let fixture = fixture("cancel");
    let home = copilot_home(true);
    let cwd = tempfile::tempdir().unwrap();
    let child = command(
        home.path(),
        cwd.path(),
        Some(&fixture),
        &["-p", "Wait for the model."],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn the native CLI");
    wait_for(&fixture, "session.sendMessages");
    assert_eq!(
        unsafe { libc::kill(child.id() as i32, libc::SIGINT) },
        0,
        "send SIGINT to the CLI"
    );
    let output = child.wait_with_output().expect("the interrupted CLI exits");
    assert_eq!(
        output.status.code(),
        Some(130),
        "stderr: {}",
        stderr(&output)
    );

    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    let items = transcript(&dirs[0]);
    assert!(
        items
            .iter()
            .all(|item| item.get("role").and_then(Value::as_str) != Some("tool")),
        "a cancelled turn must not keep a tool output: {items:?}"
    );
    assert!(
        items.iter().all(|item| item.get("tool_calls").is_none()),
        "a cancelled turn must not keep a partial assistant call: {items:?}"
    );
    let seen = methods(&fixture);
    assert!(seen.iter().any(|method| method == "session.abort"));
    assert!(seen.iter().any(|method| method == "session.delete"));
}

#[test]
fn a_managed_policy_refusal_leaves_no_partial_tool_output() {
    for scenario in ["policy", "policy-during"] {
        let fixture = fixture(scenario);
        let home = copilot_home(true);
        let cwd = tempfile::tempdir().unwrap();
        let output = run(home.path(), cwd.path(), Some(&fixture), &["-p", "Do work."]);
        assert!(!output.status.success(), "{scenario}: {}", stdout(&output));
        assert!(
            stderr(&output).contains("managed settings"),
            "{scenario}: {}",
            stderr(&output)
        );

        let dirs = session_dirs(home.path());
        assert_eq!(dirs.len(), 1);
        let items = transcript(&dirs[0]);
        assert!(
            items.iter().all(|item| item.get("tool_calls").is_none()),
            "{scenario}: a refused turn kept a tool call: {items:?}"
        );
        assert!(
            items
                .iter()
                .all(|item| item.get("role").and_then(Value::as_str) != Some("tool")),
            "{scenario}: a refused turn kept a tool output: {items:?}"
        );
        let seen = methods(&fixture);
        if scenario == "policy" {
            assert!(!seen.iter().any(|method| method == "session.sendMessages"));
            assert!(
                !seen
                    .iter()
                    .any(|method| method == "session.history.importConversation")
            );
        } else {
            assert!(seen.iter().any(|method| method == "session.sendMessages"));
        }
    }
}

#[test]
fn a_nonofficial_copilot_route_is_refused_before_the_runtime_starts() {
    let fixture = fixture("models");
    let home = home(
        json!({
            "provider": "copilot",
            "model": "test-model",
            "api_base": "https://example.com",
        }),
        true,
    );
    let cwd = tempfile::tempdir().unwrap();
    let output = run(home.path(), cwd.path(), Some(&fixture), &["-p", "x"]);
    assert_eq!(output.status.code(), Some(1), "stdout: {}", stdout(&output));
    assert!(
        stderr(&output).contains("custom endpoints"),
        "stderr: {}",
        stderr(&output)
    );
    assert!(
        records(&fixture).is_empty(),
        "the runtime must not be started for a custom endpoint"
    );
}

#[test]
fn a_missing_runtime_is_reported_by_the_cli() {
    let home = copilot_home(true);
    let cwd = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();
    let mut cli = command(home.path(), cwd.path(), None, &["-p", "x"]);
    cli.env("HOME", empty.path());
    let output = cli.output().expect("spawn the CLI");
    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("Install the official GitHub Copilot runtime"),
        "stderr: {}",
        stderr(&output)
    );
}
