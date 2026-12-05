//! Offline checks for the native workbench files and Git routes: a real loopback server under the
//! Host/Origin/token guard, disposable repositories, and temporary folders only.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freehand::storage::{session_lock, settings};
use freehand::web::{self, preview, workbench_api};
use serde_json::{Value, json};

fn write_session(home: &Path, id: &str, cwd: &Path, project: Option<Value>) {
    let dir = home.join("sessions").join(id);
    fs::create_dir_all(&dir).unwrap();
    let mut record = json!({"id": id, "cwd": cwd.to_string_lossy()});
    if let Some(project) = project {
        record["project"] = project;
    }
    fs::write(
        dir.join("session.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn repository() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("repository");
    fs::create_dir(&path).unwrap();
    let path = path.canonicalize().unwrap();
    git(&path, &["init", "-q", "--template=", "-b", "main"]);
    git(&path, &["config", "user.name", "Fixture"]);
    git(&path, &["config", "user.email", "fixture@example.invalid"]);
    git(&path, &["config", "commit.gpgsign", "false"]);
    git(&path, &["config", "core.hooksPath", ".no-hooks"]);
    (root, path)
}

fn commit(dir: &Path, message: &str) {
    git(dir, &["add", "--all"]);
    git(dir, &["commit", "-q", "-m", message]);
}

struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|error| panic!("not JSON ({error}): {}", self.text()))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }
}

struct Served {
    profile: tempfile::TempDir,
    _root: tempfile::TempDir,
    repo: PathBuf,
    port: u16,
    token: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Served {
    fn new() -> Self {
        let profile = tempfile::tempdir().unwrap();
        let (root, repo) = repository();
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        commit(&repo, "initial");
        Self::with_parts(profile, root, repo)
    }

    fn with_parts(profile: tempfile::TempDir, root: tempfile::TempDir, repo: PathBuf) -> Self {
        let session = profile.path().join("sessions").join("s1");
        fs::create_dir_all(&session).unwrap();
        fs::write(
            session.join("session.json"),
            serde_json::to_vec(&json!({"id": "s1", "cwd": repo.to_string_lossy()})).unwrap(),
        )
        .unwrap();
        let server = web::make_server(&repo, 0).unwrap();
        let port = server.port();
        let token = server.hub().token().to_owned();
        let routes = workbench_api::router_at(profile.path())
            .merge(preview::router_at(profile.path(), repo.as_path()));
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
            _root: root,
            repo,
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

    fn session_dir(&self) -> PathBuf {
        self.home().join("sessions").join("s1")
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
        self.send("GET", path, Some(&self.token), None, None, "")
    }

    fn post(&self, path: &str, body: &Value) -> Answer {
        self.send(
            "POST",
            path,
            Some(&self.token),
            None,
            Some("application/json"),
            &body.to_string(),
        )
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        origin: Option<&str>,
        content_type: Option<&str>,
        body: &str,
    ) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut raw = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n",
            self.port
        );
        if let Some(token) = token {
            raw.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        if let Some(origin) = origin {
            raw.push_str(&format!("Origin: {origin}\r\n"));
        }
        if let Some(content_type) = content_type {
            raw.push_str(&format!("Content-Type: {content_type}\r\n"));
        }
        if !body.is_empty() || method == "POST" {
            raw.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        raw.push_str("\r\n");
        raw.push_str(body);
        stream.write_all(raw.as_bytes()).unwrap();

        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).unwrap();
        let split = bytes
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap_or_else(|| {
                panic!("no response headers: {:?}", String::from_utf8_lossy(&bytes))
            });
        let head = String::from_utf8_lossy(&bytes[..split]).into_owned();
        let mut lines = head.lines();
        let status = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .unwrap_or_else(|| panic!("bad status line: {head}"));
        let headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        Answer {
            status,
            headers,
            body: bytes[split + 4..].to_vec(),
        }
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

#[test]
fn the_workbench_routes_require_origin_and_token() {
    let served = Served::new();
    let forbidden = served.send(
        "GET",
        "/api/workbench/files?session=s1",
        None,
        None,
        None,
        "",
    );
    assert_eq!(forbidden.status, 403);
    assert!(forbidden.text().contains("no sign-in"));
    let foreign = served.send(
        "GET",
        "/api/workbench/files?session=s1",
        Some(&served.token),
        Some("https://bad.test"),
        None,
        "",
    );
    assert_eq!(foreign.status, 403);
    let no_type = served.send(
        "POST",
        "/api/workbench/git",
        Some(&served.token),
        None,
        None,
        "{}",
    );
    assert_eq!(no_type.status, 403);
    let no_token = served.send(
        "POST",
        "/api/workbench/git",
        None,
        None,
        Some("application/json"),
        "{}",
    );
    assert_eq!(no_token.status, 403);
    let files = served.get("/api/workbench/files?session=s1");
    assert_eq!(files.status, 200);
    assert_eq!(files.header("cache-control"), Some("no-store"));
    assert_eq!(files.header("x-content-type-options"), Some("nosniff"));
}

#[test]
fn the_file_tree_lists_one_folder_and_refuses_escapes() {
    let served = Served::new();
    fs::create_dir(served.repo.join("folder")).unwrap();
    fs::write(served.repo.join("folder/a.txt"), "a\n").unwrap();
    fs::write(served.repo.join("b.txt"), "b\n").unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), "secret\n").unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        served.repo.join("escape.txt"),
    )
    .unwrap();
    std::os::unix::fs::symlink(served.repo.join("folder"), served.repo.join("link")).unwrap();

