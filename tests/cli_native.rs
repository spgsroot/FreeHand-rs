//! The native CLI's first vertical slice, driven through the real binary against a local scripted
//! Responses provider: a tool call and its output, JSON events and the result line, a second
//! message, and resume discovery. Nothing here reads the person's profile or reaches a real API.

#[path = "support/provider.rs"]
mod provider;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use provider::{Provider, Reply};
use serde_json::Value;

fn home(api_base: &str) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": api_base,
            "auth": "none",
        })
        .to_string(),
    )
    .unwrap();
    home
}

fn run(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    run_with_env(home, cwd, args, &[])
}

fn run_with_env(home: &Path, cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_freehand"));
    command
        .env("FREEHAND_HOME", home)
        .current_dir(cwd)
        .args(args);
    for (name, value) in envs {
        command.env(name, value);
    }
    command.output().expect("spawn the native CLI")
}

fn session_dirs(home: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(home.join("sessions"))
        .unwrap()
        .filter_map(|entry| entry.ok())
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

fn user_texts(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .filter(|item| item.get("role").and_then(Value::as_str) == Some("user"))
        .map(|item| match &item["content"] {
            Value::String(text) => text.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect(),
            _ => String::new(),
        })
        .collect()
}

fn meta(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join(".state/meta.json")).unwrap()).unwrap()
}

#[test]
fn a_headless_turn_runs_the_tool_and_prints_the_reply() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![
            provider::message("Let me check."),
            provider::call("printf 'hello-from-tool\\n'"),
        ])),
        Reply::Response(provider::response(vec![provider::message(
            "The tool said hello-from-tool.",
        )])),
    ]);
    let home = home(&format!("{}/v1", provider.url()));
    let cwd = tempfile::tempdir().unwrap();
    let output = run(home.path(), cwd.path(), &["-p", "Use the tool."]);
    assert!(
        output.status.success(),
        "status: {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "The tool said hello-from-tool.\n"
    );
    assert_eq!(provider.request_count(), 2);

    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    let items = transcript(&dirs[0]);
    let call = items
        .iter()
        .find(|item| item.get("type").and_then(Value::as_str) == Some("function_call"))
        .expect("the tool call is in the transcript");
    assert_eq!(call["name"], "bash");
    let result = items
        .iter()
        .find(|item| item.get("type").and_then(Value::as_str) == Some("function_call_output"))
        .expect("the tool output is in the transcript");
    let result = result["output"].as_str().unwrap();
    assert!(result.contains("hello-from-tool"), "{result}");
    assert!(user_texts(&items)[0].contains("<context>"));
    assert!(user_texts(&items)[0].trim_end().ends_with("Use the tool."));
    assert_eq!(
        items.last().unwrap()["content"],
        serde_json::json!([{"type": "output_text", "text": "The tool said hello-from-tool."}])
    );

    let meta = meta(&dirs[0]);
    assert_eq!(meta["status"], "done");
    assert_eq!(meta["turn"], 2);
    assert_eq!(meta["model_calls"], 2);
    assert_eq!(meta["tool_calls"], 1);

    let listed = run(home.path(), cwd.path(), &["sessions"]);
    assert!(listed.status.success());
    let list = String::from_utf8_lossy(&listed.stdout);
    assert!(list.contains("2 calls"), "{list}");

    let id = dirs[0].file_name().unwrap().to_str().unwrap();
    let markdown = run(home.path(), cwd.path(), &["sessions", "export", id]);
    assert!(markdown.status.success());
    let markdown = String::from_utf8_lossy(&markdown.stdout);
    assert!(
        markdown.lines().any(|line| line == "hello-from-tool"),
        "{markdown}"
    );
    assert!(markdown.contains("## You\n\nUse the tool."));
    assert!(markdown.contains("## Model\n\nThe tool said hello-from-tool."));
    assert!(!markdown.contains("<context>"));

    let html = run(
        home.path(),
        cwd.path(),
        &["sessions", "export", id, "--html"],
    );
    assert!(html.status.success());
    let html = String::from_utf8_lossy(&html.stdout);
    assert!(
        html.contains("<pre class=\"out\">hello-from-tool</pre>"),
        "{html}"
    );
    assert!(html.contains("<p>The tool said hello-from-tool.</p>"));
}

