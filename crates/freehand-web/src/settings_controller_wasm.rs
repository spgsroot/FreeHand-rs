//! The Settings window: its dialog, sections, requests, confirmations and saved preferences.
//!
//! The page keeps only the lexical names its other scripts call (`openSettings`, `connect`) and a small
//! host object for the browser things Rust still needs: toasts, clipboard, drafts and the overview redraw.

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Function, Object, Promise, Reflect};
use serde_json::{Map, Value, json};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, future_to_promise, spawn_local};
use web_sys::{
    Document, Element, Event, HtmlButtonElement, HtmlDialogElement, HtmlInputElement,
    HtmlSelectElement,
};

use crate::app_dialogs_wasm::{Listener, base_done_is_current, open_rust_dialog};
use crate::settings_wasm::{card, element, icon, text};
use crate::workbench_settings as policy;

const NOTIFY_BLOCKED: &str = "Notifications are blocked for this page: allow them in the browser's settings for \
this site, then turn this on again.";
const RESTART_QUESTION: &str = "Restart local service?";
const RESTART_DETAIL: &str = "Running agent tasks block restart. Local terminals will be closed. Conversations \
and saved drafts are kept.";

#[derive(Clone)]
struct Host(JsValue);

impl Host {
    fn function(&self, name: &str) -> Result<Function, JsValue> {
        Reflect::get(&self.0, &JsValue::from_str(name))?
            .dyn_into::<Function>()
            .map_err(|_| js(&format!("settings host has no {name}")))
    }

    fn snapshot(&self) -> Result<Value, JsValue> {
        js_to_json(&self.function("snapshot")?.call0(&self.0)?)
    }

    fn toast(&self, message: &str) {
        if let Ok(function) = self.function("toast") {
            let _ = function.call1(&self.0, &JsValue::from_str(message));
        }
    }

    fn copy(&self, value: &str) {
        if let Ok(function) = self.function("copy") {
            let _ = function.call2(
                &self.0,
                &JsValue::from_str(value),
                &JsValue::from_str("path copied"),
            );
        }
    }

    fn short(&self, path: &str) -> String {
        self.function("short")
            .and_then(|function| function.call1(&self.0, &JsValue::from_str(path)))
            .ok()
            .and_then(|value| value.as_string())
            .unwrap_or_else(|| path.to_owned())
    }

    fn set_notify(&self, value: &Value) {
        if let (Ok(function), Ok(value)) = (self.function("setNotify"), json_to_js(value)) {
            let _ = function.call1(&self.0, &value);
        }
    }

    fn set_state(&self, state: &Value) -> Result<(), JsValue> {
        let state = json_to_js(state)?;
        self.function("setState")?.call1(&self.0, &state)?;
        Ok(())
    }

    fn saved(&self, data: &Value) {
        if let (Ok(function), Ok(data)) = (self.function("saved"), json_to_js(data)) {
            let _ = function.call1(&self.0, &data);
        }
    }

    fn keep_drafts(&self) {
        if let Ok(function) = self.function("keepDrafts") {
            let _ = function.call0(&self.0);
        }
    }
}

struct SettingsView {
    document: Document,
    dialog: HtmlDialogElement,
    host: Host,
    pane: Element,
    head: Element,
    select: HtmlSelectElement,
    nav: Element,
    page: Element,
    settings_url: String,
    location: Value,
    progress_session: Option<String>,
    tab: String,
    data: Option<Value>,
    load_error: Option<String>,
    confirming: Option<String>,
    notify_note: String,
    mcp_name: String,
    mcp_target: String,
    mcp_pairs: String,
    progress_scope: String,
    next_scope: String,
    model_connection: Option<String>,
    model_callbacks: Vec<Closure<dyn FnMut(JsValue)>>,
    saved_callbacks: Vec<Closure<dyn FnMut() -> Promise>>,
    done: Option<Function>,
    closed: bool,
}

fn js(message: &str) -> JsValue {
    JsValue::from_str(message)
}

fn window() -> web_sys::Window {
    web_sys::window().expect("the page has a window")
}

fn document() -> Document {
    window().document().expect("the page has a document")
}

fn json_to_js(value: &Value) -> Result<JsValue, JsValue> {
    let encoded = serde_json::to_string(value).map_err(|error| js(&error.to_string()))?;
    js_sys::JSON::parse(&encoded)
}

fn js_to_json(value: &JsValue) -> Result<Value, JsValue> {
    if value.is_null() || value.is_undefined() {
        return Ok(Value::Null);
    }
    let encoded = js_sys::JSON::stringify(value)?;
    let encoded = encoded.as_string().unwrap_or_default();
    serde_json::from_str(&encoded).map_err(|error| js(&error.to_string()))
}

fn error_message(error: &JsValue) -> String {
    Reflect::get(error, &JsValue::from_str("message"))
        .ok()
        .and_then(|value| value.as_string())
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| "The request failed.".to_owned())
}

fn button(document: &Document, class: &str, label: &str) -> Element {
    let node = element(document, "button", class);
    node.set_attribute("type", "button").ok();
    node.set_text_content(Some(label));
    node
}

fn choice_select(
    document: &Document,
    choices: &[(&str, &str)],
    current: &str,
    attribute: &str,
    label: &str,
) -> Result<HtmlSelectElement, JsValue> {
    let node = document.create_element("select")?;
    node.set_attribute("aria-label", label)?;
    node.set_attribute(attribute, "")?;
    for (value, words) in choices {
        let option = element(document, "option", "");
        option.set_attribute("value", value).ok();
        option.set_text_content(Some(words));
        if *value == current {
            option.set_attribute("selected", "").ok();
        }
        node.append_child(&option)?;
    }
    let node = node
        .dyn_into::<HtmlSelectElement>()
        .map_err(|_| js("the settings choice is a select"))?;
    node.set_value(current);
    Ok(node)
}

fn toggle_node(
    document: &Document,
    on: bool,
    label: &str,
    key: &str,
    current: Option<bool>,
) -> Element {
    let node = element(document, "button", "switch");
    node.set_attribute("type", "button").ok();
    node.set_attribute("role", "switch").ok();
    node.set_attribute("aria-checked", if on { "true" } else { "false" })
        .ok();
    node.set_attribute("aria-label", label).ok();
    node.set_attribute("data-settings-toggle", key).ok();
    node.set_attribute("data-settings-on", if on { "true" } else { "false" })
        .ok();
    if let Some(current) = current {
        node.set_attribute(
            "data-settings-current",
            if current { "true" } else { "false" },
        )
        .ok();
    }
    node
}

