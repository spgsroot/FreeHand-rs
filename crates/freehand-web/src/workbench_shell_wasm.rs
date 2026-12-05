//! The workbench shell: which page opens where, the shortcuts, the appearance, and the small page-level
//! effects (drafts, diagnostics, storage) the old `workbench.js` kept beside its panels.
//!
//! The page's lexical helpers (`api`, dialogs, drawer, toasts, model labels) arrive through one transport
//! object; everything the person sees and every choice about it stays here.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use js_sys::Reflect;
use serde_json::{Value, json};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, spawn_local};
use web_sys::{Document, Element, Event, KeyboardEvent};

use crate::app_dialogs_wasm::{Listener, open_rust_dialog};
use crate::navigation::{self, OpenTarget, SECTIONS};
use crate::workbench_dom::{
    self, active, call_args, call0, call1, call2, document, element, panel_empty, text, tr,
};
use crate::workbench_pages_wasm::{
    ActivityPage, CompactionPage, FilesAt, FilesPage, GitPage, HealthPage, LimitsPage, ModelsPage,
    ModelsState, ModelsView, PreviewPage, SkillsPage, TrashPage, UsagePage, WorkspacesPage,
};

#[allow(dead_code)]
enum Page {
    Usage(UsagePage),
    Workspaces(WorkspacesPage),
    Trash(TrashPage),
    Health(HealthPage),
    Activity(ActivityPage),
    Preview(PreviewPage),
    Compaction(CompactionPage),
    Limits(LimitsPage),
    Files(Box<FilesPage>),
    Git(Box<GitPage>),
    Skills(Box<SkillsPage>),
    Models(Box<ModelsPage>),
}

struct ShellInner {
    nav: navigation::Workbench,
    transport: JsValue,
    settings_host: Option<Element>,
    settings_key: String,
    drawer_page: Option<Page>,
    settings_page: Option<Page>,
    recording: bool,
    recording_shortcut: Option<(String, Element, String)>,
    drawer_clicks: Vec<Closure<dyn FnMut()>>,
    document_clicks: Vec<Closure<dyn FnMut()>>,
    document_events: Vec<Closure<dyn FnMut(Event)>>,
    document_keys: Vec<Closure<dyn FnMut(KeyboardEvent)>>,
    files_at: FilesAt,
    models: ModelsState,
}

#[wasm_bindgen]
pub struct WorkbenchShell {
    inner: Rc<RefCell<ShellInner>>,
}

fn chinese() -> bool {
    document()
        .map(|document| {
            document
                .document_element()
                .map(|root| root.get_attribute("lang"))
                .is_some()
        })
        .unwrap_or(false)
        && document()
            .ok()
            .and_then(|document| document.document_element())
            .and_then(|root| root.get_attribute("lang"))
            .map(|lang| lang.starts_with("zh"))
            .unwrap_or(false)
}

fn call_string(transport: &JsValue, name: &str) -> String {
    call0(transport, name)
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default()
}

fn recall(transport: &JsValue, key: &str) -> Value {
    call1(transport, "recall", &JsValue::from_str(key))
        .ok()
        .and_then(|value| {
            if value.is_null() || value.is_undefined() {
                None
            } else {
                js_sys::JSON::stringify(&value)
                    .ok()
                    .and_then(|text| text.as_string())
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            }
        })
        .unwrap_or(Value::Null)
}

fn bindings(transport: &JsValue) -> BTreeMap<String, String> {
    let mut keys: BTreeMap<String, String> = navigation::DEFAULT_KEYS
        .iter()
        .map(|(action, key)| ((*action).to_owned(), (*key).to_owned()))
        .collect();
    if let Value::Object(saved) = recall(transport, "freehand.keybindings") {
        for (action, key) in saved {
            if let Some(key) = key.as_str() {
                keys.insert(action, key.to_owned());
            }
        }
    }
    keys
}

fn pretty_combo(combo: &str, modifier: &str) -> String {
    let mut parts: Vec<&str> = combo.split('+').collect();
    let key = parts.pop().unwrap_or("");
    if modifier != "⌘" {
        return parts
            .into_iter()
            .map(|part| if part == "Mod" { "Ctrl" } else { part })
            .chain(std::iter::once(key))
            .collect::<Vec<_>>()
            .join("+");
    }
    let mut prefix = String::new();
    for marker in ["Alt", "Shift", "Mod"] {
        if parts.contains(&marker) {
            prefix.push_str(match marker {
                "Alt" => "⌥",
                "Shift" => "⇧",
                _ => "⌘",
            });
        }
    }
    format!("{prefix}{key}")
}

fn chord_of(event: &KeyboardEvent) -> String {
    let code = event.code();
    let key = if code.len() == 4 && code.starts_with("Key") {
        code[3..].to_owned()
    } else if code.len() == 6 && code.starts_with("Digit") {
        code[5..].to_owned()
    } else {
        event.key().to_uppercase()
    };
    let mut parts = Vec::new();
    if event.ctrl_key() || event.meta_key() {
        parts.push("Mod");
    }
    if event.alt_key() {
        parts.push("Alt");
    }
    if event.shift_key() {
        parts.push("Shift");
    }
    parts.push(&key);
    parts.join("+")
}

fn section_label(key: &str, chinese: bool) -> String {
    navigation::section(key)
        .map(|section| {
            if chinese {
                section.chinese.to_owned()
            } else {
                section.label.to_owned()
            }
        })
        .unwrap_or_else(|| key.to_owned())
}

