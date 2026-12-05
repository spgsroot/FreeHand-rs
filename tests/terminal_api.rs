//! Offline checks for the native integrated-terminal routes: a real PTY running `/bin/sh` in a
//! temporary saved-session folder, one loopback server under the shared guard, and no model API.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freehand::web::{self, Hub, terminal_api};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(5);

struct Served {
    #[allow(dead_code)]
    profile: tempfile::TempDir,
    session_cwd: tempfile::TempDir,
    #[allow(dead_code)]
    server_cwd: tempfile::TempDir,
    port: u16,
    token: String,
    hub: Arc<Hub>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Served {
    fn new() -> Self {
        let profile = tempfile::tempdir().unwrap();
        let session_cwd = tempfile::Builder::new()
            .prefix("saved-terminal-cwd-")
            .tempdir()
            .unwrap();
        let server_cwd = tempfile::Builder::new()
            .prefix("server-start-cwd-")
            .tempdir()
            .unwrap();
        add_session(profile.path(), "session-a", session_cwd.path());
        add_session(profile.path(), "session-b", server_cwd.path());
        let server = web::make_server(server_cwd.path(), 0).unwrap();
        let port = server.port();
        let token = server.hub().token().to_owned();
        let hub = server.hub().clone();
        let routes = terminal_api::router_at(profile.path().to_path_buf(), "/bin/sh");
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime
                .block_on(server.serve_with_shutdown(routes, async move {
                    let _ = stopped.await;
                }))
                .unwrap();
        });
        let served = Served {
            profile,
            session_cwd,
            server_cwd,
            port,
            token,
            hub,
            stop: Some(stop),
            thread: Some(thread),
        };
        served.wait_until_listening();
        served
    }

    fn wait_until_listening(&self) {
        let address: SocketAddr = format!("127.0.0.1:{}", self.port).parse().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if TcpStream::connect_timeout(&address, Duration::from_millis(50)).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the test server did not start listening");
    }

    fn get(&self, path: &str) -> Answer {
        self.request("GET", path, None, Some(&self.token))
    }

    fn post(&self, path: &str, body: &Value) -> Answer {
        self.request("POST", path, Some(&body.to_string()), Some(&self.token))
    }

    fn request(&self, method: &str, path: &str, body: Option<&str>, token: Option<&str>) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let auth = token
            .map(|token| format!("Authorization: Bearer {token}\r\n"))
            .unwrap_or_default();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{auth}Connection: close\r\n",
            self.port
        )
        .unwrap();
        match body {
            Some(body) => write!(
                stream,
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap(),
            None => stream.write_all(b"\r\n").unwrap(),
        }
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        parse(&raw)
    }

    fn terminal(&self, session: &str, id: &str, after: usize) -> Value {
        let answer = self.get(&format!(
            "/api/workbench/terminals?session={session}&id={id}&after={after}"
        ));
        assert_eq!(answer.status, 200, "{}", answer.text());
        let items = answer.json()["items"].as_array().unwrap().to_vec();
        assert_eq!(items.len(), 1, "{items:?}");
        items[0].clone()
    }

    fn wait_output(&self, session: &str, id: &str, needle: &str) -> Value {
        let end = Instant::now() + WAIT;
        loop {
            let snapshot = self.terminal(session, id, 0);
            if snapshot["output"]
                .as_str()
                .unwrap_or_default()
                .contains(needle)
            {
                return snapshot;
            }
            assert!(Instant::now() < end, "expected {needle:?} in {snapshot}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn start(&self, session: &str, extra: Value) -> Value {
        let mut body = json!({"session": session, "action": "start"});
        if let Value::Object(extra) = extra {
            for (key, value) in extra {
                body[key] = value;
            }
        }
        let answer = self.post("/api/workbench/terminal", &body);
        assert_eq!(answer.status, 200, "{}", answer.text());
        answer.json()
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Answer {
    status: u16,
    body: Vec<u8>,
}

impl Answer {
    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

fn parse(raw: &[u8]) -> Answer {
    let end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response headers")
        + 4;
    let status = String::from_utf8_lossy(&raw[..end])
        .split("\r\n")
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    Answer {
        status,
        body: raw[end..].to_vec(),
    }
}

fn add_session(home: &Path, id: &str, cwd: &Path) {
    let directory = home.join("sessions").join(id);
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("session.json"),
        json!({
            "id": id,
            "cwd": cwd.to_string_lossy(),
            "project": null,
            "interactive": true,
            "title": id,
        })
        .to_string(),
    )
    .unwrap();
}

#[test]
fn a_saved_session_owns_a_real_terminal_over_the_legacy_wire() {
    let served = Served::new();
    let saved = fs::canonicalize(served.session_cwd.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let empty = served
        .get("/api/workbench/terminals?session=session-a")
        .json();
    assert_eq!(empty, json!({"items": []}));

    let started = served.start("session-a", json!({}));
    let id = started["id"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), 32);
    assert!(id.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(started["owner"], "session-a");
    assert_eq!(started["cwd"], saved.as_str());
    assert_eq!(started["name"], "");
    assert_eq!(started["exit"], Value::Null);
    assert_eq!(started["reset"], false);
    assert!(started["started"].is_number());

    // Keep the output markers out of the command text that the PTY echoes before running it.
    let answer = served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "input", "id": id, "text": "printf 'wire-%s\\n' ready\r"}),
    );
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(answer.json(), json!({"ok": true}));

    let seen = served.wait_output("session-a", &id, "wire-ready");
    let cursor = seen["cursor"].as_u64().unwrap();
    assert!(cursor > 0);

    let answer = served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "input", "id": id, "text": "printf 'second-%s\\n' tail\r"}),
    );
    assert_eq!(answer.status, 200);
    let end = Instant::now() + WAIT;
    let tail = loop {
        let tail = served.terminal("session-a", &id, cursor as usize);
        if tail["output"].as_str().unwrap().contains("second-tail") {
            break tail;
        }
        assert!(Instant::now() < end, "no tail: {tail}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!tail["output"].as_str().unwrap().contains("wire-ready"));
    assert_eq!(tail["reset"], false);
    assert!(tail["cursor"].as_u64().unwrap() > cursor);

    let answer = served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "close", "id": id}),
    );
    assert_eq!(answer.status, 200);
    assert_eq!(answer.json(), json!({"ok": true}));
    let after = served
        .get("/api/workbench/terminals?session=session-a")
        .json();
    assert_eq!(after, json!({"items": []}));
}

