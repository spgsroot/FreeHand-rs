//! DOM pieces the ported workbench pages share: controls, drawers of settings and the page's effects.
//!
//! Everything here draws with `web_sys`; the host supplies only the lexical helpers the page already
//! had (`api`, `icon`, dialogs, navigation) so no page keeps a second browser model.

use js_sys::{Function, Promise, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Document, Element, Event, KeyboardEvent, Window};

/// The page's language, for the two-label strings the workbench carries.
pub fn tr(chinese: bool, en: &str, zh: &str) -> String {
    if chinese {
        zh.to_owned()
    } else {
        en.to_owned()
    }
}

pub fn window() -> Result<Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
}

pub fn document() -> Result<Document, JsValue> {
    window()?
        .document()
        .ok_or_else(|| JsValue::from_str("the page has no document"))
}

pub fn function(target: &JsValue, name: &str) -> Result<Function, JsValue> {
    Reflect::get(target, &JsValue::from_str(name))?
        .dyn_into::<Function>()
        .map_err(|_| JsValue::from_str(&format!("{name} is not a function")))
}

pub fn call0(target: &JsValue, name: &str) -> Result<JsValue, JsValue> {
    function(target, name)?.call0(target)
}

pub fn call1(target: &JsValue, name: &str, argument: &JsValue) -> Result<JsValue, JsValue> {
    function(target, name)?.call1(target, argument)
}

pub fn call2(
    target: &JsValue,
    name: &str,
    first: &JsValue,
    second: &JsValue,
) -> Result<JsValue, JsValue> {
    function(target, name)?.call2(target, first, second)
}

pub fn call3(
    target: &JsValue,
    name: &str,
    first: &JsValue,
    second: &JsValue,
    third: &JsValue,
) -> Result<JsValue, JsValue> {
    function(target, name)?.call3(target, first, second, third)
}

pub fn call_args(target: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let array = js_sys::Array::new();
    for argument in args {
        array.push(argument);
    }
    function(target, name)?.apply(target, &array)
}

/// The message of a rejected promise, as the page would show it.
pub fn error_message(error: &JsValue) -> String {
    Reflect::get(error, &JsValue::from_str("message"))
        .ok()
        .and_then(|value| value.as_string())
        .or_else(|| error.as_string())
        .unwrap_or_else(|| "The request failed.".to_owned())
}

pub async fn await_promise(value: JsValue) -> Result<JsValue, JsValue> {
    let promise = value
        .dyn_into::<Promise>()
        .map_err(|_| JsValue::from_str("the page's effect did not return a Promise"))?;
    JsFuture::from(promise).await
}

/// `api(path, body)`: the page's fetch, with no body for a GET.
pub fn api(
    transport: &JsValue,
    path: &str,
    body: Option<&serde_json::Value>,
) -> Result<JsValue, JsValue> {
    let path = JsValue::from_str(path);
    match body {
        Some(body) => {
            let value = js_sys::JSON::parse(&serde_json::to_string(body).unwrap_or_default())?;
            call2(transport, "api", &path, &value)
        }
        None => call1(transport, "api", &path),
    }
}

