//! The page's presentation helpers: small things (toasts, notices, diagnostics, copy, theme,
//! formatters), the conversation's follow/latest/welcome/working/notification chrome, the panel
//! resize, and the header's state. The page keeps thin callable names; the nodes, timers, listeners
//! and async browser work live here.
//!
//! The rules themselves are in [`crate::presentation`]; this module reads the page's `view`, calls
//! the Rust transcript, notification and welcome modules, and borrows the page's other controls
//! through the callbacks it binds once at startup.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use js_sys::{Array, Date, Function, JSON, Object, Promise, Reflect, Set};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, future_to_promise, spawn_local};
use web_sys::{
    Document, Element, Event, EventTarget, FocusOptions, HtmlElement, KeyboardEvent,
    MutationObserver, MutationObserverInit, MutationRecord, Node, NodeList, Notification,
    NotificationOptions, PointerEvent, ResizeObserver, ScrollBehavior, ScrollToOptions, Window,
};

use crate::presentation as rules;

fn window() -> Result<Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
}

fn document() -> Result<Document, JsValue> {
    window()?
        .document()
        .ok_or_else(|| JsValue::from_str("the page has no document"))
}

fn prop(object: &JsValue, name: &str) -> JsValue {
    Reflect::get(object, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED)
}

fn set_prop(object: &JsValue, name: &str, value: &JsValue) {
    let _ = Reflect::set(object, &JsValue::from_str(name), value);
}

fn string_prop(object: &JsValue, name: &str) -> String {
    prop(object, name).as_string().unwrap_or_default()
}

fn function_of(object: &JsValue, name: &str) -> Result<Function, JsValue> {
    prop(object, name)
        .dyn_into::<Function>()
        .map_err(|_| JsValue::from_str(&format!("the page has no {name}")))
}

fn function_at(object: &JsValue, name: &str) -> Option<Function> {
    prop(object, name).dyn_into::<Function>().ok()
}

/// The page's `String(value)`: primitives as written, objects by their own toString.
fn js_string(value: &JsValue) -> String {
    if let Some(text) = value.as_string() {
        return text;
    }
    if value.is_undefined() {
        return "undefined".to_owned();
    }
    if value.is_null() {
        return "null".to_owned();
    }
    let global = js_sys::global();
    Reflect::get(&global, &JsValue::from_str("String"))
        .ok()
        .and_then(|string| string.dyn_into::<Function>().ok())
        .and_then(|string| string.call1(&JsValue::NULL, value).ok())
        .and_then(|text| text.as_string())
        .unwrap_or_default()
}

/// The page's `detail || ""` then `String(...)`.
fn text_or_empty(value: &JsValue) -> String {
    if value.is_truthy() {
        js_string(value)
    } else {
        String::new()
    }
}

fn same(a: &JsValue, b: &JsValue) -> bool {
    js_sys::Object::is(a, b)
}

fn element_from(value: &JsValue) -> Option<Element> {
    value.clone().dyn_into::<Element>().ok()
}

fn set_timeout(callback: &Function, delay: i32) -> i32 {
    window()
        .ok()
        .and_then(|window| {
            window
                .set_timeout_with_callback_and_timeout_and_arguments_0(callback, delay)
                .ok()
        })
        .unwrap_or(-1)
}

fn paint_tick(log: &Element, view: &JsValue) {
    let Ok(boxes) = log.query_selector_all(".turn.live > summary > .took") else {
        return;
    };
    let Some(took) = boxes
        .item(boxes.length().saturating_sub(1))
        .and_then(|node| node.dyn_into::<Element>().ok())
    else {
        return;
    };
    let start = prop(view, "turnStart").as_f64().unwrap_or(0.0);
    if start == 0.0 || start.is_nan() {
        return;
    }
    took.set_text_content(Some(&crate::conversation::duration(
        (Date::now() - start) / 1000.0,
    )));
}

fn clear_timeout(handle: Option<i32>) {
    if let Some(handle) = handle.filter(|handle| *handle >= 0)
        && let Ok(window) = window()
    {
        window.clear_timeout_with_handle(handle);
    }
}

fn copy_object(value: &JsValue) -> Object {
    Object::assign(&Object::new(), value.unchecked_ref())
}

struct Listener {
    target: EventTarget,
    event: String,
    capture: bool,
    closure: Closure<dyn FnMut(Event)>,
}

impl Listener {
    fn new(
        target: &EventTarget,
        event: &str,
        capture: bool,
        closure: Closure<dyn FnMut(Event)>,
    ) -> Result<Self, JsValue> {
        let function: &Function = closure.as_ref().unchecked_ref();
        if capture {
            target.add_event_listener_with_callback_and_bool(event, function, true)?;
        } else {
            target.add_event_listener_with_callback(event, function)?;
        }
        Ok(Self {
            target: target.clone(),
            event: event.to_owned(),
            capture,
            closure,
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let function: &Function = self.closure.as_ref().unchecked_ref();
        if self.capture {
            let _ = self.target.remove_event_listener_with_callback_and_bool(
                &self.event,
                function,
                true,
            );
        } else {
            let _ = self
                .target
                .remove_event_listener_with_callback(&self.event, function);
        }
    }
}

struct Hooks {
    open_session: Function,
    connect: Function,
    pick_project: Function,
    service_tile: Function,
    bind_reply_images: Function,
    sync_models: Function,
    prefetch_models: Function,
    draw_model: Function,
    set_changes: Function,
    session_groups: Function,
    composer: Function,
    transcript: Function,
    events: Function,
    sidebar: Function,
    session_menu: Function,
    undo: Function,
    pick_rewind: Function,
    show_context: Function,
    copy_last: Function,
    load_overview: Function,
}

impl Hooks {
    fn new(value: &JsValue) -> Result<Self, JsValue> {
        Ok(Self {
            open_session: function_of(value, "openSession")?,
            connect: function_of(value, "connect")?,
            pick_project: function_of(value, "pickProject")?,
            service_tile: function_of(value, "serviceTile")?,
            bind_reply_images: function_of(value, "bindReplyImages")?,
            sync_models: function_of(value, "syncModels")?,
            prefetch_models: function_of(value, "prefetchModels")?,
            draw_model: function_of(value, "drawModel")?,
            set_changes: function_of(value, "setChanges")?,
            session_groups: function_of(value, "sessionGroups")?,
            composer: function_of(value, "composer")?,
            transcript: function_of(value, "transcript")?,
            events: function_of(value, "events")?,
            sidebar: function_of(value, "sidebar")?,
            session_menu: function_of(value, "sessionMenu")?,
            undo: function_of(value, "undo")?,
            pick_rewind: function_of(value, "pickRewind")?,
            show_context: function_of(value, "showContext")?,
            copy_last: function_of(value, "copyLast")?,
            load_overview: function_of(value, "loadOverview")?,
        })
    }
}

struct Diag {
    at: String,
    where_: String,
    detail: String,
}

struct ToastObserver {
    observer: MutationObserver,
    #[allow(dead_code)]
    callback: Closure<dyn FnMut(Array, MutationObserver)>,
}

struct Tick {
    handle: i32,
    #[allow(dead_code)]
    callback: Closure<dyn FnMut()>,
}

type ResizeCallback = Closure<dyn FnMut(Array, ResizeObserver)>;

struct Dialogs {
    observer: RefCell<Option<ToastObserver>>,
}

struct Inner {
    view: JsValue,
    desktop: JsValue,
    log: Element,
    hooks: Hooks,
    diag: RefCell<Vec<Diag>>,
    last_scroll_top: Cell<f64>,
    tick: RefCell<Option<Tick>>,
    arriving: Cell<Option<i32>>,
    dialogs: Dialogs,
    listeners: RefCell<Vec<Listener>>,
    resized: RefCell<Option<ResizeObserver>>,
    resized_callback: RefCell<Option<ResizeCallback>>,
    reading: Rc<RefCell<Option<JsValue>>>,
    weak: Weak<Inner>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        clear_timeout(self.arriving.take());
        if let Some(tick) = self.tick.borrow_mut().take()
            && tick.handle >= 0
            && let Ok(window) = window()
        {
            window.clear_interval_with_handle(tick.handle);
        }
        if let Some(dialogs) = self.dialogs.observer.borrow_mut().take() {
            dialogs.observer.disconnect();
        }
        if let Some(observer) = self.resized.borrow_mut().take() {
            observer.disconnect();
        }
    }
}

impl Inner {
    fn install(self: &Rc<Self>) -> Result<(), JsValue> {
        let window = window()?;
        let log = self.log.clone();
        let view = self.view.clone();
        let tick = Closure::<dyn FnMut()>::new(move || paint_tick(&log, &view));
        let handle = window.set_interval_with_callback_and_timeout_and_arguments_0(
            tick.as_ref().unchecked_ref(),
            1000,
        )?;
        *self.tick.borrow_mut() = Some(Tick {
            handle,
            callback: tick,
        });

        let weak = Rc::downgrade(self);
        let error = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let error = prop(event.as_ref(), "error");
            let detail = if error.is_truthy() && prop(&error, "stack").is_truthy() {
                prop(&error, "stack")
            } else {
                prop(event.as_ref(), "message")
            };
            inner.record_diag("error", &detail);
            let message = prop(event.as_ref(), "message");
            let message = if message.is_truthy() {
                js_string(&message)
            } else {
                "unknown".to_owned()
            };
            let _ = inner.notice(&format!("Unexpected interface error: {message}"), true);
        });
        self.listeners.borrow_mut().push(Listener::new(
            window.unchecked_ref::<EventTarget>(),
            "error",
            false,
            error,
        )?);

