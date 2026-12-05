//! Safe local previews of files a reply links to.
//!
//! Two surfaces share one policy:
//! - [`Roots`] resolves a link only inside the session's workdir, its own folder and the temporary
//!   directories; symlinks are resolved before the membership check, so a link in a reply can never
//!   read an unrelated file.
//! - [`HTMLPreviews`] serves an HTML document and its relative assets from a second loopback origin
//!   with an opaque grant. It has no app token, no app route and no cookie; assets are restricted to
//!   the document's folder by an extension allowlist, hidden-path refusal and a 30 MB cap, and the
//!   response carries a `sandbox allow-scripts` policy.
//!
//! [`routes`] is a child router: a supervisor composes it under [`super::http::router`], which keeps
//! the app's Host, Origin and token guard in front of every request. Nothing here mounts itself on
//! the server-wide router.

use std::env;
use std::fs;
use std::io::{self, Read};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path as UrlPath, Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_ORIGIN, CACHE_CONTROL, CONNECTION, CONTENT_DISPOSITION, CONTENT_LENGTH,
    CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use base64::Engine as _;
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::sync::oneshot;

use super::Hub;
use crate::runtime::providers::image_mime;
use crate::storage::sessions;

/// Files a browser may render, as `server.HTML_FILES`.
pub const HTML_FILES: &[&str] = &[".html", ".htm"];
/// Documents the system viewer may open on macOS, as `server.PREVIEW_FILES`.
pub const PREVIEW_FILES: &[&str] = &[
    ".pdf", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".tif", ".tiff", ".bmp", ".heic",
];
/// Documents a reply link may open with the default application, as `server.OPEN_FILES`.
pub const OPEN_FILES: &[&str] = &[
    ".pdf", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".tif", ".tiff", ".bmp", ".heic", ".txt",
    ".md", ".csv", ".tsv", ".json", ".log", ".rtf", ".docx", ".xlsx", ".pptx", ".odt", ".ods",
    ".odp", ".svg",
];
/// Text and code a reply link may open in an editor, as `server.EDITOR_FILES`.
pub const EDITOR_FILES: &[&str] = &[
    ".txt",
    ".md",
    ".markdown",
    ".json",
    ".jsonl",
    ".log",
    ".csv",
    ".tsv",
    ".yaml",
    ".yml",
    ".toml",
    ".ini",
    ".cfg",
    ".xml",
    ".svg",
    ".css",
    ".scss",
    ".less",
    ".js",
    ".mjs",
    ".cjs",
    ".jsx",
    ".ts",
    ".tsx",
    ".py",
    ".pyi",
    ".rb",
    ".go",
    ".rs",
    ".java",
    ".c",
    ".h",
    ".cpp",
    ".hpp",
    ".cs",
    ".swift",
    ".kt",
    ".sh",
    ".bash",
    ".zsh",
    ".sql",
    ".r",
    ".vue",
    ".svelte",
    ".html",
    ".htm",
];
/// Keep the legacy limits so old and new sessions preview the same files.
pub const MAX_IMAGE_BYTES: u64 = 4_000_000;
pub const MAX_TEXT_BYTES: u64 = 2_000_000;
pub const MAX_PDF_BYTES: u64 = 30_000_000;
pub const MAX_DOWNLOAD_BYTES: u64 = 100_000_000;
pub const MAX_ASSET_BYTES: usize = 30_000_000;
/// Match CPython's default `csv.field_size_limit()` so older files fail at the same boundary.
const CSV_FIELD_LIMIT: usize = 131_072;
/// How many document folders one preview origin remembers before the oldest grant is dropped.
const MAX_GRANTS: usize = 128;
/// The CSP a downloaded file is served under, so model-written HTML cannot execute on this origin.
pub const DOWNLOAD_CSP: &str = "sandbox; default-src 'none'; frame-ancestors 'none'";
/// The CSP an inline PDF is served under; the page frames it from its own origin.
pub const PDF_CSP: &str = "sandbox; frame-ancestors 'self'";

const JSON_TYPE: &str = "application/json; charset=utf-8";
const PLAIN_TYPE: &str = "text/plain; charset=utf-8";
const SERVER_ERROR: &str = "Something went wrong in Freehand's local service. Try again; if it happens again, \
Service health in Settings has diagnostics to copy.";
const DOCUMENTS: &[&str] = &[".docx", ".xlsx", ".pptx", ".odt", ".ods", ".odp", ".zip"];
const IMAGES: &[&str] = &[".png", ".jpg", ".jpeg", ".gif", ".webp"];
const MAX_INLINE_IMAGE_BYTES: u64 = 20_000_000;

/// What a reply link may do with a file, as `server.linked_file_info` reports it to the page and the desktop app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LinkedFile {
    pub path: String,
    pub name: String,
    pub can_open: bool,
    pub can_browse: bool,
    pub can_edit: bool,
    pub can_preview: bool,
    pub reveal_label: &'static str,
}

/// A refused preview step, carrying the answer `server.ApiError` produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub status: u16,
    pub message: String,
    /// Set when the metadata was already known, as the Python errors' `file=` extra.
    pub file: Option<LinkedFile>,
}