fn shortcut_title(id: &str, chinese: bool) -> String {
    let en = match id {
        "new" => "New conversation",
        "switcher" => "Go anywhere",
        "settings" => "Settings",
        "sidebar" => "Show or hide the sidebar",
        "terminal" => "Terminal",
        "panel" => "Side panel",
        "files" => "Files",
        "git" => "Git",
        "tasks" => "Activity",
        "health" => "About",
        _ => "",
    };
    let zh = match id {
        "new" => "新建会话",
        "switcher" => "快速跳转",
        "settings" => "设置",
        "sidebar" => "显示或隐藏侧边栏",
        "terminal" => "终端",
        "panel" => "侧边面板",
        "files" => "文件",
        "git" => "Git",
        "tasks" => "活动",
        "health" => "关于",
        _ => "",
    };
    if en.is_empty() {
        section_label(id, chinese)
    } else {
        tr(chinese, en, zh)
    }
}

#[wasm_bindgen]
impl WorkbenchShell {
    #[wasm_bindgen(constructor)]
    pub fn new(transport: JsValue) -> WorkbenchShell {
        let inner = Rc::new(RefCell::new(ShellInner {
            nav: navigation::Workbench::new(),
            transport: transport.clone(),
            settings_host: None,
            settings_key: String::new(),
            drawer_page: None,
            settings_page: None,
            recording: false,
            recording_shortcut: None,
            drawer_clicks: Vec::new(),
            document_clicks: Vec::new(),
            document_events: Vec::new(),
            document_keys: Vec::new(),
            files_at: Rc::new(RefCell::new(BTreeMap::new())),
            models: Rc::new(RefCell::new(ModelsView::default())),
        }));
        attach_listeners(&inner);
        apply_appearance(&inner);
        sync_keys(&inner);
        WorkbenchShell { inner }
    }

    /// Open a workbench page the way its palette action or shortcut does.
    pub fn open(&self, key: Option<String>) {
        open_key(self.inner.clone(), key);
    }

    /// Draw a Settings page into the host the page handed over.
    pub fn render(&self, key: String, host: Element, options: JsValue) -> js_sys::Promise {
        let inner = self.inner.clone();
        future_to_promise(async move {
            render_into(inner, key, host, options).await;
            Ok(JsValue::UNDEFINED)
        })
    }

    pub fn selected(&self) -> String {
        self.inner.borrow().nav.selected().to_owned()
    }

    pub fn feedback(&self, path: String, lines: String, line: String) {
        feedback(self.inner.clone(), path, lines, line);
    }

    pub fn editor(&self, path: String, line: f64) {
        editor(self.inner.clone(), path, line.max(1.0) as u32);
    }

    pub fn reset_models(&self, adding: Option<String>) {
        let view = self.inner.borrow().models.clone();
        let mut view = view.borrow_mut();
        *view = ModelsView::default();
        match adding.as_deref() {
            Some("advanced") => view.advanced = Some("active".to_owned()),
            Some(adding) => view.adding = Some(adding.to_owned()),
            None => {}
        }
    }

    pub fn set_recording(&self, on: bool) {
        let mut inner = self.inner.borrow_mut();
        inner.recording = on;
        if !on {
            inner.recording_shortcut = None;
        }
    }

    pub fn apply_appearance(&self) {
        apply_appearance(&self.inner);
    }

    pub fn sync_keys(&self) {
        sync_keys(&self.inner);
    }

    pub fn chord(&self, event: &KeyboardEvent) -> String {
        chord_of(event)
    }

    pub fn pretty(&self, combo: String) -> String {
        let modifier = call_string(&self.inner.borrow().transport, "modifier");
        pretty_combo(&combo, &modifier)
    }

    pub fn default_keys_json(&self) -> String {
        let keys: serde_json::Map<String, Value> = navigation::DEFAULT_KEYS
            .iter()
            .map(|(action, key)| ((*action).to_owned(), Value::String((*key).to_owned())))
            .collect();
        Value::Object(keys).to_string()
    }

