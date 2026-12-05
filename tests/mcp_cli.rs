//! Offline checks for the native `freehand mcp` commands, spawned as the real binary against a
//! temporary profile: configuration mutations, listing, tool schemas and JSON, calls over stdio
//! and stdin, exact exit codes, result rendering, and the scoped URL/persistent/fresh selection.
//!
//! Only the scripted fixture and a listener on 127.0.0.1 are used; the caller's profile and real
//! servers are never read.

use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use freehand::mcp::cli::result_text;
use serde_json::{Map, Value, json};

#[path = "fixtures/mcp_fixture.rs"]
mod mcp_fixture;

fn mcp_server() -> String {
    mcp_fixture::server()
        .to_str()
        .expect("fixture path")
        .to_owned()
}

fn run(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env("FREEHAND_HOME", home)
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run freehand")
}

fn run_stdin(home: &Path, cwd: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env("FREEHAND_HOME", home)
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn freehand");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait for freehand")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn config(home: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(home.join("config.json")).expect("config"))
        .expect("json")
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

fn add_files(home: &Path, cwd: &Path) {
    let path = mcp_server();
    let added = run(home, cwd, &["mcp", "add", "files", "--", &path, "cli"]);
    assert_eq!(added.status.code(), Some(0), "{}", stderr(&added));
}

