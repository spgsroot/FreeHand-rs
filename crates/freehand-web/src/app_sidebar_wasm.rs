//! The sidebar and its project area, drawn and lived by the browser module.
//!
//! The classic page still owns its conversation, composer and state header. This module owns what
//! `app.js` used to implement for the list: the overview request, session rows and their marks, the
//! folds and search, Activity counts, session menus and actions, the welcome page's project picker,
//! and project switching, adding and removing. Folding, seen times, ordering and grouping stay in
//! `sidebar_wasm`; this module passes the page's folding mirrors through it and paints its answers.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::rc::{Rc, Weak};

use js_sys::{Array, Date, Function, JSON, Object, Promise, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, future_to_promise, spawn_local};
use web_sys::{
    Document, Element, Event, FocusOptions, HtmlButtonElement, HtmlElement, HtmlInputElement,
    HtmlTextAreaElement, KeyboardEvent, ResizeObserver, ScrollBehavior, ScrollToOptions, Window,
};

use crate::app_ui;

const SHOWN: usize = 6;
const SECTIONS: [&str; 3] = ["pinned", "conversations", "projects"];

fn window() -> Result<Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
}

fn document() -> Result<Document, JsValue> {
    window()?
        .document()
        .ok_or_else(|| JsValue::from_str("the page has no document"))
}

fn field(object: &JsValue, name: &str) -> Result<JsValue, JsValue> {
    Reflect::get(object, &JsValue::from_str(name))
}

fn set_field(object: &JsValue, name: &str, value: &JsValue) -> Result<(), JsValue> {
    Reflect::set(object, &JsValue::from_str(name), value).map(|_| ())
}

fn function(bindings: &JsValue, name: &str) -> Result<Function, JsValue> {
    field(bindings, name)?
        .dyn_into::<Function>()
        .map_err(|_| JsValue::from_str(&format!("sidebar: {name} is not a function")))
}

fn string_prop(object: &JsValue, name: &str) -> Option<String> {
    field(object, name).ok().and_then(|value| value.as_string())
}

fn truthy_prop(object: &JsValue, name: &str) -> bool {
    field(object, name)
        .ok()
        .is_some_and(|value| value.is_truthy())
}

fn number_prop(object: &JsValue, name: &str) -> f64 {
    field(object, name)
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or(0.0)
}

fn error_text(error: &JsValue) -> String {
    if let Some(text) = error.as_string() {
        return text;
    }
    field(error, "message")
        .ok()
        .and_then(|message| message.as_string())
        .unwrap_or_else(|| String::from("Something went wrong."))
}

fn now_seconds() -> f64 {
    Date::now() / 1000.0
}

fn encode(text: &str) -> String {
    js_sys::encode_uri_component(text)
        .as_string()
        .unwrap_or_default()
}

fn json_string(value: &JsValue) -> Result<String, JsValue> {
    JSON::stringify(value)?
        .as_string()
        .ok_or_else(|| JsValue::from_str("sidebar: the page value cannot be written as JSON"))
}

fn array_of(value: JsValue) -> Vec<JsValue> {
    value
        .dyn_into::<Array>()
        .map(|array| array.iter().collect())
        .unwrap_or_default()
}

#[derive(Clone)]
struct Bindings {
    view: JsValue,
    api: Function,
    icon: Function,
    pop_menu: Function,
    close_menus: Function,
    toggle_menu_closed: Function,
    watch_menu: Function,
    toast: Function,
    guard: Function,
    recall: Function,
    keep: Function,
    plural: Function,
    short: Function,
    when: Function,
    copy: Function,
    choose: Function,
    ask_text: Function,
    confirm_dialog: Function,
    sidebar: Function,
    composer: Function,
    desktop: JsValue,
    mod_key: String,
    open_session: Function,
    clear_session: Function,
    set_state: Function,
    set_input: Function,
    draw_title: Function,
    sync_composer_state: Function,
    sync_models: Function,
    prefetch_models: Function,
    apply_theme: Function,
    draw_model: Function,
    close_drawer: Function,
    ended: Function,
    with_cwd: Function,
    seen: JsValue,
}

impl Bindings {
    fn read(value: &JsValue) -> Result<Bindings, JsValue> {
        Ok(Bindings {
            view: field(value, "view")?,
            api: function(value, "api")?,
            icon: function(value, "icon")?,
            pop_menu: function(value, "popMenu")?,
            close_menus: function(value, "closeMenus")?,
            toggle_menu_closed: function(value, "toggleMenuClosed")?,
            watch_menu: function(value, "watchMenu")?,
            toast: function(value, "toast")?,
            guard: function(value, "guard")?,
            recall: function(value, "recall")?,
            keep: function(value, "keep")?,
            plural: function(value, "plural")?,
            short: function(value, "short")?,
            when: function(value, "when")?,
            copy: function(value, "copy")?,
            choose: function(value, "choose")?,
            ask_text: function(value, "askText")?,
            confirm_dialog: function(value, "confirmDialog")?,
            sidebar: function(value, "sidebar")?,
            composer: function(value, "composer")?,
            desktop: field(value, "desktop")?,
            mod_key: field(value, "modKey")?
                .as_string()
                .unwrap_or_else(|| String::from("Ctrl+")),
            open_session: function(value, "openSession")?,
            clear_session: function(value, "clearSession")?,
            set_state: function(value, "setState")?,
            set_input: function(value, "setInput")?,
            draw_title: function(value, "drawTitle")?,
            sync_composer_state: function(value, "syncComposerState")?,
            sync_models: function(value, "syncModels")?,
            prefetch_models: function(value, "prefetchModels")?,
            apply_theme: function(value, "applyTheme")?,
            draw_model: function(value, "drawModel")?,
            close_drawer: function(value, "closeDrawer")?,
            ended: function(value, "ended")?,
            with_cwd: function(value, "withCwd")?,
            seen: field(value, "seen")?,
        })
    }

    fn session(&self) -> Option<String> {
        string_prop(&self.view, "session")
    }

    fn hidden(&self) -> bool {
        self.document().is_ok_and(|document| document.hidden())
    }

    fn document(&self) -> Result<Document, JsValue> {
        document()
    }

    fn view_truthy(&self, name: &str) -> bool {
        truthy_prop(&self.view, name)
    }

    fn overview(&self) -> JsValue {
        field(&self.view, "overview").unwrap_or(JsValue::UNDEFINED)
    }
}

struct Inner {
    bindings: Bindings,
    weak: Weak<RefCell<Inner>>,
    overview_req: u64,
    folder_load: u64,
    projects_shown: usize,
    folded: BTreeSet<Option<String>>,
    unfolded: BTreeSet<Option<String>>,
    sections: BTreeSet<String>,
    find_timer: i32,
    observer: Option<(ResizeObserver, Closure<dyn FnMut()>)>,
    // Kept so the picker's listeners, which hold only a Weak reference, find their state.
    picker: Option<Rc<RefCell<Picker>>>,
}

#[derive(serde::Deserialize)]
struct Folds {
    #[serde(default)]
    folded: Vec<Option<String>>,
    #[serde(default)]
    unfolded: Vec<Option<String>>,
    #[serde(default)]
    sections: Vec<String>,
}

impl Folds {
    fn from_json(text: &str) -> Folds {
        serde_json::from_str(text).unwrap_or(Folds {
            folded: Vec::new(),
            unfolded: Vec::new(),
            sections: Vec::new(),
        })
    }
}

fn call_method(object: &JsValue, name: &str, args: &[JsValue]) -> Option<JsValue> {
    let method = field(object, name).ok()?.dyn_into::<Function>().ok()?;
    let values = Array::new();
    for value in args {
        values.push(value);
    }
    // The page's objects keep their methods on their prototype: call them with their owner as `this`.
    method.apply(object, &values).ok()
}

fn sidebar(bindings: &Bindings) -> Option<JsValue> {
    bindings.sidebar.call0(&JsValue::NULL).ok()
}

fn sidebar_call(bindings: &Bindings, name: &str, args: &[JsValue]) -> Option<JsValue> {
    let sidebar = sidebar(bindings)?;
    call_method(&sidebar, name, args)
}

fn sidebar_bool(bindings: &Bindings, name: &str, args: &[JsValue]) -> bool {
    sidebar_call(bindings, name, args).is_some_and(|value| value.is_truthy())
}

fn push_folds(
    bindings: &Bindings,
    folded: &BTreeSet<Option<String>>,
    unfolded: &BTreeSet<Option<String>>,
    sections: &BTreeSet<String>,
) {
    let folded = serde_json::to_string(folded).unwrap_or_else(|_| "[]".to_owned());
    let unfolded = serde_json::to_string(unfolded).unwrap_or_else(|_| "[]".to_owned());
    let sections = serde_json::to_string(sections).unwrap_or_else(|_| "[]".to_owned());
    if let Some(sidebar) = sidebar(bindings) {
        let _ = call_method(
            &sidebar,
            "set_folds",
            &[
                JsValue::from_str(&folded),
                JsValue::from_str(&unfolded),
                JsValue::from_str(&sections),
            ],
        );
    }
}

fn keep_value(bindings: &Bindings, key: &str, value: &JsValue) {
    let _ = bindings
        .keep
        .call2(&JsValue::NULL, &JsValue::from_str(key), value);
}

fn recall_value(bindings: &Bindings, key: &str, fallback: JsValue) -> JsValue {
    bindings
        .recall
        .call2(&JsValue::NULL, &JsValue::from_str(key), &fallback)
        .unwrap_or(fallback)
}

fn remember(set: &BTreeSet<Option<String>>) -> JsValue {
    let text = serde_json::to_string(set).unwrap_or_else(|_| "[]".to_owned());
    JSON::parse(&text).unwrap_or_else(|_| Array::new().into())
}

fn remember_sections(set: &BTreeSet<String>) -> JsValue {
    let text = serde_json::to_string(set).unwrap_or_else(|_| "[]".to_owned());
    JSON::parse(&text).unwrap_or_else(|_| Array::new().into())
}

fn persist_folds(
    bindings: &Bindings,
    folded: &BTreeSet<Option<String>>,
    sections: &BTreeSet<String>,
) {
    keep_value(bindings, "folded", &remember(folded));
    keep_value(bindings, "sectionsFolded", &remember_sections(sections));
}

fn read_folds(rc: &Rc<RefCell<Inner>>) {
    let bindings = rc.borrow().bindings.clone();
    let Some(json) = sidebar_call(&bindings, "folds_json", &[]) else {
        return;
    };
    let Some(text) = json.as_string() else {
        return;
    };
    let folds = Folds::from_json(&text);
    {
        let mut inner = rc.borrow_mut();
        inner.folded = folds.folded.into_iter().collect();
        inner.unfolded = folds.unfolded.into_iter().collect();
        inner.sections = folds.sections.into_iter().collect();
    }
    let (folded, sections) = {
        let inner = rc.borrow();
        (inner.folded.clone(), inner.sections.clone())
    };
    persist_folds(&bindings, &folded, &sections);
}

fn set_view(bindings: &Bindings, name: &str, value: &JsValue) {
    let _ = set_field(&bindings.view, name, value);
}

fn view_value(bindings: &Bindings, name: &str) -> JsValue {
    field(&bindings.view, name).unwrap_or(JsValue::UNDEFINED)
}

fn composer_has_draft(bindings: &Bindings, id: &str) -> bool {
    let Ok(composer) = bindings.composer.call0(&JsValue::NULL) else {
        return false;
    };
    call_method(&composer, "has_draft", &[JsValue::from_str(id)])
        .is_some_and(|value| value.is_truthy())
}

fn has_seen(bindings: &Bindings, id: &str) -> bool {
    Reflect::has(&bindings.seen, &JsValue::from_str(id)).unwrap_or(false)
}

fn report(rc: &Rc<RefCell<Inner>>, error: JsValue) {
    let bindings = rc.borrow().bindings.clone();
    let message = error_text(&error);
    let reason = Promise::reject(&JsValue::from_str(&message));
    let raw = Closure::once(move || reason.clone());
    if let Ok(guarded) = bindings.guard.call1(&JsValue::NULL, raw.as_ref())
        && let Ok(guarded) = guarded.dyn_into::<Function>()
    {
        let _ = guarded.call0(&JsValue::NULL);
    }
    raw.forget();
}

fn report_failure(rc: &Rc<RefCell<Inner>>, error: JsValue) {
    report(rc, error);
}

fn spawn_task<F>(rc: &Rc<RefCell<Inner>>, task: F)
where
    F: Future<Output = Result<(), JsValue>> + 'static,
{
    let weak = Rc::downgrade(rc);
    spawn_local(async move {
        if let Err(error) = task.await
            && let Some(rc) = weak.upgrade()
        {
            report_failure(&rc, error);
        }
    });
}

async fn await_promise(value: Result<JsValue, JsValue>) -> Result<JsValue, JsValue> {
    let promise = value.and_then(|value| {
        value
            .dyn_into::<Promise>()
            .map_err(|_| JsValue::from_str("sidebar: the page returned no promise"))
    })?;
    JsFuture::from(promise).await
}

fn call_guarded(bindings: &Bindings, function: &Function, args: &[JsValue]) {
    let Ok(guarded) = bindings.guard.call1(&JsValue::NULL, function.as_ref()) else {
        return;
    };
    let Ok(guarded) = guarded.dyn_into::<Function>() else {
        return;
    };
    let values = Array::new();
    for value in args {
        values.push(value);
    }
    let _ = guarded.apply(&JsValue::NULL, &values);
}

fn dispatch_input(bindings: &Bindings) {
    if let Ok(find) = find_element(bindings) {
        let _ = find.dispatch_event(&Event::new("input").expect("an event"));
    }
}

fn find_element(bindings: &Bindings) -> Result<HtmlInputElement, JsValue> {
    bindings
        .document()?
        .get_element_by_id("find")
        .ok_or_else(|| JsValue::from_str("sidebar: no find field"))?
        .dyn_into::<HtmlInputElement>()
        .map_err(|_| JsValue::from_str("sidebar: the find field is not an input"))
}

fn by_id(bindings: &Bindings, id: &str) -> Result<Element, JsValue> {
    bindings
        .document()?
        .get_element_by_id(id)
        .ok_or_else(|| JsValue::from_str(&format!("sidebar: no #{id}")))
}

fn set_inert(element: &Element, inert: bool) {
    if inert {
        let _ = element.set_attribute("inert", "");
    } else {
        let _ = element.remove_attribute("inert");
    }
}

