//! The native `login`, `logout` and `status` commands against an isolated profile: a localhost
//! ChatGPT auth endpoint, piped API keys, and a real PTY for the masked prompt. No real account,
//! browser or network service is reached.

#[path = "support/oauth.rs"]
mod oauth;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use oauth::FakeAuth;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde_json::Value;

fn command(home: &Path, cwd: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_freehand"));
    command
        .env_clear()
        .env("FREEHAND_HOME", home)
        .current_dir(cwd)
        .args(args);
    command
}

fn run(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    command(home, cwd, args).output().expect("spawn the CLI")
}

fn run_with(home: &Path, cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = command(home, cwd, args);
    for (name, value) in envs {
        command.env(name, value);
    }
    command.output().expect("spawn the CLI")
}

fn run_stdin(home: &Path, cwd: &Path, args: &[&str], input: &str) -> Output {
    let mut child = command(home, cwd, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the CLI");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("CLI output")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn auth_file(home: &Path) -> Value {
    serde_json::from_slice(&fs::read(home.join("auth.json")).expect("auth.json")).unwrap()
}

fn query(url: &str) -> BTreeMap<String, String> {
    let query = url.split_once('?').map_or("", |(_, query)| query);
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (oauth::decode(key), oauth::decode(value)))
        .collect()
}