fn alive(view: &Rc<RefCell<SettingsView>>) -> bool {
    let v = view.borrow();
    !v.closed && v.dialog.open() && v.done.as_ref().is_some_and(base_done_is_current)
}

fn redraw(view: &Rc<RefCell<SettingsView>>) {
    if let Err(error) = draw(view) {
        web_sys::console::error_1(&error);
    }
}

fn finish(view: &Rc<RefCell<SettingsView>>) {
    let done = view.borrow().done.clone();
    if let Some(done) = done
        && base_done_is_current(&done)
    {
        let _ = done.call1(&JsValue::NULL, &JsValue::NULL);
    }
}

fn attach_content(
    view: &Rc<RefCell<SettingsView>>,
    listeners: &mut Vec<Listener>,
) -> Result<(), JsValue> {
    let dialog = view.borrow().dialog.clone();
    let clicked = view.clone();
    listeners.push(Listener::new(
        dialog.as_ref(),
        "click",
        false,
        Closure::new(move |event: Event| handle_click(&clicked, &event)),
    )?);
    let input = view.clone();
    listeners.push(Listener::new(
        dialog.as_ref(),
        "input",
        false,
        Closure::new(move |event: Event| handle_input(&input, &event)),
    )?);
    let changed = view.clone();
    listeners.push(Listener::new(
        dialog.as_ref(),
        "change",
        false,
        Closure::new(move |event: Event| handle_change(&changed, &event)),
    )?);
    let submitted = view.clone();
    listeners.push(Listener::new(
        dialog.as_ref(),
        "submit",
        false,
        Closure::new(move |event: Event| handle_submit(&submitted, &event)),
    )?);
    Ok(())
}

fn closest(event: &Event, selector: &str) -> Option<Element> {
    event
        .target()?
        .dyn_into::<Element>()
        .ok()?
        .closest(selector)
        .ok()
        .flatten()
}

fn handle_click(view: &Rc<RefCell<SettingsView>>, event: &Event) {
    let view = view.clone();
    if let Some(target) = closest(event, "[data-settings-action]") {
        match target.get_attribute("data-settings-action").as_deref() {
            Some("close") => finish(&view),
            Some("retry") => spawn_local(async move {
                if let Err(error) = load(view.clone()).await {
                    web_sys::console::error_1(&error);
                }
            }),
            Some("restart") => spawn_local(async move {
                restart(view.clone()).await;
            }),
            _ => {}
        }
        return;
    }
    if let Some(target) = closest(event, "[data-settings-tab]") {
        let Some(tab) = target.get_attribute("data-settings-tab") else {
            return;
        };
        {
            let mut v = view.borrow_mut();
            v.tab = tab;
            v.confirming = None;
            v.page.set_scroll_top(0);
        }
        redraw(&view);
        return;
    }
    if let Some(target) = closest(event, "[data-settings-toggle]") {
        let (Some(key), Some(on)) = (
            target.get_attribute("data-settings-toggle"),
            target.get_attribute("data-settings-on"),
        ) else {
            return;
        };
        let on = on == "true";
        let current = target.get_attribute("data-settings-current").as_deref() == Some("true");
        if key == "notify" {
            spawn_local(async move {
                notify_toggle(view.clone(), on).await;
            });
        } else {
            spawn_local(async move {
                communication_toggle(view.clone(), key, on, current).await;
            });
        }
        return;
    }
    if let Some(target) = closest(event, "[data-settings-mcp-check]") {
        let Some(name) = target.get_attribute("data-settings-mcp-check") else {
            return;
        };
        let tools = target
            .closest(".card")
            .ok()
            .flatten()
            .and_then(|row| row.next_element_sibling());
        if let Some(tools) = tools {
            spawn_local(async move {
                mcp_check(tools, name).await;
            });
        }
        return;
    }
    if let Some(target) = closest(event, "[data-settings-ask]") {
        let Some(key) = target.get_attribute("data-settings-ask") else {
            return;
        };
        view.borrow_mut().confirming = Some(key);
        redraw(&view);
        return;
    }
    if closest(event, "[data-settings-cancel]").is_some() {
        view.borrow_mut().confirming = None;
        redraw(&view);
        return;
    }
    if let Some(target) = closest(event, "[data-settings-confirm]") {
        let Some(what) = target.get_attribute("data-settings-confirm") else {
            return;
        };
        view.borrow_mut().confirming = None;
        if what == "mcp-replace" {
            spawn_local(async move {
                mcp_add(view.clone()).await;
            });
        } else if let Some(name) = what.strip_prefix("remove:") {
            let name = name.to_owned();
            spawn_local(async move {
                mcp_remove(view.clone(), name).await;
            });
        }
        return;
    }
    if let Some(target) = closest(event, "[data-settings-copy]")
        && let Some(path) = target.get_attribute("data-settings-copy")
    {
        view.borrow().host.copy(&path);
    }
}

fn handle_input(view: &Rc<RefCell<SettingsView>>, event: &Event) {
    let Some(target) = closest(event, "[data-mcp-field]") else {
        return;
    };
    let Some(field) = target.get_attribute("data-mcp-field") else {
        return;
    };
    let Some(input) = event
        .target()
        .and_then(|target| target.dyn_into::<HtmlInputElement>().ok())
    else {
        return;
    };
    let value = input.value();
    let mut v = view.borrow_mut();
    match field.as_str() {
        "name" => v.mcp_name = value,
        "target" => v.mcp_target = value,
        "pairs" => v.mcp_pairs = value,
        _ => {}
    }
}