    /// A small modal choice owned by Rust: resolve with the chosen value or null.
    pub fn choose(
        &self,
        title: String,
        detail: String,
        choices: js_sys::Array,
    ) -> Result<js_sys::Promise, JsValue> {
        open_rust_dialog(
            &mut |dialog, done, listeners| {
                let document = document()?;
                dialog.set_attribute("aria-label", &title)?;
                dialog.append_child(&text(&document, "h2", "", &title))?;
                if !detail.is_empty() {
                    dialog.append_child(&text(&document, "p", "", &detail))?;
                }
                let row = element(&document, "div", "row");
                let cancel = std::iter::once(("Cancel".to_owned(), JsValue::NULL));
                let entries = choices.iter().filter_map(|choice| {
                    let pair = choice.dyn_into::<js_sys::Array>().ok()?;
                    Some((pair.get(0).as_string()?, pair.get(1)))
                });
                for (label, value) in cancel.chain(entries) {
                    let button = workbench_dom::button(&document, &label, "btn");
                    let done = done.clone();
                    let on_click = Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                        let _ = done.call1(&JsValue::NULL, &value);
                    });
                    listeners.push(Listener::new(button.as_ref(), "click", false, on_click)?);
                    row.append_child(&button)?;
                }
                dialog.append_child(&row)?;
                Ok(())
            },
            "workbench-choose",
        )
    }

    /// Write the current draft as `freehand-draft.json`; the object URL lives five seconds.
    pub fn export_draft(&self) {
        let transport = self.inner.borrow().transport.clone();
        let _ = call0(&transport, "keepDraft");
        let window = web_sys::window().expect("a window");
        let Some(composer) = Reflect::get(&window, &JsValue::from_str("freehandComposer"))
            .ok()
            .filter(|value| !value.is_null())
        else {
            let _ = call1(
                &transport,
                "toast",
                &JsValue::from_str("The draft is not ready to export."),
            );
            return;
        };
        let draft = Reflect::get(&composer, &JsValue::from_str("draft_json"))
            .ok()
            .and_then(|value| value.dyn_into::<js_sys::Function>().ok())
            .and_then(|function| function.call0(&composer).ok())
            .and_then(|value| value.as_string())
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let Some(draft) = draft else {
            let _ = call1(
                &transport,
                "toast",
                &JsValue::from_str("The draft is not ready to export."),
            );
            return;
        };
        let pretty = serde_json::to_string_pretty(&draft).unwrap_or_else(|_| "{}".to_owned());
        let parts = js_sys::Array::new();
        parts.push(&JsValue::from_str(&pretty));
        let blob = web_sys::Blob::new_with_str_sequence(&parts.into());
        let Ok(blob) = blob else {
            let _ = call1(
                &transport,
                "toast",
                &JsValue::from_str("The draft could not be exported."),
            );
            return;
        };
        let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
            return;
        };
        let document = document().expect("a document");
        let link = element(&document, "a", "");
        let _ = link.set_attribute("href", &url);
        let _ = link.set_attribute("download", "freehand-draft.json");
        if let Some(link) = link.dyn_ref::<web_sys::HtmlElement>() {
            link.click();
        }
        link.remove();
        let _ = workbench_dom::set_timeout(5000, move || {
            let _ = web_sys::Url::revoke_object_url(&url);
        });
    }

    pub fn actions_json(&self) -> String {
        let chinese = chinese();
        let actions: Vec<Value> = SECTIONS
            .iter()
            .map(|section| {
                json!({
                    "key": section.key,
                    "label": if chinese { section.chinese } else { section.label },
                    "detail": tr(chinese,
                        if section.settings.is_some() { "Settings" } else { "Side panel" },
                        if section.settings.is_some() { "设置" } else { "侧边面板" }),
                })
            })
            .collect();
        Value::Array(actions).to_string()
    }

    pub fn nav_close(&self) -> bool {
        self.inner.borrow_mut().nav.close()
    }

    pub fn nav_selected(&self) -> String {
        self.inner.borrow().nav.selected().to_owned()
    }

    pub fn nav_open_panel(&self, key: &str, session: bool) -> Option<String> {
        self.inner
            .borrow_mut()
            .nav
            .open_panel(key, session)
            .map(str::to_owned)
    }

    pub fn nav_toggle(
        &self,
        session: bool,
        changes: bool,
        repository: bool,
        preview: bool,
        saved: Option<String>,
    ) -> Option<String> {
        self.inner
            .borrow_mut()
            .nav
            .toggle(navigation::PanelState {
                session,
                changes,
                repository,
                preview,
                saved: saved.as_deref(),
            })
            .map(str::to_owned)
    }

    pub fn nav_label(&self, key: &str, chinese: bool) -> Option<String> {
        navigation::section(key).map(|section| {
            if chinese {
                section.chinese.to_owned()
            } else {
                section.label.to_owned()
            }
        })
    }
}

fn attach_listeners(inner: &Rc<RefCell<ShellInner>>) {
    let Ok(doc) = document() else {
        return;
    };
    let window = web_sys::window().expect("the page has a window");
    {
        let weak = Rc::downgrade(inner);
        let target = doc.clone();
        let closure = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            handle_key(&inner, &target, &event);
        });
        let _ = doc.add_event_listener_with_callback("keydown", closure.as_ref().unchecked_ref());
        inner.borrow_mut().document_keys.push(closure);
    }
    {
        let weak = Rc::downgrade(inner);
        let closure = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let detail = Reflect::get(&event, &JsValue::from_str("detail"))
                .ok()
                .and_then(|value| value.as_string())
                .unwrap_or_default();
            if let Some(status) = document().ok().and_then(|document| {
                document
                    .query_selector(".draft-storage-status")
                    .ok()
                    .flatten()
            }) {
                status.set_text_content(Some(&detail));
                if detail.is_empty() {
                    let _ = status.set_attribute("hidden", "hidden");
                } else {
                    let _ = status.remove_attribute("hidden");
                }
                let _ = inner;
            }
        });
        let _ = window
            .add_event_listener_with_callback("freehand-storage", closure.as_ref().unchecked_ref());
        inner.borrow_mut().document_events.push(closure);
    }
    if let Some(dock) = doc.get_element_by_id("dock") {
        let status = element(&doc, "button", "draft-storage-status");
        let _ = status.set_attribute("role", "status");
        let error = call_string(&inner.borrow().transport, "storageError");
        status.set_text_content(Some(&error));
        if error.is_empty() {
            let _ = status.set_attribute("hidden", "hidden");
        }
        let weak = Rc::downgrade(inner);
        let status_button = status.clone();
        let closure = Closure::<dyn FnMut()>::new(move || {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let transport = inner.borrow().transport.clone();
            let button = status_button.clone();
            let _ = button.set_attribute("disabled", "");
            spawn_local(async move {
                let flushed = call0(&transport, "flushStorage").ok();
                let flushed = match flushed {
                    Some(value) => crate::workbench_dom::await_promise(value)
                        .await
                        .ok()
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false),
                    None => false,
                };
                if !flushed {
                    open_key(inner, Some("health".to_owned()));
                }
                let _ = button.remove_attribute("disabled");
            });
        });
        let _ = status.add_event_listener_with_callback("click", closure.as_ref().unchecked_ref());
        inner.borrow_mut().document_clicks.push(closure);
        let _ = dock.prepend_with_node_1(&status);
    }
    {
        let weak = Rc::downgrade(inner);
        let closure = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let Some(target) = event
                .target()
                .and_then(|target| target.dyn_into::<Element>().ok())
            else {
                return;
            };
            settings_click(&inner, &target);
        });
        let _ = doc.add_event_listener_with_callback("click", closure.as_ref().unchecked_ref());
        inner.borrow_mut().document_events.push(closure);
    }
    {
        let weak = Rc::downgrade(inner);
        let closure = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let Some(target) = event
                .target()
                .and_then(|target| target.dyn_into::<Element>().ok())
            else {
                return;
            };
            let Some(control) = target.closest("[data-appearance]").ok().flatten() else {
                return;
            };
            let key = control.get_attribute("data-appearance").unwrap_or_default();
            let value = Reflect::get(&control, &JsValue::from_str("value"))
                .ok()
                .and_then(|value| value.as_string())
                .unwrap_or_default();
            let transport = inner.borrow().transport.clone();
            let mut prefs = recall(&transport, "freehand.appearance");
            let Some(object) = prefs.as_object_mut() else {
                return;
            };
            object.insert(
                key.clone(),
                if key == "size" {
                    value
                        .parse::<f64>()
                        .map(Value::from)
                        .unwrap_or(Value::from(14))
                } else {
                    Value::String(value)
                },
            );
            let _ = call2(
                &transport,
                "keep",
                &JsValue::from_str("freehand.appearance"),
                &js_sys::JSON::parse(&prefs.to_string()).unwrap_or(JsValue::NULL),
            );
            apply_appearance(&inner);
        });
        let _ = doc.add_event_listener_with_callback("change", closure.as_ref().unchecked_ref());
        inner.borrow_mut().document_events.push(closure);
    }
    if let Some(inbox) = doc.get_element_by_id("inbox") {
        let glyph = call0(&inner.borrow().transport, "activityGlyph")
            .ok()
            .and_then(|value| value.dyn_into::<Element>().ok());
        if let Some(glyph) = glyph {
            let _ = inbox.prepend_with_node_1(&glyph);
        }
        let weak = Rc::downgrade(inner);
        let closure = Closure::<dyn FnMut()>::new(move || {
            if let Some(inner) = weak.upgrade() {
                open_key(inner, Some("tasks".to_owned()));
            }
        });
        let _ = inbox.add_event_listener_with_callback("click", closure.as_ref().unchecked_ref());
        inner.borrow_mut().document_clicks.push(closure);
    }
}

