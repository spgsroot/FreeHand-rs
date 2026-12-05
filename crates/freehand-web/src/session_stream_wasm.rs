//! Owns the browser's event stream, handshake, and reconnect check for one session at a time.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use js_sys::{Function, JSON, Promise, Reflect};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::spawn_local;
use web_sys::{Event, EventSource, MessageEvent};

use crate::{app_shell_wasm::request_json, session_flow};

#[wasm_bindgen]
#[derive(Default)]
pub struct SessionStream {
    current: RefCell<Option<Rc<Connection>>>,
}

#[wasm_bindgen]
impl SessionStream {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&self) {
        if let Some(connection) = self.current.take() {
            connection.close();
        }
    }

    pub fn start(
        &self,
        id: &str,
        current: Function,
        show: Function,
        notice: Function,
        reopen: Function,
    ) -> Result<Promise, JsValue> {
        self.stop();
        let source = EventSource::new(&format!("/api/sessions/{id}/events"))?;
        let mut resolve = None;
        let ready = Promise::new(&mut |on_ready, _| resolve = Some(on_ready));
        // Each listener holds only a weak reference; replacing the load drops its callbacks.
        let connection = Rc::new_cyclic(|this: &Weak<Connection>| {
            let events = this.clone();
            let message = Closure::new(move |message: MessageEvent| {
                if let Some(Err(error)) = events
                    .upgrade()
                    .map(|connection| connection.on_message(message))
                {
                    wasm_bindgen::throw_val(error);
                }
            });
            let events = this.clone();
            let error = Closure::new(move |_: Event| {
                if let Some(Err(error)) = events.upgrade().map(|connection| connection.on_error()) {
                    wasm_bindgen::throw_val(error);
                }
            });
            source.set_onmessage(Some(message.as_ref().unchecked_ref()));
            source.set_onerror(Some(error.as_ref().unchecked_ref()));
            Connection {
                source,
                current,
                show,
                notice,
                reopen,
                ready: RefCell::new(resolve),
                greeted: Cell::new(false),
                reconnecting: Cell::new(false),
                closed: Cell::new(false),
                _message: message,
                _error: error,
            }
        });
        self.current.replace(Some(connection));
        Ok(ready)
    }
}

impl Drop for SessionStream {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Connection {
    source: EventSource,
    current: Function,
    show: Function,
    notice: Function,
    reopen: Function,
    ready: RefCell<Option<Function>>,
    greeted: Cell<bool>,
    reconnecting: Cell<bool>,
    closed: Cell<bool>,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _error: Closure<dyn FnMut(Event)>,
}

impl Connection {
    fn current(&self) -> Result<bool, JsValue> {
        Ok(!self.closed.get() && self.current.call0(&JsValue::UNDEFINED)?.is_truthy())
    }

    fn ready(&self) {
        if let Some(resolve) = self.ready.take() {
            let _ = resolve.call0(&JsValue::UNDEFINED);
        }
    }

    fn close(&self) {
        self.closed.set(true);
        self.source.set_onmessage(None);
        self.source.set_onerror(None);
        self.source.close();
        // EventSource.close() does not settle a pending wait for the first event.
        self.ready();
    }

    fn notice(&self, message: &str) -> Result<(), JsValue> {
        self.notice
            .call1(&JsValue::UNDEFINED, &JsValue::from_str(message))?;
        Ok(())
    }

    fn on_message(&self, message: MessageEvent) -> Result<(), JsValue> {
        if !self.current()? {
            self.close();
            return Ok(());
        }
        let event = JSON::parse(
            &message
                .data()
                .as_string()
                .expect("EventSource data is text"),
        )?;
        if self.reconnecting.replace(false) {
            self.notice("")?;
        }
        let kind = string_property(&event, "type")?;
        let resumed = Reflect::get(&event, &JsValue::from_str("resumed"))?.is_truthy();
        let plan = session_flow::stream_message(self.greeted.get(), true, &kind, resumed);
        if plan.reload {
            self.reopen.call0(&JsValue::UNDEFINED)?;
            return Ok(());
        }
        self.greeted.set(plan.greeted);
        if plan.show {
            self.show.call1(&JsValue::UNDEFINED, &event)?;
        }
        if plan.ready {
            self.ready();
        }
        Ok(())
    }

    fn on_error(self: &Rc<Self>) -> Result<(), JsValue> {
        let plan = session_flow::stream_error(
            self.greeted.get(),
            self.current()?,
            !self.closed.get(),
            self.source.ready_state() == EventSource::CLOSED,
        );
        if plan.reconnect {
            self.reconnecting.set(true);
            self.notice("Connection interrupted — reconnecting…")?;
        }
        if plan.watch {
            self.watch(1000)?;
        }
        if plan.ready {
            self.ready();
        }
        Ok(())
    }

    fn watch(self: &Rc<Self>, delay_ms: i32) -> Result<(), JsValue> {
        let connection = Rc::downgrade(self);
        let check = Closure::once_into_js(move || {
            spawn_local(async move {
                if let Err(error) = Self::check_server(connection).await {
                    wasm_bindgen::throw_val(error);
                }
            });
        });
        web_sys::window()
            .expect("the page has a window")
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                check.unchecked_ref(),
                delay_ms,
            )?;
        Ok(())
    }

    async fn check_server(connection: Weak<Self>) -> Result<(), JsValue> {
        if let Some(active) = connection.upgrade() {
            if !active.current()? {
                return Ok(());
            }
        } else {
            return Ok(());
        }
        let response = request_json("/api/ping", None).await;
        let Some(active) = connection.upgrade() else {
            return Ok(());
        };
        if !active.current()? {
            return Ok(());
        }
        let (code, message) = if let Err(error) = &response {
            (
                string_property(error, "code")?,
                string_property(error, "message")?,
            )
        } else {
            (String::new(), String::new())
        };
        let plan = session_flow::server_check(true, response.is_ok(), &code, &message);
        if plan.clear_notice {
            active.reconnecting.set(false);
            active.notice("")?;
        }
        if plan.reopen {
            active.reopen.call0(&JsValue::UNDEFINED)?;
        }
        if let Some(notice) = plan.notice {
            active.notice(&notice)?;
        }
        if plan.retry {
            active.watch(3000)?;
        }
        Ok(())
    }
}

fn string_property(value: &JsValue, key: &str) -> Result<String, JsValue> {
    Ok(Reflect::get(value, &JsValue::from_str(key))?
        .as_string()
        .unwrap_or_default())
}
