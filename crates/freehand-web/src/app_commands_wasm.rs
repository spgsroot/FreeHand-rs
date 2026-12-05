//! The page's quick switcher, conversation find, and the general key and menu routing.
//!
//! `PageCommands` is the Wasm seam that draws the palette, walks the transcript for find, and
//! routes the page's shortcuts. Decisions (what the palette offers, what a key does) live in
//! [`crate::app_ui`]; the page keeps only a small host object for the services it still owns.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use js_sys::{Array, Function, JSON, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::{
    Document, Element, Event, EventTarget, HtmlDialogElement, HtmlElement, HtmlInputElement,
    KeyboardEvent, Node, Text, Window,
};

use crate::app_dialogs_wasm::{app_close_menus, app_leave_menu, app_open_dialog};
use crate::app_shell_wasm::{app_icon, app_request};
use crate::app_ui::{self, FindShortcut, Shortcut};

fn document() -> Result<Document, JsValue> {
    web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| JsValue::from_str("the page has no document"))
}

fn window() -> Result<Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
}

fn prop(object: &JsValue, name: &str) -> Result<JsValue, JsValue> {
    Reflect::get(object, &JsValue::from_str(name))
}

fn set(object: &JsValue, name: &str, value: &JsValue) -> Result<(), JsValue> {
    Reflect::set(object, &JsValue::from_str(name), value)?;
    Ok(())
}

fn call(target: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let function = Reflect::get(target, &JsValue::from_str(name))?
        .dyn_into::<Function>()
        .map_err(|_| JsValue::from_str(&format!("{name} is not a function")))?;
    let list = Array::new();
    for arg in args {
        list.push(arg);
    }
    function.apply(target, &list)
}

fn by_id(document: &Document, id: &str) -> Result<Element, JsValue> {
    document
        .get_element_by_id(id)
        .ok_or_else(|| JsValue::from_str(&format!("missing #{id}")))
}

fn json_value(value: &JsValue) -> Option<serde_json::Value> {
    let text = JSON::stringify(value).ok()?.as_string()?;
    serde_json::from_str(&text).ok()
}

fn json_array(value: &JsValue) -> Vec<serde_json::Value> {
    json_value(value)
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
}

fn error_text(error: &JsValue) -> String {
    prop(error, "message")
        .ok()
        .and_then(|message| message.as_string())
        .unwrap_or_else(|| error.as_string().unwrap_or_default())
}

fn modifier() -> Result<&'static str, JsValue> {
    let platform = window()?.navigator().platform().unwrap_or_default();
    Ok(
        if ["Mac", "iPhone", "iPad"]
            .iter()
            .any(|name| platform.contains(name))
        {
            "⌘"
        } else {
            "Ctrl+"
        },
    )
}

fn node(tag: &str, class: &str, text: Option<&str>) -> Result<Element, JsValue> {
    let element = document()?.create_element(tag)?;
    if !class.is_empty() {
        element.set_class_name(class);
    }
    if let Some(text) = text {
        element.set_text_content(Some(text));
    }
    Ok(element)
}

fn dialog() -> Result<HtmlDialogElement, JsValue> {
    by_id(&document()?, "dialog")?
        .dyn_into::<HtmlDialogElement>()
        .map_err(|_| JsValue::from_str("#dialog is not a dialog"))
}

fn dialog_open() -> bool {
    dialog().is_ok_and(|dialog| dialog.open())
}

fn composing(event: &KeyboardEvent) -> bool {
    event.is_composing() || event.key_code() == 229
}

fn update_attr(element: &Element, name: &str, current: bool) {
    let _ = element.set_attribute(name, if current { "true" } else { "false" });
}

/// One DOM listener kept beside its target so dropping the adapter removes it.
struct Listener {
    target: EventTarget,
    event: &'static str,
    capture: bool,
    callback: Closure<dyn FnMut(Event)>,
}

impl Listener {
    fn add(
        target: &EventTarget,
        event: &'static str,
        capture: bool,
        callback: impl FnMut(Event) + 'static,
        listeners: &mut Vec<Listener>,
    ) -> Result<(), JsValue> {
        let callback = Closure::<dyn FnMut(Event)>::new(callback);
        target.add_event_listener_with_callback_and_bool(
            event,
            callback.as_ref().unchecked_ref(),
            capture,
        )?;
        listeners.push(Listener {
            target: target.clone(),
            event,
            capture,
            callback,
        });
        Ok(())
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.target.remove_event_listener_with_callback_and_bool(
            self.event,
            self.callback.as_ref().unchecked_ref(),
            self.capture,
        );
    }
}

/// The page's `commandsHost`: the state and callbacks the palette, find and shortcuts still use.
#[derive(Clone)]
struct Host(JsValue);

impl Host {
    fn call(&self, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
        call(&self.0, name, args)
    }

    fn quietly(&self, name: &str, args: &[JsValue]) {
        let _ = self.call(name, args);
    }

    fn view(&self) -> Result<JsValue, JsValue> {
        prop(&self.0, "view")
    }

    fn view_prop(&self, name: &str) -> Result<JsValue, JsValue> {
        prop(&self.view()?, name)
    }

    fn search_url(&self, query: &str) -> String {
        self.call("searchUrl", &[JsValue::from_str(query)])
            .ok()
            .and_then(|url| url.as_string())
            .unwrap_or_default()
    }

