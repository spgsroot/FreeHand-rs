//! The interactive default mode on a real PTY: a scripted terminal types a message, Ctrl-C stops a
//! turn that never answers, and Ctrl-D leaves a session whose first message is already on disk. The
//! provider is local and silent; no real profile or API is touched.

#![cfg(unix)]

#[path = "support/provider.rs"]
mod provider;

#[path = "fixtures/mcp_fixture.rs"]
mod mcp_fixture;

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use provider::{Provider, Reply};
use serde_json::Value;

#[test]
fn ctrl_c_stops_the_turn_and_ctrl_d_exits_the_session() {
    let provider = Provider::start(vec![Reply::Hold]);
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "none",
            "session_titles": "off",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();

    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_freehand"));
    command.cwd(&cwd);
    command.env("FREEHAND_HOME", home.path());
    command.env("TERM", "xterm-256color");
    let mut child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let screen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&screen);
    let reader_thread = thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => sink.lock().unwrap().extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });

    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));
    writer.write_all(b"hello\r").unwrap();
    writer.flush().unwrap();
    provider.wait_for_request(Duration::from_secs(10));
    let state_dir = session_dirs(home.path())[0].join(".state");
    assert!(freehand::storage::session_lock::held_by_another(&state_dir).unwrap());

    let offset = screen.lock().unwrap().len();
    writer.write_all(&[0x03]).unwrap();
    writer.flush().unwrap();
    // The final redraw may contain the prompt before the turn drops its session lock.
    let deadline = Instant::now() + Duration::from_secs(15);
    while freehand::storage::session_lock::held_by_another(&state_dir).unwrap() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("Ctrl-C did not release the session lock");
        }
        thread::sleep(Duration::from_millis(10));
    }
    wait_for(
        "the prompt after Ctrl-C",
        &screen,
        "›",
        offset,
        Duration::from_secs(15),
    );
    assert!(
        child.try_wait().unwrap().is_none(),
        "Ctrl-C ended the process instead of the turn"
    );

    writer.write_all(&[0x04]).unwrap();
    writer.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "exit status: {status:?}");
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "the process did not exit after Ctrl-D; screen:\n{}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
        }
        thread::sleep(Duration::from_millis(20));
    }
    drop(writer);
    drop(pair.master);
    reader_thread.join().unwrap();

    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    let items = transcript(&dirs[0]);
    let users: Vec<Value> = items
        .iter()
        .filter(|item| item.get("role").and_then(Value::as_str) == Some("user"))
        .cloned()
        .collect();
    assert_eq!(users.len(), 1, "{items:?}");
    let text = users[0]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("<context>"), "{text}");
    assert!(text.ends_with("hello"), "{text}");
    assert!(
        items
            .iter()
            .all(|item| item.get("role").and_then(Value::as_str) != Some("assistant"))
    );
    let messages: Value =
        serde_json::from_slice(&fs::read(dirs[0].join("messages.json")).unwrap()).unwrap();
    assert_eq!(messages.as_array().unwrap().len(), 1);
    assert_eq!(messages[0]["text"], "hello");
    let meta: Value =
        serde_json::from_slice(&fs::read(dirs[0].join(".state/meta.json")).unwrap()).unwrap();
    assert_eq!(meta["status"], "idle");

    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let input = requests[0]["input"].to_string();
    assert!(input.contains("hello"), "{input}");
    assert_eq!(requests[0]["model"], "fixture-model");

    // `-c` finds the interactive session that was just saved, and leaves the directory as it was.
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_freehand"));
    command.cwd(&cwd);
    command.env("FREEHAND_HOME", home.path());
    command.env("TERM", "xterm-256color");
    command.arg("-c");
    let mut child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let screen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&screen);
    let reader_thread = thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => sink.lock().unwrap().extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    wait_for(
        "the resumed prompt",
        &screen,
        "›",
        0,
        Duration::from_secs(30),
    );
    writer.write_all(&[0x04]).unwrap();
    writer.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "exit status: {status:?}");
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "the resumed process did not exit; screen:\n{}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
        }
        thread::sleep(Duration::from_millis(20));
    }
    drop(writer);
    drop(pair.master);
    reader_thread.join().unwrap();
    assert_eq!(session_dirs(home.path()).len(), 1);
}

#[test]
fn the_trust_question_is_recorded_before_the_first_session() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(cwd.join("AGENTS.md"), "Project rules.\n").unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": "http://127.0.0.1:9/v1",
            "auth": "none",
            "session_titles": "off",
        })
        .to_string(),
    )
    .unwrap();

    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_freehand"));
    command.cwd(&cwd);
    command.env("FREEHAND_HOME", home.path());
    command.env("TERM", "xterm-256color");
    let mut child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let screen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&screen);
    let reader_thread = thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => sink.lock().unwrap().extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });

    wait_for(
        "the trust question",
        &screen,
        "Trust this folder?",
        0,
        Duration::from_secs(30),
    );
    writer.write_all(b"y\r").unwrap();
    writer.flush().unwrap();
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));

    writer.write_all(&[0x04]).unwrap();
    writer.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "exit status: {status:?}");
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "the process did not exit after Ctrl-D; screen:\n{}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
        }
        thread::sleep(Duration::from_millis(20));
    }
    drop(writer);
    drop(pair.master);
    reader_thread.join().unwrap();

    let settings: Value =
        serde_json::from_slice(&fs::read(home.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["projects"][cwd.to_str().unwrap()], "trusted");
    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    let config: Value =
        serde_json::from_slice(&fs::read(dirs[0].join("config.json")).unwrap()).unwrap();
    assert_eq!(config["project_instructions"], true);
    assert!(dirs[0].join("prompt.md").is_file());
}

