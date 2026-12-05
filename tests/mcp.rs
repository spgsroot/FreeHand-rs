//! Offline checks for the ported MCP configuration and stdio client: filtering and expansion,
//! the JSON-lines handshake, pagination, server requests, errors, timeouts, redacted diagnostics
//! and process cleanup. Only a local fixture executable runs; no network and no real profile.

use std::env;
use std::fs;
use std::time::{Duration, Instant};

use freehand::mcp::{self, Client};
use serde_json::{Map, Value, json};

#[path = "fixtures/mcp_fixture.rs"]
mod mcp_fixture;

fn fixture() -> String {
    mcp_fixture::server()
        .to_str()
        .expect("fixture path")
        .to_owned()
}

fn spec(mode: &str) -> Map<String, Value> {
    let mut spec = Map::new();
    spec.insert("command".to_owned(), json!(fixture()));
    spec.insert("args".to_owned(), json!([mode]));
    spec
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

fn names(tools: &[Map<String, Value>]) -> Vec<String> {
    tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

#[test]
fn settings_keep_only_startable_servers_and_describe_them() {
    let settings = map(json!({
        "mcp_servers": {
            "files": {"command": "npx", "args": ["-y", "server"]},
            "docs": {"url": "https://example.com/mcp"},
            "empty": {"command": ""},
            "blank": {"url": ""},
            "broken": {"env": {"TOKEN": "x"}},
            "string": "https://example.com/mcp"
        }
    }));
    let found = mcp::servers(&settings);
    let mut found_names: Vec<&str> = found.keys().map(String::as_str).collect();
    found_names.sort_unstable();
    assert_eq!(found_names, ["docs", "files"]);
    let files = found.get("files").and_then(Value::as_object).unwrap();
    assert_eq!(mcp::describe(files), "npx -y server");
    let docs = found.get("docs").and_then(Value::as_object).unwrap();
    assert_eq!(mcp::describe(docs), "https://example.com/mcp");
    assert_eq!(
        mcp::describe(&map(
            json!({"url": "https://example.com/mcp", "command": "npx"})
        )),
        "https://example.com/mcp"
    );
    assert!(mcp::servers(&map(json!({"mcp_servers": []}))).is_empty());
    assert!(mcp::servers(&Map::new()).is_empty());
}

#[test]
fn expansion_reads_the_environment_and_unset_names_vanish() {
    let path = env::var("PATH").expect("PATH is set");
    assert_eq!(mcp::expand(&json!("${PATH}/bin")), format!("{path}/bin"));
    assert_eq!(
        mcp::expand(&json!("${PATH}/${FREEHAND_MCP_TEST_UNSET}")),
        format!("{path}/")
    );
    assert_eq!(mcp::expand(&json!("$PATH")), "$PATH");
    assert_eq!(
        mcp::expand(&json!("${1BAD} ${ } ${-}")),
        "${1BAD} ${ } ${-}"
    );
    assert_eq!(mcp::expand(&json!(3)), "3");
}

#[test]
fn a_stdio_server_is_started_and_answers_the_protocol() {
    let path = env::var("PATH").expect("PATH is set");
    let work = tempfile::tempdir().expect("workdir");
    let cwd = fs::canonicalize(work.path()).expect("physical cwd");
    let mut spec = spec("normal");
    spec.insert("args".to_owned(), json!(["normal", "extra"]));
    spec.insert("env".to_owned(), json!({"FAKE_TOKEN": "${PATH}"}));
    spec.insert("cwd".to_owned(), json!(work.path().to_str().unwrap()));

    let mut client = Client::spawn(&spec, Duration::from_secs(10)).expect("handshake");
    let tools = client.tools().expect("tools");
    assert_eq!(names(&tools), ["echo", "fail", "names"]);

    let result = client
        .call("echo", &map(json!({"text": "hi"})))
        .expect("echo");
    let text = result["content"][0]["text"].as_str().expect("text content");
    let expected = format!(
        "hi | ping: {{}} | roots: -32601 | token: {path} | argv: normal extra | cwd: {}",
        cwd.display()
    );
    assert_eq!(text, expected);

    let failed = client.call("fail", &Map::new()).expect("fail tool");
    assert_eq!(failed["isError"], true);
    let error = client.call("nope", &Map::new()).unwrap_err();
    assert_eq!(error.to_string(), "Unknown tool: nope");
    drop(client);
}

#[test]
fn a_server_that_dies_reports_its_status_and_a_redacted_tail() {
    let mut spec = spec("die");
    spec.insert("env".to_owned(), json!({"FAKE_TOKEN": "top-secret-token"}));
    let error = Client::spawn(&spec, Duration::from_secs(10))
        .err()
        .expect("spawn fails")
        .to_string();
    assert!(
        error.starts_with("the server stopped (exit status 3)"),
        "{error}"
    );
    assert!(error.contains("missing API key: [redacted]"), "{error}");
    assert!(!error.contains("top-secret-token"), "{error}");
}

#[test]
fn stray_stdout_and_stderr_lines_form_one_redacted_tail() {
    let mut spec = spec("noisy");
    spec.insert("env".to_owned(), json!({"FAKE_TOKEN": "top-secret-token"}));
    let error = Client::spawn(&spec, Duration::from_secs(10))
        .err()
        .expect("spawn fails")
        .to_string();
    assert!(error.contains("not a message"), "{error}");
    assert!(error.contains("the token was [redacted]"), "{error}");
    assert!(!error.contains("top-secret-token"), "{error}");
}

#[test]
fn the_diagnostic_tail_keeps_only_the_last_two_thousand_characters() {
    let error = Client::spawn(&spec("chatty"), Duration::from_secs(10))
        .err()
        .expect("spawn fails")
        .to_string();
    assert!(
        error.contains(&format!("{}END", "a".repeat(1997))),
        "{error}"
    );
    assert!(
        !error.contains(&"a".repeat(1998)),
        "tail is longer than the limit"
    );
}

#[test]
fn a_silent_server_times_out_and_is_closed() {
    let started = Instant::now();
    let error = Client::spawn(&spec("silent"), Duration::from_millis(250))
        .err()
        .expect("spawn fails")
        .to_string();
    assert!(
        error.contains("no answer from the server in 0.25 seconds"),
        "{error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "cleanup waited too long"
    );
}

#[test]
fn dropping_a_client_closes_the_server() {
    let root = tempfile::tempdir().expect("marker dir");
    let marker = root.path().join("closed");
    let mut spec = spec("hold");
    spec.insert(
        "env".to_owned(),
        json!({"MARKER": marker.to_str().unwrap()}),
    );
    let client = Client::spawn(&spec, Duration::from_secs(10)).expect("handshake");
    drop(client);
    assert_eq!(fs::read_to_string(marker).expect("marker"), "closed");
}

#[test]
fn a_server_that_cannot_start_says_which_command() {
    let mut spec = Map::new();
    spec.insert(
        "command".to_owned(),
        json!("/nonexistent/freehand-mcp-server"),
    );
    spec.insert("args".to_owned(), json!(["--flag"]));
    let error = Client::spawn(&spec, Duration::from_secs(1))
        .err()
        .expect("spawn fails")
        .to_string();
    assert!(
        error.starts_with("could not start `/nonexistent/freehand-mcp-server --flag`"),
        "{error}"
    );
}

#[test]
fn a_server_that_closes_its_output_without_exiting_is_a_transport_error() {
    let mut spec = Map::new();
    spec.insert("command".to_owned(), json!("/bin/sh"));
    spec.insert("args".to_owned(), json!(["-c", "exec 1>&-; read x"]));
    let mut transport = mcp::stdio::Stdio::spawn(&spec).expect("spawn");
    let started = Instant::now();
    let error = transport
        .receive(Duration::from_secs(1))
        .expect_err("closed output")
        .to_string();
    assert!(
        error.contains("the server closed its output before replying"),
        "{error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "receive waited for a process that never exited"
    );
}

#[test]
fn a_repeated_tools_cursor_is_rejected_instead_of_duplicating_tools() {
    let mut client =
        Client::spawn(&spec("repeat-cursor"), Duration::from_secs(10)).expect("handshake");
    let error = client.tools().expect_err("repeated cursor").to_string();
    assert!(error.contains("cursor"), "{error}");
}

#[test]
fn a_tool_list_beyond_the_page_limit_is_reported_incomplete() {
    let mut client =
        Client::spawn(&spec("endless-cursor"), Duration::from_secs(10)).expect("handshake");
    let error = client.tools().expect_err("incomplete list").to_string();
    assert!(error.contains("50 pages"), "{error}");
}

#[test]
fn non_object_json_diagnostics_do_not_break_later_replies() {
    let mut client =
        Client::spawn(&spec("diagnostics"), Duration::from_secs(10)).expect("handshake");
    assert_eq!(
        names(&client.tools().expect("tools")),
        ["echo", "fail", "names"]
    );
}