    fn bool(&self, name: &str) -> bool {
        self.call(name, &[]).is_ok_and(|value| value.is_truthy())
    }
}

#[derive(Clone)]
enum Action {
    Session(String),
    Project(String),
    Filter,
    Archived,
    New,
    Workbench(usize),
    Command(String),
}

#[derive(Clone)]
struct Choice {
    action: Action,
}

struct Palette {
    dialog: HtmlDialogElement,
    search: HtmlInputElement,
    results: Element,
    status: Element,
    done: Function,
    host: Host,
    overview: Option<serde_json::Value>,
    workbench_js: JsValue,
    workbench: Vec<serde_json::Value>,
    commands: Vec<serde_json::Value>,
    mod_key: String,
    choices: Vec<Choice>,
    at: i32,
    generation: u64,
    timer: Option<i32>,
    pressing: bool,
    redraw: bool,
    pending_found: Option<serde_json::Value>,
    _listeners: Vec<Listener>,
}

fn option_index(target: &EventTarget, results: &Element) -> Option<usize> {
    let element = target.dyn_ref::<Element>()?;
    let option = element.closest("[role=\"option\"]").ok().flatten()?;
    if !results.contains(Some(option.unchecked_ref::<Node>())) {
        return None;
    }
    option
        .id()
        .strip_prefix("palette-option-")?
        .parse::<usize>()
        .ok()
}

fn schedule_focus(palette: &Rc<RefCell<Palette>>) {
    let weak = Rc::downgrade(palette);
    let focus = Closure::<dyn FnMut()>::once_into_js(move || {
        if let Some(palette) = weak.upgrade() {
            let _ = palette.borrow().search.focus();
        }
    });
    let _ = window().and_then(|window| {
        window.set_timeout_with_callback_and_timeout_and_arguments_0(
            focus.unchecked_ref::<Function>(),
            0,
        )
    });
}

fn search_later(palette: &Rc<RefCell<Palette>>, generation: u64, url: String) {
    let weak = Rc::downgrade(palette);
    let later = Closure::<dyn FnMut()>::once_into_js(move || {
        let url = url.clone();
        let weak = weak.clone();
        spawn_local(async move {
            match app_request(url, JsValue::UNDEFINED).await {
                Ok(found) => {
                    let Some(palette) = weak.upgrade() else {
                        return;
                    };
                    let found = json_value(&found);
                    let mut state = palette.borrow_mut();
                    if state.generation == generation
                        && state.dialog.open()
                        && state.search.is_connected()
                        && let Some(found) = found
                        && let Err(error) = state.draw(Some(found))
                    {
                        web_sys::console::error_1(&error);
                    }
                }
                Err(error) => {
                    let Some(palette) = weak.upgrade() else {
                        return;
                    };
                    let state = palette.borrow_mut();
                    if state.generation == generation && state.search.is_connected() {
                        state.status.set_text_content(Some(&error_text(&error)));
                    }
                }
            }
        });
    });
    let result = window().and_then(|window| {
        window.set_timeout_with_callback_and_timeout_and_arguments_0(
            later.unchecked_ref::<Function>(),
            160,
        )
    });
    let handle = result.unwrap_or(0);
    palette.borrow_mut().timer = Some(handle);
}

impl Palette {
    fn mark(&self) -> Result<(), JsValue> {
        let rows = self.results.query_selector_all("[role=\"option\"]")?;
        for index in 0..rows.length() {
            let Some(row) = rows.item(index) else {
                continue;
            };
            let Some(row) = row.dyn_ref::<Element>() else {
                continue;
            };
            let current = index as i32 == self.at;
            let _ = row.class_list().toggle_with_force("on", current);
            update_attr(row, "aria-selected", current);
            if current {
                self.search
                    .set_attribute("aria-activedescendant", &row.id())?;
                if let Ok(scroll) = Reflect::get(row, &JsValue::from_str("scrollIntoView"))
                    .and_then(|scroll| scroll.dyn_into::<Function>())
                {
                    let options = js_sys::Object::new();
                    set(&options, "block", &JsValue::from_str("nearest"))?;
                    let _ = scroll.call1(row, &options);
                }
            }
        }
        if self.choices.is_empty() {
            self.search.remove_attribute("aria-activedescendant")?;
        }
        Ok(())
    }

