//! Offline checks for the native web discovery routes over a real loopback server: slash commands,
//! session search, @-mention files, MCP listing/updating and model picker discovery. Every server
//! is local; no real profile, credential, model or provider is touched.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freehand::web::{self, discovery};
use serde_json::{Value, json};

#[path = "fixtures/mcp_fixture.rs"]
mod mcp_fixture;

struct Served {
    profile: tempfile::TempDir,
    cwd: tempfile::TempDir,
    port: u16,
    token: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Served {
    fn new() -> Self {
        let profile = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let server = web::make_server(cwd.path(), 0).unwrap();
        let port = server.port();
        let token = server.hub().token().to_owned();
        let routes = discovery::router_at(profile.path().to_path_buf());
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
        let served = Self {
            profile,
            cwd,
            port,
            token,
            stop: Some(stop),
            thread: Some(thread),
        };
        served.wait_until_listening();
        served
    }

    fn home(&self) -> &Path {
        self.profile.path()
    }

    fn project(&self) -> PathBuf {
        fs::canonicalize(self.cwd.path()).unwrap()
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
        self.request("GET", path, None)
    }

    fn post(&self, path: &str, body: Value) -> Answer {
        self.request("POST", path, Some(&body.to_string()))
    }

    fn request(&self, method: &str, path: &str, body: Option<&str>) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n",
            self.port, self.token
        )
        .unwrap();
        write!(stream, "Connection: close\r\n").unwrap();
        if let Some(body) = body {
            write!(
                stream,
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        } else {
            stream.write_all(b"\r\n").unwrap();
        }
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        parse(&raw)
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
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

fn parse(raw: &[u8]) -> Answer {
    let end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response headers")
        + 4;
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n");
    let status = lines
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

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("{value}\n")).unwrap();
}

fn quote(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn add_session(
    home: &Path,
    id: &str,
    cwd: &Path,
    project: Option<&Path>,
    title: &str,
    archived: bool,
) -> PathBuf {
    let dir = home.join("sessions").join(id);
    fs::create_dir_all(&dir).unwrap();
    let project = match project {
        Some(project) => Value::String(project.to_string_lossy().into_owned()),
        None => Value::Null,
    };
    write_json(
        &dir.join("session.json"),
        &json!({
            "id": id,
            "cwd": cwd.to_string_lossy(),
            "project": project,
            "interactive": true,
            "title": title,
            "archived": archived,
        }),
    );
    write_json(&dir.join("messages.json"), &json!([{"time": 100.0}]));
    dir
}

fn journal(dir: &Path, events: &[Value]) {
    let body: Vec<String> = events.iter().map(Value::to_string).collect();
    fs::create_dir_all(dir.join("log")).unwrap();
    fs::write(
        dir.join("log").join("journal.jsonl"),
        body.join("\n") + "\n",
    )
    .unwrap();
}

#[test]
fn commands_keep_page_names_out_and_project_files_need_trust() {
    let served = Served::new();
    let home = served.home();
    let project = served.project();
    fs::create_dir_all(home.join("commands")).unwrap();
    fs::write(
        home.join("commands").join("hello.md"),
        "---\ndescription: say hello\n---\nSay hello.\n",
    )
    .unwrap();
    fs::write(home.join("commands").join("model.md"), "not this one\n").unwrap();
    let skill = home.join("skills").join("personal").join("SKILL.md");
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    fs::write(
        &skill,
        "---\nname: personal\ndescription: A personal skill\n---\nBody\n",
    )
    .unwrap();
    fs::create_dir_all(project.join(".freehand/commands")).unwrap();
    fs::write(
        project.join(".freehand/commands/projectonly.md"),
        "A project command.\n",
    )
    .unwrap();
    let project_skill = project.join(".agents/skills/projectskill/SKILL.md");
    fs::create_dir_all(project_skill.parent().unwrap()).unwrap();
    fs::write(
        &project_skill,
        "---\nname: projectskill\ndescription: A project skill\n---\n",
    )
    .unwrap();

    let untrusted = served.get("/api/commands");
    assert_eq!(untrusted.status, 200);
    let names: Vec<String> = untrusted.json()["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&"hello".to_owned()));
    assert!(names.contains(&"init".to_owned()));
    assert!(names.contains(&"review".to_owned()));
    assert!(names.contains(&"personal".to_owned()));
    assert!(!names.contains(&"projectonly".to_owned()));
    assert!(!names.contains(&"projectskill".to_owned()));
    assert!(!names.contains(&"model".to_owned()));
    assert!(
        untrusted.json()["commands"]
            .as_array()
            .unwrap()
            .iter()
            .all(|command| command.as_object().unwrap().len() == 3)
    );

    write_json(
        &home.join("config.json"),
        &json!({"projects": {project.to_string_lossy(): "trusted"}}),
    );
    let trusted = served.get("/api/commands");
    let names: Vec<String> = trusted.json()["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&"projectonly".to_owned()));
    assert!(names.contains(&"projectskill".to_owned()));

    let personal = served.get("/api/commands?no_project=1");
    let names: Vec<String> = personal.json()["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&"personal".to_owned()));
    assert!(!names.contains(&"projectonly".to_owned()));

    let session = add_session(home, "session-1", &project, Some(&project), "One", false);
    write_json(
        &session.join("config.json"),
        &json!({"project_instructions": false}),
    );
    let session_commands = served.get("/api/commands?session=session-1");
    let names: Vec<String> = session_commands.json()["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&"personal".to_owned()));
    assert!(!names.contains(&"projectonly".to_owned()));
    assert_eq!(served.get("/api/commands?session=missing").status, 404);
}

#[test]
fn search_finds_titles_projects_and_transcript_lines_but_not_tool_output() {
    let served = Served::new();
    let home = served.home();
    let project = served.project();
    let named = project.join("proj-cart");
    fs::create_dir_all(&named).unwrap();
    let titled = add_session(home, "titled", &project, Some(&project), "Cart fix", false);
    journal(
        &titled,
        &[json!({"kind": "assistant", "text": "The cart is fixed."})],
    );
    let talked = add_session(home, "talked", &project, Some(&project), "Other", true);
    journal(
        &talked,
        &[json!({"kind": "user", "text": "Please fix the cart endpoint"})],
    );
    let tool_only = add_session(home, "tool", &project, Some(&project), "Nothing", false);
    journal(
        &tool_only,
        &[json!({"kind": "tool_call", "tool": "bash", "args": "{\"command\": \"cart\"}"})],
    );
    add_session(
        home,
        "projected",
        &named,
        Some(named.as_path()),
        "Elsewhere",
        false,
    );

    let hits = served.get("/api/search?q=cart");
    assert_eq!(hits.status, 200);
    let found = hits.json();
    let ids: Vec<&str> = found["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"titled"));
    assert!(ids.contains(&"talked"));
    assert!(!ids.contains(&"tool"));
    let talked_hit = found["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|hit| hit["id"] == "talked")
        .unwrap();
    assert!(talked_hit["line"].as_str().unwrap().contains("cart"));
    assert_eq!(talked_hit["archived"], true);

    let projects = served.get("/api/search?q=proj-cart").json();
    assert!(
        projects["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|project| project["name"] == "proj-cart")
    );
    assert_eq!(served.get("/api/search?q=").json()["hits"], json!([]));
}

#[test]
fn files_are_found_for_an_mention_and_no_project_has_none() {
    let served = Served::new();
    let project = served.project();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("cartoon.txt"), "").unwrap();
    fs::write(project.join("other.md"), "").unwrap();
    fs::write(project.join("src").join("cart.py"), "").unwrap();
    let found = served.get(&format!(
        "/api/files?cwd={}&q=cart",
        quote(&project.to_string_lossy())
    ));
    assert_eq!(found.status, 200);
    assert_eq!(found.json()["files"], json!(["cartoon.txt", "src/cart.py"]));
    assert_eq!(
        served.get("/api/files?no_project=1&q=cart").json()["files"],
        json!([])
    );
    let missing = served.get(&format!(
        "/api/files?cwd={}",
        quote("/nonexistent/discovery")
    ));
    assert_eq!(missing.status, 400);
    assert!(
        missing.json()["error"]
            .as_str()
            .unwrap()
            .ends_with("does not exist.")
    );
}

#[test]
fn mcp_servers_are_updated_listed_and_asked_from_the_page() {
    let served = Served::new();
    let home = served.home();
    let fixture = mcp_fixture::server().to_string_lossy().into_owned();
    write_json(
        &home.join("config.json"),
        &json!({
            "theme": "dark",
            "mcp_servers": {"keep": {"command": "keep", "custom": {"nested": true}}}
        }),
    );
    let added = served.post(
        "/api/mcp",
        json!({
            "name": "files",
            "argv": [fixture.clone(), "normal"],
            "pairs": {"FAKE_TOKEN": "${MY_SECRET}"},
        }),
    );
    assert_eq!(added.status, 200, "{}", added.text());
    assert!(
        added.json()["mcp"]
            .as_array()
            .unwrap()
            .iter()
            .any(|server| server["name"] == "files" && server["kind"] == "command")
    );
    let saved = read_json(&home.join("config.json"));
    assert_eq!(
        saved["mcp_servers"]["files"],
        json!({
            "command": fixture,
            "args": ["normal"],
            "env": {"FAKE_TOKEN": "${MY_SECRET}"}
        })
    );
    assert_eq!(
        saved["mcp_servers"]["keep"],
        json!({"command": "keep", "custom": {"nested": true}})
    );
    assert_eq!(saved["theme"], "dark");

    let tools = served.get("/api/mcp/files/tools");
    assert_eq!(tools.status, 200, "{}", tools.text());
    let document = tools.json();
    let names: Vec<&str> = document["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["echo", "fail", "names"]);
    assert_eq!(served.get("/api/mcp/nothing/tools").status, 404);

    let docs = served.post(
        "/api/mcp",
        json!({
            "name": "docs",
            "url": "https://mcp.example/mcp",
            "pairs_line": "Authorization=\"Bearer ${DOCS_TOKEN}\"",
        }),
    );
    assert_eq!(docs.status, 200, "{}", docs.text());
    assert_eq!(
        read_json(&home.join("config.json"))["mcp_servers"]["docs"],
        json!({"url": "https://mcp.example/mcp",
               "headers": {"Authorization": "Bearer ${DOCS_TOKEN}"}})
    );
    let removed = served.post("/api/mcp", json!({"name": "files", "remove": true}));
    assert_eq!(removed.status, 200);
    assert!(
        !removed.json()["mcp"]
            .as_array()
            .unwrap()
            .iter()
            .any(|server| server["name"] == "files")
    );

    assert_eq!(
        served
            .post("/api/mcp", json!({"name": "bad name", "argv": ["x"]}))
            .status,
        400
    );
    assert_eq!(
        served.post("/api/mcp", json!({"name": "empty"})).status,
        400
    );
    let quoted = served.post(
        "/api/mcp",
        json!({
            "name": "space",
            "command_line": "\"/path with spaces/server\" \"one two\" \"\"",
            "pairs_line": "HOME=\"a b\" ARG=\"a=b\"",
        }),
    );
    assert_eq!(quoted.status, 200, "{}", quoted.text());
    assert_eq!(
        read_json(&home.join("config.json"))["mcp_servers"]["space"],
        json!({
            "command": "/path with spaces/server",
            "args": ["one two", ""],
            "env": {"HOME": "a b", "ARG": "a=b"}
        })
    );
    assert_eq!(
        served
            .post(
                "/api/mcp",
                json!({"name": "bad", "command_line": "\"unterminated"})
            )
            .status,
        400
    );
}

#[test]
fn models_share_the_native_discovery_and_safe_errors() {
    let served = Served::new();
    let home = served.home();
    let model_server = ModelFixture::start(200);
    let base = format!("{}/v1", model_server.url());
    write_json(
        &home.join("config.json"),
        &json!({
            "provider": "openai-chat",
            "api_base": base,
            "api_key_env": "FREEHAND_DISCOVERY_TEST_KEY",
            "auth": "api_key",
            "model": "fixture-model",
        }),
    );
    write_json(
        &home.join("auth.json"),
        &json!({"api_keys": {"FREEHAND_DISCOVERY_TEST_KEY": "sk-fixture-only"}}),
    );
    let session = add_session(
        home,
        "session-models",
        &served.project(),
        None,
        "Models",
        false,
    );
    write_json(
        &session.join("config.json"),
        &json!({
            "provider": "openai-chat",
            "api_base": base,
            "api_key_env": "FREEHAND_DISCOVERY_TEST_KEY",
            "auth": "api_key",
            "model": "fixture-model",
        }),
    );
    let before = fs::read(home.join("config.json")).unwrap();
    let models = served.get("/api/models");
    assert_eq!(models.status, 200, "{}", models.text());
    let document = models.json();
    assert_eq!(document["models"], json!(["fake-a", "fake-b"]));
    assert_eq!(document["current"], "fixture-model");
    assert_eq!(document["models_scope"].as_str().unwrap().len(), 64);
    let session_models = served.get("/api/sessions/session-models/models");
    assert_eq!(session_models.status, 200, "{}", session_models.text());
    assert_eq!(session_models.json(), document);
    assert_eq!(fs::read(home.join("config.json")).unwrap(), before);
    assert_eq!(served.get("/api/sessions/missing/models").status, 404);

    model_server.set_status(401);
    let private = "fixture-private-response";
    for route in ["/api/models", "/api/sessions/session-models/models"] {
        let refused = served.get(route);
        assert_eq!(refused.status, 502);
        let body = refused.json();
        assert_eq!(body["code"], "discovery_unauthorized");
        assert_eq!(
            body["error"],
            "Authentication failed (HTTP 401). Check the API key or sign in again."
        );
        assert!(!refused.text().contains(private));
    }
}

/// A local model-list endpoint: the native discovery request over real HTTP, no external service.
struct ModelFixture {
    url: String,
    status: Arc<AtomicU16>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ModelFixture {
    fn start(status: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture");
        listener.set_nonblocking(true).expect("nonblocking fixture");
        let url = format!("http://{}", listener.local_addr().expect("fixture address"));
        let status = Arc::new(AtomicU16::new(status));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let status = Arc::clone(&status);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => answer(&mut stream, status.load(Ordering::Relaxed)),
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            url,
            status,
            stop,
            thread: Some(thread),
        }
    }

    fn url(&self) -> &str {
        &self.url
    }

    fn set_status(&self, status: u16) {
        self.status.store(status, Ordering::Relaxed);
    }
}

impl Drop for ModelFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn answer(stream: &mut TcpStream, status: u16) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut byte = [0_u8; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        if stream.read_exact(&mut byte).is_err() {
            return;
        }
        raw.push(byte[0]);
        if raw.len() > 64 * 1024 {
            return;
        }
    }
    let body = if status == 200 {
        json!({"data": [{"id": "fake-a"}, {"id": "fake-b"}]}).to_string()
    } else {
        "fixture-private-response".to_owned()
    };
    let reason = if status == 200 { "OK" } else { "Unauthorized" };
    let reply = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes());
    let _ = stream.shutdown(std::net::Shutdown::Both);
}
