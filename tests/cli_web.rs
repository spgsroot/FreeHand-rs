use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use freehand::storage::write_private;
use serde_json::{Value, json};

fn run(home: &Path, cwd: &Path, build: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_freehand"))
        .env("FREEHAND_HOME", home)
        .env("FREEHAND_WEB_BUILD", build)
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("spawn the native CLI")
}

fn background(home: &Path, cwd: &Path, build: &str, extra: &[(&str, &str)]) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_freehand"));
    command
        .env("FREEHAND_HOME", home)
        .env("FREEHAND_WEB_BUILD", build)
        .current_dir(cwd)
        .args(["web", "--background"]);
    for (name, value) in extra {
        command.env(name, value);
    }
    let output = command.output().expect("spawn the native CLI");
    json_line(&output)
}

fn json_line(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = std::str::from_utf8(&output.stdout).expect("UTF-8 output");
    serde_json::from_str(stdout.trim()).expect("one JSON line")
}

fn state(home: &Path) -> Value {
    serde_json::from_slice(&fs::read(home.join("web.json")).expect("discovery record")).unwrap()
}

fn port(url: &str) -> u16 {
    url.strip_prefix("http://")
        .and_then(|rest| rest.split('/').next())
        .and_then(|authority| authority.rsplit_once(':'))
        .and_then(|(_, port)| port.parse().ok())
        .expect("loopback address with a port")
}

fn connects(url: &str) -> bool {
    let address = format!("127.0.0.1:{}", port(url)).parse().unwrap();
    TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok()
}