fn focus_without_scroll(element: &Element) {
    let options = FocusOptions::new();
    options.set_prevent_scroll(true);
    if let Some(element) = element.dyn_ref::<HtmlElement>() {
        let _ = element.focus_with_options(&options);
    }
}

fn scroll_into_view_nearest(element: &Element) {
    let options = Object::new();
    let _ = Reflect::set(
        &options,
        &JsValue::from_str("block"),
        &JsValue::from_str("nearest"),
    );
    let _ = call_method(element.as_ref(), "scrollIntoView", &[options.into()]);
}

fn scroll_sessions_to(bindings: &Bindings, top: f64) {
    if let Ok(sessions) = by_id(bindings, "sessions") {
        let options = ScrollToOptions::new();
        options.set_top(top);
        options.set_behavior(ScrollBehavior::Smooth);
        sessions.scroll_to_with_scroll_to_options(&options);
    }
}

fn widget(document: &Document, tag: &str, class: &str, text: Option<&str>) -> Element {
    let node = document.create_element(tag).expect("a DOM element");
    if !class.is_empty() {
        node.set_class_name(class);
    }
    if let Some(text) = text {
        node.set_text_content(Some(text));
    }
    node
}

fn icon(bindings: &Bindings, name: &str) -> Option<Element> {
    bindings
        .icon
        .call1(&JsValue::NULL, &JsValue::from_str(name))
        .ok()?
        .dyn_into::<Element>()
        .ok()
}

fn button(document: &Document, class: &str, title: &str) -> HtmlButtonElement {
    let node = widget(document, "button", class, None)
        .dyn_into::<HtmlButtonElement>()
        .expect("a button");
    node.set_type("button");
    if !title.is_empty() {
        node.set_title(title);
        let _ = node.set_attribute("aria-label", title);
    }
    node
}

fn insert_after(reference: &Element, node: &Element) {
    if let (Some(parent), next) = (reference.parent_node(), reference.next_sibling()) {
        let _ = parent.insert_before(node, next.as_ref());
    }
}

fn on_click<F>(target: &Element, weak: &Weak<RefCell<Inner>>, action: F)
where
    F: Fn(&Rc<RefCell<Inner>>) + 'static,
{
    on_click_event(target, weak, move |rc, _event| action(rc));
}

fn on_click_event<F>(target: &Element, weak: &Weak<RefCell<Inner>>, action: F)
where
    F: Fn(&Rc<RefCell<Inner>>, Event) + 'static,
{
    let weak = weak.clone();
    let listener = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
        if let Some(rc) = weak.upgrade() {
            action(&rc, event);
        }
    });
    let _ = target.add_event_listener_with_callback("click", listener.as_ref().unchecked_ref());
    listener.forget();
}

fn set_title(element: &Element, text: &str) {
    let _ = element.set_attribute("title", text);
}

fn set_hidden(element: &Element, hidden: bool) {
    if hidden {
        let _ = element.set_attribute("hidden", "");
    } else {
        let _ = element.remove_attribute("hidden");
    }
}

fn on_context_menu<F>(target: &Element, weak: &Weak<RefCell<Inner>>, action: F)
where
    F: Fn(&Rc<RefCell<Inner>>, Event) + 'static,
{
    let weak = weak.clone();
    let listener = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
        event.prevent_default();
        if let Some(rc) = weak.upgrade() {
            action(&rc, event);
        }
    });
    let _ =
        target.add_event_listener_with_callback("contextmenu", listener.as_ref().unchecked_ref());
    listener.forget();
}

fn on_keydown<F>(target: &Element, weak: &Weak<RefCell<Inner>>, action: F)
where
    F: Fn(&Rc<RefCell<Inner>>, KeyboardEvent) + 'static,
{
    let weak = weak.clone();
    let listener = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
        if let Some(rc) = weak.upgrade() {
            action(&rc, event);
        }
    });
    let _ = target.add_event_listener_with_callback("keydown", listener.as_ref().unchecked_ref());
    listener.forget();
}

fn microtask(callback: impl FnOnce() + 'static) {
    let closure = Closure::once(callback);
    if let Ok(queue) = Reflect::get(&js_sys::global(), &JsValue::from_str("queueMicrotask"))
        .and_then(|value| value.dyn_into::<Function>())
    {
        let _ = queue.call1(&JsValue::NULL, closure.as_ref());
    }
    closure.forget();
}

// ---- the overview and the lists -------------------------------------------------------------------------------------

fn groups_of(data: &JsValue) -> Array {
    let groups = Array::new();
    if !data.is_truthy() {
        return groups;
    }
    if let Ok(loose) = field(data, "no_project")
        && loose.is_truthy()
    {
        groups.push(&loose);
    }
    if let Ok(projects) = field(data, "projects") {
        for project in array_of(projects) {
            groups.push(&project);
        }
    }
    groups
}

fn flatten_sessions(groups: &Array) -> Vec<JsValue> {
    let mut sessions = Vec::new();
    for group in groups.iter() {
        if let Ok(rows) = field(&group, "sessions") {
            sessions.extend(array_of(rows));
        }
    }
    sessions
}

fn query_string(parts: &[(String, String)]) -> String {
    if parts.is_empty() {
        return String::new();
    }
    let pairs: Vec<String> = parts
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    format!("?{}", pairs.join("&"))
}

async fn load_overview_task(
    rc: Rc<RefCell<Inner>>,
    cwd: JsValue,
    current: Option<Function>,
) -> Result<JsValue, JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let req = {
        let mut inner = rc.borrow_mut();
        inner.overview_req += 1;
        inner.overview_req
    };
    let where_ = if cwd.is_undefined() {
        view_value(&bindings, "cwd")
    } else {
        cwd
    };
    let mut parts: Vec<(String, String)> = Vec::new();
    if where_.is_null() {
        parts.push(("no_project".to_owned(), "1".to_owned()));
    } else if let Some(where_) = where_.as_string().filter(|where_| !where_.is_empty()) {
        parts.push(("cwd".to_owned(), encode(&where_)));
    }
    let (projects_shown, every, every_no_project) = {
        let inner = rc.borrow();
        let projects = (inner.projects_shown != 0).then(|| inner.projects_shown.to_string());
        let every: Vec<String> = inner
            .unfolded
            .iter()
            .filter_map(|path| path.clone())
            .collect();
        (projects, every, inner.unfolded.contains(&None))
    };
    if let Some(projects) = projects_shown {
        parts.push(("projects".to_owned(), projects));
    }
    if !every.is_empty() {
        parts.push(("all".to_owned(), every.join("%0A")));
    }
    if every_no_project {
        parts.push(("all_no_project".to_owned(), "1".to_owned()));
    }
    let path = format!("/api/state{}", query_string(&parts));
    let data = await_promise(
        bindings
            .api
            .call1(&JsValue::NULL, &JsValue::from_str(&path)),
    )
    .await?;
    let stale = req != rc.borrow().overview_req
        || current
            .as_ref()
            .and_then(|current| current.call0(&JsValue::NULL).ok())
            .is_some_and(|value| !value.is_truthy());
    if stale {
        return Ok(data);
    }
    notice_finished(&bindings, &data);
    if let Ok(text) = json_string(&data) {
        let _ = sidebar_call(&bindings, "load", &[JsValue::from_str(&text)]);
    }
    let session = view_value(&bindings, "session");
    let hidden = bindings.hidden();
    let _ = sidebar_call(
        &bindings,
        "set_view",
        &[session, JsValue::from_bool(hidden)],
    );
    let old_cwd = view_value(&bindings, "cwd");
    let new_cwd = field(&data, "cwd").unwrap_or(JsValue::UNDEFINED);
    if !Object::is(&old_cwd, &new_cwd) {
        let rc2 = rc.clone();
        let command_cwd = new_cwd.clone();
        spawn_local(async move {
            load_commands_task(rc2, command_cwd).await;
        });
    }
    set_view(&bindings, "overview", &data);
    let _ = bindings.sync_composer_state.call0(&JsValue::NULL);
    let next = view_value(&bindings, "next");
    if next.is_truthy() && truthy_prop(&next, "model") {
        let scope = field(&next, "models_scope").unwrap_or(JsValue::UNDEFINED);
        let data_scope = field(&data, "models_scope").unwrap_or(JsValue::UNDEFINED);
        if !Object::is(&scope, &data_scope) {
            let next_object: &Object = next.unchecked_ref();
            let _ = Reflect::delete_property(next_object, &JsValue::from_str("model"));
            let _ = Reflect::delete_property(next_object, &JsValue::from_str("models_scope"));
            keep_value(&bindings, "next", &next);
        }
    }
    let _ = bindings.sync_models.call0(&JsValue::NULL);
    let moved = !Object::is(&old_cwd, &new_cwd);
    set_view(&bindings, "cwd", &new_cwd);
    if let Ok(composer) = bindings.composer.call0(&JsValue::NULL) {
        let _ = call_method(
            &composer,
            "set_session",
            &[
                view_value(&bindings, "session"),
                view_value(&bindings, "cwd"),
            ],
        );
    }
    if moved {
        microtask(|| {
            if let Ok(window) = window() {
                let _ = window.dispatch_event(&Event::new("freehand-state").expect("an event"));
            }
        });
    }
    if !bindings.view_truthy("models") {
        let _ = bindings.prefetch_models.call0(&JsValue::NULL);
    }
    if let Ok(storage) = window()?.local_storage()
        && let Some(storage) = storage
    {
        let value = if new_cwd.is_null() {
            "null".to_owned()
        } else {
            new_cwd
                .as_string()
                .unwrap_or_else(|| "undefined".to_owned())
        };
        let _ = storage.set_item("freehand.cwd", &value);
    }
    let theme = field(&data, "theme").unwrap_or(JsValue::UNDEFINED);
    let _ = bindings.apply_theme.call1(&JsValue::NULL, &theme);
    if !bindings.view_truthy("state") {
        let _ = bindings.draw_model.call0(&JsValue::NULL);
    }
    if let Ok(about) = by_id(&bindings, "about") {
        about.set_text_content(Some(""));
    }
    draw_sessions(&rc);
    Ok(data)
}

fn notice_finished(bindings: &Bindings, data: &JsValue) {
    let Ok(text) = json_string(data) else {
        return;
    };
    let finished = sidebar_call(bindings, "finished", &[JsValue::from_str(&text)])
        .and_then(|value| value.as_string())
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default();
    let rows = flatten_sessions(&groups_of(data));
    for id in finished {
        if let Some(row) = rows
            .iter()
            .find(|row| string_prop(row, "id").as_deref() == Some(id.as_str()))
        {
            let title = string_prop(row, "title").unwrap_or_default();
            let _ = bindings.ended.call3(
                &JsValue::NULL,
                &JsValue::from_str(&id),
                &JsValue::from_str(&title),
                &JsValue::from_str("The model is done."),
            );
        }
    }
}

async fn load_commands_task(rc: Rc<RefCell<Inner>>, cwd: JsValue) {
    let bindings = rc.borrow().bindings.clone();
    let mut parts: Vec<(String, String)> = Vec::new();
    if cwd.is_null() {
        parts.push(("no_project".to_owned(), "1".to_owned()));
    } else {
        parts.push((
            "cwd".to_owned(),
            encode(&cwd.as_string().unwrap_or_default()),
        ));
    }
    if let Some(session) = bindings.session() {
        parts.push(("session".to_owned(), encode(&session)));
    }
    let path = format!("/api/commands{}", query_string(&parts));
    let commands = match await_promise(
        bindings
            .api
            .call1(&JsValue::NULL, &JsValue::from_str(&path)),
    )
    .await
    {
        Ok(data) => field(&data, "commands")
            .ok()
            .filter(JsValue::is_truthy)
            .unwrap_or_else(|| Array::new().into()),
        Err(_) => Array::new().into(),
    };
    set_view(&bindings, "commands", &commands);
}

fn mark_seen_now(rc: &Rc<RefCell<Inner>>, id: &str, at: Option<f64>) {
    let bindings = rc.borrow().bindings.clone();
    let at = at
        .filter(|at| *at != 0.0 && !at.is_nan())
        .unwrap_or_else(now_seconds);
    if let Some(update) = sidebar_call(
        &bindings,
        "mark_seen",
        &[JsValue::from_str(id), JsValue::from_f64(at)],
    ) && let Ok(object) = update.dyn_into::<Object>()
        && let Ok(seen) = bindings.seen.clone().dyn_into::<Object>()
    {
        Object::assign(&seen, &object);
    }
    if let Ok(text) = json_string(&bindings.seen)
        && let Ok(storage) = window().and_then(|window| window.local_storage())
        && let Some(storage) = storage
    {
        let _ = storage.set_item("freehand.seen", &text);
    }
}

fn unmark_seen_now(rc: &Rc<RefCell<Inner>>, id: &str, at: Option<f64>) {
    let bindings = rc.borrow().bindings.clone();
    let at = at.filter(|at| *at != 0.0 && !at.is_nan()).unwrap_or(0.0);
    if let Some(update) = sidebar_call(
        &bindings,
        "unmark_seen",
        &[JsValue::from_str(id), JsValue::from_f64(at)],
    ) && let Ok(object) = update.dyn_into::<Object>()
        && let Ok(seen) = bindings.seen.clone().dyn_into::<Object>()
    {
        Object::assign(&seen, &object);
    }
    if let Ok(text) = json_string(&bindings.seen)
        && let Ok(storage) = window().and_then(|window| window.local_storage())
        && let Some(storage) = storage
    {
        let _ = storage.set_item("freehand.seen", &text);
    }
}

fn ordered_sessions(bindings: &Bindings, sessions: &[JsValue]) -> Vec<JsValue> {
    let drafted: Vec<String> = sessions
        .iter()
        .filter_map(|session| string_prop(session, "id"))
        .filter(|id| composer_has_draft(bindings, id))
        .collect();
    // The sidebar reads the real rows, not their text: hand it the objects themselves.
    let sessions_array = Array::new();
    for session in sessions {
        sessions_array.push(session);
    }
    let sessions_json = json_string(&sessions_array).unwrap_or_else(|_| "[]".to_owned());
    let drafted_json = serde_json::to_string(&drafted).unwrap_or_else(|_| "[]".to_owned());
    let ids = sidebar_call(
        bindings,
        "order",
        &[
            JsValue::from_str(&sessions_json),
            JsValue::from_str(&drafted_json),
        ],
    )
    .and_then(|value| value.as_string())
    .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
    .unwrap_or_default();
    let by_id: HashMap<String, JsValue> = sessions
        .iter()
        .filter_map(|session| string_prop(session, "id").map(|id| (id, session.clone())))
        .collect();
    ids.into_iter()
        .filter_map(|id| by_id.get(&id).cloned())
        .collect()
}

