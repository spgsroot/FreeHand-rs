//! `freehand trace` against a saved legacy trace fixture: summary, exact request output, hash
//! verification and the output file. No network, provider or real profile is reached.

use std::fs;
use std::path::Path;

#[path = "support/provider.rs"]
mod provider;
use std::process::{Command, Output};

use provider::{Provider, Reply};
use serde_json::Value;

fn home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let session = home.path().join("sessions/20260101-000000-abc123");
    fs::create_dir_all(&session).unwrap();
    fs::write(
        session.join("session.json"),
        r#"{"id":"20260101-000000-abc123","cwd":"/fixture/project","interactive":true}"#,
    )
    .unwrap();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/trace/20260101-000000-abc123");
    let target = home.path().join("trace/20260101-000000-abc123");
    fs::create_dir_all(&target).unwrap();
    for name in ["blobs.jsonl", "requests.jsonl"] {
        fs::copy(source.join(name), target.join(name)).unwrap();
    }
    home
}

fn run(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    run_env(home, cwd, args, &[])
}

fn run_env(home: &Path, cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_freehand"));
    command
        .env_clear()
        .env("FREEHAND_HOME", home)
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(cwd)
        .args(args);
    for (name, value) in envs {
        command.env(name, value);
    }
    command.output().expect("spawn the CLI")
}

#[test]
fn trace_lists_verifies_and_rebuilds_the_saved_fixture() {
    let home = home();
    let cwd = tempfile::tempdir().unwrap();
    let listed = run(home.path(), cwd.path(), &["trace", "20260101"]);
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let text = String::from_utf8_lossy(&listed.stdout);
    assert!(text.contains("2 requests (1 failed)"), "{text}");
    assert!(text.contains("1 context edits"), "{text}");
    assert!(text.contains("trace "), "{text}");

    let verified = run(home.path(), cwd.path(), &["trace", "20260101", "--verify"]);
    assert_eq!(verified.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&verified.stdout),
        "2 of 2 requests rebuild exactly as sent\n"
    );

    let request = run(
        home.path(),
        cwd.path(),
        &["trace", "20260101", "--request", "2"],
    );
    assert_eq!(request.status.code(), Some(0));
    let body: Value = serde_json::from_slice(&request.stdout).unwrap();
    assert_eq!(body["model"], "fixture-model");
    assert_eq!(body["input"][0]["content"][0]["text"], "hello é 😀");
    assert_eq!(body["input"][1]["content"][0]["text"], "ok");

    let output = cwd.path().join("request.json");
    let written = run(
        home.path(),
        cwd.path(),
        &[
            "trace",
            "20260101",
            "--request",
            "1",
            "-o",
            output.to_str().unwrap(),
        ],
    );
    assert_eq!(written.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&written.stdout).contains("Request 1 written to"));
    let saved: Value = serde_json::from_slice(&fs::read(&output).unwrap()).unwrap();
    assert_eq!(saved["input"][0]["content"][0]["text"], "hello é 😀");

    let missing = run(
        home.path(),
        cwd.path(),
        &["trace", "20260101", "--request", "9"],
    );
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("No request 9; this session has 1 to 2."),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );
}

#[test]
fn a_missing_or_ambiguous_session_is_reported() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let missing = run(home.path(), cwd.path(), &["trace", "nope"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&missing.stderr)
            .contains("No single session matches 'nope' (see `freehand sessions`).")
    );
    let none = run(home.path(), cwd.path(), &["trace"]);
    assert_eq!(none.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&none.stderr).contains("No session here yet"));
}

#[test]
fn a_native_run_writes_a_trace_that_rebuilds_exactly() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::call("echo hello")])),
        Reply::Response(provider::response(vec![provider::message("done")])),
    ]);
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("config.json"),
        format!(
            "{{\"provider\":\"openai-responses\",\"model\":\"fixture-model\",\"api_base\":\"{}/v1\",\"auth\":\"none\"}}",
            provider.url()
        ),
    )
    .unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let first = run(home.path(), cwd.path(), &["-p", "Use the tool."]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let sessions: Vec<_> = fs::read_dir(home.path().join("sessions"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(sessions.len(), 1);
    let verified = run(
        home.path(),
        cwd.path(),
        &["trace", &sessions[0], "--verify"],
    );
    assert_eq!(verified.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&verified.stdout),
        "2 of 2 requests rebuild exactly as sent\n"
    );
}

#[test]
fn a_retry_attempt_records_the_http_status_and_body_and_the_next_attempt() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let secret = "sk-trace-secret";
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for number in 1..=3 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if stream.read_exact(&mut byte).is_err() {
                    break;
                }
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head);
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let mut body = vec![0_u8; length];
            let _ = stream.read_exact(&mut body);
            let (status, body) = if number == 1 {
                (
                    "503 Service Unavailable",
                    format!("{{\"error\":{{\"message\":\"overloaded, try again: {secret}\"}}}}"),
                )
            } else if number == 2 {
                (
                    "200 OK",
                    r#"{"id":"r2","status":"completed","output":[{"type":"function_call","id":"fc","call_id":"c1","name":"bash","arguments":"{\"command\":\"echo hi\"}"}],"usage":{"input_tokens":5,"output_tokens":1}}"#.to_owned(),
                )
            } else {
                (
                    "200 OK",
                    r#"{"id":"r3","status":"completed","output":[{"type":"message","id":"m","role":"assistant","content":[{"type":"output_text","text":"done"}]}],"usage":{"input_tokens":6,"output_tokens":1}}"#.to_owned(),
                )
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });

    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("config.json"),
        format!(
            "{{\"provider\":\"openai-responses\",\"model\":\"fixture-model\",\"api_base\":\"{url}/v1\",\"auth\":\"api_key\",\"api_key_env\":\"FIXTURE_KEY\",\"stream\":false,\"request_max_retries\":1}}"
        ),
    )
    .unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let output = run_env(
        home.path(),
        cwd.path(),
        &["-p", "Use the tool."],
        &[("FIXTURE_KEY", secret)],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let session = fs::read_dir(home.path().join("sessions"))
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned();
    let trace = home
        .path()
        .join("trace")
        .join(session)
        .join("requests.jsonl");
    let records: Vec<Value> = fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let requests: Vec<&Value> = records
        .iter()
        .filter(|record| record["kind"] == "request")
        .collect();
    let responses: Vec<&Value> = records
        .iter()
        .filter(|record| record["kind"] == "response")
        .collect();
    assert_eq!(requests.len(), 3, "{records:?}");
    assert_eq!(responses.len(), 3, "{records:?}");
    let failed = responses
        .iter()
        .find(|response| response["ok"] == false)
        .unwrap();
    assert_eq!(failed["status"], 503);
    assert!(
        failed["error"].as_str().unwrap().contains("[redacted]"),
        "{failed}"
    );
    for name in ["requests.jsonl", "blobs.jsonl"] {
        let text = fs::read_to_string(
            home.path()
                .join("trace")
                .join(trace.parent().unwrap().file_name().unwrap())
                .join(name),
        )
        .unwrap();
        assert!(!text.contains(secret), "{name} leaked the key");
    }
}