#[test]
fn the_terminal_runs_in_the_saved_sessions_folder() {
    let served = Served::new();
    let started = served.start(
        "session-a",
        json!({"name": "Named terminal", "command": "printf 'scripted-output\\n'"}),
    );
    let id = started["id"].as_str().unwrap().to_owned();
    assert_eq!(started["name"], "Named terminal");
    assert_eq!(
        started["cwd"],
        fs::canonicalize(served.session_cwd.path())
            .unwrap()
            .to_string_lossy()
            .as_ref()
    );

    let seen = served.wait_output("session-a", &id, "scripted-output");
    assert!(
        !seen["output"]
            .as_str()
            .unwrap()
            .contains("server-start-cwd-")
    );

    served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "input", "id": id, "text": "pwd\r"}),
    );
    let seen = served.wait_output("session-a", &id, "saved-terminal-cwd-");
    assert!(
        !seen["output"]
            .as_str()
            .unwrap()
            .contains("server-start-cwd-")
    );

    let answer = served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "resize", "id": id, "rows": 0, "cols": 1}),
    );
    assert_eq!(answer.status, 200);
    served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "input", "id": id, "text": "stty size\r"}),
    );
    served.wait_output("session-a", &id, "2 10");

    let huge = "x".repeat(65_537);
    let answer = served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "input", "id": id, "text": huge}),
    );
    assert_eq!(answer.status, 400);
    assert_eq!(
        answer.json()["error"],
        "Terminal input is limited to 64 KB."
    );

    served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "close", "id": id}),
    );
}