    let listing = served.get("/api/workbench/files?session=s1&path=.");
    assert_eq!(listing.status, 200);
    let body = listing.json();
    assert_eq!(body["root"], json!(served.repo.to_string_lossy()));
    assert_eq!(body["folder"], json!(served.repo.to_string_lossy()));
    assert_eq!(body["cut"], json!(false));
    let names: Vec<&str> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"folder"));
    assert!(names.contains(&"b.txt"));
    assert!(names.contains(&"link"));
    assert!(!names.contains(&".git"));
    assert!(!names.contains(&"escape.txt"));
    let folder = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == json!("folder"))
        .unwrap();
    assert_eq!(folder["directory"], json!(true));
    assert_eq!(folder["symlink"], json!(false));
    let link = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == json!("link"))
        .unwrap();
    assert_eq!(link["directory"], json!(true));
    assert_eq!(link["symlink"], json!(true));

    let nested = served.get("/api/workbench/files?session=s1&path=folder");
    assert_eq!(nested.status, 200);
    assert_eq!(nested.json()["items"][0]["name"], json!("a.txt"));
    let session = served.get("/api/workbench/files?session=s1&root=session");
    assert_eq!(session.status, 200);
    assert_eq!(
        session.json()["root"],
        json!(
            served
                .session_dir()
                .canonicalize()
                .unwrap()
                .to_string_lossy()
        )
    );
    assert!(
        session.json()["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["name"] == json!("session.json"))
    );

    let escape = served.get("/api/workbench/files?session=s1&path=escape.txt");
    assert_eq!(escape.status, 403);
    assert_eq!(
        escape.json()["error"],
        json!("That path is outside this working folder.")
    );
    let traversal = served.get("/api/workbench/files?session=s1&path=..%2Foutside");
    assert_eq!(traversal.status, 403);
    assert!(!traversal.text().contains("secret"));
    let missing = served.get("/api/workbench/files?session=s1&path=missing");
    assert_eq!(missing.status, 404);
    let file = served.get("/api/workbench/files?session=s1&path=b.txt");
    assert_eq!(file.status, 400);
    assert_eq!(file.json()["error"], json!("Select a directory."));
    let control = served.get("/api/workbench/files?session=s1&path=bad%01name");
    assert_eq!(control.status, 400);
    let unknown = served.get("/api/workbench/files?session=..");
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.json()["error"], json!("No such session."));
    let no_session = served.get("/api/workbench/files");
    assert_eq!(no_session.status, 409);
    assert_eq!(
        no_session.json()["error"],
        json!("Open or create a conversation first.")
    );
}