fn handle_change(view: &Rc<RefCell<SettingsView>>, event: &Event) {
    if closest(event, "[data-settings-tab-select]").is_some() {
        let value = view.borrow().select.value();
        {
            let mut v = view.borrow_mut();
            v.tab = value;
            v.confirming = None;
            v.page.set_scroll_top(0);
        }
        redraw(view);
        return;
    }
    if let Some(target) = closest(event, "[data-settings-scope]") {
        let Some(key) = target.get_attribute("data-settings-scope") else {
            return;
        };
        let Some(select) = event
            .target()
            .and_then(|target| target.dyn_into::<HtmlSelectElement>().ok())
        else {
            return;
        };
        let value = select.value();
        {
            let mut v = view.borrow_mut();
            if key == "progress_updates" {
                v.progress_scope = value;
            } else {
                v.next_scope = value;
            }
        }
        redraw(view);
        return;
    }
    if closest(event, "[data-settings-editor]").is_some() {
        let Some(select) = event
            .target()
            .and_then(|target| target.dyn_into::<HtmlSelectElement>().ok())
        else {
            return;
        };
        if let Ok(storage) = window().local_storage()
            && let Some(storage) = storage
            && let Ok(encoded) = serde_json::to_string(&select.value())
        {
            storage.set_item("freehand.editor", &encoded).ok();
        }
    }
}

fn handle_submit(view: &Rc<RefCell<SettingsView>>, event: &Event) {
    if closest(event, "[data-settings-mcp-form]").is_none() {
        return;
    }
    event.prevent_default();
    let view = view.clone();
    spawn_local(async move {
        mcp_submit(view).await;
    });
}

fn draw(view: &Rc<RefCell<SettingsView>>) -> Result<(), JsValue> {
    let (document, pane, head, select, nav, tab, data, load_error) = {
        let v = view.borrow();
        (
            v.document.clone(),
            v.pane.clone(),
            v.head.clone(),
            v.select.clone(),
            v.nav.clone(),
            v.tab.clone(),
            v.data.clone(),
            v.load_error.clone(),
        )
    };
    pane.replace_children_with_node_0();
    pane.set_attribute("data-tab", &tab)?;
    let section = policy::settings_section(&tab).unwrap_or(&policy::SETTINGS_SECTIONS[0]);
    head.replace_children_with_node_0();
    head.append_child(&text(&document, "h2", "", section.title))?;
    if !section.detail.is_empty() {
        head.append_child(&text(&document, "p", "", section.detail))?;
    }
    select.set_value(&tab);
    let buttons = nav.query_selector_all("button")?;
    for index in 0..buttons.length() {
        let Some(button) = buttons
            .item(index)
            .and_then(|node| node.dyn_into::<Element>().ok())
        else {
            continue;
        };
        let current = button.get_attribute("data-tab").as_deref() == Some(tab.as_str());
        if current {
            button.class_list().add_1("on")?;
            button.set_attribute("aria-current", "page")?;
        } else {
            button.class_list().remove_1("on")?;
            button.remove_attribute("aria-current")?;
        }
    }
    let Some(data) = data else {
        pane.append_child(&text(
            &document,
            "p",
            "lede",
            load_error.as_deref().unwrap_or("Loading…"),
        ))?;
        if load_error.is_some() {
            let retry = button(&document, "btn settings-retry", "Try again");
            retry.set_attribute("data-settings-action", "retry")?;
            pane.append_child(&retry)?;
        }
        return Ok(());
    };
    if let Some(page) = policy::settings_workbench(&tab) {
        workbench_render(&pane, page, None);
        return Ok(());
    }
    match tab.as_str() {
        "account" => draw_account(view, &document, &pane),
        "defaults" => draw_defaults(view, &document, &pane, &data),
        "mcp" => draw_mcp(view, &document, &pane, &data),
        "skills" => draw_skills(view, &document, &pane, &data),
        "about" => draw_about(view, &document, &pane, &data),
        _ => Ok(()),
    }?;
    let extra = match tab.as_str() {
        "skills" => Some("skills"),
        "about" => Some("health"),
        _ => None,
    };
    if let Some(page) = extra {
        let more = element(&document, "div", "settings-more");
        if tab == "skills" {
            pane.prepend_with_node_1(&more)?;
        } else {
            pane.append_child(&more)?;
        }
        workbench_render(&more, page, None);
    }
    Ok(())
}

fn workbench_render(target: &Element, key: &str, options: Option<&JsValue>) {
    let Ok(workbench) = Reflect::get(&window(), &JsValue::from_str("freehandWorkbench")) else {
        return;
    };
    if workbench.is_null() || workbench.is_undefined() {
        return;
    }
    let Ok(render) = Reflect::get(&workbench, &JsValue::from_str("render")) else {
        return;
    };
    let Ok(render) = render.dyn_into::<Function>() else {
        return;
    };
    let key = JsValue::from_str(key);
    let _ = match options {
        Some(options) => render
            .call3(&workbench, &key, target.as_ref(), options)
            .map(drop),
        None => render.call2(&workbench, &key, target.as_ref()).map(drop),
    };
}

fn workbench_reset_models(adding: Option<&str>) {
    let Ok(workbench) = Reflect::get(&window(), &JsValue::from_str("freehandWorkbench")) else {
        return;
    };
    if workbench.is_null() || workbench.is_undefined() {
        return;
    }
    let Ok(reset) = Reflect::get(&workbench, &JsValue::from_str("resetModels")) else {
        return;
    };
    let Ok(reset) = reset.dyn_into::<Function>() else {
        return;
    };
    let adding = adding.map_or(JsValue::NULL, JsValue::from_str);
    let _ = reset.call1(&workbench, &adding);
}

fn draw_account(
    view: &Rc<RefCell<SettingsView>>,
    document: &Document,
    pane: &Element,
) -> Result<(), JsValue> {
    let slot = element(document, "div", "settings-more model-settings");
    pane.append_child(&slot)?;
    let connection = view.borrow().model_connection.clone();
    let selected_view = view.clone();
    let selected = Closure::<dyn FnMut(JsValue)>::new(move |id: JsValue| {
        selected_view.borrow_mut().model_connection = id.as_string();
    });
    let saved_view = view.clone();
    let saved = Closure::<dyn FnMut() -> Promise>::new(move || {
        let saved_view = saved_view.clone();
        future_to_promise(async move {
            reload_data(&saved_view).await?;
            Ok(JsValue::UNDEFINED)
        })
    });
    let options = Object::new();
    let connection = connection.map_or(JsValue::NULL, |id| JsValue::from_str(&id));
    Reflect::set(&options, &JsValue::from_str("connectionId"), &connection)?;
    {
        let mut v = view.borrow_mut();
        v.model_callbacks.push(selected);
        v.saved_callbacks.push(saved);
        let selected = v.model_callbacks.last().expect("just pushed");
        let saved = v.saved_callbacks.last().expect("just pushed");
        Reflect::set(
            &options,
            &JsValue::from_str("selected"),
            selected.as_ref().unchecked_ref::<Function>().as_ref(),
        )?;
        Reflect::set(
            &options,
            &JsValue::from_str("saved"),
            saved.as_ref().unchecked_ref::<Function>().as_ref(),
        )?;
    }
    workbench_render(&slot, "models", Some(options.as_ref()));
    Ok(())
}