fn capture_shortcut(inner: &Rc<RefCell<ShellInner>>, event: &KeyboardEvent) -> bool {
    event.prevent_default();
    event.stop_immediate_propagation();
    if ["Meta", "Control", "Alt", "Shift"].contains(&event.key().as_str()) {
        return true;
    }
    let (id, button, before) = {
        let state = inner.borrow();
        let Some((id, button, before)) = &state.recording_shortcut else {
            return false;
        };
        (id.clone(), button.clone(), before.clone())
    };
    let chinese = chinese();
    if event.key() == "Escape" {
        button.set_text_content(Some(&before));
        let _ = button.class_list().remove_1("recording");
        let mut state = inner.borrow_mut();
        state.recording = false;
        state.recording_shortcut = None;
        return true;
    }
    let combo = chord_of(event);
    let transport = inner.borrow().transport.clone();
    let saved = recall(&transport, "freehand.keybindings");
    let mut effective: BTreeMap<String, String> = navigation::DEFAULT_KEYS
        .iter()
        .map(|(action, key)| ((*action).to_owned(), (*key).to_owned()))
        .collect();
    if let Value::Object(object) = &saved {
        for (action, key) in object {
            if let Some(key) = key.as_str() {
                effective.insert(action.clone(), key.to_owned());
            }
        }
    }
    let map: serde_json::Map<String, Value> = effective
        .iter()
        .map(|(action, key)| (action.clone(), Value::String(key.clone())))
        .collect();
    let valid = crate::workbench_settings::valid_shortcut(&id, &event.key(), &combo, &map);
    if !valid {
        let _ = call1(
            &transport,
            "toast",
            &JsValue::from_str(
                "Choose a unique modified shortcut. Editing and system shortcuts are reserved.",
            ),
        );
        button.set_text_content(Some(&before));
        let _ = button.class_list().remove_1("recording");
        let mut state = inner.borrow_mut();
        state.recording = false;
        state.recording_shortcut = None;
        return true;
    }
    let mut saved = match saved {
        Value::Object(object) => object,
        _ => serde_json::Map::new(),
    };
    saved.insert(id.clone(), Value::String(combo.clone()));
    let _ = call2(
        &transport,
        "keep",
        &JsValue::from_str("freehand.keybindings"),
        &js_sys::JSON::parse(&Value::Object(saved).to_string()).unwrap_or(JsValue::NULL),
    );
    let _ = button.set_attribute("data-combo", &combo);
    let modifier = call_string(&transport, "modifier");
    button.set_text_content(Some(&pretty_combo(&combo, &modifier)));
    let _ = button.class_list().remove_1("recording");
    {
        let mut state = inner.borrow_mut();
        state.recording = false;
        state.recording_shortcut = None;
    }
    sync_keys(inner);
    let _ = chinese;
    true
}