fn session_row(rc: &Rc<RefCell<Inner>>, session: &JsValue, meta: &JsValue) -> Element {
    let bindings = rc.borrow().bindings.clone();
    let document = bindings.document();
    let id = string_prop(session, "id").unwrap_or_default();
    let title = string_prop(session, "title").unwrap_or_default();
    let busy = truthy_prop(session, "busy");
    let pinned = truthy_prop(session, "pinned");
    let archived = truthy_prop(session, "archived");
    let updated = number_prop(session, "updated");
    let current = bindings.session().as_deref() == Some(id.as_str());
    let hidden = bindings.hidden();
    if !has_seen(&bindings, &id) || (current && !hidden) {
        mark_seen_now(rc, &id, Some(updated));
    }
    let unread = sidebar_bool(&bindings, "unread", &[JsValue::from_str(&id)]);
    let drafted = !busy && !unread && composer_has_draft(&bindings, &id);
    let document = document.expect("the page has a document");
    let mut class = String::from("row");
    if current {
        class.push_str(" current");
    }
    if busy {
        class.push_str(" busy");
    }
    if pinned {
        class.push_str(" pinned");
    }
    let row = widget(&document, "div", &class, None);
    let _ = row.set_attribute("role", "button");
    if current {
        let _ = row.set_attribute("aria-current", "page");
    }
    let _ = row.class_list().toggle_with_force("unread", unread);
    let _ = row.set_attribute("tabindex", "0");
    if busy || unread {
        let dot = widget(
            &document,
            "span",
            if busy { "dot working" } else { "dot unread" },
            None,
        );
        if busy && let Some(element) = dot.dyn_ref::<HtmlElement>() {
            let _ = element.style().set_property(
                "animation-delay",
                &format!("-{:.3}s", (Date::now() % 5200.0) / 1000.0),
            );
        }
        let title = if busy {
            "working"
        } else {
            "finished since you last looked"
        };
        set_title(&dot, title);
        let _ = dot.set_attribute("role", "img");
        let _ = dot.set_attribute("aria-label", title);
        row.append_child(&dot).expect("a row takes a dot");
    } else if drafted && let Some(pen) = icon(&bindings, "pencil") {
        let _ = pen.class_list().add_1("draft");
        let _ = pen.set_attribute("role", "img");
        let _ = pen.set_attribute("aria-label", "draft in its input");
        let _ = pen.remove_attribute("aria-hidden");
        row.append_child(&pen).expect("a row takes a pen");
    }
    let _ = row.class_list().toggle_with_force("drafted", drafted);
    let more = button(
        &document,
        "icon x",
        &format!(
            "Menu of {}",
            if title.is_empty() {
                "this session"
            } else {
                &title
            }
        ),
    );
    let menu_name = format!("session:{id}");
    let _ = more.set_attribute("data-menu", &menu_name);
    if document.query_selector(".pop").ok().flatten().is_some()
        && view_value(&bindings, "menuFrom")
            .dyn_into::<Element>()
            .ok()
            .and_then(|element| element.get_attribute("data-menu"))
            .as_deref()
            == Some(&menu_name)
    {
        let _ = more.class_list().add_1("open");
    }
    if let Some(more_icon) = icon(&bindings, "more") {
        let _ = more.append_child(&more_icon);
    }
    {
        let weak = rc.borrow().weak.clone();
        let id_menu = id.clone();
        let title_menu = title.clone();
        let session_menu = session.clone();
        let more_element: Element = more.clone().into();
        let more_for_menu = more_element.clone();
        on_click_event(&more_element, &weak, move |rc, event| {
            event.stop_propagation();
            pop_session_menu(
                rc,
                &id_menu,
                &title_menu,
                &session_menu,
                &more_for_menu,
                &JsValue::UNDEFINED,
            );
        });
        let more_for_row = more_element.clone();
        let id_row = id.clone();
        let title_row = title.clone();
        let session_row = session.clone();
        on_context_menu(&row, &weak, move |rc, _event| {
            let bindings = rc.borrow().bindings.clone();
            let _ = bindings.close_menus.call0(&JsValue::NULL);
            pop_session_menu(
                rc,
                &id_row,
                &title_row,
                &session_row,
                &more_for_row,
                &JsValue::UNDEFINED,
            );
        });
    }
    let name = widget(
        &document,
        "span",
        "name",
        Some(if title.is_empty() {
            "(no title)"
        } else {
            &title
        }),
    );
    if pinned && let Some(pin) = icon(&bindings, "pin") {
        let _ = pin.set_attribute("aria-label", "pinned");
        let _ = pin.set_attribute("role", "img");
        name.insert_before(&pin, name.first_child().as_ref())
            .expect("the name takes a pin");
    }
    let meta_text = meta.as_string().unwrap_or_default();
    let meta_text = if archived {
        format!("archived · {meta_text}")
    } else {
        meta_text
    };
    row.append_child(&name).expect("a row takes a name");
    let _ = row.append_child(&widget(&document, "span", "meta", Some(&meta_text)));
    let _ = row.append_child(&more);
    set_title(&row, &title);
    {
        let weak = rc.borrow().weak.clone();
        let id = id.clone();
        on_click(&row, &weak, move |rc| {
            let bindings = rc.borrow().bindings.clone();
            if let Ok(app) = by_id(&bindings, "app") {
                let _ = app.class_list().remove_1("nav");
            }
            draw_side_buttons(rc);
            call_guarded(&bindings, &bindings.open_session, &[JsValue::from_str(&id)]);
        });
    }
    {
        let weak = rc.borrow().weak.clone();
        let id = id.clone();
        let row_for_key = row.clone();
        let row_in_listener = row_for_key.clone();
        on_keydown(&row_for_key, &weak, move |rc, event| {
            let target = event
                .target()
                .and_then(|target| target.dyn_into::<Element>().ok());
            if target.as_ref().is_none_or(|target| {
                !target.is_same_node(Some(row_in_listener.unchecked_ref::<web_sys::Node>()))
            }) {
                return;
            }
            let key = event.key();
            match key.as_str() {
                "Enter" | " " => {
                    event.prevent_default();
                    let bindings = rc.borrow().bindings.clone();
                    if let Ok(app) = by_id(&bindings, "app") {
                        let _ = app.class_list().remove_1("nav");
                    }
                    draw_side_buttons(rc);
                    call_guarded(&bindings, &bindings.open_session, &[JsValue::from_str(&id)]);
                }
                "ArrowDown" | "ArrowUp" => {
                    event.prevent_default();
                    let bindings = rc.borrow().bindings.clone();
                    let Ok(root) = by_id(&bindings, "sessions") else {
                        return;
                    };
                    let Ok(rows) = root.query_selector_all(".row") else {
                        return;
                    };
                    let nodes: Vec<Element> = (0..rows.length())
                        .filter_map(|index| rows.item(index))
                        .filter_map(|node| node.dyn_into::<Element>().ok())
                        .collect();
                    let index = nodes
                        .iter()
                        .position(|node| {
                            node.is_same_node(Some(
                                row_in_listener.unchecked_ref::<web_sys::Node>(),
                            ))
                        })
                        .map(|index| index as i32)
                        .unwrap_or(-1);
                    let delta = if key == "ArrowDown" { 1 } else { -1 };
                    let next = sidebar_call(
                        &bindings,
                        "next_focus",
                        &[
                            JsValue::from_f64(f64::from(index)),
                            JsValue::from_f64(nodes.len() as f64),
                            JsValue::from_f64(f64::from(delta)),
                        ],
                    )
                    .and_then(|value| value.as_f64())
                    .unwrap_or(-1.0) as i32;
                    if next >= 0
                        && let Some(node) = nodes.get(next as usize)
                    {
                        focus_without_scroll(node);
                    } else if key == "ArrowUp"
                        && let Ok(find) = find_element(&bindings)
                        && find
                            .parent_node()
                            .and_then(|parent| parent.dyn_into::<HtmlElement>().ok())
                            .is_some_and(|parent| !parent.hidden())
                    {
                        let _ = find.focus();
                    }
                }
                _ => {}
            }
        });
    }
    row
}

fn pop_session_menu(
    rc: &Rc<RefCell<Inner>>,
    id: &str,
    title: &str,
    flags: &JsValue,
    anchor: &Element,
    extra: &JsValue,
) {
    let bindings = rc.borrow().bindings.clone();
    let rows = session_menu_rows(rc, id, title, flags, anchor, extra);
    let _ = bindings
        .pop_menu
        .call2(&JsValue::NULL, anchor.as_ref(), &rows.into());
}

fn session_menu_rows(
    rc: &Rc<RefCell<Inner>>,
    id: &str,
    title: &str,
    flags: &JsValue,
    anchor: &Element,
    extra: &JsValue,
) -> Array {
    let archived = truthy_prop(flags, "archived");
    let pinned = truthy_prop(flags, "pinned");
    let rows = Array::new();
    let weak = rc.borrow().weak.clone();
    let rename = action_row("Rename", {
        let weak = weak.clone();
        let id = id.to_owned();
        let title = title.to_owned();
        move || {
            if let Some(rc) = weak.upgrade() {
                spawn_task(
                    &rc,
                    rename_session_task(rc.clone(), id.clone(), JsValue::from_str(&title)),
                );
            }
        }
    });
    rows.push(&rename);
    if !archived {
        let label = if pinned { "Unpin" } else { "Pin to the top" };
        let row = action_row(label, {
            let weak = weak.clone();
            let id = id.to_owned();
            move || {
                if let Some(rc) = weak.upgrade() {
                    let on = !pinned;
                    let id = id.clone();
                    spawn_task(
                        &rc,
                        flag_session_task(rc.clone(), id.clone(), "pinned".to_owned(), on, false),
                    );
                }
            }
        });
        rows.push(&row);
    }
    rows.push(&action_row(
        if archived { "Unarchive" } else { "Archive" },
        {
            let weak = weak.clone();
            let id = id.to_owned();
            move || {
                if let Some(rc) = weak.upgrade() {
                    let on = !archived;
                    let id = id.clone();
                    spawn_task(
                        &rc,
                        flag_session_task(rc.clone(), id.clone(), "archived".to_owned(), on, false),
                    );
                }
            }
        },
    ));
    let extras = array_of(extra.clone());
    let more = action_row(
        if extras.is_empty() {
            "Export…"
        } else {
            "More actions…"
        },
        {
            let weak = weak.clone();
            let anchor = anchor.clone();
            let id = id.to_owned();
            let extras = extras.clone();
            move || {
                let Some(rc) = weak.upgrade() else {
                    return;
                };
                let bindings = rc.borrow().bindings.clone();
                let rows = Array::new();
                for row in &extras {
                    rows.push(row);
                }
                let id_web = id.clone();
                rows.push(&action_row("Export as a web page", move || {
                    if let Ok(window) = window() {
                        let _ = window
                            .location()
                            .set_href(&format!("/api/sessions/{id_web}/export"));
                    }
                }));
                let id_md = id.clone();
                rows.push(&action_row("Export as Markdown", move || {
                    if let Ok(window) = window() {
                        let _ = window
                            .location()
                            .set_href(&format!("/api/sessions/{id_md}/export?format=md"));
                    }
                }));
                let _ = bindings
                    .pop_menu
                    .call2(&JsValue::NULL, anchor.as_ref(), &rows.into());
            }
        },
    );
    rows.push(&more);
    rows.push(&JsValue::from_str("-"));
    rows.push(&danger_row("Delete", {
        let weak = weak.clone();
        let id = id.to_owned();
        let title = title.to_owned();
        move || {
            if let Some(rc) = weak.upgrade() {
                spawn_task(
                    &rc,
                    delete_session_task(rc.clone(), id.clone(), title.clone()),
                );
            }
        }
    }));
    rows
}

fn action_row<F>(label: &str, action: F) -> JsValue
where
    F: Fn() + 'static,
{
    let values = Array::new();
    values.push(&JsValue::from_str(label));
    let closure = Closure::<dyn FnMut()>::new(action);
    values.push(closure.as_ref());
    closure.forget();
    values.into()
}

fn danger_row<F>(label: &str, action: F) -> JsValue
where
    F: Fn() + 'static,
{
    let values = Array::new();
    values.push(&JsValue::from_str(label));
    let closure = Closure::<dyn FnMut()>::new(action);
    values.push(closure.as_ref());
    values.push(&JsValue::from_str("danger"));
    closure.forget();
    values.into()
}

async fn flag_session_task(
    rc: Rc<RefCell<Inner>>,
    id: String,
    name: String,
    on: bool,
    undone: bool,
) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let body = Object::new();
    let _ = Reflect::set(&body, &JsValue::from_str("name"), &JsValue::from_str(&name));
    let _ = Reflect::set(&body, &JsValue::from_str("on"), &JsValue::from_bool(on));
    let path = format!("/api/sessions/{id}/flag");
    let data = await_promise(bindings.api.call2(
        &JsValue::NULL,
        &JsValue::from_str(&path),
        &body.into(),
    ))
    .await?;
    if bindings.session().as_deref() == Some(id.as_str())
        && let Ok(state) = field(&data, "state")
    {
        let _ = bindings.set_state.call1(&JsValue::NULL, &state);
    }
    load_overview_task(rc.clone(), JsValue::UNDEFINED, None).await?;
    if bindings.view_truthy("found") {
        dispatch_input(&bindings);
    }
    let text = if name == "pinned" {
        if on {
            "pinned to the top of the list"
        } else {
            "unpinned"
        }
    } else if on {
        "archived: out of the list, and found by search"
    } else {
        "back in the list"
    };
    if name == "archived" && on && !undone {
        let weak = rc.borrow().weak.clone();
        let undo = action_row("Undo", move || {
            if let Some(rc) = weak.upgrade() {
                let id = id.clone();
                spawn_task(
                    &rc,
                    flag_session_task(rc.clone(), id.clone(), "archived".to_owned(), false, true),
                );
            }
        });
        let args = Array::new();
        args.push(&JsValue::from_str(text));
        args.push(&undo);
        args.push(&JsValue::NULL);
        let _ = bindings.toast.apply(&JsValue::NULL, &args);
    } else {
        let _ = bindings
            .toast
            .call1(&JsValue::NULL, &JsValue::from_str(text));
    }
    Ok(())
}