fn has_key(value: &Value, key: &str) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.contains_key(key))
}

fn live_state(live: &Value) -> Option<&Value> {
    live.get("state").filter(|state| !state.is_null())
}

fn communication_on(values: &Value, state: Option<&Value>, key: &str, default_on: bool) -> bool {
    let pending = state
        .and_then(|state| state.get("pending"))
        .and_then(Value::as_object);
    if let Some(value) = pending
        .and_then(|pending| pending.get(key))
        .filter(|value| !value.is_null())
    {
        return value.as_bool().unwrap_or(false);
    }
    if let Some(value) = state
        .and_then(|state| state.get(key))
        .filter(|value| !value.is_null())
    {
        return value.as_bool().unwrap_or(false);
    }
    values
        .get(key)
        .filter(|value| !value.is_null())
        .map_or(default_on, |value| value.as_bool().unwrap_or(false))
}

fn communication_supported(values: &Value, state: Option<&Value>, key: &str) -> bool {
    has_key(values, key) && state.is_none_or(|state| has_key(state, key))
}

fn desktop_value() -> JsValue {
    Reflect::get(&window(), &JsValue::from_str("freehandDesktop")).unwrap_or(JsValue::NULL)
}

fn desktop_has(name: &str) -> bool {
    let desktop = desktop_value();
    Reflect::get(&desktop, &JsValue::from_str(name))
        .ok()
        .and_then(|value| value.dyn_into::<Function>().ok())
        .is_some()
}

fn desktop_notifies() -> bool {
    let notify =
        Reflect::get(&desktop_value(), &JsValue::from_str("notify")).unwrap_or(JsValue::NULL);
    notify.is_truthy()
}

fn notification_permission() -> Option<String> {
    let notification = Reflect::get(&window(), &JsValue::from_str("Notification")).ok()?;
    if notification.is_null() || notification.is_undefined() {
        return None;
    }
    Reflect::get(&notification, &JsValue::from_str("permission"))
        .ok()?
        .as_string()
}

fn editor_preference() -> String {
    window()
        .local_storage()
        .ok()
        .flatten()
        .and_then(|storage| storage.get_item("freehand.editor").ok().flatten())
        .and_then(|encoded| serde_json::from_str::<String>(&encoded).ok())
        .unwrap_or_else(|| "code".to_owned())
}

fn draw_defaults(
    view: &Rc<RefCell<SettingsView>>,
    document: &Document,
    pane: &Element,
    data: &Value,
) -> Result<(), JsValue> {
    let (host, progress_session, progress_scope, next_scope, notify_note) = {
        let v = view.borrow();
        (
            v.host.clone(),
            v.progress_session.clone(),
            v.progress_scope.clone(),
            v.next_scope.clone(),
            v.notify_note.clone(),
        )
    };
    let live = host.snapshot().unwrap_or(Value::Null);
    let values = data.get("values").cloned().unwrap_or(Value::Null);
    let state = live_state(&live);
    let live_session = live.get("session").and_then(Value::as_str);
    let local_session = progress_session.as_deref();
    pane.append_child(&text(document, "h3", "", "Conversation"))?;
    for section in policy::COMMUNICATION_SECTIONS.iter() {
        let scope = if section.key == "progress_updates" {
            progress_scope.as_str()
        } else {
            next_scope.as_str()
        };
        let current = scope == "current"
            && local_session.is_some()
            && local_session == live_session
            && state.is_some();
        let supported = communication_supported(&values, state, section.key);
        let on = if current {
            communication_on(&values, state, section.key, section.default_on)
        } else {
            values
                .get(section.key)
                .filter(|value| !value.is_null())
                .map_or(section.default_on, |value| value.as_bool().unwrap_or(false))
        };
        let control = toggle_node(document, on, section.title, section.key, Some(current));
        let (shown, detail) = if supported {
            (control, section.detail.to_owned())
        } else if desktop_has("restartService") {
            (
                {
                    let restart = button(document, "btn", "Restart service…");
                    restart.set_attribute("data-settings-action", "restart")?;
                    restart
                },
                section.restart.to_owned(),
            )
        } else {
            (
                text(document, "span", "hand", "Restart required"),
                format!(
                    "{} Stop and restart freehand web, then reopen its address.",
                    section.restart
                ),
            )
        };
        let row = card(document, section.title, &detail, &[shown]);
        let (cls, scope_cls) = if section.key == "progress_updates" {
            ("progress-setting", "progress")
        } else {
            ("suggestion-setting", "suggestion")
        };
        row.set_attribute("class", &format!("card {cls}"))?;
        pane.append_child(&row)?;
        if supported && local_session.is_some() && local_session == live_session {
            let labels = policy::scope_labels();
            let scope_select = choice_select(
                document,
                &labels,
                scope,
                "data-settings-scope",
                section.apply,
            )?;
            scope_select.set_attribute("data-settings-scope", section.key)?;
            let scope_element: Element = scope_select.dyn_into()?;
            let scope_card = card(document, section.apply, "", &[scope_element]);
            scope_card.set_attribute("class", &format!("card {scope_cls}-scope"))?;
            pane.append_child(&scope_card)?;
            if current
                && state.is_some_and(|state| {
                    state
                        .get("pending")
                        .and_then(Value::as_object)
                        .is_some_and(|pending| pending.contains_key(section.key))
                })
            {
                pane.append_child(&text(
                    document,
                    "p",
                    "lede",
                    "Applies after the current turn",
                ))?;
            }
        }
    }
    let editors = choice_select(
        document,
        &[
            ("code", "VS Code"),
            ("cursor", "Cursor"),
            ("windsurf", "Windsurf"),
            ("zed", "Zed"),
        ],
        &editor_preference(),
        "data-settings-editor",
        "Open files in",
    )?;
    let editors: Element = editors.dyn_into()?;
    pane.append_child(&card(
        document,
        "Open files in",
        "The editor that Open in editor uses",
        &[editors],
    ))?;
    pane.append_child(&text(document, "h3", "", "Notifications"))?;
    let web = !desktop_notifies();
    let notify = values.get("notify").cloned().unwrap_or(Value::Null);
    let denied = notification_permission().as_deref() == Some("denied");
    let mut note = notify_note;
    if web && notify.as_str() == Some("system") && denied {
        note = NOTIFY_BLOCKED.to_owned();
    }
    let notify_toggle = toggle_node(
        document,
        notify.as_str() == Some("system"),
        "Notify when a reply is ready",
        "notify",
        None,
    );
    pane.append_child(&card(
        document,
        "When a reply is ready",
        "A notification, while you are in another window or conversation",
        &[notify_toggle],
    ))?;
    if !note.is_empty() {
        pane.append_child(&text(document, "p", "lede warn", &note))?;
    }
    view.borrow_mut().notify_note = note;
    let limits = element(document, "div", "settings-more");
    pane.append_child(&limits)?;
    workbench_render(&limits, "limits", None);
    Ok(())
}