fn settings_click(inner: &Rc<RefCell<ShellInner>>, target: &Element) {
    let transport = inner.borrow().transport.clone();
    if let Some(control) = target.closest("[data-appearance-density]").ok().flatten() {
        let density = control
            .get_attribute("data-appearance-density")
            .unwrap_or_default();
        let mut prefs = recall(&transport, "freehand.appearance");
        if let Some(object) = prefs.as_object_mut() {
            object.insert("density".to_owned(), Value::String(density));
            let _ = call2(
                &transport,
                "keep",
                &JsValue::from_str("freehand.appearance"),
                &js_sys::JSON::parse(&prefs.to_string()).unwrap_or(JsValue::NULL),
            );
            apply_appearance(inner);
        }
        let _ = call1(&transport, "openPage", &JsValue::from_str("appearance"));
        return;
    }
    if let Some(control) = target.closest("[data-theme-choice]").ok().flatten() {
        let choice = control
            .get_attribute("data-theme-choice")
            .unwrap_or_default();
        let _ = call1(&transport, "applyTheme", &JsValue::from_str(&choice));
        let mut body = serde_json::Map::new();
        body.insert("key".to_owned(), Value::String("web_theme".to_owned()));
        body.insert("value".to_owned(), Value::String(choice));
        if let Ok(location) = call0(&transport, "settingsLocation")
            && let Some(location) = js_sys::JSON::stringify(&location)
                .ok()
                .and_then(|text| text.as_string())
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            && let Some(object) = location.as_object()
        {
            for (key, value) in object {
                body.insert(key.clone(), value.clone());
            }
        }
        let transport_next = transport.clone();
        let body = Value::Object(body);
        spawn_local(async move {
            let parsed = js_sys::JSON::parse(&body.to_string()).unwrap_or(JsValue::NULL);
            let called = call2(
                &transport_next,
                "api",
                &JsValue::from_str("/api/settings"),
                &parsed,
            );
            match called {
                Ok(called) => {
                    if let Ok(value) = workbench_dom::await_promise(called).await {
                        let _ = value;
                        let _ = call1(
                            &transport_next,
                            "openPage",
                            &JsValue::from_str("appearance"),
                        );
                    }
                }
                Err(error) => {
                    let _ = call1(
                        &transport_next,
                        "toast",
                        &JsValue::from_str(&workbench_dom::error_message(&error)),
                    );
                }
            }
        });
        return;
    }
    if target
        .closest("[data-shortcuts-reset]")
        .ok()
        .flatten()
        .is_some()
    {
        let _ = call2(
            &transport,
            "keep",
            &JsValue::from_str("freehand.keybindings"),
            &js_sys::JSON::parse("{}").unwrap_or(JsValue::NULL),
        );
        sync_keys(inner);
        let _ = call1(&transport, "openPage", &JsValue::from_str("shortcuts"));
        return;
    }
    let Some(button) = target.closest("[data-shortcut]").ok().flatten() else {
        return;
    };
    let id = button.get_attribute("data-shortcut").unwrap_or_default();
    let before = button.text_content().unwrap_or_default();
    button.set_text_content(Some("Press keys…"));
    let _ = button.class_list().add_1("recording");
    {
        let mut state = inner.borrow_mut();
        state.recording = true;
        state.recording_shortcut = Some((id, button, before));
    }
}

fn handle_key(inner: &Rc<RefCell<ShellInner>>, document: &Document, event: &KeyboardEvent) {
    let (recording, transport) = {
        let inner = inner.borrow();
        (inner.recording, inner.transport.clone())
    };
    if recording && capture_shortcut(inner, event) {
        return;
    }
    if event.is_composing() {
        return;
    }
    if document
        .query_selector("dialog[open]")
        .ok()
        .flatten()
        .is_some()
    {
        return;
    }
    let keys = bindings(&transport);
    let combo = chord_of(event);
    let found = keys
        .iter()
        .find(|(_, key)| **key == combo)
        .map(|(action, _)| action.clone());
    let target = event.target();
    let in_terminal = target
        .as_ref()
        .and_then(|target| target.dyn_ref::<Element>())
        .and_then(|target| target.closest(".termdock").ok().flatten())
        .is_some();
    if in_terminal
        && !found
            .as_ref()
            .is_some_and(|action| action == "terminal" || action == "panel")
    {
        return;
    }
    if let Some(action) = found {
        event.prevent_default();
        event.stop_immediate_propagation();
        match action.as_str() {
            "new" => {
                let _ = call0(&transport, "clearSession");
            }
            "switcher" => {
                let _ = call0(&transport, "commandPalette");
            }
            "settings" => {
                let _ = call0(&transport, "openSettings");
            }
            "sidebar" => {
                let _ = call0(&transport, "toggleSide");
            }
            "terminal" => {
                let _ = call0(&transport, "terminalToggle");
            }
            "panel" => {
                let _ = call0(&transport, "togglePanel");
            }
            page => open_key(inner.clone(), Some(page.to_owned())),
        }
    } else if navigation::DEFAULT_KEYS
        .iter()
        .any(|(_, key)| *key == combo)
    {
        event.prevent_default();
        event.stop_immediate_propagation();
    }
}

fn open_key(inner: Rc<RefCell<ShellInner>>, key: Option<String>) {
    let (target, selected, transport, chinese) = {
        let mut state = inner.borrow_mut();
        let target = state.nav.open(key.as_deref());
        (
            target,
            state.nav.selected().to_owned(),
            state.transport.clone(),
            chinese(),
        )
    };
    match target {
        OpenTarget::Ignored => {}
        OpenTarget::Terminal => {
            let _ = call0(&transport, "terminalShow");
        }
        OpenTarget::Settings(page) => {
            let same = {
                let state = inner.borrow();
                state
                    .settings_host
                    .as_ref()
                    .map(|host| {
                        host.is_connected()
                            && host
                                .closest("dialog")
                                .ok()
                                .flatten()
                                .map(|dialog| dialog.has_attribute("open"))
                                .unwrap_or(false)
                            && state.settings_key == page
                    })
                    .unwrap_or(false)
            };
            if same {
                let host = inner.borrow().settings_host.clone();
                if let Some(host) = host {
                    let page = page.to_owned();
                    spawn_local(async move {
                        render_into(inner, page, host, JsValue::NULL).await;
                    });
                }
            } else {
                let _ = call1(&transport, "openSettings", &JsValue::from_str(page));
            }
        }
        OpenTarget::Drawer => {
            let body = match document() {
                Ok(document) => {
                    let body = element(&document, "div", "workbench");
                    let _ = body.set_attribute("data-section", &selected);
                    body
                }
                Err(_) => return,
            };
            let refresh = {
                let document = document().expect("a document");
                let button = element(&document, "button", "icon refresh");
                let _ = button.set_attribute("type", "button");
                let _ = button.set_attribute("aria-label", &tr(chinese, "Refresh", "刷新"));
                let _ = button.set_attribute("title", &tr(chinese, "Refresh", "刷新"));
                if let Some(icon) = workbench_dom::icon(&transport, "refresh") {
                    let _ = button.append_child(&icon);
                }
                let weak = Rc::downgrade(&inner);
                let page = selected.clone();
                let closure = Closure::<dyn FnMut()>::new(move || {
                    if let Some(inner) = weak.upgrade() {
                        let page = page.clone();
                        spawn_local(async move {
                            open_key(inner, Some(page));
                        });
                    }
                });
                let _ = button
                    .add_event_listener_with_callback("click", closure.as_ref().unchecked_ref());
                inner.borrow_mut().drawer_clicks.clear();
                inner.borrow_mut().drawer_clicks.push(closure);
                button
            };
            let tools = js_sys::Array::new();
            tools.push(&refresh);
            let bodies = js_sys::Array::new();
            bodies.push(&body);
            let _ = call_args(
                &transport,
                "openDrawer",
                &[
                    JsValue::from_str("workbench"),
                    JsValue::from_str(&section_label(&selected, chinese)),
                    tools.into(),
                    bodies.into(),
                ],
            );
            let session = call0(&transport, "session")
                .ok()
                .and_then(|value| value.as_string());
            if ["files", "git", "preview"].contains(&selected.as_str()) && session.is_none() {
                explain_folder(inner.clone(), body, chinese);
                return;
            }
            spawn_local(async move {
                render_into(inner, selected, body, JsValue::NULL).await;
            });
        }
    }
}

