//! The page state and helpers shared by the browser-owned drawer, previews and changes.
//!
//! The page keeps its lexical state (`view`, `sessionLoad`) and its few owners that stay in JavaScript
//! (reading position, toast, notices, setState and navigation). They arrive once through [`bind`] as
//! values and callback pointers; every listener and timer below belongs to this module's owners.

use std::cell::{Cell, RefCell};
use std::future::Future;

use js_sys::{Function, Object, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{
    Document, Element, Event, EventTarget, FocusOptions, HtmlElement, Node, Storage, Window,
    console,
};

thread_local! {
    static HOOKS: RefCell<Option<Hooks>> = const { RefCell::new(None) };
    static DRAWER_REQUEST: Cell<u64> = const { Cell::new(0) };
}

/// The page's lexical state and the callbacks whose logic stays in the page.
pub(crate) struct Hooks {
    pub view: JsValue,
    pub load: Function,
    pub toast: Function,
    pub notice: Function,
    pub record: Function,
    pub copy: Function,
    pub reading: Function,
    pub restore_reading: Function,
    pub side_buttons: Function,
    pub set_state: Function,
    pub draw_history: Function,
    pub attach_stored: Function,
    pub keep_draft: Function,
    pub load_overview: Function,
    pub open_session: Function,
}

pub(crate) fn bind(view: JsValue, hooks: JsValue) -> Result<(), JsValue> {
    let hooks = Hooks {
        view,
        load: function(&hooks, "load")?,
        toast: function(&hooks, "toast")?,
        notice: function(&hooks, "notice")?,
        record: function(&hooks, "recordDiag")?,
        copy: function(&hooks, "copy")?,
        reading: function(&hooks, "readingPosition")?,
        restore_reading: function(&hooks, "restoreReading")?,
        side_buttons: function(&hooks, "drawSideButtons")?,
        set_state: function(&hooks, "setState")?,
        draw_history: function(&hooks, "drawHistory")?,
        attach_stored: function(&hooks, "attachStored")?,
        keep_draft: function(&hooks, "keepDraft")?,
        load_overview: function(&hooks, "loadOverview")?,
        open_session: function(&hooks, "openSession")?,
    };
    HOOKS.with(|slot| *slot.borrow_mut() = Some(hooks));
    Ok(())
}

fn function(value: &JsValue, name: &str) -> Result<Function, JsValue> {
    Reflect::get(value, &JsValue::from_str(name))?
        .dyn_into::<Function>()
        .map_err(|_| JsValue::from_str(&format!("page: {name} is not a function")))
}

pub(crate) fn with_hooks<R>(run: impl FnOnce(&Hooks) -> R) -> Option<R> {
    HOOKS.with(|slot| slot.borrow().as_ref().map(run))
}

pub(crate) fn view() -> Option<JsValue> {
    with_hooks(|hooks| hooks.view.clone())
}

pub(crate) fn field(object: &JsValue, name: &str) -> JsValue {
    Reflect::get(object, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED)
}

pub(crate) fn set_field(object: &JsValue, name: &str, value: &JsValue) -> Result<(), JsValue> {
    Reflect::set(object, &JsValue::from_str(name), value).map(|_| ())
}

pub(crate) fn view_field(name: &str) -> JsValue {
    view()
        .map(|view| field(&view, name))
        .unwrap_or(JsValue::UNDEFINED)
}

pub(crate) fn set_view_field(name: &str, value: &JsValue) -> Result<(), JsValue> {
    match view() {
        Some(view) => set_field(&view, name, value),
        None => Ok(()),
    }
}

pub(crate) fn string_field(value: &JsValue, name: &str) -> Option<String> {
    field(value, name)
        .as_string()
        .filter(|text| !text.is_empty())
}

pub(crate) fn session() -> Option<String> {
    view_field("session")
        .as_string()
        .filter(|id| !id.is_empty())
}

pub(crate) fn drawer() -> String {
    view_field("drawer").as_string().unwrap_or_default()
}

pub(crate) fn set_drawer(kind: Option<&str>) {
    let value = kind.map_or(JsValue::NULL, JsValue::from_str);
    let _ = set_view_field("drawer", &value);
}

pub(crate) fn drawer_commit() -> Option<String> {
    view_field("drawerCommit")
        .as_string()
        .filter(|text| !text.is_empty())
}

pub(crate) fn set_drawer_commit(commit: Option<&str>) {
    let value = commit.map_or(JsValue::NULL, JsValue::from_str);
    let _ = set_view_field("drawerCommit", &value);
}

pub(crate) fn at_work(state: &JsValue) -> bool {
    field(state, "busy").is_truthy() || field(state, "elsewhere").is_truthy()
}

pub(crate) fn load_value() -> f64 {
    with_hooks(|hooks| {
        hooks
            .load
            .call0(&JsValue::NULL)
            .ok()
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0)
    })
    .unwrap_or(0.0)
}