        let weak = Rc::downgrade(self);
        let rejection = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let reason = prop(event.as_ref(), "reason");
            let message = prop(&reason, "message");
            let message = if message.is_truthy() {
                js_string(&message)
            } else if reason.is_truthy() {
                js_string(&reason)
            } else {
                "unhandled promise rejection".to_owned()
            };
            let detail = if reason.is_truthy() && prop(&reason, "stack").is_truthy() {
                prop(&reason, "stack")
            } else {
                JsValue::from_str(&message)
            };
            inner.record_diag("rejection", &detail);
            let _ = inner.notice(&format!("Unexpected error: {message}"), true);
        });
        self.listeners.borrow_mut().push(Listener::new(
            window.unchecked_ref::<EventTarget>(),
            "unhandledrejection",
            false,
            rejection,
        )?);

        let favicon = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(target) = prop(event.as_ref(), "target").dyn_into::<Element>().ok() else {
                return;
            };
            if target.tag_name() != "IMG" || !target.class_list().contains("web-favicon") {
                return;
            }
            let host = target.get_attribute("data-host").unwrap_or_default();
            target.set_outer_html(&crate::markdown_wasm::favicon_fallback(host));
        });
        let document = window
            .document()
            .ok_or_else(|| JsValue::from_str("the page has no document"))?;
        self.listeners.borrow_mut().push(Listener::new(
            document.unchecked_ref::<EventTarget>(),
            "error",
            true,
            favicon,
        )?);
        Ok(())
    }

    fn focus_input(&self) {
        if let Ok(document) = document()
            && let Some(input) = document
                .get_element_by_id("input")
                .and_then(|input| input.dyn_into::<HtmlElement>().ok())
        {
            let _ = input.focus();
        }
    }

    fn announce(&self, text: &str) -> Result<(), JsValue> {
        let Some(box_) = document()?.get_element_by_id("announce") else {
            return Ok(());
        };
        box_.set_text_content(Some(""));
        let text = text.to_owned();
        let show = Closure::once_into_js(move || box_.set_text_content(Some(&text)));
        set_timeout(show.unchecked_ref(), rules::ANNOUNCE_DELAY_MS);
        Ok(())
    }

    fn record_diag(&self, where_: &str, detail: &JsValue) {
        let detail = rules::diag_detail(&text_or_empty(detail));
        let at = Date::new_0()
            .to_iso_string()
            .as_string()
            .unwrap_or_default();
        let mut diag = self.diag.borrow_mut();
        diag.push(Diag {
            at,
            where_: where_.to_owned(),
            detail,
        });
        if diag.len() > rules::DIAG_LIMIT {
            diag.remove(0);
        }
    }

    fn failed(&self, error: &JsValue, show: bool) -> Result<(), JsValue> {
        let detail = {
            let stack = prop(error, "stack");
            if stack.is_truthy() {
                stack
            } else {
                let message = prop(error, "message");
                if message.is_truthy() {
                    message
                } else {
                    error.clone()
                }
            }
        };
        self.record_diag("ui", &detail);
        if show {
            let message = prop(error, "message");
            let message = if message.is_truthy() {
                js_string(&message)
            } else {
                "Something went wrong.".to_owned()
            };
            let copy_diag = !(error.is_truthy() && prop(error, "code").is_truthy());
            self.notice(&message, copy_diag)?;
        }
        Ok(())
    }

    fn diagnostics_json(&self) -> Result<String, JsValue> {
        let payload = Object::new();
        let overview = prop(&self.view, "overview");
        if overview.is_truthy() {
            set_prop(payload.as_ref(), "version", &prop(&overview, "version"));
        }
        let platform = if self.desktop.is_truthy() {
            let platform = prop(&self.desktop, "platform");
            if platform.is_truthy() {
                platform
            } else {
                JsValue::from_str("web")
            }
        } else {
            JsValue::from_str("web")
        };
        set_prop(payload.as_ref(), "platform", &platform);
        set_prop(payload.as_ref(), "session", &prop(&self.view, "session"));
        let errors = Array::new();
        for entry in self.diag.borrow().iter() {
            let item = Object::new();
            set_prop(item.as_ref(), "at", &JsValue::from_str(&entry.at));
            set_prop(item.as_ref(), "where", &JsValue::from_str(&entry.where_));
            set_prop(item.as_ref(), "detail", &JsValue::from_str(&entry.detail));
            errors.push(item.as_ref());
        }
        set_prop(payload.as_ref(), "errors", errors.as_ref());
        let text = JSON::stringify_with_replacer_and_space(
            payload.as_ref(),
            &JsValue::NULL,
            &JsValue::from_f64(2.0),
        )?;
        Ok(text.as_string().unwrap_or_default())
    }

    fn notice(&self, text: &str, copy_diag: bool) -> Result<(), JsValue> {
        let Some(box_) = document()?.get_element_by_id("notice") else {
            return Ok(());
        };
        box_.replace_children_with_node_0();
        if text.is_empty() {
            box_.set_attribute("hidden", "")?;
            return Ok(());
        }
        let span = document()?.create_element("span")?;
        span.set_text_content(Some(text));
        box_.append_child(span.as_ref())?;
        let close = document()?.create_element("button")?;
        close.set_class_name("icon close");
        close.set_text_content(Some("✕"));
        close.set_attribute("type", "button")?;
        close.set_attribute("aria-label", "Dismiss")?;
        {
            let weak = self.weak.clone();
            let clicked = Closure::<dyn FnMut(Event)>::new(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let _ = inner.notice("", false);
                    inner.focus_input();
                }
            });
            close.add_event_listener_with_callback("click", clicked.as_ref().unchecked_ref())?;
            clicked.forget();
        }
        if copy_diag && !self.diag.borrow().is_empty() {
            let button = document()?.create_element("button")?;
            button.set_class_name("btn");
            button.set_text_content(Some("Copy diagnostics"));
            button.set_attribute("type", "button")?;
            if let Some(style) = button.dyn_ref::<HtmlElement>() {
                let _ = style.style().set_property("margin-left", "10px");
            }
            let payload = self.diagnostics_json()?;
            let weak = self.weak.clone();
            let clicked = Closure::<dyn FnMut(Event)>::new(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let _ = inner.copy(
                        payload.clone(),
                        "diagnostics copied".to_owned(),
                        JsValue::NULL,
                    );
                }
            });
            button.add_event_listener_with_callback("click", clicked.as_ref().unchecked_ref())?;
            clicked.forget();
            box_.append_child(&button)?;
        }
        box_.append_child(&close)?;
        box_.remove_attribute("hidden")?;
        Ok(())
    }

    fn apply_theme(&self, theme: &JsValue) -> Result<(), JsValue> {
        let root = document()?
            .document_element()
            .ok_or_else(|| JsValue::from_str("the page has no root element"))?;
        match theme.as_string().as_deref() {
            Some("light") | Some("dark") => root.set_attribute("data-theme", &js_string(theme))?,
            _ => root.remove_attribute("data-theme")?,
        }
        Ok(())
    }

    fn copy(&self, text: String, said: String, button: JsValue) -> Promise {
        let inner = self.self_rc();
        future_to_promise(async move {
            if JsFuture::from(clipboard_write(&text)).await.is_ok() {
                if button.is_truthy() {
                    inner.copy_feedback(&button, &said);
                } else {
                    inner.toast(&said, JsValue::NULL, JsValue::NULL)?;
                }
            } else {
                inner.toast(
                    "could not reach the clipboard",
                    JsValue::NULL,
                    JsValue::NULL,
                )?;
            }
            Ok(JsValue::UNDEFINED)
        })
    }

    fn self_rc(&self) -> Rc<Inner> {
        self.weak
            .upgrade()
            .expect("the page's presentation owns its helpers")
    }

    fn copy_feedback(&self, button: &JsValue, said: &str) {
        let Some(button_element) = element_from(button) else {
            return;
        };
        let original = prop(button, "_copyOriginal");
        if !original.is_truthy() {
            let html = button_element.inner_html();
            let title = prop(button, "title");
            let label = button_element.get_attribute("aria-label");
            let stored = Array::new();
            stored.push(&JsValue::from_str(&html));
            stored.push(&title);
            stored.push(&label.as_deref().map_or(JsValue::NULL, JsValue::from_str));
            set_prop(button, "_copyOriginal", stored.as_ref());
        }
        if let Some(timer) = prop(button, "_copyTimer").as_f64()
            && let Ok(window) = window()
        {
            window.clear_timeout_with_handle(timer as i32);
        }
        if let Some(element) = button_element.dyn_ref::<HtmlElement>() {
            element.set_inner_html("");
        }
        if let Ok(check) = crate::app_shell_wasm::app_icon("check") {
            button_element.append_child(&check).ok();
        }
        let _ = button_element.class_list().add_1("copied");
        set_prop(button, "title", &JsValue::from_str("Copied"));
        let _ = button_element.set_attribute("aria-label", "Copied");
        let restore_button = button.clone();
        let restore = Closure::once_into_js(move || {
            let Some(button) = element_from(&restore_button) else {
                return;
            };
            let original = prop(&button, "_copyOriginal");
            if let Some(values) = original.dyn_ref::<Array>() {
                let html = values.get(0).as_string().unwrap_or_default();
                button.set_inner_html(&html);
                let title = values.get(1);
                set_prop(button.as_ref(), "title", &title);
                let label = values.get(2);
                if label.is_null() {
                    let _ = button.remove_attribute("aria-label");
                } else if let Some(label) = label.as_string() {
                    let _ = button.set_attribute("aria-label", &label);
                }
            }
            let _ = button.class_list().remove_1("copied");
            set_prop(button.as_ref(), "_copyOriginal", &JsValue::NULL);
        });
        let handle = set_timeout(restore.unchecked_ref(), rules::COPY_FEEDBACK_MS);
        set_prop(button, "_copyTimer", &JsValue::from_f64(f64::from(handle)));
        let _ = self.announce(said);
    }

    fn toast(&self, text: &str, action: JsValue, mark: JsValue) -> Result<Element, JsValue> {
        let document = document()?;
        let host = document
            .get_element_by_id("toasts")
            .ok_or_else(|| JsValue::from_str("the page has no toasts host"))?;
        let node = document.create_element("div")?;
        node.set_class_name("toast");
        if mark.as_string().as_deref() == Some("done") {
            let badge = document.create_element("span")?;
            badge.set_class_name("toast-mark");
            badge.set_attribute("aria-hidden", "true")?;
            if let Ok(check) = crate::app_shell_wasm::app_icon("check") {
                badge.append_child(&check)?;
            }
            node.append_child(&badge)?;
        }
        let message = document.create_element("span")?;
        message.set_class_name("toast-message");
        message.set_text_content(Some(&rules::cap(text)));
        node.append_child(&message)?;

        let timer = Rc::new(Cell::new(None::<i32>));
        let action_ms = action.is_truthy();
        let arm: Rc<dyn Fn()> = {
            let node = node.clone();
            let timer = Rc::clone(&timer);
            Rc::new(move || {
                clear_timeout(timer.get());
                let node = node.clone();
                let leave = Closure::once_into_js(move || {
                    if !node.is_connected() {
                        return;
                    }
                    let _ = node.class_list().add_1("out");
                    let node = node.clone();
                    let remove = Closure::once_into_js(move || node.remove());
                    set_timeout(remove.unchecked_ref(), rules::TOAST_LEAVE_MS);
                });
                let delay = if action_ms {
                    rules::TOAST_ACTION_MS
                } else {
                    rules::TOAST_MS
                };
                timer.set(Some(set_timeout(leave.unchecked_ref(), delay)));
            })
        };
        let pause: Rc<dyn Fn()> = {
            let timer = Rc::clone(&timer);
            Rc::new(move || clear_timeout(timer.get()))
        };
        {
            let pause = Rc::clone(&pause);
            let listener = Closure::<dyn FnMut(Event)>::new(move |_| pause());
            node.add_event_listener_with_callback(
                "pointerenter",
                listener.as_ref().unchecked_ref(),
            )?;
            listener.forget();
        }
        {
            let arm = Rc::clone(&arm);
            let listener = Closure::<dyn FnMut(Event)>::new(move |_| arm());
            node.add_event_listener_with_callback(
                "pointerleave",
                listener.as_ref().unchecked_ref(),
            )?;
            listener.forget();
        }
        {
            let pause = Rc::clone(&pause);
            let listener = Closure::<dyn FnMut(Event)>::new(move |_| pause());
            node.add_event_listener_with_callback("focusin", listener.as_ref().unchecked_ref())?;
            listener.forget();
        }
        {
            let arm = Rc::clone(&arm);
            let node_contains = node.clone();
            let listener = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let related = prop(event.as_ref(), "relatedTarget");
                let inside = related
                    .dyn_into::<Node>()
                    .ok()
                    .is_some_and(|related| node_contains.contains(Some(&related)));
                if !inside {
                    arm();
                }
            });
            node.add_event_listener_with_callback("focusout", listener.as_ref().unchecked_ref())?;
            listener.forget();
        }
        if let Some(action) = action.dyn_ref::<Array>() {
            let label = action.get(0).as_string().unwrap_or_default();
            let run = action.get(1).dyn_into::<Function>().ok();
            let button = document.create_element("button")?;
            button.set_text_content(Some(&label));
            button.set_attribute("type", "button")?;
            let timer = Rc::clone(&timer);
            let action_node = node.clone();
            let listener = Closure::<dyn FnMut(Event)>::new(move |_| {
                clear_timeout(timer.get());
                action_node.remove();
                if let Some(run) = &run {
                    let _ = run.call0(&JsValue::NULL);
                }
            });
            button.add_event_listener_with_callback("click", listener.as_ref().unchecked_ref())?;
            listener.forget();
            node.append_child(&button)?;
        }

        host.append_child(&node)?;
        self.watch_dialogs(&host)?;
        place_toasts(&host)?;
        arm();
        Ok(node)
    }

    fn watch_dialogs(&self, host: &Element) -> Result<(), JsValue> {
        if self.dialogs.observer.borrow().is_some() {
            return Ok(());
        }
        let host = host.clone();
        let callback = Closure::<dyn FnMut(Array, MutationObserver)>::new(
            move |records: Array, _observer: MutationObserver| {
                if dialogs_changed(&records, &host) {
                    let _ = place_toasts(&host);
                }
            },
        );
        let observer = MutationObserver::new(callback.as_ref().unchecked_ref())?;
        let body = document()?
            .body()
            .ok_or_else(|| JsValue::from_str("the page has no body"))?;
        let init = MutationObserverInit::new();
        init.set_child_list(true);
        init.set_subtree(true);
        init.set_attributes(true);
        let filter = Array::new();
        filter.push(&JsValue::from_str("open"));
        init.set_attribute_filter(filter.as_ref());
        observer.observe_with_options(body.as_ref(), &init)?;
        *self.dialogs.observer.borrow_mut() = Some(ToastObserver { observer, callback });
        Ok(())
    }

    fn near_bottom(&self) -> bool {
        !matches!(prop(&self.view, "stuck").as_bool(), Some(false))
    }

    fn distance_from_bottom(&self) -> f64 {
        scroll_metric(&self.log, "scrollHeight")
            - scroll_metric(&self.log, "scrollTop")
            - scroll_metric(&self.log, "clientHeight")
    }

    fn sync_latest(&self) -> Result<(), JsValue> {
        let Some(button) = document()?.get_element_by_id("latest") else {
            return Ok(());
        };
        let near = self.near_bottom();
        let hidden = rules::latest_hidden(
            near,
            self.distance_from_bottom(),
            prop(&self.view, "session").is_truthy(),
        );
        if hidden {
            button.set_attribute("hidden", "")?;
        } else {
            button.remove_attribute("hidden")?;
        }
        let unseen = prop(&self.view, "unseenContent").is_truthy();
        button.set_text_content(Some(rules::latest_label(unseen)));
        Ok(())
    }

    fn set_follow(&self, stuck: bool) {
        set_prop(&self.view, "stuck", &JsValue::from_bool(stuck));
    }

    fn set_unseen(&self, unseen: bool) {
        set_prop(&self.view, "unseenContent", &JsValue::from_bool(unseen));
    }

    fn to_bottom(&self) -> Result<(), JsValue> {
        self.set_follow(true);
        self.set_unseen(false);
        let bottom = scroll_metric(&self.log, "scrollHeight");
        set_scroll_metric(&self.log, "scrollTop", bottom);
        self.last_scroll_top
            .set(scroll_metric(&self.log, "scrollTop"));
        self.sync_latest()
    }

    fn follow_scroll(&self) -> Result<(), JsValue> {
        let scroll_top = scroll_metric(&self.log, "scrollTop");
        let result = rules::follow(
            scroll_top,
            self.last_scroll_top.get(),
            self.distance_from_bottom(),
            self.near_bottom(),
            prop(&self.view, "unseenContent").is_truthy(),
        );
        self.set_follow(result.stuck);
        self.set_unseen(result.unseen);
        self.last_scroll_top.set(scroll_top);
        self.sync_latest()
    }

    fn latest(&self) -> Result<(), JsValue> {
        let reduced = window()?
            .match_media("(prefers-reduced-motion: reduce)")
            .ok()
            .flatten()
            .is_some_and(|query| query.matches());
        if reduced {
            return self.to_bottom();
        }
        self.set_follow(true);
        self.set_unseen(false);
        self.last_scroll_top
            .set(scroll_metric(&self.log, "scrollTop"));
        let options = ScrollToOptions::new();
        options.set_top(self.log.scroll_height() as f64);
        options.set_behavior(ScrollBehavior::Smooth);
        self.log.scroll_to_with_scroll_to_options(&options);
        self.sync_latest()
    }

    fn leave_bottom(&self) -> Result<(), JsValue> {
        self.set_follow(false);
        self.sync_latest()
    }

    fn code_action(&self, event: &JsValue) -> Result<(), JsValue> {
        let Some(target) = prop(event, "target").dyn_into::<Element>().ok() else {
            return Ok(());
        };
        let Some(button) = target.closest("[data-copy], [data-wrap]")? else {
            return Ok(());
        };
        let Some(block) = button.closest(".code")? else {
            return Ok(());
        };
        if button.has_attribute("data-copy") {
            if let Some(code) = block.query_selector("code")? {
                let text = code.text_content().unwrap_or_default();
                let _ = self.copy(text, "code copied".to_owned(), button.into());
            }
            return Ok(());
        }
        let reading = self.reading_position();
        let wrapped = block.class_list().toggle("wrap")?;
        button.set_attribute("aria-pressed", &wrapped.to_string())?;
        let title = if wrapped {
            "Unwrap lines"
        } else {
            "Wrap lines"
        };
        set_prop(button.as_ref(), "title", &JsValue::from_str(title));
        button.set_attribute("aria-label", title)?;
        self.restore_reading(&reading);
        Ok(())
    }

    fn more_menu(&self) -> Result<(), JsValue> {
        let session = prop(&self.view, "session");
        let state = prop(&self.view, "state");
        if !session.is_truthy() || !state.is_truthy() {
            return Ok(());
        }
        let used = if prop(&state, "context_window").is_truthy() {
            format!(
                "{} of {} tokens in context",
                rules::tokens(prop(&state, "context_tokens").as_f64().unwrap_or(0.0)),
                rules::tokens(prop(&state, "context_window").as_f64().unwrap_or(0.0))
            )
        } else {
            String::new()
        };
        let cost = prop(&state, "cost");
        let extra = Array::new();
        if !used.is_empty() || cost.is_truthy() {
            let cost_text = if cost.is_truthy() {
                js_string(&cost)
            } else {
                String::new()
            };
            let joined = [used, cost_text]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            let row = Array::new();
            row.push(&JsValue::from_str(&joined));
            extra.push(row.as_ref());
        }
        for (label, action) in [
            ("Undo those changes", self.hooks.undo.clone()),
            (
                "Go back to an earlier message",
                self.hooks.pick_rewind.clone(),
            ),
            (
                "Look inside the model's context",
                self.hooks.show_context.clone(),
            ),
            ("Copy the last reply", self.hooks.copy_last.clone()),
        ] {
            let row = Array::new();
            row.push(&JsValue::from_str(label));
            let clicked = Closure::once_into_js(move || {
                let _ = action.call0(&JsValue::NULL);
            });
            row.push(clicked.unchecked_ref::<Function>());
            extra.push(row.as_ref());
        }
        extra.push(&JsValue::from_str("-"));
        let cwd = prop(&state, "cwd");
        let inner = self.self_rc();
        let row = Array::new();
        row.push(&JsValue::from_str("Copy working directory"));
        let clicked = Closure::once_into_js(move || {
            let _ = inner.copy(
                js_string(&cwd),
                "working directory copied".to_owned(),
                JsValue::NULL,
            );
        });
        row.push(clicked.unchecked_ref::<Function>());
        extra.push(row.as_ref());
        extra.push(&JsValue::from_str("-"));
        let anchor = document()?
            .get_element_by_id("more")
            .ok_or_else(|| JsValue::from_str("the page has no session menu button"))?;
        let rows = self.hooks.session_menu.call5(
            &JsValue::NULL,
            &session,
            &prop(&state, "title"),
            &state,
            anchor.as_ref(),
            extra.as_ref(),
        )?;
        crate::app_dialogs_wasm::app_pop_menu(&anchor, rows, "")?;
        Ok(())
    }

    fn install_title(self: &Rc<Self>) -> Result<(), JsValue> {
        let Some(title) = document()?.get_element_by_id("title") else {
            return Ok(());
        };
        let weak = Rc::downgrade(self);
        let target = title.clone();
        let keys = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let Ok(key) = event.dyn_into::<KeyboardEvent>() else {
                return;
            };
            if key.key() == "Enter"
                && target
                    .dyn_ref::<HtmlElement>()
                    .is_none_or(|title| !title.is_content_editable())
                && !composing(&key)
            {
                key.prevent_default();
                target.unchecked_ref::<HtmlElement>().click();
            }
            let _ = inner;
        });
        self.listeners.borrow_mut().push(Listener::new(
            title.unchecked_ref::<EventTarget>(),
            "keydown",
            false,
            keys,
        )?);
        let weak = Rc::downgrade(self);
        let clicks = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            if let Some(inner) = weak.upgrade() {
                let _ = inner.begin_rename();
            }
        });
        self.listeners.borrow_mut().push(Listener::new(
            title.unchecked_ref::<EventTarget>(),
            "click",
            false,
            clicks,
        )?);
        Ok(())
    }

    fn begin_rename(&self) -> Result<(), JsValue> {
        if RENAME.with(|slot| slot.borrow().is_some()) {
            return Ok(());
        }
        let Some(title) = document()?.get_element_by_id("title") else {
            return Ok(());
        };
        if !prop(&self.view, "session").is_truthy()
            || title
                .dyn_ref::<HtmlElement>()
                .is_some_and(|title| title.is_content_editable())
        {
            return Ok(());
        }
        let _ = Reflect::set(
            title.as_ref(),
            &JsValue::from_str("contentEditable"),
            &JsValue::TRUE,
        );
        let element = title.unchecked_ref::<HtmlElement>();
        let _ = element.focus();
        if let Ok(Some(selection)) = document()?.get_selection() {
            let _ = selection.select_all_children(title.unchecked_ref::<Node>());
        }
        let weak = Rc::downgrade(&self.self_rc());
        let target = title.clone();
        let keys = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let Ok(key) = event.dyn_into::<KeyboardEvent>() else {
                return;
            };
            if composing(&key) {
                return;
            }
            if key.key() == "Enter" {
                key.prevent_default();
                let _ = target.unchecked_ref::<HtmlElement>().blur();
            } else if key.key() == "Escape" {
                key.prevent_default();
                key.stop_propagation();
                let current = prop(&prop(&inner.view, "state"), "title")
                    .as_string()
                    .unwrap_or_default();
                target.set_text_content(Some(&current));
                let _ = target.unchecked_ref::<HtmlElement>().blur();
                inner.focus_input();
            }
        });
        let key_listener =
            Listener::new(title.unchecked_ref::<EventTarget>(), "keydown", false, keys)?;
        let weak = Rc::downgrade(&self.self_rc());
        let blurred = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            if let Some(inner) = weak.upgrade() {
                let _ = inner.finish_rename(true);
            }
        });
        let blur_listener =
            Listener::new(title.unchecked_ref::<EventTarget>(), "blur", false, blurred)?;
        RENAME.with(|slot| {
            *slot.borrow_mut() = Some(Rename {
                key: key_listener,
                blur: blur_listener,
            });
        });
        Ok(())
    }

    fn finish_rename(&self, save: bool) -> Result<(), JsValue> {
        let Some(rename) = RENAME.with(|slot| slot.borrow_mut().take()) else {
            return Ok(());
        };
        let Some(title) = document()?.get_element_by_id("title") else {
            defer_rename(rename);
            return Ok(());
        };
        let _ = Reflect::set(
            title.as_ref(),
            &JsValue::from_str("contentEditable"),
            &JsValue::FALSE,
        );
        let current = prop(&prop(&self.view, "state"), "title")
            .as_string()
            .unwrap_or_default();
        let name = title.text_content().unwrap_or_default().trim().to_owned();
        let session = prop(&self.view, "session");
        if !save || !session.is_truthy() || name.is_empty() || name == current {
            title.set_text_content(Some(if current.is_empty() {
                "New conversation"
            } else {
                &current
            }));
            defer_rename(rename);
            return Ok(());
        }
        defer_rename(rename);
        let inner = self.self_rc();
        let id = js_string(&session);
        spawn_local(async move {
            let path = format!("/api/sessions/{id}/title");
            let body = Object::new();
            set_prop(body.as_ref(), "title", &JsValue::from_str(&name));
            match crate::app_shell_wasm::app_request(path, body.into()).await {
                Ok(data) => {
                    if same(&prop(&inner.view, "session"), &JsValue::from_str(&id)) {
                        let _ = inner.set_state(prop(&data, "state"));
                        let _ = inner.hooks.load_overview.call0(&JsValue::NULL);
                    }
                }
                Err(error) => {
                    let _ = inner.failed(&error, true);
                }
            }
        });
        Ok(())
    }

    fn show_event(&self, event: JsValue) -> Result<(), JsValue> {
        let kind = string_prop(&event, "type");
        let queued = prop(&event, "queued").is_truthy();
        if kind == "user" {
            let key = if !queued {
                let n = prop(&event, "n");
                if js_sys::Number::is_safe_integer(&n) {
                    Some(format!("turn:{}", js_string(&n)))
                } else {
                    None
                }
            } else {
                None
            };
            let key = key.or_else(|| {
                let seq = prop(&event, "seq");
                js_sys::Number::is_safe_integer(&seq).then(|| format!("event:{}", js_string(&seq)))
            });
            if let Some(key) = key {
                let messages = prop(&self.view, "userMessages");
                if let Some(set) = messages.dyn_ref::<Set>() {
                    if set.has(&JsValue::from_str(&key)) {
                        return Ok(());
                    }
                    set.add(&JsValue::from_str(&key));
                }
            }
        }
        let moving = prop(&event, "delta").is_truthy()
            || prop(&event, "text").is_truthy()
            || kind.starts_with("tool_");
        let appended = matches!(
            kind.as_str(),
            "text" | "assistant" | "user" | "tool_start" | "tool_end" | "tool_output" | "reasoning"
        );
        if !self.near_bottom() && moving && appended {
            self.set_unseen(true);
            self.sync_latest()?;
        }
        let events = self.hooks.events.call0(&JsValue::NULL)?;
        let show = function_of(&events, "show")?;
        show.call1(&events, &event)?;
        Ok(())
    }

    fn ended(&self, id: JsValue, title: JsValue, body: JsValue) -> Result<(), JsValue> {
        let document = document()?;
        let window = window()?;
        let away = document.hidden() || !document.has_focus().unwrap_or(false);
        let current = same(&id, &prop(&self.view, "session"));
        let system = string_prop(&self.view, "notify") == "system";
        let desktop_attention =
            self.desktop.is_truthy() && prop(&self.desktop, "attention").is_truthy();
        let desktop_notify = self.desktop.is_truthy() && prop(&self.desktop, "notify").is_truthy();
        let notification_constructor = prop(window.as_ref(), "Notification");
        let permission = notification_constructor.is_function()
            && prop(&notification_constructor, "permission")
                .as_string()
                .as_deref()
                == Some("granted");
        let route = crate::notifications::route(&crate::notifications::Input {
            away,
            current,
            system,
            desktop_attention,
            desktop_notify,
            permission,
        });
        if route.attention
            && let Some(attention) = function_at(&self.desktop, "attention")
        {
            attention.call0(&self.desktop)?;
        }
        if route.toast {
            let title_text = if title.is_truthy() {
                js_string(&title)
            } else {
                "a session".to_owned()
            };
            let open: Rc<dyn Fn()> = {
                let id = id.clone();
                let weak = self.weak.clone();
                Rc::new(move || {
                    if let Some(inner) = weak.upgrade() {
                        let _ = inner.hooks.open_session.call1(&JsValue::NULL, &id);
                    }
                })
            };
            let action = Array::new();
            action.push(&JsValue::from_str("Open"));
            let open = Closure::once_into_js(move || open());
            action.push(open.unchecked_ref::<Function>());
            self.toast(
                &format!("“{title_text}” is done"),
                action.into(),
                JsValue::from_str("done"),
            )?;
        }
        if route.system {
            let title_text = if title.is_truthy() {
                js_string(&title)
            } else {
                "Freehand".to_owned()
            };
            let body_text = if body.is_truthy() {
                js_string(&body)
            } else {
                String::new()
            };
            if desktop_notify {
                if let Some(notify) = function_at(&self.desktop, "notify") {
                    let options = Object::new();
                    set_prop(
                        options.as_ref(),
                        "ok",
                        &JsValue::from_bool(body_text == "The model is done."),
                    );
                    let dark = window
                        .get_computed_style(
                            &document
                                .document_element()
                                .ok_or_else(|| JsValue::from_str("the page has no root element"))?,
                        )
                        .ok()
                        .flatten()
                        .and_then(|style| style.get_property_value("color-scheme").ok())
                        .is_some_and(|scheme| scheme == "dark");
                    set_prop(options.as_ref(), "dark", &JsValue::from_bool(dark));
                    let lang = document
                        .document_element()
                        .and_then(|root| root.dyn_into::<HtmlElement>().ok())
                        .map(|root| root.lang())
                        .unwrap_or_default();
                    set_prop(options.as_ref(), "lang", &JsValue::from_str(&lang));
                    notify.call4(
                        &self.desktop,
                        &JsValue::from_str(&title_text),
                        &JsValue::from_str(&body_text),
                        &id,
                        options.as_ref(),
                    )?;
                }
            } else if let Ok(note) = notification(&title_text, &body_text, &id) {
                let weak = self.weak.clone();
                let window = window.clone();
                let session = id.clone();
                let note_for_click = note.clone();
                let clicked = Closure::once_into_js(move || {
                    let _ = window.focus();
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    if let Some(focus) = function_at(&inner.desktop, "focus") {
                        let _ = focus.call0(&inner.desktop);
                    }
                    note_for_click.close();
                    if session.is_truthy() && !same(&session, &prop(&inner.view, "session")) {
                        let _ = inner.hooks.open_session.call1(&JsValue::NULL, &session);
                    }
                });
                note.set_onclick(Some(clicked.unchecked_ref::<Function>()));
            }
        }
        Ok(())
    }

    fn draw_history(&self, history: JsValue, busy: bool) -> Result<(), JsValue> {
        let events = self.hooks.events.call0(&JsValue::NULL)?;
        let hydrate = function_of(&events, "hydrateHistory")?;
        hydrate.call1(&events, &history)?;
        self.set_working(false)?;
        self.log.replace_children_with_node_0();
        let length = history.dyn_ref::<Array>().map(Array::length).unwrap_or(0);
        let transcript = self.hooks.transcript.call0(&JsValue::NULL)?;
        if length == 0 {
            let clear = function_of(&transcript, "clear")?;
            clear.call0(&transcript)?;
            self.log.append_child(&self.welcome(false)?.into())?;
            return self.to_bottom();
        }
        let set_session = function_of(&transcript, "set_session")?;
        set_session.call1(&transcript, &prop(&self.view, "session"))?;
        let replay = function_of(&transcript, "replay")?;
        replay.call2(&transcript, &history, &JsValue::from_bool(busy))?;
        self.set_working(false)?;
        self.to_bottom()?;
        let _ = self.log.class_list().add_1("arriving");
        clear_timeout(self.arriving.take());
        let log = self.log.clone();
        let settle = Closure::once_into_js(move || {
            let _ = log.class_list().remove_1("arriving");
        });
        self.arriving.set(Some(set_timeout(
            settle.unchecked_ref(),
            rules::ARRIVING_MS,
        )));
        Ok(())
    }

    fn render_markdown(&self, node: &Element, text: String) -> Result<(), JsValue> {
        let document = document()?;
        let selection = document.get_selection().ok().flatten();
        if let Some(selection) = &selection
            && !selection.is_collapsed()
            && selection
                .anchor_node()
                .is_some_and(|anchor| node.contains(Some(&anchor)))
        {
            clear_expando_timeout(node, "_renderTimer");
            let timer_node = node.clone();
            let bind = self.hooks.bind_reply_images.clone();
            let once = Closure::once_into_js(move || {
                if timer_node.is_connected() {
                    let _ = render_markdown_now(&timer_node, &text, &bind);
                }
            });
            let handle = set_timeout(once.unchecked_ref(), 200);
            set_prop(
                node.as_ref(),
                "_renderTimer",
                &JsValue::from_f64(f64::from(handle)),
            );
            return Ok(());
        }
        clear_expando_timeout(node, "_renderTimer");
        render_markdown_now(node, &text, &self.hooks.bind_reply_images)
    }

    fn reading_position(&self) -> JsValue {
        if self.near_bottom() {
            let value = Object::new();
            set_prop(value.as_ref(), "bottom", &JsValue::TRUE);
            return value.into();
        }
        let Ok(document) = document() else {
            return JsValue::NULL;
        };
        let bounds = self.log.get_bounding_client_rect();
        let x = (bounds.right() - 28.0).min(bounds.left() + (50.0_f64).max(bounds.width() * 0.4));
        let y = bounds.top() + 32.0;
        if let Ok(caret) = Reflect::get(&document, &JsValue::from_str("caretRangeFromPoint"))
            && let Some(caret) = caret.dyn_ref::<Function>()
            && let Ok(range) = caret.call2(&document, &JsValue::from_f64(x), &JsValue::from_f64(y))
        {
            let container = prop(&range, "startContainer");
            if let Some(node) = container.clone().dyn_into::<Node>().ok()
                && self.log.contains(Some(&node))
                && node.node_type() == Node::TEXT_NODE
            {
                let count = prop(&node, "length").as_f64().unwrap_or(0.0);
                if count > 0.0 {
                    let offset = prop(&range, "startOffset").as_f64().unwrap_or(0.0);
                    let at = offset.min(count - 1.0);
                    if let (Ok(set_start), Ok(set_end)) = (
                        function_of(&range, "setStart"),
                        function_of(&range, "setEnd"),
                    ) {
                        let _ = set_start.call3(
                            &range,
                            &node,
                            &JsValue::from_f64(at),
                            &JsValue::UNDEFINED,
                        );
                        let _ = set_end.call3(
                            &range,
                            &node,
                            &JsValue::from_f64(at + 1.0),
                            &JsValue::UNDEFINED,
                        );
                        let position = Object::new();
                        let top = prop(&rect_object(&range), "top");
                        set_prop(position.as_ref(), "range", &range);
                        set_prop(position.as_ref(), "top", &top);
                        return position.into();
                    }
                }
            }
        }
        let children = self.log.children();
        for index in 0..children.length() {
            let Some(element) = children.item(index) else {
                continue;
            };
            let rect = element.get_bounding_client_rect();
            if rect.bottom() > bounds.top() + 4.0 {
                let position = Object::new();
                set_prop(position.as_ref(), "element", element.as_ref());
                set_prop(position.as_ref(), "top", &JsValue::from_f64(rect.top()));
                return position.into();
            }
        }
        JsValue::NULL
    }

    fn restore_reading(&self, position: &JsValue) {
        if !position.is_truthy() {
            return;
        }
        if prop(position, "bottom").is_truthy() {
            if self.near_bottom() {
                let _ = self.to_bottom();
            }
            return;
        }
        let range = prop(position, "range");
        let element = prop(position, "element");
        let target = if range.is_truthy() { range } else { element };
        if !target.is_truthy() {
            return;
        }
        let connected = if let Ok(node) = target.clone().dyn_into::<Node>() {
            if prop(position, "range").is_truthy() {
                self.log.contains(Some(&node))
            } else {
                node.is_connected()
            }
        } else {
            false
        };
        if !connected {
            return;
        }
        let rect = rect_object(&target);
        if prop(&rect, "height").as_f64().unwrap_or(0.0) == 0.0 {
            return;
        }
        let top = prop(position, "top").as_f64().unwrap_or(0.0);
        let offset = prop(&rect, "top").as_f64().unwrap_or(0.0);
        let scroll = scroll_metric(&self.log, "scrollTop") + (offset - top);
        set_scroll_metric(&self.log, "scrollTop", scroll);
        self.last_scroll_top
            .set(scroll_metric(&self.log, "scrollTop"));
    }

    fn set_working(&self, on: bool) -> Result<(), JsValue> {
        if on {
            if !prop(&self.view, "turnStart").is_truthy() {
                set_prop(&self.view, "turnStart", &JsValue::from_f64(Date::now()));
            }
        } else {
            set_prop(&self.view, "turnStart", &JsValue::from_f64(0.0));
        }
        self.tick()
    }

    fn tick(&self) -> Result<(), JsValue> {
        paint_tick(&self.log, &self.view);
        Ok(())
    }

    fn at_work(&self, state: &JsValue) -> bool {
        state.is_truthy()
            && (prop(state, "busy").is_truthy() || prop(state, "elsewhere").is_truthy())
    }

    fn sync_composer_state(&self, state: &JsValue) -> Result<(), JsValue> {
        let state = if state.is_undefined() {
            prop(&self.view, "state")
        } else {
            state.clone()
        };
        let own = prop(&state, "message_modes");
        let overview_modes = prop(&prop(&self.view, "overview"), "message_modes");
        let modes = if own.is_truthy() {
            own.clone()
        } else {
            overview_modes
        };
        let composer_state = if state.is_truthy() {
            let copy = copy_object(&state);
            let final_modes = if modes.is_truthy() { modes } else { own };
            set_prop(copy.as_ref(), "message_modes", &final_modes);
            copy.into()
        } else if modes.is_truthy() {
            let object = Object::new();
            set_prop(object.as_ref(), "message_modes", &modes);
            object.into()
        } else {
            JsValue::NULL
        };
        let composer = self.hooks.composer.call0(&JsValue::NULL)?;
        let set_state = function_of(&composer, "set_state")?;
        set_state.call1(&composer, &composer_state)?;
        let set_sent = function_of(&composer, "set_sent")?;
        set_sent.call1(&composer, &prop(&self.view, "sent"))?;
        Ok(())
    }

    fn set_stopping(&self, on: bool) -> Result<(), JsValue> {
        let state = prop(&self.view, "state");
        if !state.is_truthy() {
            return Ok(());
        }
        let copy = copy_object(&state);
        let stopping = on && prop(&state, "busy").is_truthy();
        set_prop(copy.as_ref(), "stopping", &JsValue::from_bool(stopping));
        set_prop(&self.view, "state", copy.as_ref());
        self.tick()
    }

    fn set_state(&self, state: JsValue) -> Result<(), JsValue> {
        set_prop(&self.view, "state", &state);
        self.sync_composer_state(&state)?;
        let synced = self.hooks.sync_models.call0(&JsValue::NULL)?;
        if synced.is_truthy() && state.is_truthy() {
            let _ = self.hooks.prefetch_models.call0(&JsValue::NULL);
        }
        let window = window()?;
        let dispatcher = window.clone();
        let dispatch = Closure::once_into_js(move || {
            if let Ok(event) = Event::new("freehand-state") {
                let _ = dispatcher.dispatch_event(&event);
            }
        });
        window.queue_microtask(dispatch.unchecked_ref());
        let document = document()?;
        if let Some(title) = document.get_element_by_id("title")
            && title
                .dyn_ref::<HtmlElement>()
                .is_none_or(|title| !title.is_content_editable())
        {
            let text = if state.is_truthy() {
                let title = prop(&state, "title");
                if title.is_truthy() {
                    js_string(&title)
                } else {
                    default_title(&document)
                }
            } else {
                default_title(&document)
            };
            title.set_text_content(Some(&text));
        }
        if let Some(title) = document.get_element_by_id("title") {
            let archived = state.is_truthy() && prop(&state, "archived").is_truthy();
            let _ = title.class_list().toggle_with_force("archived", archived);
        }
        self.draw_title()?;
        self.tick()?;
        let busy = self.at_work(&state);
        if busy && prop(&state, "since").is_truthy() {
            set_prop(
                &self.view,
                "turnStart",
                &JsValue::from_f64(prop(&state, "since").as_f64().unwrap_or(0.0) * 1000.0),
            );
        }
        self.set_working(busy)?;
        if let Some(composer) = document.get_element_by_id("composer") {
            let _ = composer.class_list().toggle_with_force("busy", busy);
        }
        if let Some(crumb) = document.get_element_by_id("crumb") {
            if state.is_truthy() {
                let project = prop(&state, "project");
                let text = if project.is_null() {
                    "No project".to_owned()
                } else {
                    let path = if project.is_truthy() {
                        project
                    } else {
                        prop(&state, "cwd")
                    };
                    rules::base_name(&js_string(&path))
                };
                crumb.set_text_content(Some(&text));
            } else {
                crumb.set_text_content(Some(""));
            }
            let cwd = prop(&state, "cwd");
            let title = if cwd.is_truthy() {
                js_string(&cwd)
            } else {
                String::new()
            };
            set_prop(crumb.as_ref(), "title", &JsValue::from_str(&title));
        }
        let _ = self.hooks.draw_model.call0(&JsValue::NULL);
        if let Some(more) = document.get_element_by_id("more") {
            set_prop(
                more.as_ref(),
                "disabled",
                &JsValue::from_bool(!state.is_truthy()),
            );
        }
        if let Some(new) = document.get_element_by_id("new") {
            if state.is_truthy() {
                let _ = new.remove_attribute("aria-current");
            } else {
                let _ = new.set_attribute("aria-current", "page");
            }
        }
        if !state.is_truthy() {
            let _ = self.hooks.set_changes.call1(&JsValue::NULL, &JsValue::NULL);
        }
        Ok(())
    }

    fn draw_title(&self) -> Result<(), JsValue> {
        let state = prop(&self.view, "state");
        let overview = prop(&self.view, "overview");
        let groups = self.hooks.session_groups.call1(&JsValue::NULL, &overview)?;
        let mut rows = Vec::new();
        if let Some(groups) = groups.dyn_ref::<Array>() {
            for index in 0..groups.length() {
                let sessions = prop(&groups.get(index), "sessions");
                if let Some(sessions) = sessions.dyn_ref::<Array>() {
                    for session in 0..sessions.length() {
                        rows.push(sessions.get(session));
                    }
                }
            }
        }
        let session = prop(&self.view, "session");
        let hidden = document()?.hidden();
        let looking = |id: &JsValue| same(id, &session) && !hidden;
        let sidebar = self.hooks.sidebar.call0(&JsValue::NULL)?;
        let updated = function_at(&sidebar, "updated_since_seen");
        let mut busy = self.at_work(&state);
        let mut unseen = false;
        for row in rows {
            let id = prop(&row, "id");
            busy |= prop(&row, "busy").is_truthy() && !same(&id, &session);
            if !looking(&id)
                && let Some(updated) = &updated
                && updated.call1(&sidebar, &id)?.is_truthy()
            {
                unseen = true;
            }
        }
        let mark = if busy {
            "● "
        } else if unseen {
            "✓ "
        } else {
            ""
        };
        let title = if state.is_truthy() && prop(&state, "title").is_truthy() {
            format!("{} · Freehand", js_string(&prop(&state, "title")))
        } else {
            "Freehand".to_owned()
        };
        document()?.set_title(&format!("{mark}{title}"));
        Ok(())
    }

    fn welcome(&self, still: bool) -> Result<Element, JsValue> {
        let document = document()?;
        let box_ = document.create_element("div")?;
        box_.set_class_name("welcome");
        let brand = document.create_element("div")?;
        brand.set_class_name("welcome-brand");
        for theme in ["light", "dark"] {
            let logo = document.create_element("img")?;
            logo.set_class_name(&format!("on-{theme}"));
            logo.set_attribute("src", &format!("logo-on-{theme}.svg"))?;
            logo.set_attribute("alt", "Freehand")?;
            brand.append_child(&logo)?;
        }
        box_.append_child(&brand)?;
        let overview = prop(&self.view, "overview");
        let ready = !overview.is_truthy() || prop(&overview, "ready").is_truthy();
        if ready
            && document
                .get_element_by_id("notice")
                .and_then(|notice| notice.query_selector("[data-needs-model]").ok().flatten())
                .is_some()
        {
            self.notice("", false)?;
        }
        if !ready {
            let title = document.create_element("h2")?;
            title.set_class_name("welcome-title");
            title.set_text_content(Some("Welcome to Freehand"));
            box_.append_child(&title)?;
            let setup = document.create_element("div")?;
            setup.set_class_name("setup");
            let lede = document.create_element("p")?;
            lede.set_class_name("setup-lede");
            lede.set_text_content(Some("Pick the service you have an account with to start."));
            setup.append_child(&lede)?;
            let tiles = document.create_element("div")?;
            tiles.set_class_name("setup-tiles");
            for (name, detail, tab) in [
                ("ChatGPT", "Use your ChatGPT plan", "chatgpt"),
                ("OpenAI", "API key", "openai"),
                ("Anthropic", "Claude models", "anthropic"),
                (
                    "More services",
                    "DeepSeek, OpenRouter, Gemini, Kimi, Qwen…",
                    "more",
                ),
            ] {
                let tile = document.create_element("button")?;
                tile.set_class_name("setup-tile");
                tile.set_attribute("type", "button")?;
                tile.set_attribute("data-service", tab)?;
                let mark = if tab == "more" {
                    let mark = document.create_element("span")?;
                    mark.set_class_name("svc-mark");
                    mark.append_child(&crate::app_shell_wasm::app_icon("plus")?.into())?;
                    mark
                } else {
                    let tile = self.hooks.service_tile.call2(
                        &JsValue::NULL,
                        &JsValue::from_str(tab),
                        &JsValue::from_str(&name[..1]),
                    )?;
                    element_from(&tile)
                        .ok_or_else(|| JsValue::from_str("the service tile is not an element"))?
                };
                let words = document.create_element("span")?;
                words.set_class_name("words");
                let strong = document.create_element("b")?;
                strong.set_text_content(Some(name));
                let detail_node = document.create_element("span")?;
                detail_node.set_text_content(Some(detail));
                words.append_child(&strong)?;
                words.append_child(&detail_node)?;
                tile.append_child(&mark)?;
                tile.append_child(&words)?;
                tile.append_child(&crate::app_shell_wasm::app_icon("chev")?.into())?;
                let hook = self.hooks.connect.clone();
                let tab = tab.to_owned();
                let listener = Closure::<dyn FnMut(Event)>::new(move |_| {
                    let _ = hook.call1(&JsValue::NULL, &JsValue::from_str(&tab));
                });
                tile.add_event_listener_with_callback("click", listener.as_ref().unchecked_ref())?;
                listener.forget();
                tiles.append_child(&tile)?;
            }
            setup.append_child(&tiles)?;
            let note = document.create_element("p")?;
            note.set_class_name("setup-note");
            note.set_text_content(Some(
                "Freehand talks to the service directly, with your own account or key.",
            ));
            setup.append_child(&note)?;
            box_.append_child(&setup)?;
            return Ok(box_);
        }
        let title = document.create_element("h2")?;
        title.set_class_name("welcome-title welcome-tagline");
        let lettering = document.create_element("img")?;
        lettering.set_attribute("src", "welcome-tagline.svg")?;
        lettering.set_attribute("alt", "Give the model a freehand!")?;
        title.append_child(&lettering)?;
        box_.append_child(&title)?;
        if !still {
            crate::welcome::start(&box_);
        }
        if overview.is_truthy() {
            let where_ = document.create_element("button")?;
            where_.set_class_name("chip where");
            where_.set_attribute("type", "button")?;
            let cwd = prop(&self.view, "cwd");
            if cwd.is_null() {
                where_.set_attribute("title", "Each conversation has its own local folder")?;
                where_.append_child(&crate::app_shell_wasm::app_icon("folder")?.into())?;
                let strong = document.create_element("b")?;
                strong.set_text_content(Some("Conversation"));
                where_.append_child(&strong)?;
                where_.append_child(&crate::app_shell_wasm::app_icon("chev")?.into())?;
            } else {
                let cwd_text = js_string(&cwd);
                let home = prop(&overview, "home");
                let short = rules::short_path(Some(&cwd_text), home.as_string().as_deref());
                where_.set_attribute("title", &short)?;
                where_.append_child(&crate::app_shell_wasm::app_icon("folder")?.into())?;
                let label = document.create_element("span")?;
                label.set_text_content(Some("Work in"));
                where_.append_child(&label)?;
                let strong = document.create_element("b")?;
                strong.set_text_content(Some(&rules::base_name(&cwd_text)));
                where_.append_child(&strong)?;
                where_.append_child(&crate::app_shell_wasm::app_icon("chev")?.into())?;
            }
            let hook = self.hooks.pick_project.clone();
            let anchor = where_.clone();
            let listener = Closure::<dyn FnMut(Event)>::new(move |_| {
                let _ = hook.call1(&JsValue::NULL, anchor.as_ref());
            });
            where_.add_event_listener_with_callback("click", listener.as_ref().unchecked_ref())?;
            listener.forget();
            box_.append_child(&where_)?;
        }
        Ok(box_)
    }

    fn init_panel_resize(&self) -> Result<(), JsValue> {
        let document = document()?;
        let app = document
            .get_element_by_id("app")
            .ok_or_else(|| JsValue::from_str("the page has no app"))?;
        for (id, prop_name, min, max, direction, label) in [
            (
                "side",
                "--sidebar-width",
                210.0,
                420.0,
                1.0,
                "Resize sessions sidebar",
            ),
            (
                "drawer",
                "--drawer-width",
                340.0,
                900.0,
                -1.0,
                "Resize details panel",
            ),
        ] {
            let panel = document
                .get_element_by_id(id)
                .ok_or_else(|| JsValue::from_str("the page has no panel"))?;
            let handle = document.create_element("div")?;
            handle.set_class_name(&format!("resize-handle resize-{id}"));
            handle.set_attribute("tabindex", "0")?;
            handle.set_attribute("role", "separator")?;
            handle.set_attribute("aria-label", label)?;
            handle.set_attribute("aria-orientation", "vertical")?;
            let key = format!("freehand.{id}Width");
            let drawer = id == "drawer";
            let stored = recall_number(&key);
            if let Some(stored) = stored {
                apply_panel_size(
                    self, &app, &panel, &handle, id, prop_name, min, max, direction, stored, false,
                )?;
            } else {
                handle.set_attribute("aria-valuemin", &number(min))?;
                handle.set_attribute("aria-valuemax", &number(max))?;
                handle.set_attribute("aria-valuenow", &number(rules::panel_default(drawer)))?;
            }
            {
                let weak = self.weak.clone();
                let panel = panel.clone();
                let drag_handle = handle.clone();
                let listener = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    let Ok(pointer) = event.dyn_into::<PointerEvent>() else {
                        return;
                    };
                    if pointer.button() != 0 {
                        return;
                    }
                    pointer.prevent_default();
                    let start = pointer.client_x() as f64;
                    let width = panel.get_bounding_client_rect().width();
                    let _ = drag_handle.set_pointer_capture(pointer.pointer_id());
                    if let Some(body) = web_sys::window()
                        .and_then(|window| window.document())
                        .and_then(|document| document.body())
                    {
                        let _ = body.class_list().add_1("resizing");
                    }
                    let drag = Drag::new(
                        Rc::downgrade(&inner),
                        panel.clone(),
                        drag_handle.clone(),
                        id.to_owned(),
                        prop_name.to_owned(),
                        min,
                        max,
                        direction,
                        start,
                        width,
                    );
                    if let Ok(drag) = drag {
                        DRAG.with(|slot| {
                            *slot.borrow_mut() = Some(drag);
                        });
                    }
                });
                handle.add_event_listener_with_callback(
                    "pointerdown",
                    listener.as_ref().unchecked_ref(),
                )?;
                listener.forget();
            }
            {
                let weak = self.weak.clone();
                let key_panel = panel.clone();
                let key_handle = handle.clone();
                let key_app = app.clone();
                let listener = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    let Ok(key) = event.dyn_into::<KeyboardEvent>() else {
                        return;
                    };
                    let Some(size) = rules::panel_key(
                        &key.key(),
                        key_panel.get_bounding_client_rect().width(),
                        min,
                        max,
                        direction,
                    ) else {
                        return;
                    };
                    key.prevent_default();
                    let _ = apply_panel_size(
                        &inner,
                        &key_app,
                        &key_panel,
                        &key_handle,
                        id,
                        prop_name,
                        min,
                        max,
                        direction,
                        size,
                        true,
                    );
                });
                handle.add_event_listener_with_callback(
                    "keydown",
                    listener.as_ref().unchecked_ref(),
                )?;
                listener.forget();
            }
            {
                let weak = self.weak.clone();
                let reset_panel = panel.clone();
                let reset_handle = handle.clone();
                let reset_app = app.clone();
                let listener = Closure::<dyn FnMut(Event)>::new(move |_| {
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    let reading = inner.reading_position();
                    let _ = reset_app
                        .unchecked_ref::<HtmlElement>()
                        .style()
                        .remove_property(prop_name);
                    keep(&key, JsValue::NULL);
                    let _ = reset_handle.set_attribute(
                        "aria-valuenow",
                        &number(reset_panel.get_bounding_client_rect().width()),
                    );
                    inner.restore_reading(&reading);
                });
                handle.add_event_listener_with_callback(
                    "dblclick",
                    listener.as_ref().unchecked_ref(),
                )?;
                listener.forget();
            }
            panel.append_child(&handle)?;
        }
        let weak = self.weak.clone();
        let reading = Rc::clone(&self.reading);
        let scroll = Closure::<dyn FnMut(Event)>::new(move |_| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            *reading.borrow_mut() = Some(inner.reading_position());
        });
        self.listeners.borrow_mut().push(Listener::new(
            self.log.unchecked_ref(),
            "scroll",
            false,
            scroll,
        )?);
        let weak = self.weak.clone();
        let reading = Rc::clone(&self.reading);
        let load = Closure::<dyn FnMut(Event)>::new(move |_| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            if let Some(position) = reading.borrow().clone() {
                inner.restore_reading(&position);
            }
        });
        self.listeners.borrow_mut().push(Listener::new(
            self.log.unchecked_ref(),
            "load",
            true,
            load,
        )?);
        let weak = self.weak.clone();
        let reading = Rc::clone(&self.reading);
        let click = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let target = prop(event.as_ref(), "target");
            let Some(target) = target.dyn_into::<Element>().ok() else {
                return;
            };
            let Some(summary) = target.closest("summary").ok().flatten() else {
                return;
            };
            let before = inner.reading_position();
            let fold = summary.parent_element();
            let weak = weak.clone();
            let reading = Rc::clone(&reading);
            let frame = Closure::once_into_js(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.restore_reading(&before);
                    *reading.borrow_mut() = Some(inner.reading_position());
                }
                if let Some(fold) = &fold
                    && prop(fold.as_ref(), "open").is_truthy()
                {
                    let _ = fold.class_list().add_1("unfolding");
                    let fold = fold.clone();
                    let settle = Closure::once_into_js(move || {
                        let _ = fold.class_list().remove_1("unfolding");
                    });
                    set_timeout(settle.unchecked_ref(), rules::UNFOLDING_MS);
                }
            });
            if let Ok(window) = window() {
                let _ = window.request_animation_frame(frame.unchecked_ref());
            }
        });
        self.listeners.borrow_mut().push(Listener::new(
            self.log.unchecked_ref(),
            "click",
            true,
            click,
        )?);
        let weak = self.weak.clone();
        let reading = Rc::clone(&self.reading);
        let callback = Closure::<dyn FnMut(Array, ResizeObserver)>::new(
            move |_entries: Array, _observer: ResizeObserver| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                if let Some(position) = reading.borrow().clone() {
                    inner.restore_reading(&position);
                }
                *reading.borrow_mut() = Some(inner.reading_position());
            },
        );
        let observer = ResizeObserver::new(callback.as_ref().unchecked_ref())?;
        observer.observe(&self.log);
        *self.resized.borrow_mut() = Some(observer);
        *self.resized_callback.borrow_mut() = Some(callback);
        Ok(())
    }
}