fn explain_folder(inner: Rc<RefCell<ShellInner>>, body: Element, chinese: bool) {
    let Ok(document) = document() else {
        return;
    };
    let transport = inner.borrow().transport.clone();
    let start = workbench_dom::button(
        &document,
        &tr(chinese, "Start a conversation", "新建会话"),
        "btn ink",
    );
    let page = inner.clone();
    workbench_dom::once_click(&start, move || {
        let page = page.clone();
        spawn_local(async move {
            let transport = page.borrow().transport.clone();
            let made = call0(&transport, "ensureSession").ok();
            let Some(made) = made else { return };
            let Ok(made) = workbench_dom::await_promise(made).await else {
                return;
            };
            if made.as_bool().unwrap_or(false) {
                let selected = page.borrow().nav.selected().to_owned();
                open_key(page, Some(selected));
            }
        });
    });
    let empty = panel_empty(
        &transport,
        &document,
        "folder",
        &tr(chinese, "No conversation yet", "还没有会话"),
        &tr(
            chinese,
            "A conversation's files, Git and preview show here. Starting one does not call a model.",
            "会话的文件、Git 与预览会显示在这里。新建会话不会调用模型。",
        ),
        &[start],
    );
    body.replace_children_with_node_0();
    let _ = body.append_child(&empty);
}