pub async fn api_await(
    transport: &JsValue,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<serde_json::Value, JsValue> {
    let value = await_promise(api(transport, path, body.as_ref())?).await?;
    let json = js_sys::JSON::stringify(&value)?
        .as_string()
        .ok_or_else(|| JsValue::from_str("the page returned no JSON"))?;
    serde_json::from_str(&json)
        .map_err(|error| JsValue::from_str(&format!("the page's JSON: {error}")))
}

/// The query string a workbench request carries; empty values are left out.
pub fn query(pairs: &[(&str, Option<String>)]) -> String {
    pairs
        .iter()
        .filter_map(|(key, value)| {
            value.as_ref().map(|value| {
                let encoded = |text: &str| {
                    js_sys::encode_uri_component(text)
                        .as_string()
                        .unwrap_or_default()
                };
                format!("{}={}", encoded(key), encoded(value))
            })
        })
        .collect::<Vec<_>>()
        .join("&")
}

pub fn element(document: &Document, tag: &str, class: &str) -> Element {
    let node = document.create_element(tag).expect("a DOM element");
    if !class.is_empty() {
        node.set_class_name(class);
    }
    node
}

pub fn text(document: &Document, tag: &str, class: &str, words: &str) -> Element {
    let node = element(document, tag, class);
    node.set_text_content(Some(words));
    node
}

pub fn remove_children(host: &Element) {
    while let Some(child) = host.first_child() {
        let _ = host.remove_child(&child);
    }
}

pub fn icon(transport: &JsValue, name: &str) -> Option<Element> {
    call1(transport, "icon", &JsValue::from_str(name))
        .ok()?
        .dyn_into::<Element>()
        .ok()
}

pub fn set_value(node: &Element, value: &str) {
    let _ = Reflect::set(node, &JsValue::from_str("value"), &JsValue::from_str(value));
}

pub fn value_of(node: &Element) -> String {
    Reflect::get(node, &JsValue::from_str("value"))
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default()
}

pub fn focus(node: &Element) {
    let _ = node
        .dyn_ref::<web_sys::HtmlElement>()
        .map(|node| node.focus());
}

/// Listeners a redraw replaces wholesale; the closures must outlive the nodes that own them.
#[derive(Default)]
pub struct Listeners {
    clicks: Vec<Closure<dyn FnMut()>>,
    events: Vec<Closure<dyn FnMut(Event)>>,
    keys: Vec<Closure<dyn FnMut(KeyboardEvent)>>,
}

impl Listeners {
    pub fn clear(&mut self) {
        self.clicks.clear();
        self.events.clear();
        self.keys.clear();
    }

    pub fn click(&mut self, node: &Element, run: impl FnMut() + 'static) -> Result<(), JsValue> {
        let closure = Closure::<dyn FnMut()>::new(run);
        node.add_event_listener_with_callback("click", closure.as_ref().unchecked_ref())?;
        self.clicks.push(closure);
        Ok(())
    }

    pub fn event(
        &mut self,
        node: &Element,
        name: &str,
        run: impl FnMut(Event) + 'static,
    ) -> Result<(), JsValue> {
        let closure = Closure::<dyn FnMut(Event)>::new(run);
        node.add_event_listener_with_callback(name, closure.as_ref().unchecked_ref())?;
        self.events.push(closure);
        Ok(())
    }

    pub fn keydown(
        &mut self,
        node: &Element,
        run: impl FnMut(KeyboardEvent) + 'static,
    ) -> Result<(), JsValue> {
        let closure = Closure::<dyn FnMut(KeyboardEvent)>::new(run);
        node.add_event_listener_with_callback("keydown", closure.as_ref().unchecked_ref())?;
        self.keys.push(closure);
        Ok(())
    }
}

/// A click that runs once and then belongs to the node alone; for controls a redraw replaces.
pub fn once_click(node: &Element, run: impl FnOnce() + 'static) {
    let callback = Closure::once_into_js(run);
    let _ = node
        .add_event_listener_with_callback("click", callback.unchecked_ref::<js_sys::Function>());
}

pub fn once_event(node: &Element, name: &str, run: impl FnOnce(Event) + 'static) {
    let callback = Closure::once_into_js(run);
    let _ =
        node.add_event_listener_with_callback(name, callback.unchecked_ref::<js_sys::Function>());
}

pub fn button(document: &Document, words: &str, class: &str) -> Element {
    let node = element(document, "button", class);
    let _ = node.set_attribute("type", "button");
    node.set_text_content(Some(words));
    node
}

pub fn icon_button(
    transport: &JsValue,
    document: &Document,
    glyph: &str,
    title: &str,
    class: &str,
    listeners: &mut Listeners,
    run: impl FnMut() + 'static,
) -> Result<Element, JsValue> {
    let node = button(document, "", "icon");
    if !class.is_empty() {
        node.set_class_name(&format!("icon {class}"));
    }
    if let Some(icon) = icon(transport, glyph) {
        let _ = node.append_child(&icon);
    }
    node.set_attribute("title", title)?;
    node.set_attribute("aria-label", title)?;
    listeners.click(&node, run)?;
    Ok(node)
}

pub fn card(document: &Document, title: &str, detail: &str, controls: &[Element]) -> Element {
    let node = element(document, "div", "card");
    let what = element(document, "div", "what");
    let _ = what.append_child(&text(document, "b", "", title));
    if !detail.is_empty() {
        let _ = what.append_child(&text(document, "span", "", detail));
    }
    let _ = node.append_child(&what);
    for control in controls {
        let _ = node.append_child(control);
    }
    node
}

pub fn heading(document: &Document, title: &str, tools: &[Element]) -> Element {
    let node = element(document, "div", "section-head");
    let box_ = element(document, "span", "section-tools");
    for tool in tools {
        let _ = box_.append_child(tool);
    }
    let _ = node.append_child(&text(document, "h3", "", title));
    let _ = node.append_child(&box_);
    node
}

pub fn actions(document: &Document, note: &str, buttons: &[Element]) -> Element {
    let node = element(document, "div", "settings-actions");
    if !note.is_empty() {
        let _ = node.append_child(&text(document, "span", "note", note));
    }
    for button in buttons {
        let _ = node.append_child(button);
    }
    node
}

pub fn disclosure(
    transport: &JsValue,
    document: &Document,
    title: &str,
    content: &[Element],
) -> Element {
    let node = element(document, "details", "more-settings");
    let summary = element(document, "summary", "");
    if let Some(icon) = icon(transport, "chev") {
        let _ = summary.append_child(&icon);
    }
    let _ = summary.append_child(&text(document, "span", "", title));
    let _ = node.append_child(&summary);
    for child in content {
        let _ = node.append_child(child);
    }
    node
}

pub fn panel_empty(
    transport: &JsValue,
    document: &Document,
    glyph: &str,
    title: &str,
    detail: &str,
    actions: &[Element],
) -> Element {
    let node = element(document, "div", "panel-empty");
    let mark = element(document, "span", "mark");
    if let Some(icon) = icon(transport, glyph) {
        let _ = mark.append_child(&icon);
    }
    let _ = node.append_child(&mark);
    let _ = node.append_child(&text(document, "h3", "", title));
    if !detail.is_empty() {
        let _ = node.append_child(&text(document, "p", "", detail));
    }
    if !actions.is_empty() {
        let row = element(document, "div", "actions");
        for action in actions {
            let _ = row.append_child(action);
        }
        let _ = node.append_child(&row);
    }
    node
}

pub fn value_text(document: &Document, words: &str) -> Element {
    text(document, "span", "value", words)
}

pub fn unit(document: &Document, node: &Element, word: &str) -> Element {
    let box_ = element(document, "span", "unit");
    let _ = box_.append_child(node);
    let _ = box_.append_child(&text(document, "span", "", word));
    box_
}

/// An input or textarea with the page's common attributes.
pub fn input_box(document: &Document, value: &str, kind: &str, placeholder: &str) -> Element {
    let tag = if kind == "textarea" {
        "textarea"
    } else {
        "input"
    };
    let node = element(document, tag, "");
    if kind != "textarea" {
        let _ = node.set_attribute("type", kind);
    }
    set_value(&node, value);
    if !placeholder.is_empty() {
        let _ = node.set_attribute("placeholder", placeholder);
    }
    let _ = node.set_attribute("spellcheck", "false");
    node
}

pub fn field(document: &Document, title: &str, value: &str, kind: &str) -> (Element, Element) {
    let wrap = element(document, "label", "wb-field");
    let _ = wrap.append_child(&text(document, "span", "", title));
    let input = input_box(document, value, kind, "");
    let _ = wrap.append_child(&input);
    (wrap, input)
}

pub fn select_box(document: &Document, choices: &[(String, String)], current: &str) -> Element {
    let node = element(document, "select", "");
    for (value, label) in choices {
        let option = element(document, "option", "");
        let _ = option.set_attribute("value", value);
        option.set_text_content(Some(label));
        if value == current {
            let _ = option.set_attribute("selected", "");
        }
        let _ = node.append_child(&option);
    }
    node
}

pub fn toggle(
    document: &Document,
    on: bool,
    label: &str,
    listeners: &mut Listeners,
    mut change: impl FnMut(bool) + 'static,
) -> Element {
    let node = button(document, "", "switch");
    node.set_attribute("role", "switch").ok();
    node.set_attribute("aria-checked", if on { "true" } else { "false" })
        .ok();
    if !label.is_empty() {
        node.set_attribute("aria-label", label).ok();
    }
    let probe = node.clone();
    listeners
        .click(&node, move || {
            let next = probe.get_attribute("aria-checked").as_deref() != Some("true");
            let _ = probe.set_attribute("aria-checked", if next { "true" } else { "false" });
            change(next);
        })
        .ok();
    node
}

pub fn segment(
    transport: &JsValue,
    document: &Document,
    choices: &[(String, String, Option<String>)],
    current: &str,
    attribute: &str,
    listeners: &mut Listeners,
    change: impl FnMut(String) + 'static,
) -> Element {
    let change = std::rc::Rc::new(std::cell::RefCell::new(change));
    let node = element(document, "div", "seg");
    for (value, label, glyph) in choices {
        let selected = value == current;
        let mut class = if selected {
            "on".to_owned()
        } else {
            String::new()
        };
        if glyph.is_some() {
            class = format!("{}{}", if selected { "on " } else { "" }, "glyph");
        }
        let button = button(document, if glyph.is_some() { "" } else { label }, &class);
        button.set_attribute(attribute, value).ok();
        if let Some(glyph) = glyph {
            button.set_attribute("title", label).ok();
            if let Some(icon) = icon(transport, glyph) {
                let _ = button.append_child(&icon);
            }
            let _ = button.append_child(&text(document, "span", "vh", label));
        }
        let value = value.clone();
        let change = change.clone();
        listeners
            .click(&button, move || (change.borrow_mut())(value.clone()))
            .ok();
        let _ = node.append_child(&button);
    }
    node
}

pub fn active(body: &Element) -> bool {
    if !body.is_connected() {
        return false;
    }
    if let Some(dialog) = body
        .closest("dialog")
        .ok()
        .flatten()
        .filter(|dialog| !dialog.has_attribute("open"))
    {
        let _ = dialog;
        return false;
    }
    if let Some(drawer) = body
        .closest("#drawer")
        .ok()
        .flatten()
        .and_then(|_| body.owner_document())
        .and_then(|document| document.get_element_by_id("drawer"))
        .filter(|drawer| drawer.has_attribute("hidden"))
    {
        let _ = drawer;
        return false;
    }
    true
}

pub fn size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1e9)
    } else if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else if bytes >= 1_000 {
        format!("{:.1} KB", bytes as f64 / 1e3)
    } else {
        format!("{bytes} B")
    }
}