impl Error {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            file: None,
        }
    }

    fn with_file(status: u16, message: impl Into<String>, file: LinkedFile) -> Self {
        Self {
            status,
            message: message.into(),
            file: Some(file),
        }
    }

    /// Keep the browser's error envelope, including link metadata when present.
    pub fn payload(&self) -> Value {
        let mut payload = Map::new();
        payload.insert("error".to_owned(), Value::String(self.message.clone()));
        payload.insert("code".to_owned(), Value::String("error".to_owned()));
        if let Some(file) = &self.file {
            payload.insert(
                "file".to_owned(),
                serde_json::to_value(file).expect("linked file metadata serializes"),
            );
        }
        Value::Object(payload)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// The folders a session may link to, resolved once per request.
#[derive(Clone, Debug)]
pub struct Roots {
    workdir: PathBuf,
    allowed: Vec<PathBuf>,
}

impl Roots {
    /// Resolve the workdir and session folder and add the temporary directories of `server.linked_file`.
    pub fn new(workdir: impl AsRef<Path>, session: impl AsRef<Path>) -> io::Result<Self> {
        let workdir = settled(workdir.as_ref())?;
        let mut allowed = vec![workdir.clone(), settled(session.as_ref())?];
        for temp in [env::temp_dir(), PathBuf::from("/tmp")] {
            if let Ok(temp) = settled(&temp)
                && !allowed.contains(&temp)
            {
                allowed.push(temp);
            }
        }
        Ok(Self { workdir, allowed })
    }

    pub fn workdir(&self) -> &Path {
        &self.workdir
    }

    /// `server.linked_file`: relative paths start at the workdir, and every result is a real file
    /// under one of the allowed folders after symlinks are resolved.
    pub fn resolve(&self, raw: &str) -> Result<PathBuf, Error> {
        let invalid = || Error::new(400, "That is not a local file path.");
        if raw.is_empty() || raw.chars().any(|c| (c as u32) < 32) {
            return Err(invalid());
        }
        let mut text = raw.to_owned();
        if text.to_ascii_lowercase().starts_with("file:") {
            text = file_url_path(&text).ok_or_else(invalid)?;
        } else if has_scheme(&text) && !windows_drive(&text) {
            return Err(invalid());
        }
        text = percent_decode(&text);
        if text.starts_with("//") || text.starts_with('\\') || text.chars().any(|c| (c as u32) < 32)
        {
            return Err(invalid());
        }
        self.checked_path(&text)
    }

    fn checked_path(&self, text: &str) -> Result<PathBuf, Error> {
        let expanded = expanduser(text);
        let candidate = if expanded.is_absolute() {
            expanded
        } else {
            self.workdir.join(expanded)
        };
        let path = fs::canonicalize(candidate)
            .map_err(|_| Error::new(404, "This file could not be found or read."))?;
        if !self.allowed.iter().any(|root| path.starts_with(root)) {
            return Err(Error::new(
                404,
                "This file is outside the session's working, session and temporary directories.",
            ));
        }
        if !path.is_file() {
            return Err(Error::new(
                404,
                "This file no longer exists, or is not a regular file.",
            ));
        }
        Ok(path)
    }
}

/// The metadata and bounded payload of one preview, matching `server.file_preview`'s dict.
#[derive(Clone, Debug, Serialize)]
pub struct Preview {
    #[serde(flatten)]
    file: LinkedFile,
    kind: &'static str,
    size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rows: Option<Vec<Vec<String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cut: Option<bool>,
}

impl Preview {
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    pub fn file(&self) -> &LinkedFile {
        &self.file
    }

    pub fn is_html(&self) -> bool {
        self.kind == "html"
    }
}

/// Bytes and headers for a download; the route sets the headers so the behavior lives with the data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    pub body: Vec<u8>,
    pub content_type: &'static str,
    pub disposition: String,
    pub csp: &'static str,
}

/// `server.linked_file_info`: what the web page and the desktop app may offer for this file.
pub fn info(path: &Path) -> LinkedFile {
    let ext = extension(path);
    let can_open = OPEN_FILES.contains(&ext.as_str()) && !executable(path);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let makefile = path.file_name().is_some_and(|name| {
        name == std::ffi::OsStr::new("Makefile") || name == std::ffi::OsStr::new("Dockerfile")
    });
    LinkedFile {
        path: path.to_string_lossy().into_owned(),
        name,
        can_open,
        can_browse: HTML_FILES.contains(&ext.as_str()),
        can_edit: EDITOR_FILES.contains(&ext.as_str()) || makefile,
        can_preview: can_open && cfg!(target_os = "macos") && PREVIEW_FILES.contains(&ext.as_str()),
        reveal_label: if cfg!(target_os = "macos") {
            "Show in Finder"
        } else {
            "Show in folder"
        },
    }
}