#[test]
fn json_mode_reports_the_session_tool_and_result_events() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![
            provider::message("checking"),
            provider::call("echo json-tool-output"),
        ])),
        Reply::Response(provider::response(vec![provider::message("finished")])),
    ]);
    let home = home(&format!("{}/v1", provider.url()));
    let cwd = tempfile::tempdir().unwrap();
    let output = run(home.path(), cwd.path(), &["-p", "json task", "--json"]);
    assert!(
        output.status.success(),
        "status: {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON object per line"))
        .collect();
    assert_eq!(events[0]["type"], "session");
    assert_eq!(events[0]["schema"], 1);
    assert_eq!(events[0]["resumed"], false);
    assert!(
        events[0]["id"]
            .as_str()
            .is_some_and(|id| session_dirs(home.path())[0].ends_with(id))
    );
    let start = events
        .iter()
        .find(|event| event["type"] == "tool_start")
        .expect("a tool_start event");
    assert_eq!(start["name"], "bash");
    assert_eq!(start["args"]["command"], "echo json-tool-output");
    let end = events
        .iter()
        .find(|event| event["type"] == "tool_end")
        .expect("a tool_end event");
    assert!(end["result"].as_str().unwrap().contains("json-tool-output"));
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "text" && event["delta"] == "finished")
    );
    let result = events.last().unwrap();
    assert_eq!(result["type"], "result");
    assert_eq!(result["status"], "done");
    assert_eq!(result["summary"], "finished");
    assert_eq!(result["model"], "fixture-model");
    assert_eq!(result["usage"]["model_calls"], 2);
    assert_eq!(result["usage"]["tool_calls"], 1);
}

#[test]
fn a_second_message_and_resume_append_to_the_same_session() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::message("first reply")])),
        Reply::Response(provider::response(vec![provider::message("second reply")])),
        Reply::Response(provider::response(vec![provider::message("third reply")])),
    ]);
    let home = home(&format!("{}/v1", provider.url()));
    let cwd = tempfile::tempdir().unwrap();

    let first = run(home.path(), cwd.path(), &["-p", "first task"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    let id = dirs[0].file_name().unwrap().to_string_lossy().into_owned();

    let prefix = &id[..8];
    let second = run(
        home.path(),
        cwd.path(),
        &["-p", "second message", "--resume", prefix],
    );
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&second.stdout), "second reply\n");

    let third = run(home.path(), cwd.path(), &["-p", "third message", "-c"]);
    assert!(
        third.status.success(),
        "{}",
        String::from_utf8_lossy(&third.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&third.stdout), "third reply\n");

    assert_eq!(session_dirs(home.path()).len(), 1);
    let items = transcript(&dirs[0]);
    let users = user_texts(&items);
    assert_eq!(users.len(), 3, "{users:?}");
    assert!(users[0].contains("<context>"));
    assert_eq!(users[1], "second message");
    assert_eq!(users[2], "third message");
    assert_eq!(
        items.last().unwrap()["content"],
        serde_json::json!([{"type": "output_text", "text": "third reply"}])
    );
    let meta = meta(&dirs[0]);
    assert_eq!(meta["turn"], 3);
    assert_eq!(meta["model_calls"], 3);

    let listed = run(home.path(), cwd.path(), &["sessions"]);
    assert!(listed.status.success());
    assert!(String::from_utf8_lossy(&listed.stdout).contains("3 calls"));
}

#[test]
fn keys_come_from_the_environment_then_the_saved_auth_file() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::message("saved")])),
        Reply::Response(provider::response(vec![provider::message("environment")])),
    ]);
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "auto",
            "api_key_env": "FIXTURE_API_KEY",
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        home.path().join("auth.json"),
        serde_json::json!({"api_keys": {"FIXTURE_API_KEY": "sk-saved"}}).to_string(),
    )
    .unwrap();
    let cwd = tempfile::tempdir().unwrap();

    let saved = run(home.path(), cwd.path(), &["-p", "saved key"]);
    assert!(
        saved.status.success(),
        "{}",
        String::from_utf8_lossy(&saved.stderr)
    );
    let environment = Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env("FREEHAND_HOME", home.path())
        .env("FIXTURE_API_KEY", "sk-environment")
        .current_dir(cwd.path())
        .args(["-p", "environment key"])
        .output()
        .unwrap();
    assert!(
        environment.status.success(),
        "{}",
        String::from_utf8_lossy(&environment.stderr)
    );
    assert_eq!(
        provider.authorizations(),
        vec![
            Some("Bearer sk-saved".to_owned()),
            Some("Bearer sk-environment".to_owned())
        ]
    );
}