#[test]
fn git_status_diffs_staging_and_commits_end_to_end() {
    let served = Served::new();
    fs::write(served.repo.join("a.txt"), "two\n").unwrap();
    fs::write(served.repo.join("new file.txt"), "hello\n").unwrap();

    let status = served.get("/api/workbench/git?session=s1");
    assert_eq!(status.status, 200);
    let body = status.json();
    assert_eq!(body["root"], json!(served.repo.to_string_lossy()));
    assert_eq!(body["branch"], json!("main"));
    let changed = body["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == json!("a.txt"))
        .unwrap();
    assert_eq!(changed["index"], json!(" "));
    assert_eq!(changed["worktree"], json!("M"));
    let untracked = body["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == json!("new file.txt"))
        .unwrap();
    assert_eq!(untracked["index"], json!("?"));

    let diff = served.get("/api/workbench/git-diff?session=s1&path=a.txt");
    assert_eq!(diff.status, 200);
    let patch = diff.json();
    assert!(patch["patch"].as_str().unwrap().contains("-one"));
    assert!(patch["patch"].as_str().unwrap().contains("+two"));
    assert_eq!(patch["path"], json!("a.txt"));
    assert_eq!(patch["cut"], json!(false));
    let new_file = served.get(&format!(
        "/api/workbench/git-diff?session=s1&path={}&untracked=1",
        encode("new file.txt")
    ));
    assert_eq!(new_file.status, 200);
    assert_eq!(new_file.json()["patch"], json!("+hello"));

    let escape = served.get("/api/workbench/git-diff?session=s1&path=..%2Foutside");
    assert_eq!(escape.status, 403);
    let staged = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "stage", "paths": ["a.txt"]}),
    );
    assert_eq!(staged.status, 200);
    assert!(
        served.get("/api/workbench/git?session=s1").json()["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == json!("a.txt"))
            .unwrap()["index"]
            == json!("M")
    );
    let cached = served.get("/api/workbench/git-diff?session=s1&path=a.txt&staged=1");
    assert!(cached.json()["patch"].as_str().unwrap().contains("+two"));
    let unstage = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "unstage", "paths": ["a.txt"]}),
    );
    assert_eq!(unstage.status, 200);
    assert_eq!(
        served.get("/api/workbench/git?session=s1").json()["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == json!("a.txt"))
            .unwrap()["index"],
        json!(" ")
    );

    let empty = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "stage", "paths": []}),
    );
    assert_eq!(empty.status, 400);
    assert_eq!(empty.json()["error"], json!("Select at least one file."));
    let escape = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "stage", "paths": ["../outside"]}),
    );
    assert_eq!(escape.status, 403);
    assert_eq!(escape.json()["code"], json!("workbench"));
    let unknown = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "run-away"}),
    );
    assert_eq!(unknown.status, 400);
    assert_eq!(unknown.json()["error"], json!("Unknown Git operation."));
    let push = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "push"}),
    );
    assert_eq!(push.status, 400);
    assert_eq!(push.json()["error"], json!("Confirm the remote operation."));
    assert_eq!(git(&served.repo, &["remote"]), "");

    let staged = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "stage", "paths": ["a.txt"]}),
    );
    assert_eq!(staged.status, 200);
    let commit = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "commit", "message": "Workbench commit"}),
    );
    assert_eq!(commit.status, 200);
    assert!(
        commit.json()["output"]
            .as_str()
            .unwrap()
            .contains("Workbench commit")
    );
    assert_eq!(
        git(&served.repo, &["log", "-1", "--format=%s"]).trim(),
        "Workbench commit"
    );
    let revision = git(&served.repo, &["rev-parse", "HEAD"]).trim().to_owned();
    let shown = served.get(&format!(
        "/api/workbench/git-commit?session=s1&commit={revision}"
    ));
    assert_eq!(shown.status, 200);
    assert!(shown.json()["patch"].as_str().unwrap().contains("a.txt"));
    let bad = served.get("/api/workbench/git-commit?session=s1&commit=--help");
    assert_eq!(bad.status, 400);
    assert_eq!(bad.json()["error"], json!("Invalid commit ID."));

    let all = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "commit-all", "message": "Everything"}),
    );
    assert_eq!(all.status, 200);
    assert_eq!(
        git(&served.repo, &["log", "-1", "--format=%s"]).trim(),
        "Everything"
    );

    let summary = served.get("/api/workbench/git-summary?session=s1");
    assert_eq!(summary.status, 200);
    assert_eq!(summary.json()["repo"], json!(true));
    let by_folder = served.get(&format!(
        "/api/workbench/git-summary?folder={}",
        encode(&served.repo.to_string_lossy())
    ));
    assert_eq!(by_folder.status, 200);
    assert_eq!(by_folder.json()["repo"], json!(true));
    let outside = served.get("/api/workbench/git-summary?folder=%2Fetc");
    assert_eq!(outside.status, 404);
    assert_eq!(
        outside.json()["error"],
        json!("That folder is not a project of the sidebar.")
    );
}

#[test]
fn worktrees_are_created_listed_and_removed_with_guards() {
    let served = Served::new();
    let created = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "worktree-add", "branch": "task-isolated"}),
    );
    assert_eq!(created.status, 200, "{}", created.text());
    let path = PathBuf::from(created.json()["path"].as_str().unwrap());
    assert!(path.is_dir());
    assert!(path.starts_with(served.home().canonicalize().unwrap().join("worktrees")));
    assert!(path.to_string_lossy().contains("repository"));
    assert_eq!(
        git(&path, &["branch", "--show-current"]).trim(),
        "task-isolated"
    );
    let status = served.get("/api/workbench/git?session=s1").json();
    assert!(
        status["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|worktree| worktree["worktree"] == json!(path.to_string_lossy()))
    );
    let refused = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "worktree-remove", "path": path}),
    );
    assert_eq!(refused.status, 400);
    assert_eq!(
        refused.json()["error"],
        json!("Confirm removing the clean worktree.")
    );
    let known = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "worktree-remove", "path": path, "confirm": true}),
    );
    assert_eq!(known.status, 200, "{}", known.text());
    assert!(!path.exists());
    let unknown = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "worktree-remove", "path": "/tmp", "confirm": true}),
    );
    assert_eq!(unknown.status, 400);
    assert_eq!(unknown.json()["error"], json!("Unknown worktree."));
    let again = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "worktree-add", "branch": "main"}),
    );
    assert_eq!(again.status, 409);
    assert!(
        again.json()["error"]
            .as_str()
            .unwrap()
            .contains("already exists")
    );
    let gone = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "worktree-add", "branch": "../escape"}),
    );
    assert_eq!(gone.status, 409);
}