/// `server.file_preview`: only data; executable documents are served by [`HTMLPreviews`].
pub fn preview(path: &Path) -> Result<Preview, Error> {
    let file = info(path);
    let ext = extension(path);
    if DOCUMENTS.contains(&ext.as_str()) {
        return Err(Error::with_file(
            415,
            "This document type has no inline preview. Download it or open it with an app instead.",
            file,
        ));
    }
    if ext == ".pdf" {
        let size = fs::metadata(path)
            .map_err(|_| Error::new(404, "This file could not be found or read."))?
            .len();
        if size > MAX_PDF_BYTES {
            return Err(Error::with_file(
                413,
                "PDF preview is limited to 30 MB. Use Download or Open in app.",
                file,
            ));
        }
        let mut head = Vec::new();
        fs::File::open(path)
            .and_then(|stream| stream.take(5).read_to_end(&mut head))
            .map_err(|_| Error::new(404, "This file could not be found or read."))?;
        if !head.starts_with(b"%PDF-") {
            return Err(Error::with_file(
                415,
                "This file does not look like a PDF.",
                file,
            ));
        }
        return Ok(Preview::leaf(file, "pdf", size));
    }
    if IMAGES.contains(&ext.as_str()) {
        let size = fs::metadata(path)
            .map_err(|_| Error::new(404, "This file could not be found or read."))?
            .len();
        if size > MAX_IMAGE_BYTES {
            return Err(too_large(MAX_IMAGE_BYTES, file));
        }
        return Ok(Preview::leaf(file, "image", size));
    }
    let size = fs::metadata(path)
        .map_err(|_| Error::new(404, "This file could not be found or read."))?
        .len();
    if size > MAX_TEXT_BYTES {
        return Err(too_large(MAX_TEXT_BYTES, file));
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .and_then(|stream| stream.take(MAX_TEXT_BYTES + 1).read_to_end(&mut data))
        .map_err(|_| Error::new(404, "This file could not be found or read."))?;
    if data.len() as u64 > MAX_TEXT_BYTES {
        return Err(Error::with_file(
            413,
            "This file grew beyond the preview limit. Download it instead.",
            file,
        ));
    }
    let body = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&data);
    let text = std::str::from_utf8(body).map_err(|_| binary(file.clone()))?;
    if text
        .chars()
        .any(|c| (c as u32) < 32 && !matches!(c, '\n' | '\r' | '\t' | '\x0c'))
    {
        return Err(binary(file));
    }
    let size = data.len() as u64;
    if ext == ".csv" || ext == ".tsv" {
        let rows = parse_delimited(text, if ext == ".tsv" { '\t' } else { ',' })
            .map_err(|()| Error::with_file(415, "The CSV could not be parsed.", file.clone()))?;
        let cut = rows.len() > 1000;
        return Ok(Preview {
            file,
            kind: "csv",
            size,
            text: None,
            rows: Some(rows.into_iter().take(1000).collect()),
            cut: Some(cut),
        });
    }
    let kind = if HTML_FILES.contains(&ext.as_str()) {
        "html"
    } else {
        "text"
    };
    Ok(Preview {
        file,
        kind,
        size,
        text: Some(text.to_owned()),
        rows: None,
        cut: None,
    })
}

/// `server.download`: bounded bytes, an attachment name and the inert CSP; never an HTML content type.
pub fn download(path: &Path) -> Result<Download, Error> {
    let too_large = || {
        Error::new(
            413,
            "This file is too large to download here. Use Show in folder instead.",
        )
    };
    let size = fs::metadata(path)
        .map_err(|_| Error::new(404, "This file could not be found or read."))?
        .len();
    if size > MAX_DOWNLOAD_BYTES {
        return Err(too_large());
    }
    let mut body = Vec::new();
    fs::File::open(path)
        .and_then(|stream| stream.take(MAX_DOWNLOAD_BYTES + 1).read_to_end(&mut body))
        .map_err(|_| Error::new(404, "This file could not be found or read."))?;
    if body.len() as u64 > MAX_DOWNLOAD_BYTES {
        return Err(too_large());
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Download {
        body,
        content_type: "application/octet-stream",
        disposition: format!(
            "attachment; filename=download; filename*=UTF-8''{}",
            quote_component(&name)
        ),
        csp: DOWNLOAD_CSP,
    })
}

/// `GET /api/sessions/<id>/pdf`: a PDF that passed [`preview`], read under the same 30 MB ceiling.
pub fn pdf(path: &Path) -> Result<Vec<u8>, Error> {
    if preview(path)?.kind() != "pdf" {
        return Err(Error::new(415, "Not a PDF."));
    }
    let mut body = Vec::new();
    fs::File::open(path)
        .and_then(|stream| stream.take(MAX_PDF_BYTES + 1).read_to_end(&mut body))
        .map_err(|_| Error::new(404, "This file could not be found or read."))?;
    if body.len() as u64 > MAX_PDF_BYTES {
        return Err(Error::new(413, "PDF is too large."));
    }
    Ok(body)
}

impl Preview {
    fn leaf(file: LinkedFile, kind: &'static str, size: u64) -> Self {
        Self {
            file,
            kind,
            size,
            text: None,
            rows: None,
            cut: None,
        }
    }
}

fn too_large(limit: u64, file: LinkedFile) -> Error {
    Error::with_file(
        413,
        format!(
            "This file is too large to preview (limit {} MB). Download it or open it with an app instead.",
            limit / 1_000_000
        ),
        file,
    )
}

fn binary(file: LinkedFile) -> Error {
    Error::with_file(
        415,
        "This is a binary file or not UTF-8 text. Download it or open it with an app instead.",
        file,
    )
}

/// Read-only documents on a separate loopback origin, as `html_preview.HTMLPreviews`.
pub struct HTMLPreviews {
    inner: Mutex<Option<Origin>>,
}

impl HTMLPreviews {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(None),
        }
    }

    /// Mint a grant for the document's folder and return its address; the origin starts on first use.
    pub fn url(&self, path: &Path) -> io::Result<String> {
        let path = fs::canonicalize(path)?;
        let mut inner = lock(&self.inner);
        if inner.is_none() {
            *inner = Some(Origin::start()?);
        }
        let origin = inner.as_mut().expect("the origin was just started");
        let name = path.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "a preview needs a file name")
        })?;
        let root = path
            .parent()
            .unwrap_or_else(|| Path::new("/"))
            .to_path_buf();
        let grant = origin.grant(&root)?;
        Ok(format!(
            "http://127.0.0.1:{}/{}/{}",
            origin.port,
            grant,
            quote_component(&name.to_string_lossy())
        ))
    }

    /// Stop the origin and forget every grant; the next [`Self::url`] starts a fresh one.
    pub fn close(&self) {
        let origin = lock(&self.inner).take();
        drop(origin);
    }
}