#[test]
fn a_positional_first_message_and_resume_carry_model_overrides() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::message("first answer")])),
        Reply::Response(provider::response(vec![provider::message("second answer")])),
        Reply::Response(provider::response(vec![provider::message(
            "resumed answer",
        )])),
    ]);
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "profile-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "none",
            "session_titles": "off",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();
    let profile_before = fs::read(home.path().join("config.json")).unwrap();

    let (first_status, first_screen) = run_pty(
        &cwd,
        home.path(),
        &["hello there", "--model", "first-override"],
        Some("first answer"),
        false,
    );
    assert!(first_status.success(), "first run: {first_screen}");
    let id = session_dirs(home.path())[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let source = session_dirs(home.path())[0].clone();

    let (second_status, second_screen) = run_pty(
        &cwd,
        home.path(),
        &["-c", "second message", "--model", "second-override"],
        Some("second answer"),
        false,
    );
    assert!(second_status.success(), "second run: {second_screen}");
    assert_eq!(provider.request_count(), 2);
    assert_eq!(provider.requests()[0]["model"], "first-override");
    assert_eq!(provider.requests()[1]["model"], "second-override");
    assert!(
        provider.requests()[0]["input"]
            .to_string()
            .contains("hello there")
    );
    assert!(
        provider.requests()[1]["input"]
            .to_string()
            .contains("second message")
    );
    assert_eq!(session_dirs(home.path()).len(), 1);
    let users = user_texts(&transcript(&source));
    assert_eq!(users.len(), 2, "{users:?}");
    assert!(users[0].contains("<context>"));
    assert!(users[0].ends_with("hello there"));
    assert_eq!(users[1], "second message");
    let source_items = transcript(&source);
    let source_messages = fs::read(source.join("messages.json")).unwrap();

    let (fork_status, fork_screen) = run_pty(
        &cwd,
        home.path(),
        &["--resume", &id[..8], "--fork"],
        None,
        false,
    );
    assert!(fork_status.success(), "fork run: {fork_screen}");
    assert!(fork_screen.contains("Forked "), "{fork_screen}");
    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 2);
    let target_dir = dirs.iter().find(|dir| **dir != source).unwrap();
    assert_eq!(transcript(&source), source_items);
    assert_eq!(
        fs::read(source.join("messages.json")).unwrap(),
        source_messages
    );
    assert_eq!(
        user_texts(&transcript(target_dir)).len(),
        2,
        "the fork keeps the conversation"
    );
    assert_eq!(
        fs::read(target_dir.join("messages.json")).unwrap(),
        source_messages
    );
    let record: Value =
        serde_json::from_slice(&fs::read(target_dir.join("session.json")).unwrap()).unwrap();
    assert!(
        record["title"]
            .as_str()
            .is_some_and(|title| title.ends_with("(branch)")),
        "{record}"
    );
    assert_eq!(
        fs::read(home.path().join("config.json")).unwrap(),
        profile_before
    );
    assert_eq!(provider.request_count(), 2, "the fork starts no model call");

    let source_config = fs::read(source.join("config.json")).unwrap();
    let (mut child, mut writer, screen, reader_thread, master) = spawn(
        &cwd,
        home.path(),
        &["--model", "slash-override", "--effort", "high"],
        &[],
    );
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));
    send_line(
        &mut writer,
        &screen,
        &format!("/resume {id}\r"),
        "Resumed session ",
    );
    send_line(
        &mut writer,
        &screen,
        "after slash resume\r",
        "resumed answer",
    );
    writer.write_all(b"/quit\r").unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);
    drop(writer);
    drop(master);
    reader_thread.join().unwrap();

    let requests = provider.requests();
    assert_eq!(requests[2]["model"], "slash-override");
    assert_eq!(requests[2]["reasoning"]["effort"], "high");
    assert_eq!(fs::read(source.join("config.json")).unwrap(), source_config);
}

#[test]
fn session_commands_rename_status_usage_export_model_effort_new_fork_and_resume() {
    let provider = Provider::start(vec![Reply::Response(provider::response(vec![
        provider::message("hi from fake"),
    ]))]);
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "profile-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "none",
            "session_titles": "off",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();
    let (mut child, mut writer, screen, reader_thread, master) = spawn(&cwd, home.path(), &[], &[]);
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));
    let old = session_dirs(home.path());
    assert_eq!(old.len(), 1);
    let old_id = old[0].file_name().unwrap().to_string_lossy().into_owned();

    let locked_config = fs::read(old[0].join("config.json")).unwrap();
    let lock = freehand::storage::session_lock::acquire(&old[0].join(".state")).unwrap();
    send_line(
        &mut writer,
        &screen,
        "/model blocked-model\r",
        "another Freehand process",
    );
    assert_eq!(fs::read(old[0].join("config.json")).unwrap(), locked_config);
    drop(lock);
    send_line(&mut writer, &screen, "hello\r", "hi from fake");
    send_line(
        &mut writer,
        &screen,
        "/rename First Session\r",
        "Renamed: First Session",
    );
    send_line(&mut writer, &screen, "/status\r", "Session ");
    let status = String::from_utf8_lossy(&screen.lock().unwrap()).into_owned();
    assert!(
        status.contains("model: profile-model · provider openai-responses"),
        "{status}"
    );
    assert!(status.contains("credentials: none"), "{status}");
    send_line(&mut writer, &screen, "/usage\r", "1 model call");
    let export = cwd.join("note.md");
    send_line(
        &mut writer,
        &screen,
        &format!("/export {}\r", export.display()),
        "Saved ",
    );
    send_line(
        &mut writer,
        &screen,
        "/model changed-model\r",
        "Model: changed-model",
    );
    send_line(
        &mut writer,
        &screen,
        "/effort high\r",
        "Reasoning effort: high",
    );
    send_line(
        &mut writer,
        &screen,
        "/status\r",
        "model: changed-model · provider openai-responses · effort high",
    );

    send_line(&mut writer, &screen, "/new\r", "New session ");
    let sessions = session_dirs(home.path());
    assert_eq!(sessions.len(), 2);
    send_line(&mut writer, &screen, "/fork\r", "Forked ");
    assert_eq!(session_dirs(home.path()).len(), 3);
    send_line(
        &mut writer,
        &screen,
        &format!("/resume {}\r", &old_id[..8]),
        "Resumed session ",
    );
    send_line(
        &mut writer,
        &screen,
        "/status\r",
        &format!("Session {old_id}"),
    );
    writer.write_all(b"/quit\r").unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);

    drop(writer);
    drop(master);
    reader_thread.join().unwrap();
    let config: Value =
        serde_json::from_slice(&fs::read(old[0].join("config.json")).unwrap()).unwrap();
    assert_eq!(config["model"], "changed-model");
    assert_eq!(config["reasoning_effort"], "high");
    let users: Vec<Value> = transcript(&old[0])
        .into_iter()
        .filter(|item| item.get("role").and_then(Value::as_str) == Some("user"))
        .collect();
    assert_eq!(users.len(), 1);
    let exported = fs::read_to_string(&export).unwrap();
    assert!(exported.contains("hello"), "{exported}");
    assert!(exported.contains("hi from fake"), "{exported}");
    let settings: Value =
        serde_json::from_slice(&fs::read(home.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["model"], "changed-model");
    assert_eq!(settings["reasoning_effort"], "high");
}

