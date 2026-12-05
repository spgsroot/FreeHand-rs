//! Deterministic Copilot runtime fixture for the native tests.
//!
//! Speaks the official protocol: Content-Length framed JSON-RPC 2.0 on stdin/stdout. It records
//! every request, reports protocol version 4, and scripts one operation per scenario. No network,
//! no credential and no real runtime is used.
//!
//! The scenario and capture path come from `COPILOT_FIXTURE_SCENARIO` and
//! `COPILOT_FIXTURE_CAPTURE`; argv positions 1 and 2 are accepted too.

use std::env;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;

use serde_json::{Map, Value, json};

const RECORDED_ENV: [&str; 6] = [
    "COPILOT_HOME",
    "COPILOT_DISABLE_KEYTAR",
    "COPILOT_PROVIDER_API_KEY",
    "COPILOT_PROVIDER",
    "GITHUB_COPILOT_API_TOKEN",
    "COPILOT_API_URL",
];

fn main() {
    let mut args = env::args().skip(1);
    let scenario = env::var("COPILOT_FIXTURE_SCENARIO")
        .ok()
        .or_else(|| args.next())
        .unwrap_or_else(|| "call".to_owned());
    let capture = env::var("COPILOT_FIXTURE_CAPTURE")
        .ok()
        .or_else(|| args.next())
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    let mut fixture = Fixture {
        scenario,
        capture,
        session: String::new(),
        calls: 0,
        logged_out: false,
        events: 0,
    };
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    while let Some(request) = read_message(&mut reader) {
        let Some(method) = request.get("method").and_then(Value::as_str) else {
            continue;
        };
        fixture.record(method, request.get("params").cloned().unwrap_or_else(empty));
        if request.get("id").is_some() {
            fixture.handle(&request);
        }
    }
}

struct Fixture {
    scenario: String,
    capture: Option<PathBuf>,
    session: String,
    calls: u64,
    logged_out: bool,
    events: u64,
}