#[test]
fn save_as_copies_files_and_folders_without_overwriting() {
    let served = Served::new();
    fs::create_dir(served.repo.join("folder")).unwrap();
    fs::write(served.repo.join("folder/a.txt"), "a\n").unwrap();
    fs::create_dir(served.repo.join("folder/.git")).unwrap();
    fs::write(served.repo.join("folder/.git/config"), "[core]\n").unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("shared.txt"), "shared\n").unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("shared.txt"),
        served.repo.join("folder/link.txt"),
    )
    .unwrap();
    let destination_root = tempfile::tempdir().unwrap();
    let destination = destination_root
        .path()
        .canonicalize()
        .unwrap()
        .join("copied");

    let copied = served.post(
        "/api/workbench/save-as",
        &json!({"session": "s1", "path": "folder", "destination": destination}),
    );
    assert_eq!(copied.status, 200, "{}", copied.text());
    assert_eq!(copied.json()["path"], json!(destination.to_string_lossy()));
    assert_eq!(
        fs::read_to_string(destination.join("a.txt")).unwrap(),
        "a\n"
    );
    assert!(!destination.join(".git").exists());
    assert!(destination.join("link.txt").is_symlink());

    let again = served.post(
        "/api/workbench/save-as",
        &json!({"session": "s1", "path": "folder", "destination": destination}),
    );
    assert_eq!(again.status, 409);
    assert!(
        again.json()["error"]
            .as_str()
            .unwrap()
            .contains("already exists")
    );
    let inside = served.post(
        "/api/workbench/save-as",
        &json!({"session": "s1", "path": "folder", "destination": served.repo.join("folder/again")}),
    );
    assert_eq!(inside.status, 400);
    assert_eq!(
        inside.json()["error"],
        json!("Choose a destination outside the source.")
    );
    let relative = served.post(
        "/api/workbench/save-as",
        &json!({"session": "s1", "path": "folder", "destination": "relative/copy"}),
    );
    assert_eq!(relative.status, 400);
    assert_eq!(
        relative.json()["error"],
        json!("Choose an absolute destination path.")
    );
    let missing_parent = served.post(
        "/api/workbench/save-as",
        &json!({"session": "s1", "path": "folder", "destination": destination_root.path().join("missing/copy")}),
    );
    assert_eq!(missing_parent.status, 400);
}