pub(crate) fn next_drawer_request() -> u64 {
    DRAWER_REQUEST.with(|request| {
        let next = request.get() + 1;
        request.set(next);
        next
    })
}

pub(crate) fn drawer_request() -> u64 {
    DRAWER_REQUEST.with(Cell::get)
}

pub(crate) fn call(function: &Function, args: &[JsValue]) {
    if let Err(error) = function.apply(
        &JsValue::NULL,
        &js_sys::Array::from_iter(args.iter().cloned()),
    ) {
        console::error_1(&error);
    }
}

pub(crate) fn toast(text: &str) {
    with_hooks(|hooks| call(&hooks.toast, &[JsValue::from_str(text)]));
}

pub(crate) fn notice(text: &str) {
    with_hooks(|hooks| call(&hooks.notice, &[JsValue::from_str(text)]));
}

pub(crate) fn record_diag(where_: &str, detail: &str) {
    with_hooks(|hooks| {
        call(
            &hooks.record,
            &[JsValue::from_str(where_), JsValue::from_str(detail)],
        )
    });
}

pub(crate) fn set_state(state: &JsValue) {
    with_hooks(|hooks| call(&hooks.set_state, std::slice::from_ref(state)));
}

pub(crate) fn draw_history(history: &JsValue) {
    with_hooks(|hooks| call(&hooks.draw_history, std::slice::from_ref(history)));
}

pub(crate) fn attach_stored(pictures: &JsValue) {
    with_hooks(|hooks| call(&hooks.attach_stored, std::slice::from_ref(pictures)));
}

pub(crate) fn keep_draft() {
    with_hooks(|hooks| call(&hooks.keep_draft, &[]));
}

pub(crate) fn load_overview() {
    with_hooks(|hooks| {
        let _ = hooks.load_overview.call0(&JsValue::NULL);
    });
}

pub(crate) fn open_session(id: &str) -> Option<js_sys::Promise> {
    with_hooks(|hooks| {
        hooks
            .open_session
            .call1(&JsValue::NULL, &JsValue::from_str(id))
            .ok()
            .map(|value| js_sys::Promise::resolve(&value))
    })
    .flatten()
}

pub(crate) fn copy(text: &str, said: &str) {
    with_hooks(|hooks| {
        call(
            &hooks.copy,
            &[JsValue::from_str(text), JsValue::from_str(said)],
        )
    });
}

pub(crate) fn reading_position() -> JsValue {
    with_hooks(|hooks| {
        hooks
            .reading
            .call0(&JsValue::NULL)
            .unwrap_or(JsValue::UNDEFINED)
    })
    .unwrap_or(JsValue::UNDEFINED)
}

pub(crate) fn restore_reading(position: &JsValue) {
    with_hooks(|hooks| call(&hooks.restore_reading, std::slice::from_ref(position)));
}

pub(crate) fn side_buttons() {
    with_hooks(|hooks| call(&hooks.side_buttons, &[]));
}

pub(crate) fn document() -> Result<Document, JsValue> {
    web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| JsValue::from_str("the page has no document"))
}

pub(crate) fn window() -> Result<Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
}

pub(crate) fn by_id(id: &str) -> Result<Element, JsValue> {
    document()?
        .get_element_by_id(id)
        .ok_or_else(|| JsValue::from_str(&format!("the page has no #{id}")))
}

pub(crate) fn el(tag: &str, class: &str, text: &str) -> Result<Element, JsValue> {
    let element = document()?.create_element(tag)?;
    if !class.is_empty() {
        element.set_class_name(class);
    }
    if !text.is_empty() {
        element.set_text_content(Some(text));
    }
    Ok(element)
}