#[test]
fn chatgpt_login_no_browser_persists_and_status_hides_tokens() {
    let auth_server = FakeAuth::start();
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut child = command(
        home.path(),
        cwd.path(),
        &["login", "--no-browser", "--port", "0"],
    )
    .env("FREEHAND_AUTH_BASE", auth_server.url())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn login");
    let mut out = BufReader::new(child.stdout.take().expect("stdout"));
    let mut screen = String::new();
    let link = loop {
        let mut line = String::new();
        let read = out.read_line(&mut line).expect("login output");
        assert!(read > 0, "login ended without a link; output:\n{screen}");
        screen.push_str(&line);
        if line.trim_start().starts_with("http") {
            break line.trim().to_owned();
        }
    };
    let fields = query(&link);
    auth_server.set_nonce(fields["nonce"].clone());
    let callback = format!(
        "{}?code=code-1&state={}&client_id=oaiapp_test",
        fields["redirect_uri"], fields["state"]
    );
    let response = reqwest::blocking::get(callback).expect("callback");
    assert!(response.status().is_success());

    let mut rest = String::new();
    out.read_to_string(&mut rest).expect("login tail");
    screen.push_str(&rest);
    let status = child.wait().expect("login exit");
    let mut err = String::new();
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut err)
        .expect("login stderr");
    assert!(status.success(), "login failed:\n{screen}\n{err}");
    assert!(
        screen.contains("Signed in with ChatGPT as dev@example.com."),
        "{screen}"
    );
    assert!(
        screen.contains("Using ChatGPT plan · Manage usage"),
        "{screen}"
    );
    for secret in ["refresh-1", "access-1"] {
        assert!(!screen.contains(secret), "{screen}");
        assert!(!err.contains(secret), "{err}");
    }

    let auth = auth_file(home.path());
    assert_eq!(auth["active"], "user-1");
    assert_eq!(auth["accounts"]["user-1"]["client_id"], "oaiapp_test");
    assert_eq!(auth["accounts"]["user-1"]["refresh_token"], "refresh-1");
    assert_eq!(auth["accounts"]["user-1"]["plan_usage"], true);
    assert_eq!(
        fs::metadata(home.path().join("auth.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let forms = auth_server.token_forms();
    assert_eq!(forms.len(), 1);
    assert_eq!(forms[0]["grant_type"], "authorization_code");
    assert_eq!(forms[0]["client_id"], "oaiapp_test");

    let status_output = run(home.path(), cwd.path(), &["status"]);
    assert!(status_output.status.success(), "{}", stderr(&status_output));
    let status_text = stdout(&status_output);
    assert!(
        status_text.contains("Signed in with ChatGPT as dev@example.com"),
        "{status_text}"
    );
    assert!(
        status_text.contains("Access token: valid for"),
        "{status_text}"
    );
    assert!(status_text.contains("No API keys"), "{status_text}");
    assert!(
        status_text.contains("Provider of new sessions: openai-responses"),
        "{status_text}"
    );
    assert!(status_text.contains(&format!(
        "Credentials: {}",
        home.path().join("auth.json").display()
    )));
    for secret in ["refresh-1", "access-1"] {
        assert!(!status_text.contains(secret), "{status_text}");
    }

    let logout = run_with(
        home.path(),
        cwd.path(),
        &["logout"],
        &[("FREEHAND_AUTH_BASE", auth_server.url())],
    );
    assert!(logout.status.success(), "{}", stderr(&logout));
    assert!(stdout(&logout).contains("Signed out; the refresh token was revoked."));
    assert_eq!(auth_server.revoked()[0]["token"], "refresh-1");
    let auth = auth_file(home.path());
    assert_eq!(auth["accounts"]["user-1"].get("refresh_token"), None);
    assert_eq!(auth["accounts"]["user-1"]["client_id"], "oaiapp_test");

    let after = run(home.path(), cwd.path(), &["status"]);
    assert_eq!(after.status.code(), Some(1));
    let after_text = stdout(&after);
    assert!(
        after_text.contains("Not signed in with ChatGPT"),
        "{after_text}"
    );
    assert!(after_text.contains("No API keys"), "{after_text}");
}

#[test]
fn saved_api_keys_persist_are_hidden_and_remove_cleanly() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut seen = String::new();

    let openai = run_stdin(
        home.path(),
        cwd.path(),
        &["login", "openai"],
        "sk-openai-secret\n",
    );
    assert!(openai.status.success(), "{}", stderr(&openai));
    seen.push_str(&stdout(&openai));
    seen.push_str(&stderr(&openai));
    assert!(stdout(&openai).contains("Saved in"), "{}", stdout(&openai));
    assert!(!seen.contains("sk-openai-secret"), "{seen}");
    let auth = auth_file(home.path());
    assert_eq!(auth["api_keys"]["OPENAI_API_KEY"], "sk-openai-secret");

    let status = run(home.path(), cwd.path(), &["status"]);
    assert!(status.status.success(), "{}", stderr(&status));
    let text = stdout(&status);
    assert!(text.contains("API key OPENAI_API_KEY: saved"), "{text}");
    assert!(!text.contains("sk-openai-secret"), "{text}");

    let anthropic = run_stdin(
        home.path(),
        cwd.path(),
        &["login", "anthropic"],
        "sk-anthropic-secret\n",
    );
    assert!(anthropic.status.success(), "{}", stderr(&anthropic));
    seen.push_str(&stdout(&anthropic));
    assert!(
        stdout(&anthropic).contains("Use it with `freehand --provider anthropic`"),
        "{}",
        stdout(&anthropic)
    );
    assert!(!seen.contains("sk-anthropic-secret"), "{seen}");

    let custom = run_stdin(
        home.path(),
        cwd.path(),
        &["login", "--key-env", "CUSTOM_KEY"],
        "sk-custom-secret\n",
    );
    assert!(custom.status.success(), "{}", stderr(&custom));
    seen.push_str(&stdout(&custom));
    assert!(
        stdout(&custom).contains("Name it in the settings that use it"),
        "{}",
        stdout(&custom)
    );
    assert!(!seen.contains("sk-custom-secret"), "{seen}");
    let auth = auth_file(home.path());
    assert_eq!(auth["api_keys"]["ANTHROPIC_API_KEY"], "sk-anthropic-secret");
    assert_eq!(auth["api_keys"]["CUSTOM_KEY"], "sk-custom-secret");

    let copilot = run(home.path(), cwd.path(), &["login", "copilot"]);
    assert_eq!(copilot.status.code(), Some(1));
    assert!(
        stderr(&copilot).contains("Copilot sign-in failed"),
        "{}",
        stderr(&copilot)
    );
    let nosuch = run(home.path(), cwd.path(), &["logout", "nosuch"]);
    assert_eq!(nosuch.status.code(), Some(2));
    assert!(
        stderr(&nosuch).contains("invalid value"),
        "{}",
        stderr(&nosuch)
    );

    let removed = run(home.path(), cwd.path(), &["logout", "openai"]);
    assert!(removed.status.success());
    assert_eq!(stdout(&removed), "Removed the saved OpenAI API key.\n");
    let custom_removed = run(
        home.path(),
        cwd.path(),
        &["logout", "--key-env", "CUSTOM_KEY"],
    );
    assert!(custom_removed.status.success());
    assert_eq!(
        stdout(&custom_removed),
        "Removed the saved CUSTOM_KEY API key.\n"
    );
    let anthropic_removed = run(home.path(), cwd.path(), &["logout", "anthropic"]);
    assert!(anthropic_removed.status.success());
    let auth = auth_file(home.path());
    assert!(
        auth.get("api_keys")
            .is_none_or(|keys| keys.as_object().unwrap().is_empty())
    );

    let empty = run(home.path(), cwd.path(), &["status"]);
    assert_eq!(empty.status.code(), Some(1));
    assert!(stdout(&empty).contains("No API keys"), "{}", stdout(&empty));
    if let Ok(config) = fs::read(home.path().join("config.json")) {
        let config = String::from_utf8_lossy(&config);
        assert!(!config.contains("secret"), "{config}");
    }
}

#[test]
fn the_first_saved_key_switches_the_default_provider() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let login = run_stdin(
        home.path(),
        cwd.path(),
        &["login", "anthropic"],
        "sk-first-anthropic\n",
    );
    assert!(login.status.success(), "{}", stderr(&login));
    assert!(
        stdout(&login).contains("New sessions use Anthropic."),
        "{}",
        stdout(&login)
    );
    assert!(!stdout(&login).contains("sk-first-anthropic"));
    let settings: Value =
        serde_json::from_slice(&fs::read(home.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["provider"], "anthropic");
    let status = run(home.path(), cwd.path(), &["status"]);
    assert!(status.status.success());
    let text = stdout(&status);
    assert!(
        text.contains("Provider of new sessions: anthropic"),
        "{text}"
    );
    assert!(text.contains("API key ANTHROPIC_API_KEY: saved"), "{text}");
    assert!(!text.contains("sk-first-anthropic"), "{text}");
}

#[test]
fn the_default_flag_rewrites_only_the_profile_defaults() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "provider": "anthropic",
            "api_base": "https://old.example/v1",
            "model": "old-model",
            "reasoning_effort": "high",
            "unknown": {"kept": true},
        })
        .to_string(),
    )
    .unwrap();
    let login = run_stdin(
        home.path(),
        cwd.path(),
        &["login", "openai", "--default"],
        "sk-default-secret\n",
    );
    assert!(login.status.success(), "{}", stderr(&login));
    assert!(!stdout(&login).contains("sk-default-secret"));
    let settings: Value =
        serde_json::from_slice(&fs::read(home.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["provider"], "openai-responses");
    assert!(settings.get("api_key_env").is_none());
    assert!(settings.get("api_base").is_none());
    assert!(settings.get("model").is_none());
    assert_eq!(settings["reasoning_effort"], "high");
    assert_eq!(settings["unknown"]["kept"], true);
    assert!(!settings.to_string().contains("sk-default-secret"));
    let status = run(home.path(), cwd.path(), &["status"]);
    assert!(status.status.success());
    assert!(
        stdout(&status).contains("Provider of new sessions: openai-responses"),
        "{}",
        stdout(&status)
    );
}