#[test]
fn file_preview_download_and_actions_refuse_escapes() {
    let served = Served::new();
    fs::write(served.repo.join("note.txt"), "hi\n").unwrap();
    let script = served.repo.join("run.sh");
    fs::write(&script, "echo hi\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let preview = served.get("/api/sessions/s1/file-preview?path=note.txt");
    assert_eq!(preview.status, 200);
    assert_eq!(preview.json()["kind"], json!("text"));
    assert_eq!(preview.json()["text"], json!("hi\n"));
    let download = served.get("/api/sessions/s1/download?path=note.txt");
    assert_eq!(download.status, 200);
    assert_eq!(download.body, b"hi\n");
    assert!(
        download
            .header("content-disposition")
            .unwrap()
            .contains("attachment")
    );
    assert!(
        download
            .header("content-security-policy")
            .unwrap()
            .contains("sandbox")
    );

    let executable = served.post(
        "/api/sessions/s1/file-action",
        &json!({"path": "run.sh", "action": "open"}),
    );
    assert_eq!(executable.status, 415);
    let unknown = served.post(
        "/api/sessions/s1/file-action",
        &json!({"path": "note.txt", "action": "run"}),
    );
    assert_eq!(unknown.status, 400);
    assert_eq!(unknown.json()["error"], json!("Unknown file action."));
    let no_path = served.post("/api/sessions/s1/file-action", &json!({}));
    assert_eq!(no_path.status, 400);
    let escape = served.post(
        "/api/sessions/s1/file-action",
        &json!({"path": "/etc/passwd", "action": "reveal"}),
    );
    assert_eq!(escape.status, 404);
    let missing = served.post(
        "/api/sessions/s1/file-action",
        &json!({"path": "missing.txt", "action": "reveal"}),
    );
    assert_eq!(missing.status, 404);
    let editor = served.post(
        "/api/sessions/s1/file-action",
        &json!({"path": "note.txt", "action": "editor", "editor": "vim"}),
    );
    assert_eq!(editor.status, 415);

    let no_token = served.send(
        "POST",
        "/api/sessions/s1/file-action",
        None,
        None,
        Some("application/json"),
        "{}",
    );
    assert_eq!(no_token.status, 403);
    let foreign = served.send(
        "POST",
        "/api/sessions/s1/file-action",
        Some(&served.token),
        Some("https://bad.test"),
        Some("application/json"),
        "{}",
    );
    assert_eq!(foreign.status, 403);
}

#[test]
fn project_scripts_are_saved_per_project_and_validated() {
    let served = Served::new();
    let cwd = served.repo.to_string_lossy().into_owned();
    let empty = served.get(&format!("/api/workbench/scripts?folder={}", encode(&cwd)));
    assert_eq!(empty.status, 200);
    assert_eq!(empty.json()["items"], json!([]));
    assert_eq!(empty.json()["project"], json!(cwd));

    let saved = served.post(
        "/api/workbench/scripts",
        &json!({"folder": served.repo, "items": [
            {"name": " Say hi ", "command": "printf 'hi-%s\\n' there", "setup": true},
        ]}),
    );
    assert_eq!(saved.status, 200, "{}", saved.text());
    assert_eq!(saved.json()["items"][0]["name"], json!("Say hi"));
    assert_eq!(saved.json()["items"][0]["setup"], json!(true));
    let from_session = served.get("/api/workbench/scripts?session=s1");
    assert_eq!(from_session.status, 200);
    assert_eq!(
        from_session.json()["items"][0]["command"],
        json!("printf 'hi-%s\\n' there")
    );
    assert_eq!(
        settings::load(served.home())["project_scripts"][cwd.as_str()][0]["command"],
        json!("printf 'hi-%s\\n' there")
    );

    let multiline = served.post(
        "/api/workbench/scripts",
        &json!({"session": "s1", "items": [{"name": "x", "command": "a\nb"}]}),
    );
    assert_eq!(multiline.status, 400);
    assert!(
        multiline.json()["error"]
            .as_str()
            .unwrap()
            .contains("one command line")
    );
    let listed = served.post(
        "/api/workbench/scripts",
        &json!({"folder": "/", "items": []}),
    );
    assert_eq!(listed.status, 404);

    let workspace = served.home().join("workspaces").join("none");
    fs::create_dir_all(&workspace).unwrap();
    write_session(served.home(), "s2", &workspace, Some(Value::Null));
    let no_project = served.get("/api/workbench/scripts?session=s2");
    assert_eq!(no_project.status, 200);
    assert_eq!(no_project.json()["items"], json!([]));
    assert_eq!(no_project.json()["project"], Value::Null);
    let refused = served.post(
        "/api/workbench/scripts",
        &json!({"session": "s2", "items": []}),
    );
    assert_eq!(refused.status, 409);
    assert_eq!(
        refused.json()["error"],
        json!("Project scripts belong to a project; this conversation has none.")
    );

    let cleared = served.post(
        "/api/workbench/scripts",
        &json!({"session": "s1", "items": []}),
    );
    assert_eq!(cleared.status, 200);
    assert_eq!(cleared.json()["items"], json!([]));
    assert!(
        settings::load(served.home())["project_scripts"]
            .as_object()
            .unwrap()
            .get(&cwd)
            .is_none()
    );
}

#[test]
fn promotion_copies_then_moves_a_no_project_workspace() {
    let served = Served::new();
    let workspace = served.home().join("workspaces").join("promoted");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("a.txt"), "hello\n").unwrap();
    write_session(served.home(), "s2", &workspace, Some(Value::Null));
    let destination_root = tempfile::tempdir().unwrap();
    let copy_target = destination_root
        .path()
        .canonicalize()
        .unwrap()
        .join("copied-project");

    let project_session = served.post(
        "/api/workbench/promote",
        &json!({"session": "s1", "destination": copy_target}),
    );
    assert_eq!(project_session.status, 400);
    assert_eq!(
        project_session.json()["error"],
        json!("Only No project workspaces can be moved here.")
    );

    let held =
        session_lock::acquire(&served.home().join("sessions").join("s2").join(".state")).unwrap();
    let busy = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "destination": copy_target}),
    );
    assert_eq!(busy.status, 409);
    assert_eq!(
        busy.json()["error"],
        json!("A session is working in this folder.")
    );
    drop(held);

    let copied = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "destination": copy_target}),
    );
    assert_eq!(copied.status, 200, "{}", copied.text());
    assert_eq!(copied.json()["original_kept"], json!(true));
    assert_eq!(copied.json()["needs_trust"], json!(true));
    assert_eq!(
        fs::read_to_string(copy_target.join("a.txt")).unwrap(),
        "hello\n"
    );
    assert!(workspace.join("a.txt").is_file());
    assert!(
        settings::load(served.home())["web_projects"]["added"]
            .as_array()
            .unwrap()
            .contains(&json!(copy_target.to_string_lossy()))
    );
    assert!(settings::load(served.home()).get("projects").is_none());

    let exists = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "destination": copy_target}),
    );
    assert_eq!(exists.status, 409);
    let inside = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "destination": workspace.join("inside")}),
    );
    assert_eq!(inside.status, 400);
    let relative = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "destination": "relative/project"}),
    );
    assert_eq!(relative.status, 400);
    assert_eq!(
        relative.json()["error"],
        json!("Choose an absolute destination path.")
    );

    let shared = served.home().join("sessions").join("s3");
    write_session(served.home(), "s3", &workspace, Some(Value::Null));
    let move_target = destination_root
        .path()
        .canonicalize()
        .unwrap()
        .join("moved-project");
    let other = session_lock::acquire(&shared.join(".state")).unwrap();
    let busy_other = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "destination": move_target, "move": true, "confirm": true}),
    );
    assert_eq!(busy_other.status, 409);
    assert_eq!(
        busy_other.json()["error"],
        json!("A session is working in this folder.")
    );
    drop(other);

    let unconfirmed = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "destination": move_target, "move": true}),
    );
    assert_eq!(unconfirmed.status, 400);
    assert_eq!(
        unconfirmed.json()["error"],
        json!("Confirm moving the files; the old conversation stays in place.")
    );
    let shared_refusal = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "destination": move_target, "move": true, "confirm": true}),
    );
    assert_eq!(shared_refusal.status, 409);
    assert!(
        shared_refusal.json()["error"]
            .as_str()
            .unwrap()
            .contains("shared")
    );
    fs::remove_dir_all(&shared).unwrap();

    fs::create_dir(&move_target).unwrap();
    let occupied = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "destination": move_target, "move": true, "confirm": true}),
    );
    assert_eq!(occupied.status, 409);
    assert_eq!(
        occupied.json()["error"],
        json!("The destination already exists. Choose a new name; nothing was overwritten.")
    );
    assert_eq!(fs::read_dir(&move_target).unwrap().count(), 0);
    assert!(workspace.join("a.txt").is_file());
    fs::remove_dir(&move_target).unwrap();

    let moved = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "destination": move_target, "move": true, "confirm": true}),
    );
    assert_eq!(moved.status, 200, "{}", moved.text());
    assert_eq!(moved.json()["original_kept"], json!(false));
    assert_eq!(
        fs::read_to_string(move_target.join("a.txt")).unwrap(),
        "hello\n"
    );
    assert!(workspace.is_dir());
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 0);
    assert!(
        settings::load(served.home())["web_projects"]["added"]
            .as_array()
            .unwrap()
            .contains(&json!(move_target.to_string_lossy()))
    );

    fs::create_dir_all(workspace.join("sub")).unwrap();
    let partial = served.post(
        "/api/workbench/promote",
        &json!({"session": "s2", "path": "sub", "destination": destination_root.path().join("sub-project")}),
    );
    assert_eq!(partial.status, 400);
    assert_eq!(
        partial.json()["error"],
        json!("Move the whole workspace, not a subdirectory.")
    );
}