async fn render_into(
    inner: Rc<RefCell<ShellInner>>,
    key: String,
    host: Element,
    _options: JsValue,
) {
    let (transport, chinese) = {
        let state = inner.borrow_mut();
        (state.transport.clone(), chinese())
    };
    {
        let mut state = inner.borrow_mut();
        state.settings_host = Some(host.clone());
        state.settings_key = key.clone();
    }
    let Ok(document) = document() else {
        return;
    };
    let body = element(&document, "div", "workbench");
    let _ = body.set_attribute("data-section", &key);
    host.replace_children_with_node_0();
    let _ = host.append_child(&body);
    let _ = body.append_child(&text(
        &document,
        "p",
        "lede",
        &tr(chinese, "Loading…", "加载中…"),
    ));
    let session = call0(&transport, "session")
        .ok()
        .and_then(|value| value.as_string());
    let result: Result<Option<Page>, JsValue> = async {
        match key.as_str() {
            "appearance" => {
                let prefs = appearance_prefs(&transport);
                let theme = document
                    .document_element()
                    .and_then(|root| root.get_attribute("data-theme"))
                    .filter(|theme| theme == "light" || theme == "dark")
                    .unwrap_or_else(|| "system".to_owned());
                let data = json!({
                    "prefs": prefs,
                    "theme": theme,
                    "chinese": chinese,
                });
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                crate::settings_wasm::render_settings(body.clone(), "appearance", &data.to_string());
                Ok(None)
            }
            "shortcuts" => {
                let keys = bindings(&transport);
                let modifier = call_string(&transport, "modifier");
                let rows: Vec<Value> = navigation::DEFAULT_KEYS
                    .iter()
                    .map(|(action, default)| {
                        let combo = keys.get(*action).map(String::as_str).unwrap_or(default);
                        json!({
                            "id": action,
                            "title": shortcut_title(action, chinese),
                            "combo": pretty_combo(combo, &modifier),
                            "default": default,
                        })
                    })
                    .collect();
                let data = json!({ "rows": rows, "chinese": chinese });
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                crate::settings_wasm::render_settings(body.clone(), "shortcuts", &data.to_string());
                Ok(None)
            }
            "usage" => {
                let data = get_page(&transport, "usage", session.as_deref()).await?;
                let note = if chinese {
                    "本地会话估算，并非供应商账单或剩余订阅额度。".to_owned()
                } else {
                    data.get("note")
                        .and_then(Value::as_str)
                        .unwrap_or(
                            "Local session estimates, not a provider bill or remaining subscription quota.",
                        )
                        .to_owned()
                };
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                let page = UsagePage::new(body.clone(), transport.clone(), chinese, data)?;
                let _ = body.append_child(&text(
                    &document,
                    "p",
                    "lede fine-print",
                    &note,
                ));
                let _ = body.append_child(&text(
                    &document,
                    "p",
                    "lede fine-print",
                    &tr(
                        chinese,
                        "A conversation counts in the period it was last used in, whole; this is not an \
                         invoice. Not every service reports its quota, and none is made up here.",
                        "会话按最后使用时间整体计入；这不是账单。并非所有服务都会报告额度，这里不会编造。",
                    ),
                ));
                Ok(Some(Page::Usage(page)))
            }
            "workspaces" => {
                let data = get_page(&transport, "workspaces", session.as_deref()).await?;
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                let page = WorkspacesPage::new(body.clone(), transport.clone(), chinese, data)?;
                Ok(Some(Page::Workspaces(page)))
            }
            "trash" => {
                let data = get_page(&transport, "trash", session.as_deref()).await?;
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                let page = TrashPage::new(body.clone(), transport.clone(), chinese, data)?;
                Ok(Some(Page::Trash(page)))
            }
            "health" => {
                let data = get_page(&transport, "health", session.as_deref()).await?;
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                let page = HealthPage::new(body.clone(), transport.clone(), chinese, data)?;
                Ok(Some(Page::Health(page)))
            }
            "tasks" => {
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                let page = ActivityPage::new(body.clone(), transport.clone(), chinese)?;
                Ok(Some(Page::Activity(page)))
            }
            "preview" => {
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                let page = PreviewPage::new(
                    body.clone(),
                    transport.clone(),
                    chinese,
                    session.clone(),
                )?;
                Ok(Some(Page::Preview(page)))
            }
            "compaction" => {
                let data = get_page(&transport, "advanced", None).await?;
                let state = call0(&transport, "state")
                    .ok()
                    .and_then(|value| {
                        if value.is_null() || value.is_undefined() {
                            None
                        } else {
                            js_sys::JSON::stringify(&value)
                                .ok()
                                .and_then(|text| text.as_string())
                                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                        }
                    })
                    .unwrap_or(Value::Null);
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                let page = CompactionPage::new(
                    body.clone(),
                    transport.clone(),
                    chinese,
                    session.clone(),
                    data,
                    state,
                )?;
                Ok(Some(Page::Compaction(page)))
            }
            "limits" => {
                let data = get_page(&transport, "advanced", None).await?;
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                let page = LimitsPage::new(body.clone(), transport.clone(), chinese, data)?;
                Ok(Some(Page::Limits(page)))
            }
            "files" => {
                if !active(&body) {
                    return Ok(None);
                }
                let files_at = inner.borrow().files_at.clone();
                let page = FilesPage::new(
                    body.clone(),
                    transport.clone(),
                    chinese,
                    session.clone(),
                    files_at,
                )?;
                Ok(Some(Page::Files(Box::new(page))))
            }
            "git" => {
                let data = get_page(&transport, "git", session.as_deref()).await?;
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                let page = GitPage::new(
                    body.clone(),
                    transport.clone(),
                    chinese,
                    session.clone(),
                    data,
                )?;
                Ok(Some(Page::Git(Box::new(page))))
            }
            "skills" => {
                let data = get_page(&transport, "skills", session.as_deref()).await?;
                if !active(&body) {
                    return Ok(None);
                }
                body.replace_children_with_node_0();
                let page =
                    SkillsPage::new(body.clone(), transport.clone(), chinese, data)?;
                Ok(Some(Page::Skills(Box::new(page))))
            }
            "models" => {
                if !active(&body) {
                    return Ok(None);
                }
                let models = inner.borrow().models.clone();
                let page = ModelsPage::load(
                    body.clone(),
                    transport.clone(),
                    chinese,
                    session.clone(),
                    models,
                )
                .await?;
                Ok(Some(Page::Models(Box::new(page))))
            }
            _ => Err(JsValue::from_str(&tr(
                chinese,
                "This page's Rust renderer is not wired yet.",
                "此页面的 Rust 渲染器尚未接入。",
            ))),
        }
    }
    .await;
    match result {
        Ok(Some(page)) => {
            let in_drawer = host.closest("#drawer").ok().flatten().is_some();
            let mut state = inner.borrow_mut();
            if in_drawer {
                state.drawer_page = Some(page);
            } else {
                state.settings_page = Some(page);
            }
        }
        Ok(None) => {}
        Err(error) => {
            if !active(&body) {
                return;
            }
            let message = workbench_dom::error_message(&error);
            let retry = workbench_dom::button(&document, &tr(chinese, "Try again", "重试"), "btn");
            let page = inner.clone();
            let key_next = key.clone();
            let host_next = host.clone();
            workbench_dom::once_click(&retry, move || {
                let page = page.clone();
                let key = key_next.clone();
                let host = host_next.clone();
                spawn_local(async move {
                    render_into(page, key, host, JsValue::NULL).await;
                });
            });
            body.replace_children_with_node_0();
            let _ = body.append_child(&text(&document, "p", "wb-error", &message));
            let _ = body.append_child(&retry);
        }
    }
}

async fn get_page(
    transport: &JsValue,
    name: &str,
    session: Option<&str>,
) -> Result<Value, JsValue> {
    let path = format!(
        "/api/workbench/{name}?{}",
        workbench_dom::query(&[("session", session.map(str::to_owned))])
    );
    workbench_dom::api_await(transport, &path, None).await
}

fn appearance_prefs(transport: &JsValue) -> Value {
    let mut prefs = serde_json::Map::new();
    prefs.insert("language".to_owned(), Value::String("en".to_owned()));
    prefs.insert("font".to_owned(), Value::String("system".to_owned()));
    prefs.insert("size".to_owned(), Value::from(14));
    prefs.insert(
        "density".to_owned(),
        Value::String("comfortable".to_owned()),
    );
    if let Value::Object(saved) = recall(transport, "freehand.appearance") {
        for (key, value) in saved {
            prefs.insert(key, value);
        }
    }
    Value::Object(prefs)
}

