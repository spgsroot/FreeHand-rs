//! A localhost ChatGPT auth endpoint for the CLI sign-in tests: authorize URL parsing is left to
//! the test, while discovery, code exchange and revocation are answered here. No real account,
//! token or browser is involved.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

const LIMIT: u64 = 5;

struct State {
    nonce: Option<String>,
    forms: Vec<BTreeMap<String, String>>,
    revoked: Vec<BTreeMap<String, String>>,
}

pub struct FakeAuth {
    url: String,
    address: SocketAddr,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeAuth {
    pub fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake auth");
        let address = listener.local_addr().expect("fake auth address");
        let url = format!("http://{address}");
        let state = Arc::new(Mutex::new(State {
            nonce: None,
            forms: Vec::new(),
            revoked: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            let url = url.clone();
            thread::spawn(move || {
                listener
                    .set_nonblocking(true)
                    .expect("nonblocking fake auth");
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => handle(&mut stream, &state, &url),
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            url,
            address,
            state,
            stop,
            thread: Some(thread),
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn set_nonce(&self, nonce: String) {
        self.state.lock().unwrap().nonce = Some(nonce);
    }

    pub fn token_forms(&self) -> Vec<BTreeMap<String, String>> {
        self.state.lock().unwrap().forms.clone()
    }

    pub fn revoked(&self) -> Vec<BTreeMap<String, String>> {
        self.state.lock().unwrap().revoked.clone()
    }
}

impl Drop for FakeAuth {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn handle(stream: &mut TcpStream, state: &Arc<Mutex<State>>, url: &str) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(LIMIT)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(LIMIT)));
    let Some((method, path, body)) = read_request(stream) else {
        return;
    };
    if method == "GET" && path == "/.well-known/openid-configuration" {
        let _ = write_json(
            stream,
            &json!({"revocation_endpoint": format!("{url}/revoke")}),
        );
        return;
    }
    if method == "POST" && path == "/api/accounts/oauth/token" {
        let form = parse_form(&body);
        state.lock().unwrap().forms.push(form.clone());
        let client_id = form.get("client_id").cloned().unwrap_or_default();
        let nonce = state.lock().unwrap().nonce.clone().unwrap_or_default();
        let claims = json!({
            "iss": url,
            "sub": "user-1",
            "email": "dev@example.com",
            "aud": [client_id],
            "exp": now() as i64 + 3600,
            "nonce": nonce,
        });
        let token = json!({
            "access_token": "access-1",
            "refresh_token": "refresh-1",
            "id_token": fake_jwt(claims),
            "token_type": "Bearer",
            "expires_in": 3600,
            "scope": "openid profile email offline_access chatgpt.tokens.use.direct",
        });
        let _ = write_json(stream, &token);
        return;
    }
    if method == "POST" && path == "/revoke" {
        state.lock().unwrap().revoked.push(parse_form(&body));
        let _ = write_json(stream, &json!({}));
        return;
    }
    let _ = write_response(stream, 404, "Not found.", "text/plain");
}

fn read_request(stream: &mut TcpStream) -> Option<(String, String, String)> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
        if head.len() > 64 * 1024 {
            return None;
        }
    }
    let head = String::from_utf8(head).ok()?;
    let mut lines = head.split("\r\n");
    let mut request = lines.next()?.split(' ');
    let method = request.next()?.to_owned();
    let path = request.next()?.to_owned();
    let mut length = 0;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).ok()?;
    Some((method, path, String::from_utf8(body).ok()?))
}

fn write_json(stream: &mut TcpStream, value: &Value) -> io::Result<()> {
    write_response(stream, 200, &value.to_string(), "application/json")
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    body: &str,
    content_type: &str,
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: \
         close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

fn parse_form(body: &str) -> BTreeMap<String, String> {
    body.split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (decode(key), decode(value)))
        .collect()
}

pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => out.push(b' '),
            b'%' if index + 2 < bytes.len() => {
                match (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                    (Some(high), Some(low)) => {
                        out.push((high << 4) | low);
                        index += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            byte => out.push(byte),
        }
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

fn fake_jwt(claims: Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
    format!("{header}.{payload}.signature")
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