async fn rename_session_task(
    rc: Rc<RefCell<Inner>>,
    id: String,
    title: JsValue,
) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let options = Object::new();
    let _ = Reflect::set(
        &options,
        &JsValue::from_str("action"),
        &JsValue::from_str("Rename"),
    );
    let current = title.as_string().unwrap_or_default();
    let name = await_promise(bindings.ask_text.call4(
        &JsValue::NULL,
        &JsValue::from_str("Rename"),
        &JsValue::from_str("A title for this session."),
        &JsValue::from_str(&current),
        &options.into(),
    ))
    .await?;
    if !name.is_truthy() {
        return Ok(());
    }
    let body = Object::new();
    let _ = Reflect::set(&body, &JsValue::from_str("title"), &name);
    let path = format!("/api/sessions/{id}/title");
    let data = await_promise(bindings.api.call2(
        &JsValue::NULL,
        &JsValue::from_str(&path),
        &body.into(),
    ))
    .await?;
    if bindings.session().as_deref() == Some(id.as_str())
        && let Ok(state) = field(&data, "state")
    {
        let _ = bindings.set_state.call1(&JsValue::NULL, &state);
    }
    load_overview_task(rc.clone(), JsValue::UNDEFINED, None).await?;
    Ok(())
}

async fn delete_session_task(
    rc: Rc<RefCell<Inner>>,
    id: String,
    title: String,
) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let options = Object::new();
    let _ = Reflect::set(&options, &JsValue::from_str("danger"), &JsValue::TRUE);
    let question = format!(
        "“{}”\nIt is moved to the trash folder in Freehand's home, not erased. The files it changed stay as they are.",
        if title.is_empty() { &id } else { &title }
    );
    let sure = await_promise(bindings.confirm_dialog.call4(
        &JsValue::NULL,
        &JsValue::from_str("Delete this session?"),
        &JsValue::from_str(&question),
        &JsValue::from_str("Delete"),
        &options.into(),
    ))
    .await?;
    if !sure.is_truthy() {
        return Ok(());
    }
    set_view(&bindings, "deleting", &JsValue::from_str(&id));
    let path = format!("/api/sessions/{id}/delete");
    await_promise(bindings.api.call2(
        &JsValue::NULL,
        &JsValue::from_str(&path),
        &Object::new().into(),
    ))
    .await?;
    let was_open = bindings.session().as_deref() == Some(id.as_str());
    if was_open {
        let _ = bindings.clear_session.call0(&JsValue::NULL);
    }
    load_overview_task(rc.clone(), JsValue::UNDEFINED, None).await?;
    let weak = rc.borrow().weak.clone();
    let undo = action_row("Undo", move || {
        if let Some(rc) = weak.upgrade() {
            let id = id.clone();
            spawn_task(&rc, restore_session_task(rc.clone(), id, was_open));
        }
    });
    let args = Array::new();
    args.push(&JsValue::from_str("moved to the trash"));
    args.push(&undo);
    let _ = bindings.toast.apply(&JsValue::NULL, &args);
    Ok(())
}

async fn restore_session_task(
    rc: Rc<RefCell<Inner>>,
    id: String,
    was_open: bool,
) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let body = Object::new();
    let _ = Reflect::set(&body, &JsValue::from_str("session"), &JsValue::NULL);
    let _ = Reflect::set(&body, &JsValue::from_str("id"), &JsValue::from_str(&id));
    let data = await_promise(bindings.api.call2(
        &JsValue::NULL,
        &JsValue::from_str("/api/workbench/restore"),
        &body.into(),
    ))
    .await?;
    load_overview_task(rc.clone(), JsValue::UNDEFINED, None).await?;
    if was_open
        && !bindings.view_truthy("session")
        && let Ok(back) = field(&data, "id")
        && let Some(back) = back.as_string()
    {
        await_promise(
            bindings
                .open_session
                .call1(&JsValue::NULL, &JsValue::from_str(&back)),
        )
        .await?;
    }
    let _ = bindings
        .toast
        .call1(&JsValue::NULL, &JsValue::from_str("restored"));
    Ok(())
}

fn draw_sessions(rc: &Rc<RefCell<Inner>>) {
    let bindings = rc.borrow().bindings.clone();
    let session = view_value(&bindings, "session");
    let hidden = bindings.hidden();
    let _ = sidebar_call(
        &bindings,
        "set_view",
        &[session, JsValue::from_bool(hidden)],
    );
    let Ok(root) = by_id(&bindings, "sessions") else {
        return;
    };
    let scroll = root.scroll_top() as f64;
    let active = bindings
        .document()
        .ok()
        .and_then(|document| document.active_element());
    let focused = active.as_ref().and_then(|active| {
        if root.contains(Some(active.as_ref())) {
            active.closest(".row").ok().flatten()
        } else {
            None
        }
    });
    let menu = focused.as_ref().and_then(|row| {
        row.query_selector("[data-menu]")
            .ok()
            .flatten()
            .and_then(|button| button.get_attribute("data-menu"))
    });
    draw_session_lists(rc);
    if let Some(menu) = menu {
        let button = root
            .query_selector_all("[data-menu]")
            .ok()
            .into_iter()
            .flat_map(|buttons| (0..buttons.length()).filter_map(move |index| buttons.item(index)))
            .filter_map(|node| node.dyn_into::<Element>().ok())
            .find(|button| button.get_attribute("data-menu").as_deref() == Some(menu.as_str()));
        let target = if active
            .as_ref()
            .is_some_and(|active| active.tag_name() == "BUTTON")
        {
            button
        } else {
            button.and_then(|button| button.closest(".row").ok().flatten())
        };
        if let Some(target) = target {
            focus_without_scroll(&target);
        }
        root.set_scroll_top(scroll as i32);
    }
}

fn draw_session_lists(rc: &Rc<RefCell<Inner>>) {
    let bindings = rc.borrow().bindings.clone();
    let (folded, unfolded, sections) = {
        let inner = rc.borrow();
        (
            inner.folded.clone(),
            inner.unfolded.clone(),
            inner.sections.clone(),
        )
    };
    push_folds(&bindings, &folded, &unfolded, &sections);
    let document = bindings.document().expect("the page has a document");
    let Ok(conversations) = by_id(&bindings, "conversation-list") else {
        return;
    };
    let Ok(list) = by_id(&bindings, "project-list") else {
        return;
    };
    let Ok(results) = by_id(&bindings, "session-search") else {
        return;
    };
    let Ok(pinned_list) = by_id(&bindings, "pinned-list") else {
        return;
    };
    pinned_list.set_inner_html("");
    conversations.set_inner_html("");
    list.set_inner_html("");
    results.set_inner_html("");
    let overview = bindings.overview();
    let q = string_prop(&bindings.view, "filter")
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let loose = field(&overview, "no_project").unwrap_or(JsValue::UNDEFINED);
    let loose_sessions = field(&loose, "sessions").map(array_of).unwrap_or_default();
    let none =
        !loose.is_truthy() || (loose_sessions.is_empty() && number_prop(&loose, "archived") <= 0.0);
    let pinned = field(&overview, "pinned").map(array_of).unwrap_or_default();
    let projects = field(&overview, "projects")
        .map(array_of)
        .unwrap_or_default();
    let visibility = sidebar_call(
        &bindings,
        "section_visibility",
        &[
            JsValue::from_str(&q),
            JsValue::from_f64(pinned.len() as f64),
            JsValue::from_bool(!none),
        ],
    )
    .and_then(|value| value.as_string())
    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    .unwrap_or_default();
    for (id, key) in [
        ("pinned", "pinned"),
        ("conversations", "conversations"),
        ("projects", "projects"),
    ] {
        if let Ok(section) = by_id(&bindings, id) {
            set_hidden(&section, !visibility[key].as_bool().unwrap_or(false));
        }
    }
    set_hidden(&results, !visibility["results"].as_bool().unwrap_or(false));
    stack_heads(&bindings);
    if !q.is_empty() {
        draw_search_results(rc, &bindings, &document, &overview, &q, &results, &projects);
        draw_activity(rc, &bindings, &overview);
        return;
    }
    let pinned_rows = ordered_sessions(&bindings, &pinned);
    for session in pinned_rows {
        let meta = field(&session, "project").unwrap_or(JsValue::UNDEFINED);
        let row = session_row(rc, &session, &meta);
        let _ = pinned_list.append_child(&row);
    }
    if !none {
        append_sessions(rc, &bindings, &conversations, &loose);
    }
    for project in &projects {
        let path = field(project, "path").unwrap_or(JsValue::UNDEFINED);
        let open = sidebar_bool(&bindings, "project_open", &[path]);
        let here = Object::is(
            &field(project, "path").unwrap_or(JsValue::UNDEFINED),
            &view_value(&bindings, "cwd"),
        );
        let mut class = String::from("proj");
        if open {
            class.push_str(" open");
        }
        if here {
            class.push_str(" here");
        }
        let section = widget(&document, "section", &class, None);
        section
            .append_child(&project_head(rc, &bindings, &document, project, open))
            .expect("a project takes a head");
        if open {
            append_sessions(rc, &bindings, &section, project);
        }
        let _ = list.append_child(&section);
    }
    if projects.is_empty() {
        let _ = list.append_child(&widget(&document, "div", "none", Some("No projects yet")));
    }
    let total = number_prop(&overview, "projects_total") as usize;
    let more = total.saturating_sub(projects.len());
    if more > 0 {
        let plural = bindings
            .plural
            .call2(
                &JsValue::NULL,
                &JsValue::from_f64(more as f64),
                &JsValue::from_str("more project"),
            )
            .ok()
            .and_then(|value| value.as_string())
            .unwrap_or_else(|| format!("{more} more projects"));
        let all = button(&document, "all projects", "");
        all.set_text_content(Some(&format!("Show {plural}")));
        let weak = rc.borrow().weak.clone();
        let all_for_click: Element = all.clone().into();
        let button_in_listener = all_for_click.clone();
        on_click(&all_for_click, &weak, move |rc| {
            let bindings = rc.borrow().bindings.clone();
            if let Ok(element) = button_in_listener.clone().dyn_into::<HtmlButtonElement>() {
                element.set_disabled(true);
            }
            {
                let mut inner = rc.borrow_mut();
                let shown = field(&bindings.overview(), "projects")
                    .map(array_of)
                    .map(|projects| projects.len())
                    .unwrap_or(0);
                inner.projects_shown = shown + 60;
                let _ = set_field(
                    &bindings.view,
                    "projectsShown",
                    &JsValue::from_f64(inner.projects_shown as f64),
                );
            }
            let owned = rc.clone();
            let future_owner = owned.clone();
            spawn_task(&owned, async move {
                load_overview_task(future_owner, JsValue::UNDEFINED, None)
                    .await
                    .map(|_| ())
            });
        });
        let _ = list.append_child(&all);
    }
    draw_activity(rc, &bindings, &overview);
    let _ = bindings.draw_title.call0(&JsValue::NULL);
    mark_stuck(&bindings);
}

