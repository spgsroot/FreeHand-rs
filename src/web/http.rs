//! Request authentication and response policy for the `freehand web` origin.
//!
//! Every request, including routes a later service mounts on [`router`], passes the same guard:
//! the Host header is exactly `127.0.0.1:<port>` or `localhost:<port>`, an Origin header is one of
//! those two loopback origins (a Host spelling and an Origin spelling need not agree), a changing
//! request is `application/json`, and the token matches either the port-scoped cookie or a Bearer
//! header. `GET /?token=...` is the one exception: it checks Host and token, ignores Origin, and
//! redirects into the port-scoped `HttpOnly; SameSite=Strict` cookie.
//!
//! Replies always carry `Cache-Control: no-store`, `X-Content-Type-Options: nosniff` and
//! `Referrer-Policy: no-referrer`; forbidden changes and unread bodies close the connection.
//! Hyper rejects a malformed `Content-Length` before this module runs, rather than returning the
//! legacy server's JSON 400.
//!
//! [`PAGE_CSP`] is the shared policy for the page assets and data routes.

use std::io;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, HOST, LOCATION,
    ORIGIN, REFERRER_POLICY, SET_COOKIE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use serde::Serialize;
use serde_json::Value;
use subtle::ConstantTimeEq;

use crate::web::{BODY_MAX, Hub};

const JSON_TYPE: &str = "application/json; charset=utf-8";
const PLAIN_TYPE: &str = "text/plain; charset=utf-8";

const PAGE_FORBIDDEN: &str =
    "Open Freehand with the address `freehand web` printed; this one carries no sign-in.\n";
const CHANGE_FORBIDDEN: &str = "This request did not come from Freehand's own page.";
const LINK_FORBIDDEN: &str = "This link is not valid for the running server.\n";

/// The baseline policy for documents served from this origin.
pub const PAGE_CSP: &str = "default-src 'self'; img-src 'self' data: blob: \
https://www.google.com https://*.gstatic.com; frame-src 'self' blob: http://localhost:* \
http://127.0.0.1:*; frame-ancestors 'none'";

#[derive(Serialize)]
struct Ping {
    build: String,
    version: &'static str,
    busy: bool,
    pid: u32,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: &'a str,
    code: &'a str,
}

#[derive(Serialize)]
struct OkBody {
    ok: bool,
}

/// Mount all caller routes before applying the authorization and response-header layers.
pub fn router(hub: Arc<Hub>, routes: Router<Arc<Hub>>) -> Router {
    routes
        .fallback(handle)
        .layer(middleware::from_fn_with_state(hub.clone(), guard))
        .layer(middleware::map_response(security_headers))
        .with_state(hub)
}

