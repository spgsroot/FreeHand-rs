//! Offline checks for the persistent MCP daemon and client: the socket name and hash shared with
//! Python's JSON rules, 0600 socket permissions, one server process across clients and daemon
//! starts, busy connections, malformed requests, idle exit, stale sockets and failed launches.
//! Synthetic servers and the native daemon command only; no network and no real profile.

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use freehand::mcp::persistent::{self, Launch, PersistentClient};
use serde_json::{Map, Value, json};

#[path = "fixtures/mcp_fixture.rs"]
mod mcp_fixture;

fn fixture_server() -> String {
    mcp_fixture::server()
        .to_str()
        .expect("fixture path")
        .to_owned()
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

fn server_spec(environment: Value) -> Map<String, Value> {
    map(json!({
        "command": fixture_server(),
        "args": ["persistent"],
        "env": environment,
    }))
}

/// Start the native daemon as a real subprocess through a small shell wrapper: the wrapper sets
/// FREEHAND_HOME, records its pid, and execs `freehand mcp _serve NAME` with a config the test
/// wrote. No Python source or extra shipping binary is involved.
fn daemon_launch(
    home: &Path,
    name: &str,
    spec: &Map<String, Value>,
    marker: Option<&Path>,
) -> Launch {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fs::create_dir_all(home).expect("home");
    let mut servers = Map::new();
    servers.insert(name.to_owned(), Value::Object(spec.clone()));
    fs::write(
        home.join("config.json"),
        json!({"mcp_servers": servers}).to_string(),
    )
    .expect("daemon config");
    let script = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "mcp-daemon-{}-{}-{}.sh",
        std::process::id(),
        name,
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(
        &script,
        "#!/bin/sh
if [ -n \"$1\" ]; then printf '%s\\n' \"$$\" >> \"$1\"; fi\n\
         FREEHAND_HOME=\"$2\" exec \"$3\" mcp _serve \"$4\"\n",
    )
    .expect("daemon wrapper");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("wrapper mode");
    let args: Vec<std::ffi::OsString> = vec![
        script.into_os_string(),
        marker
            .map(|marker| marker.to_string_lossy().into_owned())
            .unwrap_or_default()
            .into(),
        home.as_os_str().to_owned(),
        env!("CARGO_BIN_EXE_freehand").into(),
        name.into(),
    ];
    Launch::new("/bin/sh", args)
}

fn invalid_launch() -> Launch {
    Launch::new(
        "/nonexistent/freehand-persistent-daemon",
        Vec::<String>::new(),
    )
}

fn try_raw(socket: &Path, line: &str, timeout: Duration) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(line.as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(reply)
}

fn raw(socket: &Path, line: &str, timeout: Duration) -> String {
    try_raw(socket, line, timeout).expect("daemon answers")
}

fn ready(socket: &Path) -> bool {
    try_raw(socket, "{\"op\": \"ping\"}\n", Duration::from_secs(2))
        .is_ok_and(|reply| reply.contains("\"ok\""))
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    done()
}

/// Stop the daemon a launch recorded and remove the socket it owned.
fn stop_daemons(marker: &Path, socket: &Path) {
    if let Ok(pids) = fs::read_to_string(marker) {
        for pid in pids
            .lines()
            .filter_map(|line| line.trim().parse::<libc::pid_t>().ok())
        {
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }
    let _ = fs::remove_file(socket);
}

fn start_daemon(
    home: &Path,
    spec: &Map<String, Value>,
    idle: Duration,
) -> (
    thread::JoinHandle<Result<(), freehand::mcp::Error>>,
    PathBuf,
) {
    let socket = persistent::socket_path_in(home, "counter", spec).expect("socket path");
    let home = home.to_owned();
    let spec = spec.clone();
    let handle = thread::spawn(move || persistent::serve_in(&home, "counter", &spec, idle));
    assert!(
        wait_until(Duration::from_secs(10), || ready(&socket)),
        "daemon did not answer"
    );
    (handle, socket)
}

fn text_of(result: &Map<String, Value>) -> String {
    result["content"][0]["text"]
        .as_str()
        .expect("text content")
        .to_owned()
}

fn names(tools: &[Map<String, Value>]) -> Vec<String> {
    tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

#[test]
fn the_socket_name_is_stable_private_and_matches_python() {
    // A short root keeps the ordinary path under the 96-character socket limit on every runner.
    let home = tempfile::tempdir_in("/tmp").expect("home");
    let spec = map(json!({
        "command": "fixture",
        "args": ["persistent"],
        "env": {"A": "1", "B": "two"}
    }));
    let socket = persistent::socket_path_in(home.path(), "counter", &spec).expect("path");
    assert_eq!(
        socket.file_name().and_then(|name| name.to_str()),
        Some("counter-1f13ddb86eeb.sock")
    );
    assert_eq!(socket.parent(), Some(home.path().join("mcp").as_path()));
    assert_eq!(
        fs::metadata(home.path().join("mcp"))
            .expect("mcp dir")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert!(socket.as_os_str().as_bytes().len() <= 96);

    // Environment key order cannot matter; a changed value or argument order must.
    let reordered = map(json!({
        "command": "fixture",
        "args": ["persistent"],
        "env": {"B": "two", "A": "1"}
    }));
    assert_eq!(
        persistent::socket_path_in(home.path(), "counter", &reordered).unwrap(),
        socket
    );
    let changed = map(json!({
        "command": "fixture",
        "args": ["persistent"],
        "env": {"A": "1", "B": "three"}
    }));
    assert_ne!(
        persistent::socket_path_in(home.path(), "counter", &changed).unwrap(),
        socket
    );
    let swapped = map(json!({
        "command": "fixture",
        "args": ["other", "persistent"],
        "env": {"A": "1", "B": "two"}
    }));
    assert_ne!(
        persistent::socket_path_in(home.path(), "counter", &swapped).unwrap(),
        socket
    );

    // Python's `json.dumps(..., sort_keys=True)` escaping, spacing and number output.
    assert_eq!(
        persistent::socket_path_in(
            home.path(),
            "unicode",
            &map(json!({"command": "uñi", "args": ["a b", "c"], "env": {"Z": "é"}}))
        )
        .unwrap()
        .file_name()
        .and_then(|name| name.to_str()),
        Some("unicode-ad406e8d2c24.sock")
    );
    assert_eq!(
        persistent::socket_path_in(
            home.path(),
            "numbers",
            &map(json!({"command": "x", "args": [1, true, null], "env": {"N": 3}}))
        )
        .unwrap()
        .file_name()
        .and_then(|name| name.to_str()),
        Some("numbers-e274431ed28b.sock")
    );
    assert_eq!(
        persistent::socket_path_in(home.path(), "bare", &map(json!({"command": "only"})))
            .unwrap()
            .file_name()
            .and_then(|name| name.to_str()),
        Some("bare-57df677c03c3.sock")
    );

    let sanitized =
        persistent::socket_path_in(home.path(), "a b/c:d", &map(json!({"command": "x"}))).unwrap();
    assert!(
        sanitized
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("a_b_c_d-")),
        "{sanitized:?}"
    );
    let truncated = persistent::socket_path_in(
        home.path(),
        "0123456789abcdefghijXXXX",
        &map(json!({"command": "x"})),
    )
    .unwrap();
    assert!(
        truncated
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("0123456789abcdefghij-")),
        "{truncated:?}"
    );
}

#[test]
fn a_long_profile_falls_back_to_the_temp_directory() {
    let home = tempfile::tempdir().expect("home");
    let deep = home.path().join("x".repeat(80)).join("y".repeat(80));
    let socket =
        persistent::socket_path_in(&deep, "counter", &map(json!({"command": "x"}))).expect("path");
    assert_eq!(socket.parent(), Some(env::temp_dir().as_path()));
    let uid = unsafe { libc::getuid() };
    assert!(
        socket
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(
                |name| name.starts_with(&format!("fh-mcp-{uid}-")) && name.ends_with(".sock")
            ),
        "{socket:?}"
    );
}

#[test]
fn a_unicode_profile_uses_the_short_socket_fallback() {
    // Under /tmp this path is under 96 characters but over 96 bytes, the difference the fix covers.
    let home = tempfile::tempdir_in("/tmp").expect("home");
    let unicode = home.path().join("用".repeat(30));
    let socket = persistent::socket_path_in(&unicode, "server", &map(json!({"command": "fake"})))
        .expect("path");
    assert_eq!(socket.parent(), Some(env::temp_dir().as_path()));
}

#[test]
fn a_short_ascii_profile_keeps_its_private_socket_directory() {
    let home = tempfile::tempdir_in("/tmp").expect("home");
    let socket =
        persistent::socket_path_in(home.path(), "server", &map(json!({"command": "fake"})))
            .expect("path");
    assert_eq!(socket.parent(), Some(home.path().join("mcp").as_path()));
}

#[test]
fn one_daemon_serves_tools_calls_and_private_permissions() {
    let home = tempfile::tempdir().expect("home");
    let closed = home.path().join("server-closed");
    let spec = server_spec(json!({"MCP_CLOSE_MARKER": closed.to_str().unwrap()}));
    let (daemon, socket) = start_daemon(home.path(), &spec, Duration::from_secs(30));

    assert_eq!(
        fs::metadata(&socket).expect("socket").permissions().mode() & 0o777,
        0o600
    );

    // The launch command is never used while the daemon answers, which is the reuse path.
    let first = PersistentClient::connect_with(
        home.path(),
        invalid_launch(),
        "counter",
        &spec,
        Duration::from_secs(10),
    )
    .expect("connect");
    assert_eq!(
        names(&first.tools().expect("tools")),
        ["inc", "slow", "fail", "echo"]
    );
    assert_eq!(
        text_of(&first.call("inc", &Map::new()).expect("call")),
        "n=1"
    );
    drop(first);

    let second = PersistentClient::connect_with(
        home.path(),
        invalid_launch(),
        "counter",
        &spec,
        Duration::from_secs(10),
    )
    .expect("reconnect");
    assert_eq!(
        text_of(&second.call("inc", &Map::new()).expect("call")),
        "n=2"
    );
    assert_eq!(
        second.call("fail", &Map::new()).unwrap_err().to_string(),
        "it broke"
    );

    assert!(raw(&socket, "{\"op\": \"stop\"}\n", Duration::from_secs(5)).contains("\"ok\""));
    daemon
        .join()
        .expect("daemon thread")
        .expect("daemon result");
    assert!(!socket.exists(), "socket was not removed");
    assert!(wait_until(Duration::from_secs(5), || closed.exists()));
}

#[test]
fn malformed_connections_do_not_stop_the_daemon() {
    let home = tempfile::tempdir().expect("home");
    let spec = server_spec(json!({}));
    let (daemon, socket) = start_daemon(home.path(), &spec, Duration::from_secs(30));

    assert!(raw(&socket, "{not json\n", Duration::from_secs(5)).contains("\"error\""));
    assert!(raw(&socket, "[]\n", Duration::from_secs(5)).contains("not a JSON object"));
    assert!(raw(&socket, "{\"op\": \"wheel\"}\n", Duration::from_secs(5)).contains("unknown op"));
    assert!(
        raw(
            &socket,
            "{\"op\": \"call\", \"tool\": \"fail\"}\n",
            Duration::from_secs(5)
        )
        .contains("it broke")
    );
    assert!(raw(&socket, "{\"op\": \"call\"}\n", Duration::from_secs(5)).contains("Unknown tool"));
    drop(UnixStream::connect(&socket).expect("empty connection"));
    thread::sleep(Duration::from_millis(100));
    assert!(ready(&socket), "daemon stopped after bad requests");

    raw(&socket, "{\"op\": \"stop\"}\n", Duration::from_secs(5));
    daemon
        .join()
        .expect("daemon thread")
        .expect("daemon result");
}

#[test]
fn an_idle_daemon_exits_and_removes_its_socket() {
    let home = tempfile::tempdir().expect("home");
    let closed = home.path().join("server-closed");
    let spec = server_spec(json!({"MCP_CLOSE_MARKER": closed.to_str().unwrap()}));
    let (daemon, socket) = start_daemon(home.path(), &spec, Duration::from_millis(300));
    daemon
        .join()
        .expect("daemon thread")
        .expect("daemon result");
    assert!(!socket.exists(), "socket was not removed");
    assert!(wait_until(Duration::from_secs(5), || closed.exists()));
}

#[test]
fn a_second_daemon_leaves_the_first_serving() {
    let home = tempfile::tempdir().expect("home");
    let spec = server_spec(json!({}));
    let (daemon, socket) = start_daemon(home.path(), &spec, Duration::from_secs(30));

    let started = Instant::now();
    persistent::serve_in(home.path(), "counter", &spec, Duration::from_secs(30))
        .expect("second daemon exits");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "second daemon waited for the first"
    );
    assert!(ready(&socket), "first daemon stopped");

    raw(&socket, "{\"op\": \"stop\"}\n", Duration::from_secs(5));
    daemon
        .join()
        .expect("daemon thread")
        .expect("daemon result");
}

#[test]
fn a_busy_daemon_is_reused_instead_of_started_twice() {
    let home = tempfile::tempdir().expect("home");
    let spec =
        server_spec(json!({"MCP_START_MARKER": home.path().join("starts").to_str().unwrap()}));
    let (daemon, socket) = start_daemon(home.path(), &spec, Duration::from_secs(30));

    let mut slow = UnixStream::connect(&socket).expect("slow connection");
    slow.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    slow.write_all(b"{\"op\": \"call\", \"tool\": \"slow\", \"arguments\": {\"ms\": 400}}\n")
        .unwrap();
    slow.shutdown(std::net::Shutdown::Write).unwrap();

    // The daemon is inside the 400 ms call; starting another one would reset the counter.
    let client = PersistentClient::connect_with(
        home.path(),
        invalid_launch(),
        "counter",
        &spec,
        Duration::from_secs(10),
    )
    .expect("reuse busy daemon");
    assert_eq!(
        text_of(&client.call("inc", &Map::new()).expect("call")),
        "n=1"
    );

    let mut slow_reply = String::new();
    slow.read_to_string(&mut slow_reply).expect("slow reply");
    assert!(slow_reply.contains("waited"), "{slow_reply}");
    assert_eq!(
        fs::read_to_string(home.path().join("starts"))
            .unwrap()
            .lines()
            .count(),
        1,
        "a second server was started"
    );

    raw(&socket, "{\"op\": \"stop\"}\n", Duration::from_secs(5));
    daemon
        .join()
        .expect("daemon thread")
        .expect("daemon result");
}

#[test]
fn a_stale_socket_is_replaced_and_the_daemon_is_reused() {
    let home = tempfile::tempdir().expect("home");
    let starts = home.path().join("server-starts");
    let daemons = home.path().join("daemon-starts");
    let spec = server_spec(json!({"MCP_START_MARKER": starts.to_str().unwrap()}));
    let socket = persistent::socket_path_in(home.path(), "files", &spec).expect("socket");
    fs::write(&socket, "stale").expect("stale socket file");
    let launch = daemon_launch(home.path(), "files", &spec, Some(&daemons));

    let first = PersistentClient::connect_with(
        home.path(),
        launch.clone(),
        "files",
        &spec,
        Duration::from_secs(30),
    )
    .expect("spawn through the stale socket");
    assert_eq!(
        text_of(&first.call("inc", &Map::new()).expect("call")),
        "n=1"
    );
    drop(first);

    let second = PersistentClient::connect_with(
        home.path(),
        launch,
        "files",
        &spec,
        Duration::from_secs(30),
    )
    .expect("reuse");
    assert_eq!(
        text_of(&second.call("inc", &Map::new()).expect("call")),
        "n=2"
    );
    drop(second);

    assert_eq!(fs::read_to_string(&daemons).unwrap().lines().count(), 1);
    assert_eq!(fs::read_to_string(&starts).unwrap().lines().count(), 1);
    assert_eq!(
        fs::metadata(&socket).expect("socket").permissions().mode() & 0o777,
        0o600
    );
    stop_daemons(&daemons, &socket);
    assert!(wait_until(Duration::from_secs(2), || !socket.exists()));
}

#[test]
fn concurrent_clients_start_one_daemon() {
    let home = tempfile::tempdir().expect("home");
    let starts = home.path().join("server-starts");
    let daemons = home.path().join("daemon-starts");
    let spec = server_spec(json!({"MCP_START_MARKER": starts.to_str().unwrap()}));
    let socket = persistent::socket_path_in(home.path(), "files", &spec).expect("socket");
    let launch = daemon_launch(home.path(), "files", &spec, Some(&daemons));
    let barrier = Arc::new(Barrier::new(2));

    let mut workers = Vec::new();
    for _ in 0..2 {
        let home = home.path().to_owned();
        let spec = spec.clone();
        let launch = launch.clone();
        let barrier = Arc::clone(&barrier);
        workers.push(thread::spawn(move || {
            barrier.wait();
            let client = PersistentClient::connect_with(
                &home,
                launch,
                "files",
                &spec,
                Duration::from_secs(30),
            )
            .expect("connect");
            text_of(&client.call("inc", &Map::new()).expect("call"))
        }));
    }
    let mut counts: Vec<String> = workers
        .into_iter()
        .map(|worker| worker.join().expect("worker"))
        .collect();
    counts.sort();
    assert_eq!(counts, ["n=1", "n=2"]);
    assert_eq!(fs::read_to_string(&daemons).unwrap().lines().count(), 1);
    assert_eq!(fs::read_to_string(&starts).unwrap().lines().count(), 1);
    stop_daemons(&daemons, &socket);
    assert!(wait_until(Duration::from_secs(2), || !socket.exists()));
}

#[test]
fn a_daemon_that_cannot_handshake_reports_that_it_did_not_start() {
    let home = tempfile::tempdir().expect("home");
    let spec = map(json!({
        "command": fixture_server(),
        "args": ["die"],
    }));
    let socket = persistent::socket_path_in(home.path(), "broken", &spec).expect("socket");
    let launch = daemon_launch(home.path(), "broken", &spec, None);
    let started = Instant::now();
    let error = PersistentClient::connect_with(
        home.path(),
        launch,
        "broken",
        &spec,
        Duration::from_millis(700),
    )
    .err()
    .expect("connect fails");
    assert!(
        error.to_string().contains("did not start in time"),
        "{error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "startup waited too long"
    );
    assert!(wait_until(Duration::from_secs(2), || !socket.exists()));
}

#[test]
fn a_launch_command_that_cannot_start_is_reported() {
    let home = tempfile::tempdir().expect("home");
    let spec = server_spec(json!({}));
    let socket = persistent::socket_path_in(home.path(), "counter", &spec).expect("socket");
    let error = PersistentClient::connect_with(
        home.path(),
        invalid_launch(),
        "counter",
        &spec,
        Duration::from_secs(5),
    )
    .err()
    .expect("connect fails");
    assert!(
        error
            .to_string()
            .contains("could not start the persistent MCP daemon"),
        "{error}"
    );
    assert!(!socket.exists());
}