impl Default for HTMLPreviews {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for HTMLPreviews {
    fn drop(&mut self) {
        self.close();
    }
}

struct Origin {
    port: u16,
    grants: Arc<Mutex<Grants>>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Origin {
    fn start() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let grants = Arc::new(Mutex::new(Grants::default()));
        let state = OriginState {
            port,
            grants: Arc::clone(&grants),
        };
        let (stop, stopped) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("freehand-preview".to_owned())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(async move {
                    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                        return;
                    };
                    let routes = Router::new().fallback(serve).with_state(state);
                    let _ = axum::serve(listener, routes)
                        .with_graceful_shutdown(async move {
                            let _ = stopped.await;
                        })
                        .await;
                });
            })?;
        Ok(Self {
            port,
            grants,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    fn grant(&self, root: &Path) -> io::Result<String> {
        lock(&self.grants).grant_for(root)
    }
}

impl Drop for Origin {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Default)]
struct Grants {
    entries: Vec<(String, PathBuf)>,
}

impl Grants {
    fn grant_for(&mut self, root: &Path) -> io::Result<String> {
        if let Some((token, _)) = self.entries.iter().find(|(_, path)| path == root) {
            return Ok(token.clone());
        }
        let token = grant_token()?;
        if self.entries.len() >= MAX_GRANTS {
            self.entries.remove(0);
        }
        self.entries.push((token.clone(), root.to_path_buf()));
        Ok(token)
    }

    fn root(&self, grant: &str) -> Option<PathBuf> {
        self.entries
            .iter()
            .find(|(token, _)| token == grant)
            .map(|(_, root)| root.clone())
    }
}

#[derive(Clone)]
struct OriginState {
    port: u16,
    grants: Arc<Mutex<Grants>>,
}

async fn serve(
    State(state): State<OriginState>,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if method != Method::GET {
        let mut response = preview_reply(
            StatusCode::NOT_IMPLEMENTED,
            b"Unsupported method.".to_vec(),
            PLAIN_TYPE,
            state.port,
            "",
        );
        response
            .headers_mut()
            .insert(CONNECTION, HeaderValue::from_static("close"));
        return response;
    }
    let own = format!("127.0.0.1:{}", state.port);
    if headers.get(HOST).and_then(|value| value.to_str().ok()) != Some(own.as_str()) {
        return preview_reply(
            StatusCode::FORBIDDEN,
            b"Not a local preview address.".to_vec(),
            PLAIN_TYPE,
            state.port,
            "",
        );
    }
    let not_found = || {
        preview_reply(
            StatusCode::NOT_FOUND,
            b"Preview file not found.".to_vec(),
            PLAIN_TYPE,
            state.port,
            "",
        )
    };
    let decoded = percent_decode(uri.path());
    let parts: Vec<&str> = decoded.split('/').collect();
    let grant = parts.get(1).copied().unwrap_or_default();
    let relative = if parts.len() > 2 {
        &parts[2..]
    } else {
        &[][..]
    };
    let Some(root) = lock(&state.grants).root(grant) else {
        return not_found();
    };
    // Hidden folders may hold credentials, not page assets. Symlinks are rechecked after every change on disk.
    if relative.is_empty()
        || relative.iter().any(|part| {
            part.is_empty()
                || part.starts_with('.')
                || part.contains('\\')
                || part.chars().any(|c| (c as u32) < 32)
        })
    {
        return not_found();
    }
    let joined = relative
        .iter()
        .fold(root.clone(), |path, part| path.join(part));
    let Ok(path) = fs::canonicalize(joined) else {
        return not_found();
    };
    if path == root || !path.starts_with(&root) || !path.is_file() {
        return not_found();
    }
    let Some(kind) = asset_type(&extension(&path)) else {
        return not_found();
    };
    let Ok(metadata) = fs::metadata(&path) else {
        return not_found();
    };
    if metadata.len() > MAX_ASSET_BYTES as u64 {
        return asset_too_large(state.port);
    }
    let mut body = Vec::new();
    if fs::File::open(&path)
        .and_then(|stream| {
            stream
                .take(MAX_ASSET_BYTES as u64 + 1)
                .read_to_end(&mut body)
        })
        .is_err()
    {
        return not_found();
    }
    if body.len() > MAX_ASSET_BYTES {
        return asset_too_large(state.port);
    }
    preview_reply(StatusCode::OK, body, kind, state.port, grant)
}

fn asset_too_large(port: u16) -> Response {
    preview_reply(
        StatusCode::PAYLOAD_TOO_LARGE,
        b"This preview asset is too large.".to_vec(),
        PLAIN_TYPE,
        port,
        "",
    )
}

fn preview_reply(
    status: StatusCode,
    body: Vec<u8>,
    content_type: &'static str,
    port: u16,
    grant: &str,
) -> Response {
    let response = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .header(CONTENT_LENGTH, body.len())
        .header(ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(CONTENT_SECURITY_POLICY, preview_csp(port, grant))
        .body(Body::from(body))
        .expect("preview headers are valid");
    secured(response)
}

fn preview_csp(port: u16, grant: &str) -> String {
    let source = if grant.is_empty() {
        "'none'".to_owned()
    } else {
        format!("http://127.0.0.1:{port}/{grant}/")
    };
    format!(
        "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' {source}; \
style-src 'unsafe-inline' {source}; img-src data: blob: {source}; font-src data: {source}; \
media-src {source}; connect-src {source}; base-uri 'none'; form-action 'none'; object-src 'none'"
    )
}

fn asset_type(ext: &str) -> Option<&'static str> {
    match ext {
        ".html" | ".htm" => Some("text/html; charset=utf-8"),
        ".css" => Some("text/css; charset=utf-8"),
        ".js" | ".mjs" => Some("text/javascript; charset=utf-8"),
        ".json" => Some("application/json"),
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".gif" => Some("image/gif"),
        ".webp" => Some("image/webp"),
        ".svg" => Some("image/svg+xml"),
        ".ico" => Some("image/x-icon"),
        ".avif" => Some("image/avif"),
        ".woff" => Some("font/woff"),
        ".woff2" => Some("font/woff2"),
        ".ttf" => Some("font/ttf"),
        ".otf" => Some("font/otf"),
        ".mp4" => Some("video/mp4"),
        ".webm" => Some("video/webm"),
        ".mp3" => Some("audio/mpeg"),
        ".wav" => Some("audio/wav"),
        _ => None,
    }
}