#[test]
fn completion_history_multiline_cancel_and_rewind_keep_the_session_clean() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": "http://127.0.0.1:9/v1",
            "auth": "none",
            "session_titles": "off",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();
    let (mut child, mut writer, screen, reader_thread, master) = spawn(&cwd, home.path(), &[], &[]);
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));

    let offset = screen.lock().unwrap().len();
    type_step(&mut writer, &screen, b"/");
    wait_for(
        "the slash menu",
        &screen,
        "/help",
        offset,
        Duration::from_secs(10),
    );
    type_step(&mut writer, &screen, &[0x03]);
    send_line(&mut writer, &screen, "/status\r", "Session ");
    let offset = screen.lock().unwrap().len();
    type_step(&mut writer, &screen, b"\x1b[A");
    type_step(&mut writer, &screen, b"\r");
    wait_for(
        "the history /status",
        &screen,
        "Session ",
        offset,
        Duration::from_secs(20),
    );

    send_stepwise(
        &mut writer,
        &screen,
        "/effort bogus\r",
        "effort must be one of",
    );
    send_stepwise(&mut writer, &screen, "/effort \r", "Reasoning effort:");

    writer.write_all(b"line one").unwrap();
    writer.write_all(b"\x1b[13;2u").unwrap();
    writer.write_all(b"line two").unwrap();
    writer.flush().unwrap();
    wait_for(
        "the multiline draft",
        &screen,
        "line two",
        0,
        Duration::from_secs(10),
    );
    writer.write_all(&[0x03]).unwrap();
    writer.flush().unwrap();
    wait_for(
        "the cleared draft",
        &screen,
        "Cleared · ↑ brings it back",
        0,
        Duration::from_secs(10),
    );
    writer.write_all(b"\x1b").unwrap();
    writer.flush().unwrap();
    thread::sleep(Duration::from_millis(150));
    writer.write_all(b"\x1b").unwrap();
    writer.flush().unwrap();
    wait_for(
        "the rewind picker",
        &screen,
        "Nothing to rewind yet.",
        0,
        Duration::from_secs(10),
    );
    wait_for(
        "the rewind prefill",
        &screen,
        "/rewind",
        0,
        Duration::from_secs(10),
    );
    writer.write_all(&[0x03]).unwrap();
    writer.flush().unwrap();
    wait_for(
        "the cleared rewind draft",
        &screen,
        "Cleared",
        0,
        Duration::from_secs(10),
    );
    writer.write_all(&[0x04]).unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);
    drop(writer);
    drop(master);
    reader_thread.join().unwrap();

    let dirs = session_dirs(home.path());
    assert_eq!(dirs.len(), 1);
    assert!(
        !dirs[0].join("transcript.json").exists(),
        "a cleared draft reached the model"
    );
}