    fn draw(&mut self, found: Option<serde_json::Value>) -> Result<(), JsValue> {
        if self.pressing {
            self.redraw = true;
            self.pending_found = found;
            return Ok(());
        }
        let plan = app_ui::palette_plan(
            self.overview.as_ref(),
            found.as_ref(),
            &self.search.value(),
            &self.workbench,
            &serde_json::Value::Array(self.commands.clone()),
            &self.mod_key,
        );
        self.choices.clear();
        self.results.replace_children_with_node_0();
        if let Some(groups) = plan.get("groups").and_then(|groups| groups.as_array()) {
            for group in groups {
                let title = group
                    .get("title")
                    .and_then(|title| title.as_str())
                    .unwrap_or("");
                let heading = node("h3", "model-heading", Some(title))?;
                self.results.append_child(&heading)?;
                let Some(items) = group.get("items").and_then(|items| items.as_array()) else {
                    continue;
                };
                for item in items {
                    let index = self.choices.len();
                    let label = item
                        .get("label")
                        .and_then(|text| text.as_str())
                        .unwrap_or("");
                    let detail = item
                        .get("detail")
                        .and_then(|text| text.as_str())
                        .unwrap_or("");
                    let hint = item
                        .get("hint")
                        .and_then(|text| text.as_str())
                        .unwrap_or("");
                    let kind = item
                        .get("kind")
                        .and_then(|text| text.as_str())
                        .unwrap_or("");
                    let value = item.get("value").cloned().unwrap_or_default();
                    let action = match kind {
                        "session" => Action::Session(string_value(&value)),
                        "project" => Action::Project(string_value(&value)),
                        "filter" => Action::Filter,
                        "archived" => Action::Archived,
                        "new" => Action::New,
                        "workbench" => Action::Workbench(
                            value.as_u64().unwrap_or(0).min(usize::MAX as u64) as usize,
                        ),
                        _ => Action::Command(string_value(&value)),
                    };
                    self.choices.push(Choice { action });
                    let button = document()?.create_element("button")?;
                    button.set_class_name("palette-option");
                    button.set_attribute("type", "button")?;
                    button.set_attribute("tabindex", "-1")?;
                    button.set_attribute("id", &format!("palette-option-{index}"))?;
                    button.set_attribute("role", "option")?;
                    // a row's own shortcut is always shown; the Enter mark only on the row Enter would open
                    let name = node("span", "name", Some(label))?;
                    let small = node("small", "", Some(detail))?;
                    let key = node(
                        "kbd",
                        if hint.is_empty() { "enter" } else { "" },
                        Some(if hint.is_empty() { "↵" } else { hint }),
                    )?;
                    button.append_child(&name)?;
                    button.append_child(&small)?;
                    button.append_child(&key)?;
                    self.results.append_child(&button)?;
                }
            }
        }
        self.at = 0;
        self.status
            .set_text_content(Some(app_ui::palette_status(self.choices.is_empty())));
        self.mark()
    }

