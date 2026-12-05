//! `freehand check` against a localhost Responses provider: model-list failure is skipped, the
//! native turn loop calls bash and carries the tool result into a second call. No real inference.

#[path = "support/provider.rs"]
mod provider;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use provider::{Provider, Reply};

fn home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("config.json"),
        r#"{"provider":"openai-responses","auth":"none"}"#,
    )
    .unwrap();
    home
}

fn run(home: &Path, cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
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
fn check_runs_the_tool_round_trip_without_a_real_provider() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::call(
            "echo freehand-check && cat check_token.txt",
        )])),
        Reply::Response(provider::response(vec![provider::message(
            "freehand-check\nok",
        )])),
    ]);
    let home = home();
    let cwd = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &[
            "check",
            "--provider",
            "openai-responses",
            "--api-base",
            &format!("{}/v1", provider.url()),
            "--model",
            "fixture-model",
            "--effort",
            "low",
        ],
        &[],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "status {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status
    );
    assert!(stdout.contains("All checks passed."), "{stdout}");
    assert!(
        stdout.contains("model for the run: fixture-model"),
        "{stdout}"
    );
    assert!(
        stdout.contains("function tool call (bash) accepted and executed"),
        "{stdout}"
    );
    assert!(
        stdout.contains("multi-turn tool + status round trip accepted"),
        "{stdout}"
    );
    assert!(stdout.contains("tokens: input"), "{stdout}");
    assert!(!stdout.contains("sk-"), "{stdout}");
    assert_eq!(provider.request_count(), 2);
    assert!(provider.authorizations().iter().all(Option::is_none));
}

#[test]
fn a_failed_run_redacts_the_api_key() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let secret = "sk-check-secret";
    let thread = std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if stream.read_exact(&mut byte).is_err() {
                    break;
                }
                head.push(byte[0]);
            }
            let body = format!("{{\"error\":{{\"message\":\"invalid key {secret}\"}}}}");
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("config.json"),
        r#"{"provider":"openai-responses","auth":"api_key","api_key_env":"OPENAI_API_KEY"}"#,
    )
    .unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &[
            "check",
            "--provider",
            "openai-responses",
            "--api-base",
            &format!("{url}/v1"),
            "--model",
            "fixture-model",
            "--effort",
            "low",
        ],
        &[("OPENAI_API_KEY", secret)],
    );
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(!all.contains(secret), "{all}");
    assert!(all.contains("[redacted]"), "{all}");
    drop(thread);
}

#[test]
fn copilot_check_uses_the_official_runtime_boundary() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["check", "--provider", "copilot"],
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("official GitHub Copilot runtime")
            || stderr.contains("Not signed in with GitHub Copilot"),
        "{stderr}"
    );
    assert!(!stderr.contains("does not support Copilot"), "{stderr}");
}