#[test]
fn context_copy_mcp_toggles_and_credentials_use_the_native_paths() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    let tools = tempfile::tempdir().unwrap();
    let editor = tools.path().join("fake-editor");
    fs::write(&editor, "#!/bin/sh\nprintf ' ' >> \"$1\"\n").unwrap();
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o755)).unwrap();
    let clip = tools.path().join("pbcopy");
    fs::write(&clip, "#!/bin/sh\ncat > \"$COPY_OUT\"\n").unwrap();
    fs::set_permissions(&clip, fs::Permissions::from_mode(0o755)).unwrap();
    let copied = tools.path().join("copied.txt");
    let path_env = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let fixture = mcp_fixture::server().to_string_lossy().into_owned();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": "http://127.0.0.1:9/v1",
            "auth": "none",
            "projects": {cwd.to_str().unwrap(): "trusted"},
            "mcp_servers": {
                "files": {"command": fixture, "args": ["cli"]}
            }
        })
        .to_string(),
    )
    .unwrap();
    let envs = [
        ("PATH", path_env.as_str()),
        ("EDITOR", editor.to_str().unwrap()),
        ("COPY_OUT", copied.to_str().unwrap()),
    ];
    let (mut child, mut writer, screen, reader_thread, master) =
        spawn(&cwd, home.path(), &[], &envs);
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));

    send_line(&mut writer, &screen, "/context\r", "Your edits are sent");
    let session = session_dirs(home.path())[0].clone();
    assert_eq!(
        fs::read_to_string(session.join("transcript.json")).unwrap(),
        " "
    );

    fs::write(
        session.join("transcript.json"),
        serde_json::json!({"items": [{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "copy me\n\n```sh\necho hi\n```"}]
        }]})
        .to_string(),
    )
    .unwrap();
    send_line(
        &mut writer,
        &screen,
        "/copy\r",
        "Copied the model's last reply",
    );
    let full = fs::read_to_string(&copied).unwrap();
    assert!(full.contains("copy me"), "{full}");
    fs::write(&copied, "").unwrap();
    send_line(
        &mut writer,
        &screen,
        "/copy code\r",
        "Copied the model's code block from the last reply",
    );
    assert_eq!(fs::read_to_string(&copied).unwrap().trim(), "echo hi");

    send_line(
        &mut writer,
        &screen,
        "/thinking\r",
        "Reasoning summaries: titles",
    );
    send_line(
        &mut writer,
        &screen,
        "/thinking full\r",
        "Reasoning summaries: full",
    );
    send_line(&mut writer, &screen, "/theme\r", "Theme: auto");
    send_line(&mut writer, &screen, "/theme dark\r", "Theme: dark");

    send_line(&mut writer, &screen, "/mcp\r", "files");
    send_line(&mut writer, &screen, "/mcp files\r", "Say it back.");
    send_line(
        &mut writer,
        &screen,
        "/login\r",
        "Sign in with /login chatgpt or /login copilot",
    );

    let offset = screen.lock().unwrap().len();
    writer.write_all(b"/login openai\r").unwrap();
    writer.flush().unwrap();
    wait_for(
        "the key prompt",
        &screen,
        "API key (not shown): ",
        offset,
        Duration::from_secs(20),
    );
    writer.write_all(b"sk-session-key\r").unwrap();
    writer.flush().unwrap();
    wait_for(
        "the saved key",
        &screen,
        "Saved in",
        offset,
        Duration::from_secs(20),
    );
    wait_for(
        "the next prompt",
        &screen,
        "\x1b7",
        offset,
        Duration::from_secs(20),
    );
    send_line(
        &mut writer,
        &screen,
        "/status\r",
        "credentials: saved OPENAI_API_KEY",
    );
    send_line(
        &mut writer,
        &screen,
        "/logout openai\r",
        "Removed the saved OpenAI API key.",
    );
    send_line(&mut writer, &screen, "/status\r", "credentials: none");
    writer.write_all(b"/quit\r").unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);
    drop(writer);
    drop(master);
    reader_thread.join().unwrap();

    let settings: Value =
        serde_json::from_slice(&fs::read(home.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["show_thinking"], "full");
    assert_eq!(settings["theme"], "dark");
    let auth: Value =
        serde_json::from_slice(&fs::read(home.path().join("auth.json")).unwrap()).unwrap();
    assert!(
        auth.get("api_keys")
            .and_then(Value::as_object)
            .is_none_or(|keys| keys.is_empty()),
        "{auth}"
    );
}

#[test]
fn snapshots_diff_undo_and_rewind_use_the_native_store() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::call(
            "printf 'made' > made.txt",
        )])),
        Reply::Response(provider::response(vec![provider::message("made the file")])),
        Reply::Response(provider::response(vec![provider::message("second reply")])),
    ]);
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "none",
            "session_titles": "off",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();
    let path_env = std::env::var("PATH").unwrap_or_default();
    let envs = [("PATH", path_env.as_str())];
    let (mut child, mut writer, screen, reader_thread, master) =
        spawn(&cwd, home.path(), &[], &envs);
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));

    send_line(&mut writer, &screen, "first\r", "made the file");
    assert!(cwd.join("made.txt").exists());
    let first_session = session_dirs(home.path())[0].clone();
    assert!(first_session.join(".state/session.lock").exists());
    let records: Value =
        serde_json::from_slice(&fs::read(first_session.join("messages.json")).unwrap()).unwrap();
    assert!(records[0]["commit"].is_string(), "{records}");
    let snapshot_index: Value =
        serde_json::from_slice(&fs::read(first_session.join("snapshots.json")).unwrap()).unwrap();
    assert!(snapshot_index[0]["commit"].is_string(), "{snapshot_index}");
    assert!(snapshot_index[0]["end"].is_string(), "{snapshot_index}");
    send_line(&mut writer, &screen, "/diff\r", "made.txt");
    send_line(&mut writer, &screen, "/undo\r", "Run /undo confirm");
    send_line(&mut writer, &screen, "/undo confirm\r", "Undone:");
    assert!(!cwd.join("made.txt").exists(), "undo restored the file");
    send_line(
        &mut writer,
        &screen,
        "/diff\r",
        "Nothing to compare with yet",
    );

    send_line(&mut writer, &screen, "second\r", "second reply");
    let offset = screen.lock().unwrap().len();
    writer.write_all(b"\x1b").unwrap();
    writer.flush().unwrap();
    thread::sleep(Duration::from_millis(150));
    writer.write_all(b"\x1b").unwrap();
    writer.flush().unwrap();
    wait_for(
        "the rewind picker",
        &screen,
        "1. first",
        offset,
        Duration::from_secs(10),
    );
    wait_for(
        "the rewind prefill",
        &screen,
        "/rewind",
        offset,
        Duration::from_secs(10),
    );
    writer.write_all(&[0x03]).unwrap();
    writer.flush().unwrap();
    wait_for(
        "the cleared rewind draft",
        &screen,
        "Cleared",
        offset,
        Duration::from_secs(10),
    );

    send_line(&mut writer, &screen, "/rewind\r", "2. second");
    send_line(&mut writer, &screen, "/rewind 1\r", "Rewound to before");
    writer.write_all(&[0x03]).unwrap();
    writer.flush().unwrap();
    wait_for(
        "the cleared rewind text",
        &screen,
        "Cleared",
        0,
        Duration::from_secs(10),
    );
    writer.write_all(b"/quit\r").unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);
    drop(writer);
    drop(master);
    reader_thread.join().unwrap();

    let session = session_dirs(home.path())[0].clone();
    let items: Value =
        serde_json::from_slice(&fs::read(session.join("transcript.json")).unwrap()).unwrap();
    assert_eq!(items["items"].as_array().unwrap().len(), 0);
    let messages: Value =
        serde_json::from_slice(&fs::read(session.join("messages.json")).unwrap()).unwrap();
    assert_eq!(messages.as_array().unwrap().len(), 0);
    let html = freehand::storage::html_export::export_html(&session).unwrap();
    assert!(
        !html.contains("<p>second reply</p>"),
        "rewound reply was exported"
    );
}

