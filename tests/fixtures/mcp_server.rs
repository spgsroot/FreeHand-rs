//! A scripted MCP server for the native MCP tests, compiled by the test helper with `rustc`.
//!
//! It speaks one JSON message per line and keeps the legacy fixture's modes and wording:
//! `normal` for the handshake, pagination, server requests and errors; `die`, `noisy`, `chatty`,
//! `silent` and `hold` for failure and cleanup; `cli` for the command-line catalog; and
//! `persistent` for the stateful daemon tests. No dependency outside the standard library is used,
//! so a test can compile it without adding a shipping binary.

#![allow(clippy::needless_return)]

use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Debug)]
enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Self::Object(fields) => fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(number) => number.parse().ok(),
            Self::String(number) => number.parse().ok(),
            _ => None,
        }
    }

    fn truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(flag) => *flag,
            Self::Number(number) => number.parse::<f64>().is_ok_and(|number| number != 0.0),
            Self::String(text) => !text.is_empty(),
            Self::Array(items) => !items.is_empty(),
            Self::Object(fields) => !fields.is_empty(),
        }
    }
}

fn string(value: impl Into<String>) -> Json {
    Json::String(value.into())
}

fn integer(value: i64) -> Json {
    Json::Number(value.to_string())
}

fn object(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}

fn parse(text: &str) -> Option<Json> {
    let mut parser = Parser { text, position: 0 };
    parser.skip();
    let value = parser.value()?;
    parser.skip();
    (parser.position == text.len()).then_some(value)
}

struct Parser<'a> {
    text: &'a str,
    position: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.position).copied()
    }

    fn take(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.position += 1;
        Some(byte)
    }

    fn skip(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.position += 1;
        }
    }

    fn value(&mut self) -> Option<Json> {
        self.skip();
        match self.peek()? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(Json::String),
            b't' => self.literal("true", Json::Bool(true)),
            b'f' => self.literal("false", Json::Bool(false)),
            b'n' => self.literal("null", Json::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn literal(&mut self, text: &str, value: Json) -> Option<Json> {
        if self.text[self.position..].starts_with(text) {
            self.position += text.len();
            Some(value)
        } else {
            None
        }
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.position;
        while matches!(
            self.peek(),
            Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        ) {
            self.position += 1;
        }
        (start < self.position).then(|| Json::Number(self.text[start..self.position].to_owned()))
    }

    fn string(&mut self) -> Option<String> {
        self.take()?;
        let mut out = String::new();
        loop {
            match self.take()? {
                b'"' => return Some(out),
                b'\\' => match self.take()? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let high = self.hex4()?;
                        let code = if (0xD800..=0xDBFF).contains(&high) {
                            if self.take()? != b'\\' || self.take()? != b'u' {
                                return None;
                            }
                            let low = self.hex4()?;
                            0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
                        } else {
                            high
                        };
                        out.push(char::from_u32(code)?);
                    }
                    _ => return None,
                },
                byte if byte < 0x80 => out.push(byte as char),
                _ => {
                    self.position -= 1;
                    let character = self.text[self.position..].chars().next()?;
                    self.position += character.len_utf8();
                    out.push(character);
                }
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let mut value = 0;
        for _ in 0..4 {
            value = value * 16 + (self.take()? as char).to_digit(16)?;
        }
        Some(value)
    }

    fn array(&mut self) -> Option<Json> {
        self.take()?;
        let mut items = Vec::new();
        self.skip();
        if self.peek() == Some(b']') {
            self.take();
            return Some(Json::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.skip();
            match self.take()? {
                b',' => self.skip(),
                b']' => return Some(Json::Array(items)),
                _ => return None,
            }
        }
    }

    fn object(&mut self) -> Option<Json> {
        self.take()?;
        let mut fields = Vec::new();
        self.skip();
        if self.peek() == Some(b'}') {
            self.take();
            return Some(Json::Object(fields));
        }
        loop {
            self.skip();
            let name = self.string()?;
            self.skip();
            if self.take()? != b':' {
                return None;
            }
            fields.push((name, self.value()?));
            self.skip();
            match self.take()? {
                b',' => self.skip(),
                b'}' => return Some(Json::Object(fields)),
                _ => return None,
            }
        }
    }
}

/// `json.dumps(value)`: one-space-less Python separators (`", "` and `": "`), `ensure_ascii`.
fn dump(value: &Json) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

fn write_json(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Number(number) => out.push_str(number),
        Json::String(text) => write_string(text, out),
        Json::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_json(item, out);
            }
            out.push(']');
        }
        Json::Object(fields) => {
            out.push('{');
            for (index, (name, value)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_string(name, out);
                out.push_str(": ");
                write_json(value, out);
            }
            out.push('}');
        }
    }
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if (character as u32) < 0x20 || !character.is_ascii() => {
                let code = character as u32;
                if code <= 0xFFFF {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    let offset = code - 0x1_0000;
                    out.push_str(&format!(
                        "\\u{:04x}\\u{:04x}",
                        0xD800 + (offset >> 10),
                        0xDC00 + (offset & 0x3FF)
                    ));
                }
            }
            character => out.push(character),
        }
    }
    out.push('"');
}