pub(crate) fn append(parent: &Element, child: &Element) {
    let _ = parent.append_child(child.unchecked_ref::<Node>());
}

pub(crate) fn append_node(parent: &Element, child: &Node) {
    let _ = parent.append_child(child);
}

pub(crate) fn text_node(text: &str) -> Result<Node, JsValue> {
    Ok(document()?.create_text_node(text).into())
}

pub(crate) fn set_hidden(element: &Element, hidden: bool) {
    let _ = element.set_attribute("hidden", "");
    if !hidden {
        let _ = element.remove_attribute("hidden");
    }
}

pub(crate) fn html_element(element: &Element) -> Result<HtmlElement, JsValue> {
    element
        .clone()
        .dyn_into::<HtmlElement>()
        .map_err(|_| JsValue::from_str("an element is not an HTML element"))
}

pub(crate) fn focus_prevent_scroll(element: &Element) {
    let options = FocusOptions::new();
    options.set_prevent_scroll(true);
    let _ = html_element(element).and_then(|element| element.focus_with_options(&options));
}

pub(crate) fn scroll_into_view(element: &Element, block: &str, inline: &str) {
    let options = Object::new();
    let _ = Reflect::set(
        &options,
        &JsValue::from_str("block"),
        &JsValue::from_str(block),
    );
    let _ = Reflect::set(
        &options,
        &JsValue::from_str("inline"),
        &JsValue::from_str(inline),
    );
    if let Ok(method) = Reflect::get(element, &JsValue::from_str("scrollIntoView"))
        && let Ok(method) = method.dyn_into::<Function>()
    {
        let _ = method.call1(element, &options);
    }
}

pub(crate) fn visible(element: &Element) -> bool {
    if !element.is_connected() {
        return false;
    }
    match Reflect::get(element, &JsValue::from_str("checkVisibility"))
        .ok()
        .and_then(|method| method.dyn_into::<Function>().ok())
    {
        Some(method) => method
            .call0(element)
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(true),
        None => true,
    }
}

pub(crate) fn storage() -> Option<Storage> {
    window().ok()?.local_storage().ok()?
}

pub(crate) fn recall_text(key: &str, fallback: &str) -> String {
    let Some(storage) = storage() else {
        return fallback.to_owned();
    };
    let Ok(Some(raw)) = storage.get_item(key) else {
        return fallback.to_owned();
    };
    serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| fallback.to_owned())
}

pub(crate) fn recall_bool(key: &str, fallback: bool) -> bool {
    let Some(storage) = storage() else {
        return fallback;
    };
    let Ok(Some(raw)) = storage.get_item(key) else {
        return fallback;
    };
    serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .and_then(|value| value.as_bool())
        .unwrap_or(fallback)
}

pub(crate) fn keep_bool(key: &str, value: bool) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(key, if value { "true" } else { "false" });
    }
}

/// A listener whose removal is the drop of its closure.
pub(crate) struct Listener {
    target: EventTarget,
    event: String,
    capture: bool,
    closure: Closure<dyn FnMut(Event)>,
}