/// Where a route finds a session's workdir and folder; a live controller can report its edited workdir.
pub trait SessionRoots: Send + Sync {
    fn roots(&self, id: &str) -> Option<Roots>;
}

/// Mount the session's linked-file previews, inline images, downloads and PDFs.
pub fn routes(sessions: Arc<dyn SessionRoots>, previews: Arc<HTMLPreviews>) -> Router<Arc<Hub>> {
    Router::new()
        .route("/api/sessions/{id}/file", get(file_image))
        .route("/api/sessions/{id}/file-info", get(file_info))
        .route("/api/sessions/{id}/file-preview", get(file_preview))
        .route("/api/sessions/{id}/download", get(file_download))
        .route("/api/sessions/{id}/pdf", get(file_pdf))
        .route("/api/sessions/{id}/file-action", post(file_action))
        .layer(Extension(Service { sessions, previews }))
}

/// Mount the routes for an explicit profile and fallback folder; supervisors and tests use this.
pub fn router_at(home: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> Router<Arc<Hub>> {
    let sessions: Arc<dyn SessionRoots> = Arc::new(DiskSessions {
        home: home.into(),
        fallback: cwd.into(),
    });
    routes(sessions, Arc::new(HTMLPreviews::new()))
}

/// The same routes for the profile `FREEHAND_HOME` names, with the server's own folder as the fallback.
pub fn router(hub: &Hub) -> Router<Arc<Hub>> {
    match crate::storage::home() {
        Ok(home) => router_at(home, hub.cwd()),
        Err(_) => Router::new(),
    }
}

#[derive(Clone)]
struct Service {
    sessions: Arc<dyn SessionRoots>,
    previews: Arc<HTMLPreviews>,
}

struct DiskSessions {
    home: PathBuf,
    fallback: PathBuf,
}

impl SessionRoots for DiskSessions {
    fn roots(&self, id: &str) -> Option<Roots> {
        if id.is_empty() || id.contains('/') || id == "." || id == ".." {
            return None;
        }
        let dir = self.home.join("sessions").join(id);
        if !dir.join("session.json").is_file() {
            return None;
        }
        let session = sessions::load(&dir).ok()?;
        let workdir = session
            .cwd()
            .filter(|cwd| !cwd.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.fallback.clone());
        Roots::new(&workdir, &dir).ok()
    }
}

async fn file_info(
    Extension(service): Extension<Service>,
    UrlPath(id): UrlPath<String>,
    uri: Uri,
) -> Response {
    match linked(&service, &id, &uri) {
        Ok(path) => json_value(
            StatusCode::OK,
            serde_json::to_value(info(&path)).expect("metadata serializes"),
        ),
        Err(response) => response,
    }
}

async fn file_preview(
    Extension(service): Extension<Service>,
    UrlPath(id): UrlPath<String>,
    uri: Uri,
) -> Response {
    let path = match linked(&service, &id, &uri) {
        Ok(path) => path,
        Err(response) => return response,
    };
    match preview(&path) {
        Ok(preview) => {
            let mut value = serde_json::to_value(&preview).expect("preview serializes");
            if preview.is_html() {
                let Ok(url) = service.previews.url(&path) else {
                    return error_value(Error::new(500, SERVER_ERROR));
                };
                value
                    .as_object_mut()
                    .expect("a preview is a JSON object")
                    .insert("preview_url".to_owned(), Value::String(url));
            }
            json_value(StatusCode::OK, value)
        }
        Err(error) => error_value(error),
    }
}

async fn file_download(
    Extension(service): Extension<Service>,
    UrlPath(id): UrlPath<String>,
    uri: Uri,
) -> Response {
    let path = match linked(&service, &id, &uri) {
        Ok(path) => path,
        Err(response) => return response,
    };
    match download(&path) {
        Ok(download) => {
            let mut response = reply(StatusCode::OK, download.body, download.content_type);
            response.headers_mut().insert(
                CONTENT_DISPOSITION,
                HeaderValue::from_str(&download.disposition)
                    .expect("an encoded name is a header value"),
            );
            response.headers_mut().insert(
                CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(download.csp),
            );
            response
        }
        Err(error) => error_value(error),
    }
}

async fn file_pdf(
    Extension(service): Extension<Service>,
    UrlPath(id): UrlPath<String>,
    uri: Uri,
) -> Response {
    let path = match linked(&service, &id, &uri) {
        Ok(path) => path,
        Err(response) => return response,
    };
    match pdf(&path) {
        Ok(body) => {
            let mut response = reply(StatusCode::OK, body, "application/pdf");
            response
                .headers_mut()
                .insert(CONTENT_DISPOSITION, HeaderValue::from_static("inline"));
            response
                .headers_mut()
                .insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(PDF_CSP));
            response
        }
        Err(error) => error_value(error),
    }
}