fn draw_mcp(
    view: &Rc<RefCell<SettingsView>>,
    document: &Document,
    pane: &Element,
    data: &Value,
) -> Result<(), JsValue> {
    let (confirming, name, target, pairs) = {
        let v = view.borrow();
        (
            v.confirming.clone(),
            v.mcp_name.clone(),
            v.mcp_target.clone(),
            v.mcp_pairs.clone(),
        )
    };
    let servers = data
        .get("mcp")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    pane.append_child(&text(document, "h3", "", "Servers"))?;
    for server in &servers {
        let server_name = server.get("name").and_then(Value::as_str).unwrap_or("");
        let server_target = server.get("target").and_then(Value::as_str).unwrap_or("");
        let tools = element(document, "div", "tools");
        tools.set_attribute("data-settings-tools", server_name)?;
        let check = button(document, "btn", "Check");
        check.set_attribute("title", "Ask the server which tools it offers")?;
        check.set_attribute("data-settings-mcp-check", server_name)?;
        let key = format!("mcp:{server_name}");
        let controls: Vec<Element> = if confirming.as_deref() == Some(key.as_str()) {
            let question = text(document, "span", "ask", &format!("Remove {server_name}?"));
            let no = button(document, "btn", "Cancel");
            no.set_attribute("data-settings-cancel", "")?;
            let yes = button(document, "btn danger", "Remove");
            yes.set_attribute("data-settings-confirm", &format!("remove:{server_name}"))?;
            vec![question, no, yes]
        } else {
            let remove = button(document, "btn danger", "Remove");
            remove.set_attribute("data-settings-ask", &key)?;
            vec![check, remove]
        };
        let row = card(document, server_name, server_target, &controls);
        if let Some(target) = row.query_selector(".what span")? {
            target.class_list().add_1("mono")?;
        }
        pane.append_child(&row)?;
        pane.append_child(&tools)?;
    }
    if servers.is_empty() {
        pane.append_child(&text(document, "div", "card empty", "No MCP servers yet."))?;
    }
    pane.append_child(&text(document, "h3", "", "Add a server"))?;
    let form = document.create_element("form")?;
    form.set_attribute("data-settings-mcp-form", "")?;
    for (label, detail, placeholder, key, value) in [
        (
            "Name",
            "How the model refers to it",
            "files",
            "name",
            name.as_str(),
        ),
        (
            "Command or address",
            "What starts it, or its http(s) address",
            "npx -y some-mcp-server ~/notes",
            "target",
            target.as_str(),
        ),
        (
            "Environment",
            "NAME=VALUE pairs (headers, for an address)",
            "TOKEN=${MY_TOKEN}",
            "pairs",
            pairs.as_str(),
        ),
    ] {
        let wrap = element(document, "label", "wb-field");
        let title = element(document, "span", "");
        title.set_text_content(Some(label));
        if !detail.is_empty() {
            title.append_child(&text(document, "small", "", detail))?;
        }
        let input = document.create_element("input")?;
        input.set_attribute("type", "text")?;
        input.set_attribute("placeholder", placeholder)?;
        input.set_attribute("spellcheck", "false")?;
        input.set_attribute("data-mcp-field", key)?;
        input
            .dyn_ref::<HtmlInputElement>()
            .expect("an input")
            .set_value(value);
        wrap.append_child(&title)?;
        wrap.append_child(&input)?;
        form.append_child(&wrap)?;
    }
    let row = element(document, "div", "row settings-actions");
    let taken = servers
        .iter()
        .any(|server| server.get("name").and_then(Value::as_str) == Some(name.trim()));
    if confirming.as_deref() == Some("mcp-replace") && taken {
        row.append_child(&text(
            document,
            "span",
            "ask note",
            &format!(
                "There is a server named {} already. Replace it?",
                name.trim()
            ),
        ))?;
        let no = button(document, "btn", "Cancel");
        no.set_attribute("data-settings-cancel", "")?;
        let yes = button(document, "btn danger", "Replace");
        yes.set_attribute("data-settings-confirm", "mcp-replace")?;
        row.append_child(&no)?;
        row.append_child(&yes)?;
    } else {
        let add = button(document, "btn ink", "Add server");
        add.set_attribute("type", "submit")?;
        row.append_child(&add)?;
    }
    form.append_child(&row)?;
    pane.append_child(&form)?;
    Ok(())
}

fn draw_skills(
    view: &Rc<RefCell<SettingsView>>,
    document: &Document,
    pane: &Element,
    data: &Value,
) -> Result<(), JsValue> {
    let host = view.borrow().host.clone();
    let home = data.get("home").and_then(Value::as_str).unwrap_or("");
    let mine = format!("{home}/skills/");
    let skills = data
        .get("skills")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let project: Vec<&Value> = skills
        .iter()
        .filter(|skill| {
            !skill
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .starts_with(&mine)
        })
        .collect();
    if !project.is_empty() {
        pane.append_child(&text(document, "h3", "", "From this project"))?;
        for skill in project {
            let name = skill.get("name").and_then(Value::as_str).unwrap_or("");
            let path = skill.get("path").and_then(Value::as_str).unwrap_or("");
            let description = skill
                .get("description")
                .and_then(Value::as_str)
                .filter(|description| !description.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| host.short(path));
            pane.append_child(&card(document, name, &description, &[]))?;
        }
    }
    pane.append_child(&text(
        document,
        "h3",
        "",
        "Instructions for every conversation",
    ))?;
    let instructions = data.get("instructions").and_then(Value::as_str);
    let where_ = instructions.map_or_else(|| format!("{home}/AGENTS.md"), str::to_owned);
    let copy = button(document, "btn", "Copy path");
    copy.set_attribute("data-settings-copy", &where_)?;
    let detail = match instructions {
        Some(path) => format!(
            "{}, given to the model at the start of every conversation",
            host.short(path)
        ),
        None => format!(
            "Not written yet. Write {} and the model reads it at the start of every conversation.",
            host.short(&where_)
        ),
    };
    pane.append_child(&card(document, "AGENTS.md", &detail, &[copy]))?;
    Ok(())
}