// The drag closure itself must outlive the pointerdown that made it; one drag exists at a time.
thread_local! {
    static DRAG: RefCell<Option<Drag>> = const { RefCell::new(None) };
    static RENAME: RefCell<Option<Rename>> = const { RefCell::new(None) };
}

struct Rename {
    #[allow(dead_code)]
    key: Listener,
    #[allow(dead_code)]
    blur: Listener,
}

fn defer_rename(rename: Rename) {
    let slot = Rc::new(RefCell::new(Some(rename)));
    let release = Closure::once_into_js(move || {
        slot.borrow_mut().take();
    });
    set_timeout(release.unchecked_ref(), 0);
}

fn composing(event: &KeyboardEvent) -> bool {
    event.is_composing() || event.key_code() == 229
}

struct Drag {
    inner: Weak<Inner>,
    panel: Element,
    handle: Element,
    id: String,
    prop: String,
    min: f64,
    max: f64,
    direction: f64,
    start: f64,
    width: f64,
    move_listener: Option<Closure<dyn FnMut(Event)>>,
    end_listener: Option<Closure<dyn FnMut(Event)>>,
}

impl Drag {
    #[allow(clippy::too_many_arguments)]
    fn new(
        inner: Weak<Inner>,
        panel: Element,
        handle: Element,
        id: String,
        prop: String,
        min: f64,
        max: f64,
        direction: f64,
        start: f64,
        width: f64,
    ) -> Result<Self, JsValue> {
        let mut drag = Self {
            inner,
            panel,
            handle,
            id,
            prop,
            min,
            max,
            direction,
            start,
            width,
            move_listener: None,
            end_listener: None,
        };
        drag.install()?;
        Ok(drag)
    }