impl Fixture {
    fn record(&self, method: &str, params: Value) {
        let Some(path) = &self.capture else {
            return;
        };
        let mut environment = Map::new();
        for key in RECORDED_ENV {
            environment.insert(
                key.to_owned(),
                env::var(key).map(Value::String).unwrap_or(Value::Null),
            );
        }
        let entry = json!({"method": method, "params": params, "env": environment});
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{entry}");
        }
    }

    fn handle(&mut self, request: &Value) {
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = request.get("params").and_then(Value::as_object);
        match method {
            "connect" | "ping" => self.result(request, json!({"protocolVersion": 4})),
            "auth.getStatus" => self.result(
                request,
                json!({
                    "isAuthenticated": !self.logged_out,
                    "login": if self.logged_out { "" } else { "octocat" },
                }),
            ),
            "models.list" => self.result(
                request,
                json!({"models": [
                    {"id": "test-model", "name": "Test Model",
                     "capabilities": {"supports": {"reasoningEffort": true}}},
                    {"id": "plain-model", "name": "Plain Model",
                     "capabilities": {"supports": {}}},
                ]}),
            ),
            "account.logoutCurrent" => {
                self.logged_out = true;
                self.result(request, Value::Bool(true));
            }
            "session.create" => {
                self.session = params
                    .and_then(|params| params.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.result(
                    request,
                    json!({"sessionId": self.session, "capabilities": {}}),
                );
            }
            "session.options.update" | "session.delete" | "session.history.importConversation" => {
                self.result(request, empty())
            }
            "session.abort" => {
                self.result(request, empty());
                if self.scenario == "hold" {
                    self.event("session.idle", empty());
                }
            }
            "session.managedSettings.get" => {
                let policy = if self.scenario == "policy" {
                    invalid_policy()
                } else {
                    allowed_policy()
                };
                self.result(request, policy);
            }
            "session.sendMessages" => {
                self.calls += 1;
                self.result(request, json!({"messageIds": []}));
                self.send_messages();
            }
            method if method.starts_with("session.accounts.login.") => {
                if matches!(self.scenario.as_str(), "login" | "login-delay") {
                    self.login_flow(request, method);
                } else {
                    self.failure(request, -32601, "Method not found");
                }
            }
            _ => self.failure(request, -32601, "Method not found"),
        }
    }

    fn send_messages(&mut self) {
        match self.scenario.as_str() {
            "turn" => {
                if self.calls == 1 {
                    self.event("assistant.turn_start", empty());
                    self.event(
                        "assistant.message",
                        json!({
                            "content": "Let me check.",
                            "messageId": "m",
                            "chunkIndex": 0,
                            "chunkCount": 1,
                            "toolRequests": [{
                                "toolCallId": "call1",
                                "name": "bash",
                                "arguments": {
                                    "command": "printf 'hello-from-tool\\n'",
                                    "description": "Print a fixture line",
                                },
                            }],
                        }),
                    );
                    self.event(
                        "assistant.usage",
                        json!({"inputTokens": 10, "outputTokens": 5, "finishReason": "tool_calls"}),
                    );
                } else {
                    self.event("assistant.turn_start", empty());
                    self.event(
                        "assistant.message",
                        json!({
                            "content": "The tool said hello-from-tool.",
                            "messageId": "m",
                            "chunkIndex": 0,
                            "chunkCount": 1,
                        }),
                    );
                    self.event(
                        "assistant.usage",
                        json!({"inputTokens": 20, "outputTokens": 6, "finishReason": "stop"}),
                    );
                }
            }
            "cancel" => self.event("assistant.turn_start", empty()),
            "call" => stream_call(self),
            "plain" => stream_plain(self),
            "error" => stream_error(self),
            "refusal" => stream_refusal(self),
            "policy-during" => stream_policy_during(self),
            "hold" => self.event("assistant.turn_start", empty()),
            _ => {}
        }
    }

    fn login_flow(&mut self, request: &Value, method: &str) {
        match method {
            "session.accounts.login.begin" => self.result(
                request,
                json!({
                    "flowId": "flow-1",
                    "step": {
                        "kind": "device-code",
                        "verificationUri": "https://github.com/login/device",
                        "userCode": "TEST-CODE",
                    },
                }),
            ),
            "session.accounts.login.advance" => {
                if self.scenario == "login-delay" {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                } else if self.scenario == "login" {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                self.result(
                    request,
                    json!({"kind": "completed", "result": {"status": "completed"}}),
                );
            }
            "session.accounts.login.cancel" => self.result(request, empty()),
            _ => self.failure(request, -32601, "Method not found"),
        }
    }

    fn event(&mut self, kind: &str, data: Value) {
        self.events += 1;
        let event = json!({
            "id": format!("fixture-{}", self.events),
            "timestamp": "2026-01-01T00:00:00Z",
            "type": kind,
            "data": data,
        });
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "session.event",
            "params": {"sessionId": self.session, "event": event},
        }));
    }

    fn result(&self, request: &Value, value: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": request.get("id").cloned(), "result": value}));
    }

    fn failure(&self, request: &Value, code: i64, message: &str) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": request.get("id").cloned(),
            "error": {"code": code, "message": message},
        }));
    }

    fn send(&self, message: &Value) {
        let Ok(payload) = serde_json::to_vec(message) else {
            return;
        };
        let mut stdout = io::stdout().lock();
        let _ = write!(stdout, "Content-Length: {}\r\n\r\n", payload.len());
        let _ = stdout.write_all(&payload);
        let _ = stdout.flush();
    }
}