pub fn short_path(path: &str, home: &str) -> String {
    if !home.is_empty() && path.starts_with(home) {
        format!("~{}", &path[home.len()..])
    } else {
        path.to_owned()
    }
}

pub fn money(amount: f64) -> String {
    if amount > 0.0 && amount < 0.01 {
        "<$0.01".to_owned()
    } else {
        format!("${amount:.2}")
    }
}

pub fn now_seconds() -> f64 {
    js_sys::Date::now() / 1000.0
}

pub fn every(millis: i32, run: impl FnMut() + 'static) -> Result<Timer, JsValue> {
    let window = window()?;
    let closure = Closure::<dyn FnMut()>::new(run);
    let handle = window.set_interval_with_callback_and_timeout_and_arguments_0(
        closure.as_ref().unchecked_ref(),
        millis,
    )?;
    Ok(Timer {
        window,
        handle,
        _closure: closure,
    })
}

pub fn set_timeout(millis: i32, run: impl FnOnce() + 'static) -> Result<i32, JsValue> {
    let window = window()?;
    let closure = Closure::once_into_js(run);
    window.set_timeout_with_callback_and_timeout_and_arguments_0(
        closure.unchecked_ref::<js_sys::Function>(),
        millis,
    )
}

pub struct Timer {
    window: Window,
    handle: i32,
    _closure: Closure<dyn FnMut()>,
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.window.clear_interval_with_handle(self.handle);
    }
}

/// A promise that resolves after `millis`, owned by Rust rather than the page's bridge.
pub fn sleep_ms(millis: i32) -> Promise {
    Promise::new(&mut |resolve, _| {
        let _ = set_timeout(millis, move || {
            let _ = resolve.call0(&JsValue::NULL);
        });
    })
}

/// Wrap `promise` with a rejecting timer carrying `code: discovery_timeout`.
pub fn with_timeout(promise: Promise, millis: i32, message: &str) -> Promise {
    let message = message.to_owned();
    let timeout = Promise::new(&mut move |_, reject| {
        let message = message.clone();
        let _ = set_timeout(millis, move || {
            let error = js_sys::Error::new(&message);
            let _ = Reflect::set(
                &error,
                &JsValue::from_str("code"),
                &JsValue::from_str("discovery_timeout"),
            );
            let _ = reject.call1(&JsValue::NULL, &error);
        });
    });
    let array = js_sys::Array::new();
    array.push(&promise);
    array.push(&timeout);
    let raced: JsValue = array.into();
    Promise::race(&raced)
}