    fn install(&mut self) -> Result<(), JsValue> {
        let weak = self.inner.clone();
        let panel = self.panel.clone();
        let handle = self.handle.clone();
        let app = document()?
            .get_element_by_id("app")
            .ok_or_else(|| JsValue::from_str("the page has no app"))?;
        let id = self.id.clone();
        let prop_name = self.prop.clone();
        let (min, max, direction, start, width) =
            (self.min, self.max, self.direction, self.start, self.width);
        let moving = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let Ok(pointer) = event.dyn_into::<PointerEvent>() else {
                return;
            };
            let size = width + direction * (pointer.client_x() as f64 - start);
            let _ = apply_panel_size(
                &inner, &app, &panel, &handle, &id, &prop_name, min, max, direction, size, true,
            );
        });
        self.handle
            .add_event_listener_with_callback("pointermove", moving.as_ref().unchecked_ref())?;
        self.move_listener = Some(moving);
        let ending = Closure::<dyn FnMut(Event)>::new(move |_| {
            if let Ok(document) = document()
                && let Some(body) = document.body()
            {
                let _ = body.class_list().remove_1("resizing");
            }
            let drag = DRAG.with(|slot| slot.borrow_mut().take());
            if let Some(drag) = drag {
                drop_drag(drag);
            }
        });
        self.handle.add_event_listener_with_callback(
            "lostpointercapture",
            ending.as_ref().unchecked_ref(),
        )?;
        self.end_listener = Some(ending);
        Ok(())
    }
}