fn alive(pid: i32) -> bool {
    (unsafe { libc::kill(pid, 0) }) == 0
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end {
        if ready() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

/// Kills a background server this test started, so no run leaves one behind.
struct Cleanup {
    pid: i32,
}

impl Cleanup {
    fn new(pid: i32) -> Self {
        assert!(alive(pid), "the background server is running");
        Self { pid }
    }

    fn stop(self) {
        unsafe { libc::kill(self.pid, libc::SIGTERM) };
        wait_until("the background server to stop", || !alive(self.pid));
    }

    /// A server `ensure` started despite the fake record, so a failed assertion leaves none behind.
    fn leaked(home: &Path) -> Option<Self> {
        let record = state(home);
        (record["pid"].as_u64() != Some(4242))
            .then(|| Self::new(record["pid"].as_u64().unwrap() as i32))
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        unsafe { libc::kill(self.pid, libc::SIGTERM) };
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if !alive(self.pid) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        unsafe { libc::kill(self.pid, libc::SIGKILL) };
    }
}

struct Workspace {
    _root: tempfile::TempDir,
    home: PathBuf,
    cwd: PathBuf,
}

impl Workspace {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("profile");
        let cwd = root.path().join("work");
        fs::create_dir_all(&cwd).unwrap();
        Self {
            _root: root,
            home,
            cwd,
        }
    }
}

#[test]
fn the_background_server_is_discovered_reused_and_leaves_no_record_on_shutdown() {
    let workspace = Workspace::new();
    let first = background(&workspace.home, &workspace.cwd, "build-a", &[]);
    assert_eq!(first["reused"], false);
    assert_eq!(first["stale"], false);
    assert_eq!(first["version"], env!("CARGO_PKG_VERSION"));

    let record = state(&workspace.home);
    let pid = record["pid"].as_u64().unwrap() as i32;
    let cleanup = Cleanup::new(pid);
    let path = workspace.home.join("web.json");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(record["build"], "build-a");
    assert_eq!(record["version"], env!("CARGO_PKG_VERSION"));
    assert!(record["started"].as_f64().is_some());
    let token = record["token"].as_str().unwrap();
    assert_eq!(
        first["url"].as_str().unwrap().split("?token=").nth(1),
        Some(token)
    );

    let second = background(&workspace.home, &workspace.cwd, "build-a", &[]);
    assert_eq!(second["reused"], true);
    assert_eq!(second["stale"], false);
    assert_eq!(second["url"], first["url"]);
    assert_eq!(state(&workspace.home)["pid"].as_u64().unwrap() as i32, pid);

    let url = first["url"].as_str().unwrap().to_owned();
    cleanup.stop();
    assert!(!path.exists());
    assert!(!connects(&url));
}

#[test]
fn an_idle_older_build_is_replaced_and_its_server_stops() {
    let workspace = Workspace::new();
    let first = background(&workspace.home, &workspace.cwd, "build-one", &[]);
    let old_record = state(&workspace.home);
    let old_pid = old_record["pid"].as_u64().unwrap() as i32;
    let old_cleanup = Cleanup::new(old_pid);
    let old_url = first["url"].as_str().unwrap().to_owned();

    let second = background(&workspace.home, &workspace.cwd, "build-two", &[]);
    assert_eq!(second["reused"], false);
    assert_ne!(second["url"], first["url"]);
    let new_record = state(&workspace.home);
    let new_pid = new_record["pid"].as_u64().unwrap() as i32;
    assert_ne!(new_pid, old_pid);
    let new_cleanup = Cleanup::new(new_pid);
    assert_eq!(new_record["build"], "build-two");

    wait_until("the older server to stop", || !alive(old_pid));
    assert!(!connects(&old_url));
    let again = background(&workspace.home, &workspace.cwd, "build-two", &[]);
    assert_eq!(again["reused"], true);
    assert_eq!(again["url"], second["url"]);

    new_cleanup.stop();
    drop(old_cleanup);
}

#[test]
fn an_older_server_that_is_busy_is_kept_and_never_duplicated() {
    let workspace = Workspace::new();
    let fake = Fake::start(true, 409);
    write_record(&workspace.home, fake.port);
    let found = background(&workspace.home, &workspace.cwd, "build-a", &[]);
    let _leak = Cleanup::leaked(&workspace.home);
    assert_eq!(
        found["reused"],
        true,
        "{found} seen={:?} state={}",
        fake.seen.lock().unwrap(),
        state(&workspace.home)
    );
    assert_eq!(found["stale"], true);
    assert_eq!(found["version"], "0.1");
    assert_eq!(state(&workspace.home)["pid"], 4242);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(*fake.seen.lock().unwrap(), vec!["/api/ping"]);
}

#[test]
fn a_shutdown_refused_by_a_turn_started_after_the_ping_keeps_the_older_server() {
    let workspace = Workspace::new();
    let fake = Fake::start(false, 409);
    write_record(&workspace.home, fake.port);
    let found = background(&workspace.home, &workspace.cwd, "build-a", &[]);
    let _leak = Cleanup::leaked(&workspace.home);
    assert_eq!(
        found["reused"],
        true,
        "{found} seen={:?} state={}",
        fake.seen.lock().unwrap(),
        state(&workspace.home)
    );
    assert_eq!(found["stale"], true);
    assert_eq!(state(&workspace.home)["pid"], 4242);
    assert_eq!(
        *fake.seen.lock().unwrap(),
        vec!["/api/ping", "/api/shutdown"]
    );
}

#[test]
fn a_hard_refusal_is_reported_and_never_starts_a_second_server() {
    let workspace = Workspace::new();
    let fake = Fake::start(false, 500);
    write_record(&workspace.home, fake.port);
    let output = run(
        &workspace.home,
        &workspace.cwd,
        "build-a",
        &["web", "--background"],
    );
    let _leak = Cleanup::leaked(&workspace.home);
    assert_eq!(
        *fake.seen.lock().unwrap(),
        vec!["/api/ping", "/api/shutdown"]
    );
    assert!(
        !output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("500"));
    assert_eq!(state(&workspace.home)["pid"], 4242);
}

#[test]
fn a_server_with_nothing_running_ends_after_the_idle_time_and_can_start_again() {
    let workspace = Workspace::new();
    let started = background(
        &workspace.home,
        &workspace.cwd,
        "build-idle",
        &[("FREEHAND_WEB_IDLE_S", "1")],
    );
    let record = state(&workspace.home);
    let pid = record["pid"].as_u64().unwrap() as i32;
    let cleanup = Cleanup::new(pid);
    let url = started["url"].as_str().unwrap().to_owned();

    wait_until("the idle server to remove its record", || {
        !workspace.home.join("web.json").exists()
    });
    wait_until("the idle server to stop", || !alive(pid));
    assert!(!connects(&url));

    let replaced = background(&workspace.home, &workspace.cwd, "build-idle", &[]);
    assert_eq!(replaced["reused"], false);
    assert_ne!(replaced["url"], started["url"]);
    drop(cleanup);
    Cleanup::new(state(&workspace.home)["pid"].as_u64().unwrap() as i32).stop();
}

#[test]
fn a_large_log_is_rotated_before_the_next_server_starts() {
    let workspace = Workspace::new();
    fs::create_dir_all(&workspace.home).unwrap();
    let log = workspace.home.join("web.log");
    fs::write(&log, vec![b'x'; 5_000_001]).unwrap();

    let started = background(&workspace.home, &workspace.cwd, "build-log", &[]);
    let cleanup = Cleanup::new(state(&workspace.home)["pid"].as_u64().unwrap() as i32);
    assert_eq!(
        fs::metadata(workspace.home.join("web.log.1"))
            .unwrap()
            .len(),
        5_000_001
    );
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(fs::metadata(&log).unwrap().len() < 5_000_001);
    cleanup.stop();
    assert!(!started["url"].as_str().unwrap().is_empty());
}

#[test]
fn foreground_web_prints_json_on_the_requested_port_and_stops_on_a_signal() {
    let workspace = Workspace::new();
    let reserved = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let mut child = spawn_foreground(
        &workspace.home,
        &workspace.cwd,
        "build-foreground",
        &["web", "--json", "--port", &port.to_string()],
    );
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let started: Value = serde_json::from_str(line.trim()).expect("one JSON line");
    assert_eq!(started["version"], env!("CARGO_PKG_VERSION"));
    let url = started["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("http://127.0.0.1:{port}/?token=")));
    assert!(!workspace.home.join("web.json").exists());

    let status = stop_child(&mut child);
    assert_eq!(status, Some(0));
}

#[test]
fn foreground_web_prints_the_address_instead_of_opening_a_browser() {
    let workspace = Workspace::new();
    let mut child = spawn_foreground(
        &workspace.home,
        &workspace.cwd,
        "build-foreground",
        &["web", "--no-open"],
    );
    let mut first = String::new();
    let mut second = String::new();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    stdout.read_line(&mut first).unwrap();
    stdout.read_line(&mut second).unwrap();
    assert!(
        first.starts_with(&format!(
            "Freehand {} is at http://127.0.0.1:",
            env!("CARGO_PKG_VERSION")
        )),
        "{first}"
    );
    assert!(second.contains("Ctrl-C stops it"), "{second}");
    assert_eq!(stop_child(&mut child), Some(0));
}

struct ChildGuard(Child);

impl std::ops::Deref for ChildGuard {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for ChildGuard {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_foreground(home: &Path, cwd: &Path, build: &str, args: &[&str]) -> ChildGuard {
    ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_freehand"))
            .env("FREEHAND_HOME", home)
            .env("FREEHAND_WEB_BUILD", build)
            .current_dir(cwd)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn the native CLI"),
    )
}

fn stop_child(child: &mut Child) -> Option<i32> {
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    None
}

fn write_record(home: &Path, port: u16) {
    let record = json!({
        "url": format!("http://127.0.0.1:{port}/?token=fake-token"),
        "token": "fake-token",
        "pid": 4242,
        "build": "old",
        "version": "0.1",
        "started": 0.0,
    });
    write_private(&home.join("web.json"), record.to_string().as_bytes()).unwrap();
}

/// A local stand-in for an older server, so busy and refused-shutdown answers can be exercised.
struct Fake {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Fake {
    fn start(busy: bool, shutdown_status: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let requests = seen.clone();
        let running = stop.clone();
        let thread = thread::spawn(move || {
            while !running.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => answer(stream, busy, shutdown_status, &requests),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            seen,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn answer(mut stream: TcpStream, busy: bool, shutdown_status: u16, seen: &Arc<Mutex<Vec<String>>>) {
    // A nonblocking listener may hand its status to the accepted socket on macOS; wait for the
    // request instead of reading its absence as EOF and resetting the client.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut raw = Vec::new();
    let mut block = [0_u8; 1024];
    loop {
        match stream.read(&mut block) {
            Ok(0) => return,
            Ok(read) => raw.extend_from_slice(&block[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1));
                continue;
            }
            Err(_) => return,
        }
        if request_complete(&raw) {
            break;
        }
    }
    let request = String::from_utf8_lossy(&raw);
    let path = request
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    seen.lock().unwrap().push(path.clone());
    let (status, body) = match path.as_str() {
        "/api/ping" => (
            200,
            json!({"build": "old", "version": "0.1", "busy": busy, "pid": 4242}).to_string(),
        ),
        "/api/shutdown" => (
            shutdown_status,
            if shutdown_status == 409 {
                json!({"error": "Something is running here."})
            } else {
                json!({"error": "Refused."})
            }
            .to_string(),
        ),
        _ => (404, json!({"error": "Not found."}).to_string()),
    };
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn request_complete(raw: &[u8]) -> bool {
    let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") else {
        return false;
    };
    let head = &raw[..end];
    let length = head
        .split(|&byte| byte == b'\n')
        .skip(1)
        .find_map(|line| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let colon = line.iter().position(|&byte| byte == b':')?;
            if !line[..colon].eq_ignore_ascii_case(b"content-length") {
                return None;
            }
            std::str::from_utf8(&line[colon + 1..])
                .ok()?
                .trim()
                .parse::<usize>()
                .ok()
        })
        .unwrap_or(0);
    raw.len() >= end + 4 + length
}