fn stream_call(fixture: &mut Fixture) {
    fixture.event("assistant.turn_start", empty());
    fixture.event(
        "assistant.reasoning_delta",
        json!({"deltaContent": "thinking", "reasoningId": "r"}),
    );
    fixture.event(
        "assistant.message_delta",
        json!({"deltaContent": "hello", "messageId": "m"}),
    );
    fixture.event(
        "assistant.message",
        json!({"content": "hello", "messageId": "m", "chunkIndex": 0, "chunkCount": 2}),
    );
    fixture.event(
        "assistant.message",
        json!({
            "content": " world",
            "messageId": "m",
            "chunkIndex": 1,
            "chunkCount": 2,
            "toolRequests": [{"toolCallId": "c1", "name": "bash",
                              "arguments": {"command": "pwd"}}],
        }),
    );
    fixture.event(
        "assistant.usage",
        json!({
            "inputTokens": 12,
            "outputTokens": 3,
            "cacheReadTokens": 4,
            "cacheWriteTokens": 5,
            "finishReason": "tool_calls",
        }),
    );
    fixture.event(
        "session.error",
        json!({"errorType": "max_tool_turns", "message": "handoff"}),
    );
}

fn stream_plain(fixture: &mut Fixture) {
    fixture.event("assistant.turn_start", empty());
    fixture.event(
        "assistant.message",
        json!({"content": "done", "messageId": "m", "chunkIndex": 0, "chunkCount": 1}),
    );
    fixture.event(
        "assistant.usage",
        json!({"inputTokens": 2, "outputTokens": 1, "finishReason": "stop"}),
    );
    fixture.event("session.idle", empty());
}

fn stream_error(fixture: &mut Fixture) {
    fixture.event("assistant.turn_start", empty());
    fixture.event(
        "session.error",
        json!({"errorType": "service", "message": "Bearer do-not-print", "statusCode": 403}),
    );
}

fn stream_refusal(fixture: &mut Fixture) {
    fixture.event("assistant.turn_start", empty());
    fixture.event(
        "assistant.usage",
        json!({"inputTokens": 1, "outputTokens": 1, "contentFilterTriggered": true}),
    );
    fixture.event(
        "assistant.message",
        json!({
            "content": "",
            "messageId": "m",
            "chunkIndex": 0,
            "chunkCount": 1,
            "toolRequests": [{"toolCallId": "c", "name": "bash",
                              "arguments": {"command": "pwd"}}],
        }),
    );
    fixture.event("session.idle", empty());
}

fn stream_policy_during(fixture: &mut Fixture) {
    fixture.event("assistant.turn_start", empty());
    fixture.event(
        "assistant.message",
        json!({
            "content": "",
            "messageId": "m",
            "chunkIndex": 0,
            "chunkCount": 1,
            "toolRequests": [{"toolCallId": "c", "name": "bash",
                              "arguments": {"command": "pwd"}}],
        }),
    );
    fixture.event(
        "session.managed_settings_resolved",
        json!({
            "failClosed": false,
            "managedKeys": ["permissions"],
            "bypassPermissionsDisabled": false,
            "deviceManaged": true,
            "serverManaged": true,
            "source": "server",
        }),
    );
    fixture.event(
        "assistant.usage",
        json!({"inputTokens": 2, "outputTokens": 1}),
    );
    fixture.event("session.error", json!({"errorType": "max_tool_turns"}));
}

fn allowed_policy() -> Value {
    json!({
        "failClosed": false,
        "managedKeys": [],
        "bypassPermissionsDisabled": false,
        "deviceManaged": false,
        "serverManaged": false,
        "source": "none",
    })
}

fn invalid_policy() -> Value {
    json!({
        "failClosed": true,
        "managedKeys": [],
        "bypassPermissionsDisabled": false,
        "deviceManaged": true,
        "serverManaged": true,
        "source": "server",
    })
}

fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut header = String::new();
    if reader.read_line(&mut header).ok()? == 0 {
        return None;
    }
    let length = header
        .strip_prefix("Content-Length:")?
        .trim()
        .parse::<usize>()
        .ok()?;
    let mut blank = String::new();
    reader.read_line(&mut blank).ok()?;
    let mut body = vec![0_u8; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn empty() -> Value {
    Value::Object(Map::new())
}