#[test]
fn the_acceptance_flags_shape_one_run_and_leave_the_profile_alone() {
    let flagged = Provider::start(vec![
        Reply::Response(provider::response(vec![
            provider::message("checking"),
            provider::call("printf 'ok-from-fake\\n'"),
        ])),
        Reply::Response(provider::response(vec![provider::message(
            "hi from the fake model",
        )])),
    ]);
    let profile_provider = Provider::start(vec![Reply::Response(provider::response(vec![
        provider::message("profile reply"),
    ]))]);
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "profile-model",
            "reasoning_effort": "low",
            "api_base": format!("{}/v1", profile_provider.url()),
            "auth": "none",
        })
        .to_string(),
    )
    .unwrap();
    let profile_before = fs::read(home.path().join("config.json")).unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let flagged_base = format!("{}/v1", flagged.url());
    let output = run_with_env(
        home.path(),
        cwd.path(),
        &[
            "-p",
            "say hi",
            "--provider",
            "openai-responses",
            "--api-base",
            &flagged_base,
            "--model",
            "fake-model",
            "--effort",
            "high",
            "--api-key-env",
            "FIXTURE_FLAG_KEY",
        ],
        &[("FIXTURE_FLAG_KEY", "sk-flag")],
    );
    assert!(
        output.status.success(),
        "status: {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "hi from the fake model\n"
    );
    assert_eq!(profile_provider.request_count(), 0);
    assert_eq!(flagged.request_count(), 2);
    for body in flagged.requests() {
        assert_eq!(body["model"], "fake-model");
        assert_eq!(body["reasoning"]["effort"], "high");
    }
    assert_eq!(
        flagged.authorizations(),
        vec![
            Some("Bearer sk-flag".to_owned()),
            Some("Bearer sk-flag".to_owned())
        ]
    );
    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    let items = transcript(&dirs[0]);
    assert!(items.iter().any(|item| {
        item.get("type").and_then(Value::as_str) == Some("function_call_output")
            && item["output"]
                .as_str()
                .is_some_and(|output| output.contains("ok-from-fake"))
    }));
    let session_config: Value =
        serde_json::from_slice(&fs::read(dirs[0].join("config.json")).unwrap()).unwrap();
    assert_eq!(session_config["model"], "fake-model");
    assert_eq!(session_config["reasoning_effort"], "high");
    assert_eq!(session_config["api_base"], flagged_base);
    assert_eq!(session_config["api_key_env"], "FIXTURE_FLAG_KEY");
    assert_eq!(
        fs::read(home.path().join("config.json")).unwrap(),
        profile_before
    );

    // A later unflagged session still uses the profile's model and address.
    let next = run(home.path(), cwd.path(), &["-p", "profile task"]);
    assert!(
        next.status.success(),
        "{}",
        String::from_utf8_lossy(&next.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&next.stdout), "profile reply\n");
    assert_eq!(profile_provider.request_count(), 1);
    assert_eq!(profile_provider.requests()[0]["model"], "profile-model");
    assert_eq!(profile_provider.authorizations(), vec![None]);
    assert_eq!(flagged.request_count(), 2);
}

#[test]
fn invalid_effort_and_provider_exit_two() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    for args in [
        vec!["-p", "hi", "--effort", "turbo"],
        vec!["-p", "hi", "--provider", "nope"],
    ] {
        let output = run(home.path(), cwd.path(), &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("invalid value"), "{stderr}");
    }
    let missing = run(
        home.path(),
        cwd.path(),
        &["-p", "hi", "--provider", "openai-chat"],
    );
    assert_eq!(missing.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("needs --api-base and --model"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );
}

#[test]
fn resume_applies_model_but_ignores_bound_provider_flags() {
    let session_provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::message("first reply")])),
        Reply::Response(provider::response(vec![provider::message("second reply")])),
    ]);
    let other_provider = Provider::start(vec![Reply::Response(provider::response(vec![
        provider::message("wrong server"),
    ]))]);
    let home = tempfile::tempdir().unwrap();
    let session_base = format!("{}/v1", session_provider.url());
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "profile-model",
            "api_base": session_base,
            "auth": "none",
        })
        .to_string(),
    )
    .unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let first = run(home.path(), cwd.path(), &["-p", "first task"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let dirs = session_dirs(home.path());
    let id = dirs[0].file_name().unwrap().to_string_lossy().into_owned();
    let other_base = format!("{}/v1", other_provider.url());
    let second = run(
        home.path(),
        cwd.path(),
        &[
            "-p",
            "second task",
            "--resume",
            &id[..8],
            "--model",
            "override-model",
            "--provider",
            "openai-chat",
            "--api-base",
            &other_base,
            "--api-key-env",
            "OTHER_KEY",
        ],
    );
    assert!(
        second.status.success(),
        "status: {:?}\nstderr: {}",
        second.status,
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&second.stdout), "second reply\n");
    assert_eq!(other_provider.request_count(), 0);
    assert_eq!(session_provider.request_count(), 2);
    assert_eq!(
        session_provider.requests()[1]["model"],
        "override-model",
        "the model flag applies to this resumed run"
    );
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        stderr.contains("Ignored for a resumed session: --provider, --api-base, --api-key-env."),
        "{stderr}"
    );
    let config: Value =
        serde_json::from_slice(&fs::read(dirs[0].join("config.json")).unwrap()).unwrap();
    assert_eq!(config["provider"], "openai-responses");
    assert_eq!(config["model"], "profile-model");
    assert_eq!(config["api_base"], session_base);
    assert_ne!(config["api_key_env"], "OTHER_KEY");
}