#[test]
fn promotion_refuses_a_linked_worktree() {
    let served = Served::new();
    let workspace = served.home().join("workspaces").join("worktree-like");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join(".git"), "gitdir: elsewhere\n").unwrap();
    write_session(served.home(), "sw", &workspace, Some(Value::Null));
    let destination_root = tempfile::tempdir().unwrap();
    let target = destination_root.path().join("moved");
    let refused = served.post(
        "/api/workbench/promote",
        &json!({"session": "sw", "destination": target, "move": true, "confirm": true}),
    );
    assert_eq!(refused.status, 400);
    assert_eq!(
        refused.json()["error"],
        json!("This is a linked worktree. Manage its location in Git instead.")
    );
}

fn bare_remote() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("remote.git");
    fs::create_dir(&remote).unwrap();
    git(&remote, &["init", "--bare", "-q", "-b", "main"]);
    git(&remote, &["config", "core.hooksPath", ".no-hooks"]);
    (root, remote)
}

fn file_url(path: &Path) -> String {
    format!("file://{}", path.display())
}

fn clone_remote(remote: &Path) -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["clone", "-q", &file_url(remote), "other"]);
    let other = root.path().join("other");
    git(&other, &["config", "user.name", "Fixture"]);
    git(&other, &["config", "user.email", "fixture@example.invalid"]);
    git(&other, &["config", "commit.gpgsign", "false"]);
    (root, other)
}