fn draw_search_results(
    rc: &Rc<RefCell<Inner>>,
    bindings: &Bindings,
    document: &Document,
    overview: &JsValue,
    q: &str,
    results: &Element,
    projects: &[JsValue],
) {
    let found = view_value(bindings, "found");
    let found = if string_prop(&found, "q").as_deref() == Some(q) {
        Some(found)
    } else {
        None
    };
    let named: Vec<JsValue> = match &found {
        Some(found) => field(found, "projects").map(array_of).unwrap_or_default(),
        None => projects
            .iter()
            .filter(|project| {
                string_prop(project, "name")
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(q)
                    && !truthy_prop(project, "missing")
            })
            .cloned()
            .collect(),
    };
    for project in &named {
        let name = string_prop(project, "name").unwrap_or_default();
        let path = field(project, "path").unwrap_or(JsValue::UNDEFINED);
        let row = widget(document, "div", "row project", None);
        let _ = row.set_attribute("role", "button");
        let _ = row.set_attribute("tabindex", "0");
        set_title(
            &row,
            &bindings
                .short
                .call1(&JsValue::NULL, &path)
                .ok()
                .and_then(|value| value.as_string())
                .unwrap_or_default(),
        );
        if let Some(chev) = icon(bindings, "chev") {
            let _ = row.append_child(&chev);
        }
        let _ = row.append_child(&widget(document, "span", "name", Some(&name)));
        let count = number_prop(project, "count") as i64;
        let plural = bindings
            .plural
            .call2(
                &JsValue::NULL,
                &JsValue::from_f64(count as f64),
                &JsValue::from_str("session"),
            )
            .ok()
            .and_then(|value| value.as_string())
            .unwrap_or_else(|| format!("{count} sessions"));
        let _ = row.append_child(&widget(document, "span", "meta", Some(&plural)));
        let weak = rc.borrow().weak.clone();
        let row_for_click = row.clone();
        let path_for_click = path.clone();
        on_click(&row, &weak, move |rc| {
            search_now(rc, false);
            open_folder_guarded(rc, path_for_click.clone());
            let _ = &row_for_click;
        });
        let weak = rc.borrow().weak.clone();
        let row_for_key = row.clone();
        let path_for_key = path.clone();
        on_keydown(&row_for_key, &weak, move |rc, event| {
            if event.key() == "Enter" {
                event.prevent_default();
                search_now(rc, false);
                open_folder_guarded(rc, path_for_key.clone());
            }
        });
        let _ = results.append_child(&row);
    }
    let hits: Vec<(JsValue, String)> = match &found {
        Some(found) => field(found, "hits")
            .map(array_of)
            .unwrap_or_default()
            .into_iter()
            .map(|session| {
                let project = string_prop(&session, "project").unwrap_or_default();
                (session, project)
            })
            .collect(),
        None => {
            let mut hits: Vec<(JsValue, String)> = Vec::new();
            for group in groups_of(overview).iter() {
                let name = string_prop(&group, "name").unwrap_or_default();
                for session in field(&group, "sessions").map(array_of).unwrap_or_default() {
                    let title = string_prop(&session, "title")
                        .unwrap_or_default()
                        .to_lowercase();
                    if title.contains(q) || name.to_lowercase().contains(q) {
                        hits.push((session, name.clone()));
                    }
                }
            }
            hits.sort_by(|left, right| {
                number_prop(&right.0, "asked")
                    .partial_cmp(&number_prop(&left.0, "asked"))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            hits
        }
    };
    for (session, name) in &hits {
        let row = session_row(rc, session, &JsValue::from_str(name));
        if let Ok(line) = field(session, "line")
            && line.is_truthy()
        {
            let _ = row.class_list().add_1("hit");
            if let Ok(Some(name)) = row.query_selector(".name") {
                insert_after(
                    &name,
                    &widget(document, "span", "line", line.as_string().as_deref()),
                );
            }
        }
        let _ = results.append_child(&row);
    }
    if hits.is_empty() && named.is_empty() {
        let text = if found.is_some() {
            "No session matches."
        } else {
            "Searching…"
        };
        let _ = results.append_child(&widget(document, "div", "empty", Some(text)));
    }
}

fn append_sessions(rc: &Rc<RefCell<Inner>>, bindings: &Bindings, box_: &Element, group: &JsValue) {
    let document = bindings.document().expect("the page has a document");
    let sessions = field(group, "sessions").map(array_of).unwrap_or_default();
    let ordered = ordered_sessions(bindings, &sessions);
    let current = bindings.session();
    let at = current
        .as_deref()
        .and_then(|current| {
            ordered
                .iter()
                .position(|session| string_prop(session, "id").as_deref() == Some(current))
        })
        .map(|index| index as i32)
        .unwrap_or(-1);
    let path = field(group, "path").unwrap_or(JsValue::UNDEFINED);
    let count = sidebar_call(
        bindings,
        "list_count",
        &[
            path.clone(),
            JsValue::from_f64(ordered.len() as f64),
            JsValue::from_f64(f64::from(at)),
            JsValue::from_f64(SHOWN as f64),
        ],
    )
    .and_then(|value| value.as_f64())
    .unwrap_or(SHOWN as f64) as usize;
    for session in ordered.iter().take(count) {
        let updated = JsValue::from_f64(number_prop(session, "updated"));
        let meta = bindings
            .when
            .call1(&JsValue::NULL, &updated)
            .ok()
            .unwrap_or(JsValue::UNDEFINED);
        let row = session_row(rc, session, &meta);
        let _ = box_.append_child(&row);
    }
    if sessions.is_empty() {
        let no_project = field(group, "path").is_ok_and(|path| path.is_null());
        let kind = if no_project {
            "conversations"
        } else {
            "sessions"
        };
        let archived = number_prop(group, "archived") > 0.0;
        let text = if archived {
            format!("Only archived {kind}")
        } else {
            format!("No {kind} yet")
        };
        let _ = box_.append_child(&widget(&document, "div", "none", Some(&text)));
    }
    let total = number_prop(group, "count") as usize;
    let unfolded = sidebar_bool(bindings, "is_unfolded", std::slice::from_ref(&path));
    if total > count {
        let all = button(&document, "all", "");
        all.set_text_content(Some(&format!("Show {} more", total - count)));
        let weak = rc.borrow().weak.clone();
        let all_for_click: Element = all.clone().into();
        let button_in_listener = all_for_click.clone();
        let group = group.clone();
        on_click(&all_for_click, &weak, move |rc| {
            show_more(rc, group.clone(), button_in_listener.clone());
        });
        let _ = box_.append_child(&all);
    } else if unfolded && total > SHOWN {
        let fewer = button(&document, "all", "");
        fewer.set_text_content(Some("Show fewer"));
        let weak = rc.borrow().weak.clone();
        let path = path.clone();
        on_click(&fewer, &weak, move |rc| {
            let bindings = rc.borrow().bindings.clone();
            let _ = sidebar_call(&bindings, "show_fewer", std::slice::from_ref(&path));
            read_folds(rc);
            draw_sessions(rc);
        });
        let _ = box_.append_child(&fewer);
    }
}

fn show_more(rc: &Rc<RefCell<Inner>>, group: JsValue, button: Element) {
    let bindings = rc.borrow().bindings.clone();
    let path = field(&group, "path").unwrap_or(JsValue::UNDEFINED);
    let sessions = field(&group, "sessions").map(array_of).unwrap_or_default();
    let total = number_prop(&group, "count") as usize;
    let had = sidebar_bool(&bindings, "is_unfolded", std::slice::from_ref(&path));
    let _ = sidebar_call(&bindings, "show_more", &[path]);
    read_folds(rc);
    if had || sessions.len() >= total {
        draw_sessions(rc);
        return;
    }
    if let Ok(all) = button.dyn_into::<HtmlButtonElement>() {
        all.set_disabled(true);
    }
    spawn_task(rc, {
        let rc = rc.clone();
        async move {
            load_overview_task(rc.clone(), JsValue::UNDEFINED, None)
                .await
                .map(|_| ())
        }
    });
}

fn project_head(
    rc: &Rc<RefCell<Inner>>,
    bindings: &Bindings,
    document: &Document,
    project: &JsValue,
    open: bool,
) -> Element {
    let head = widget(document, "div", "proj-head", None);
    let _ = head.set_attribute("role", "button");
    let _ = head.set_attribute("tabindex", "0");
    let path = field(project, "path").unwrap_or(JsValue::UNDEFINED);
    let missing = truthy_prop(project, "missing");
    let short = bindings
        .short
        .call1(&JsValue::NULL, &path)
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default();
    set_title(
        &head,
        &format!(
            "{short}{}",
            if missing {
                " (this folder is gone)"
            } else {
                ""
            }
        ),
    );
    let tools = widget(document, "span", "tools", None);
    let weak = rc.borrow().weak.clone();
    let more = button(document, "icon", "Project menu");
    if let Some(more_icon) = icon(bindings, "more") {
        let _ = more.append_child(&more_icon);
    }
    let _ = more.set_attribute(
        "data-menu",
        &format!(
            "project:{}",
            path.as_string().unwrap_or_else(|| String::from("null"))
        ),
    );
    let project_for_more = project.clone();
    let more_for_click: Element = more.clone().into();
    let more_in_listener = more_for_click.clone();
    on_click_event(&more_for_click, &weak, move |rc, event| {
        event.stop_propagation();
        let bindings = rc.borrow().bindings.clone();
        let rows = project_menu_rows(rc, &project_for_more);
        let _ = bindings
            .pop_menu
            .call2(&JsValue::NULL, more_in_listener.as_ref(), &rows.into());
    });
    let _ = tools.append_child(&more);
    if !missing {
        let plus = button(
            document,
            "icon",
            &format!(
                "New conversation in {}",
                string_prop(project, "name").unwrap_or_default()
            ),
        );
        if let Some(plus_icon) = icon(bindings, "plus") {
            let _ = plus.append_child(&plus_icon);
        }
        let weak = rc.borrow().weak.clone();
        let path_for_click = path.clone();
        on_click_event(&plus, &weak, move |rc, event| {
            event.stop_propagation();
            open_folder_guarded(rc, path_for_click.clone());
        });
        let _ = tools.append_child(&plus);
    }
    if let Some(mark) = icon(bindings, if open { "folderOpen" } else { "folder" }) {
        let _ = mark.class_list().add_1("fold-mark");
        let _ = head.append_child(&mark);
    }
    let _ = head.append_child(&widget(
        document,
        "span",
        "name",
        Some(&string_prop(project, "name").unwrap_or_default()),
    ));
    let _ = head.append_child(&tools);
    if !open {
        let sessions = field(project, "sessions").map(array_of).unwrap_or_default();
        let working = sessions
            .iter()
            .filter(|session| truthy_prop(session, "busy"))
            .count();
        let fresh = sessions
            .iter()
            .filter(|session| {
                let id = string_prop(session, "id").unwrap_or_default();
                sidebar_bool(bindings, "updated_since_seen", &[JsValue::from_str(&id)])
            })
            .count();
        if working > 0 || fresh > 0 {
            let dot = widget(
                document,
                "span",
                if working > 0 {
                    "dot working"
                } else {
                    "dot unread"
                },
                None,
            );
            if working > 0
                && let Some(element) = dot.dyn_ref::<HtmlElement>()
            {
                let _ = element.style().set_property(
                    "animation-delay",
                    &format!("-{:.3}s", (Date::now() % 5200.0) / 1000.0),
                );
            }
            let title = if working > 0 {
                bindings
                    .plural
                    .call2(
                        &JsValue::NULL,
                        &JsValue::from_f64(working as f64),
                        &JsValue::from_str("conversation"),
                    )
                    .ok()
                    .and_then(|value| value.as_string())
                    .map(|text| format!("{text} working"))
                    .unwrap_or_default()
            } else {
                bindings
                    .plural
                    .call2(
                        &JsValue::NULL,
                        &JsValue::from_f64(fresh as f64),
                        &JsValue::from_str("conversation"),
                    )
                    .ok()
                    .and_then(|value| value.as_string())
                    .map(|text| format!("{text} finished since you last looked"))
                    .unwrap_or_default()
            };
            set_title(&dot, &title);
            let _ = dot.set_attribute("role", "img");
            let _ = dot.set_attribute("aria-label", &title);
            if let Ok(Some(name)) = head.query_selector(".name") {
                insert_after(&name, &dot);
            }
        }
    }
    {
        let weak = rc.borrow().weak.clone();
        let path = path.clone();
        on_click(&head, &weak, move |rc| {
            toggle_project(rc, path.clone());
        });
    }
    {
        let weak = rc.borrow().weak.clone();
        let first_tool: Element = more.into();
        let head_for_context = head.clone();
        on_context_menu(&head_for_context, &weak, move |rc, _event| {
            let bindings = rc.borrow().bindings.clone();
            let _ = bindings.close_menus.call0(&JsValue::NULL);
            if let Some(first_tool) = first_tool.dyn_ref::<HtmlElement>() {
                first_tool.click();
            }
        });
    }
    {
        let weak = rc.borrow().weak.clone();
        let head_for_key = head.clone();
        let head_in_listener = head_for_key.clone();
        let path = path.clone();
        on_keydown(&head_for_key, &weak, move |rc, event| {
            let target = event
                .target()
                .and_then(|target| target.dyn_into::<Element>().ok());
            if (event.key() == "Enter" || event.key() == " ")
                && target.as_ref().is_some_and(|target| {
                    target.is_same_node(Some(head_in_listener.unchecked_ref::<web_sys::Node>()))
                })
            {
                event.prevent_default();
                toggle_project(rc, path.clone());
            }
        });
    }
    head
}

fn project_menu_rows(rc: &Rc<RefCell<Inner>>, project: &JsValue) -> Array {
    let rows = Array::new();
    let weak = rc.borrow().weak.clone();
    let path = field(project, "path").unwrap_or(JsValue::UNDEFINED);
    let missing = truthy_prop(project, "missing");
    if !missing {
        let weak = weak.clone();
        let path = path.clone();
        rows.push(&action_row("New conversation here", move || {
            if let Some(rc) = weak.upgrade() {
                open_folder_guarded(&rc, path.clone());
            }
        }));
    }
    let path_string = path
        .as_string()
        .unwrap_or_else(|| String::from("No project"));
    {
        let weak = weak.clone();
        let copy_path = path_string.clone();
        rows.push(&action_row("Copy its path", move || {
            if let Some(rc) = weak.upgrade() {
                let bindings = rc.borrow().bindings.clone();
                let _ = bindings.copy.call2(
                    &JsValue::NULL,
                    &JsValue::from_str(&copy_path),
                    &JsValue::from_str("path copied"),
                );
            }
        }));
    }
    let archived = number_prop(project, "archived");
    if archived > 0.0 {
        let weak = weak.clone();
        let project = project.clone();
        rows.push(&action_row(
            &format!("Archived sessions ({}…)…", archived as i64),
            move || {
                if let Some(rc) = weak.upgrade() {
                    show_archived_guarded(&rc, project.clone());
                }
            },
        ));
    }
    rows.push(&JsValue::from_str("-"));
    {
        let weak = weak.clone();
        let project = project.clone();
        rows.push(&danger_row("Remove from the sidebar", move || {
            if let Some(rc) = weak.upgrade() {
                spawn_task(&rc, remove_project_task(rc.clone(), project.clone()));
            }
        }));
    }
    rows
}

fn toggle_project(rc: &Rc<RefCell<Inner>>, path: JsValue) {
    let bindings = rc.borrow().bindings.clone();
    let _ = sidebar_call(&bindings, "toggle_project", &[path]);
    read_folds(rc);
    draw_sessions(rc);
}

fn stack_heads(bindings: &Bindings) {
    let Ok(document) = bindings.document() else {
        return;
    };
    let shown: Vec<&str> = SECTIONS
        .iter()
        .copied()
        .filter(|id| {
            document
                .get_element_by_id(id)
                .is_some_and(|section| !section.has_attribute("hidden"))
        })
        .collect();
    for id in SECTIONS {
        let Ok(Some(section)) = document.query_selector(&format!("#{id}")) else {
            continue;
        };
        let Ok(Some(head)) = section.query_selector(".side-head") else {
            continue;
        };
        let at = shown.iter().position(|shown| *shown == id).unwrap_or(0);
        let below = shown.len().saturating_sub(1).saturating_sub(at);
        if let Some(head) = head.dyn_ref::<HtmlElement>() {
            let _ = head.style().set_property("--above", &at.to_string());
            let _ = head.style().set_property("--below", &below.to_string());
        }
    }
}

fn stuck(bindings: &Bindings, id: &str) -> &'static str {
    let Ok(document) = bindings.document() else {
        return "";
    };
    let Ok(Some(section)) = document.query_selector(&format!("#{id}")) else {
        return "";
    };
    if section.has_attribute("hidden") {
        return "";
    }
    let Ok(Some(head)) = section.query_selector(".side-head") else {
        return "";
    };
    let Ok(Some(mark)) = section.query_selector(".side-mark") else {
        return "";
    };
    let at = head.get_bounding_client_rect().top();
    let natural = mark.get_bounding_client_rect().bottom();
    if natural > at + 1.0 {
        "bottom"
    } else if natural < at - 1.0 {
        "top"
    } else {
        ""
    }
}

fn mark_stuck(bindings: &Bindings) {
    let Ok(document) = bindings.document() else {
        return;
    };
    for id in SECTIONS {
        let Ok(Some(section)) = document.query_selector(&format!("#{id}")) else {
            continue;
        };
        if section.has_attribute("hidden") {
            continue;
        }
        let Ok(Some(head)) = section.query_selector(".side-head") else {
            continue;
        };
        let where_ = stuck(bindings, id);
        let _ = head
            .class_list()
            .toggle_with_force("stuck-top", where_ == "top");
        let _ = head
            .class_list()
            .toggle_with_force("stuck-bottom", where_ == "bottom");
    }
}

fn setup_section(rc: &Rc<RefCell<Inner>>, id: &str) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let document = bindings.document()?;
    let section = by_id(&bindings, id)?;
    let root = by_id(&bindings, "sessions")?;
    let head = section
        .query_selector(".side-head")?
        .ok_or_else(|| JsValue::from_str("sidebar: no section head"))?;
    let mark = widget(&document, "div", "side-mark", None);
    if let Some(parent) = head.parent_node() {
        parent.insert_before(&mark, Some(&head))?;
    }
    if let Some(title) = head.query_selector("h2")?
        && let Some(chev) = icon(&bindings, "chev")
    {
        insert_after(&title, &chev);
    }
    let _ = head.set_attribute("role", "button");
    let _ = head.set_attribute("tabindex", "0");
    {
        let weak = rc.borrow().weak.clone();
        let head_for_click = head.clone();
        let id = id.to_owned();
        on_click_event(&head_for_click, &weak, move |rc, event| {
            let tools = event
                .target()
                .and_then(|target| target.dyn_into::<Element>().ok())
                .and_then(|target| target.closest(".side-tools").ok().flatten());
            if tools.is_none() {
                section_act(rc, &id);
            }
        });
    }
    {
        let weak = rc.borrow().weak.clone();
        let head_for_key = head.clone();
        let head_in_listener = head_for_key.clone();
        let id = id.to_owned();
        on_keydown(&head_for_key, &weak, move |rc, event| {
            let target = event
                .target()
                .and_then(|target| target.dyn_into::<Element>().ok());
            if (event.key() == "Enter" || event.key() == " ")
                && target.as_ref().is_some_and(|target| {
                    target.is_same_node(Some(head_in_listener.unchecked_ref::<web_sys::Node>()))
                })
            {
                event.prevent_default();
                section_act(rc, &id);
            }
        });
    }
    let folded = rc.borrow().sections.contains(id);
    let _ = section.class_list().toggle_with_force("folded", folded);
    let _ = head.set_attribute("aria-expanded", if folded { "false" } else { "true" });
    let _ = root;
    Ok(())
}