impl Drag {
    fn detach(&mut self) {
        if let Some(listener) = self.move_listener.take() {
            let _ = self.handle.remove_event_listener_with_callback(
                "pointermove",
                listener.as_ref().unchecked_ref(),
            );
        }
        if let Some(listener) = self.end_listener.take() {
            let _ = self.handle.remove_event_listener_with_callback(
                "lostpointercapture",
                listener.as_ref().unchecked_ref(),
            );
        }
    }
}

impl Drop for Drag {
    fn drop(&mut self) {
        self.detach();
    }
}

fn drop_drag(drag: Drag) {
    // Its own end listener is running: release the closures once this JavaScript call returns.
    let slot = Rc::new(RefCell::new(Some(drag)));
    let release = Closure::once_into_js(move || {
        slot.borrow_mut().take();
    });
    set_timeout(release.unchecked_ref(), 0);
}

#[allow(clippy::too_many_arguments)]
fn apply_panel_size(
    inner: &Inner,
    app: &Element,
    panel: &Element,
    handle: &Element,
    id: &str,
    prop_name: &str,
    min: f64,
    max: f64,
    _direction: f64,
    size: f64,
    save: bool,
) -> Result<(), JsValue> {
    let reading = inner.reading_position();
    let inner_width = window()?
        .inner_width()
        .ok()
        .and_then(|width| width.as_f64())
        .unwrap_or(0.0);
    let limit = rules::panel_limit(id == "drawer", max, inner_width);
    let size = rules::panel_clamp(size, min, limit);
    app.unchecked_ref::<HtmlElement>()
        .style()
        .set_property(prop_name, &format!("{}px", number(size)))?;
    handle.set_attribute("aria-valuemin", &number(min))?;
    handle.set_attribute("aria-valuemax", &number(min.max(limit)))?;
    handle.set_attribute("aria-valuenow", &number(size))?;
    if save {
        keep(&format!("freehand.{id}Width"), JsValue::from_f64(size));
    }
    let _ = panel;
    inner.restore_reading(&reading);
    Ok(())
}