fn python_str(value: &Json) -> String {
    match value {
        Json::Null => "None".to_owned(),
        Json::Bool(true) => "True".to_owned(),
        Json::Bool(false) => "False".to_owned(),
        Json::Number(number) => number.clone(),
        Json::String(text) => text.clone(),
        other => dump(other),
    }
}

fn str_or_empty(value: Option<&Json>) -> String {
    match value {
        Some(value) if value.truthy() => python_str(value),
        _ => String::new(),
    }
}

fn send(message: &Json) {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let _ = writeln!(out, "{}", dump(message));
    let _ = out.flush();
}

fn read_message(lines: &mut impl Iterator<Item = io::Result<String>>) -> Option<Json> {
    let line = lines.next()?.ok()?;
    parse(&line)
}

fn result(id: Option<&Json>, value: Json) -> Json {
    object(vec![
        ("jsonrpc", string("2.0")),
        ("id", id.cloned().unwrap_or(Json::Null)),
        ("result", value),
    ])
}

fn error(id: Option<&Json>, code: i64, message: &str) -> Json {
    object(vec![
        ("jsonrpc", string("2.0")),
        ("id", id.cloned().unwrap_or(Json::Null)),
        (
            "error",
            object(vec![("code", integer(code)), ("message", string(message))]),
        ),
    ])
}

fn notification(method: &str, params: Json) -> Json {
    object(vec![
        ("jsonrpc", string("2.0")),
        ("method", string(method)),
        ("params", params),
    ])
}

fn server_request(id: &str, method: &str) -> Json {
    object(vec![
        ("jsonrpc", string("2.0")),
        ("id", string(id)),
        ("method", string(method)),
    ])
}

fn initialize_result(name: &str) -> Json {
    object(vec![
        ("protocolVersion", string("2025-06-18")),
        ("capabilities", object(vec![("tools", object(Vec::new()))])),
        (
            "serverInfo",
            object(vec![("name", string(name)), ("version", string("1"))]),
        ),
    ])
}

fn tools_list(tools: Vec<Json>) -> Json {
    object(vec![("tools", Json::Array(tools))])
}

fn tool(name: &str, description: &str) -> Json {
    object(vec![
        ("name", string(name)),
        ("description", string(description)),
    ])
}

fn text_content(text: impl Into<String>) -> Json {
    object(vec![("type", string("text")), ("text", string(text))])
}

fn append_marker(path: &Path, text: &str) {
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{text}");
    }
}

struct CloseMarker(Option<String>);

impl CloseMarker {
    fn from_env() -> Self {
        Self(env::var("MCP_CLOSE_MARKER").ok())
    }
}

impl Drop for CloseMarker {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::write(path, "closed");
        }
    }
}