async fn file_image(
    Extension(service): Extension<Service>,
    UrlPath(id): UrlPath<String>,
    uri: Uri,
) -> Response {
    let missing = || error_value(Error::new(404, "No such image here."));
    let Some(roots) = service.sessions.roots(&id) else {
        return error_value(Error::new(404, "No such session."));
    };
    let raw = query_value(uri.query(), "path").unwrap_or_default();
    let path = raw.strip_prefix("file://").unwrap_or(&raw);
    let Ok(path) = roots.checked_path(path) else {
        return missing();
    };
    let Ok(file) = fs::File::open(path) else {
        return missing();
    };
    let too_large = || error_value(Error::new(413, "The image is too large to show."));
    let Ok(metadata) = file.metadata() else {
        return missing();
    };
    if metadata.len() > MAX_INLINE_IMAGE_BYTES {
        return too_large();
    }
    let mut file = file.take(MAX_INLINE_IMAGE_BYTES + 1);
    let mut body = Vec::new();
    if file.by_ref().take(12).read_to_end(&mut body).is_err() {
        return missing();
    }
    let kind = image_mime(&body);
    if kind.is_empty() {
        return error_value(Error::new(404, "That is not an image."));
    }
    if file.read_to_end(&mut body).is_err() {
        return missing();
    }
    if body.len() as u64 > MAX_INLINE_IMAGE_BYTES {
        return too_large();
    }
    reply(StatusCode::OK, body, kind)
}

/// `POST /api/sessions/<id>/file-action`: reveal, open, preview, open in a browser or an editor.
async fn file_action(
    Extension(service): Extension<Service>,
    UrlPath(id): UrlPath<String>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let fields = match super::http::read_json(&parts.headers, body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let Some(roots) = service.sessions.roots(&id) else {
        return error_value(Error::new(404, "No such session."));
    };
    let raw = fields.get("path").and_then(Value::as_str).unwrap_or("");
    let path = match roots.resolve(raw) {
        Ok(path) => path,
        Err(error) => return error_value(error),
    };
    let action = fields.get("action").and_then(Value::as_str).unwrap_or("");
    let mut browser_url = String::new();
    if action == "browser" && HTML_FILES.contains(&extension(&path).as_str()) {
        match service.previews.url(&path) {
            Ok(url) => browser_url = url,
            Err(_) => return error_value(Error::new(500, SERVER_ERROR)),
        }
    }
    let editor = fields
        .get("editor")
        .and_then(Value::as_str)
        .unwrap_or("code");
    match act(&path, action, &browser_url, editor).await {
        Ok(()) => json_value(StatusCode::OK, serde_json::json!({"ok": true})),
        Err(error) => error_value(error),
    }
}

/// The argv a file action runs, after the same validation as `server.linked_file_action`.
pub fn action_argv(
    path: &Path,
    action: &str,
    browser_url: &str,
    editor: &str,
) -> Result<Vec<String>, Error> {
    let file = info(path);
    if !["open", "reveal", "preview", "browser", "editor"].contains(&action) {
        return Err(Error::new(400, "Unknown file action."));
    }
    if action == "open" && !file.can_open {
        return Err(Error::new(
            415,
            "This type of file is not opened automatically. Use Show in folder or Download instead.",
        ));
    }
    if action == "preview" && !file.can_preview {
        return Err(Error::new(
            415,
            "Preview is available for PDFs and images on macOS.",
        ));
    }
    if action == "browser" && (!file.can_browse || browser_url.is_empty()) {
        return Err(Error::new(
            415,
            "Open in browser is available for HTML pages.",
        ));
    }
    if action == "editor"
        && (!file.can_edit || !["code", "cursor", "windsurf", "zed"].contains(&editor))
    {
        return Err(Error::new(
            415,
            "Choose a supported editor and a text or code file.",
        ));
    }
    let path = path.to_string_lossy().into_owned();
    let target = if action == "browser" {
        browser_url
    } else {
        &path
    };
    let argv = if action == "editor" {
        let apps = [
            ("code", "Visual Studio Code"),
            ("cursor", "Cursor"),
            ("windsurf", "Windsurf"),
            ("zed", "Zed"),
        ];
        let app = apps
            .iter()
            .find(|(name, _)| *name == editor)
            .map(|(_, app)| *app)
            .unwrap_or("Visual Studio Code");
        if cfg!(target_os = "macos") {
            vec!["/usr/bin/open", "-a", app, path.as_str()]
        } else {
            vec![editor, path.as_str()]
        }
    } else if cfg!(target_os = "macos") {
        match action {
            "reveal" => vec!["/usr/bin/open", "-R", target],
            "preview" => vec!["/usr/bin/open", "-a", "Preview", target],
            _ => vec!["/usr/bin/open", target],
        }
    } else if cfg!(target_os = "windows") && action == "reveal" {
        vec!["explorer.exe", "/select,", target]
    } else {
        let parent = path
            .rsplit_once('/')
            .map(|(parent, _)| parent)
            .filter(|parent| !parent.is_empty())
            .unwrap_or(&path);
        match action {
            "reveal" => vec!["xdg-open", parent],
            _ => vec!["xdg-open", target],
        }
    };
    Ok(argv.into_iter().map(str::to_owned).collect())
}

/// Run one file action; the system application is started with an absolute argv and a short timeout.
pub async fn act(path: &Path, action: &str, browser_url: &str, editor: &str) -> Result<(), Error> {
    let argv = action_argv(path, action, browser_url, editor)?;
    let mut command = tokio::process::Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match tokio::time::timeout(Duration::from_secs(10), command.status()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(_)) => Err(Error::new(
            409,
            "The system could not open this file. Check that a suitable application is installed.",
        )),
        _ => Err(Error::new(
            409,
            "The system could not open this file. Use Download or Copy path instead.",
        )),
    }
}

fn linked(service: &Service, id: &str, uri: &Uri) -> Result<PathBuf, Response> {
    let roots = service
        .sessions
        .roots(id)
        .ok_or_else(|| error_value(Error::new(404, "No such session.")))?;
    let raw = query_value(uri.query(), "path").unwrap_or_default();
    roots.resolve(&raw).map_err(error_value)
}

fn json_value(status: StatusCode, value: Value) -> Response {
    let body = serde_json::to_vec(&value).expect("boundary payloads are serializable");
    reply(status, body, JSON_TYPE)
}

fn error_value(error: Error) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_value(status, error.payload())
}