impl Listener {
    pub(crate) fn new(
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

/// A listener owned by its node: the node keeps the closure alive, and both are collected together.
pub(crate) fn attach(target: &EventTarget, event: &str, closure: Closure<dyn FnMut(Event)>) {
    let function = closure.into_js_value();
    let _ = target.add_event_listener_with_callback(event, function.unchecked_ref::<Function>());
}

/// A listener that removes itself after one call; the DOM holds its only reference.
pub(crate) fn attach_once(target: &EventTarget, event: &str, closure: Closure<dyn FnMut(Event)>) {
    let function = closure.into_js_value();
    let _ = target.add_event_listener_with_callback(event, function.unchecked_ref::<Function>());
}

/// A one-shot callback passed into a menu row; it lives until its row is gone.
pub(crate) fn once(callback: impl FnOnce() + 'static) -> JsValue {
    Closure::once_into_js(callback)
}

pub(crate) fn message_of(error: &JsValue) -> String {
    Reflect::get(error, &JsValue::from_str("message"))
        .ok()
        .and_then(|message| message.as_string())
        .unwrap_or_else(|| "Something went wrong.".to_owned())
}

pub(crate) fn stack_of(error: &JsValue) -> String {
    let detail = Reflect::get(error, &JsValue::from_str("stack"))
        .ok()
        .and_then(|stack| stack.as_string())
        .filter(|stack| !stack.is_empty());
    detail.unwrap_or_else(|| message_of(error))
}

pub(crate) fn report_error(error: &JsValue, show_notice: bool) {
    record_diag("ui", &stack_of(error));
    if !show_notice {
        return;
    }
    let code = Reflect::get(error, &JsValue::from_str("code"))
        .map(|code| code.is_truthy())
        .unwrap_or(false);
    let options = Object::new();
    let _ = Reflect::set(
        &options,
        &JsValue::from_str("copyDiag"),
        &JsValue::from_bool(!code),
    );
    with_hooks(|hooks| {
        call(
            &hooks.notice,
            &[JsValue::from_str(&message_of(error)), options.into()],
        )
    });
}

/// The page's `guard`: a failure is recorded, and the person sees it unless the page has moved on.
pub(crate) async fn guard<F>(scoped: bool, future: F)
where
    F: Future<Output = Result<(), JsValue>>,
{
    let load = load_value();
    if let Err(error) = future.await {
        report_error(&error, !scoped || load_value() == load);
    }
}

pub(crate) fn json_value(value: &JsValue) -> Option<serde_json::Value> {
    let text = js_sys::JSON::stringify(value).ok()?;
    serde_json::from_str(text.as_string()?.as_str()).ok()
}

/// The same object, not merely an equal one.
pub(crate) fn same(left: &JsValue, right: &JsValue) -> bool {
    js_sys::Object::is(left, right)
}

pub(crate) fn scroll_top(element: &Element) -> f64 {
    Reflect::get(element, &JsValue::from_str("scrollTop"))
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or(0.0)
}

pub(crate) fn set_scroll_top(element: &Element, value: f64) {
    let _ = Reflect::set(
        element,
        &JsValue::from_str("scrollTop"),
        &JsValue::from_f64(value),
    );
}

pub(crate) fn scroll_left(element: &Element) -> f64 {
    Reflect::get(element, &JsValue::from_str("scrollLeft"))
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or(0.0)
}

pub(crate) fn set_scroll_left(element: &Element, value: f64) {
    let _ = Reflect::set(
        element,
        &JsValue::from_str("scrollLeft"),
        &JsValue::from_f64(value),
    );
}

pub(crate) fn json_js(value: &serde_json::Value) -> Result<JsValue, JsValue> {
    js_sys::JSON::parse(&serde_json::to_string(value).unwrap_or_default())
}

pub(crate) fn tagged_error(message: &str, code: &str) -> JsValue {
    let error = js_sys::Error::new(message);
    let _ = Reflect::set(
        error.as_ref(),
        &JsValue::from_str("code"),
        &JsValue::from_str(code),
    );
    error.into()
}

pub(crate) fn optional_global(name: &str) -> JsValue {
    web_sys::window()
        .map(|window| {
            Reflect::get(window.as_ref(), &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED)
        })
        .unwrap_or(JsValue::UNDEFINED)
}

pub(crate) fn call_global(object: &JsValue, method: &str, args: &[JsValue]) -> JsValue {
    match Reflect::get(object, &JsValue::from_str(method))
        .ok()
        .and_then(|method| method.dyn_into::<Function>().ok())
    {
        Some(method) => method
            .apply(
                &JsValue::NULL,
                &js_sys::Array::from_iter(args.iter().cloned()),
            )
            .unwrap_or(JsValue::UNDEFINED),
        None => JsValue::UNDEFINED,
    }
}

pub(crate) fn composer_restore(text: &str) {
    let composer = optional_global("freehandComposer");
    if composer.is_truthy() {
        let _ = call_global(
            &composer,
            "restore",
            &[JsValue::from_str(text), js_sys::Array::new().into()],
        );
    }
}

pub(crate) fn focus_input() {
    if let Ok(input) = by_id("input") {
        focus_prevent_scroll(&input);
    }
}

pub(crate) fn set_style(element: &Element, property: &str, value: &str) {
    if let Ok(element) = html_element(element) {
        let _ = element.style().set_property(property, value);
    }
}

pub(crate) fn style_value(element: &Element, property: &str) -> String {
    html_element(element)
        .ok()
        .and_then(|element| element.style().get_property_value(property).ok())
        .unwrap_or_default()
}