#[test]
fn remote_git_actions_use_fixture_repositories() {
    let served = Served::new();
    let (_remote_root, remote) = bare_remote();
    git(
        &served.repo,
        &["remote", "add", "origin", &file_url(&remote)],
    );
    git(&served.repo, &["push", "-u", "origin", "main"]);

    let unconfirmed = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "push"}),
    );
    assert_eq!(unconfirmed.status, 400);
    assert_eq!(
        unconfirmed.json()["error"],
        json!("Confirm the remote operation.")
    );
    fs::write(served.repo.join("b.txt"), "two\n").unwrap();
    assert_eq!(
        served
            .post(
                "/api/workbench/git",
                &json!({"session": "s1", "action": "stage", "paths": ["b.txt"]})
            )
            .status,
        200
    );
    assert_eq!(
        served
            .post(
                "/api/workbench/git",
                &json!({"session": "s1", "action": "commit", "message": "pushed work"})
            )
            .status,
        200
    );
    let pushed = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "push", "confirm": true}),
    );
    assert_eq!(pushed.status, 200, "{}", pushed.text());
    assert_eq!(
        git(&remote, &["log", "-1", "--format=%s"]).trim(),
        "pushed work"
    );

    fs::write(served.repo.join("c.txt"), "three\n").unwrap();
    let no_confirmation = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "commit-push", "message": "commit and push"}),
    );
    assert_eq!(no_confirmation.status, 400);
    assert_eq!(no_confirmation.json()["error"], json!("Confirm the push."));
    let both = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "commit-push", "message": "commit and push", "confirm": true}),
    );
    assert_eq!(both.status, 200, "{}", both.text());
    assert_eq!(
        git(&remote, &["log", "-1", "--format=%s"]).trim(),
        "commit and push"
    );

    let (_clone_root, other) = clone_remote(&remote);
    git(&other, &["switch", "-c", "remote-branch"]);
    fs::write(other.join("remote.txt"), "remote\n").unwrap();
    git(&other, &["add", "--all"]);
    git(&other, &["commit", "-q", "-m", "remote branch"]);
    git(&other, &["push", "-q", "origin", "remote-branch"]);
    let fetched = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "fetch", "confirm": true}),
    );
    assert_eq!(fetched.status, 200, "{}", fetched.text());
    assert!(
        !git(
            &served.repo,
            &["rev-parse", "--verify", "refs/remotes/origin/remote-branch"]
        )
        .trim()
        .is_empty()
    );

    git(&other, &["switch", "main"]);
    fs::write(other.join("pulled.txt"), "pulled\n").unwrap();
    git(&other, &["add", "--all"]);
    git(&other, &["commit", "-q", "-m", "remote main"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let pull_without = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "pull"}),
    );
    assert_eq!(pull_without.status, 400);
    let pulled = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "pull", "confirm": true}),
    );
    assert_eq!(pulled.status, 200, "{}", pulled.text());
    assert_eq!(
        fs::read_to_string(served.repo.join("pulled.txt")).unwrap(),
        "pulled\n"
    );

    fs::write(served.repo.join("d.txt"), "four\n").unwrap();
    assert_eq!(
        served
            .post(
                "/api/workbench/git",
                &json!({"session": "s1", "action": "commit-all", "message": "auto work"})
            )
            .status,
        200
    );
    let auto = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "push-auto", "confirm": true}),
    );
    assert_eq!(auto.status, 200, "{}", auto.text());

    let remote_unconfirmed = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "remote-add", "name": "extra", "url": "https://example.invalid/repo.git"}),
    );
    assert_eq!(remote_unconfirmed.status, 400);
    assert_eq!(
        remote_unconfirmed.json()["error"],
        json!("Confirm the remote configuration change.")
    );
    let added = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "remote-add", "name": "extra", "url": "https://example.invalid/repo.git", "confirm": true}),
    );
    assert_eq!(added.status, 200, "{}", added.text());
    assert!(
        served.get("/api/workbench/git?session=s1").json()["remotes"]
            .as_array()
            .unwrap()
            .contains(&json!("extra"))
    );
    let bad_url = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "remote-add", "name": "bad", "url": "ext::echo bad", "confirm": true}),
    );
    assert_eq!(bad_url.status, 400);
    let credentialed = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "remote-add", "name": "bad", "url": "https://user:pass@example.invalid/repo.git", "confirm": true}),
    );
    assert_eq!(credentialed.status, 400);
    let bad_name = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "remote-add", "name": "-bad", "url": "https://example.invalid/repo.git", "confirm": true}),
    );
    assert_eq!(bad_name.status, 400);
    let removed = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "remote-remove", "name": "extra", "confirm": true}),
    );
    assert_eq!(removed.status, 200);

    let topic = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "branch", "branch": "topic"}),
    );
    assert_eq!(topic.status, 200, "{}", topic.text());
    let unknown_upstream = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "push", "confirm": true, "upstream": "missing"}),
    );
    assert_eq!(unknown_upstream.status, 400);
    assert_eq!(
        unknown_upstream.json()["error"],
        json!("Choose a configured remote.")
    );
}

