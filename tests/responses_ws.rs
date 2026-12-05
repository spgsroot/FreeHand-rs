//! Localhost fixtures for the Responses WebSocket transport. They drive the real upgrade, JSON messages and
//! steering state machine; no real endpoint, credential or provider is touched.

use std::time::Duration;

use freehand::runtime::Cancel;
use freehand::runtime::providers::StreamError;
use freehand::runtime::providers::responses_ws::{self, Call, Reply, Steering, WsError};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::http::{HeaderMap, Request};
use tokio_tungstenite::{WebSocketStream, accept_hdr_async};

type ServerSocket = WebSocketStream<TcpStream>;

const LIMIT: Duration = Duration::from_secs(5);

struct Fixture {
    base: String,
    task: tokio::task::JoinHandle<()>,
}

impl Fixture {
    fn start<F, Fut>(handler: F) -> Self
    where
        F: FnOnce(ServerSocket, Request<()>) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture");
        listener.set_nonblocking(true).expect("nonblocking fixture");
        let base = format!("http://{}", listener.local_addr().expect("fixture address"));
        let task = tokio::spawn(async move {
            let listener = TcpListener::from_std(listener).expect("fixture listener");
            let (stream, _) = listener.accept().await.expect("accept fixture");
            let (request_tx, request_rx) = oneshot::channel();
            let socket = accept_hdr_async(stream, move |request: &Request<()>, response| {
                let _ = request_tx.send(request.clone());
                Ok(response)
            })
            .await
            .expect("upgrade fixture");
            let request = request_rx.await.expect("fixture request");
            handler(socket, request).await;
        });
        Self { base, task }
    }

    async fn join(self) {
        tokio::time::timeout(LIMIT, self.task)
            .await
            .expect("fixture finished")
            .expect("fixture did not panic");
    }
}

async fn finish(task: tokio::task::JoinHandle<()>) {
    tokio::time::timeout(LIMIT, task)
        .await
        .expect("fixture finished")
        .expect("fixture did not panic");
}

async fn next_json(socket: &mut ServerSocket) -> Value {
    loop {
        match socket
            .next()
            .await
            .expect("fixture read")
            .expect("fixture message")
        {
            Message::Text(text) => return serde_json::from_str(&text).expect("fixture JSON"),
            Message::Close(_) => panic!("the client closed the fixture"),
            _ => continue,
        }
    }
}

async fn send_json(socket: &mut ServerSocket, value: Value) {
    socket
        .send(Message::text(value.to_string()))
        .await
        .expect("fixture send");
}

fn body() -> Map<String, Value> {
    json!({
        "model": "fixture-model",
        "instructions": "be brief",
        "input": [{
            "type": "message",
            "role": "user",
            "content": [{"type": "input_text", "text": "hi"}]
        }],
        "stream": true,
        "background": true,
        "store": false
    })
    .as_object()
    .expect("body object")
    .clone()
}

fn call<'a>(
    url: &'a str,
    headers: &'a [(&'a str, &'a str)],
    body: &'a Map<String, Value>,
) -> Call<'a> {
    Call {
        url,
        headers,
        body,
        timeout: LIMIT,
    }
}

async fn run(call: Call<'_>, steering: &mut Steering, cancel: &Cancel) -> Result<Reply, WsError> {
    responses_ws::send(call, steering, |_, _| {}, cancel).await
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .map(|value| value.to_str().expect("header text").to_owned())
}

fn assistant(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    })
}

fn function_call() -> Value {
    json!({
        "type": "function_call",
        "id": "fc1",
        "call_id": "call1",
        "name": "bash",
        "arguments": "{}"
    })
}

fn completed(id: &str, usage: Value) -> Value {
    json!({
        "type": "response.completed",
        "response": {"id": id, "status": "completed", "output": [], "usage": usage}
    })
}