fn number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn default_title(document: &Document) -> String {
    let language = document
        .document_element()
        .and_then(|root| root.dyn_into::<HtmlElement>().ok())
        .map(|root| root.lang())
        .unwrap_or_default();
    if language == "zh-CN" {
        "新建会话".to_owned()
    } else {
        "New conversation".to_owned()
    }
}

fn recall_number(key: &str) -> Option<f64> {
    let window = window().ok()?;
    let storage = window.local_storage().ok()??;
    let raw = storage.get_item(key).ok()??;
    JSON::parse(&raw).ok()?.as_f64()
}

fn keep(key: &str, value: JsValue) {
    if let Ok(window) = window()
        && let Ok(Some(storage)) = window.local_storage()
        && let Ok(encoded) = JSON::stringify(&value)
        && let Some(encoded) = encoded.as_string()
    {
        let _ = storage.set_item(key, &encoded);
    }
}

fn rect_object(value: &JsValue) -> JsValue {
    function_of(value, "getBoundingClientRect")
        .ok()
        .and_then(|rect| rect.call0(value).ok())
        .unwrap_or(JsValue::NULL)
}

fn scroll_metric(element: &Element, name: &str) -> f64 {
    prop(element.as_ref(), name).as_f64().unwrap_or(0.0)
}