#[test]
fn thinking_and_theme_change_the_rendered_reply() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![
            provider::reasoning("first plan"),
            provider::message("first answer"),
        ])),
        Reply::Response(provider::response(vec![
            provider::reasoning("second plan"),
            provider::message("second answer"),
        ])),
        Reply::Response(provider::response(vec![
            provider::reasoning("third plan"),
            provider::message("third answer"),
        ])),
    ]);
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "none",
            "session_titles": "off",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();
    let (mut child, mut writer, screen, reader_thread, master) = spawn(&cwd, home.path(), &[], &[]);
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));
    send_line(&mut writer, &screen, "/theme dark\r", "Theme: dark");
    send_line(
        &mut writer,
        &screen,
        "/thinking full\r",
        "Reasoning summaries: full",
    );

    let offset = screen.lock().unwrap().len();
    send_line(&mut writer, &screen, "one\r", "first answer");
    let first = String::from_utf8_lossy(&screen.lock().unwrap()[offset..]).into_owned();
    assert!(first.contains("\x1b[38;5;141m"), "{first:?}");
    assert!(first.contains("first plan"), "{first:?}");

    send_line(&mut writer, &screen, "/theme light\r", "Theme: light");
    let offset = screen.lock().unwrap().len();
    send_line(&mut writer, &screen, "two\r", "second answer");
    let second = String::from_utf8_lossy(&screen.lock().unwrap()[offset..]).into_owned();
    assert!(second.contains("\x1b[38;5;33m"), "{second:?}");
    assert!(second.contains("second plan"), "{second:?}");

    send_line(
        &mut writer,
        &screen,
        "/thinking off\r",
        "Reasoning summaries: off",
    );
    let offset = screen.lock().unwrap().len();
    send_line(&mut writer, &screen, "three\r", "third answer");
    let third = String::from_utf8_lossy(&screen.lock().unwrap()[offset..]).into_owned();
    assert!(!third.contains("third plan"), "{third:?}");
    writer.write_all(b"/quit\r").unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);
    drop(writer);
    drop(master);
    reader_thread.join().unwrap();
}

#[test]
fn vim_and_mouse_modes_keep_the_input_editable() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::message("vim reply")])),
        Reply::Response(provider::response(vec![provider::message("plain reply")])),
        Reply::Response(provider::response(vec![provider::message("mouse reply")])),
    ]);
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "none",
            "session_titles": "off",
            "theme": "dark",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();
    let (mut child, mut writer, screen, reader_thread, master) = spawn(&cwd, home.path(), &[], &[]);
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));
    assert!(
        String::from_utf8_lossy(&screen.lock().unwrap()).contains("\x1b[?1000h"),
        "mouse capture is on by default"
    );

    send_line(&mut writer, &screen, "/vim\r", "Vim keys in the input");
    let settings: Value =
        serde_json::from_slice(&fs::read(home.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["editor_mode"], "vim");
    for byte in b"hello world" {
        type_step(&mut writer, &screen, &[*byte]);
    }
    type_step(&mut writer, &screen, b"\x1b");
    for byte in b"0xxA!" {
        type_step(&mut writer, &screen, &[*byte]);
    }
    send_line(&mut writer, &screen, "\r", "vim reply");
    let session = session_dirs(home.path())[0].clone();
    let texts = user_texts(&transcript(&session));
    assert_eq!(texts.len(), 1);
    assert!(texts[0].ends_with("llo world!"), "{:?}", texts[0]);

    send_line(
        &mut writer,
        &screen,
        "/vim off\r",
        "The usual keys in the input again.",
    );
    let settings: Value =
        serde_json::from_slice(&fs::read(home.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["editor_mode"], "emacs");
    for byte in b"plain" {
        type_step(&mut writer, &screen, &[*byte]);
    }
    send_line(&mut writer, &screen, "\r", "plain reply");
    let texts = user_texts(&transcript(&session));
    assert_eq!(texts.len(), 2);
    assert!(texts[0].ends_with("llo world!"), "{:?}", texts[0]);
    assert!(texts[1].ends_with("plain"), "{:?}", texts[1]);

    let offset = screen.lock().unwrap().len();
    send_line(&mut writer, &screen, "/mouse\r", "Mouse off");
    let settings: Value =
        serde_json::from_slice(&fs::read(home.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["mouse"], false);
    assert!(
        String::from_utf8_lossy(&screen.lock().unwrap()[offset..]).contains("\x1b[?1000l"),
        "the prompt turns mouse capture off"
    );
    let offset = screen.lock().unwrap().len();
    send_line(&mut writer, &screen, "/mouse\r", "Mouse on");
    assert!(
        String::from_utf8_lossy(&screen.lock().unwrap()[offset..]).contains("\x1b[?1000h"),
        "the prompt turns mouse capture on"
    );

    writer.write_all(b"\x1b[<0;10;5M").unwrap();
    writer.flush().unwrap();
    for byte in b"abc" {
        type_step(&mut writer, &screen, &[*byte]);
    }
    send_line(&mut writer, &screen, "\r", "mouse reply");
    let texts = user_texts(&transcript(&session));
    assert_eq!(texts.len(), 3);
    assert!(texts[0].ends_with("llo world!"), "{:?}", texts[0]);
    assert!(texts[1].ends_with("plain"), "{:?}", texts[1]);
    assert!(texts[2].ends_with("abc"), "{:?}", texts[2]);

    writer.write_all(b"/quit\r").unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);
    drop(writer);
    drop(master);
    reader_thread.join().unwrap();
}

#[test]
fn theme_auto_reads_a_bounded_background_probe_and_keeps_the_palette_without_an_answer() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::message("light reply")])),
        Reply::Response(provider::response(vec![provider::message("dark reply")])),
    ]);
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "none",
            "session_titles": "off",
            "theme": "dark",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();
    let (mut child, mut writer, screen, reader_thread, master) =
        spawn_shared(&cwd, home.path(), &[], &[]);
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));

    let mut responder = writer.clone();
    let reply = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        responder
            .write_all(b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\draft")
            .unwrap();
        responder.flush().unwrap();
    });
    let offset = screen.lock().unwrap().len();
    send_line(&mut writer, &screen, "/theme auto\r", "Theme: auto");
    reply.join().unwrap();
    wait_for(
        "the typeahead after the probe",
        &screen,
        "draft",
        offset,
        Duration::from_secs(10),
    );
    writer.write_all(&[0x03]).unwrap();
    writer.flush().unwrap();
    wait_for(
        "the cleared draft",
        &screen,
        "Cleared",
        offset,
        Duration::from_secs(10),
    );
    let offset = screen.lock().unwrap().len();
    send_line(&mut writer, &screen, "hello\r", "light reply");
    assert!(
        String::from_utf8_lossy(&screen.lock().unwrap()[offset..]).contains("\x1b[38;5;33m"),
        "the light answer reaches the next reply"
    );

    send_line(&mut writer, &screen, "/theme dark\r", "Theme: dark");
    send_line(&mut writer, &screen, "/theme auto\r", "Theme: auto");
    let offset = screen.lock().unwrap().len();
    send_line(&mut writer, &screen, "again\r", "dark reply");
    assert!(
        String::from_utf8_lossy(&screen.lock().unwrap()[offset..]).contains("\x1b[38;5;141m"),
        "a silent terminal keeps the dark palette"
    );

    writer.write_all(b"/quit\r").unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);
    drop(writer);
    drop(master);
    reader_thread.join().unwrap();
}