#[tokio::test]
async fn accepted_steers_continue_the_response_and_map_user_input_in_order() {
    let (holding_tx, holding_rx) = oneshot::channel();
    let (captured_tx, captured_rx) = oneshot::channel();
    let fixture = Fixture::start(move |mut socket, request| async move {
        let path = request.uri().path().to_owned();
        let headers = request.headers().clone();
        let create = next_json(&mut socket).await;
        send_json(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp1"}}),
        )
        .await;
        send_json(
            &mut socket,
            json!({"type": "response.output_item.done", "output_index": 0, "item": assistant("Half.")}),
        )
        .await;
        holding_tx.send(()).expect("holding signal");
        let first = next_json(&mut socket).await;
        let second = next_json(&mut socket).await;
        send_json(
            &mut socket,
            json!({"type": "response.steer.accepted", "steer": {"id": "steer1"}}),
        )
        .await;
        send_json(
            &mut socket,
            json!({"type": "response.steer.accepted", "steer": {"id": "steer2"}}),
        )
        .await;
        send_json(
            &mut socket,
            completed("resp1", json!({"input_tokens": 100, "output_tokens": 5})),
        )
        .await;
        send_json(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp2"}}),
        )
        .await;
        send_json(
            &mut socket,
            json!({"type": "response.output_item.done", "output_index": 0, "item": assistant("Steered.")}),
        )
        .await;
        send_json(
            &mut socket,
            completed("resp2", json!({"input_tokens": 120, "output_tokens": 3})),
        )
        .await;
        captured_tx
            .send((path, headers, create, first, second))
            .expect("capture");
    });
    let headers = [
        ("Authorization", "Bearer fixture"),
        ("session_id", "session-fixture"),
        ("Content-Type", "application/json"),
    ];
    let body = body();
    let url = format!("{}/responses", fixture.base);
    let mut steering = Steering::new();
    let handle = steering.handle();
    let cancel = Cancel::new();
    let steer = async {
        holding_rx.await.expect("holding signal");
        assert!(handle.steer("first"));
        assert!(handle.steer_tagged(Some("queue-2"), "second"));
    };
    let (result, _) = tokio::join!(
        run(call(&url, &headers, &body), &mut steering, &cancel),
        steer
    );
    let result = result.expect("steered reply");
    let (path, headers, create, first, second) = captured_rx.await.expect("capture");
    fixture.join().await;

    assert_eq!(path, "/responses");
    assert_eq!(
        header(&headers, "authorization").as_deref(),
        Some("Bearer fixture")
    );
    assert_eq!(
        header(&headers, "session_id").as_deref(),
        Some("session-fixture")
    );
    assert_eq!(
        header(&headers, "content-type").as_deref(),
        Some("application/json")
    );
    assert_eq!(
        header(&headers, "sec-websocket-version").as_deref(),
        Some("13")
    );
    assert_eq!(
        header(&headers, "upgrade")
            .map(|value| value.to_ascii_lowercase())
            .as_deref(),
        Some("websocket")
    );
    assert!(header(&headers, "sec-websocket-key").is_some());

    assert_eq!(create["type"], "response.create");
    assert!(create.get("stream").is_none());
    assert!(create.get("background").is_none());
    assert_eq!(create["input"], body["input"]);

    assert_eq!(first["type"], "response.steer");
    assert_eq!(first["previous_response_id"], "resp1");
    assert_eq!(first["input"], "first");
    assert_eq!(second["input"], "second");

    assert_eq!(result.response["id"], "resp2");
    assert_eq!(result.response["status"], "completed");
    assert_eq!(
        result
            .steered
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert_eq!(result.steered_tags, [None, Some("queue-2".to_owned())]);
    assert_eq!(result.earlier.len(), 1);
    assert_eq!(result.earlier[0]["id"], "resp1");
    assert_eq!(result.earlier[0]["usage"]["input_tokens"], 100);
    let output = result.response["output"].as_array().expect("output");
    let kinds: Vec<(&str, &str)> = output
        .iter()
        .map(|item| {
            (
                item["type"].as_str().unwrap_or(""),
                item["role"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("message", "assistant"),
            ("message", "user"),
            ("message", "user"),
            ("message", "assistant")
        ]
    );
    assert_eq!(output[1]["content"][0]["text"], "first");
    assert_eq!(output[2]["content"][0]["text"], "second");
    drop(steering);
    assert!(!handle.steer("after the call"));
}

#[tokio::test]
async fn a_rejected_steer_is_not_consumed_and_the_response_ends() {
    let (holding_tx, holding_rx) = oneshot::channel();
    let (steer_tx, steer_rx) = oneshot::channel();
    let fixture = Fixture::start(move |mut socket, _request| async move {
        assert_eq!(next_json(&mut socket).await["type"], "response.create");
        send_json(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp1"}}),
        )
        .await;
        send_json(
            &mut socket,
            json!({"type": "response.output_item.done", "output_index": 0, "item": assistant("Half.")}),
        )
        .await;
        holding_tx.send(()).expect("holding signal");
        let steer = next_json(&mut socket).await;
        send_json(
            &mut socket,
            json!({"type": "response.steer.failed", "steer": {"id": "steer1"}}),
        )
        .await;
        send_json(
            &mut socket,
            completed("resp1", json!({"input_tokens": 100, "output_tokens": 5})),
        )
        .await;
        steer_tx.send(steer).expect("steer capture");
    });
    let headers = [];
    let body = body();
    let url = format!("{}/responses", fixture.base);
    let mut steering = Steering::new();
    let handle = steering.handle();
    let cancel = Cancel::new();
    let steer = async {
        holding_rx.await.expect("holding signal");
        assert!(handle.steer("rejected"));
    };
    let (result, _) = tokio::join!(
        run(call(&url, &headers, &body), &mut steering, &cancel),
        steer
    );
    let result = result.expect("reply");
    let steer = steer_rx.await.expect("steer capture");
    fixture.join().await;

    assert_eq!(steer["previous_response_id"], "resp1");
    assert_eq!(steer["input"], "rejected");
    assert!(result.steered.is_empty());
    assert!(result.earlier.is_empty());
    assert_eq!(result.response["id"], "resp1");
    let output = result.response["output"].as_array().expect("output");
    assert_eq!(output.len(), 1);
    assert_eq!(output[0]["type"], "message");
    assert_eq!(output[0]["role"], "assistant");
}

#[tokio::test]
async fn a_steer_at_a_tool_call_waits_for_the_next_call() {
    let (holding_tx, holding_rx) = oneshot::channel();
    let fixture = Fixture::start(move |mut socket, _request| async move {
        assert_eq!(next_json(&mut socket).await["type"], "response.create");
        send_json(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp1"}}),
        )
        .await;
        send_json(
            &mut socket,
            json!({"type": "response.output_item.done", "output_index": 0, "item": function_call()}),
        )
        .await;
        holding_tx.send(()).expect("holding signal");
        assert_eq!(next_json(&mut socket).await["type"], "response.steer");
        send_json(
            &mut socket,
            json!({"type": "response.steer.accepted", "steer": {"id": "steer1"}}),
        )
        .await;
        send_json(
            &mut socket,
            completed("resp1", json!({"input_tokens": 100, "output_tokens": 5})),
        )
        .await;
    });
    let headers = [];
    let body = body();
    let url = format!("{}/responses", fixture.base);
    let mut steering = Steering::new();
    let handle = steering.handle();
    let cancel = Cancel::new();
    let steer = async move {
        holding_rx.await.expect("holding signal");
        assert!(handle.steer("also note this"));
    };
    let (result, _) = tokio::join!(
        run(call(&url, &headers, &body), &mut steering, &cancel),
        steer
    );
    let result = result.expect("reply");
    fixture.join().await;

    assert!(result.steered.is_empty());
    assert!(result.earlier.is_empty());
    let output = result.response["output"].as_array().expect("output");
    assert_eq!(output.len(), 1);
    assert_eq!(output[0]["type"], "function_call");
}

#[tokio::test]
async fn a_steer_sent_before_the_response_has_an_id_is_queued() {
    let (ready_tx, ready_rx) = oneshot::channel();
    let (go_tx, go_rx) = oneshot::channel();
    let fixture = Fixture::start(move |mut socket, _request| async move {
        assert_eq!(next_json(&mut socket).await["type"], "response.create");
        ready_tx.send(()).expect("ready");
        go_rx.await.expect("go");
        send_json(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp1"}}),
        )
        .await;
        let steer = next_json(&mut socket).await;
        assert_eq!(steer["previous_response_id"], "resp1");
        assert_eq!(steer["input"], "early");
        send_json(
            &mut socket,
            json!({"type": "response.steer.accepted", "steer": {"id": "steer1"}}),
        )
        .await;
        send_json(
            &mut socket,
            completed("resp1", json!({"input_tokens": 100, "output_tokens": 5})),
        )
        .await;
        send_json(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp2"}}),
        )
        .await;
        send_json(
            &mut socket,
            json!({"type": "response.output_item.done", "output_index": 0, "item": assistant("Done.")}),
        )
        .await;
        send_json(
            &mut socket,
            completed("resp2", json!({"input_tokens": 120, "output_tokens": 3})),
        )
        .await;
    });
    let headers = [];
    let body = body();
    let url = format!("{}/responses", fixture.base);
    let mut steering = Steering::new();
    let handle = steering.handle();
    assert!(handle.steer("early"));
    let cancel = Cancel::new();
    let client = run(call(&url, &headers, &body), &mut steering, &cancel);
    let go = async {
        ready_rx.await.expect("ready");
        // The steer was handed in before the call started; let the loop observe it first.
        tokio::time::sleep(Duration::from_millis(100)).await;
        go_tx.send(()).expect("go");
    };
    let (result, _) = tokio::join!(client, go);
    let result = result.expect("reply");
    fixture.join().await;

    assert_eq!(
        result
            .steered
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["early"]
    );
    let output = result.response["output"].as_array().expect("output");
    assert_eq!(output.len(), 2);
    assert_eq!(output[0]["role"], "user");
    assert_eq!(output[0]["content"][0]["text"], "early");
    assert_eq!(output[1]["role"], "assistant");
    assert_eq!(output[1]["content"][0]["text"], "Done.");
}

#[tokio::test]
async fn output_items_are_returned_in_output_index_order() {
    let fixture = Fixture::start(move |mut socket, _request| async move {
        assert_eq!(next_json(&mut socket).await["type"], "response.create");
        send_json(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp1"}}),
        )
        .await;
        for (index, text) in [(2, "third"), (0, "first"), (1, "second")] {
            send_json(
                &mut socket,
                json!({"type": "response.output_item.done", "output_index": index, "item": assistant(text)}),
            )
            .await;
        }
        send_json(
            &mut socket,
            json!({
                "type": "response.incomplete",
                "response": {"id": "resp1", "status": "incomplete", "usage": {"input_tokens": 10, "output_tokens": 2}}
            }),
        )
        .await;
    });
    let headers = [];
    let body = body();
    let url = format!("{}/responses", fixture.base);
    let cancel = Cancel::new();
    let result = run(call(&url, &headers, &body), &mut Steering::new(), &cancel)
        .await
        .expect("reply");
    fixture.join().await;

    assert_eq!(result.response["status"], "incomplete");
    let texts: Vec<&str> = result.response["output"]
        .as_array()
        .expect("output")
        .iter()
        .map(|item| item["content"][0]["text"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(texts, ["first", "second", "third"]);
}

#[tokio::test]
async fn a_cut_socket_is_an_interrupted_stream_not_a_fallback() {
    let fixture = Fixture::start(move |mut socket, _request| async move {
        assert_eq!(next_json(&mut socket).await["type"], "response.create");
        send_json(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp1"}}),
        )
        .await;
        send_json(
            &mut socket,
            json!({"type": "response.output_item.done", "output_index": 0, "item": assistant("Half.")}),
        )
        .await;
    });
    let headers = [];
    let body = body();
    let url = format!("{}/responses", fixture.base);
    let cancel = Cancel::new();
    let result = run(call(&url, &headers, &body), &mut Steering::new(), &cancel).await;
    fixture.join().await;

    match result {
        Err(WsError::Stream(StreamError::Interrupted(interrupted))) => assert!(
            interrupted
                .0
                .contains("the WebSocket closed before the response finished")
        ),
        other => panic!("expected an interrupted stream, got {other:?}"),
    }
}

#[tokio::test]
async fn a_close_frame_ends_the_stream_interrupted() {
    let fixture = Fixture::start(move |mut socket, _request| async move {
        assert_eq!(next_json(&mut socket).await["type"], "response.create");
        send_json(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp1"}}),
        )
        .await;
        socket.send(Message::Close(None)).await.expect("close");
    });
    let headers = [];
    let body = body();
    let url = format!("{}/responses", fixture.base);
    let cancel = Cancel::new();
    let result = run(call(&url, &headers, &body), &mut Steering::new(), &cancel).await;
    fixture.join().await;

    match result {
        Err(WsError::Stream(StreamError::Interrupted(interrupted))) => assert!(
            interrupted.0.contains("closed by the server (0)"),
            "{}",
            interrupted.0
        ),
        other => panic!("expected an interrupted stream, got {other:?}"),
    }
}

#[tokio::test]
async fn a_failed_response_is_a_stream_failure_with_its_retry_hint() {
    let fixture = Fixture::start(move |mut socket, _request| async move {
        assert_eq!(next_json(&mut socket).await["type"], "response.create");
        send_json(
            &mut socket,
            json!({
                "type": "response.failed",
                "response": {"error": {"code": "server_error", "message": "boom", "retry_after_ms": 1500}}
            }),
        )
        .await;
    });
    let headers = [];
    let body = body();
    let url = format!("{}/responses", fixture.base);
    let cancel = Cancel::new();
    let result = run(call(&url, &headers, &body), &mut Steering::new(), &cancel).await;
    fixture.join().await;

    match result {
        Err(WsError::Stream(StreamError::Failure(failure))) => {
            assert_eq!(failure.code.as_deref(), Some("server_error"));
            assert_eq!(failure.retry_after, Some(1.5));
            assert!(failure.body.contains("boom"), "{}", failure.body);
        }
        other => panic!("expected a stream failure, got {other:?}"),
    }
}

#[tokio::test]
async fn an_error_event_is_a_stream_failure() {
    let fixture = Fixture::start(move |mut socket, _request| async move {
        assert_eq!(next_json(&mut socket).await["type"], "response.create");
        send_json(
            &mut socket,
            json!({
                "type": "error",
                "code": "rate_limit",
                "message": "slow down",
                "error": {"code": "rate_limit", "retry_after_ms": 250}
            }),
        )
        .await;
    });
    let headers = [];
    let body = body();
    let url = format!("{}/responses", fixture.base);
    let cancel = Cancel::new();
    let result = run(call(&url, &headers, &body), &mut Steering::new(), &cancel).await;
    fixture.join().await;

    match result {
        Err(WsError::Stream(StreamError::Failure(failure))) => {
            assert_eq!(failure.code.as_deref(), Some("rate_limit"));
            assert_eq!(failure.retry_after, Some(0.25));
        }
        other => panic!("expected a stream failure, got {other:?}"),
    }
}

#[tokio::test]
async fn cancel_cuts_a_running_response() {
    let (holding_tx, holding_rx) = oneshot::channel();
    let fixture = Fixture::start(move |mut socket, _request| async move {
        assert_eq!(next_json(&mut socket).await["type"], "response.create");
        send_json(
            &mut socket,
            json!({"type": "response.created", "response": {"id": "resp1"}}),
        )
        .await;
        holding_tx.send(()).expect("holding signal");
        let _ = tokio::time::timeout(Duration::from_secs(2), socket.next()).await;
    });
    let headers = [];
    let body = body();
    let url = format!("{}/responses", fixture.base);
    let mut steering = Steering::new();
    let handle = steering.handle();
    let cancel = Cancel::new();
    let client = run(call(&url, &headers, &body), &mut steering, &cancel);
    let stop = async {
        holding_rx.await.expect("holding signal");
        cancel.cancel();
    };
    let (result, _) = tokio::join!(client, stop);
    fixture.join().await;

    assert!(matches!(result, Err(WsError::Cancelled)));
    drop(steering);
    assert!(!handle.steer("after cancel"));
}

async fn read_head(stream: &mut TcpStream) {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream
            .read_exact(&mut byte)
            .await
            .expect("handshake request");
        head.push(byte[0]);
    }
}

async fn refusal(status: u16, retry_after: Option<&str>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind refusal");
    let base = format!("http://{}", listener.local_addr().expect("refusal address"));
    let retry_after = retry_after.map(str::to_owned);
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept refusal");
        read_head(&mut stream).await;
        let mut head =
            format!("HTTP/1.1 {status} Refused\r\nContent-Length: 2\r\nConnection: close\r\n");
        if let Some(value) = retry_after {
            head.push_str(&format!("Retry-After: {value}\r\n"));
        }
        head.push_str("\r\nno");
        stream.write_all(head.as_bytes()).await.expect("refusal");
        stream.flush().await.expect("refusal flush");
    });
    (base, task)
}

async fn refusal_error(status: u16, retry_after: Option<&str>) -> WsError {
    let (base, task) = refusal(status, retry_after).await;
    let url = format!("{base}/responses");
    let headers = [];
    let body = body();
    let cancel = Cancel::new();
    let result = run(call(&url, &headers, &body), &mut Steering::new(), &cancel).await;
    finish(task).await;
    result.expect_err("refused upgrade")
}

#[tokio::test]
async fn a_refused_upgrade_is_classified_for_the_http_fallback() {
    match refusal_error(404, None).await {
        WsError::Fallback(detail) => {
            assert_eq!(detail, "WebSocket mode refused (HTTP 404).");
        }
        other => panic!("expected a fallback, got {other:?}"),
    }
    match refusal_error(429, Some("7")).await {
        WsError::Status(status) => {
            assert_eq!(status.status, 429);
            assert_eq!(status.retry_after, Some(7.0));
        }
        other => panic!("expected an API status, got {other:?}"),
    }
    match refusal_error(500, None).await {
        WsError::Status(status) => assert_eq!(status.status, 500),
        other => panic!("expected an API status, got {other:?}"),
    }
    match refusal_error(401, None).await {
        WsError::Status(status) => {
            assert_eq!(status.status, 401, "a 401 is an API answer, not a fallback")
        }
        other => panic!("expected an API status, got {other:?}"),
    }
}