fn reply(status: StatusCode, body: Vec<u8>, content_type: &'static str) -> Response {
    let response = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .header(CONTENT_LENGTH, body.len())
        .body(Body::from(body))
        .expect("boundary headers are valid");
    secured(response)
}

fn secured(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers
        .entry(CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    headers
        .entry(X_CONTENT_TYPE_OPTIONS)
        .or_insert(HeaderValue::from_static("nosniff"));
    headers
        .entry(REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("no-referrer"));
    response
}

fn query_value(query: Option<&str>, name: &str) -> Option<String> {
    for pair in query?.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if !value.is_empty() && query_decode(key) == name {
            return Some(query_decode(value));
        }
    }
    None
}

/// `parse_qs` form decoding: `+` is a space, then the same percent escapes as a path.
fn query_decode(text: &str) -> String {
    percent_decode(&text.replace('+', " "))
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|ext| format!(".{}", ext.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default()
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // The same real-user check as `os.access`; mode bits alone would ignore who owns the file.
        unsafe { libc::access(name.as_ptr(), libc::X_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        true
    }
}

fn settled(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).or_else(|_| std::path::absolute(path))
}

fn has_scheme(text: &str) -> bool {
    let Some(colon) = text.find(':') else {
        return false;
    };
    let scheme = &text[..colon];
    !scheme.is_empty()
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn windows_drive(text: &str) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let bytes = text.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

fn file_url_path(text: &str) -> Option<String> {
    let rest = &text[5..];
    let (authority, path) = if let Some(after) = rest.strip_prefix("//") {
        match after.find('/') {
            Some(index) => (&after[..index], &after[index..]),
            None => (after, ""),
        }
    } else {
        ("", rest)
    };
    if authority.contains('[') {
        let (Some(open), Some(close)) = (authority.find('['), authority.find(']')) else {
            return None;
        };
        if open > close {
            return None;
        }
    }
    if !(authority.is_empty() || authority == "localhost") || !path.starts_with('/') {
        return None;
    }
    Some(strip_url_tail(path))
}

fn strip_url_tail(path: &str) -> String {
    let end = path.find(['?', '#']).unwrap_or(path.len());
    path[..end].to_owned()
}

fn expanduser(text: &str) -> PathBuf {
    // shortcut: `~user` is left unexpanded; upgrade when a real link names another account's home.
    if text == "~" {
        return home_dir();
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(text)
}

fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            out.push(high << 4 | low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn quote_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `csv.reader` over the text already decoded as UTF-8; rows past 1000 and fields past 100 are dropped,
/// and a field past CPython's default 128 KB limit is the one parse error the Python route reports.
fn parse_delimited(text: &str, delimiter: char) -> Result<Vec<Vec<String>>, ()> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut field_len = 0_usize;
    let mut quoted = false;
    let mut any = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    push_csv_char(&mut field, '"', &mut field_len)?;
                } else {
                    quoted = false;
                }
            } else {
                push_csv_char(&mut field, c, &mut field_len)?;
            }
        } else if c == '"' && field.is_empty() {
            quoted = true;
            any = true;
        } else if c == delimiter {
            push_field(&mut row, &mut field);
            field_len = 0;
            any = true;
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if any || !row.is_empty() {
                push_field(&mut row, &mut field);
                rows.push(std::mem::take(&mut row));
                if rows.len() > 1000 {
                    return Ok(rows);
                }
            }
            field_len = 0;
            any = false;
        } else {
            push_csv_char(&mut field, c, &mut field_len)?;
            any = true;
        }
    }
    if any || !row.is_empty() {
        push_field(&mut row, &mut field);
        rows.push(row);
    }
    Ok(rows)
}

fn push_csv_char(field: &mut String, c: char, length: &mut usize) -> Result<(), ()> {
    field.push(c);
    *length += 1;
    if *length > CSV_FIELD_LIMIT {
        return Err(());
    }
    Ok(())
}

fn push_field(row: &mut Vec<String>, field: &mut String) {
    if row.len() < 100 {
        row.push(std::mem::take(field));
    } else {
        field.clear();
    }
}

