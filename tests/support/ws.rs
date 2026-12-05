//! A localhost Responses WebSocket fixture for the native web steering test: one held response,
//! one accepted `response.steer`, and its continuation. The same tokio-tungstenite pattern as the
//! native turn tests; no Python fixture and no real service.

#![allow(dead_code)]

use std::net::TcpListener;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::http::Request;
use tokio_tungstenite::{WebSocketStream, accept_hdr_async};

type Socket = WebSocketStream<TcpStream>;

pub struct SteerWs {
    pub base: String,
    thread: Option<JoinHandle<()>>,
}

impl SteerWs {
    pub fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ws fixture");
        listener
            .set_nonblocking(true)
            .expect("nonblocking ws fixture");
        let base = format!(
            "http://{}",
            listener.local_addr().expect("ws fixture address")
        );
        let thread = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("ws fixture runtime");
            runtime.block_on(async move {
                let listener =
                    tokio::net::TcpListener::from_std(listener).expect("ws fixture listener");
                let Ok(Ok((stream, _))) =
                    tokio::time::timeout(Duration::from_secs(10), listener.accept()).await
                else {
                    return;
                };
                let mut socket = accept_hdr_async(stream, |_: &Request<()>, response| Ok(response))
                    .await
                    .expect("upgrade ws fixture");
                let _create = next(&mut socket).await;
                send(
                    &mut socket,
                    json!({"type": "response.created", "response": {"id": "resp1"}}),
                )
                .await;
                send(
                    &mut socket,
                    json!({"type": "response.output_item.done", "output_index": 0,
                        "item": assistant("Half.")}),
                )
                .await;
                let _steer = next(&mut socket).await;
                send(
                    &mut socket,
                    json!({"type": "response.steer.accepted", "steer": {"id": "steer1"}}),
                )
                .await;
                send(&mut socket, completed("resp1", 100)).await;
                send(
                    &mut socket,
                    json!({"type": "response.created", "response": {"id": "resp2"}}),
                )
                .await;
                send(
                    &mut socket,
                    json!({"type": "response.output_item.done", "output_index": 0,
                        "item": assistant("Steered.")}),
                )
                .await;
                send(&mut socket, completed("resp2", 120)).await;
            });
        });
        Self {
            base,
            thread: Some(thread),
        }
    }
}

impl Drop for SteerWs {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn assistant(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}],
    })
}

fn completed(id: &str, input_tokens: u64) -> Value {
    json!({
        "type": "response.completed",
        "response": {"id": id, "status": "completed", "output": [],
            "usage": {"input_tokens": input_tokens, "output_tokens": 5}},
    })
}

async fn next(socket: &mut Socket) -> Value {
    loop {
        match socket.next().await.expect("ws read").expect("ws message") {
            Message::Text(text) => return serde_json::from_str(&text).expect("ws JSON"),
            Message::Close(_) => panic!("the client closed the ws fixture"),
            _ => continue,
        }
    }
}

async fn send(socket: &mut Socket, value: Value) {
    socket
        .send(Message::text(value.to_string()))
        .await
        .expect("ws send");
}