fn draw_about(
    _view: &Rc<RefCell<SettingsView>>,
    document: &Document,
    pane: &Element,
    data: &Value,
) -> Result<(), JsValue> {
    let hero = element(document, "div", "about-hero");
    let mark = document.create_element("img")?;
    mark.set_attribute("src", "favicon.svg")?;
    mark.set_attribute("alt", "")?;
    let words = element(document, "div", "");
    let version = data
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or_default();
    words.append_child(&text(document, "b", "", &format!("Freehand {version}")))?;
    words.append_child(&text(
        document,
        "span",
        "",
        "One loop, one bash tool, and a transcript the model edits itself.",
    ))?;
    hero.append_child(&mark)?;
    hero.append_child(&words)?;
    pane.append_child(&hero)?;
    pane.append_child(&text(document, "h3", "", "Where things are"))?;
    for (label, path) in [
        (
            "Settings",
            data.pointer("/paths/config")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ),
        (
            "Conversations",
            data.pointer("/paths/sessions")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ),
    ] {
        let copy = button(document, "btn", "Copy path");
        copy.set_attribute("data-settings-copy", path)?;
        let row = card(document, label, path, &[copy]);
        if let Some(target) = row.query_selector(".what span")? {
            target.class_list().add_1("mono")?;
        }
        pane.append_child(&row)?;
    }
    pane.append_child(&text(
        document,
        "p",
        "lede",
        "The terminal has the same conversations: freehand -c continues the latest one here, freehand --resume \
picks one.",
    ))?;
    Ok(())
}

async fn load(view: Rc<RefCell<SettingsView>>) -> Result<(), JsValue> {
    let (url, pane) = {
        let mut v = view.borrow_mut();
        v.load_error = None;
        (v.settings_url.clone(), v.pane.clone())
    };
    redraw(&view);
    pane.set_attribute("aria-busy", "true")?;
    let result = crate::app_shell_wasm::request_json(&url, None).await;
    if !alive(&view) {
        pane.remove_attribute("aria-busy")?;
        return Ok(());
    }
    match result {
        Ok(value) => {
            let data = js_to_json(&value)?;
            view.borrow_mut().data = Some(data);
        }
        Err(error) => {
            view.borrow_mut().load_error = Some(error_message(&error));
        }
    }
    redraw(&view);
    pane.remove_attribute("aria-busy")?;
    Ok(())
}

async fn reload_data(view: &Rc<RefCell<SettingsView>>) -> Result<(), JsValue> {
    let url = view.borrow().settings_url.clone();
    let value = crate::app_shell_wasm::request_json(&url, None).await?;
    if !alive(view) {
        return Ok(());
    }
    let data = js_to_json(&value)?;
    view.borrow_mut().data = Some(data);
    redraw(view);
    Ok(())
}