fn main() {
    let mode = env::args().nth(1).unwrap_or_else(|| "normal".to_owned());
    let extra: Vec<String> = env::args().skip(1).collect();
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    match mode.as_str() {
        "die" => {
            let _ = lines.next();
            eprintln!(
                "missing API key: {}",
                env::var("FAKE_TOKEN").unwrap_or_else(|_| "None".to_owned())
            );
            std::process::exit(3);
        }
        "noisy" => {
            let _ = lines.next();
            println!("not a message");
            eprintln!(
                "the token was {}",
                env::var("FAKE_TOKEN").unwrap_or_else(|_| "None".to_owned())
            );
            std::process::exit(3);
        }
        "chatty" => {
            let _ = lines.next();
            eprintln!("{}END", "a".repeat(2500));
            std::process::exit(3);
        }
        "silent" => {
            let _ = lines.next();
            drop(lines);
            let mut sink = String::new();
            let _ = io::Read::read_to_string(&mut io::stdin(), &mut sink);
            std::process::exit(0);
        }
        "hold" => hold(&mut lines),
        "cli" => cli(&mut lines),
        "persistent" => persistent(&mut lines),
        "diagnostics" => {
            println!("null");
            println!("[]");
            println!("\"starting\"");
            println!("42");
            println!("true");
            normal(&mut lines, &extra);
        }
        "repeat-cursor" => paginate(&mut lines, |_| Some("same".to_owned())),
        "endless-cursor" => paginate(&mut lines, |page| Some(page.to_string())),
        _ => normal(&mut lines, &extra),
    }
}

fn hold(lines: &mut impl Iterator<Item = io::Result<String>>) {
    while let Some(message) = read_message(lines) {
        if message.get("method").and_then(Json::as_str) == Some("initialize") {
            send(&result(message.get("id"), initialize_result("fixture")));
        }
    }
    if let Ok(marker) = env::var("MARKER") {
        let _ = fs::write(marker, "closed");
    }
}

fn normal(lines: &mut impl Iterator<Item = io::Result<String>>, extra: &[String]) {
    let mut ready = false;
    while let Some(message) = read_message(lines) {
        let method = message.get("method").and_then(Json::as_str).unwrap_or("");
        let id = message.get("id");
        let params = message.get("params");
        match method {
            "initialize" => {
                let protocol = params
                    .and_then(|params| params.get("protocolVersion"))
                    .and_then(Json::as_str);
                let client = params
                    .and_then(|params| params.get("clientInfo"))
                    .and_then(|client| client.get("name"))
                    .and_then(Json::as_str);
                if protocol == Some("2025-06-18") && client == Some("freehand") {
                    send(&result(id, initialize_result("fixture")));
                } else {
                    send(&error(id, -32600, "bad initialize"));
                }
            }
            "notifications/initialized" => ready = true,
            _ if !ready => send(&error(id, -32002, "not initialized")),
            "tools/list" => {
                let page = params
                    .and_then(|params| params.get("cursor"))
                    .is_some_and(Json::truthy);
                if page {
                    send(&result(
                        id,
                        tools_list(vec![
                            tool("fail", "Always fails."),
                            tool("names", "Reveals the handshake."),
                        ]),
                    ));
                } else {
                    let nameless = object(vec![("description", string("also nameless"))]);
                    let tools = vec![
                        tool("echo", "Say it back."),
                        object(vec![
                            ("name", string("")),
                            ("description", string("nameless")),
                        ]),
                        nameless,
                    ];
                    send(&result(
                        id,
                        object(vec![
                            ("nextCursor", string("page-2")),
                            ("tools", Json::Array(tools)),
                        ]),
                    ));
                }
            }
            "tools/call" => {
                send(&notification(
                    "notifications/message",
                    object(vec![("level", string("info")), ("data", string("working"))]),
                ));
                send(&result(
                    Some(&integer(999)),
                    object(vec![("unrelated", Json::Bool(true))]),
                ));
                send(&server_request("ping-1", "ping"));
                let pong = read_message(lines);
                send(&server_request("roots-1", "roots/list"));
                let declined = read_message(lines);
                let name = params
                    .and_then(|params| params.get("name"))
                    .cloned()
                    .unwrap_or(Json::Null);
                let arguments = params.and_then(|params| params.get("arguments"));
                match python_str(&name).as_str() {
                    "echo" => {
                        let pong_result = pong
                            .as_ref()
                            .and_then(|pong| pong.get("result"))
                            .map(dump)
                            .unwrap_or_else(|| "null".to_owned());
                        let declined_code = declined
                            .as_ref()
                            .and_then(|declined| declined.get("error"))
                            .and_then(|error| error.get("code"))
                            .map(python_str)
                            .unwrap_or_else(|| "None".to_owned());
                        let text = format!(
                            "{} | ping: {} | roots: {} | token: {} | argv: {} | cwd: {}",
                            python_str(
                                arguments
                                    .and_then(|args| args.get("text"))
                                    .unwrap_or(&Json::Null)
                            ),
                            pong_result,
                            declined_code,
                            env::var("FAKE_TOKEN").unwrap_or_else(|_| "None".to_owned()),
                            extra.join(" "),
                            env::current_dir()
                                .map(|cwd| cwd.display().to_string())
                                .unwrap_or_default(),
                        );
                        send(&result(
                            id,
                            object(vec![("content", Json::Array(vec![text_content(text)]))]),
                        ));
                    }
                    "fail" => {
                        send(&result(
                            id,
                            object(vec![
                                ("isError", Json::Bool(true)),
                                ("content", Json::Array(vec![text_content("it broke")])),
                            ]),
                        ));
                    }
                    other => send(&error(id, -32602, &format!("Unknown tool: {other}"))),
                }
            }
            _ => {}
        }
    }
}

