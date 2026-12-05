//! A localhost JSON endpoint for CLI model-list and catalog tests: it answers every GET with one
//! body and records the requested path and Authorization header.

#![allow(dead_code)]

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use serde_json::Value;

const LIMIT: u64 = 5;

pub struct Request {
    pub path: String,
    pub authorization: Option<String>,
}

pub struct JsonServer {
    url: String,
    address: SocketAddr,
    status: u16,
    body: Value,
    requests: Arc<Mutex<Vec<Request>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl JsonServer {
    pub fn start(body: Value) -> Self {
        Self::start_status(200, body)
    }

    pub fn start_status(status: u16, body: Value) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind json fixture");
        let address = listener.local_addr().expect("json fixture address");
        let url = format!("http://{address}");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let requests = Arc::clone(&requests);
            let stop = Arc::clone(&stop);
            let body = body.clone();
            thread::spawn(move || {
                listener.set_nonblocking(true).expect("nonblocking fixture");
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => serve(&mut stream, status, &body, &requests),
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
            status,
            body,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| Request {
                path: request.path.clone(),
                authorization: request.authorization.clone(),
            })
            .collect()
    }

    pub fn replace(&mut self, status: u16, body: Value) {
        self.status = status;
        self.body = body;
    }
}

impl Drop for JsonServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(stream: &mut TcpStream, status: u16, body: &Value, requests: &Arc<Mutex<Vec<Request>>>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(LIMIT)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(LIMIT)));
    let Some((path, authorization)) = read_request(stream) else {
        return;
    };
    requests.lock().unwrap().push(Request {
        path,
        authorization,
    });
    let body = body.to_string();
    let reason = if status == 200 { "OK" } else { "ERR" };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: \
         {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn read_request(stream: &mut TcpStream) -> Option<(String, Option<String>)> {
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
    let path = head.lines().next()?.split(' ').nth(1)?.to_owned();
    let mut authorization = None;
    let mut length = 0;
    for line in head.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("authorization") {
            authorization = Some(value.trim().to_owned());
        } else if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).ok()?;
    Some((path, authorization))
}