async fn post(view: &Rc<RefCell<SettingsView>>, path: &str, body: Value) -> Result<bool, JsValue> {
    let (location, settings_url) = {
        let v = view.borrow();
        (v.location.clone(), v.settings_url.clone())
    };
    let mut map = match body {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    if let Some(location) = location.as_object() {
        for (key, value) in location {
            map.insert(key.clone(), value.clone());
        }
    }
    let encoded =
        serde_json::to_string(&Value::Object(map)).map_err(|error| js(&error.to_string()))?;
    let result =
        crate::app_shell_wasm::request_json(path, Some(&JsValue::from_str(&encoded))).await;
    let value = match result {
        Ok(value) => js_to_json(&value)?,
        Err(error) => {
            view.borrow().host.toast(&error_message(&error));
            return Ok(false);
        }
    };
    let full = if path == "/api/mcp" && value.get("values").is_none() {
        match crate::app_shell_wasm::request_json(&settings_url, None).await {
            Ok(next) => js_to_json(&next).unwrap_or_else(|_| value.clone()),
            Err(_) => value.clone(),
        }
    } else {
        value
    };
    if let Some(notify) = full.pointer("/values/notify") {
        view.borrow().host.set_notify(notify);
    }
    view.borrow_mut().data = Some(full.clone());
    if alive(view) {
        redraw(view);
    }
    view.borrow().host.saved(&full);
    Ok(true)
}

async fn communication_toggle(
    view: Rc<RefCell<SettingsView>>,
    key: String,
    on: bool,
    current: bool,
) {
    let Some(section) = policy::communication(&key) else {
        return;
    };
    let control_class = if key == "progress_updates" {
        ".progress-setting .switch"
    } else {
        ".suggestion-setting .switch"
    };
    if let Ok(Some(control)) = view.borrow().pane.query_selector(control_class)
        && let Ok(control) = control.dyn_into::<HtmlButtonElement>()
    {
        control
            .set_attribute("aria-checked", if on { "true" } else { "false" })
            .ok();
        control.set_disabled(true);
    }
    let result: Result<(), JsValue> = async {
        if !on && !section.warning.is_empty() {
            let confirmed =
                confirm_dialog(section.question, section.warning, section.enable, false).await?;
            if !confirmed {
                return Ok(());
            }
        }
        if !alive(&view) {
            return Ok(());
        }
        let enabled = !on;
        if current {
            let (session, host) = {
                let v = view.borrow();
                (v.progress_session.clone(), v.host.clone())
            };
            let Some(session) = session else {
                return Ok(());
            };
            let live = host.snapshot().unwrap_or(Value::Null);
            if live.get("session").and_then(Value::as_str) != Some(session.as_str()) {
                return Ok(());
            }
            let response = crate::app_shell_wasm::request_json(
                &format!("/api/sessions/{session}/config"),
                Some(&JsValue::from_str(
                    &serde_json::to_string(&json!({"key": key, "value": enabled}))
                        .map_err(|error| js(&error.to_string()))?,
                )),
            )
            .await?;
            let response = js_to_json(&response)?;
            let live = host.snapshot().unwrap_or(Value::Null);
            if live.get("session").and_then(Value::as_str) == Some(session.as_str())
                && let Some(state) = response.get("state")
            {
                host.set_state(state)?;
            }
            if let Some(values) = view
                .borrow_mut()
                .data
                .as_mut()
                .and_then(|data| data.get_mut("values"))
                .and_then(Value::as_object_mut)
            {
                values.insert(key.clone(), Value::Bool(enabled));
            }
            let busy = response
                .pointer("/state/busy")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            view.borrow().host.toast(if busy {
                "Applies after the current turn"
            } else {
                section.saved
            });
            redraw(&view);
        } else {
            post(
                &view,
                "/api/settings",
                json!({"key": key, "value": enabled}),
            )
            .await?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        view.borrow().host.toast(&error_message(&error));
    }
    if let Ok(Some(control)) = view.borrow().pane.query_selector(control_class)
        && let Ok(control) = control.dyn_into::<HtmlButtonElement>()
    {
        control.set_disabled(false);
        if alive(&view) {
            control.focus().ok();
        }
    }
}

async fn notify_toggle(view: Rc<RefCell<SettingsView>>, on: bool) {
    let enabled = !on;
    if let Ok(Some(control)) = view
        .borrow()
        .pane
        .query_selector("[data-settings-toggle=\"notify\"]")
    {
        control
            .set_attribute("aria-checked", if enabled { "true" } else { "false" })
            .ok();
    }
    view.borrow_mut().notify_note = String::new();
    let web = !desktop_notifies();
    if enabled && !web {
        spawn_set(&view, "notify", Value::String("system".to_owned()));
        return;
    }
    if enabled {
        if notification_permission().is_none() {
            view.borrow_mut().notify_note = "This browser cannot show notifications.".to_owned();
            redraw(&view);
            return;
        }
        if notification_permission().as_deref() == Some("default") {
            let answer = request_notification_permission().await;
            if answer.as_deref() == Some("denied") {
                view.borrow_mut().notify_note = NOTIFY_BLOCKED.to_owned();
                redraw(&view);
                return;
            }
        }
        spawn_set(&view, "notify", Value::String("system".to_owned()));
        return;
    }
    let system = view
        .borrow()
        .data
        .as_ref()
        .and_then(|data| data.pointer("/values/notify"))
        .and_then(Value::as_str)
        == Some("system");
    if system {
        spawn_set(&view, "notify", Value::Null);
    } else {
        redraw(&view);
    }
}

fn spawn_set(view: &Rc<RefCell<SettingsView>>, key: &str, value: Value) {
    let view = view.clone();
    let key = key.to_owned();
    spawn_local(async move {
        let _ = post(&view, "/api/settings", json!({"key": key, "value": value})).await;
    });
}

async fn request_notification_permission() -> Option<String> {
    let notification = Reflect::get(&window(), &JsValue::from_str("Notification")).ok()?;
    let function = Reflect::get(&notification, &JsValue::from_str("requestPermission"))
        .ok()?
        .dyn_into::<Function>()
        .ok()?;
    let promise = function
        .call0(&notification)
        .ok()?
        .dyn_into::<Promise>()
        .ok()?;
    JsFuture::from(promise).await.ok()?.as_string()
}

async fn restart(view: Rc<RefCell<SettingsView>>) {
    let confirmed = confirm_dialog(RESTART_QUESTION, RESTART_DETAIL, "Restart", false)
        .await
        .unwrap_or(false);
    if !confirmed {
        return;
    }
    let host = view.borrow().host.clone();
    let desktop = desktop_value();
    let Some(restart) = Reflect::get(&desktop, &JsValue::from_str("restartService"))
        .ok()
        .and_then(|restart| restart.dyn_into::<Function>().ok())
    else {
        return;
    };
    let restart_button = view
        .borrow()
        .pane
        .query_selector("[data-settings-action=\"restart\"]")
        .ok()
        .flatten()
        .and_then(|restart| restart.dyn_into::<HtmlButtonElement>().ok());
    if let Some(button) = &restart_button {
        button.set_disabled(true);
    }
    host.keep_drafts();
    let result: Result<(), JsValue> = async {
        if let Ok(storage) = Reflect::get(&window(), &JsValue::from_str("freehandStorage"))
            && let Ok(flush) = Reflect::get(&storage, &JsValue::from_str("flush"))
            && let Ok(flush) = flush.dyn_into::<Function>()
            && let Ok(promise) = flush.call0(&storage)
            && let Ok(promise) = promise.dyn_into::<Promise>()
        {
            JsFuture::from(promise).await?;
        }
        if let Ok(promise) = restart.call0(&desktop)
            && let Ok(promise) = promise.dyn_into::<Promise>()
        {
            JsFuture::from(promise).await?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        host.toast(&error_message(&error));
    }
    if let Some(button) = restart_button {
        button.set_disabled(false);
    }
}

async fn mcp_check(tools: Element, name: String) {
    tools.set_text_content(Some("Asking…"));
    let encoded = js_sys::encode_uri_component(&name)
        .as_string()
        .unwrap_or(name);
    match crate::app_shell_wasm::request_json(&format!("/api/mcp/{encoded}/tools"), None).await {
        Ok(value) => {
            let Ok(found) = js_to_json(&value) else {
                return;
            };
            let lines: Vec<String> = found
                .get("tools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|tool| {
                    let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
                    let description = tool
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .lines()
                        .next()
                        .unwrap_or("");
                    format!("{name}: {description}")
                })
                .collect();
            let said = if lines.is_empty() {
                "It answers, and offers no tools.".to_owned()
            } else {
                lines.join("\n")
            };
            tools.set_text_content(Some(&said));
        }
        Err(error) => tools.set_text_content(Some(&error_message(&error))),
    }
}

async fn mcp_submit(view: Rc<RefCell<SettingsView>>) {
    let name = view.borrow().mcp_name.trim().to_owned();
    let taken = view
        .borrow()
        .data
        .as_ref()
        .and_then(|data| data.get("mcp"))
        .and_then(Value::as_array)
        .is_some_and(|servers| {
            servers
                .iter()
                .any(|server| server.get("name").and_then(Value::as_str) == Some(name.as_str()))
        });
    if taken {
        view.borrow_mut().confirming = Some("mcp-replace".to_owned());
        redraw(&view);
        return;
    }
    mcp_add(view).await;
}

async fn mcp_add(view: Rc<RefCell<SettingsView>>) {
    let (named, target, pairs) = {
        let v = view.borrow();
        (
            v.mcp_name.trim().to_owned(),
            v.mcp_target.trim().to_owned(),
            v.mcp_pairs.clone(),
        )
    };
    let body = policy::mcp_request_body(&named, &target, &pairs);
    match post(&view, "/api/mcp", body).await {
        Ok(true) => {
            {
                let mut v = view.borrow_mut();
                v.mcp_name.clear();
                v.mcp_target.clear();
                v.mcp_pairs.clear();
            }
            redraw(&view);
            view.borrow().host.toast(&format!("{named} added"));
        }
        Ok(false) => {}
        Err(error) => view.borrow().host.toast(&error_message(&error)),
    }
}

async fn mcp_remove(view: Rc<RefCell<SettingsView>>, name: String) {
    let result = post(&view, "/api/mcp", json!({"name": name, "remove": true})).await;
    if let Ok(true) = result {
        view.borrow().host.toast(&format!("{name} removed"));
    }
}

async fn confirm_dialog(
    title: &str,
    detail: &str,
    action: &str,
    danger: bool,
) -> Result<bool, JsValue> {
    let options = Object::new();
    Reflect::set(
        &options,
        &JsValue::from_str("danger"),
        &JsValue::from_bool(danger),
    )?;
    let promise =
        crate::app_dialogs_wasm::app_confirm_dialog(title, detail, action, options.into())?;
    let answer = JsFuture::from(promise).await?;
    Ok(answer.as_bool().unwrap_or(false))
}

#[wasm_bindgen]
pub async fn settings_open(
    tab: Option<String>,
    adding: Option<String>,
    host: JsValue,
) -> Result<(), JsValue> {
    let host = Host(host);
    let snapshot = host.snapshot()?;
    let ready = snapshot
        .get("ready")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (tab, adding) = policy::settings_page(tab.as_deref(), adding.as_deref(), ready);
    workbench_reset_models(adding.as_deref());
    let document = document();
    let dialog = document
        .get_element_by_id("dialog")
        .ok_or_else(|| js("the page has no dialog"))?
        .dyn_into::<HtmlDialogElement>()?;
    let close = button(&document, "icon settings-close", "");
    close.set_attribute("aria-label", "Close settings")?;
    close.set_attribute("title", "Close (Esc)")?;
    close.set_attribute("data-settings-action", "close")?;
    if let Some(mark) = icon("close") {
        close.append_child(&mark)?;
    }
    let select = document.create_element("select")?;
    select.set_attribute("class", "settings-select")?;
    select.set_attribute("aria-label", "Settings section")?;
    select.set_attribute("data-settings-tab-select", "")?;
    let shell = element(&document, "div", "tabs");
    let nav = element(&document, "nav", "");
    nav.set_attribute("aria-label", "Settings sections")?;
    nav.append_child(&text(&document, "div", "settings-caption", "Settings"))?;
    for section in policy::SETTINGS_SECTIONS.iter() {
        if let Some(group) = section.group {
            nav.append_child(&text(&document, "h3", "settings-group", group))?;
        }
        let item = button(&document, "", section.label);
        item.set_attribute("data-settings-tab", section.key)?;
        nav.append_child(&item)?;
        let option = element(&document, "option", "");
        option.set_attribute("value", section.key)?;
        option.set_text_content(Some(section.label));
        select.append_child(&option)?;
    }
    let page = element(&document, "div", "settings-page");
    let head = element(&document, "header", "page-head");
    let pane = element(&document, "div", "pane");
    page.append_child(&head)?;
    page.append_child(&pane)?;
    shell.append_child(&nav)?;
    shell.append_child(&page)?;
    let select_element = select.clone();
    let select = select.dyn_into::<HtmlSelectElement>()?;
    let settings_url = snapshot
        .get("settings_url")
        .and_then(Value::as_str)
        .unwrap_or("/api/settings")
        .to_owned();
    let location = snapshot.get("location").cloned().unwrap_or(Value::Null);
    let session = snapshot.get("session").cloned().unwrap_or(Value::Null);
    let has_session = session.as_str().is_some();
    let scopes = policy::scope_for(has_session).to_owned();
    let view = Rc::new(RefCell::new(SettingsView {
        document: document.clone(),
        dialog: dialog.clone(),
        host: host.clone(),
        pane,
        head,
        select,
        nav,
        page,
        settings_url,
        location,
        progress_session: session.as_str().map(str::to_owned),
        tab,
        data: None,
        load_error: None,
        confirming: None,
        notify_note: String::new(),
        mcp_name: String::new(),
        mcp_target: String::new(),
        mcp_pairs: String::new(),
        progress_scope: scopes.clone(),
        next_scope: scopes,
        model_connection: None,
        model_callbacks: Vec::new(),
        saved_callbacks: Vec::new(),
        done: None,
        closed: false,
    }));
    let built = view.clone();
    let mut build = move |element: &HtmlDialogElement,
                          done: &Function,
                          listeners: &mut Vec<Listener>|
          -> Result<(), JsValue> {
        built.borrow_mut().done = Some(done.clone());
        element.append_child(&select_element)?;
        element.append_child(&shell)?;
        element.append_child(&close)?;
        attach_content(&built, listeners)?;
        draw(&built)
    };
    let promise = open_rust_dialog(&mut build, "wide settings")?;
    {
        let loading = view.clone();
        spawn_local(async move {
            if let Err(error) = load(loading).await {
                web_sys::console::error_1(&error);
            }
        });
    }
    let _ = JsFuture::from(promise).await?;
    let notify = {
        let mut v = view.borrow_mut();
        v.closed = true;
        v.model_callbacks.clear();
        v.saved_callbacks.clear();
        v.done = None;
        v.data
            .as_ref()
            .and_then(|data| data.pointer("/values/notify"))
            .cloned()
    };
    if let Some(notify) = notify {
        view.borrow().host.set_notify(&notify);
    }
    Ok(())
}