fn set_scroll_metric(element: &Element, name: &str, value: f64) {
    let _ = Reflect::set(
        element.as_ref(),
        &JsValue::from_str(name),
        &JsValue::from_f64(value),
    );
}

fn clear_expando_timeout(node: &Element, name: &str) {
    if let Some(handle) = prop(node.as_ref(), name).as_f64()
        && let Ok(window) = window()
    {
        window.clear_timeout_with_handle(handle as i32);
    }
}

fn dialogs_changed(records: &Array, host: &Element) -> bool {
    for index in 0..records.length() {
        let Some(record) = records.get(index).dyn_into::<MutationRecord>().ok() else {
            continue;
        };
        if record
            .target()
            .is_some_and(|target| target.is_same_node(Some(host.unchecked_ref())))
        {
            return true;
        }
        if record.target().is_some_and(|target| is_dialog(&target)) {
            return true;
        }
        for nodes in [record.added_nodes(), record.removed_nodes()] {
            for item in 0..nodes.length() {
                if nodes.item(item).is_some_and(|node| is_dialog(&node)) {
                    return true;
                }
            }
        }
    }
    false
}

fn is_dialog(node: &Node) -> bool {
    node.clone()
        .dyn_into::<Element>()
        .ok()
        .is_some_and(|element| element.tag_name() == "DIALOG")
}

fn place_toasts(host: &Element) -> Result<(), JsValue> {
    let document = document()?;
    let parent = if host.child_element_count() > 0 {
        let dialogs = document.query_selector_all("dialog[open]")?;
        dialogs
            .item(dialogs.length().saturating_sub(1))
            .and_then(|node| node.dyn_into::<Element>().ok())
            .or_else(|| {
                document
                    .body()
                    .map(|body| body.unchecked_ref::<Element>().clone())
            })
    } else {
        document
            .body()
            .map(|body| body.unchecked_ref::<Element>().clone())
    }
    .ok_or_else(|| JsValue::from_str("the page has no body"))?;
    let popover = function_at(host.as_ref(), "showPopover").is_some();
    if popover {
        host.set_attribute("popover", "manual")?;
        if host.matches(":popover-open").unwrap_or(false) {
            let _ = host.unchecked_ref::<HtmlElement>().hide_popover();
        }
    }
    if !host
        .parent_element()
        .is_some_and(|current| current.is_same_node(Some(parent.unchecked_ref())))
    {
        parent.append_child(host)?;
    }
    if popover && host.child_element_count() > 0 && !host.matches(":popover-open").unwrap_or(false)
    {
        let _ = host.unchecked_ref::<HtmlElement>().show_popover();
    }
    Ok(())
}

fn clipboard_write(text: &str) -> Promise {
    (|| -> Result<Promise, JsValue> {
        let navigator = window()?.navigator();
        let clipboard = prop(navigator.as_ref(), "clipboard");
        let write = function_of(&clipboard, "writeText")?;
        write
            .call1(&clipboard, &JsValue::from_str(text))?
            .dyn_into()
    })()
    .unwrap_or_else(|_| Promise::reject(&JsValue::from_str("no clipboard")))
}