async fn security_headers(mut response: Response) -> Response {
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

async fn guard(State(hub): State<Arc<Hub>>, request: Request<Body>, next: Next) -> Response {
    hub.touch();
    if request.method() == Method::GET
        && request.uri().path() == "/"
        && let Some(given) = query_value(request.uri().query(), "token")
    {
        return bootstrap(&hub, request.headers(), &given);
    }
    let changing = request.method() != Method::GET;
    if !allowed(&hub, request.headers(), changing) {
        return if changing {
            closed(error(StatusCode::FORBIDDEN, CHANGE_FORBIDDEN, "forbidden"))
        } else {
            reply(
                StatusCode::FORBIDDEN,
                PAGE_FORBIDDEN.as_bytes().to_vec(),
                PLAIN_TYPE,
            )
        };
    }
    next.run(request).await
}

fn allowed(hub: &Hub, headers: &HeaderMap, changing: bool) -> bool {
    let origins = own_origins(hub.port());
    let host = header(headers, HOST).unwrap_or_default();
    if !origins.contains(&format!("http://{host}")) {
        return false;
    }
    if let Some(origin) = headers.get(ORIGIN) {
        match origin.to_str() {
            Ok(origin) if origins.iter().any(|own| own == origin) => {}
            _ => return false,
        }
    }
    if changing
        && header(headers, CONTENT_TYPE)
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            != "application/json"
    {
        return false;
    }
    let mut given = String::new();
    if let Some(cookie) = header(headers, COOKIE) {
        for part in cookie.split(';') {
            let part = part.trim();
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            if name == cookie_name(hub.port()) {
                given = value.to_string();
            }
        }
    }
    if let Some(bearer) = header(headers, AUTHORIZATION).and_then(|h| h.strip_prefix("Bearer ")) {
        given = bearer.to_string();
    }
    bool::from(given.as_bytes().ct_eq(hub.token().as_bytes()))
}

fn bootstrap(hub: &Hub, headers: &HeaderMap, given: &str) -> Response {
    let host = header(headers, HOST).unwrap_or_default();
    let host_ok = own_origins(hub.port()).contains(&format!("http://{host}"));
    if !(host_ok && bool::from(given.as_bytes().ct_eq(hub.token().as_bytes()))) {
        return reply(
            StatusCode::FORBIDDEN,
            LINK_FORBIDDEN.as_bytes().to_vec(),
            PLAIN_TYPE,
        );
    }
    let mut response = reply(StatusCode::SEE_OTHER, Vec::new(), PLAIN_TYPE);
    response
        .headers_mut()
        .insert(LOCATION, HeaderValue::from_static("/"));
    let cookie = format!(
        "{}={}; HttpOnly; SameSite=Strict; Path=/",
        cookie_name(hub.port()),
        hub.token()
    );
    response.headers_mut().insert(
        SET_COOKIE,
        HeaderValue::from_str(&cookie).expect("a URL-safe token makes a valid cookie"),
    );
    response
}

fn own_origins(port: u16) -> [String; 2] {
    [
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
    ]
}

fn cookie_name(port: u16) -> String {
    format!("freehand_token_{port}")
}

fn header(headers: &HeaderMap, name: axum::http::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// `parse_qs` drops blank values; the first occurrence of `token` wins.
pub(super) fn query_value(query: Option<&str>, name: &str) -> Option<String> {
    for pair in query?.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if !value.is_empty() && decode_component(key) == name {
            return Some(decode_component(value));
        }
    }
    None
}

fn decode_component(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => match (hex(bytes[index + 1]), hex(bytes[index + 2]))
            {
                (Some(high), Some(low)) => {
                    out.push(high << 4 | low);
                    index += 3;
                }
                _ => {
                    out.push(b'%');
                    index += 1;
                }
            },
            byte => {
                out.push(byte);
                index += 1;
            }
        }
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

async fn handle(State(hub): State<Arc<Hub>>, request: Request<Body>) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let (parts, body) = request.into_parts();
    match (method.as_str(), path.as_str()) {
        ("GET", "/api/ping") => json(
            StatusCode::OK,
            &Ping {
                build: hub.build(),
                version: env!("CARGO_PKG_VERSION"),
                busy: hub.busy() || hub.terminals_running(),
                pid: std::process::id(),
            },
        ),
        ("POST", "/api/shutdown") => shutdown(&hub, &parts.headers, body).await,
        _ => {
            // Validate malformed POST bodies before returning not found, as older clients expect.
            if method == Method::POST
                && let Err(response) = read_json(&parts.headers, body).await
            {
                return *response;
            }
            not_found()
        }
    }
}

async fn shutdown(hub: &Hub, headers: &HeaderMap, body: Body) -> Response {
    if let Err(response) = read_json(headers, body).await {
        return *response;
    }
    let Some(callback) = hub.on_shutdown() else {
        return not_found();
    };
    if hub.busy() || hub.terminals_running() {
        return error(StatusCode::CONFLICT, "Something is running here.", "error");
    }
    callback();
    json(StatusCode::OK, &OkBody { ok: true })
}