fn section_folded(rc: &Rc<RefCell<Inner>>, id: &str) -> bool {
    rc.borrow().sections.contains(id)
}

fn fold_section(rc: &Rc<RefCell<Inner>>, id: &str, folded: bool) {
    let bindings = rc.borrow().bindings.clone();
    let (folds, unfolded, sections) = {
        let inner = rc.borrow();
        (
            inner.folded.clone(),
            inner.unfolded.clone(),
            inner.sections.clone(),
        )
    };
    push_folds(&bindings, &folds, &unfolded, &sections);
    let _ = sidebar_call(
        &bindings,
        "set_section_folded",
        &[JsValue::from_str(id), JsValue::from_bool(folded)],
    );
    read_folds(rc);
    if let Ok(section) = by_id(&bindings, id) {
        let _ = section.class_list().toggle_with_force("folded", folded);
        if let Ok(Some(head)) = section.query_selector(".side-head") {
            let _ = head.set_attribute("aria-expanded", if folded { "false" } else { "true" });
        }
    }
}

fn section_act(rc: &Rc<RefCell<Inner>>, id: &str) {
    // A click on the section's tools is the tool's, not the head's.
    let _ = rc;
    let bindings = rc.borrow().bindings.clone();
    let where_ = stuck(&bindings, id);
    if !where_.is_empty() {
        if section_folded(rc, id) {
            fold_section(rc, id, false);
        }
        let Ok(section) = by_id(&bindings, id) else {
            return;
        };
        let Ok(Some(head)) = section.query_selector(".side-head") else {
            return;
        };
        let above = head
            .dyn_ref::<HtmlElement>()
            .and_then(|head| head.style().get_property_value("--above").ok())
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.0);
        let offset = section
            .query_selector(".side-mark")
            .ok()
            .flatten()
            .map(|mark| mark.get_bounding_client_rect().bottom())
            .unwrap_or(0.0)
            - by_id(&bindings, "sessions")
                .map(|root| root.get_bounding_client_rect().top())
                .unwrap_or(0.0);
        let head_height = head
            .dyn_ref::<HtmlElement>()
            .map(HtmlElement::offset_height)
            .unwrap_or(0) as f64;
        let Ok(root) = by_id(&bindings, "sessions") else {
            return;
        };
        scroll_sessions_to(
            &bindings,
            root.scroll_top() as f64 + offset - above * head_height,
        );
    } else {
        fold_section(rc, id, !section_folded(rc, id));
    }
    mark_stuck(&bindings);
}

fn draw_activity(rc: &Rc<RefCell<Inner>>, bindings: &Bindings, overview: &JsValue) {
    let mut ids: HashSet<String> = HashSet::new();
    let mut busy = false;
    let mut sessions = flatten_sessions(&groups_of(overview));
    sessions.extend(field(overview, "pinned").map(array_of).unwrap_or_default());
    for session in sessions {
        let id = string_prop(&session, "id").unwrap_or_default();
        if truthy_prop(&session, "busy")
            || sidebar_bool(bindings, "updated_since_seen", &[JsValue::from_str(&id)])
        {
            ids.insert(id);
        }
        busy |= truthy_prop(&session, "busy");
    }
    let Ok(link) = by_id(bindings, "inbox") else {
        return;
    };
    let badge = match link.query_selector(".badge") {
        Ok(Some(badge)) => badge,
        _ => {
            let badge = widget(
                &bindings.document().expect("a document"),
                "span",
                "badge",
                None,
            );
            let _ = link.append_child(&badge);
            badge
        }
    };
    badge.set_text_content(Some(&if ids.len() > 99 {
        "99+".to_owned()
    } else {
        ids.len().to_string()
    }));
    set_hidden(&badge, ids.is_empty());
    let _ = link
        .class_list()
        .toggle_with_force("quiet-nav", ids.is_empty());
    let _ = link.class_list().toggle_with_force("live", busy);
    let _ = link
        .class_list()
        .toggle_with_force("unread", !busy && !ids.is_empty());
    let _ = rc;
}

fn search_now(rc: &Rc<RefCell<Inner>>, on: bool) {
    let bindings = rc.borrow().bindings.clone();
    let Ok(find) = find_element(&bindings) else {
        return;
    };
    if on {
        if let Some(parent) = find
            .parent_node()
            .and_then(|node| node.dyn_into::<HtmlElement>().ok())
        {
            parent.set_hidden(false);
        }
        if let Ok(app) = by_id(&bindings, "app") {
            let _ = app.class_list().add_1("nav");
        }
        draw_side_buttons(rc);
        let _ = find.focus();
        find.select();
        return;
    }
    if let Some(parent) = find
        .parent_node()
        .and_then(|node| node.dyn_into::<HtmlElement>().ok())
    {
        parent.set_hidden(true);
    }
    find.set_value("");
    set_view(&bindings, "filter", &JsValue::from_str(""));
    draw_sessions(rc);
}

async fn search_task(rc: Rc<RefCell<Inner>>, q: String) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let path = bindings
        .with_cwd
        .call1(
            &JsValue::NULL,
            &JsValue::from_str(&format!("/api/search?q={}", encode(&q))),
        )
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_else(|| format!("/api/search?q={}", encode(&q)));
    let found = await_promise(
        bindings
            .api
            .call1(&JsValue::NULL, &JsValue::from_str(&path)),
    )
    .await?;
    let filter = string_prop(&bindings.view, "filter")
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if filter != q {
        return Ok(());
    }
    let object = Object::new();
    let _ = Reflect::set(&object, &JsValue::from_str("q"), &JsValue::from_str(&q));
    let _ = Reflect::set(
        &object,
        &JsValue::from_str("hits"),
        &field(&found, "hits").unwrap_or_else(|_| Array::new().into()),
    );
    let _ = Reflect::set(
        &object,
        &JsValue::from_str("projects"),
        &field(&found, "projects").unwrap_or_else(|_| Array::new().into()),
    );
    set_view(&bindings, "found", &object.into());
    draw_sessions(&rc);
    Ok(())
}

fn open_folder_guarded(rc: &Rc<RefCell<Inner>>, folder: JsValue) {
    spawn_task(rc, {
        let rc = rc.clone();
        async move { open_folder_task(rc, folder).await }
    });
}

async fn open_folder_task(rc: Rc<RefCell<Inner>>, folder: JsValue) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let load = {
        let mut inner = rc.borrow_mut();
        inner.folder_load += 1;
        inner.folder_load
    };
    let _ = bindings.clear_session.call0(&JsValue::NULL);
    let input = bindings
        .document()?
        .get_element_by_id("input")
        .ok_or_else(|| JsValue::from_str("sidebar: no message input"))?
        .dyn_into::<HtmlTextAreaElement>()
        .map_err(|_| JsValue::from_str("sidebar: the message input is not a textarea"))?;
    let shown = input.value();
    let promise: Promise =
        future_to_promise(load_overview_task(rc.clone(), folder, None)).unchecked_into();
    set_view(&bindings, "opening", &promise.clone().into());
    let outcome = JsFuture::from(promise.clone()).await;
    if Object::is(&view_value(&bindings, "opening"), promise.as_ref()) {
        set_view(&bindings, "opening", &JsValue::NULL);
    }
    let _ = outcome?;
    if load != rc.borrow().folder_load {
        return Ok(());
    }
    if bindings.desktop.is_truthy()
        && let Ok(remember) = field(&bindings.desktop, "rememberFolder")
        && remember.is_truthy()
        && let Ok(remember) = remember.dyn_into::<Function>()
    {
        let _ = remember.call1(&JsValue::NULL, &view_value(&bindings, "cwd"));
    }
    if bindings.view_truthy("session") || bindings.view_truthy("sending") {
        return Ok(());
    }
    let typed = (input.value() != shown).then(|| input.value());
    let _ = bindings.clear_session.call1(&JsValue::NULL, &JsValue::TRUE);
    if let Some(typed) = typed {
        let _ = bindings
            .set_input
            .call1(&JsValue::NULL, &JsValue::from_str(&typed));
    }
    Ok(())
}

async fn add_project_task(rc: Rc<RefCell<Inner>>, folder: JsValue) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let picked = if folder.is_truthy() {
        folder
    } else if bindings.desktop.is_truthy() {
        let pick = field(&bindings.desktop, "pickFolder")?.dyn_into::<Function>()?;
        await_promise(Ok(pick.call0(&bindings.desktop)?)).await?
    } else {
        let options = Object::new();
        let _ = Reflect::set(
            &options,
            &JsValue::from_str("action"),
            &JsValue::from_str("Add"),
        );
        await_promise(bindings.ask_text.call4(
            &JsValue::NULL,
            &JsValue::from_str("Add a project"),
            &JsValue::from_str("A folder on this machine to work in, as a path."),
            &JsValue::from_str(&string_prop(&bindings.view, "cwd").unwrap_or_default()),
            &options.into(),
        ))
        .await?
    };
    if !picked.is_truthy() {
        return Ok(());
    }
    let body = Object::new();
    let _ = Reflect::set(&body, &JsValue::from_str("path"), &picked);
    let data = await_promise(bindings.api.call2(
        &JsValue::NULL,
        &JsValue::from_str("/api/projects"),
        &body.into(),
    ))
    .await?;
    let path = field(&data, "path")?;
    open_folder_task(rc, path).await
}

async fn remove_project_task(rc: Rc<RefCell<Inner>>, project: JsValue) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let path = field(&project, "path").unwrap_or(JsValue::UNDEFINED);
    let body = Object::new();
    let _ = Reflect::set(&body, &JsValue::from_str("path"), &path);
    let _ = Reflect::set(&body, &JsValue::from_str("remove"), &JsValue::TRUE);
    await_promise(bindings.api.call2(
        &JsValue::NULL,
        &JsValue::from_str("/api/projects"),
        &body.into(),
    ))
    .await?;
    let overview = bindings.overview();
    let next = groups_of(&overview).iter().find(|group| {
        let other = field(group, "path").unwrap_or(JsValue::UNDEFINED);
        !Object::is(&other, &path) && !truthy_prop(group, "missing")
    });
    let cwd = view_value(&bindings, "cwd");
    if !Object::is(&path, &cwd) {
        load_overview_task(rc.clone(), JsValue::UNDEFINED, None).await?;
    } else if let Some(next) = next {
        let next_path = field(&next, "path").unwrap_or(JsValue::UNDEFINED);
        open_folder_task(rc.clone(), next_path).await?;
    } else {
        let _ = bindings.toast.call1(
            &JsValue::NULL,
            &JsValue::from_str("this is the folder Freehand was opened in: it stays"),
        );
        return Ok(());
    }
    let _ = bindings.toast.call1(
        &JsValue::NULL,
        &JsValue::from_str("removed from the sidebar; its sessions are kept"),
    );
    Ok(())
}

async fn show_archived_task(rc: Rc<RefCell<Inner>>, project: JsValue) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let path = field(&project, "path").unwrap_or(JsValue::UNDEFINED);
    let path_text = path.as_string();
    let uri = match &path_text {
        None => "/api/archived?no_project=1".to_owned(),
        Some(path) => format!("/api/archived?path={}", encode(path)),
    };
    let data = await_promise(bindings.api.call1(&JsValue::NULL, &JsValue::from_str(&uri))).await?;
    let hits = field(&data, "hits").map(array_of).unwrap_or_default();
    let title = match &path_text {
        None => "Archived conversations".to_owned(),
        Some(_) => format!(
            "Archived in {}",
            string_prop(&project, "name").unwrap_or_default()
        ),
    };
    let options = Array::new();
    for hit in &hits {
        let option = Object::new();
        let _ = Reflect::set(
            &option,
            &JsValue::from_str("value"),
            &field(hit, "id").unwrap_or(JsValue::UNDEFINED),
        );
        let label = string_prop(hit, "title")
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "(no title)".to_owned());
        let _ = Reflect::set(
            &option,
            &JsValue::from_str("label"),
            &JsValue::from_str(&label),
        );
        let updated = JsValue::from_f64(number_prop(hit, "updated"));
        let detail = bindings.when.call1(&JsValue::NULL, &updated).ok();
        let _ = Reflect::set(
            &option,
            &JsValue::from_str("detail"),
            &detail.unwrap_or(JsValue::UNDEFINED),
        );
        options.push(&option);
    }
    let picked = await_promise(bindings.choose.call3(
        &JsValue::NULL,
        &JsValue::from_str(&title),
        &JsValue::from_str("Open one, then Unarchive it from its menu to list it again."),
        &options.into(),
    ))
    .await?;
    if let Some(id) = picked.as_string().filter(|id| !id.is_empty()) {
        await_promise(
            bindings
                .open_session
                .call1(&JsValue::NULL, &JsValue::from_str(&id)),
        )
        .await?;
    }
    Ok(())
}