#[test]
fn another_session_neither_sees_nor_drives_a_terminal() {
    let served = Served::new();
    let started = served.start("session-a", json!({}));
    let id = started["id"].as_str().unwrap().to_owned();

    let other = served
        .get("/api/workbench/terminals?session=session-b")
        .json();
    assert_eq!(other, json!({"items": []}));

    let answer = served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-b", "action": "input", "id": id, "text": "x"}),
    );
    assert_eq!(answer.status, 404);
    assert_eq!(answer.json()["error"], "No such terminal in this session.");
    assert_eq!(answer.json()["code"], "workbench");

    let answer = served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-b", "action": "close", "id": id}),
    );
    assert_eq!(answer.status, 404);
    let still = served.terminal("session-a", &id, 0);
    assert_eq!(still["owner"], "session-a");

    served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "close", "id": id}),
    );
}

#[test]
fn the_guard_and_the_legacy_refusals_cover_the_terminal_routes() {
    let served = Served::new();

    let refused = served.request("POST", "/api/workbench/terminal", None, None);
    assert_eq!(refused.status, 403);
    let refused = served.request(
        "GET",
        "/api/workbench/terminals?session=session-a",
        None,
        None,
    );
    assert_eq!(refused.status, 403);

    let missing = served
        .post("/api/workbench/terminal", &json!({"action": "start"}))
        .json();
    assert_eq!(missing["error"], "Open or create a conversation first.");

    let unknown = served
        .get("/api/workbench/terminals?session=nothing-here")
        .json();
    assert_eq!(unknown["error"], "No such session.");
    assert_eq!(unknown["code"], "workbench");

    let answer = served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "nope", "id": "x"}),
    );
    assert_eq!(answer.status, 404);
    assert_eq!(answer.json()["error"], "No such terminal in this session.");

    let started = served.start("session-a", json!({}));
    let id = started["id"].as_str().unwrap().to_owned();
    let answer = served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "nope", "id": id}),
    );
    assert_eq!(answer.status, 400);
    assert_eq!(answer.json()["error"], "Unknown terminal operation.");
    assert_eq!(answer.json()["code"], "workbench");

    let answer = served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "input", "id": id}),
    );
    assert_eq!(answer.status, 400);
    assert_eq!(answer.json()["error"], "Terminal input must be text.");

    served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "close", "id": id}),
    );
}

#[test]
fn a_running_terminal_counts_for_ping_and_idle_but_not_an_agent_turn() {
    let served = Served::new();
    assert!(!served.hub.busy());
    assert_eq!(served.get("/api/ping").json()["busy"], false);

    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let callback = stopped.clone();
    served.hub.set_on_shutdown(Some(Arc::new(move || {
        callback.store(true, std::sync::atomic::Ordering::Relaxed);
    })));
    let started = served.start("session-a", json!({}));
    let id = started["id"].as_str().unwrap().to_owned();
    assert!(!served.hub.busy(), "a terminal is not an agent turn");
    assert!(served.hub.terminals_running());
    assert_eq!(served.hub.idle_for(), 0.0);
    assert_eq!(served.get("/api/ping").json()["busy"], true);
    let shutdown = served.post("/api/shutdown", &json!({}));
    assert_eq!(shutdown.status, 409);
    assert!(!stopped.load(std::sync::atomic::Ordering::Relaxed));

    served.post(
        "/api/workbench/terminal",
        &json!({"session": "session-a", "action": "close", "id": id}),
    );
    assert!(!served.hub.terminals_running());
    assert!(!served.hub.busy());
    assert_eq!(served.get("/api/ping").json()["busy"], false);
}