#[test]
fn context_quotes_the_editor_and_copy_uses_osc52_over_ssh() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    let tools = tempfile::tempdir().unwrap();
    let editor = tools.path().join("my editor");
    fs::write(&editor, "#!/bin/sh\nprintf ' ' >> \"$1\"\n").unwrap();
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": "http://127.0.0.1:9/v1",
            "auth": "none",
            "theme": "dark",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();
    let editor_env = format!("\"{}\"", editor.display());
    let envs = [("EDITOR", editor_env.as_str()), ("SSH_CONNECTION", "test")];
    let (mut child, mut writer, screen, reader_thread, master) =
        spawn(&cwd, home.path(), &[], &envs);
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));

    send_line(&mut writer, &screen, "/context\r", "Your edits are sent");
    let session = session_dirs(home.path())[0].clone();
    assert_eq!(
        fs::read_to_string(session.join("transcript.json")).unwrap(),
        " "
    );

    fs::write(
        session.join("transcript.json"),
        serde_json::json!({"items": [{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "one\n\n```sh\necho one\n```\n\n```sh\necho two\n```"}]
        }]})
        .to_string(),
    )
    .unwrap();

    let offset = screen.lock().unwrap().len();
    writer.write_all(b"/copy code\r").unwrap();
    writer.flush().unwrap();
    wait_for(
        "the code block picker",
        &screen,
        "Copy which code block?",
        offset,
        Duration::from_secs(10),
    );
    wait_for(
        "the first block",
        &screen,
        "echo one",
        offset,
        Duration::from_secs(10),
    );
    wait_for(
        "the second block",
        &screen,
        "echo two",
        offset,
        Duration::from_secs(10),
    );
    let listing = String::from_utf8_lossy(&screen.lock().unwrap()[offset..]).into_owned();
    assert!(
        !listing.contains("\x1b]52;"),
        "the picker does not copy before Enter"
    );
    type_step(&mut writer, &screen, b"\x1b[B");
    send_line(&mut writer, &screen, "\r", "Copied the model's");
    let copied = clipboard_reply(&screen.lock().unwrap()[offset..]);
    assert_eq!(copied, "echo two");

    let offset = screen.lock().unwrap().len();
    send_line(&mut writer, &screen, "/copy\r", "Copied the model's");
    let copied = clipboard_reply(&screen.lock().unwrap()[offset..]);
    assert!(
        copied.contains("echo one") && copied.contains("echo two"),
        "{copied:?}"
    );

    assert!(
        String::from_utf8_lossy(&screen.lock().unwrap()).contains("\x1b[?1049h"),
        "the interactive session owns an alternate screen"
    );
    writer.write_all(b"/quit\r").unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);
    assert!(
        String::from_utf8_lossy(&screen.lock().unwrap()).contains("\x1b[?1049l"),
        "the alternate screen is left at exit"
    );
    drop(writer);
    drop(master);
    reader_thread.join().unwrap();
}

fn clipboard_reply(screen: &[u8]) -> String {
    let start = screen
        .windows(b"\x1b]52;c;".len())
        .position(|window| window == b"\x1b]52;c;")
        .expect("OSC 52 clipboard write");
    let body = &screen[start + b"\x1b]52;c;".len()..];
    let end = body
        .iter()
        .position(|byte| *byte == 0x07)
        .expect("OSC 52 terminator");
    let encoded = std::str::from_utf8(&body[..end]).unwrap();
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .unwrap();
    String::from_utf8(decoded).unwrap()
}