fn notification(title: &str, body: &str, id: &JsValue) -> Result<Notification, JsValue> {
    let options = NotificationOptions::new();
    options.set_body(body);
    options.set_tag(&format!("freehand-{}", js_string(id)));
    Notification::new_with_options(title, &options)
}

fn render_markdown_now(node: &Element, text: &str, bind: &Function) -> Result<(), JsValue> {
    let document = document()?;
    let template = document.create_element("template")?;
    template.set_inner_html(&crate::markdown_wasm::markdown(text));
    let content = prop(template.as_ref(), "content");
    let fragment = content
        .clone()
        .dyn_into::<web_sys::DocumentFragment>()
        .map_err(|_| JsValue::from_str("the template has no content"))?;
    let adopted = document.adopt_node(fragment.as_ref())?;
    let content = adopted
        .dyn_into::<web_sys::DocumentFragment>()
        .map_err(|_| JsValue::from_str("the adopted content is not a fragment"))?;
    let focus = document
        .active_element()
        .filter(|active| node.contains(Some(active.unchecked_ref::<Node>())))
        .and_then(|active| active.dyn_into::<HtmlElement>().ok());
    let old: Vec<Element> = nodes(&node.query_selector_all(".code")?)
        .into_iter()
        .collect();
    let scrolls: Vec<i32> = old
        .iter()
        .map(|block| {
            block
                .query_selector("pre")
                .ok()
                .flatten()
                .map(|pre| pre.scroll_left())
                .unwrap_or(0)
        })
        .collect();
    let next = content.query_selector_all(".code")?;
    for (index, node) in nodes(&next).into_iter().enumerate() {
        let Some(previous) = old.get(index) else {
            continue;
        };
        if let (Ok(Some(code)), Ok(Some(previous_code))) =
            (node.query_selector("code"), previous.query_selector("code"))
            && code.inner_html() != previous_code.inner_html()
        {
            previous_code.set_inner_html(&code.inner_html());
        }
        if let (Ok(Some(label)), Ok(Some(previous_label))) = (
            node.query_selector(".code-bar > span"),
            previous.query_selector(".code-bar > span"),
        ) {
            previous_label.set_text_content(label.text_content().as_deref());
        }
        node.replace_with_with_node_1(previous)?;
    }
    let mut images: HashMap<String, Vec<Element>> = HashMap::new();
    for image in nodes(&node.query_selector_all("img.md-img, code.md-img-error")?) {
        images.entry(image_key(&image)).or_default().push(image);
    }
    for image in nodes(&content.query_selector_all("img.md-img")?) {
        if let Some(previous) = images
            .get_mut(&image_key(&image))
            .and_then(|matches| (!matches.is_empty()).then(|| matches.remove(0)))
        {
            image.replace_with_with_node_1(&previous)?;
        }
    }
    let foot = node.query_selector(":scope > .foot")?;
    let copy_button = node.query_selector(":scope > .copy-all")?;
    let changed = node.query_selector(":scope > .note.changed")?;
    node.replace_children_with_node_1(&content);
    for (block, scroll) in old.iter().zip(scrolls) {
        if let Ok(Some(pre)) = block.query_selector("pre") {
            pre.set_scroll_left(scroll);
        }
    }
    if let Some(copy_button) = copy_button {
        node.prepend_with_node_1(&copy_button)?;
    }
    if let Some(changed) = changed {
        node.append_child(&changed)?;
    }
    if let Some(foot) = foot {
        node.append_child(&foot)?;
    }
    if let Some(focus) = focus
        && focus.is_connected()
    {
        let options = FocusOptions::new();
        options.set_prevent_scroll(true);
        let _ = focus.focus_with_options(&options);
    }
    bind.call1(&JsValue::NULL, node)?;
    Ok(())
}

fn nodes(list: &NodeList) -> Vec<Element> {
    (0..list.length())
        .filter_map(|index| list.item(index)?.dyn_into::<Element>().ok())
        .collect()
}

fn image_key(image: &Element) -> String {
    let path = image.get_attribute("data-path").unwrap_or_default();
    let alt = if image.tag_name() == "CODE" {
        image.get_attribute("data-alt").unwrap_or_default()
    } else {
        image.get_attribute("alt").unwrap_or_default()
    };
    format!("{path}\u{0}{alt}")
}

/// The page's presentation controller, bound to its state, its conversation and its other controls.
#[wasm_bindgen]
pub struct PagePresentation {
    inner: Rc<Inner>,
}

#[wasm_bindgen]
impl PagePresentation {
    #[wasm_bindgen(constructor)]
    pub fn new(
        view: JsValue,
        desktop: JsValue,
        log: Element,
        hooks: JsValue,
    ) -> Result<PagePresentation, JsValue> {
        let hooks = Hooks::new(&hooks)?;
        let inner = Rc::new_cyclic(|weak| Inner {
            view,
            desktop,
            log,
            hooks,
            diag: RefCell::new(Vec::new()),
            last_scroll_top: Cell::new(0.0),
            tick: RefCell::new(None),
            arriving: Cell::new(None),
            dialogs: Dialogs {
                observer: RefCell::new(None),
            },
            listeners: RefCell::new(Vec::new()),
            resized: RefCell::new(None),
            resized_callback: RefCell::new(None),
            reading: Rc::new(RefCell::new(None)),
            weak: weak.clone(),
        });
        inner.install()?;
        inner.install_title()?;
        Ok(PagePresentation { inner })
    }

    pub fn toast(&self, text: &str, action: JsValue, mark: JsValue) -> Result<Element, JsValue> {
        self.inner.toast(text, action, mark)
    }

    pub fn announce(&self, text: &str) -> Result<(), JsValue> {
        self.inner.announce(text)
    }

    pub fn record_diag(&self, where_: &str, detail: JsValue) {
        self.inner.record_diag(where_, &detail);
    }

    pub fn notice(&self, text: &str, copy_diag: bool) -> Result<(), JsValue> {
        self.inner.notice(text, copy_diag)
    }

    pub fn failed(&self, error: JsValue, show: bool) -> Result<(), JsValue> {
        self.inner.failed(&error, show)
    }

    pub fn copy(&self, text: String, said: String, button: JsValue) -> Promise {
        self.inner.copy(text, said, button)
    }

    pub fn apply_theme(&self, theme: JsValue) -> Result<(), JsValue> {
        self.inner.apply_theme(&theme)
    }

    pub fn follow_scroll(&self) -> Result<(), JsValue> {
        self.inner.follow_scroll()
    }

    pub fn to_bottom(&self) -> Result<(), JsValue> {
        self.inner.to_bottom()
    }

    pub fn sync_latest(&self) -> Result<(), JsValue> {
        self.inner.sync_latest()
    }

    pub fn near_bottom(&self) -> bool {
        self.inner.near_bottom()
    }

    pub fn latest(&self) -> Result<(), JsValue> {
        self.inner.latest()
    }

    pub fn leave_bottom(&self) -> Result<(), JsValue> {
        self.inner.leave_bottom()
    }

    pub fn code_action(&self, event: JsValue) -> Result<(), JsValue> {
        self.inner.code_action(&event)
    }

    pub fn more_menu(&self) -> Result<(), JsValue> {
        self.inner.more_menu()
    }

    pub fn set_working(&self, on: bool) -> Result<(), JsValue> {
        self.inner.set_working(on)
    }

    pub fn show(&self, event: JsValue) -> Result<(), JsValue> {
        self.inner.show_event(event)
    }

    pub fn ended(&self, id: JsValue, title: JsValue, body: JsValue) -> Result<(), JsValue> {
        self.inner.ended(id, title, body)
    }

    pub fn draw_history(&self, history: JsValue, busy: bool) -> Result<(), JsValue> {
        self.inner.draw_history(history, busy)
    }

    pub fn render_markdown(&self, node: Element, text: String) -> Result<(), JsValue> {
        self.inner.render_markdown(&node, text)
    }

    pub fn reading_position(&self) -> JsValue {
        self.inner.reading_position()
    }

    pub fn restore_reading(&self, position: JsValue) {
        self.inner.restore_reading(&position);
    }

    pub fn welcome(&self, still: bool) -> Result<Element, JsValue> {
        self.inner.welcome(still)
    }

    pub fn init_panel_resize(&self) -> Result<(), JsValue> {
        self.inner.init_panel_resize()
    }

    pub fn set_stopping(&self, on: bool) -> Result<(), JsValue> {
        self.inner.set_stopping(on)
    }

    pub fn sync_composer_state(&self, state: JsValue) -> Result<(), JsValue> {
        self.inner.sync_composer_state(&state)
    }

    pub fn set_state(&self, state: JsValue) -> Result<(), JsValue> {
        self.inner.set_state(state)
    }

    pub fn draw_title(&self) -> Result<(), JsValue> {
        self.inner.draw_title()
    }
}

#[wasm_bindgen]
pub fn app_cap(text: &str) -> String {
    rules::cap(text)
}

#[wasm_bindgen]
pub fn app_tokens(count: f64) -> String {
    rules::tokens(count)
}

#[wasm_bindgen]
pub fn app_plural(count: u32, word: &str) -> String {
    rules::plural(count, word)
}

#[wasm_bindgen]
pub fn app_duration(seconds: f64) -> String {
    crate::conversation::duration(seconds)
}

#[wasm_bindgen]
pub fn app_when(timestamp: f64) -> String {
    let now = Date::now() / 1000.0;
    match rules::when_bucket(now, timestamp) {
        rules::When::Now => "now".to_owned(),
        rules::When::Minutes(minutes) => format!("{minutes}m"),
        rules::When::Hours(hours) => format!("{hours}h"),
        rules::When::Days(days) => format!("{days}d"),
        rules::When::Date => {
            let date = Date::new(&JsValue::from_f64(timestamp * 1000.0));
            let options = Object::new();
            set_prop(options.as_ref(), "month", &JsValue::from_str("short"));
            set_prop(options.as_ref(), "day", &JsValue::from_str("numeric"));
            function_at(date.as_ref(), "toLocaleDateString")
                .and_then(|format| {
                    format
                        .call2(date.as_ref(), &JsValue::UNDEFINED, options.as_ref())
                        .ok()
                })
                .and_then(|text| text.as_string())
                .unwrap_or_default()
        }
    }
}

#[wasm_bindgen]
pub fn app_base_name(path: &str) -> String {
    rules::base_name(path)
}

#[wasm_bindgen]
pub fn app_effort_name(effort: &str) -> String {
    rules::effort_name(effort)
}

#[wasm_bindgen]
pub fn app_short_path(path: Option<String>, home: Option<String>) -> String {
    rules::short_path(path.as_deref(), home.as_deref())
}

#[wasm_bindgen]
pub fn app_at_work(state: JsValue) -> bool {
    state.is_truthy() && (prop(&state, "busy").is_truthy() || prop(&state, "elsewhere").is_truthy())
}