    fn key(&mut self, event: &KeyboardEvent) -> Result<(), JsValue> {
        if event.is_composing() {
            return Ok(());
        }
        match event.key().as_str() {
            "ArrowDown" | "ArrowUp" => {
                event.prevent_default();
                let step = if event.key() == "ArrowDown" {
                    1
                } else {
                    self.choices.len() as i32 - 1
                };
                self.at = (self.at + step).rem_euclid((self.choices.len() as i32).max(1));
                self.mark()
            }
            "Enter" => {
                event.prevent_default();
                if let Some(choice) = self.choices.get(self.at.max(0) as usize).cloned() {
                    let _ = self.done.call1(&JsValue::NULL, &JsValue::NULL);
                    run_action(&self.host, &self.workbench_js, &choice.action);
                }
                Ok(())
            }
            "Escape" => {
                event.prevent_default();
                let _ = self.done.call1(&JsValue::NULL, &JsValue::NULL);
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn string_value(value: &serde_json::Value) -> String {
    value.as_str().unwrap_or("").to_owned()
}

fn run_action(host: &Host, workbench: &JsValue, action: &Action) {
    match action {
        Action::Session(id) => host.quietly("openSession", &[JsValue::from_str(id)]),
        Action::Project(path) => host.quietly("openFolder", &[JsValue::from_str(path)]),
        Action::Filter => host.quietly("filterSessions", &[]),
        Action::Archived => host.quietly("showArchived", &[]),
        Action::New => host.quietly("newConversation", &[]),
        Action::Command(name) => host.quietly("runCommand", &[JsValue::from_str(name)]),
        Action::Workbench(index) => {
            if !Array::is_array(workbench) {
                return;
            }
            let array = workbench.unchecked_ref::<Array>();
            let item = array.get(*index as u32);
            if let Ok(run) = prop(&item, "run").and_then(|run| run.dyn_into::<Function>()) {
                let _ = run.call0(&item);
            }
        }
    }
}

fn release(palette: &Weak<RefCell<Palette>>) {
    let Some(state) = palette.upgrade() else {
        return;
    };
    let redraw = {
        let mut state = state.borrow_mut();
        state.pressing = false;
        state.redraw
    };
    if !redraw {
        state.borrow_mut().pending_found = None;
        return;
    }
    let weak = palette.clone();
    let release = Closure::<dyn FnMut()>::once_into_js(move || {
        let Some(state) = weak.upgrade() else {
            return;
        };
        let mut state = state.borrow_mut();
        if state.redraw && state.dialog.open() && state.search.is_connected() {
            let found = state.pending_found.take();
            if let Err(error) = state.draw(found) {
                web_sys::console::error_1(&error);
            }
        }
        state.redraw = false;
        state.pending_found = None;
    });
    let _ = window().and_then(|window| {
        window.set_timeout_with_callback_and_timeout_and_arguments_0(
            release.unchecked_ref::<Function>(),
            0,
        )
    });
}

fn palette_listeners(palette: &Rc<RefCell<Palette>>) -> Result<Vec<Listener>, JsValue> {
    let mut listeners = Vec::new();
    let weak = Rc::downgrade(palette);
    Listener::add(
        palette.borrow().search.as_ref(),
        "input",
        false,
        move |_event| {
            let Some(state) = weak.upgrade() else {
                return;
            };
            let weak = weak.clone();
            let mut state = state.borrow_mut();
            state.generation += 1;
            let generation = state.generation;
            let query = state.search.value().trim().to_owned();
            if let Some(timer) = state.timer.take() {
                let _ = window().map(|window| window.clear_timeout_with_handle(timer));
            }
            if let Err(error) = state.draw(None) {
                web_sys::console::error_1(&error);
            }
            if query.is_empty() {
                return;
            }
            state
                .status
                .set_text_content(Some("Searching conversations…"));
            let url = state.host.search_url(&query);
            drop(state);
            if let Some(palette) = weak.upgrade() {
                search_later(&palette, generation, url);
            }
        },
        &mut listeners,
    )?;

    let weak = Rc::downgrade(palette);
    Listener::add(
        palette.borrow().search.as_ref(),
        "keydown",
        false,
        move |event| {
            let Some(state) = weak.upgrade() else {
                return;
            };
            let Some(event) = event.dyn_ref::<KeyboardEvent>() else {
                return;
            };
            if let Err(error) = state.borrow_mut().key(event) {
                web_sys::console::error_1(&error);
            }
        },
        &mut listeners,
    )?;

    let weak = Rc::downgrade(palette);
    Listener::add(
        palette.borrow().results.as_ref(),
        "pointerdown",
        false,
        move |_event| {
            if let Some(state) = weak.upgrade() {
                state.borrow_mut().pressing = true;
            }
        },
        &mut listeners,
    )?;

    let weak = Rc::downgrade(palette);
    let results = palette.borrow().results.clone();
    Listener::add(
        palette.borrow().results.as_ref(),
        "click",
        false,
        move |event| {
            let Some(state) = weak.upgrade() else {
                return;
            };
            let Some(target) = event.target() else {
                return;
            };
            let Some(index) = option_index(&target, &results) else {
                return;
            };
            let choice = state.borrow().choices.get(index).cloned();
            if let Some(choice) = choice {
                let (done, host, workbench) = {
                    let state = state.borrow();
                    (
                        state.done.clone(),
                        state.host.clone(),
                        state.workbench_js.clone(),
                    )
                };
                let _ = done.call1(&JsValue::NULL, &JsValue::NULL);
                run_action(&host, &workbench, &choice.action);
            }
        },
        &mut listeners,
    )?;

    let weak = Rc::downgrade(palette);
    let results = palette.borrow().results.clone();
    Listener::add(
        palette.borrow().results.as_ref(),
        "pointermove",
        false,
        move |event| {
            let Some(state) = weak.upgrade() else {
                return;
            };
            let Some(target) = event.target() else {
                return;
            };
            let Some(index) = option_index(&target, &results) else {
                return;
            };
            let mut state = state.borrow_mut();
            state.at = index as i32;
            if let Err(error) = state.mark() {
                web_sys::console::error_1(&error);
            }
        },
        &mut listeners,
    )?;

    for event in ["pointerup", "pointercancel"] {
        let weak = Rc::downgrade(palette);
        Listener::add(
            palette.borrow().dialog.as_ref(),
            event,
            false,
            move |_event| release(&weak),
            &mut listeners,
        )?;
    }
    Ok(listeners)
}

#[derive(Default)]
struct Finder {
    ranges: Vec<JsValue>,
    at: i32,
}

/// The page's command adapter: the quick switcher, find, and the shortcuts around them.
#[wasm_bindgen]
pub struct PageCommands {
    inner: Rc<CommandsInner>,
    _listeners: Vec<Listener>,
}

type DesktopListener = Closure<dyn FnMut(JsValue, JsValue)>;

struct CommandsInner {
    log: Element,
    input: HtmlElement,
    host: Host,
    finder: RefCell<Finder>,
    palette: RefCell<Option<Rc<RefCell<Palette>>>>,
    desktop: RefCell<Option<DesktopListener>>,
}

impl CommandsInner {
    fn open_palette(self: &Rc<Self>) -> Result<(), JsValue> {
        app_close_menus();
        let overview = self
            .host
            .view_prop("overview")
            .ok()
            .and_then(|overview| json_value(&overview));
        let workbench_js = prop(&window()?.into(), "freehandWorkbench")?;
        let workbench = if workbench_js.is_truthy() {
            call(&workbench_js, "actions", &[])
                .map(|actions| json_array(&actions))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let commands = prop(&self.host.0, "commands")
            .map(|commands| json_array(&commands))
            .unwrap_or_default();
        let mod_key = modifier()?;
        let weak = Rc::downgrade(self);
        let builder = Closure::<dyn FnMut(JsValue, JsValue)>::new(
            move |box_value: JsValue, done_value: JsValue| {
                let overview = overview.clone();
                let workbench_js = workbench_js.clone();
                let workbench = workbench.clone();
                let commands = commands.clone();
                let outcome = (|| -> Result<(), JsValue> {
                    let box_: HtmlDialogElement = box_value.dyn_into()?;
                    let done: Function = done_value.dyn_into()?;
                    let search = document()?
                        .create_element("input")?
                        .dyn_into::<HtmlInputElement>()?;
                    search.set_class_name("palette-search");
                    search.set_attribute("type", "search")?;
                    search
                        .set_attribute("placeholder", "Search sessions, projects and actions…")?;
                    search.set_attribute("role", "combobox")?;
                    search.set_attribute("aria-expanded", "true")?;
                    search.set_attribute("aria-autocomplete", "list")?;
                    search.set_attribute("aria-controls", "palette-results")?;
                    search.set_attribute("aria-label", "Search sessions, projects and actions…")?;
                    search.set_attribute("autocomplete", "off")?;
                    let results = node("div", "palette-results", None)?;
                    results.set_attribute("id", "palette-results")?;
                    results.set_attribute("role", "listbox")?;
                    results.set_attribute("aria-label", "Quick switcher results")?;
                    let status = node("p", "lede", None)?;
                    status.set_attribute("role", "status")?;
                    box_.set_attribute("aria-label", "Quick switcher")?;
                    box_.append_child(&node("h2", "", Some("Go anywhere"))?.into())?;
                    box_.append_child(&search)?;
                    box_.append_child(&results)?;
                    box_.append_child(&status)?;
                    let palette = Rc::new(RefCell::new(Palette {
                        dialog: box_,
                        search,
                        results,
                        status,
                        done,
                        host: weak
                            .upgrade()
                            .ok_or_else(|| JsValue::from_str("the page left"))?
                            .host
                            .clone(),
                        overview,
                        workbench_js,
                        workbench,
                        commands,
                        mod_key: mod_key.to_owned(),
                        choices: Vec::new(),
                        at: 0,
                        generation: 0,
                        timer: None,
                        pressing: false,
                        redraw: false,
                        pending_found: None,
                        _listeners: Vec::new(),
                    }));
                    let listeners = palette_listeners(&palette)?;
                    palette.borrow_mut()._listeners = listeners;
                    if let Some(inner) = weak.upgrade() {
                        *inner.palette.borrow_mut() = Some(palette.clone());
                    }
                    palette.borrow_mut().draw(None)?;
                    schedule_focus(&palette);
                    Ok(())
                })();
                if let Err(error) = outcome {
                    web_sys::console::error_1(&error);
                }
            },
        );
        let _promise = app_open_dialog(builder.as_ref().unchecked_ref::<Function>(), "palette")?;
        drop(builder);
        Ok(())
    }

    fn open_find(&self) -> Result<(), JsValue> {
        let document = document()?;
        let findbar = by_id(&document, "findbar")?;
        set(&findbar, "hidden", &JsValue::FALSE)?;
        let field = by_id(&document, "findtext")?.dyn_into::<HtmlInputElement>()?;
        let _ = field.focus();
        field.select();
        self.find_matches()
    }

    fn close_find(&self) -> Result<(), JsValue> {
        let document = document()?;
        set(
            &by_id(&document, "findbar")?.into(),
            "hidden",
            &JsValue::TRUE,
        )?;
        self.finder.borrow_mut().ranges.clear();
        self.clear_highlights();
        let _ = self.input.focus();
        Ok(())
    }

    fn clear_highlights(&self) {
        let Ok(window) = window() else {
            return;
        };
        let Ok(css) = prop(&window, "CSS") else {
            return;
        };
        if !css.is_truthy() {
            return;
        }
        let Ok(marks) = prop(&css, "highlights") else {
            return;
        };
        let _ = call(&marks, "delete", &[JsValue::from_str("find")]);
        let _ = call(&marks, "delete", &[JsValue::from_str("find-here")]);
    }

    fn find_matches(&self) -> Result<(), JsValue> {
        let field = by_id(&document()?, "findtext")?.dyn_into::<HtmlInputElement>()?;
        let query = field.value().to_lowercase();
        let mut ranges = Vec::new();
        if !query.is_empty() {
            let mut texts = Vec::new();
            collect_text(&self.log, &mut texts);
            let width = query.encode_utf16().count() as u32;
            for text in texts {
                for start in app_ui::find_starts(&text.data(), &query) {
                    ranges.push(make_range(text.as_ref(), start, start + width)?);
                }
            }
        }
        let mut finder = self.finder.borrow_mut();
        finder.ranges = ranges;
        finder.at = if finder.ranges.is_empty() {
            -1
        } else {
            finder.at.max(0).min(finder.ranges.len() as i32 - 1)
        };
        drop(finder);
        self.show_match()
    }

    fn show_match(&self) -> Result<(), JsValue> {
        let document = document()?;
        let field = by_id(&document, "findtext")?.dyn_into::<HtmlInputElement>()?;
        let finder = self.finder.borrow();
        let here = finder
            .ranges
            .get(finder.at.max(0) as usize)
            .filter(|_| finder.at >= 0)
            .cloned();
        if let Ok(window) = window()
            && let Ok(css) = prop(&window, "CSS")
            && css.is_truthy()
            && let Ok(marks) = prop(&css, "highlights")
        {
            if let Ok(highlight) = highlight(&finder.ranges) {
                let _ = call(&marks, "set", &[JsValue::from_str("find"), highlight]);
            }
            match here.as_ref().map(Array::of1) {
                Some(one) => {
                    if let Ok(highlight) = highlight_array(&one) {
                        let _ = call(&marks, "set", &[JsValue::from_str("find-here"), highlight]);
                    }
                }
                None => {
                    let _ = call(&marks, "delete", &[JsValue::from_str("find-here")]);
                }
            }
        }
        by_id(&document, "findcount")?.set_text_content(Some(&app_ui::find_label(
            &field.value(),
            finder.at,
            finder.ranges.len(),
        )));
        let Some(here) = here else {
            return Ok(());
        };
        let start = prop(&here, "startContainer")?.dyn_into::<Node>()?;
        // A match in folded work opens its fold.
        let mut ancestor = start.parent_element();
        while let Some(element) = ancestor {
            if element.is_same_node(Some(self.log.unchecked_ref::<Node>())) {
                break;
            }
            if element.tag_name() == "DETAILS" && !prop(&element, "open")?.is_truthy() {
                set(&element, "open", &JsValue::TRUE)?;
            }
            ancestor = element.parent_element();
        }
        // Centre the text from the innermost scrollport out, so every clipping edge shows it.
        let rect = first_rect(&here)?;
        let top = number(&rect, "top");
        let height = number(&rect, "height");
        let left = number(&rect, "left");
        let width = number(&rect, "width");
        let mut scroll = start.parent_element();
        while let Some(element) = scroll {
            if let Ok(Some(style)) = window()?.get_computed_style(&element) {
                let overflow_y = style.get_property_value("overflow-y").unwrap_or_default();
                let overflow_x = style.get_property_value("overflow-x").unwrap_or_default();
                let box_ = element.get_bounding_client_rect();
                if matches!(overflow_y.as_str(), "auto" | "scroll")
                    && element.scroll_height() > element.client_height()
                {
                    let center = top + height / 2.0;
                    let offset = center
                        - box_.top()
                        - element.client_top() as f64
                        - element.client_height() as f64 / 2.0;
                    let _ = set(
                        &element,
                        "scrollTop",
                        &JsValue::from_f64(element.scroll_top() as f64 + offset),
                    );
                }
                if matches!(overflow_x.as_str(), "auto" | "scroll")
                    && element.scroll_width() > element.client_width()
                {
                    let center = left + width / 2.0;
                    let offset = center
                        - box_.left()
                        - element.client_left() as f64
                        - element.client_width() as f64 / 2.0;
                    let _ = set(
                        &element,
                        "scrollLeft",
                        &JsValue::from_f64(element.scroll_left() as f64 + offset),
                    );
                }
            }
            if element.is_same_node(Some(self.log.unchecked_ref::<Node>())) {
                break;
            }
            scroll = element.parent_element();
        }
        let view = self.host.view()?;
        set(&view, "stuck", &JsValue::FALSE)?;
        self.host.quietly("syncLatest", &[]);
        Ok(())
    }

    fn step_match(&self, by: i32) -> Result<(), JsValue> {
        let empty = self.finder.borrow().ranges.is_empty();
        if empty {
            return self.find_matches();
        }
        {
            let mut finder = self.finder.borrow_mut();
            finder.at = app_ui::find_step(finder.at, finder.ranges.len(), by);
        }
        self.show_match()
    }

    fn general_keydown(self: &Rc<Self>, event: &KeyboardEvent) -> Result<(), JsValue> {
        if event.default_prevented() {
            return Ok(());
        }
        let mod_key = event.meta_key() || event.ctrl_key();
        let active = document()?.active_element();
        let pressable = active.as_ref().is_some_and(|active| {
            let tag = active.tag_name();
            ["BUTTON", "A", "SUMMARY"].contains(&tag.as_str())
                || active.get_attribute("role").as_deref() == Some("button")
        });
        let typing = if pressable {
            event.key() != " "
        } else {
            !takes_keys(active.as_ref())
        };
        let key = event.key();
        let in_pop = active
            .as_ref()
            .and_then(|active| active.closest(".pop").ok().flatten())
            .is_some();
        if !mod_key
            && !event.alt_key()
            && !dialog_open()
            && !in_pop
            && typing
            && (key.encode_utf16().count() == 1 || event.key_code() == 229)
        {
            let _ = self.input.focus();
            return Ok(());
        }
        if composing(event) {
            return Ok(());
        }
        if key == "Escape" && !dialog_open() {
            return self.dismiss();
        }
        if dialog_open() {
            return Ok(());
        }
        match app_ui::shortcut(
            &key,
            &event.code(),
            event.meta_key(),
            event.ctrl_key(),
            event.alt_key(),
            event.shift_key(),
        ) {
            Shortcut::ClearSession => {
                event.prevent_default();
                self.host.quietly("clearSession", &[]);
            }
            Shortcut::Palette => {
                event.prevent_default();
                self.open_palette()?;
            }
            Shortcut::Settings => {
                event.prevent_default();
                self.host.quietly("openSettings", &[]);
            }
            Shortcut::Sidebar => {
                event.prevent_default();
                self.host.quietly("toggleSide", &[]);
            }
            Shortcut::Help => {
                event.prevent_default();
                self.host.quietly("help", &[]);
            }
            Shortcut::Rename => {
                if self.host.view_prop("session")?.is_truthy() {
                    let title = by_id(&document()?, "title")?;
                    if !prop(&title, "isContentEditable")?.is_truthy() {
                        event.prevent_default();
                        title.dyn_into::<HtmlElement>()?.click();
                    }
                }
            }
            Shortcut::None => {}
        }
        Ok(())
    }

    fn dismiss(&self) -> Result<(), JsValue> {
        if document()?.query_selector(".pop")?.is_some() {
            app_leave_menu();
            return Ok(());
        }
        let findbar = by_id(&document()?, "findbar")?;
        if !prop(&findbar, "hidden")?.is_truthy() {
            return self.close_find();
        }
        if self.host.bool("sidebarOver") {
            self.host.quietly("closeSidebarOverlay", &[]);
            return Ok(());
        }
        if self.host.view_prop("drawer")?.is_truthy() {
            self.host.quietly("closeDrawer", &[]);
            return Ok(());
        }
        if self.host.view_prop("shelling")?.is_truthy() {
            self.interrupt();
            return Ok(());
        }
        let busy = prop(&self.host.view_prop("state")?, "busy")?.is_truthy();
        if busy {
            self.host.quietly("stop", &[]);
        }
        Ok(())
    }

    fn interrupt(&self) {
        let session = self
            .host
            .view_prop("session")
            .ok()
            .and_then(|session| session.as_string())
            .unwrap_or_default();
        let path = format!("/api/sessions/{session}/interrupt");
        spawn_local(async move {
            let _ = app_request(path, js_sys::Object::new().into()).await;
        });
    }

    fn find_keydown(&self, event: &KeyboardEvent) -> Result<(), JsValue> {
        if event.default_prevented() || dialog_open() {
            return Ok(());
        }
        let find_open = {
            let findbar = by_id(&document()?, "findbar")?;
            !prop(&findbar, "hidden")?.is_truthy()
        };
        let desktop = prop(&window()?.into(), "freehandDesktop")?.is_truthy();
        match app_ui::find_shortcut(
            &event.key(),
            event.meta_key(),
            event.ctrl_key(),
            event.alt_key(),
            event.shift_key(),
            desktop,
            find_open,
        ) {
            FindShortcut::Open => {
                event.prevent_default();
                self.open_find()?;
            }
            FindShortcut::Step(by) => {
                event.prevent_default();
                self.step_match(by)?;
            }
            FindShortcut::None => {}
        }
        Ok(())
    }

    fn desktop_command(self: &Rc<Self>, name: &str, value: JsValue) -> Result<(), JsValue> {
        let dialog = dialog()?;
        if dialog.open() {
            if name == "settings"
                && dialog.class_list().contains("settings")
                && document()?
                    .query_selector("dialog.stacked[open]")?
                    .is_none()
            {
                let _ = dialog.focus();
            }
            return Ok(());
        }
        match name {
            "new" => self.host.quietly("clearSession", &[]),
            "settings" => self.host.quietly("openSettings", &[]),
            "find" => self.open_palette()?,
            "findtext" => self.open_find()?,
            "findnext" | "findprev" => {
                let findbar = by_id(&document()?, "findbar")?;
                if prop(&findbar, "hidden")?.is_truthy() {
                    self.open_find()?;
                } else {
                    self.step_match(if name == "findnext" { 1 } else { -1 })?;
                }
            }
            "folder" if value.is_truthy() => self.host.quietly("addProject", &[value]),
            "sidebar" => self.host.quietly("toggleSide", &[]),
            "workbench" => self.host.quietly("openWorkbench", &[value]),
            "session" => {
                let current = self.host.view_prop("session").unwrap_or(JsValue::NULL);
                if value.is_truthy() && value != current {
                    self.host.quietly("openSession", &[value]);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn takes_keys(node: Option<&Element>) -> bool {
    node.is_some_and(|node| {
        prop(node, "isContentEditable").is_ok_and(|editable| editable.is_truthy())
            || ["INPUT", "TEXTAREA", "SELECT", "BUTTON", "A", "SUMMARY"]
                .contains(&node.tag_name().as_str())
    })
}

fn collect_text(node: &Node, texts: &mut Vec<Text>) {
    let children = node.child_nodes();
    for index in 0..children.length() {
        let Some(child) = children.item(index) else {
            continue;
        };
        if child.node_type() == Node::TEXT_NODE {
            if let Ok(text) = child.dyn_into::<Text>() {
                texts.push(text);
            }
        } else {
            collect_text(&child, texts);
        }
    }
}

fn range_constructor() -> Result<Function, JsValue> {
    prop(&window()?.into(), "Range")?.dyn_into::<Function>()
}

fn make_range(node: &JsValue, start: u32, end: u32) -> Result<JsValue, JsValue> {
    let range = Reflect::construct(&range_constructor()?, &Array::new())?;
    call(
        &range,
        "setStart",
        &[node.clone(), JsValue::from_f64(start as f64)],
    )?;
    call(
        &range,
        "setEnd",
        &[node.clone(), JsValue::from_f64(end as f64)],
    )?;
    Ok(range)
}

fn highlight_array(ranges: &Array) -> Result<JsValue, JsValue> {
    let constructor = prop(&window()?.into(), "Highlight")?.dyn_into::<Function>()?;
    let args = Array::new();
    for index in 0..ranges.length() {
        args.push(&ranges.get(index));
    }
    Reflect::construct(&constructor, &args)
}

fn highlight(ranges: &[JsValue]) -> Result<JsValue, JsValue> {
    let array = Array::new();
    for range in ranges {
        array.push(range);
    }
    highlight_array(&array)
}

fn first_rect(range: &JsValue) -> Result<JsValue, JsValue> {
    let rects = call(range, "getClientRects", &[])?;
    let first = prop(&rects, "0")?;
    if first.is_truthy() {
        Ok(first)
    } else {
        call(range, "getBoundingClientRect", &[])
    }
}

fn number(object: &JsValue, name: &str) -> f64 {
    prop(object, name)
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or(0.0)
}

#[wasm_bindgen]
impl PageCommands {
    /// `bridge` is the page's `commandsHost`: its view, command table, and the services it lends.
    #[wasm_bindgen(constructor)]
    pub fn new(bridge: JsValue) -> Result<PageCommands, JsValue> {
        let document = document()?;
        let input = by_id(&document, "input")?
            .dyn_into::<HtmlElement>()
            .map_err(|_| JsValue::from_str("#input is not an element"))?;
        let inner = Rc::new(CommandsInner {
            log: by_id(&document, "log")?,
            input,
            host: Host(bridge.clone()),
            finder: RefCell::new(Finder::default()),
            palette: RefCell::new(None),
            desktop: RefCell::new(None),
        });
        let mut listeners = Vec::new();

        {
            let quick = by_id(&document, "quick")?;
            let shortcut = format!("{}K", modifier()?);
            quick.append_child(app_icon("search")?.as_ref())?;
            quick.append_child(node("span", "", Some("Search"))?.as_ref())?;
            quick.append_child(node("kbd", "", Some(&shortcut))?.as_ref())?;
            quick.set_attribute(
                "title",
                &format!("Sessions, projects and actions ({shortcut})"),
            )?;
            let weak = Rc::downgrade(&inner);
            Listener::add(
                quick.as_ref(),
                "click",
                false,
                move |_event| {
                    if let Some(inner) = weak.upgrade()
                        && let Err(error) = inner.open_palette()
                    {
                        web_sys::console::error_1(&error);
                    }
                },
                &mut listeners,
            )?;
        }
        {
            let weak = Rc::downgrade(&inner);
            Listener::add(
                by_id(&document, "findtext")?.as_ref(),
                "input",
                false,
                move |_event| {
                    if let Some(inner) = weak.upgrade() {
                        inner.finder.borrow_mut().at = 0;
                        if let Err(error) = inner.find_matches() {
                            web_sys::console::error_1(&error);
                        }
                    }
                },
                &mut listeners,
            )?;
        }
        {
            let weak = Rc::downgrade(&inner);
            Listener::add(
                by_id(&document, "findtext")?.as_ref(),
                "keydown",
                false,
                move |event| {
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    let Some(event) = event.dyn_ref::<KeyboardEvent>() else {
                        return;
                    };
                    if event.key() == "Enter" {
                        event.prevent_default();
                        if let Err(error) = inner.step_match(if event.shift_key() { -1 } else { 1 })
                        {
                            web_sys::console::error_1(&error);
                        }
                    }
                    if event.key() == "Escape" {
                        event.prevent_default();
                        event.stop_propagation();
                        if let Err(error) = inner.close_find() {
                            web_sys::console::error_1(&error);
                        }
                    }
                },
                &mut listeners,
            )?;
        }
        for (id, by) in [("findprev", -1), ("findnext", 1)] {
            let weak = Rc::downgrade(&inner);
            Listener::add(
                by_id(&document, id)?.as_ref(),
                "click",
                false,
                move |_event| {
                    if let Some(inner) = weak.upgrade()
                        && let Err(error) = inner.step_match(by)
                    {
                        web_sys::console::error_1(&error);
                    }
                },
                &mut listeners,
            )?;
        }
        {
            let weak = Rc::downgrade(&inner);
            Listener::add(
                by_id(&document, "findclose")?.as_ref(),
                "click",
                false,
                move |_event| {
                    if let Some(inner) = weak.upgrade()
                        && let Err(error) = inner.close_find()
                    {
                        web_sys::console::error_1(&error);
                    }
                },
                &mut listeners,
            )?;
        }

        {
            let weak = Rc::downgrade(&inner);
            Listener::add(
                document.as_ref(),
                "keydown",
                false,
                move |event| {
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    let Some(event) = event.dyn_ref::<KeyboardEvent>() else {
                        return;
                    };
                    if let Err(error) = inner.general_keydown(event) {
                        web_sys::console::error_1(&error);
                    }
                },
                &mut listeners,
            )?;
        }
        {
            let weak = Rc::downgrade(&inner);
            Listener::add(
                document.as_ref(),
                "keydown",
                false,
                move |event| {
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    let Some(event) = event.dyn_ref::<KeyboardEvent>() else {
                        return;
                    };
                    if let Err(error) = inner.find_keydown(event) {
                        web_sys::console::error_1(&error);
                    }
                },
                &mut listeners,
            )?;
        }

        if let Ok(desktop) = prop(&window()?.into(), "freehandDesktop")
            && desktop.is_truthy()
            && let Ok(on_command) =
                prop(&desktop, "onCommand").and_then(|on_command| on_command.dyn_into::<Function>())
        {
            let weak = Rc::downgrade(&inner);
            let listener = Closure::<dyn FnMut(JsValue, JsValue)>::new(
                move |name: JsValue, value: JsValue| {
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    let name = name.as_string().unwrap_or_default();
                    if let Err(error) = inner.desktop_command(&name, value) {
                        web_sys::console::error_1(&error);
                    }
                },
            );
            on_command.call1(&desktop, listener.as_ref().unchecked_ref())?;
            *inner.desktop.borrow_mut() = Some(listener);
        }

        Ok(PageCommands {
            inner,
            _listeners: listeners,
        })
    }

    #[wasm_bindgen(js_name = openPalette)]
    pub fn open_palette(&self) -> Result<(), JsValue> {
        self.inner.open_palette()
    }

    #[wasm_bindgen(js_name = openFind)]
    pub fn open_find(&self) -> Result<(), JsValue> {
        self.inner.open_find()
    }

    #[wasm_bindgen(js_name = closeFind)]
    pub fn close_find(&self) -> Result<(), JsValue> {
        self.inner.close_find()
    }
}