#[test]
fn servers_are_added_listed_and_removed_with_unknown_fields_kept() {
    let home = tempfile::tempdir().expect("home");
    let cwd = tempfile::tempdir().expect("cwd");
    fs::create_dir_all(home.path()).expect("home");
    let path = mcp_server();
    fs::write(
        home.path().join("config.json"),
        serde_json::to_string(&json!({
            "theme": "dark",
            "other": [1, 2],
            "mcp_servers": {
                "keep": {"command": "keep", "custom": {"nested": true}},
                "broken": {"env": {"A": "1"}}
            }
        }))
        .expect("config json"),
    )
    .expect("seed config");

    let added = run(
        home.path(),
        cwd.path(),
        &[
            "mcp",
            "add",
            "files",
            "--env",
            "FAKE_TOKEN=${MY_SECRET}",
            "--",
            &path,
            "cli",
        ],
    );
    assert_eq!(added.status.code(), Some(0), "{}", stderr(&added));
    assert_eq!(
        stdout(&added),
        format!(
            "Added files: {path} cli\nNew sessions are told about it; \
             `freehand mcp tools files` checks that it answers.\n"
        )
    );
    let saved = config(home.path());
    assert_eq!(
        saved["mcp_servers"]["files"],
        json!({"command": path, "args": ["cli"], "env": {"FAKE_TOKEN": "${MY_SECRET}"}})
    );
    assert_eq!(
        saved["mcp_servers"]["keep"],
        json!({"command": "keep", "custom": {"nested": true}})
    );
    assert_eq!(saved["mcp_servers"]["broken"], json!({"env": {"A": "1"}}));
    assert_eq!(saved["theme"], "dark");
    assert_eq!(saved["other"], json!([1, 2]));

    let listed = run(home.path(), cwd.path(), &["mcp"]);
    assert_eq!(listed.status.code(), Some(0));
    let text = stdout(&listed);
    assert!(text.contains(&format!("files  {path} cli\n")), "{text}");
    assert!(text.contains("keep  keep\n"), "{text}");
    assert!(!text.contains("broken"), "{text}");
    let explicit = run(home.path(), cwd.path(), &["mcp", "list"]);
    assert_eq!(stdout(&explicit), text);

    let both = run(
        home.path(),
        cwd.path(),
        &["mcp", "add", "both", "--url", "http://x", "--", "cmd"],
    );
    assert_eq!(both.status.code(), Some(2));
    assert_eq!(
        stderr(&both),
        "Give either --url URL or, after `--`, the command that starts the server.\n"
    );
    let bad_name = run(
        home.path(),
        cwd.path(),
        &["mcp", "add", "bad name", "--url", "http://x"],
    );
    assert_eq!(bad_name.status.code(), Some(2));
    assert_eq!(
        stderr(&bad_name),
        "A server's name is letters, digits, `_`, `.` and `-`.\n"
    );
    let bad_pair = run(
        home.path(),
        cwd.path(),
        &["mcp", "add", "bad", "--env", "NOEQUALS", "--", "cmd"],
    );
    assert_eq!(bad_pair.status.code(), Some(2));
    assert_eq!(stderr(&bad_pair), "'NOEQUALS' is not NAME=VALUE.\n");
    let missing = run(home.path(), cwd.path(), &["mcp", "add", "nothing"]);
    assert_eq!(missing.status.code(), Some(2));
    assert_eq!(
        stderr(&missing),
        "Give either --url URL or, after `--`, the command that starts the server.\n"
    );

    let removed = run(home.path(), cwd.path(), &["mcp", "remove", "files"]);
    assert_eq!(removed.status.code(), Some(0));
    assert_eq!(stdout(&removed), "Removed files.\n");
    let saved = config(home.path());
    assert!(saved["mcp_servers"].get("files").is_none());
    assert_eq!(
        saved["mcp_servers"]["keep"],
        json!({"command": "keep", "custom": {"nested": true}})
    );
    assert_eq!(saved["theme"], "dark");

    let again = run(home.path(), cwd.path(), &["mcp", "remove", "files"]);
    assert_eq!(again.status.code(), Some(1));
    assert_eq!(stderr(&again), "No MCP server is called 'files'.\n");
    let unknown = run(home.path(), cwd.path(), &["mcp", "tools", "files"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert_eq!(
        stderr(&unknown),
        "No MCP server is called 'files'; there are: keep.\n"
    );
    let last = run(home.path(), cwd.path(), &["mcp", "remove", "keep"]);
    assert_eq!(last.status.code(), Some(0));
    assert_eq!(
        config(home.path())["mcp_servers"],
        json!({"broken": {"env": {"A": "1"}}})
    );
}

#[test]
fn tools_lists_pages_shows_a_schema_and_prints_json() {
    let home = tempfile::tempdir().expect("home");
    let cwd = tempfile::tempdir().expect("cwd");
    add_files(home.path(), cwd.path());

    let listed = run(home.path(), cwd.path(), &["mcp", "tools", "files"]);
    assert_eq!(listed.status.code(), Some(0), "{}", stderr(&listed));
    assert_eq!(
        stdout(&listed),
        "echo  Say it back.\npic  A chart.\nfail  Always fails.\nempty  \n"
    );

    let shown = run(home.path(), cwd.path(), &["mcp", "tools", "files", "echo"]);
    assert_eq!(shown.status.code(), Some(0), "{}", stderr(&shown));
    assert_eq!(
        stdout(&shown),
        "echo\nSay it back.\nSecond line.\n\nInput schema:\n\
         {\n \"type\": \"object\",\n \"properties\": {\n  \"text\": {\n   \"type\": \"string\"\n  }\n },\n \
         \"required\": [\n  \"text\"\n ]\n}\n"
    );

    let missing = run(home.path(), cwd.path(), &["mcp", "tools", "files", "nope"]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(
        stderr(&missing),
        "files has no tool 'nope'; it has: echo, pic, fail, empty.\n"
    );

    let json = run(
        home.path(),
        cwd.path(),
        &["mcp", "tools", "--json", "files"],
    );
    assert_eq!(json.status.code(), Some(0), "{}", stderr(&json));
    let printed = stdout(&json);
    assert!(
        printed.starts_with("[\n {\n  \"name\": \"echo\","),
        "{printed}"
    );
    assert!(printed.contains("\n  \"name\": \"empty\""), "{printed}");
    assert!(printed.ends_with("\n]\n"), "{printed}");
    let tools: Vec<Value> = serde_json::from_str(&printed).expect("tool json");
    assert_eq!(tools.len(), 4);
    assert_eq!(
        tools[0]["inputSchema"]["required"],
        json!(["text"]),
        "{printed}"
    );

    let unknown = run(home.path(), cwd.path(), &["mcp", "tools", "absent"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert_eq!(
        stderr(&unknown),
        "No MCP server is called 'absent'; there are: files.\n"
    );

    let gone = run(
        home.path(),
        cwd.path(),
        &[
            "mcp",
            "add",
            "gone",
            "--",
            "/nonexistent/freehand-mcp-server",
        ],
    );
    assert_eq!(gone.status.code(), Some(0));
    let failed = run(home.path(), cwd.path(), &["mcp", "tools", "gone"]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(
        stderr(&failed).starts_with("gone: could not start `/nonexistent/freehand-mcp-server`"),
        "{}",
        stderr(&failed)
    );
}

#[test]
fn calls_take_inline_or_stdin_json_and_report_tool_errors() {
    let home = tempfile::tempdir().expect("home");
    let cwd = tempfile::tempdir().expect("cwd");
    add_files(home.path(), cwd.path());

    let inline = run(
        home.path(),
        cwd.path(),
        &["mcp", "call", "files", "echo", "{\"text\": \"hi\"}"],
    );
    assert_eq!(inline.status.code(), Some(0), "{}", stderr(&inline));
    assert_eq!(stdout(&inline), "hi\n");

    let piped = run_stdin(
        home.path(),
        cwd.path(),
        &["mcp", "call", "files", "echo", "-"],
        "{\"text\": \"from stdin\"}\n",
    );
    assert_eq!(piped.status.code(), Some(0), "{}", stderr(&piped));
    assert_eq!(stdout(&piped), "from stdin\n");

    let empty = run_stdin(
        home.path(),
        cwd.path(),
        &["mcp", "call", "files", "show", "-"],
        "",
    );
    assert_eq!(empty.status.code(), Some(0), "{}", stderr(&empty));
    assert_eq!(stdout(&empty), "{}\n");

    let failed = run(home.path(), cwd.path(), &["mcp", "call", "files", "fail"]);
    assert_eq!(failed.status.code(), Some(1));
    assert_eq!(stdout(&failed), "it broke\n");

    let not_object = run(
        home.path(),
        cwd.path(),
        &["mcp", "call", "files", "echo", "[1]"],
    );
    assert_eq!(not_object.status.code(), Some(2));
    assert_eq!(
        stderr(&not_object),
        "The arguments must be a JSON object, e.g. '{\"path\": \"README.md\"}'.\n"
    );
    let bad_json = run(
        home.path(),
        cwd.path(),
        &["mcp", "call", "files", "echo", "{not json"],
    );
    assert_eq!(bad_json.status.code(), Some(2));
    assert!(
        stderr(&bad_json).starts_with("The arguments are not valid JSON ("),
        "{}",
        stderr(&bad_json)
    );
    let unknown = run(home.path(), cwd.path(), &["mcp", "call", "files", "nope"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert_eq!(stderr(&unknown), "files: Unknown tool: nope\n");

    let picture = run(home.path(), cwd.path(), &["mcp", "call", "files", "pic"]);
    assert_eq!(picture.status.code(), Some(0), "{}", stderr(&picture));
    let printed = stdout(&picture);
    let saved = printed
        .strip_prefix("a chart\n[image (image/png) saved to ")
        .and_then(|rest| rest.strip_suffix("]\n"))
        .expect("saved image line");
    let path = Path::new(saved);
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some("image-2.png")
    );
    assert!(fs::read(path).expect("image bytes").starts_with(b"\x89PNG"));
    assert_eq!(mode(path), 0o600);
    assert_eq!(mode(path.parent().expect("image dir")), 0o700);
    fs::remove_dir_all(path.parent().expect("image dir")).expect("remove image dir");

    let structured = run(
        home.path(),
        cwd.path(),
        &["mcp", "call", "files", "structured"],
    );
    assert_eq!(structured.status.code(), Some(0), "{}", stderr(&structured));
    assert_eq!(stdout(&structured), "{\n \"n\": 1\n}\n");
}

#[test]
fn a_server_that_dies_reports_its_status_and_a_redacted_tail() {
    let home = tempfile::tempdir().expect("home");
    let cwd = tempfile::tempdir().expect("cwd");
    let path = mcp_server();
    let added = run(
        home.path(),
        cwd.path(),
        &[
            "mcp",
            "add",
            "dies",
            "--env",
            "FAKE_TOKEN=top-secret-token",
            "--",
            &path,
            "die",
        ],
    );
    assert_eq!(added.status.code(), Some(0), "{}", stderr(&added));
    let failed = run(home.path(), cwd.path(), &["mcp", "tools", "dies"]);
    assert_eq!(failed.status.code(), Some(1));
    let text = stderr(&failed);
    assert!(
        text.starts_with("dies: the server stopped (exit status 3)"),
        "{text}"
    );
    assert!(text.contains("missing API key: [redacted]"), "{text}");
    assert!(!text.contains("top-secret-token"), "{text}");
}

#[test]
fn a_url_is_chosen_before_an_opted_in_persistent_server() {
    let home = tempfile::tempdir().expect("home");
    let cwd = tempfile::tempdir().expect("cwd");
    let server = HttpFixture::start();
    fs::write(
        home.path().join("config.json"),
        serde_json::to_string(&json!({
            "mcp_servers": {
                "docs": {"url": server.url(), "persistent": true, "command": "/nonexistent"}
            }
        }))
        .expect("config json"),
    )
    .expect("config");
    let listed = run(home.path(), cwd.path(), &["mcp", "tools", "docs"]);
    assert_eq!(listed.status.code(), Some(0), "{}", stderr(&listed));
    assert_eq!(stdout(&listed), "search  Search the docs.\n");
    assert!(!home.path().join("mcp").exists());
}

#[test]
fn persistent_servers_are_reached_through_the_hidden_serve_command() {
    let home = tempfile::tempdir().expect("home");
    let cwd = tempfile::tempdir().expect("cwd");
    let server = mcp_server();
    let marker = home.path().join("closed");
    let environment = format!("MCP_CLOSE_MARKER={}", marker.display());
    let added = run(
        home.path(),
        cwd.path(),
        &[
            "mcp",
            "add",
            "counter",
            "--persistent",
            "--env",
            &environment,
            "--",
            &server,
            "persistent",
        ],
    );
    assert_eq!(added.status.code(), Some(0), "{}", stderr(&added));
    let cleanup = PersistentCleanup {
        home: home.path().to_path_buf(),
    };

    let listed = run(home.path(), cwd.path(), &["mcp"]);
    assert_eq!(
        stdout(&listed),
        format!("counter  {server} persistent (persistent)\n")
    );
    let tools = run(home.path(), cwd.path(), &["mcp", "tools", "counter"]);
    assert_eq!(tools.status.code(), Some(0), "{}", stderr(&tools));
    assert_eq!(
        stdout(&tools),
        "inc  Increment and show the count.\nslow  Sleep, then answer.\nfail  Fail with an error.\n\
         echo  Say it back.\n"
    );
    let first = run(home.path(), cwd.path(), &["mcp", "call", "counter", "inc"]);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    assert_eq!(stdout(&first), "n=1\n");
    assert_eq!(sockets(home.path()).len(), 1);
    let second = run(home.path(), cwd.path(), &["mcp", "call", "counter", "inc"]);
    assert_eq!(second.status.code(), Some(0), "{}", stderr(&second));
    assert_eq!(stdout(&second), "n=2\n");

    cleanup.stop();
    assert!(
        wait_until(Duration::from_secs(10), || sockets(home.path()).is_empty()),
        "socket was not removed"
    );
    assert!(
        wait_until(Duration::from_secs(10), || {
            fs::read_to_string(&marker).is_ok_and(|text| text.contains("closed"))
        }),
        "server was not closed"
    );
}

#[test]
fn results_save_private_attachments_with_safe_names_and_render_python_json() {
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kg\
               AAAABJRU5ErkJggg==";
    let directory = tempfile::tempdir().expect("attachments");

    let result = map(json!({"content": [
        {"type": "text", "text": "a chart"},
        {"type": "image", "data": png, "mimeType": "image/png"}
    ]}));
    let text = result_text(&result, Some(directory.path()));
    let path = directory.path().join("image-2.png");
    assert_eq!(
        text,
        format!("a chart\n[image (image/png) saved to {}]", path.display())
    );
    assert!(
        fs::read(&path)
            .expect("image bytes")
            .starts_with(b"\x89PNG")
    );
    assert_eq!(mode(&path), 0o600);

    let unsafe_mime = map(json!({"content": [
        {"type": "image", "data": png, "mimeType": "image/../../escape; x=y"}
    ]}));
    let text = result_text(&unsafe_mime, Some(directory.path()));
    let path = directory.path().join("image-1.bin");
    assert_eq!(
        text,
        format!(
            "[image (image/../../escape; x=y) saved to {}]",
            path.display()
        )
    );
    assert!(path.is_file());
    assert_eq!(path.parent(), Some(directory.path()));

    let other = map(json!({"content": [
        {"type": "resource", "resource": {"uri": "x", "text": "body"}},
        {"type": "resource", "resource": {"uri": "y"}},
        {"type": "resource_link", "uri": "z"},
        {"type": "custom", "n": 1}
    ]}));
    assert_eq!(
        result_text(&other, Some(directory.path())),
        "body\n[resource y]\n[resource z]\n{\"type\": \"custom\", \"n\": 1}"
    );

    let structured = map(json!({"content": [], "structuredContent": {"n": 1}}));
    assert_eq!(result_text(&structured, None), "{\n \"n\": 1\n}");

    let broken = map(json!({"content": [
        {"type": "image", "data": "!!!", "mimeType": "image/png"}
    ]}));
    let text = result_text(&broken, Some(directory.path()));
    assert!(
        text.starts_with("[image (image/png) could not be saved: "),
        "{text}"
    );
    assert!(!directory.path().join("image-1.png").exists());
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

fn sockets(home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(home.join("mcp")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("sock"))
        .collect()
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

/// Stops the daemons this test started, including when an assertion fails first.
struct PersistentCleanup {
    home: PathBuf,
}

impl PersistentCleanup {
    fn stop(&self) {
        for socket in sockets(&self.home) {
            let Ok(mut stream) = UnixStream::connect(&socket) else {
                continue;
            };
            let _ = stream.write_all(b"{\"op\": \"stop\"}\n");
            let _ = stream.shutdown(Shutdown::Write);
            let mut reply = String::new();
            let _ = stream.read_to_string(&mut reply);
        }
    }
}

impl Drop for PersistentCleanup {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A local Streamable HTTP server: the MCP handshake and one tool list, nothing else.
struct HttpFixture {
    url: String,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl HttpFixture {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture");
        listener.set_nonblocking(true).expect("nonblocking fixture");
        let url = format!("http://{}", listener.local_addr().expect("fixture address"));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => answer(&mut stream),
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            url,
            stop,
            thread: Some(thread),
        }
    }

    fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for HttpFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn answer(stream: &mut TcpStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Some(request) = read_request(stream) else {
        return;
    };
    let method = request.get("method").and_then(Value::as_str);
    let id = request.get("id").cloned();
    let body = match method {
        Some("initialize") => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"protocolVersion": "2025-06-18", "capabilities": {}}
        })
        .to_string(),
        Some("tools/list") => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"tools": [{"name": "search", "description": "Search the docs."}]}
        })
        .to_string(),
        _ => String::new(),
    };
    let status = if body.is_empty() { 202 } else { 200 };
    let reason = if status == 200 { "OK" } else { "Accepted" };
    let reply = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes());
    let _ = stream.shutdown(Shutdown::Both);
}

fn read_request(stream: &mut TcpStream) -> Option<Value> {
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
        if head.len() > 64 * 1024 {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&head);
    let length = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if !name.eq_ignore_ascii_case("content-length") {
            return None;
        }
        value.trim().parse::<usize>().ok()
    })?;
    let mut body = vec![0_u8; length];
    stream.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}
