//! Preview routes and the isolated HTML origin, over real loopback HTTP with generated files only.
//!
//! Every fixture lives in a temporary profile and project. Native applications are never started:
//! the module returns metadata and bytes, and the tests assert that previewing launches nothing.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use axum::Router;
use freehand::web::preview::{self, HTMLPreviews, Roots, SessionRoots};
use freehand::web::{Hub, make_server};
use serde_json::{Value, json};

fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn sparse(path: &Path, length: u64) {
    let file = fs::File::create(path).unwrap();
    file.set_len(length).unwrap();
}

struct Observed {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Observed {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    host: Option<&str>,
    token: Option<&str>,
    body: &[u8],
) -> Observed {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut raw = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if let Some(host) = host {
        raw.push_str(&format!("Host: {host}\r\n"));
    }
    if let Some(token) = token {
        raw.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if !body.is_empty() {
        raw.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    raw.push_str("\r\n");
    let mut bytes = raw.into_bytes();
    bytes.extend_from_slice(body);
    stream.write_all(&bytes).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    parse(&response)
}

fn parse(raw: &[u8]) -> Observed {
    let end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("a complete HTTP response")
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
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    Observed {
        status,
        headers,
        body: raw[end..].to_vec(),
    }
}

/// The URL's authority and path, as `html_preview.HTMLPreviews.url` builds it.
fn fetch(url: &str) -> Observed {
    let rest = url.strip_prefix("http://").expect("a loopback URL");
    let (authority, path) = rest.split_once('/').expect("a grant path");
    request(
        authority.parse().unwrap(),
        "GET",
        &format!("/{path}"),
        Some(authority),
        None,
        &[],
    )
}

fn authority(url: &str) -> (SocketAddr, String) {
    let rest = url.strip_prefix("http://").unwrap();
    let (authority, path) = rest.split_once('/').unwrap();
    (authority.parse().unwrap(), path.to_owned())
}

struct Running {
    _dir: tempfile::TempDir,
    addr: SocketAddr,
    port: u16,
    token: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    fn start(routes: Router<Arc<Hub>>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let server = make_server(dir.path(), 0).unwrap();
        let addr = server.local_addr().unwrap();
        let port = server.port();
        let token = server.hub().token().to_owned();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .build()
                .unwrap();
            runtime
                .block_on(server.serve_with_shutdown(routes, async move {
                    let _ = stopped.await;
                }))
                .unwrap();
        });
        Self {
            _dir: dir,
            addr,
            port,
            token,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    fn get(&self, path: &str) -> Observed {
        self.ask("GET", path, Some(&self.token), &[])
    }

    fn ask(&self, method: &str, path: &str, token: Option<&str>, body: &[u8]) -> Observed {
        request(
            self.addr,
            method,
            path,
            Some(&format!("127.0.0.1:{}", self.port)),
            token,
            body,
        )
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

struct Fixture {
    _home: tempfile::TempDir,
    _project: tempfile::TempDir,
    project: PathBuf,
    session_json: PathBuf,
    sid: String,
    server: Running,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let sid = "20260101-000000-preview".to_owned();
        let dir = home.path().join("sessions").join(&sid);
        fs::create_dir_all(&dir).unwrap();
        let session_json = dir.join("session.json");
        fs::write(
            &session_json,
            json!({ "id": sid.clone(), "cwd": project.path() }).to_string(),
        )
        .unwrap();
        let routes = preview::router_at(home.path(), project.path());
        let project_path = project.path().to_path_buf();
        Self {
            _home: home,
            _project: project,
            project: project_path,
            session_json,
            sid,
            server: Running::start(routes),
        }
    }

    fn write(&self, name: &str, body: &[u8]) -> PathBuf {
        let path = self.project.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, body).unwrap();
        path
    }

    fn route(&self, name: &str, path: &str) -> Observed {
        self.server.get(&format!(
            "/api/sessions/{}/{}?path={}",
            self.sid,
            name,
            encode(path)
        ))
    }

    fn info(&self, path: &str) -> Observed {
        self.route("file-info", path)
    }

    fn preview(&self, path: &str) -> Observed {
        self.route("file-preview", path)
    }

    fn download(&self, path: &str) -> Observed {
        self.route("download", path)
    }

    fn pdf(&self, path: &str) -> Observed {
        self.route("pdf", path)
    }
}

#[test]
fn linked_metadata_resolves_the_workdir_and_marks_known_types() {
    let fixture = Fixture::new();
    fixture.write("notes.md", b"# Notes\n");
    let pdf = fixture.write("review.PDF", b"%PDF-1.4\n");
    fixture.write("page.HTML", b"<h1>Page</h1>");
    fixture.write("report.docx", b"document");
    fixture.write("Makefile", b"all:\n");
    let exec = fixture.write("exec.pdf", b"%PDF-1.4");
    fs::set_permissions(&exec, fs::Permissions::from_mode(0o755)).unwrap();

    let info = fixture.info("notes.md").json();
    assert_eq!(info["name"], "notes.md");
    assert_eq!(info["can_open"], true);
    assert_eq!(info["can_browse"], false);
    assert_eq!(info["can_edit"], true);
    assert_eq!(info["can_preview"], false);

    let page = fixture.info("page.HTML").json();
    assert_eq!(page["can_open"], false);
    assert_eq!(page["can_browse"], true);
    assert_eq!(page["can_edit"], true);

    let document = fixture.info("report.docx").json();
    assert_eq!(document["can_open"], true);
    assert_eq!(document["can_edit"], false);

    assert_eq!(fixture.info("Makefile").json()["can_edit"], true);

    let pdf_info = fixture.info(&pdf.to_string_lossy()).json();
    assert_eq!(
        pdf_info["path"],
        pdf.canonicalize().unwrap().to_string_lossy().as_ref()
    );
    assert_eq!(pdf_info["can_open"], true);
    assert_eq!(pdf_info["can_preview"], cfg!(target_os = "macos"));
    assert_eq!(
        pdf_info["reveal_label"],
        if cfg!(target_os = "macos") {
            "Show in Finder"
        } else {
            "Show in folder"
        }
    );

    let uri = format!("file://{}", pdf.to_string_lossy());
    assert_eq!(fixture.info(&uri).json()["path"], pdf_info["path"]);
    assert_eq!(
        fixture.info(&exec.to_string_lossy()).json()["can_open"],
        false
    );

    let outside = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let refused = fixture.info(&outside.to_string_lossy());
    assert_eq!(refused.status, 404);
    assert_eq!(
        refused.json()["error"],
        "This file is outside the session's working, session and temporary directories."
    );
    assert_eq!(fixture.info("").status, 400);
    assert_eq!(fixture.info("https://example.test/review.pdf").status, 400);
    assert_eq!(fixture.info("missing.txt").status, 404);
    assert_eq!(
        fixture
            .server
            .ask(
                "GET",
                &format!("/api/sessions/{}/file-info?path=notes.md", fixture.sid),
                None,
                &[]
            )
            .status,
        403
    );
    let unknown = fixture
        .server
        .get("/api/sessions/nope/file-info?path=notes.md");
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.json()["error"], "No such session.");
}

#[test]
fn previews_return_data_for_text_html_images_pdfs_and_tables() {
    let fixture = Fixture::new();
    fixture.write("notes.md", b"# Preview notes\n");
    fixture.write("page.HTML", b"<h1>Document</h1>");
    fixture.write("photo.png", b"\x89PNG\r\n\x1a\n");
    fixture.write("review.pdf", b"%PDF-1.4\nbody");
    fixture.write("sheet.csv", b"a,b\n1,2\n");
    fixture.write("results.tsv", b"a\tb\n");

    let text = fixture.preview("notes.md");
    assert_eq!(text.status, 200);
    let text = text.json();
    assert_eq!(text["kind"], "text");
    assert_eq!(text["text"], "# Preview notes\n");
    assert_eq!(text["size"], 16);

    let page = fixture.preview("page.HTML");
    assert_eq!(page.status, 200);
    let page = page.json();
    assert_eq!(page["kind"], "html");
    assert_eq!(page["text"], "<h1>Document</h1>");
    let url = page["preview_url"].as_str().expect("a preview URL");

    let image = fixture.preview("photo.png").json();
    assert_eq!(image["kind"], "image");
    assert_eq!(image["size"], 8);
    assert!(image.get("text").is_none());

    let document = fixture.preview("review.pdf").json();
    assert_eq!(document["kind"], "pdf");
    assert_eq!(document["size"], 13);

    let csv = fixture.preview("sheet.csv").json();
    assert_eq!(csv["kind"], "csv");
    assert_eq!(csv["rows"], json!([["a", "b"], ["1", "2"]]));
    assert_eq!(csv["cut"], false);
    let tsv = fixture.preview("results.tsv").json();
    assert_eq!(tsv["rows"], json!([["a", "b"]]));

    let pdf = fixture.pdf("review.pdf");
    assert_eq!(pdf.status, 200);
    assert_eq!(pdf.header("content-type"), Some("application/pdf"));
    assert_eq!(pdf.header("content-disposition"), Some("inline"));
    assert_eq!(
        pdf.header("content-security-policy"),
        Some("sandbox; frame-ancestors 'self'")
    );
    assert_eq!(pdf.body, b"%PDF-1.4\nbody");
    assert_eq!(fixture.pdf("notes.md").json()["error"], "Not a PDF.");

    let page_bytes = fs::read(fixture.project.join("page.HTML")).unwrap();
    let served = fetch(url);
    assert_eq!(served.status, 200);
    assert_eq!(served.body, page_bytes);
    assert_eq!(
        served.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(served.header("access-control-allow-origin"), Some("*"));
    assert_eq!(served.header("cache-control"), Some("no-store"));
    assert_eq!(served.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(served.header("referrer-policy"), Some("no-referrer"));
    assert!(!served.headers.contains_key("set-cookie"));
    let csp = served.header("content-security-policy").unwrap();
    assert!(csp.starts_with("sandbox allow-scripts; default-src 'none'"));
    assert!(!csp.contains("allow-same-origin"));
    assert!(csp.contains("base-uri 'none'") && csp.contains("form-action 'none'"));
    assert!(!url.contains(&fixture.server.token));

    let (origin, _) = authority(url);
    let unknown = request(
        origin,
        "GET",
        "/api/state",
        Some(&origin.to_string()),
        None,
        &[],
    );
    assert_eq!(unknown.status, 404);
    let foreign = request(origin, "GET", "/", Some("foreign.example"), None, &[]);
    assert_eq!(foreign.status, 403);
    assert_eq!(foreign.text(), "Not a local preview address.");
    let post = request(origin, "POST", "/", Some(&origin.to_string()), None, b"{}");
    assert_eq!(post.status, 501);
}

#[test]
fn inline_images_are_sniffed_and_stay_inside_session_roots() {
    let fixture = Fixture::new();
    let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\
        !\xf9\x04\x00\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let path = fixture.write("valid%20image.data", gif);
    fixture.write("looks-like.png", b"<!doctype html><p>not an image</p>");
    sparse(&fixture.project.join("large.gif"), 20_000_001);

    for path in ["valid%20image.data", path.to_str().unwrap()] {
        let response = fixture.route("file", path);
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some("image/gif"));
        assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(response.header("cache-control"), Some("no-store"));
        assert_eq!(response.body, gif);
    }
    let not_image = fixture.route("file", "looks-like.png");
    assert_eq!(not_image.status, 404);
    assert_eq!(not_image.json()["error"], "That is not an image.");
    assert_eq!(fixture.route("file", "large.gif").status, 413);
    assert_eq!(fixture.route("file", "/etc/hosts").status, 404);
}

#[test]
fn previews_enforce_document_type_and_size_limits() {
    let fixture = Fixture::new();
    fixture.write("report.docx", b"document");
    fixture.write("binary.bin", b"\x00\xff\x01\x02");
    fixture.write("broken.pdf", b"not a pdf");
    let large_text = fixture.project.join("large.txt");
    sparse(&large_text, preview::MAX_TEXT_BYTES + 1);
    let large_pdf = fixture.project.join("large.pdf");
    sparse(&large_pdf, preview::MAX_PDF_BYTES + 1);
    let large_image = fixture.project.join("large.png");
    sparse(&large_image, preview::MAX_IMAGE_BYTES + 1);

    let document = fixture.preview("report.docx");
    assert_eq!(document.status, 415);
    let document = document.json();
    assert_eq!(
        document["error"],
        "This document type has no inline preview. Download it or open it with an app instead."
    );
    assert_eq!(document["file"]["name"], "report.docx");

    let binary = fixture.preview("binary.bin");
    assert_eq!(binary.status, 415);
    assert_eq!(
        binary.json()["error"],
        "This is a binary file or not UTF-8 text. Download it or open it with an app instead."
    );

    let broken = fixture.preview("broken.pdf");
    assert_eq!(broken.status, 415);
    assert_eq!(
        broken.json()["error"],
        "This file does not look like a PDF."
    );

    let text = fixture.preview("large.txt");
    assert_eq!(text.status, 413);
    assert!(
        text.json()["error"]
            .as_str()
            .unwrap()
            .contains("limit 2 MB")
    );
    assert_eq!(text.json()["file"]["name"], "large.txt");

    let pdf = fixture.preview("large.pdf");
    assert_eq!(pdf.status, 413);
    assert_eq!(
        pdf.json()["error"],
        "PDF preview is limited to 30 MB. Use Download or Open in app."
    );

    let image = fixture.preview("large.png");
    assert_eq!(image.status, 413);
    assert!(
        image.json()["error"]
            .as_str()
            .unwrap()
            .contains("limit 4 MB")
    );

    fixture.write("huge.csv", "a".repeat(200_000).as_bytes());
    let csv = fixture.preview("huge.csv");
    assert_eq!(csv.status, 415);
    assert_eq!(csv.json()["error"], "The CSV could not be parsed.");
}

#[test]
fn downloads_are_attachments_with_a_stable_name_and_a_bound() {
    let fixture = Fixture::new();
    let name = "评审 (7 pages).pdf";
    let body = b"%PDF-1.4\n";
    fixture.write(name, body);
    let response = fixture.download(name);
    assert_eq!(response.status, 200);
    assert_eq!(response.body, body);
    assert_eq!(
        response.header("content-type"),
        Some("application/octet-stream")
    );
    let disposition = response.header("content-disposition").unwrap();
    assert!(disposition.starts_with("attachment; filename=download; filename*=UTF-8''"));
    assert!(disposition.contains("%E8%AF%84"));
    assert!(disposition.contains("%20%287%20pages%29.pdf"));
    assert_eq!(
        response.header("content-security-policy"),
        Some("sandbox; default-src 'none'; frame-ancestors 'none'")
    );
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));

    let big = fixture.project.join("big.zip");
    sparse(&big, preview::MAX_DOWNLOAD_BYTES + 1);
    let refused = fixture.download("big.zip");
    assert_eq!(refused.status, 413);
    assert_eq!(
        refused.json()["error"],
        "This file is too large to download here. Use Show in folder instead."
    );

    let outside = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    std::os::unix::fs::symlink(&outside, fixture.project.join("escape.txt")).unwrap();
    assert_eq!(fixture.download("escape.txt").status, 404);
    assert_eq!(fixture.download(&outside.to_string_lossy()).status, 404);
    assert_eq!(
        fixture
            .server
            .ask(
                "GET",
                &format!(
                    "/api/sessions/{}/download?path={}",
                    fixture.sid,
                    encode(name)
                ),
                None,
                &[]
            )
            .status,
        403
    );
}

#[test]
fn preview_assets_are_relative_bounded_and_never_hidden_or_privileged() {
    let fixture = Fixture::new();
    fixture.write(
        "site/page.html",
        b"<link rel=stylesheet href=assets/style.css>",
    );
    let script: &[u8] = b"export const ready = true;\n";
    fixture.write("site/assets/main.js", script);
    fixture.write("site/assets/style.css", b"body { color: red }\n");
    fixture.write("site/assets/data.json", b"{\"ready\":true}");
    fixture.write("site/private.txt", b"must not be served");
    fixture.write("site/.hidden.json", b"{}");
    fixture.write("site/.hidden-dir/data.json", b"{}");
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("outside.css"), b"outside").unwrap();
    std::os::unix::fs::symlink(outside.path(), fixture.project.join("site/assets/nested")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("outside.css"),
        fixture.project.join("site/secret.css"),
    )
    .unwrap();
    let huge = fixture.project.join("site/assets/huge.js");
    sparse(&huge, preview::MAX_ASSET_BYTES as u64 + 1);