#[test]
fn a_terminal_key_prompt_does_not_echo_the_key() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_freehand"));
    command.env_clear();
    command.env("FREEHAND_HOME", home.path());
    command.env("TERM", "xterm-256color");
    command.cwd(cwd.path());
    command.args(["login", "openai"]);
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
    wait_for("the key prompt", &screen, "API key (not shown): ");
    let secret = "sk-tty-SECRET-123";
    writer.write_all(secret.as_bytes()).unwrap();
    writer.write_all(b"\r").unwrap();
    writer.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "login did not exit; screen:\n{}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
        }
        thread::sleep(Duration::from_millis(20));
    };
    drop(writer);
    drop(pair.master);
    reader_thread.join().unwrap();
    let screen = String::from_utf8_lossy(&screen.lock().unwrap()).into_owned();
    assert!(status.success(), "login failed:\n{screen}");
    assert!(screen.contains("Saved in"), "{screen}");
    assert!(!screen.contains(secret), "the key was echoed:\n{screen}");
    let auth = auth_file(home.path());
    assert_eq!(auth["api_keys"]["OPENAI_API_KEY"], secret);
}

#[test]
fn ctrl_c_at_the_key_prompt_cancels_without_saving_or_echoing() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let login = env!("CARGO_BIN_EXE_freehand");
    let mut command = CommandBuilder::new("/bin/sh");
    command.env_clear();
    command.env("FREEHAND_HOME", home.path());
    command.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    command.env("TERM", "xterm-256color");
    command.cwd(cwd.path());
    let script =
        format!("trap '' INT; \"{login}\" login openai; printf 'EXIT:%s\\n' \"$?\"; stty -a");
    command.args(["-c", script.as_str()]);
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
    wait_for("the key prompt", &screen, "API key (not shown): ");
    let partial = "sk-PARTIAL-SECRET";
    writer.write_all(partial.as_bytes()).unwrap();
    writer.flush().unwrap();
    thread::sleep(Duration::from_millis(50));
    writer.write_all(&[0x03]).unwrap();
    writer.flush().unwrap();
    wait_for("the exit line", &screen, "EXIT:1");
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "the shell did not exit; screen:\n{}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
        }
        thread::sleep(Duration::from_millis(20));
    };
    drop(writer);
    drop(pair.master);
    reader_thread.join().unwrap();
    let screen = String::from_utf8_lossy(&screen.lock().unwrap()).into_owned();
    assert!(status.success(), "shell failed:\n{screen}");
    assert!(
        !screen.contains(partial),
        "the partial key was echoed:\n{screen}"
    );
    assert!(
        !home.path().join("auth.json").exists(),
        "a cancelled key was saved"
    );
    let tokens: Vec<&str> = screen.split_whitespace().collect();
    assert!(tokens.contains(&"echo"), "echo was not restored:\n{screen}");
    assert!(!tokens.contains(&"-echo"), "echo stayed off:\n{screen}");
}

fn wait_for(what: &str, screen: &Arc<Mutex<Vec<u8>>>, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if screen
            .lock()
            .unwrap()
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
        {
            return;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {what}: {:?}",
                String::from_utf8_lossy(&screen.lock().unwrap())
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
}