#[test]
fn a_fork_copies_the_session_and_runs_in_the_copy() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::message("first reply")])),
        Reply::Response(provider::response(vec![provider::message("forked reply")])),
    ]);
    let home = home(&format!("{}/v1", provider.url()));
    let cwd = tempfile::tempdir().unwrap();
    let first = run(home.path(), cwd.path(), &["-p", "first task"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    let source = dirs[0].clone();
    let id = source.file_name().unwrap().to_string_lossy().into_owned();
    let source_items = transcript(&source);
    let source_prompt = fs::read(source.join("prompt.md")).unwrap();

    let lock = freehand::storage::session_lock::acquire(&source.join(".state")).unwrap();
    for args in [
        vec!["-p", "blocked", "--resume", &id[..8]],
        vec!["-p", "blocked fork", "--resume", &id[..8], "--fork"],
        vec!["benchmark", source.to_str().unwrap()],
    ] {
        let blocked = run(home.path(), cwd.path(), &args);
        let stderr = String::from_utf8_lossy(&blocked.stderr);
        assert_eq!(blocked.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(
            stderr.contains("another Freehand process"),
            "{args:?}: {stderr}"
        );
    }
    assert_eq!(provider.request_count(), 1);
    assert_eq!(session_dirs(home.path()), vec![source.clone()]);
    assert_eq!(transcript(&source), source_items);
    drop(lock);

    let forked = run(
        home.path(),
        cwd.path(),
        &["-p", "forked message", "--resume", &id[..8], "--fork"],
    );
    assert!(
        forked.status.success(),
        "status: {:?}\nstderr: {}",
        forked.status,
        String::from_utf8_lossy(&forked.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&forked.stdout), "forked reply\n");
    let stderr = String::from_utf8_lossy(&forked.stderr);
    assert!(stderr.contains("Forked "), "{stderr}");
    assert!(stderr.contains(" into "), "{stderr}");

    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 2);
    let target = dirs.iter().find(|dir| **dir != source).unwrap();
    assert_eq!(
        transcript(&source),
        source_items,
        "the source stays as it was"
    );
    assert_eq!(fs::read(source.join("prompt.md")).unwrap(), source_prompt);
    let target_items = transcript(target);
    let users = user_texts(&target_items);
    assert_eq!(users.len(), 2, "{users:?}");
    assert!(users[0].contains("<context>"));
    assert_eq!(users[1], "forked message");
    assert_eq!(fs::read(target.join("prompt.md")).unwrap(), source_prompt);
    let record: Value =
        serde_json::from_slice(&fs::read(target.join("session.json")).unwrap()).unwrap();
    assert!(
        record["title"]
            .as_str()
            .is_some_and(|title| title.ends_with("(branch)")),
        "{record}"
    );
    let target_meta = meta(target);
    assert_eq!(target_meta["status"], "done");
    assert_eq!(target_meta["turn"], 2);
}

#[test]
fn giving_the_task_twice_exits_two() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let output = run(home.path(), cwd.path(), &["-p", "one", "two"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("give the task once"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_resumed_credentials_error_names_the_session_in_json() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let dir = home.path().join("sessions/20260101-000000-abc123");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("session.json"),
        serde_json::json!({
            "id": "20260101-000000-abc123",
            "cwd": cwd.path().to_string_lossy(),
            "project": cwd.path().to_string_lossy(),
            "created": "2026-01-01T00:00:00+0000",
            "interactive": false,
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": "https://api.openai.com/v1",
            "auth": "auto",
            "api_key_env": "MISSING_KEY_FOR_TEST",
        })
        .to_string(),
    )
    .unwrap();

    let output = run(
        home.path(),
        cwd.path(),
        &["-p", "next", "--resume", "20260101", "--json"],
    );
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events[0]["type"], "session");
    assert_eq!(events[0]["resumed"], true);
    assert_eq!(events[0]["id"], "20260101-000000-abc123");
    let result = events.last().unwrap();
    assert_eq!(result["type"], "result");
    assert_eq!(result["status"], "error");
    assert_eq!(result["session"], dir.display().to_string());
    assert!(!dir.join("transcript.json").exists());
}

#[test]
fn an_untrusted_folder_is_named_before_a_headless_run() {
    let provider = Provider::start(vec![Reply::Response(provider::response(vec![
        provider::message("ok"),
    ]))]);
    let home = home(&format!("{}/v1", provider.url()));
    let cwd = tempfile::tempdir().unwrap();
    fs::write(cwd.path().join("AGENTS.md"), "Project rules.\n").unwrap();
    let output = run(home.path(), cwd.path(), &["-p", "read the rules"]);
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("This folder is not trusted"), "{stderr}");
    let dirs = session_dirs(home.path());
    let items = transcript(&dirs[0]);
    assert!(!user_texts(&items)[0].contains("Project rules."));
}