fn show_archived_guarded(rc: &Rc<RefCell<Inner>>, project: JsValue) {
    spawn_task(rc, {
        let rc = rc.clone();
        async move { show_archived_task(rc, project).await }
    });
}

// ---- the project picker ---------------------------------------------------------------------------------------------

struct Picker {
    projects: Vec<JsValue>,
    shown: Vec<JsValue>,
    at: i32,
    list: Element,
    search: HtmlInputElement,
}

fn picker_mark(picker: &Picker) {
    let Ok(buttons) = picker.list.query_selector_all("button") else {
        return;
    };
    for index in 0..buttons.length() {
        if let Some(button) = buttons
            .item(index)
            .and_then(|node| node.dyn_into::<Element>().ok())
        {
            let on = index as i32 == picker.at;
            let _ = button.class_list().toggle_with_force("on", on);
            if on {
                scroll_into_view_nearest(&button);
            }
        }
    }
}

fn picker_draw(rc: &Rc<RefCell<Inner>>, picker: &Rc<RefCell<Picker>>) {
    let bindings = rc.borrow().bindings.clone();
    let document = match bindings.document() {
        Ok(document) => document,
        Err(_) => return,
    };
    let q = picker.borrow().search.value().trim().to_lowercase();
    let projects = picker.borrow().projects.clone();
    let shown: Vec<JsValue> = projects
        .into_iter()
        .filter(|project| {
            if q.is_empty() {
                return true;
            }
            let haystack = format!(
                "{} {}",
                string_prop(project, "name").unwrap_or_default(),
                string_prop(project, "path").unwrap_or_default()
            )
            .to_lowercase();
            haystack.contains(&q)
        })
        .collect();
    {
        let picker_state = picker.borrow();
        picker_state.list.set_inner_html("");
        for (index, project) in shown.iter().enumerate() {
            let current = Object::is(
                &field(project, "path").unwrap_or(JsValue::UNDEFINED),
                &view_value(&bindings, "cwd"),
            );
            let no_project = field(project, "path").is_ok_and(|path| path.is_null());
            let mut class = String::new();
            if current {
                class.push_str("current");
            }
            if no_project {
                class.push(' ');
                class.push_str("loose");
            }
            let row = button(&document, &class, "");
            row.set_tab_index(-1);
            let _ = row.set_attribute("role", "option");
            let _ = row.set_attribute("aria-selected", if current { "true" } else { "false" });
            row.set_title(&if no_project {
                "Each conversation has its own local folder".to_owned()
            } else {
                string_prop(project, "path").unwrap_or_default()
            });
            if let Some(folder) = icon(&bindings, "folder") {
                let _ = row.append_child(&folder);
            }
            let text = widget(&document, "span", "project-text", None);
            let label = if no_project {
                "Conversation".to_owned()
            } else {
                string_prop(project, "name").unwrap_or_default()
            };
            let _ = text.append_child(&widget(&document, "span", "menu-label", Some(&label)));
            let hint = if no_project {
                "Its own folder".to_owned()
            } else {
                bindings
                    .short
                    .call1(
                        &JsValue::NULL,
                        &field(project, "path").unwrap_or(JsValue::UNDEFINED),
                    )
                    .ok()
                    .and_then(|value| value.as_string())
                    .unwrap_or_default()
            };
            let _ = text.append_child(&widget(&document, "span", "overview-hint", Some(&hint)));
            let _ = row.append_child(&text);
            if current && let Some(check) = icon(&bindings, "check") {
                let _ = row.append_child(&check);
            }
            let weak = rc.borrow().weak.clone();
            let project_for_click = project.clone();
            on_click(&row, &weak, move |rc| {
                let bindings = rc.borrow().bindings.clone();
                let _ = bindings.close_menus.call0(&JsValue::NULL);
                open_folder_guarded(
                    rc,
                    field(&project_for_click, "path").unwrap_or(JsValue::UNDEFINED),
                );
            });
            {
                let picker_for_move = Rc::downgrade(picker);
                let index = index as i32;
                let listener = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                    if let Some(picker) = picker_for_move.upgrade()
                        && picker.borrow().at != index
                    {
                        picker.borrow_mut().at = index;
                        picker_mark(&picker.borrow());
                    }
                });
                let _ = row.add_event_listener_with_callback(
                    "pointermove",
                    listener.as_ref().unchecked_ref(),
                );
                listener.forget();
            }
            let _ = picker_state.list.append_child(row.as_ref());
        }
    }
    {
        let mut picker = picker.borrow_mut();
        picker.shown = shown;
        picker.at = if q.is_empty() {
            let cwd = view_value(&bindings, "cwd");
            picker
                .shown
                .iter()
                .position(|project| {
                    Object::is(&field(project, "path").unwrap_or(JsValue::UNDEFINED), &cwd)
                })
                .map(|index| index as i32)
                .unwrap_or(-1)
        } else if picker.shown.is_empty() {
            -1
        } else {
            0
        };
    }
    {
        let picker = picker.borrow();
        if picker.shown.is_empty() {
            let _ = picker.list.append_child(&widget(
                &document,
                "p",
                "empty",
                Some("No project matches"),
            ));
        }
        picker_mark(&picker);
    }
}

fn pick_project(rc: &Rc<RefCell<Inner>>, anchor: Element) -> JsValue {
    let bindings = rc.borrow().bindings.clone();
    let closed = bindings
        .toggle_menu_closed
        .call1(&JsValue::NULL, anchor.as_ref())
        .is_ok_and(|value| value.is_truthy());
    if closed {
        return JsValue::UNDEFINED;
    }
    let _ = bindings.close_menus.call0(&JsValue::NULL);
    set_view(&bindings, "menuFrom", anchor.as_ref());
    let _ = anchor.set_attribute("aria-expanded", "true");
    let overview = bindings.overview();
    let projects: Vec<JsValue> = groups_of(&overview)
        .iter()
        .filter(|project| !truthy_prop(project, "missing"))
        .collect();
    let document = bindings.document().expect("the page has a document");
    let pop = widget(&document, "div", "pop projects-menu", None);
    let _ = pop.set_attribute("role", "dialog");
    let _ = pop.set_attribute("aria-label", "Choose a project");
    let _ = pop.set_attribute("tabindex", "-1");
    let search = widget(&document, "input", "", None)
        .dyn_into::<HtmlInputElement>()
        .expect("an input");
    search.set_type("search");
    search.set_placeholder("Search projects");
    let _ = search.set_attribute("aria-label", "Search projects");
    search.set_autocomplete("off");
    let list = widget(&document, "div", "project-list", None);
    let _ = list.set_attribute("role", "listbox");
    let _ = list.set_attribute("aria-label", "Projects");
    let add = button(&document, "project-add", "");
    if let Some(plus) = icon(&bindings, "plus") {
        let _ = add.append_child(&plus);
    }
    let _ = add.append_child(&widget(
        &document,
        "span",
        "menu-label",
        Some("Add a project…"),
    ));
    {
        let weak = rc.borrow().weak.clone();
        let add_for_click: Element = add.clone().into();
        on_click(&add_for_click, &weak, move |rc| {
            let bindings = rc.borrow().bindings.clone();
            let _ = bindings.close_menus.call0(&JsValue::NULL);
            spawn_task(rc, add_project_task(rc.clone(), JsValue::UNDEFINED));
        });
    }
    let picker = Rc::new(RefCell::new(Picker {
        projects,
        shown: Vec::new(),
        at: -1,
        list: list.clone(),
        search: search.clone(),
    }));
    rc.borrow_mut().picker = Some(picker.clone());
    {
        let weak = rc.borrow().weak.clone();
        let picker_for_input = Rc::downgrade(&picker);
        let listener = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            if let (Some(rc), Some(picker)) = (weak.upgrade(), picker_for_input.upgrade()) {
                picker_draw(&rc, &picker);
            }
        });
        let _ = search.add_event_listener_with_callback("input", listener.as_ref().unchecked_ref());
        listener.forget();
    }
    {
        let weak = rc.borrow().weak.clone();
        let picker_for_keys = Rc::downgrade(&picker);
        let listener = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
            if event.is_composing() {
                return;
            }
            let Some(rc) = weak.upgrade() else {
                return;
            };
            let Some(picker) = picker_for_keys.upgrade() else {
                return;
            };
            let key = event.key();
            if key == "ArrowDown" || key == "ArrowUp" {
                event.prevent_default();
                let mut picker = picker.borrow_mut();
                if !picker.shown.is_empty() {
                    let length = picker.shown.len() as i32;
                    let at = picker.at;
                    picker.at =
                        (at + if key == "ArrowDown" {
                            1
                        } else {
                            length - 1 + if at < 0 { 1 } else { 0 }
                        }) % length;
                    picker_mark(&picker);
                }
            } else if key == "Enter"
                && {
                    let picker = picker.borrow();
                    picker.at >= 0 && picker.shown.get(picker.at as usize).is_some()
                }
                && !event
                    .target()
                    .and_then(|target| target.dyn_into::<Element>().ok())
                    .and_then(|target| target.closest(".project-add").ok().flatten())
                    .is_some()
            {
                event.prevent_default();
                let path = {
                    let picker = picker.borrow();
                    picker
                        .shown
                        .get(picker.at as usize)
                        .cloned()
                        .and_then(|project| field(&project, "path").ok())
                };
                if let Some(path) = path {
                    let bindings = rc.borrow().bindings.clone();
                    let _ = bindings.close_menus.call0(&JsValue::NULL);
                    open_folder_guarded(&rc, path);
                }
            }
        });
        let _ = pop.add_event_listener_with_callback("keydown", listener.as_ref().unchecked_ref());
        listener.forget();
    }
    let searchable = picker.borrow().projects.len() > 6;
    if searchable {
        let _ = pop.append_child(&search);
    }
    let _ = pop.append_child(&list);
    let _ = pop.append_child(&add);
    picker_draw(rc, &picker);
    if let Some(body) = document.body() {
        let _ = body.append_child(&pop);
    }
    let window = bindings.document().ok().and_then(|_| web_sys::window());
    let (viewport_width, viewport_height) = window
        .as_ref()
        .map(|window| {
            (
                window
                    .inner_width()
                    .ok()
                    .and_then(|value| value.as_f64())
                    .unwrap_or(0.0),
                window
                    .inner_height()
                    .ok()
                    .and_then(|value| value.as_f64())
                    .unwrap_or(0.0),
            )
        })
        .unwrap_or((0.0, 0.0));
    let box_ = anchor.get_bounding_client_rect();
    let pop_width = pop
        .dyn_ref::<HtmlElement>()
        .map(HtmlElement::offset_width)
        .unwrap_or(0) as f64;
    let pop_height = pop
        .dyn_ref::<HtmlElement>()
        .map(HtmlElement::offset_height)
        .unwrap_or(0) as f64;
    let list_height = list
        .dyn_ref::<HtmlElement>()
        .map(HtmlElement::scroll_height)
        .unwrap_or(0) as f64;
    let layout = app_ui::project_layout(
        box_.left(),
        box_.top(),
        box_.width(),
        box_.height(),
        pop_width,
        pop_height,
        list_height,
        viewport_width,
        viewport_height,
    );
    if let Some(list) = list.dyn_ref::<HtmlElement>() {
        let _ = list
            .style()
            .set_property("max-height", &format!("{}px", layout.max_height));
    }
    if let Some(pop) = pop.dyn_ref::<HtmlElement>() {
        let style = pop.style();
        let _ = style.set_property("left", &format!("{}px", layout.left));
        let _ = style.set_property("top", &format!("{}px", layout.top));
        let _ = style.set_property(
            "transform-origin",
            &format!(
                "{}px {}",
                layout.origin_x.round(),
                if layout.below { "top" } else { "bottom" }
            ),
        );
    }
    picker_mark(&picker.borrow());
    let focus: Element = if searchable {
        JsValue::from(search.clone()).unchecked_into::<Element>()
    } else {
        pop.clone()
    };
    focus_without_scroll(&focus);
    let _ = bindings
        .watch_menu
        .call2(&JsValue::NULL, pop.as_ref(), anchor.as_ref());
    JsValue::from(pop)
}

// ---- the sidebar's box and its buttons ------------------------------------------------------------------------------

fn side_over(bindings: &Bindings) -> bool {
    let width = window()
        .and_then(|window| window.inner_width())
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or(0.0);
    width <= 1000.0
        || (by_id(bindings, "app")
            .ok()
            .is_some_and(|app| app.class_list().contains("drawer"))
            && width <= 1320.0)
}

fn draw_side_buttons(rc: &Rc<RefCell<Inner>>) {
    let bindings = rc.borrow().bindings.clone();
    let Ok(app) = by_id(&bindings, "app") else {
        return;
    };
    let docked = !side_over(&bindings);
    let hidden = docked && app.class_list().contains("noside");
    let overlay = !docked && app.class_list().contains("nav");
    let side_hidden = if docked { hidden } else { !overlay };
    let Ok(side) = by_id(&bindings, "side") else {
        return;
    };
    let focus_was_inside = bindings
        .document()
        .ok()
        .and_then(|document| document.active_element())
        .is_some_and(|active| side.contains(Some(active.as_ref())));
    set_inert(&side, side_hidden);
    let _ = side.set_attribute("aria-hidden", if side_hidden { "true" } else { "false" });
    if let Ok(main) = bindings.document().and_then(|document| {
        document
            .query_selector("main")
            .ok()
            .flatten()
            .ok_or_else(|| JsValue::from_str("sidebar: no main"))
    }) {
        set_inert(&main, overlay);
    }
    if let Ok(drawer) = by_id(&bindings, "drawer") {
        set_inert(&drawer, overlay);
    }
    let dialog_open = bindings
        .document()
        .ok()
        .and_then(|document| document.get_element_by_id("dialog"))
        .and_then(|dialog| dialog.dyn_into::<web_sys::HtmlDialogElement>().ok())
        .is_some_and(|dialog| dialog.open());
    if side_hidden
        && focus_was_inside
        && !dialog_open
        && let Ok(menu) = by_id(&bindings, "menu")
    {
        focus_without_scroll(&menu);
    }
    if let Ok(hide) = by_id(&bindings, "hide-side") {
        set_title(
            &hide,
            &if docked {
                format!("Hide the sidebar ({}B)", bindings.mod_key)
            } else {
                "Close the sidebar".to_owned()
            },
        );
    }
    if let Ok(menu) = by_id(&bindings, "menu") {
        let label = if hidden {
            format!("Show the sidebar ({}B)", bindings.mod_key)
        } else {
            "Sessions".to_owned()
        };
        set_title(&menu, &label);
        let _ = menu.set_attribute("aria-label", &label);
        let expanded = if docked {
            !hidden
        } else {
            app.class_list().contains("nav")
        };
        let _ = menu.set_attribute("aria-expanded", if expanded { "true" } else { "false" });
    }
}

