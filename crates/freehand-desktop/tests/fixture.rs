//! The daemon lifecycle against a synthetic CLI: start, reuse, authenticated ping, recovery replay,
//! shutdown. No model, credential, or Python package is involved.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use freehand_desktop::recovery;
use freehand_desktop::service::{self, Ping};
use serde_json::json;

// On Linux, a concurrent fork can inherit a script's writer and make the next exec fail with ETXTBSY.
static EXECUTABLE_FIXTURES: Mutex<()> = Mutex::new(());

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

fn fake_cli(state_dir: &Path) -> std::path::PathBuf {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-freehand");
    let wrapper = state_dir.join("fake-freehand");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexport FREEHAND_FIXTURE_STATE={}\nexec {} \"$@\"\n",
            shell_quote(state_dir),
            shell_quote(&fixture)
        ),
    )
    .unwrap();
    let mut permissions = fs::metadata(&wrapper).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&wrapper, permissions).unwrap();
    wrapper
}

#[test]
fn background_server_is_started_reused_replayed_into_and_stopped() {
    let _fixture = EXECUTABLE_FIXTURES.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("fixture-state");
    let cwd = temp.path().join("project");
    fs::create_dir_all(&state_dir).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    let cli = fake_cli(&state_dir);

    let started = service::start_server(&cli, &cwd, Duration::from_secs(45)).unwrap();
    assert!(!started.stale);
    assert!(
        started
            .address
            .url
            .query()
            .is_some_and(|query| query.contains("token="))
    );
    assert_eq!(service::ping(&started.address), Some(Ping::Idle));

    fs::write(state_dir.join("busy"), b"").unwrap();
    assert_eq!(service::ping(&started.address), Some(Ping::Busy));
    fs::remove_file(state_dir.join("busy")).unwrap();

    let recovery_path = temp.path().join("draft-recovery.json");
    let changes = json!({"freehand.drafts": {"s1": "unsent"}})
        .as_object()
        .unwrap()
        .clone();
    recovery::save(&recovery_path, &changes).unwrap();
    service::replay_recovery(&started.address, &recovery_path).unwrap();
    let calls = fs::read_to_string(state_dir.join("state-calls.jsonl")).unwrap();
    assert!(calls.contains("\"freehand.drafts\""), "{calls}");
    assert!(recovery::read(&recovery_path).is_empty());

    let reused = service::start_server(&cli, &cwd, Duration::from_secs(45)).unwrap();
    assert_eq!(
        reused.address.url, started.address.url,
        "a live fixture server is reused"
    );

    service::shutdown(&started.address).unwrap();
    let server_state = state_dir.join("server.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline
        && (service::ping(&started.address).is_some() || server_state.exists())
    {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        service::ping(&started.address),
        None,
        "the fixture server stops on shutdown"
    );
    assert!(
        !server_state.exists(),
        "the fixture server removes its discovery record"
    );
}

#[test]
fn a_cli_that_prints_an_invalid_address_is_rejected() {
    let _fixture = EXECUTABLE_FIXTURES.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let cli = temp.path().join("bad-freehand");
    fs::write(
        &cli,
        "#!/bin/sh\nprintf '%s\\n' '{\"url\":\"http://localhost:1/?token=x\"}'\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&cli).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&cli, permissions).unwrap();
    let error = service::start_server(&cli, temp.path(), Duration::from_secs(15)).unwrap_err();
    assert!(
        error.contains("invalid local service address") || error.contains("127.0.0.1"),
        "{error}"
    );
}