/// Read the declared length like `Handler.body`: absent means `{}`, and only a JSON object passes.
pub(super) async fn read_json(
    headers: &HeaderMap,
    body: Body,
) -> Result<serde_json::Map<String, Value>, Box<Response>> {
    let Some(raw_length) = header(headers, CONTENT_LENGTH) else {
        return Ok(serde_json::Map::new());
    };
    let Ok(length) = raw_length.trim().parse::<u64>() else {
        return Err(Box::new(closed(error(
            StatusCode::BAD_REQUEST,
            "Invalid Content-Length header.",
            "error",
        ))));
    };
    if length > BODY_MAX as u64 {
        return Err(Box::new(closed(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "The request is too large.",
            "error",
        ))));
    }
    if length == 0 {
        return Ok(serde_json::Map::new());
    }
    let Ok(bytes) = to_bytes(body, length as usize).await else {
        return Err(Box::new(closed(error(
            StatusCode::BAD_REQUEST,
            "The request body is not JSON.",
            "error",
        ))));
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(fields)) => Ok(fields),
        Ok(_) => Err(Box::new(closed(error(
            StatusCode::BAD_REQUEST,
            "The request body must be a JSON object.",
            "error",
        )))),
        Err(_) => Err(Box::new(closed(error(
            StatusCode::BAD_REQUEST,
            "The request body is not JSON.",
            "error",
        )))),
    }
}

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "Not found.", "error")
}

pub(super) fn json(status: StatusCode, payload: &impl Serialize) -> Response {
    let mut serializer = serde_json::Serializer::with_formatter(Vec::new(), PythonFormatter);
    payload
        .serialize(&mut serializer)
        .expect("boundary payloads are serializable");
    reply(status, serializer.into_inner(), JSON_TYPE)
}

/// Keep the legacy JSON wire format, including spaces in the body and its Content-Length.
pub(super) struct PythonFormatter;

impl serde_json::ser::Formatter for PythonFormatter {
    fn begin_array_value<W>(&mut self, writer: &mut W, first: bool) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W>(&mut self, writer: &mut W, first: bool) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        writer.write_all(b": ")
    }
}

pub(super) fn error(status: StatusCode, message: &str, code: &str) -> Response {
    json(
        status,
        &ErrorBody {
            error: message,
            code,
        },
    )
}

pub(super) fn reply(status: StatusCode, body: Vec<u8>, content_type: &'static str) -> Response {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .header(CONTENT_LENGTH, body.len())
        .body(Body::from(body))
        .expect("boundary headers are valid")
}

/// A refused change or an unread body cannot carry another request on the same connection.
fn closed(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(CONNECTION, HeaderValue::from_static("close"));
    response
}

#[cfg(test)]
mod tests {
    // The host/origin and token redirect fixtures were captured from the legacy server at 024c3fa.
    // Hyper rejects malformed and negative Content-Length before the service with a bare 400.
    use super::{CHANGE_FORBIDDEN, JSON_TYPE, LINK_FORBIDDEN, PAGE_FORBIDDEN, PLAIN_TYPE};
    use crate::web::{Hub, make_server};
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread::JoinHandle;
    use std::time::Duration;

    struct Running {
        _dir: tempfile::TempDir,
        addr: SocketAddr,
        port: u16,
        token: String,
        hub: Arc<Hub>,
        stop: Option<tokio::sync::oneshot::Sender<()>>,
        thread: Option<JoinHandle<()>>,
    }