fn toggle_side(rc: &Rc<RefCell<Inner>>) {
    let bindings = rc.borrow().bindings.clone();
    let Ok(app) = by_id(&bindings, "app") else {
        return;
    };
    if side_over(&bindings) {
        let _ = app.class_list().toggle("nav");
    } else {
        let hide = !app.class_list().contains("noside");
        let _ = app.class_list().toggle_with_force("noside", hide);
        keep_value(&bindings, "noside", &JsValue::from_bool(hide));
        if let Ok(side) = by_id(&bindings, "side") {
            let _ = side.class_list().toggle_with_force("entering", !hide);
            if !hide && let Ok(window) = window() {
                let side_for_timer = side.clone();
                let listener = Closure::once(move || {
                    let _ = side_for_timer.class_list().remove_1("entering");
                });
                let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                    listener.as_ref().unchecked_ref(),
                    320,
                );
                listener.forget();
            }
        }
    }
    draw_side_buttons(rc);
    if side_over(&bindings)
        && app.class_list().contains("nav")
        && let Ok(quick) = by_id(&bindings, "quick")
    {
        focus_without_scroll(&quick);
    }
}

// ---- install --------------------------------------------------------------------------------------------------------

fn install(rc: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let weak = rc.borrow().weak.clone();
    for (id, name) in [
        ("menu", "menu"),
        ("hide-side", "side"),
        ("add-project", "plus"),
        ("new-conversation", "plus"),
    ] {
        if let Ok(element) = by_id(&bindings, id)
            && let Some(icon) = icon(&bindings, name)
        {
            let _ = element.append_child(&icon);
        }
    }
    for id in SECTIONS {
        setup_section(rc, id)?;
    }
    if let Ok(sessions) = by_id(&bindings, "sessions") {
        let weak_for_scroll = weak.clone();
        let listener = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            if let Some(rc) = weak_for_scroll.upgrade() {
                let bindings = rc.borrow().bindings.clone();
                mark_stuck(&bindings);
            }
        });
        let _ =
            sessions.add_event_listener_with_callback("scroll", listener.as_ref().unchecked_ref());
        listener.forget();
        let weak_for_resize = weak.clone();
        let callback = Closure::<dyn FnMut()>::new(move || {
            if let Some(rc) = weak_for_resize.upgrade() {
                let bindings = rc.borrow().bindings.clone();
                mark_stuck(&bindings);
            }
        });
        let observer = ResizeObserver::new(callback.as_ref().unchecked_ref())?;
        observer.observe(&sessions);
        rc.borrow_mut().observer = Some((observer, callback));
    }
    if let Ok(menu) = by_id(&bindings, "menu") {
        let weak = weak.clone();
        on_click(&menu, &weak, toggle_side);
    }
    if let Ok(hide) = by_id(&bindings, "hide-side") {
        let weak = weak.clone();
        on_click(&hide, &weak, |rc| {
            let bindings = rc.borrow().bindings.clone();
            if side_over(&bindings) {
                if let Ok(app) = by_id(&bindings, "app") {
                    let _ = app.class_list().remove_1("nav");
                }
                draw_side_buttons(rc);
            } else {
                toggle_side(rc);
            }
        });
    }
    if let Ok(scrim) = by_id(&bindings, "scrim") {
        let weak = weak.clone();
        on_click(&scrim, &weak, |rc| {
            let bindings = rc.borrow().bindings.clone();
            if by_id(&bindings, "app")
                .ok()
                .is_some_and(|app| app.class_list().contains("nav"))
            {
                if let Ok(app) = by_id(&bindings, "app") {
                    let _ = app.class_list().remove_1("nav");
                }
                draw_side_buttons(rc);
            } else {
                let _ = bindings.close_drawer.call0(&JsValue::NULL);
            }
        });
    }
    if let Ok(add) = by_id(&bindings, "add-project") {
        let weak = weak.clone();
        on_click(&add, &weak, |rc| {
            spawn_task(rc, add_project_task(rc.clone(), JsValue::UNDEFINED));
        });
    }
    if let Ok(conversation) = by_id(&bindings, "new-conversation") {
        let weak = weak.clone();
        on_click(&conversation, &weak, |rc| {
            let bindings = rc.borrow().bindings.clone();
            if let Ok(app) = by_id(&bindings, "app") {
                let _ = app.class_list().remove_1("nav");
            }
            draw_side_buttons(rc);
            open_folder_guarded(rc, JsValue::NULL);
        });
    }
    if let Ok(window) = window() {
        let weak = weak.clone();
        let listener = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            if let Some(rc) = weak.upgrade() {
                draw_side_buttons(&rc);
            }
        });
        let _ =
            window.add_event_listener_with_callback("resize", listener.as_ref().unchecked_ref());
        listener.forget();
    }
    install_find(rc);
    if recall_value(&bindings, "noside", JsValue::FALSE).is_truthy()
        && let Ok(app) = by_id(&bindings, "app")
    {
        let _ = app.class_list().add_1("noside");
    }
    draw_side_buttons(rc);
    Ok(())
}

fn install_find(rc: &Rc<RefCell<Inner>>) {
    let bindings = rc.borrow().bindings.clone();
    let Ok(find) = find_element(&bindings) else {
        return;
    };
    let weak = rc.borrow().weak.clone();
    {
        let weak = weak.clone();
        let listener = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let Some(rc) = weak.upgrade() else {
                return;
            };
            let bindings = rc.borrow().bindings.clone();
            let Ok(find) = find_element(&bindings) else {
                return;
            };
            let value = find.value();
            set_view(&bindings, "filter", &JsValue::from_str(&value));
            draw_sessions(&rc);
            if let Ok(window) = window()
                && find_timer(&rc) != 0
            {
                let timer = find_timer(&rc);
                window.clear_timeout_with_handle(timer);
                set_find_timer(&rc, 0);
            }
            let q = value.trim().to_lowercase();
            if q.is_empty() {
                return;
            }
            let weak = weak.clone();
            let timer = Closure::once(move || {
                if let Some(rc) = weak.upgrade() {
                    spawn_local(async move {
                        let _ = search_task(rc, q).await;
                    });
                }
            });
            if let Ok(window) = window() {
                if let Ok(handle) = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                    timer.as_ref().unchecked_ref(),
                    250,
                ) {
                    set_find_timer(&rc, handle);
                }
                timer.forget();
            }
        });
        let _ = find.add_event_listener_with_callback("input", listener.as_ref().unchecked_ref());
        listener.forget();
    }
    {
        let weak = weak.clone();
        let listener = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
            let Some(rc) = weak.upgrade() else {
                return;
            };
            let bindings = rc.borrow().bindings.clone();
            if event.key() == "Escape" {
                event.stop_propagation();
                search_now(&rc, false);
                if let Ok(input) = by_id(&bindings, "input")
                    && let Some(input) = input.dyn_ref::<HtmlElement>()
                {
                    let _ = input.focus();
                }
            } else if event.key() == "Enter" {
                event.prevent_default();
                if let Ok(sessions) = by_id(&bindings, "sessions")
                    && let Ok(Some(row)) = sessions.query_selector(".row")
                    && let Some(row) = row.dyn_ref::<HtmlElement>()
                {
                    row.click();
                }
            } else if event.key() == "ArrowDown" {
                event.prevent_default();
                if let Ok(sessions) = by_id(&bindings, "sessions")
                    && let Ok(Some(row)) = sessions.query_selector(".row")
                {
                    focus_without_scroll(&row);
                }
            }
        });
        let _ = find.add_event_listener_with_callback("keydown", listener.as_ref().unchecked_ref());
        listener.forget();
    }
    {
        let weak = weak.clone();
        let listener = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let Some(rc) = weak.upgrade() else {
                return;
            };
            let bindings = rc.borrow().bindings.clone();
            if let Ok(find) = find_element(&bindings)
                && find.value().is_empty()
            {
                search_now(&rc, false);
            }
        });
        let _ = find.add_event_listener_with_callback("blur", listener.as_ref().unchecked_ref());
        listener.forget();
    }
}

fn find_timer(rc: &Rc<RefCell<Inner>>) -> i32 {
    rc.borrow().find_timer
}

fn set_find_timer(rc: &Rc<RefCell<Inner>>, timer: i32) {
    rc.borrow_mut().find_timer = timer;
}

// ---- the module -----------------------------------------------------------------------------------------------------

#[wasm_bindgen]
pub struct Projects {
    inner: Rc<RefCell<Inner>>,
}

#[wasm_bindgen]
impl Projects {
    #[wasm_bindgen(constructor)]
    pub fn new(bindings: JsValue) -> Result<Projects, JsValue> {
        let bindings = Bindings::read(&bindings)?;
        let folded: BTreeSet<Option<String>> =
            json_string(&recall_value(&bindings, "folded", Array::new().into()))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
        let sections: BTreeSet<String> = json_string(&recall_value(
            &bindings,
            "sectionsFolded",
            Array::new().into(),
        ))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
        let inner = Inner {
            bindings,
            weak: Weak::new(),
            overview_req: 0,
            folder_load: 0,
            projects_shown: 0,
            folded,
            unfolded: BTreeSet::new(),
            sections,
            find_timer: 0,
            observer: None,
            picker: None,
        };
        let rc = Rc::new(RefCell::new(inner));
        rc.borrow_mut().weak = Rc::downgrade(&rc);
        install(&rc)?;
        Ok(Projects { inner: rc })
    }

    #[wasm_bindgen(js_name = loadOverview)]
    pub fn load_overview(&self, cwd: JsValue, current: Option<Function>) -> Promise {
        future_to_promise(load_overview_task(self.inner.clone(), cwd, current))
    }

    #[wasm_bindgen(js_name = loadCommands)]
    pub fn load_commands(&self, cwd: JsValue) -> Promise {
        let rc = self.inner.clone();
        future_to_promise(async move {
            load_commands_task(rc, cwd).await;
            Ok(JsValue::UNDEFINED)
        })
    }

    #[wasm_bindgen(js_name = sessionGroups)]
    pub fn session_groups(&self, data: JsValue) -> Array {
        groups_of(&data)
    }

    #[wasm_bindgen(js_name = drawSessions)]
    pub fn draw_sessions(&self) {
        draw_sessions(&self.inner);
    }

    #[wasm_bindgen(js_name = markSeen)]
    pub fn mark_seen(&self, id: &str, at: Option<f64>) {
        mark_seen_now(&self.inner, id, at);
    }

    #[wasm_bindgen(js_name = unmarkSeen)]
    pub fn unmark_seen(&self, id: &str, at: Option<f64>) {
        unmark_seen_now(&self.inner, id, at);
    }

    #[wasm_bindgen(js_name = drawSideButtons)]
    pub fn draw_side_buttons(&self) {
        draw_side_buttons(&self.inner);
    }

    #[wasm_bindgen(js_name = toggleSide)]
    pub fn toggle_side(&self) {
        toggle_side(&self.inner);
    }

    #[wasm_bindgen(js_name = sideOver)]
    pub fn side_over(&self) -> bool {
        let bindings = self.inner.borrow().bindings.clone();
        side_over(&bindings)
    }

    #[wasm_bindgen(js_name = search)]
    pub fn search(&self, on: bool) {
        search_now(&self.inner, on);
    }

    #[wasm_bindgen(js_name = pickProject)]
    pub fn pick_project(&self, anchor: Element) -> JsValue {
        pick_project(&self.inner, anchor)
    }

    #[wasm_bindgen(js_name = showArchived)]
    pub fn show_archived(&self, project: JsValue) {
        show_archived_guarded(&self.inner, project);
    }

    #[wasm_bindgen(js_name = flagSession)]
    pub fn flag_session(&self, id: String, name: String, on: bool, undone: Option<bool>) {
        let rc = self.inner.clone();
        spawn_task(
            &rc,
            flag_session_task(rc.clone(), id, name, on, undone.unwrap_or(false)),
        );
    }

    #[wasm_bindgen(js_name = renameSession)]
    pub fn rename_session(&self, id: String, title: JsValue) {
        let rc = self.inner.clone();
        spawn_task(&rc, rename_session_task(rc.clone(), id, title));
    }

    #[wasm_bindgen(js_name = sessionMenu)]
    pub fn session_menu(
        &self,
        id: &str,
        title: &str,
        flags: JsValue,
        anchor: Option<Element>,
        extra: JsValue,
    ) -> Array {
        let bindings = self.inner.borrow().bindings.clone();
        let document = bindings.document().expect("the page has a document");
        let anchor = anchor
            .or_else(|| document.get_element_by_id("more"))
            .unwrap_or_else(|| document.create_element("div").expect("a div"));
        session_menu_rows(&self.inner, id, title, &flags, &anchor, &extra)
    }

    #[wasm_bindgen(js_name = openFolder)]
    pub fn open_folder(&self, folder: JsValue) {
        open_folder_guarded(&self.inner, folder);
    }

    #[wasm_bindgen(js_name = newConversation)]
    pub fn new_conversation(&self) {
        let bindings = self.inner.borrow().bindings.clone();
        if let Ok(app) = by_id(&bindings, "app") {
            let _ = app.class_list().remove_1("nav");
        }
        draw_side_buttons(&self.inner);
        open_folder_guarded(&self.inner, JsValue::NULL);
    }

    #[wasm_bindgen(js_name = addProject)]
    pub fn add_project(&self, folder: JsValue) -> Promise {
        let rc = self.inner.clone();
        future_to_promise(async move {
            if let Err(error) = add_project_task(rc.clone(), folder).await {
                report_failure(&rc, error);
            }
            Ok(JsValue::UNDEFINED)
        })
    }
}