#[test]
fn retained_screen_scrolls_with_wheel_and_drag_copies() {
    let mut reply = String::new();
    for line in 0..30 {
        reply.push_str(&format!("line {line}\n"));
    }
    reply.push_str("copy this line");
    let provider = Provider::start(vec![Reply::Response(provider::response(vec![
        provider::message(&reply),
    ]))]);
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "none",
            "session_titles": "off",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();
    let envs = [("SSH_CONNECTION", "test")];
    let (mut child, mut writer, screen, reader_thread, master) =
        spawn(&cwd, home.path(), &[], &envs);
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));
    send_line(&mut writer, &screen, "scroll\r", "copy this line");

    let offset = screen.lock().unwrap().len();
    writer.write_all(b"\x1b[<64;10;5M").unwrap();
    writer.flush().unwrap();
    wait_for(
        "the wheel scrolled the log",
        &screen,
        "newer lines",
        offset,
        Duration::from_secs(10),
    );

    writer.write_all(b"\x1b[<65;10;5M").unwrap();
    writer.flush().unwrap();
    thread::sleep(Duration::from_millis(100));

    let offset = screen.lock().unwrap().len();
    writer.write_all(b"\x1b[5~").unwrap();
    writer.flush().unwrap();
    wait_for(
        "PgUp scrolled the log",
        &screen,
        "newer lines",
        offset,
        Duration::from_secs(10),
    );
    writer.write_all(b"\x1b[6~").unwrap();
    writer.flush().unwrap();
    thread::sleep(Duration::from_millis(100));

    let offset = screen.lock().unwrap().len();
    writer.write_all(b"\x1b[<0;1;23M").unwrap();
    writer.write_all(b"\x1b[<32;16;23M").unwrap();
    writer.write_all(b"\x1b[<0;16;23m").unwrap();
    writer.flush().unwrap();
    wait_for(
        "the drag copied the selected line",
        &screen,
        "\x1b]52;c;",
        offset,
        Duration::from_secs(10),
    );
    let bytes = screen.lock().unwrap()[offset..].to_vec();
    assert!(
        String::from_utf8_lossy(&bytes).contains("\x1b[7m"),
        "the drag is visibly selected"
    );
    let copied = clipboard_reply(&bytes);
    assert!(copied.contains("copy this line"), "{copied:?}");

    writer.write_all(b"/quit\r").unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);
    drop(writer);
    drop(master);
    reader_thread.join().unwrap();
}

type SessionPty<W = Box<dyn Write + Send>> = (
    Box<dyn portable_pty::Child + Send + Sync>,
    W,
    Arc<Mutex<Vec<u8>>>,
    thread::JoinHandle<()>,
    Box<dyn portable_pty::MasterPty + Send>,
);

fn spawn(cwd: &Path, home: &Path, args: &[&str], envs: &[(&str, &str)]) -> SessionPty {
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_freehand"));
    command.args(args);
    command.env_clear();
    command.env("FREEHAND_HOME", home);
    command.env("TERM", "xterm-256color");
    for (name, value) in envs {
        command.env(name, value);
    }
    command.cwd(cwd);
    let child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let writer = pair.master.take_writer().unwrap();
    let screen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&screen);
    let reader_thread = thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => sink.lock().unwrap().extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    (child, writer, screen, reader_thread, pair.master)
}

#[derive(Clone)]
struct SharedWriter(Arc<Mutex<Box<dyn Write + Send>>>);

impl Write for SharedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

fn spawn_shared(
    cwd: &Path,
    home: &Path,
    args: &[&str],
    envs: &[(&str, &str)],
) -> SessionPty<SharedWriter> {
    let (child, writer, screen, reader, master) = spawn(cwd, home, args, envs);
    (
        child,
        SharedWriter(Arc::new(Mutex::new(writer))),
        screen,
        reader,
        master,
    )
}