fn paginate(
    lines: &mut impl Iterator<Item = io::Result<String>>,
    mut next: impl FnMut(usize) -> Option<String>,
) {
    let mut page = 0;
    while let Some(message) = read_message(lines) {
        match message.get("method").and_then(Json::as_str).unwrap_or("") {
            "initialize" => send(&result(
                message.get("id"),
                initialize_result("pagination-fixture"),
            )),
            "notifications/initialized" => {}
            "tools/list" => {
                let mut reply = vec![("tools", Json::Array(vec![tool("echo", "Say it back.")]))];
                if let Some(cursor) = next(page) {
                    reply.push(("nextCursor", string(cursor)));
                }
                page += 1;
                send(&result(message.get("id"), object(reply)));
            }
            _ => {}
        }
    }
}

fn cli(lines: &mut impl Iterator<Item = io::Result<String>>) {
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kg\
               AAAABJRU5ErkJggg==";
    while let Some(message) = read_message(lines) {
        let method = message.get("method").and_then(Json::as_str).unwrap_or("");
        let id = message.get("id");
        let params = message.get("params");
        match method {
            "initialize" => send(&result(id, initialize_result("cli-fixture"))),
            "notifications/initialized" => {}
            "tools/list" => {
                let page = params
                    .and_then(|params| params.get("cursor"))
                    .is_some_and(Json::truthy);
                if page {
                    send(&result(
                        id,
                        tools_list(vec![tool("fail", "Always fails."), tool("empty", "")]),
                    ));
                } else {
                    let echo = object(vec![
                        ("name", string("echo")),
                        ("description", string("Say it back.\nSecond line.")),
                        (
                            "inputSchema",
                            object(vec![
                                ("type", string("object")),
                                (
                                    "properties",
                                    object(vec![(
                                        "text",
                                        object(vec![("type", string("string"))]),
                                    )]),
                                ),
                                ("required", Json::Array(vec![string("text")])),
                            ]),
                        ),
                    ]);
                    send(&result(
                        id,
                        object(vec![
                            ("nextCursor", string("page-2")),
                            ("tools", Json::Array(vec![echo, tool("pic", "A chart.")])),
                        ]),
                    ));
                }
            }
            "tools/call" => {
                let name = params
                    .and_then(|params| params.get("name"))
                    .cloned()
                    .unwrap_or(Json::Null);
                let empty = Json::Object(Vec::new());
                let arguments = params
                    .and_then(|params| params.get("arguments"))
                    .unwrap_or(&empty);
                match python_str(&name).as_str() {
                    "echo" => send(&result(
                        id,
                        object(vec![(
                            "content",
                            Json::Array(vec![text_content(str_or_empty(arguments.get("text")))]),
                        )]),
                    )),
                    "show" => send(&result(
                        id,
                        object(vec![(
                            "content",
                            Json::Array(vec![text_content(dump(arguments))]),
                        )]),
                    )),
                    "pic" => send(&result(
                        id,
                        object(vec![(
                            "content",
                            Json::Array(vec![
                                text_content("a chart"),
                                object(vec![
                                    ("type", string("image")),
                                    ("data", string(png)),
                                    ("mimeType", string("image/png")),
                                ]),
                            ]),
                        )]),
                    )),
                    "fail" => send(&result(
                        id,
                        object(vec![
                            ("isError", Json::Bool(true)),
                            ("content", Json::Array(vec![text_content("it broke")])),
                        ]),
                    )),
                    "structured" => send(&result(
                        id,
                        object(vec![
                            ("content", Json::Array(Vec::new())),
                            ("structuredContent", object(vec![("n", integer(1))])),
                        ]),
                    )),
                    other => send(&error(id, -32602, &format!("Unknown tool: {other}"))),
                }
            }
            _ => {}
        }
    }
}