#[test]
fn a_recovered_empty_reply_emits_a_retry_before_the_terminal_result() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![])),
        Reply::Response(provider::response(vec![provider::message("recovered")])),
    ]);
    let home = home(&format!("{}/v1", provider.url()));
    let cwd = tempfile::tempdir().unwrap();
    let output = run(home.path(), cwd.path(), &["-p", "retry this", "--json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let retry = events
        .iter()
        .find(|event| event["type"] == "retry")
        .expect("retry event");
    assert_eq!(retry["layer"], "empty");
    assert_eq!(retry["attempt"], 1);
    let result = events.last().unwrap();
    assert_eq!(result["status"], "done");
    assert_eq!(result["summary"], "recovered");
    assert_eq!(provider.request_count(), 2);
}

#[test]
fn a_headless_turn_never_requests_an_automatic_title() {
    let provider = Provider::start(vec![Reply::Response(provider::response(vec![
        provider::message("Headless answer."),
    ]))]);
    let home = home(&format!("{}/v1", provider.url()));
    let cwd = tempfile::tempdir().unwrap();
    let output = run(home.path(), cwd.path(), &["-p", "Headless hello"]);
    assert!(
        output.status.success(),
        "status: {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(provider.request_count(), 1);
    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    let record: Value =
        serde_json::from_slice(&fs::read(dirs[0].join("session.json")).unwrap()).unwrap();
    assert!(record.get("title").is_none(), "{record}");
}

#[test]
fn profile_hooks_open_new_and_resumed_headless_sessions_and_refuse_bash() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::call(
            "printf 'forbidden'",
        )])),
        Reply::Response(provider::response(vec![provider::message("first done")])),
        Reply::Response(provider::response(vec![provider::message("second done")])),
    ]);
    let home = home(&format!("{}/v1", provider.url()));
    let cwd = tempfile::tempdir().unwrap();
    let hooks = tempfile::tempdir().unwrap();
    let log = hooks.path().join("hook.log");
    let record = hooks.path().join("record.sh");
    fs::write(&record, "#!/bin/sh\ncat >> \"$1\"\n").unwrap();
    let deny = hooks.path().join("deny.sh");
    fs::write(
        &deny,
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> \"$1\"\n\
         case \"$body\" in *forbidden*) echo 'blocked by policy' >&2; exit 2;; esac\n",
    )
    .unwrap();
    let command = |script: &Path| format!("/bin/sh {} {}", script.display(), log.display());
    let settings_path = home.path().join("config.json");
    let mut settings: Value = serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
    settings["hooks"] = serde_json::json!({
        "on_session_start": [command(&record)],
        "pre_bash": [command(&deny)],
        "post_turn": [command(&record)],
    });
    fs::write(&settings_path, settings.to_string()).unwrap();

    let first = run(home.path(), cwd.path(), &["-p", "first task"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&first.stdout), "first done\n");
    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    let output = transcript(&dirs[0])
        .into_iter()
        .find(|item| item.get("type").and_then(Value::as_str) == Some("function_call_output"))
        .expect("the tool output is in the transcript");
    assert!(
        output["output"]
            .as_str()
            .unwrap()
            .contains("bash: blocked by hook: blocked by policy"),
        "{output}"
    );

    let second = run(home.path(), cwd.path(), &["-p", "second task", "-c"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&second.stdout), "second done\n");
    assert_eq!(session_dirs(home.path()).len(), 1);

    let events: Vec<Value> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["event"] == "on_session_start")
            .count(),
        2,
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| event["event"] == "pre_bash" && event["command"] == "printf 'forbidden'"),
        "{events:?}"
    );
    assert!(
        !events.iter().any(|event| event["event"] == "post_turn"),
        "headless legacy has no post_turn: {events:?}"
    );
}