fn grant_token() -> io::Result<String> {
    let mut bytes = [0_u8; 24];
    // The project targets Unix already; this is the same std-only secret source as `web::random_token`.
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn touch(root: &Path, name: &str, body: &[u8]) -> PathBuf {
        let path = root.join(name);
        fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn percent_decoding_keeps_bad_escapes_and_replaces_bad_utf8() {
        assert_eq!(
            percent_decode("site/%E9%A1%B5%20#1.HTML"),
            "site/页 #1.HTML"
        );
        assert_eq!(percent_decode("%2e%2e/outside.css"), "../outside.css");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%ZZ"), "%ZZ");
        assert_eq!(percent_decode("%FF"), "\u{fffd}");
    }

    #[test]
    fn file_urls_accept_only_local_absolute_paths() {
        assert_eq!(
            file_url_path("file:///tmp/review.pdf").as_deref(),
            Some("/tmp/review.pdf")
        );
        assert_eq!(
            file_url_path("file://localhost/tmp/a?x#y").as_deref(),
            Some("/tmp/a")
        );
        assert_eq!(file_url_path("file:review.txt"), None);
        assert_eq!(file_url_path("file://remote/etc/hosts"), None);
        assert_eq!(file_url_path("file://[bad/a.pdf"), None);
    }

    #[test]
    fn csv_reader_handles_quotes_newlines_and_caps() {
        assert_eq!(
            parse_delimited("a,b\nc,d\n", ',').unwrap(),
            vec![vec!["a", "b"], vec!["c", "d"]]
        );
        assert_eq!(parse_delimited("", ',').unwrap(), Vec::<Vec<String>>::new());
        assert_eq!(
            parse_delimited("\n\n", ',').unwrap(),
            Vec::<Vec<String>>::new()
        );
        assert_eq!(parse_delimited(",\n", ',').unwrap(), vec![vec!["", ""]]);
        assert_eq!(
            parse_delimited("\"a,b\",\"x\"\"y\"\n", ',').unwrap(),
            vec![vec!["a,b", "x\"y"]]
        );
        assert_eq!(
            parse_delimited("\"a\nb\",c\r\n", ',').unwrap(),
            vec![vec!["a\nb", "c"]]
        );
        let wide: Vec<String> = (0..101).map(|index| index.to_string()).collect();
        for text in [wide.join(","), wide.join(",") + "\n"] {
            assert_eq!(
                parse_delimited(&text, ',').unwrap().first().unwrap().len(),
                100
            );
        }
        assert_eq!(
            parse_delimited(&"x\n".repeat(1001), ',').unwrap().len(),
            1001
        );
        let huge = "a".repeat(CSV_FIELD_LIMIT + 1);
        assert!(parse_delimited(&huge, ',').is_err());
    }

    #[test]
    fn action_commands_follow_the_type_allowlist() {
        let root = tempfile::tempdir().unwrap();
        let note = touch(root.path(), "note.txt", b"text");
        let page = touch(root.path(), "index.html", b"<h1>hi</h1>");
        let script = touch(root.path(), "run.sh", b"echo hi\n");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let reveal = action_argv(&note, "reveal", "", "code").unwrap();
        let expected = if cfg!(target_os = "macos") {
            vec!["/usr/bin/open", "-R", note.to_str().unwrap()]
        } else if cfg!(target_os = "windows") {
            vec!["explorer.exe", "/select,", note.to_str().unwrap()]
        } else {
            vec!["xdg-open", root.path().to_str().unwrap()]
        };
        assert_eq!(reveal, expected);
        assert_eq!(
            action_argv(&script, "open", "", "code").unwrap_err().status,
            415
        );
        assert_eq!(
            action_argv(&note, "run", "", "code").unwrap_err().status,
            400
        );
        assert_eq!(
            action_argv(&page, "browser", "", "code")
                .unwrap_err()
                .status,
            415
        );
        assert_eq!(
            action_argv(&page, "browser", "http://127.0.0.1:9/preview", "code").unwrap()[0],
            if cfg!(target_os = "macos") {
                "/usr/bin/open"
            } else {
                "xdg-open"
            }
        );
        assert_eq!(
            action_argv(&note, "editor", "", "vim").unwrap_err().status,
            415
        );
        let editor = action_argv(&note, "editor", "", "code").unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(editor[..3], ["/usr/bin/open", "-a", "Visual Studio Code"]);
        } else {
            assert_eq!(editor[0], "code");
        }
        assert!(action_argv(&script, "reveal", "", "code").is_ok());
    }

    #[test]
    fn metadata_marks_extensions_and_executables() {
        let root = tempfile::tempdir().unwrap();
        let pdf = touch(root.path(), "review.PDF", b"%PDF-1.4");
        let page = touch(root.path(), "index.html", b"<h1>hi</h1>");
        let script = touch(root.path(), "notes.txt", b"text");
        let exec = touch(root.path(), "exec.pdf", b"%PDF-1.4");
        fs::set_permissions(&exec, fs::Permissions::from_mode(0o755)).unwrap();
        let makefile = touch(root.path(), "Makefile", b"all:\n");

        let pdf_info = info(&pdf);
        assert!(pdf_info.can_open && !pdf_info.can_browse && !pdf_info.can_edit);
        assert_eq!(pdf_info.can_preview, cfg!(target_os = "macos"));
        assert_eq!(
            pdf_info.reveal_label,
            if cfg!(target_os = "macos") {
                "Show in Finder"
            } else {
                "Show in folder"
            }
        );
        let page_info = info(&page);
        assert!(!page_info.can_open && page_info.can_browse && page_info.can_edit);
        assert!(!page_info.can_preview);
        assert!(info(&script).can_edit && info(&script).can_open);
        assert!(!info(&exec).can_open && !info(&exec).can_preview);
        assert!(info(&makefile).can_edit);
    }

    #[test]
    fn resolution_accepts_the_workdir_and_refuses_symlink_escapes() {
        let project = tempfile::tempdir().unwrap();
        let session = tempfile::tempdir().unwrap();
        let document = touch(project.path(), "note.txt", b"inside");
        let outside = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        std::os::unix::fs::symlink(&outside, project.path().join("escape.txt")).unwrap();
        let roots = Roots::new(project.path(), session.path()).unwrap();

        assert_eq!(
            roots.resolve("note.txt").unwrap(),
            document.canonicalize().unwrap()
        );
        assert_eq!(
            roots
                .resolve(&format!("file://{}", document.to_string_lossy()))
                .unwrap(),
            document.canonicalize().unwrap()
        );
        assert_eq!(
            roots.resolve(&document.to_string_lossy()).unwrap(),
            document.canonicalize().unwrap()
        );
        assert_eq!(roots.resolve("escape.txt").unwrap_err().status, 404);
        assert_eq!(
            roots
                .resolve(&outside.to_string_lossy())
                .unwrap_err()
                .status,
            404
        );
        assert_eq!(roots.resolve("").unwrap_err().status, 400);
        assert_eq!(
            roots
                .resolve("https://example.test/a.pdf")
                .unwrap_err()
                .status,
            400
        );
        assert_eq!(
            roots.resolve("file://remote/etc/hosts").unwrap_err().status,
            400
        );
        assert_eq!(roots.resolve("a%00.txt").unwrap_err().status, 400);
        assert_eq!(roots.resolve("missing.txt").unwrap_err().status, 404);
    }
}