fn type_step(writer: &mut dyn Write, screen: &Arc<Mutex<Vec<u8>>>, bytes: &[u8]) {
    let before = screen.lock().unwrap().len();
    writer.write_all(bytes).unwrap();
    writer.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while screen.lock().unwrap().len() < before + 1 {
        if Instant::now() >= deadline {
            panic!(
                "the editor did not redraw: {:?}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
        }
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(30));
}

fn send_stepwise(writer: &mut dyn Write, screen: &Arc<Mutex<Vec<u8>>>, text: &str, needle: &str) {
    let offset = screen.lock().unwrap().len();
    for byte in text.bytes() {
        type_step(writer, screen, &[byte]);
    }
    wait_for(
        "command output",
        screen,
        needle,
        offset,
        Duration::from_secs(20),
    );
    wait_for(
        "the next prompt",
        screen,
        "\x1b7",
        offset,
        Duration::from_secs(20),
    );
}

fn send_line(writer: &mut dyn Write, screen: &Arc<Mutex<Vec<u8>>>, text: &str, needle: &str) {
    let offset = screen.lock().unwrap().len();
    writer.write_all(text.as_bytes()).unwrap();
    writer.flush().unwrap();
    wait_for(
        "command output",
        screen,
        needle,
        offset,
        Duration::from_secs(20),
    );
    // The next input session starts by saving the cursor; waiting for it keeps the next line off
    // the terminal's cooked-mode buffer.
    wait_for(
        "the next prompt",
        screen,
        "\x1b7",
        offset,
        Duration::from_secs(20),
    );
}

fn wait_exit(child: &mut Box<dyn portable_pty::Child + Send + Sync>, screen: &Arc<Mutex<Vec<u8>>>) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(
                status.success(),
                "exit status: {status:?}\n{}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "the session did not exit:\n{}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn user_texts(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .filter(|item| item.get("role").and_then(Value::as_str) == Some("user"))
        .map(|item| {
            item["content"]
                .as_array()
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|part| part.get("text").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect()
}

/// One interactive process on its own PTY: wait for the reply and then the prompt (or only the
/// prompt), press Ctrl-D and return its status and the screen it left.
fn run_pty(
    cwd: &Path,
    home: &Path,
    args: &[&str],
    reply: Option<&str>,
    wait_title: bool,
) -> (portable_pty::ExitStatus, String) {
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_freehand"));
    command.cwd(cwd);
    command.env("FREEHAND_HOME", home);
    command.env("TERM", "xterm-256color");
    command.args(args);
    let mut child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let screen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&screen);
    let reader_thread = thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => sink.lock().unwrap().extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    if let Some(reply) = reply {
        wait_for("the reply", &screen, reply, 0, Duration::from_secs(30));
    }
    // The positional user message also starts with ›, before the editor enters raw mode.
    wait_for(
        "the input prompt",
        &screen,
        "\x1b7",
        0,
        Duration::from_secs(30),
    );
    if wait_title {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let titled = session_dirs(home).iter().any(|dir| {
                fs::read(dir.join("session.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .and_then(|record| {
                        record
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .is_some_and(|title| !title.is_empty())
            });
            if titled {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the title request did not finish; screen:\n{}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    writer.write_all(&[0x04]).unwrap();
    writer.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "the process did not exit; screen:\n{}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
        }
        thread::sleep(Duration::from_millis(20));
    };
    drop(writer);
    drop(pair.master);
    reader_thread.join().unwrap();
    let screen = String::from_utf8_lossy(&screen.lock().unwrap()).into_owned();
    (status, screen)
}

fn session_dirs(home: &Path) -> Vec<std::path::PathBuf> {
    fs::read_dir(home.join("sessions"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

fn transcript(dir: &Path) -> Vec<Value> {
    let value: Value =
        serde_json::from_slice(&fs::read(dir.join("transcript.json")).unwrap()).unwrap();
    value["items"].as_array().unwrap().clone()
}

fn wait_for(
    what: &str,
    screen: &Arc<Mutex<Vec<u8>>>,
    needle: &str,
    offset: usize,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    loop {
        {
            let data = screen.lock().unwrap();
            if data.len() >= offset
                && data[offset..]
                    .windows(needle.len())
                    .any(|window| window == needle.as_bytes())
            {
                return;
            }
        }
        if Instant::now() >= deadline {
            let tail = {
                let data = screen.lock().unwrap();
                String::from_utf8_lossy(&data[data.len().saturating_sub(4096)..]).into_owned()
            };
            panic!("timed out waiting for {what} ({needle:?}): {tail:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_first_completed_reply_names_the_interactive_session_without_rendering_it() {
    let provider = Provider::start(vec![
        Reply::Response(provider::response(vec![provider::message("First answer.")])),
        Reply::Response(provider::response(vec![provider::message("Fixture Title")])),
    ]);
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "none",
            "projects": {cwd.to_str().unwrap(): "trusted"},
        })
        .to_string(),
    )
    .unwrap();

    let (status, screen) = run_pty(&cwd, home.path(), &["Name me"], Some("First answer."), true);
    assert!(status.success(), "{screen}");
    assert!(screen.contains("First answer."), "{screen}");
    assert!(!screen.contains("Fixture Title"), "{screen}");
    assert_eq!(provider.request_count(), 2);
    let title_request = &provider.requests()[1];
    assert!(title_request["tools"].as_array().unwrap().is_empty());
    assert!(
        title_request["instructions"]
            .as_str()
            .unwrap()
            .starts_with("You name conversations.")
    );
    let dirs = session_dirs(home.path());
    let record: Value =
        serde_json::from_slice(&fs::read(dirs[0].join("session.json")).unwrap()).unwrap();
    assert_eq!(record["title"], "Fixture Title");
    assert_eq!(
        transcript(&dirs[0])
            .iter()
            .filter(|item| item.get("role").and_then(Value::as_str) == Some("assistant"))
            .count(),
        1
    );
}

#[test]
fn profile_hooks_open_the_tui_and_report_a_replied_turn() {
    let provider = Provider::start(vec![Reply::Response(provider::response(vec![
        provider::message("hi from hooks"),
    ]))]);
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = fs::canonicalize(folder.path()).unwrap();
    let log = home.path().join("hook.log");
    let record = home.path().join("record.sh");
    fs::write(&record, "#!/bin/sh\ncat >> \"$1\"\n").unwrap();
    let command = format!("/bin/sh {} {}", record.display(), log.display());
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": format!("{}/v1", provider.url()),
            "auth": "none",
            "session_titles": "off",
            "projects": {cwd.to_str().unwrap(): "trusted"},
            "hooks": {
                "on_session_start": [command],
                "post_turn": [command],
            },
        })
        .to_string(),
    )
    .unwrap();

    let (mut child, mut writer, screen, reader_thread, master) = spawn(&cwd, home.path(), &[], &[]);
    wait_for("the prompt", &screen, "›", 0, Duration::from_secs(30));
    send_line(&mut writer, &screen, "hello\r", "hi from hooks");
    writer.write_all(b"/quit\r").unwrap();
    writer.flush().unwrap();
    wait_exit(&mut child, &screen);
    drop(writer);
    drop(master);
    reader_thread.join().unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let events: Vec<Value> = loop {
        let events: Vec<Value> = fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("hook event JSON"))
            .collect();
        if events.iter().any(|event| event["event"] == "post_turn") {
            break events;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for post_turn: {events:?}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert!(
        events
            .iter()
            .any(|event| event["event"] == "on_session_start")
    );
    let post = events
        .iter()
        .find(|event| event["event"] == "post_turn")
        .expect("post_turn");
    assert_eq!(post["status"], "replied");
    assert!(
        post["elapsed_s"]
            .as_f64()
            .is_some_and(|elapsed| elapsed >= 0.0),
        "{post}"
    );
}