fn apply_appearance(inner: &Rc<RefCell<ShellInner>>) {
    let transport = inner.borrow().transport.clone();
    let prefs = appearance_prefs(&transport);
    let Ok(document) = document() else {
        return;
    };
    let root = document.document_element().expect("a document element");
    let language = prefs
        .get("language")
        .and_then(Value::as_str)
        .unwrap_or("en");
    let chinese = language == "zh";
    let _ = root.set_attribute("lang", if chinese { "zh-CN" } else { "en" });
    let _ = root.set_attribute(
        "data-density",
        prefs
            .get("density")
            .and_then(Value::as_str)
            .unwrap_or("comfortable"),
    );
    let _ = root.set_attribute(
        "data-font",
        prefs
            .get("font")
            .and_then(Value::as_str)
            .unwrap_or("system"),
    );
    let size = prefs.get("size").and_then(Value::as_f64).unwrap_or(14.0);
    if let Some(style) = root
        .dyn_ref::<web_sys::HtmlElement>()
        .map(|root| root.style())
    {
        let _ = style.set_property("--user-font-size", &format!("{size:.0}px"));
    }
    let translations = [
        ("#new span", "New conversation", "新建会话"),
        ("#settings span", "Settings", "设置"),
        ("#conversations-heading", "Conversations", "会话"),
        ("#projects-heading", "Projects", "项目"),
    ];
    for (selector, en, zh) in translations {
        if let Some(node) = document.query_selector(selector).ok().flatten() {
            node.set_text_content(Some(&tr(chinese, en, zh)));
        }
    }
    if let Some(input) = document.get_element_by_id("input") {
        let _ = input.set_attribute(
            "placeholder",
            &tr(
                chinese,
                "Ask anything, or describe a task",
                "问个问题，或描述你想完成的任务",
            ),
        );
    }
    let state_title = call0(&transport, "stateTitle")
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default();
    if state_title.is_empty()
        && let Some(title) = document.get_element_by_id("title")
    {
        let editing = Reflect::get(&title, &JsValue::from_str("isContentEditable"))
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        if !editing {
            title.set_text_content(Some(&tr(chinese, "New conversation", "新建会话")));
        }
    }
    if let Some(window) = web_sys::window()
        && let Ok(language) = Reflect::get(&window, &JsValue::from_str("freehandLanguage"))
        && let Ok(language) = language.dyn_into::<js_sys::Function>()
    {
        let _ = language.call1(
            &window,
            &JsValue::from_str(if chinese { "zh" } else { "en" }),
        );
    }
}

fn sync_keys(inner: &Rc<RefCell<ShellInner>>) {
    let transport = inner.borrow().transport.clone();
    let keys = bindings(&transport);
    let object = js_sys::Object::new();
    for (action, key) in &keys {
        let _ = Reflect::set(&object, &JsValue::from_str(action), &JsValue::from_str(key));
    }
    if let Ok(desktop) = Reflect::get(&transport, &JsValue::from_str("desktopSetShortcuts"))
        && let Ok(desktop) = desktop.dyn_into::<js_sys::Function>()
    {
        let _ = desktop.call1(&transport, &object);
    }
    if let Some(hint) = document()
        .ok()
        .and_then(|document| document.query_selector("#new kbd").ok().flatten())
    {
        let modifier = call_string(&transport, "modifier");
        if let Some(new) = keys.get("new") {
            hint.set_text_content(Some(&new.replace("Mod+", &modifier)));
        }
    }
}

fn feedback(inner: Rc<RefCell<ShellInner>>, path: String, lines: String, line: String) {
    let transport = inner.borrow().transport.clone();
    let window = web_sys::window().expect("a window");
    let selection = window
        .get_selection()
        .ok()
        .flatten()
        .and_then(|selection| selection.to_string().as_string())
        .unwrap_or_default();
    let quote = if line.is_empty() { selection } else { line };
    let quote = quote.chars().take(4000).collect::<String>();
    spawn_local(async move {
        let asked = call2(
            &transport,
            "askText",
            &JsValue::from_str("Review feedback"),
            &JsValue::from_str(
                "Describe the change you want. It will be added to your draft, not sent automatically.",
            ),
        );
        let Ok(asked) = asked else { return };
        let Ok(note) = workbench_dom::await_promise(asked).await else {
            return;
        };
        let Some(note) = note.as_string() else { return };
        if note.is_empty() {
            return;
        }
        let reference = if lines.is_empty() {
            path
        } else {
            format!("{path}:{lines}")
        };
        let quote = if quote.is_empty() {
            String::new()
        } else {
            format!("```\n{quote}\n```\n")
        };
        let text = format!("Review: {reference}\n{quote}{note}");
        let _ = call1(&transport, "putInInput", &JsValue::from_str(&text));
        let _ = call0(&transport, "keepDraft");
        let _ = call0(&transport, "saveDrafts");
        let _ = call0(&transport, "focusInput");
        let _ = call1(
            &transport,
            "toast",
            &JsValue::from_str("Feedback added to draft"),
        );
    });
}

fn editor(inner: Rc<RefCell<ShellInner>>, path: String, line: u32) {
    let transport = inner.borrow().transport.clone();
    spawn_local(async move {
        let session = call0(&transport, "session")
            .ok()
            .and_then(|value| value.as_string());
        let editor = recall(&transport, "freehand.editor")
            .as_str()
            .unwrap_or("code")
            .to_owned();
        let mut body = serde_json::Map::new();
        if let Some(session) = session {
            body.insert("session".to_owned(), Value::String(session));
        }
        body.insert("path".to_owned(), Value::String(path));
        body.insert("line".to_owned(), Value::from(line));
        body.insert("editor".to_owned(), Value::String(editor));
        let _ = workbench_dom::api_await(
            &transport,
            "/api/workbench/editor",
            Some(Value::Object(body)),
        )
        .await;
    });
}

#[cfg(all(test, target_arch = "wasm32"))]
mod browser_tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn pretty_prints_the_platform_combo_and_chords_match_the_page() {
        assert_eq!(pretty_combo("Alt+Shift+Mod+B", "⌘"), "⌥⇧⌘B");
        assert_eq!(pretty_combo("Mod+Alt+B", "Ctrl"), "Ctrl+Alt+B");
        assert_eq!(pretty_combo("Alt+1", "⌘"), "⌥1");
    }
}