    impl Running {
        fn start() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let server = make_server(dir.path(), 0).unwrap();
            let addr = server.local_addr().unwrap();
            let port = server.port();
            let token = server.hub().token().to_owned();
            let hub = server.hub().clone();
            let (stop, stopped) = tokio::sync::oneshot::channel();
            let thread = std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .build()
                    .unwrap();
                let routes = axum::Router::new().route(
                    "/api/mounted",
                    axum::routing::get(|| async { "mounted route" }),
                );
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
                hub,
                stop: Some(stop),
                thread: Some(thread),
            }
        }

        fn host(&self) -> String {
            format!("127.0.0.1:{}", self.port)
        }

        fn get(&self, path: &str) -> Ask {
            Ask::get(path).host(self.host()).bearer(&self.token)
        }

        fn post(&self, path: &str, body: &[u8]) -> Ask {
            Ask::post(path, body).host(self.host()).bearer(&self.token)
        }

        fn ask(&self, ask: Ask) -> Observed {
            let mut stream = TcpStream::connect(self.addr).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut raw = format!("{} {} HTTP/1.1\r\n", ask.method, ask.path);
            for (name, value) in [
                ("Host", ask.host),
                ("Origin", ask.origin),
                ("Authorization", ask.authorization),
                ("Cookie", ask.cookie),
                ("Content-Type", ask.content_type),
                ("Content-Length", ask.content_length),
            ] {
                if let Some(value) = value {
                    raw.push_str(&format!("{name}: {value}\r\n"));
                }
            }
            raw.push_str("\r\n");
            let mut bytes = raw.into_bytes();
            bytes.extend_from_slice(&ask.body);
            stream.write_all(&bytes).unwrap();
            parse(&read_response(&mut stream))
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

    struct Ask {
        method: &'static str,
        path: String,
        host: Option<String>,
        origin: Option<String>,
        authorization: Option<String>,
        cookie: Option<String>,
        content_type: Option<String>,
        content_length: Option<String>,
        body: Vec<u8>,
    }

    impl Ask {
        fn get(path: &str) -> Self {
            Self {
                method: "GET",
                path: path.to_owned(),
                host: None,
                origin: None,
                authorization: None,
                cookie: None,
                content_type: None,
                content_length: None,
                body: Vec::new(),
            }
        }

        fn post(path: &str, body: &[u8]) -> Self {
            Self {
                method: "POST",
                path: path.to_owned(),
                host: None,
                origin: None,
                authorization: None,
                cookie: None,
                content_type: Some("application/json".to_owned()),
                content_length: Some(body.len().to_string()),
                body: body.to_vec(),
            }
        }

        fn host(mut self, host: impl Into<String>) -> Self {
            self.host = Some(host.into());
            self
        }

        fn origin(mut self, origin: impl Into<String>) -> Self {
            self.origin = Some(origin.into());
            self
        }

        fn bearer(mut self, token: &str) -> Self {
            self.authorization = Some(format!("Bearer {token}"));
            self
        }

        fn cookie(mut self, cookie: impl Into<String>) -> Self {
            self.cookie = Some(cookie.into());
            self
        }

        fn content_type(mut self, content_type: impl Into<String>) -> Self {
            self.content_type = Some(content_type.into());
            self
        }

        fn without_content_type(mut self) -> Self {
            self.content_type = None;
            self
        }

        fn content_length(mut self, length: impl Into<String>) -> Self {
            self.content_length = Some(length.into());
            self
        }

        fn without_content_length(mut self) -> Self {
            self.content_length = None;
            self
        }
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

        fn expect_security_headers(&self, content_type: &str) {
            assert_eq!(self.header("content-type"), Some(content_type));
            assert_eq!(self.header("cache-control"), Some("no-store"));
            assert_eq!(self.header("x-content-type-options"), Some("nosniff"));
            assert_eq!(self.header("referrer-policy"), Some("no-referrer"));
            let length = self.body.len().to_string();
            assert_eq!(self.header("content-length"), Some(length.as_str()));
        }
    }

    fn read_response(stream: &mut TcpStream) -> Vec<u8> {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 4096];
        let end = loop {
            if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
            let read = stream.read(&mut chunk).unwrap();
            assert!(read > 0, "connection closed before the response headers");
            buffer.extend_from_slice(&chunk[..read]);
        };
        let head = String::from_utf8_lossy(&buffer[..end]).to_ascii_lowercase();
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .expect("every boundary reply carries Content-Length")
            .trim()
            .parse::<usize>()
            .unwrap();
        while buffer.len() < end + length {
            let read = stream.read(&mut chunk).unwrap();
            assert!(read > 0, "connection closed before the declared body");
            buffer.extend_from_slice(&chunk[..read]);
        }
        buffer.truncate(end + length);
        buffer
    }

    fn parse(raw: &[u8]) -> Observed {
        let end = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap()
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

    fn expected_error(message: &str, code: &str) -> Value {
        serde_json::json!({ "error": message, "code": code })
    }

    #[test]
    fn a_mounted_route_has_the_same_authorization_and_response_headers() {
        let run = Running::start();
        let denied = run.ask(Ask::get("/api/mounted").host(run.host()));
        assert_eq!(denied.status, 403);
        assert_eq!(denied.text(), PAGE_FORBIDDEN);

        let allowed = run.ask(run.get("/api/mounted"));
        assert_eq!(allowed.status, 200);
        assert_eq!(allowed.text(), "mounted route");
        allowed.expect_security_headers(PLAIN_TYPE);
    }

    #[test]
    fn answers_authenticated_ping_for_both_loopback_spellings_and_own_origins() {
        let run = Running::start();
        run.hub.set_build("build-parity");
        let origins = [
            None,
            Some(format!("http://127.0.0.1:{}", run.port)),
            Some(format!("http://localhost:{}", run.port)),
        ];
        for host in [
            format!("127.0.0.1:{}", run.port),
            format!("localhost:{}", run.port),
        ] {
            for origin in &origins {
                let mut ask = run.get("/api/ping").host(host.clone());
                if let Some(origin) = origin {
                    ask = ask.origin(origin.clone());
                }
                let observed = run.ask(ask);
                assert_eq!(observed.status, 200, "host {host}, origin {origin:?}");
                observed.expect_security_headers(JSON_TYPE);
                assert_eq!(
                    observed.text(),
                    format!(
                        "{{\"build\": \"build-parity\", \"version\": \"{}\", \"busy\": false, \"pid\": {}}}",
                        env!("CARGO_PKG_VERSION"),
                        std::process::id()
                    )
                );
                assert_eq!(
                    observed.json(),
                    serde_json::json!({
                        "build": "build-parity",
                        "version": env!("CARGO_PKG_VERSION"),
                        "busy": false,
                        "pid": std::process::id(),
                    })
                );
                assert_eq!(observed.header("location"), None);
                assert_eq!(observed.header("set-cookie"), None);
                assert_eq!(observed.header("content-security-policy"), None);
            }
        }
        let unknown = run.ask(run.get("/api/state"));
        assert_eq!(unknown.status, 404);
        unknown.expect_security_headers(JSON_TYPE);
        assert_eq!(unknown.json(), expected_error("Not found.", "error"));

        run.hub.set_busy(true);
        let busy = run.ask(run.get("/api/ping"));
        assert_eq!(busy.json()["busy"], true);
        run.hub.set_busy(false);
    }

    #[test]
    fn ordinary_get_needs_an_exact_host_own_origin_and_the_token() {
        let run = Running::start();
        let own_cookie = format!("freehand_token_{}={}", run.port, run.token);
        let mut cases: Vec<(String, Ask)> = Vec::new();
        cases.push((
            "host missing".to_owned(),
            Ask::get("/api/ping").bearer(&run.token),
        ));
        for host in [
            "evil.example:80".to_owned(),
            "127.0.0.1".to_owned(),
            format!("[::1]:{}", run.port),
            format!("127.0.0.1:{}.evil", run.port),
            format!("LOCALHOST:{}", run.port),
        ] {
            cases.push((format!("host {host}"), run.get("/api/ping").host(&host)));
        }
        cases.push((
            "origin evil".to_owned(),
            run.get("/api/ping").origin("https://evil.example"),
        ));
        cases.push((
            "origin null".to_owned(),
            run.get("/api/ping").origin("null"),
        ));
        cases.push((
            "origin other port".to_owned(),
            run.get("/api/ping").origin("http://127.0.0.1:1"),
        ));
        cases.push((
            "no token".to_owned(),
            Ask::get("/api/ping").host(run.host()),
        ));
        cases.push((
            "wrong token".to_owned(),
            Ask::get("/api/ping").host(run.host()).bearer("wrong"),
        ));
        cases.push((
            "other port cookie".to_owned(),
            Ask::get("/api/ping")
                .host(run.host())
                .cookie(format!("freehand_token_1={}", run.token)),
        ));
        cases.push((
            "wrong bearer overrides a good cookie".to_owned(),
            Ask::get("/api/ping")
                .host(run.host())
                .cookie(&own_cookie)
                .bearer("wrong"),
        ));
        cases.push((
            "cookie value dropped by a later bare name".to_owned(),
            Ask::get("/api/ping").host(run.host()).cookie(format!(
                "freehand_token_{}={}; freehand_token_{}",
                run.port, run.token, run.port
            )),
        ));
        for (name, ask) in cases {
            let observed = run.ask(ask);
            assert_eq!(observed.status, 403, "{name}");
            observed.expect_security_headers(PLAIN_TYPE);
            assert_eq!(observed.text(), PAGE_FORBIDDEN, "{name}");
            assert_eq!(observed.header("set-cookie"), None, "{name}");
        }

        let observed = run.ask(Ask::get("/api/ping").host(run.host()).cookie(own_cookie));
        assert_eq!(observed.status, 200);
        let overridden = run.ask(
            Ask::get("/api/ping")
                .host(run.host())
                .cookie(format!("freehand_token_{}=wrong", run.port))
                .bearer(&run.token),
        );
        assert_eq!(overridden.status, 200);
    }

    #[test]
    fn ordinary_post_checks_host_origin_content_type_and_token_before_the_route() {
        let run = Running::start();
        let valid = [
            run.post("/api/shutdown", b"{}"),
            run.post("/api/shutdown", b"{}")
                .host(format!("localhost:{}", run.port))
                .origin(format!("http://127.0.0.1:{}", run.port)),
            run.post("/api/shutdown", b"{}")
                .origin(format!("http://localhost:{}", run.port)),
            Ask::post("/api/shutdown", b"{}")
                .host(run.host())
                .cookie(format!("freehand_token_{}={}", run.port, run.token)),
            run.post("/api/shutdown", b"{}")
                .content_type("application/json; charset=utf-8"),
        ];
        for (index, ask) in valid.into_iter().enumerate() {
            let observed = run.ask(ask);
            assert_eq!(observed.status, 404, "valid case {index}");
            observed.expect_security_headers(JSON_TYPE);
            assert_eq!(observed.json(), expected_error("Not found.", "error"));
            assert_eq!(observed.header("connection"), None, "valid case {index}");
        }

        let mut refusals = Vec::new();
        refusals.push((
            "host evil",
            run.post("/api/shutdown", b"{}").host("evil.example:80"),
        ));
        refusals.push((
            "origin evil",
            run.post("/api/shutdown", b"{}")
                .origin("https://evil.example"),
        ));
        refusals.push((
            "origin null",
            run.post("/api/shutdown", b"{}").origin("null"),
        ));
        refusals.push((
            "no token",
            Ask::post("/api/shutdown", b"{}").host(run.host()),
        ));
        refusals.push((
            "wrong token",
            Ask::post("/api/shutdown", b"{}")
                .host(run.host())
                .bearer("wrong"),
        ));
        refusals.push((
            "plain content type",
            run.post("/api/shutdown", b"{}").content_type("text/plain"),
        ));
        refusals.push((
            "missing content type",
            Ask::post("/api/shutdown", b"{}")
                .host(run.host())
                .bearer(&run.token)
                .without_content_type(),
        ));
        refusals.push((
            "content type case",
            run.post("/api/shutdown", b"{}")
                .content_type("Application/JSON"),
        ));
        for (name, ask) in refusals {
            let observed = run.ask(ask);
            assert_eq!(observed.status, 403, "{name}");
            observed.expect_security_headers(JSON_TYPE);
            assert_eq!(observed.header("connection"), Some("close"), "{name}");
            assert_eq!(
                observed.json(),
                expected_error(CHANGE_FORBIDDEN, "forbidden"),
                "{name}"
            );
        }
    }

    #[test]
    fn post_json_errors_match_the_python_boundary() {
        let run = Running::start();
        let cases: Vec<(&str, Ask, u16, &str)> = vec![
            (
                "not json",
                run.post("/api/shutdown", b"hello"),
                400,
                "The request body is not JSON.",
            ),
            (
                "array",
                run.post("/api/shutdown", b"[]"),
                400,
                "The request body must be a JSON object.",
            ),
            (
                "string",
                run.post("/api/shutdown", b"\"x\""),
                400,
                "The request body must be a JSON object.",
            ),
            (
                "too large",
                run.post("/api/shutdown", b"{}").content_length("64000001"),
                413,
                "The request is too large.",
            ),
        ];
        for (name, ask, status, message) in cases {
            let observed = run.ask(ask);
            assert_eq!(observed.status, status, "{name}");
            observed.expect_security_headers(JSON_TYPE);
            assert_eq!(observed.header("connection"), Some("close"), "{name}");
            assert_eq!(observed.json(), expected_error(message, "error"), "{name}");
        }

        let empty = run.ask(run.post("/api/shutdown", b"{}").without_content_length());
        assert_eq!(empty.status, 404);
        empty.expect_security_headers(JSON_TYPE);
        assert_eq!(empty.json(), expected_error("Not found.", "error"));

        let unknown = run.ask(run.post("/api/nope", b"{}"));
        assert_eq!(unknown.status, 404);
        assert_eq!(unknown.json(), expected_error("Not found.", "error"));
        let unknown_invalid = run.ask(run.post("/api/nope", b"not json"));
        assert_eq!(unknown_invalid.status, 400);
        assert_eq!(unknown_invalid.header("connection"), Some("close"));
        assert_eq!(
            unknown_invalid.json(),
            expected_error("The request body is not JSON.", "error")
        );
    }

    #[test]
    fn bootstrap_redirects_once_into_a_port_scoped_strict_cookie() {
        let run = Running::start();
        let token = &run.token;
        let encoded = format!("%{:02X}{}", token.as_bytes()[0], &token[1..]);
        let good = [
            format!("/?token={token}"),
            format!("/?token={token}&token=wrong"),
            format!("/?token={encoded}"),
        ];
        for host in [
            format!("127.0.0.1:{}", run.port),
            format!("localhost:{}", run.port),
        ] {
            for path in &good {
                let observed = run.ask(
                    Ask::get(path)
                        .host(host.clone())
                        .origin("https://evil.example"),
                );
                assert_eq!(observed.status, 303, "{host} {path}");
                observed.expect_security_headers(PLAIN_TYPE);
                assert_eq!(observed.header("location"), Some("/"));
                let cookie = format!(
                    "freehand_token_{}={}; HttpOnly; SameSite=Strict; Path=/",
                    run.port, token
                );
                assert_eq!(observed.header("set-cookie"), Some(cookie.as_str()));
                assert!(observed.body.is_empty());
                assert_eq!(observed.header("content-length"), Some("0"));
            }
        }

        let refused: [(String, Option<String>); 5] = [
            (
                format!("/?token={token}"),
                Some("evil.example:80".to_owned()),
            ),
            (format!("/?token={token}"), None),
            ("/?token=wrong".to_owned(), Some(run.host())),
            (format!("/?token=wrong&token={token}"), Some(run.host())),
            ("/?token=wrong&token=".to_owned(), Some(run.host())),
        ];
        for (path, host) in refused {
            let mut ask = Ask::get(&path);
            if let Some(host) = host {
                ask = ask.host(host);
            }
            let observed = run.ask(ask);
            assert_eq!(observed.status, 403, "{path}");
            observed.expect_security_headers(PLAIN_TYPE);
            assert_eq!(observed.text(), LINK_FORBIDDEN, "{path}");
            assert_eq!(observed.header("location"), None, "{path}");
            assert_eq!(observed.header("set-cookie"), None, "{path}");
        }

        for path in ["/", "/?token="] {
            let observed = run.ask(Ask::get(path).host(run.host()));
            assert_eq!(observed.status, 403);
            observed.expect_security_headers(PLAIN_TYPE);
            assert_eq!(observed.text(), PAGE_FORBIDDEN);
        }

        let cookie = format!("freehand_token_{}={}", run.port, run.token);
        let observed = run.ask(Ask::get("/api/ping").host(run.host()).cookie(cookie));
        assert_eq!(observed.status, 200);
    }

    #[test]
    fn two_servers_keep_their_cookies_and_tokens_apart_by_port() {
        let first = Running::start();
        let second = Running::start();
        assert_ne!(first.port, second.port);
        assert_ne!(first.token, second.token);
        let first_cookie = format!("freehand_token_{}={}", first.port, first.token);
        let second_cookie = format!("freehand_token_{}={}", second.port, second.token);
        assert_ne!(first_cookie, second_cookie);

        let cross_cookie = first.ask(
            Ask::get("/api/ping")
                .host(first.host())
                .cookie(second_cookie.clone()),
        );
        assert_eq!(cross_cookie.status, 403);
        let cross_bearer = first.ask(
            Ask::get("/api/ping")
                .host(first.host())
                .bearer(&second.token),
        );
        assert_eq!(cross_bearer.status, 403);
        for (run, cookie) in [(&first, first_cookie), (&second, second_cookie)] {
            let observed = run.ask(Ask::get("/api/ping").host(run.host()).cookie(cookie));
            assert_eq!(observed.status, 200);
            let redirected = run.ask(Ask::get(&format!("/?token={}", run.token)).host(run.host()));
            assert_eq!(redirected.status, 303);
            let expected = format!(
                "freehand_token_{}={}; HttpOnly; SameSite=Strict; Path=/",
                run.port, run.token
            );
            assert_eq!(
                redirected.header("set-cookie"),
                Some(expected.as_str()),
                "each server names its cookie after its own port"
            );
        }
    }

    #[test]
    fn shutdown_is_absent_busy_or_the_supervisors_callback() {
        let run = Running::start();
        let absent = run.ask(run.post("/api/shutdown", b"{}"));
        assert_eq!(absent.status, 404);

        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        run.hub.set_on_shutdown(Some(Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        })));
        run.hub.set_busy(true);
        let busy = run.ask(run.post("/api/shutdown", b"{}"));
        assert_eq!(busy.status, 409);
        busy.expect_security_headers(JSON_TYPE);
        assert_eq!(busy.header("connection"), None);
        assert_eq!(
            busy.json(),
            expected_error("Something is running here.", "error")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        run.hub.set_busy(false);
        let stopped = run.ask(run.post("/api/shutdown", b"{}"));
        assert_eq!(stopped.status, 200);
        stopped.expect_security_headers(JSON_TYPE);
        assert_eq!(stopped.json(), serde_json::json!({ "ok": true }));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        run.hub.set_on_shutdown(None);
        let invalid = run.ask(run.post("/api/shutdown", b"not json"));
        assert_eq!(invalid.status, 400);
        assert_eq!(
            invalid.json(),
            expected_error("The request body is not JSON.", "error")
        );
    }
}