    let page_data = fixture.preview("site/page.html").json();
    let url = page_data["preview_url"].as_str().unwrap().to_owned();
    let (origin, encoded_page) = authority(&url);
    let base = format!(
        "http://127.0.0.1:{}/{}",
        origin.port(),
        encoded_page.rsplit_once('/').unwrap().0
    );
    let asset = fetch(&format!("{base}/assets/main.js?v=2"));
    assert_eq!(asset.status, 200);
    assert_eq!(asset.body, script);
    assert_eq!(
        asset.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(fetch(&format!("{base}/assets/style.css")).status, 200);

    for path in [
        "assets/missing.css",
        "assets/",
        "site/",
        "private.txt",
        ".hidden.json",
        ".hidden-dir/data.json",
        "secret.css",
        "assets/nested/outside.css",
        "../outside.css",
        "%2e%2e/outside.css",
        "%2Fetc/hosts",
        "assets/%2e%2e/%2e%2e/auth.json",
        "%00.css",
        "..%5Coutside.css",
        "",
    ] {
        let response = fetch(&format!("{base}/{path}"));
        assert_eq!(response.status, 404, "{path} was served");
        assert_eq!(response.text(), "Preview file not found.");
    }
    let too_large = fetch(&format!("{base}/assets/huge.js"));
    assert_eq!(too_large.status, 413);
    assert_eq!(too_large.text(), "This preview asset is too large.");

    let unknown = request(
        origin,
        "GET",
        "/unknown/index.html",
        Some(&origin.to_string()),
        None,
        &[],
    );
    assert_eq!(unknown.status, 404);
    for privileged in ["/api/state", "/api/ping", "/api/sessions"] {
        let response = request(
            origin,
            "GET",
            privileged,
            Some(&origin.to_string()),
            None,
            &[],
        );
        assert_eq!(response.status, 404);
    }
    assert!(fetch(&url).body.starts_with(b"<link"));
}

#[test]
fn a_session_workdir_change_is_read_on_the_next_request() {
    let fixture = Fixture::new();
    fixture.write("note.txt", b"first");
    assert_eq!(fixture.download("note.txt").body, b"first");
    let changed = tempfile::tempdir().unwrap();
    fs::write(changed.path().join("note.txt"), b"second").unwrap();
    fs::write(
        &fixture.session_json,
        json!({ "cwd": changed.path() }).to_string(),
    )
    .unwrap();
    assert_eq!(fixture.download("note.txt").body, b"second");
}

#[test]
fn a_live_session_roots_implementation_supplies_its_own_workdir() {
    struct Fixed {
        roots: Roots,
    }
    impl SessionRoots for Fixed {
        fn roots(&self, _id: &str) -> Option<Roots> {
            Some(self.roots.clone())
        }
    }

    let project = tempfile::tempdir().unwrap();
    let session = tempfile::tempdir().unwrap();
    fs::write(project.path().join("live.txt"), b"live").unwrap();
    let roots = Roots::new(project.path(), session.path()).unwrap();
    let routes = preview::routes(Arc::new(Fixed { roots }), Arc::new(HTMLPreviews::new()));
    let server = Running::start(routes);
    let path = format!("/api/sessions/any/file-info?path={}", encode("live.txt"));
    let info = server.get(&path).json();
    assert_eq!(info["name"], "live.txt");
    assert_eq!(info["can_edit"], true);
}

#[test]
fn a_preview_origin_can_be_closed_and_started_again() {
    let project = tempfile::tempdir().unwrap();
    let page = project.path().join("page.html");
    fs::write(&page, b"<h1>page</h1>").unwrap();
    let previews = HTMLPreviews::new();
    let first = previews.url(&page).unwrap();
    assert_eq!(fetch(&first).status, 200);
    previews.close();
    previews.close();
    let second = previews.url(&page).unwrap();
    assert_ne!(first, second);
    assert_eq!(fetch(&second).status, 200);
    assert_eq!(fetch(&second).body, b"<h1>page</h1>");
}