fn persistent(lines: &mut impl Iterator<Item = io::Result<String>>) {
    let _marker = CloseMarker::from_env();
    if let Ok(path) = env::var("MCP_START_MARKER") {
        append_marker(Path::new(&path), &std::process::id().to_string());
    }
    let mut count = 0;
    while let Some(message) = read_message(lines) {
        let method = message.get("method").and_then(Json::as_str).unwrap_or("");
        let id = message.get("id");
        let params = message.get("params");
        match method {
            "initialize" => send(&result(id, initialize_result("persistent-fixture"))),
            "notifications/initialized" => {}
            "tools/list" => send(&result(
                id,
                tools_list(vec![
                    tool("inc", "Increment and show the count."),
                    tool("slow", "Sleep, then answer."),
                    tool("fail", "Fail with an error."),
                    tool("echo", "Say it back."),
                ]),
            )),
            "tools/call" => {
                let name = params
                    .and_then(|params| params.get("name"))
                    .cloned()
                    .unwrap_or(Json::Null);
                let arguments = params.and_then(|params| params.get("arguments"));
                match python_str(&name).as_str() {
                    "inc" => {
                        count += 1;
                        send(&result(
                            id,
                            object(vec![(
                                "content",
                                Json::Array(vec![text_content(format!("n={count}"))]),
                            )]),
                        ));
                    }
                    "slow" => {
                        let milliseconds = arguments
                            .and_then(|args| args.get("ms"))
                            .and_then(Json::as_f64)
                            .filter(|milliseconds| *milliseconds != 0.0)
                            .unwrap_or(300.0);
                        std::thread::sleep(Duration::from_millis(milliseconds as u64));
                        send(&result(
                            id,
                            object(vec![("content", Json::Array(vec![text_content("waited")]))]),
                        ));
                    }
                    "fail" => send(&error(id, -32602, "it broke")),
                    "echo" => send(&result(
                        id,
                        object(vec![(
                            "content",
                            Json::Array(vec![text_content(str_or_empty(
                                arguments.and_then(|args| args.get("text")),
                            ))]),
                        )]),
                    )),
                    other => send(&error(id, -32602, &format!("Unknown tool: {other}"))),
                }
            }
            _ => {}
        }
    }
}