#[test]
fn create_pr_uses_the_compare_page_then_a_scripted_gh() {
    // Run in a child so the fallback never sees a real gh and parallel tests keep their PATH.
    let Some(bin) = std::env::var_os("FREEHAND_TEST_PR_BIN").map(PathBuf::from) else {
        let bin = tempfile::tempdir().unwrap();
        let git_path = std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
            .map(|dir| dir.join("git"))
            .find(|path| {
                path.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
            .expect("git on PATH");
        symlink(git_path.canonicalize().unwrap(), bin.path().join("git")).unwrap();
        let git_exec_path = git(Path::new("."), &["--exec-path"]);
        for name in ["git-receive-pack", "git-upload-pack"] {
            symlink(
                Path::new(git_exec_path.trim()).join(name),
                bin.path().join(name),
            )
            .unwrap();
        }
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "create_pr_uses_the_compare_page_then_a_scripted_gh",
            ])
            .env("PATH", bin.path())
            .env("FREEHAND_TEST_PR_BIN", bin.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "isolated PR test failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let served = Served::new();
    let (_remote_root, remote) = bare_remote();
    git(
        &served.repo,
        &["remote", "add", "origin", &file_url(&remote)],
    );
    git(&served.repo, &["push", "-u", "origin", "main"]);
    let on_default = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "create-pr", "confirm": true}),
    );
    assert_eq!(on_default.status, 400);
    assert!(
        on_default.json()["error"]
            .as_str()
            .unwrap()
            .contains("Create a branch")
    );
    assert_eq!(
        served
            .post(
                "/api/workbench/git",
                &json!({"session": "s1", "action": "branch", "branch": "feature"})
            )
            .status,
        200
    );
    fs::write(served.repo.join("feature.txt"), "feature\n").unwrap();
    assert_eq!(
        served
            .post(
                "/api/workbench/git",
                &json!({"session": "s1", "action": "stage", "paths": ["feature.txt"]})
            )
            .status,
        200
    );
    assert_eq!(
        served
            .post(
                "/api/workbench/git",
                &json!({"session": "s1", "action": "commit", "message": "feature work"})
            )
            .status,
        200
    );
    git(
        &served.repo,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github.com:acme/repo.git",
        ],
    );
    git(
        &served.repo,
        &["remote", "set-url", "--push", "origin", &file_url(&remote)],
    );

    let unconfirmed = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "create-pr"}),
    );
    assert_eq!(unconfirmed.status, 400);
    assert_eq!(unconfirmed.json()["error"], json!("Confirm the push."));
    let fallback = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "create-pr", "confirm": true}),
    );
    assert_eq!(fallback.status, 200, "{}", fallback.text());
    assert_eq!(fallback.json()["created"], json!(false));
    assert_eq!(
        fallback.json()["url"],
        json!("https://github.com/acme/repo/compare/main...feature?expand=1")
    );
    assert!(
        !git(&remote, &["branch", "--list", "feature"])
            .trim()
            .is_empty()
    );

    assert_eq!(
        served
            .post(
                "/api/workbench/git",
                &json!({"session": "s1", "action": "branch", "branch": "gh-feature"})
            )
            .status,
        200
    );
    fs::write(served.repo.join("gh.txt"), "gh\n").unwrap();

    let log = bin.join("gh.log");
    let gh = bin.join("gh");
    fs::write(
        &gh,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\nprintf '%s\\n' 'https://github.com/acme/repo/pull/7'\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    let created = served.post(
        "/api/workbench/git",
        &json!({"session": "s1", "action": "create-pr", "confirm": true, "message": "gh work"}),
    );
    assert_eq!(created.status, 200, "{}", created.text());
    assert_eq!(created.json()["created"], json!(true));
    assert_eq!(
        created.json()["url"],
        json!("https://github.com/acme/repo/pull/7")
    );
    assert!(
        created.json()["commit"]
            .as_str()
            .unwrap()
            .contains("gh work")
    );
    assert_eq!(
        git(&remote, &["log", "-1", "--format=%s", "gh-feature"]).trim(),
        "gh work"
    );
    let args = fs::read_to_string(&log).unwrap();
    assert!(args.contains("--head\ngh-feature"), "{args}");
    assert!(args.contains("--base\nmain"), "{args}");
    assert!(args.contains("--fill"), "{args}");
}
