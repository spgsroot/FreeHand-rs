//! The browser page's project panels, header tools and terminal dock.
//!
//! The classic page still owns `view`, `api`, dialogs and its conversation. This module owns what
//! `panels.js` used to implement: the workspace and Git menus, the side panel's tabs, script
//! editing and running, the terminal dock's polling and sizing, and the events that keep them in
//! step. `panels.js` passes those page bindings here and exposes the returned handle.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::{Rc, Weak};

use js_sys::{Array, Function, Object, Promise, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    ClipboardEvent, Document, Element, Event, HtmlButtonElement, HtmlElement, HtmlInputElement,
    HtmlTextAreaElement, KeyboardEvent, MouseEvent, ResizeObserver, Window,
};

use crate::panels::{self, NewWorktree, Summary, SummarySync};
use crate::terminal::{KeyEvent, Screen};
use crate::terminal_dom;
use crate::workbench_files::{self, Script};
use crate::workbench_terminal::{self, TerminalTab};
use crate::workbench_terminal_wasm::TerminalPanel;

const PANEL_TAB_KEY: &str = "freehand.panelTab";
const TERM_HEIGHT_KEY: &str = "freehand.termHeight";
const PREVIEW_URLS_KEY: &str = "freehand.previewURLs";
const EDITOR_KEY: &str = "freehand.editor";
const TERM_DEFAULT_HEIGHT: u32 = 260;

fn window() -> Result<Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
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
        .map_err(|_| JsValue::from_str(&format!("panels: {name} is not a function")))
}

fn string_prop(object: &JsValue, name: &str) -> Option<String> {
    field(object, name).ok().and_then(|value| value.as_string())
}

fn truthy_prop(object: &JsValue, name: &str) -> bool {
    field(object, name)
        .ok()
        .is_some_and(|value| value.is_truthy())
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

fn json_value<T: serde::de::DeserializeOwned>(value: &JsValue) -> Result<T, JsValue> {
    let text = js_sys::JSON::stringify(value)?;
    let text = text.as_string().unwrap_or_default();
    serde_json::from_str(&text).map_err(|error| JsValue::from_str(&format!("panels: {error}")))
}

fn value_json<T: serde::Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let text =
        serde_json::to_string(value).map_err(|error| JsValue::from_str(&error.to_string()))?;
    js_sys::JSON::parse(&text)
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
    ask_text: Function,
    confirm_dialog: Function,
    open_dialog: Function,
    toast: Function,
    guard: Function,
    recall: Function,
    keep: Function,
    plural: Function,
    short: Function,
    ensure_session: Function,
    show_changes: Function,
    close_drawer: Function,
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
            ask_text: function(value, "askText")?,
            confirm_dialog: function(value, "confirmDialog")?,
            open_dialog: function(value, "openDialog")?,
            toast: function(value, "toast")?,
            guard: function(value, "guard")?,
            recall: function(value, "recall")?,
            keep: function(value, "keep")?,
            plural: function(value, "plural")?,
            short: function(value, "short")?,
            ensure_session: function(value, "ensureSession")?,
            show_changes: function(value, "showChanges")?,
            close_drawer: function(value, "closeDrawer")?,
        })
    }
}

struct Inner {
    window: Window,
    document: Document,
    bindings: Bindings,
    weak: Weak<RefCell<Inner>>,
    workspace_button: HtmlButtonElement,
    panel_toggle: HtmlButtonElement,
    tabs: Element,
    back: HtmlButtonElement,
    branch_chip: HtmlButtonElement,
    drawer: Element,

    summary: Option<Summary>,
    sync: SummarySync,
    summary_for: String,
    scripts: Vec<Script>,
    scripts_for: String,
    refresh_timer: i32,
    last_key: String,
    was_busy: bool,

    dock: HtmlElement,
    term_tabs: Element,
    screen_node: Element,
    keys: HtmlTextAreaElement,
    status: Element,
    add_button: HtmlButtonElement,
    terminal: TerminalPanel,
    screen: Screen,
    cursor: u64,
    polling: String,
    tick_seq: u64,
    timer: i32,
    last_output: f64,
    loading: Option<f64>,
    starting: Option<(String, JsValue)>,
    writes: HashMap<String, VecDeque<String>>,
    writing: HashSet<String>,
    replies: Rc<RefCell<Vec<String>>>,
    cell: Option<(f64, f64)>,
    observer: Option<(ResizeObserver, Closure<dyn FnMut()>)>,
}

fn remember(bindings: &Bindings, key: &str, value: &JsValue) -> JsValue {
    bindings
        .recall
        .call2(&JsValue::NULL, &JsValue::from_str(key), value)
        .unwrap_or(JsValue::UNDEFINED)
}

fn keep_value(bindings: &Bindings, key: &str, value: &JsValue) {
    let _ = bindings
        .keep
        .call2(&JsValue::NULL, &JsValue::from_str(key), value);
}

fn keep_string(bindings: &Bindings, key: &str, value: &str) {
    keep_value(bindings, key, &JsValue::from_str(value));
}

fn keep_number(bindings: &Bindings, key: &str, value: f64) {
    keep_value(bindings, key, &JsValue::from_f64(value));
}

fn session(bindings: &Bindings) -> Option<String> {
    string_prop(&bindings.view, "session").filter(|id| !id.is_empty())
}

fn cwd(bindings: &Bindings) -> Option<String> {
    string_prop(&bindings.view, "cwd").filter(|path| !path.is_empty())
}

fn place(bindings: &Bindings) -> Option<panels::Place> {
    panels::place(session(bindings).as_deref(), cwd(bindings).as_deref())
}

fn place_key(bindings: &Bindings) -> String {
    place(bindings).map(|place| place.key()).unwrap_or_default()
}

fn view_state(bindings: &Bindings) -> JsValue {
    field(&bindings.view, "state").unwrap_or(JsValue::UNDEFINED)
}

fn busy(bindings: &Bindings) -> bool {
    truthy_prop(&view_state(bindings), "busy")
}

fn view_title(bindings: &Bindings) -> String {
    string_prop(&view_state(bindings), "title").unwrap_or_default()
}

fn view_project(bindings: &Bindings) -> Option<String> {
    if session(bindings).is_some() {
        string_prop(&view_state(bindings), "project").filter(|path| !path.is_empty())
    } else {
        cwd(bindings)
    }
}

fn changed_files(bindings: &Bindings) -> usize {
    let changes = field(&bindings.view, "changes").unwrap_or(JsValue::UNDEFINED);
    field(&changes, "files")
        .ok()
        .and_then(|files| files.dyn_into::<Array>().ok())
        .map(|files| files.length() as usize)
        .unwrap_or(0)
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

fn text_node(document: &Document, class: &str, text: &str) -> Element {
    widget(document, "span", class, Some(text))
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
        node.set_attribute("aria-label", title).ok();
    }
    node
}

fn insert_after(reference: &Element, node: &Element) {
    if let (Some(parent), next) = (reference.parent_node(), reference.next_sibling()) {
        let _ = parent.insert_before(node, next.as_ref());
    }
}

fn swallow(promise: Result<JsValue, JsValue>) {
    if let Ok(value) = promise {
        spawn_local(async move {
            let _ = await_promise(Ok(value)).await;
        });
    }
}

fn report(inner: &Inner, error: JsValue) {
    let error = error
        .as_string()
        .map_or(error, |message| js_sys::Error::new(&message).into());
    let raw = Closure::once_into_js(move || Promise::reject(&error));
    let guarded = inner
        .bindings
        .guard
        .call1(&JsValue::NULL, &raw)
        .ok()
        .and_then(|value| value.dyn_into::<Function>().ok());
    if let Some(guarded) = guarded {
        let _ = guarded.call0(&JsValue::NULL);
    }
}

fn report_failure(rc: &Rc<RefCell<Inner>>, error: JsValue) {
    if let Ok(inner) = rc.try_borrow() {
        report(&inner, error);
    }
}

impl Inner {
    fn zh(&self) -> bool {
        self.document
            .document_element()
            .and_then(|element| element.get_attribute("lang"))
            .as_deref()
            == Some("zh-CN")
    }

    fn tr(&self, en: &'static str, cn: &'static str) -> String {
        if self.zh() { cn } else { en }.to_owned()
    }

    fn guarded(&self, action: impl FnOnce() + 'static) -> Function {
        let raw = Closure::once(move || {
            action();
            JsValue::UNDEFINED
        });
        let guarded = self
            .bindings
            .guard
            .call1(&JsValue::NULL, raw.as_ref())
            .ok()
            .and_then(|value| value.dyn_into::<Function>().ok());
        raw.forget();
        guarded.unwrap_or_else(|| Function::new_no_args(""))
    }

    fn call_guarded(&self, action: impl FnOnce() + 'static) {
        let _ = self.guarded(action).call0(&JsValue::NULL);
    }

    fn dialog_open(&self) -> bool {
        self.document
            .get_element_by_id("dialog")
            .is_some_and(|dialog| dialog.has_attribute("open"))
    }

    fn position(&self) -> Option<panels::Place> {
        place(&self.bindings)
    }
}

fn guarded_action(inner: &Inner, action: impl FnOnce() + 'static) -> Function {
    inner.guarded(action)
}

fn action_row(_inner: &Inner, label: JsValue, action: Function, class: &str) -> JsValue {
    let row = Array::new();
    row.push(&label);
    row.push(&action);
    row.push(&JsValue::from_str(class));
    row.into()
}

fn overview_row(inner: &Inner, label: &str, glyph: &str, hint: &str, class: &str) -> Element {
    let row = widget(&inner.document, "span", "overview-row", None);
    if let Some(glyph) = icon(&inner.bindings, glyph) {
        row.append_child(&glyph).ok();
    }
    row.append_child(&text_node(&inner.document, "menu-label", label))
        .ok();
    row.append_child(&text_node(&inner.document, "overview-hint", hint))
        .ok();
    if !class.is_empty() {
        row.class_list().add_1(class).ok();
    }
    row
}

/// The page's handle to the project panels. Constructed once, after the packaged module is ready.
#[wasm_bindgen]
pub struct Panels {
    inner: Rc<RefCell<Inner>>,
}

#[wasm_bindgen]
impl Panels {
    #[wasm_bindgen(constructor)]
    pub fn new(bindings: JsValue) -> Result<Panels, JsValue> {
        let bindings = Bindings::read(&bindings)?;
        let window = window()?;
        let document = window
            .document()
            .ok_or_else(|| JsValue::from_str("the page has no document"))?;
        let height = remember(
            &bindings,
            TERM_HEIGHT_KEY,
            &JsValue::from_f64(TERM_DEFAULT_HEIGHT as f64),
        )
        .as_f64()
        .unwrap_or(TERM_DEFAULT_HEIGHT as f64) as u32;
        let inner = Inner {
            window: window.clone(),
            document: document.clone(),
            bindings,
            weak: Weak::new(),
            workspace_button: button(&document, "", ""),
            panel_toggle: button(&document, "", ""),
            tabs: widget(&document, "nav", "drawer-tabs", None),
            back: button(&document, "", ""),
            branch_chip: button(&document, "", ""),
            drawer: document
                .get_element_by_id("drawer")
                .ok_or_else(|| JsValue::from_str("panels: no drawer"))?,
            summary: None,
            sync: SummarySync::default(),
            summary_for: String::new(),
            scripts: Vec::new(),
            scripts_for: String::new(),
            refresh_timer: 0,
            last_key: String::new(),
            was_busy: false,
            dock: widget(&document, "section", "termdock", None)
                .dyn_into::<HtmlElement>()
                .expect("a section"),
            term_tabs: widget(&document, "div", "term-tabs", None),
            screen_node: widget(&document, "div", "terminal-screen", None),
            keys: widget(&document, "textarea", "term-input", None)
                .dyn_into::<HtmlTextAreaElement>()
                .expect("a textarea"),
            status: widget(&document, "div", "term-status", None),
            add_button: button(&document, "icon", ""),
            terminal: TerminalPanel::new(height),
            screen: Screen::new(24, 80),
            cursor: 0,
            polling: String::new(),
            tick_seq: 0,
            timer: 0,
            last_output: 0.0,
            loading: None,
            starting: None,
            writes: HashMap::new(),
            writing: HashSet::new(),
            replies: Rc::new(RefCell::new(Vec::new())),
            cell: None,
            observer: None,
        };
        let rc = Rc::new(RefCell::new(inner));
        rc.borrow_mut().weak = Rc::downgrade(&rc);
        install(&rc)?;
        Ok(Panels { inner: rc })
    }

    /// `window.freehandPanels.drawTabs(kind)` from the drawer's owner.
    #[wasm_bindgen(js_name = drawTabs)]
    pub fn draw_tabs(&self, kind: Option<String>) {
        self.inner.borrow_mut().draw_tabs(kind.as_deref());
    }

    #[wasm_bindgen(js_name = openPanel)]
    pub fn open_panel(&self, key: &str) {
        self.inner.borrow_mut().open_panel(key);
    }

    #[wasm_bindgen(js_name = togglePanel)]
    pub fn toggle_panel(&self) {
        self.inner.borrow_mut().toggle_panel();
    }

    #[wasm_bindgen(js_name = terminalShow)]
    pub fn terminal_show(&self) {
        show_drawer(&self.inner);
    }

    #[wasm_bindgen(js_name = terminalHide)]
    pub fn terminal_hide(&self) {
        hide_drawer(&self.inner);
    }

    #[wasm_bindgen(js_name = terminalToggle)]
    pub fn terminal_toggle(&self) {
        let hidden = self.inner.borrow().dock.hidden();
        if hidden {
            show_drawer(&self.inner);
        } else {
            hide_drawer(&self.inner);
        }
    }

    /// Starts a terminal, or the project script named by `command`.
    #[wasm_bindgen(js_name = terminalStart)]
    pub fn terminal_start(&self, command: Option<String>, name: Option<String>) {
        let rc = self.inner.clone();
        spawn_local(async move {
            if let Err(error) = start_terminal(&rc, command, name, None).await {
                report_failure(&rc, error);
            }
        });
    }

    #[wasm_bindgen(js_name = terminalSessionChanged)]
    pub fn terminal_session_changed(&self) {
        self.inner.borrow_mut().terminal_session_changed();
    }

    /// Refreshes the Git summary and project scripts for the current place.
    #[wasm_bindgen(js_name = refresh)]
    pub fn refresh(&self) {
        refresh_panels(&self.inner, true);
    }

    /// The current Git summary, or `null` when there is none.
    #[wasm_bindgen(js_name = summary)]
    pub fn summary(&self) -> JsValue {
        match self.inner.borrow().summary.as_ref() {
            Some(summary) => value_json(summary).unwrap_or(JsValue::NULL),
            None => JsValue::NULL,
        }
    }
}

fn install(rc: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
    install_header(rc)?;
    install_tabs(rc)?;
    install_branch(rc)?;
    install_terminal(rc)?;
    install_events(rc)?;
    {
        let mut inner = rc.borrow_mut();
        inner.draw_all();
    }
    let weak = Rc::downgrade(rc);
    let new_session = Closure::<dyn FnMut() -> JsValue>::new(move || {
        let Some(inner) = weak.upgrade() else {
            return Object::new().into();
        };
        let inner = inner.borrow();
        if cwd(&inner.bindings).is_none() {
            return Object::new().into();
        }
        let next = field(&inner.bindings.view, "nextWorktree").unwrap_or(JsValue::NULL);
        if !next.is_truthy() {
            return Object::new().into();
        }
        let object = Object::new();
        Reflect::set(&object, &JsValue::from_str("worktree"), &next).ok();
        object.into()
    });
    let _ = set_field(
        &JsValue::from(rc.borrow().window.clone()),
        "freehandNewSession",
        new_session.as_ref(),
    );
    new_session.forget();
    Ok(())
}

fn install_header(rc: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
    let mut inner = rc.borrow_mut();
    let more = inner
        .document
        .get_element_by_id("more")
        .ok_or_else(|| JsValue::from_str("panels: no more button"))?;
    let workspace = button(&inner.document, "icon workspace-menu", "Workspace overview");
    workspace
        .append_child(
            &icon(&inner.bindings, "overview")
                .unwrap_or_else(|| widget(&inner.document, "span", "", None)),
        )
        .ok();
    workspace.set_attribute("aria-haspopup", "menu").ok();
    workspace.set_attribute("data-menu", "workspace").ok();
    let panel = button(&inner.document, "icon panel-toggle", "");
    panel
        .append_child(
            &icon(&inner.bindings, "panel")
                .unwrap_or_else(|| widget(&inner.document, "span", "", None)),
        )
        .ok();
    insert_after(&more, &workspace);
    insert_after(&workspace, &panel);
    inner.workspace_button = workspace;
    inner.panel_toggle = panel;
    {
        let weak = Rc::downgrade(rc);
        let workspace = inner.workspace_button.clone();
        let click = Closure::<dyn FnMut()>::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().show_workspace_menu();
            }
        });
        inner
            .workspace_button
            .add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
        click.forget();
        let _ = workspace;
    }
    {
        let weak = Rc::downgrade(rc);
        let click = Closure::<dyn FnMut()>::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().toggle_panel();
            }
        });
        inner
            .panel_toggle
            .add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
        click.forget();
    }
    Ok(())
}

fn install_tabs(rc: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
    let mut inner = rc.borrow_mut();
    let title = inner
        .document
        .get_element_by_id("drawer-title")
        .ok_or_else(|| JsValue::from_str("panels: no drawer title"))?;
    let tabs = inner.tabs.clone();
    tabs.set_attribute("aria-label", &inner.tr("Side panel", "侧边面板"))
        .ok();
    if let Some(parent) = title.parent_node() {
        parent.insert_before(&tabs, Some(&title)).ok();
    }
    let back = button(
        &inner.document,
        "icon drawer-back",
        &inner.tr("Files", "文件"),
    );
    back.append_child(
        &icon(&inner.bindings, "back").unwrap_or_else(|| widget(&inner.document, "span", "", None)),
    )
    .ok();
    back.set_hidden(true);
    inner.back = back.clone();
    if let Some(parent) = tabs.parent_node() {
        parent.insert_before(&back, Some(&tabs)).ok();
    }
    let weak = Rc::downgrade(rc);
    let click = Closure::<dyn FnMut()>::new(move || {
        if let Some(inner) = weak.upgrade() {
            inner.borrow_mut().open_panel("files");
        }
    });
    inner
        .back
        .add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
    click.forget();
    Ok(())
}

fn install_branch(rc: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
    let mut inner = rc.borrow_mut();
    inner.branch_chip = button(&inner.document, "chip branch", "");
    inner
        .branch_chip
        .set_attribute("aria-haspopup", "dialog")
        .ok();
    inner.branch_chip.set_hidden(true);
    let attach = inner
        .document
        .get_element_by_id("attach")
        .ok_or_else(|| JsValue::from_str("panels: no attach button"))?;
    insert_after(&attach, &inner.branch_chip);
    let weak = Rc::downgrade(rc);
    let click = Closure::<dyn FnMut()>::new(move || {
        if let Some(inner) = weak.upgrade() {
            inner.borrow_mut().branch_click();
        }
    });
    inner
        .branch_chip
        .add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
    click.forget();
    Ok(())
}

fn install_terminal(rc: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
    let mut inner = rc.borrow_mut();
    inner.dock.set_id("termdock");
    inner.dock.set_hidden(true);
    inner
        .dock
        .set_attribute("aria-label", &inner.tr("Terminal", "终端"))
        .ok();
    let grip = widget(&inner.document, "div", "term-grip", None);
    let bar = widget(&inner.document, "div", "term-bar", None);
    let add = button(
        &inner.document,
        "icon",
        &inner.tr("New terminal", "新建终端"),
    );
    add.append_child(
        &icon(&inner.bindings, "plus").unwrap_or_else(|| widget(&inner.document, "span", "", None)),
    )
    .ok();
    inner.add_button = add.clone();
    let interrupt = button(
        &inner.document,
        "quiet",
        &inner.tr("Send Ctrl-C", "发送 Ctrl-C"),
    );
    interrupt.set_text_content(Some("^C"));
    let clear = button(
        &inner.document,
        "quiet",
        &inner.tr("Clear the screen", "清屏"),
    );
    clear.set_text_content(Some(&inner.tr("Clear", "清屏")));
    let hide = button(
        &inner.document,
        "icon",
        &inner.tr("Hide the terminal", "隐藏终端"),
    );
    hide.append_child(
        &icon(&inner.bindings, "down").unwrap_or_else(|| widget(&inner.document, "span", "", None)),
    )
    .ok();
    bar.append_child(&inner.term_tabs).ok();
    bar.append_child(&add).ok();
    bar.append_child(&widget(&inner.document, "span", "grow", None))
        .ok();
    bar.append_child(&interrupt).ok();
    bar.append_child(&clear).ok();
    bar.append_child(&hide).ok();
    inner
        .keys
        .set_attribute("aria-label", &inner.tr("Terminal input", "终端输入"))
        .ok();
    inner.keys.set_attribute("autocapitalize", "off").ok();
    inner.keys.set_spellcheck(false);
    inner.keys.set_attribute("autocorrect", "off").ok();
    inner.dock.append_child(&grip).ok();
    inner.dock.append_child(&bar).ok();
    inner.dock.append_child(&inner.screen_node).ok();
    inner.dock.append_child(&inner.keys).ok();
    inner.dock.append_child(&inner.status).ok();
    let composer = inner
        .document
        .get_element_by_id("dock")
        .ok_or_else(|| JsValue::from_str("panels: no composer dock"))?;
    insert_after(&composer, &inner.dock);
    let saved = remember(
        &inner.bindings,
        TERM_HEIGHT_KEY,
        &JsValue::from_f64(TERM_DEFAULT_HEIGHT as f64),
    )
    .as_f64()
    .unwrap_or(TERM_DEFAULT_HEIGHT as f64);
    inner
        .document
        .document_element()
        .and_then(|root| root.dyn_into::<HtmlElement>().ok())
        .map(|root| {
            root.style()
                .set_property("--term-height", &format!("{saved}px"))
                .ok()
        });
    drop(inner);
    install_terminal_events(rc, &grip, &add, &interrupt, &clear, &hide)?;
    let inner = rc.borrow();
    let weak = Rc::downgrade(rc);
    let callback = Closure::<dyn FnMut()>::new(move || {
        if let Some(inner) = weak.upgrade() {
            fit_terminal(&mut inner.borrow_mut());
        }
    });
    let observer = ResizeObserver::new(callback.as_ref().unchecked_ref())?;
    observer.observe(&inner.screen_node);
    drop(inner);
    if let Ok(mut inner) = rc.try_borrow_mut() {
        inner.observer = Some((observer, callback));
    }
    Ok(())
}

fn install_terminal_events(
    rc: &Rc<RefCell<Inner>>,
    grip: &Element,
    add: &HtmlButtonElement,
    interrupt: &HtmlButtonElement,
    clear: &HtmlButtonElement,
    hide: &HtmlButtonElement,
) -> Result<(), JsValue> {
    let inner = rc.borrow();
    let keys = inner.keys.clone();
    let screen_node = inner.screen_node.clone();
    {
        let weak = Rc::downgrade(rc);
        let keydown = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
            let Some(inner) = weak.upgrade() else { return };
            let mut inner = inner.borrow_mut();
            let selection = inner
                .window
                .get_selection()
                .ok()
                .flatten()
                .is_some_and(|selection| !selection.is_collapsed());
            let key = event.key();
            let decision = workbench_terminal::key_decision(
                &KeyEvent {
                    key: &key,
                    ctrl: event.ctrl_key(),
                    alt: event.alt_key(),
                    meta: event.meta_key(),
                    shift: event.shift_key(),
                    composing: event.is_composing(),
                },
                selection,
                inner.screen.modes().app_cursor,
            );
            if let workbench_terminal::KeyDecision::Send(value) = decision {
                event.prevent_default();
                event.stop_propagation();
                send_text(&mut inner, &value);
            }
        });
        keys.add_event_listener_with_callback("keydown", keydown.as_ref().unchecked_ref())?;
        keydown.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let input = Closure::<dyn FnMut(Event)>::new(move |_| {
            if let Some(inner) = weak.upgrade() {
                let mut inner = inner.borrow_mut();
                let value = inner.keys.value();
                if !value.is_empty() {
                    inner.keys.set_value("");
                    send_text(&mut inner, &value);
                }
            }
        });
        keys.add_event_listener_with_callback("input", input.as_ref().unchecked_ref())?;
        input.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let end = Closure::<dyn FnMut(Event)>::new(move |_| {
            if let Some(inner) = weak.upgrade() {
                let mut inner = inner.borrow_mut();
                let value = inner.keys.value();
                if !value.is_empty() {
                    inner.keys.set_value("");
                    send_text(&mut inner, &value);
                }
            }
        });
        keys.add_event_listener_with_callback("compositionend", end.as_ref().unchecked_ref())?;
        end.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let paste = Closure::<dyn FnMut(ClipboardEvent)>::new(move |event: ClipboardEvent| {
            event.prevent_default();
            let Some(inner) = weak.upgrade() else { return };
            let mut inner = inner.borrow_mut();
            let text = event
                .clipboard_data()
                .map(|data| data.get_data("text").unwrap_or_default())
                .unwrap_or_default();
            let text = workbench_terminal::paste(&text, inner.screen.modes().bracketed_paste);
            send_text(&mut inner, &text);
        });
        keys.add_event_listener_with_callback("paste", paste.as_ref().unchecked_ref())?;
        paste.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let up = Closure::<dyn FnMut(Event)>::new(move |_| {
            let Some(inner) = weak.upgrade() else { return };
            let inner = inner.borrow();
            let has_selection = inner
                .window
                .get_selection()
                .ok()
                .flatten()
                .is_some_and(|selection| !selection.is_collapsed());
            if !has_selection {
                let _ = inner.keys.focus();
            }
        });
        screen_node.add_event_listener_with_callback("mouseup", up.as_ref().unchecked_ref())?;
        up.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let click = Closure::<dyn FnMut()>::new(move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.borrow().add_button().set_disabled(true);
            let rc = inner.clone();
            spawn_local(async move {
                let result = start_terminal(&rc, None, None, None).await;
                if let Ok(inner) = rc.try_borrow() {
                    inner.add_button().set_disabled(false);
                }
                if let Err(error) = result {
                    report_failure(&rc, error);
                }
            });
        });
        add.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
        click.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let click = Closure::<dyn FnMut()>::new(move || {
            if let Some(inner) = weak.upgrade() {
                let mut inner = inner.borrow_mut();
                send_text(&mut inner, workbench_terminal::INTERRUPT);
                let _ = inner.keys.focus();
            }
        });
        interrupt.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
        click.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let click = Closure::<dyn FnMut()>::new(move || {
            if let Some(inner) = weak.upgrade() {
                let mut inner = inner.borrow_mut();
                inner.screen.write(workbench_terminal::CLEAR_SCREEN, |_| {});
                inner.draw_screen();
                send_text(&mut inner, workbench_terminal::clear_input());
                let _ = inner.keys.focus();
            }
        });
        clear.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
        click.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let click = Closure::<dyn FnMut()>::new(move || {
            if let Some(inner) = weak.upgrade() {
                hide_drawer(&inner);
            }
        });
        hide.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
        click.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let down = Closure::<dyn FnMut(MouseEvent)>::new(move |event: MouseEvent| {
            event.prevent_default();
            let Some(inner) = weak.upgrade() else { return };
            let from = inner
                .borrow()
                .dock
                .get_bounding_client_rect()
                .height()
                .round() as u32;
            let start_y = event.client_y() as f64;
            let inner_height = |window: &Window| {
                window
                    .inner_height()
                    .ok()
                    .and_then(|value| value.as_f64())
                    .unwrap_or(1080.0)
                    .round() as u32
            };
            let weak_move = weak.clone();
            let move_fn = Closure::<dyn FnMut(MouseEvent)>::new(move |event: MouseEvent| {
                if let Some(inner) = weak_move.upgrade() {
                    let inner = inner.borrow();
                    let height = inner.terminal.drag_height(
                        from,
                        start_y,
                        event.client_y() as f64,
                        inner_height(&inner.window),
                    );
                    if let Some(root) = inner
                        .document
                        .document_element()
                        .and_then(|root| root.dyn_into::<HtmlElement>().ok())
                    {
                        root.style()
                            .set_property("--term-height", &format!("{height}px"))
                            .ok();
                    }
                }
            });
            let move_ref = move_fn.into_js_value();
            let weak_up = weak.clone();
            let move_up = move_ref.clone();
            let up_slot: Rc<RefCell<Option<JsValue>>> = Rc::new(RefCell::new(None));
            let slot = up_slot.clone();
            let up = Closure::<dyn FnMut(MouseEvent)>::new(move |event: MouseEvent| {
                let Some(inner) = weak_up.upgrade() else {
                    return;
                };
                let window = inner.borrow().window.clone();
                window
                    .remove_event_listener_with_callback("pointermove", move_up.unchecked_ref())
                    .ok();
                if let Some(up_ref) = slot.borrow().as_ref() {
                    window
                        .remove_event_listener_with_callback("pointerup", up_ref.unchecked_ref())
                        .ok();
                }
                let mut inner = inner.borrow_mut();
                let height = inner.terminal.drag_height(
                    from,
                    start_y,
                    event.client_y() as f64,
                    inner_height(&inner.window),
                );
                keep_number(&inner.bindings, TERM_HEIGHT_KEY, height as f64);
                let inner_height = inner_height(&inner.window);
                inner.terminal.set_height(height, inner_height);
                if let Some(root) = inner
                    .document
                    .document_element()
                    .and_then(|root| root.dyn_into::<HtmlElement>().ok())
                {
                    root.style()
                        .set_property("--term-height", &format!("{height}px"))
                        .ok();
                }
                fit_terminal(&mut inner);
            });
            let up_ref = up.into_js_value();
            *up_slot.borrow_mut() = Some(up_ref.clone());
            let window = inner.borrow().window.clone();
            window
                .add_event_listener_with_callback("pointermove", move_ref.unchecked_ref())
                .ok();
            window
                .add_event_listener_with_callback("pointerup", up_ref.unchecked_ref())
                .ok();
        });
        grip.add_event_listener_with_callback("pointerdown", down.as_ref().unchecked_ref())?;
        down.forget();
    }
    Ok(())
}

fn install_events(rc: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
    let window = rc.borrow().window.clone();
    {
        let weak = Rc::downgrade(rc);
        let state = Closure::<dyn FnMut(Event)>::new(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().state_event();
            }
        });
        window
            .add_event_listener_with_callback("freehand-state", state.as_ref().unchecked_ref())?;
        state.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let changes = Closure::<dyn FnMut(Event)>::new(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().draw_change_count();
            }
        });
        window.add_event_listener_with_callback(
            "freehand-changes",
            changes.as_ref().unchecked_ref(),
        )?;
        changes.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let focus = Closure::<dyn FnMut(Event)>::new(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().soon(100);
            }
        });
        window.add_event_listener_with_callback("focus", focus.as_ref().unchecked_ref())?;
        focus.forget();
    }
    {
        let weak = Rc::downgrade(rc);
        let created = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else { return };
            let detail = field(&event, "detail").unwrap_or(JsValue::NULL);
            if !truthy_prop(&detail, "worktree") {
                return;
            }
            set_field(
                &inner.borrow().bindings.view,
                "nextWorktree",
                &JsValue::NULL,
            )
            .ok();
            let setup: Vec<Script> = inner
                .borrow()
                .scripts
                .iter()
                .filter(|script| script.setup)
                .cloned()
                .collect();
            if setup.is_empty() {
                return;
            }
            let weak = weak.clone();
            let run = Closure::once_into_js(move || {
                let Some(inner) = weak.upgrade() else { return };
                spawn_local(async move {
                    for script in setup {
                        if let Err(error) =
                            start_terminal(&inner, Some(script.command), Some(script.name), None)
                                .await
                        {
                            report_failure(&inner, error);
                        }
                    }
                });
            });
            let callback = run.unchecked_ref::<Function>();
            inner
                .borrow()
                .window
                .set_timeout_with_callback_and_timeout_and_arguments_0(callback, 300)
                .ok();
        });
        window.add_event_listener_with_callback(
            "freehand-session-created",
            created.as_ref().unchecked_ref(),
        )?;
        created.forget();
    }
    Ok(())
}

fn remove_children(host: &Element) {
    while let Some(child) = host.first_child() {
        let _ = host.remove_child(&child);
    }
}

struct MenuRow {
    heading: Option<String>,
    rule: bool,
    label: String,
    action: Option<Function>,
    class: String,
}

impl MenuRow {
    fn heading(label: &str) -> MenuRow {
        MenuRow {
            heading: Some(label.to_owned()),
            rule: false,
            label: String::new(),
            action: None,
            class: String::new(),
        }
    }

    fn rule() -> MenuRow {
        MenuRow {
            heading: None,
            rule: true,
            label: String::new(),
            action: None,
            class: String::new(),
        }
    }

    fn action(label: &str, action: Function) -> MenuRow {
        MenuRow {
            heading: None,
            rule: false,
            label: label.to_owned(),
            action: Some(action),
            class: String::new(),
        }
    }
}

fn next_worktree(bindings: &Bindings) -> Option<NewWorktree> {
    let value = field(&bindings.view, "nextWorktree").ok()?;
    if !value.is_truthy() {
        return None;
    }
    Some(NewWorktree {
        branch: string_prop(&value, "branch").unwrap_or_default(),
        base: string_prop(&value, "base").unwrap_or_default(),
    })
}

impl Inner {
    fn add_button(&self) -> HtmlButtonElement {
        self.add_button.clone()
    }

    fn draw_all(&mut self) {
        self.draw_header();
        self.draw_branch();
    }

    fn draw_header(&mut self) {
        let has_place = self.position().is_some();
        self.workspace_button.set_disabled(!has_place);
        let panel_open = !self.drawer.has_attribute("hidden");
        self.panel_toggle.set_disabled(false);
        let shift = if self
            .window
            .navigator()
            .platform()
            .ok()
            .unwrap_or_default()
            .contains("Mac")
        {
            "⌘⌥B"
        } else {
            "Ctrl+Alt+B"
        };
        let title = panels::panel_toggle_title(panel_open, self.zh(), shift);
        self.panel_toggle.set_title(&title);
        self.panel_toggle.set_attribute("aria-label", &title).ok();
        self.panel_toggle
            .set_attribute("aria-pressed", if panel_open { "true" } else { "false" })
            .ok();
        let hidden = self.terminal.hidden();
        let label = if hidden {
            self.tr("Terminal", "终端")
        } else {
            self.tr("Hide terminal", "隐藏终端")
        };
        if let Ok(Some(node)) = self
            .document
            .query_selector(".workspace-overview .overview-terminal .menu-label")
        {
            node.set_text_content(Some(&label));
        }
    }

    fn show_workspace_menu(&mut self) {
        let rows = Array::new();
        {
            let weak = self.weak.clone();
            rows.push(&action_row(
                self,
                overview_row(self, &self.tr("Files", "文件"), "file", "", "").into(),
                guarded_action(self, move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.borrow_mut().open_panel("files");
                    }
                }),
                "",
            ));
        }
        if session(&self.bindings).is_some() {
            let weak = self.weak.clone();
            rows.push(&action_row(
                self,
                overview_row(
                    self,
                    &self.tr("Changes", "改动"),
                    "pencil",
                    "",
                    "overview-changes",
                )
                .into(),
                guarded_action(self, move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.borrow_mut().open_panel("changes");
                    }
                }),
                "",
            ));
        }
        {
            let hidden = self.terminal.hidden();
            let label = panels::terminal_row_label(hidden, self.zh()).to_owned();
            let shift = if self
                .window
                .navigator()
                .platform()
                .ok()
                .unwrap_or_default()
                .contains("Mac")
            {
                "⌘J"
            } else {
                "Ctrl+J"
            };
            let weak = self.weak.clone();
            rows.push(&action_row(
                self,
                overview_row(self, &label, "terminal", shift, "overview-terminal").into(),
                guarded_action(self, move || {
                    if let Some(inner) = weak.upgrade() {
                        if inner.borrow().dock.hidden() {
                            show_drawer(&inner);
                        } else {
                            hide_drawer(&inner);
                        }
                    }
                }),
                "",
            ));
        }
        if session(&self.bindings).is_some() {
            let editor = remember(&self.bindings, EDITOR_KEY, &JsValue::from_str("code"))
                .as_string()
                .unwrap_or_else(|| "code".to_owned());
            let label = panels::editor_label(&editor, self.zh());
            let weak = self.weak.clone();
            rows.push(&JsValue::from_str("-"));
            rows.push(&action_row(
                self,
                overview_row(self, &label, "code", "", "overview-editor").into(),
                guarded_action(self, move || {
                    if let Some(inner) = weak.upgrade() {
                        let inner = inner.borrow();
                        let workbench = field(&js_sys::global(), "freehandWorkbench").ok();
                        if let Some(editor) = workbench
                            .as_ref()
                            .and_then(|workbench| field(workbench, "editor").ok())
                            .and_then(|editor| editor.dyn_into::<Function>().ok())
                        {
                            let _ = editor.call1(&JsValue::NULL, &JsValue::from_str("."));
                        }
                        let _ = inner;
                    }
                }),
                "",
            ));
        }
        let summary = self.summary.clone().unwrap_or_default();
        if summary.repo && session(&self.bindings).is_some() {
            rows.push(&JsValue::from_str("-"));
            if let Some(action) = summary.quick.action.as_deref() {
                let label = panels::quick_label(&summary.quick.label, self.zh());
                let weak = self.weak.clone();
                let action = action.to_owned();
                rows.push(&action_row(
                    self,
                    overview_row(self, &label, "git", "", "git-action").into(),
                    guarded_action(self, move || {
                        if let Some(inner) = weak.upgrade() {
                            spawn_git(&inner, action.clone());
                        }
                    }),
                    "",
                ));
            }
            let weak = self.weak.clone();
            rows.push(&action_row(
                self,
                overview_row(self, &self.tr("Git actions…", "Git 操作…"), "more", "", "").into(),
                guarded_action(self, move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.borrow_mut().show_git_menu();
                    }
                }),
                "",
            ));
        }
        if view_project(&self.bindings).is_some() {
            rows.push(&JsValue::from_str("-"));
            let weak = self.weak.clone();
            rows.push(&action_row(
                self,
                overview_row(
                    self,
                    &self.tr("Project scripts…", "项目脚本…"),
                    "terminal",
                    "",
                    "overview-scripts",
                )
                .into(),
                guarded_action(self, move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.borrow_mut().show_scripts_menu();
                    }
                }),
                "",
            ));
        }
        let _ = self.bindings.pop_menu.call3(
            &JsValue::NULL,
            &self.workspace_button,
            &rows,
            &JsValue::from_str("workspace-overview"),
        );
        self.draw_change_count();
        if let Ok(Some(quick)) = self
            .document
            .query_selector(".workspace-overview .git-action")
        {
            quick
                .set_attribute(
                    "title",
                    &panels::describe(
                        &summary,
                        summary.quick.action.as_deref().unwrap_or(""),
                        self.zh(),
                    ),
                )
                .ok();
        }
    }

    fn show_scripts_menu(&mut self) {
        let rows = Array::new();
        for script in self.scripts.clone() {
            let command = script.command.clone();
            let name = script.name.clone();
            let weak = self.weak.clone();
            rows.push(&action_row(
                self,
                JsValue::from_str(&script.name),
                guarded_action(self, move || {
                    if let Some(inner) = weak.upgrade() {
                        run_script(&inner, command.clone(), name.clone());
                    }
                }),
                "",
            ));
        }
        if !self.scripts.is_empty() {
            rows.push(&JsValue::from_str("-"));
        }
        let add = self.scripts.is_empty();
        let label = if add {
            self.tr("Add script…", "添加脚本…")
        } else {
            self.tr("Edit scripts…", "编辑脚本…")
        };
        let weak = self.weak.clone();
        rows.push(&action_row(
            self,
            JsValue::from_str(&label),
            guarded_action(self, move || {
                if let Some(inner) = weak.upgrade() {
                    edit_scripts(&inner);
                }
            }),
            "",
        ));
        let _ = self.bindings.pop_menu.call3(
            &JsValue::NULL,
            &self.workspace_button,
            &rows,
            &JsValue::from_str("workspace-scripts"),
        );
    }

    fn show_git_menu(&mut self) {
        let Some(summary) = self.summary.clone() else {
            return;
        };
        if !summary.repo {
            return;
        }
        let rows = Array::new();
        let head = if summary.upstream.is_empty() {
            summary.branch.clone()
        } else {
            format!("{} → {}", summary.branch, summary.upstream)
        };
        rows.push(&JsValue::from_str(&head));
        if summary.changes > 0 {
            let weak = self.weak.clone();
            let action = self.guarded(move || {
                if let Some(rc) = weak.upgrade() {
                    spawn_git(&rc, "commit".to_owned());
                }
            });
            rows.push(&action_row(
                self,
                JsValue::from_str(&self.tr("Commit all changes…", "提交全部改动…")),
                action,
                "",
            ));
        }
        if !summary.remote.is_empty() && (summary.ahead > 0 || summary.upstream.is_empty()) {
            let weak = self.weak.clone();
            let action = self.guarded(move || {
                if let Some(rc) = weak.upgrade() {
                    spawn_git(&rc, "push".to_owned());
                }
            });
            rows.push(&action_row(
                self,
                JsValue::from_str(&self.tr("Push", "推送")),
                action,
                "",
            ));
        }
        if !summary.remote.is_empty() && summary.behind > 0 {
            let weak = self.weak.clone();
            let action = self.guarded(move || {
                if let Some(rc) = weak.upgrade() {
                    spawn_git(&rc, "pull".to_owned());
                }
            });
            rows.push(&action_row(
                self,
                JsValue::from_str(&self.tr("Pull", "拉取")),
                action,
                "",
            ));
        }
        if let Some(url) = summary.pull_request_url().map(str::to_owned) {
            let weak = self.weak.clone();
            let action = self.guarded(move || {
                if let Some(inner) = weak.upgrade() {
                    let _ = inner
                        .borrow()
                        .window
                        .open_with_url_and_target_and_features(&url, "_blank", "noopener");
                }
            });
            rows.push(&action_row(
                self,
                JsValue::from_str(&self.tr("View pull request", "查看 PR")),
                action,
                "",
            ));
        } else if !summary.remote.is_empty()
            && !summary.branch.is_empty()
            && summary.branch != summary.default_branch
        {
            let weak = self.weak.clone();
            let action = self.guarded(move || {
                if let Some(rc) = weak.upgrade() {
                    spawn_git(&rc, "pr".to_owned());
                }
            });
            rows.push(&action_row(
                self,
                JsValue::from_str(&self.tr("Create pull request…", "创建 PR…")),
                action,
                "",
            ));
        }
        if summary.worktree {
            let weak = self.weak.clone();
            let action = self.guarded(move || {
                if let Some(rc) = weak.upgrade() {
                    spawn_git(&rc, "merge-back".to_owned());
                }
            });
            rows.push(&action_row(
                self,
                JsValue::from_str(&self.tr("Merge into the main folder…", "合并回主目录…")),
                action,
                "",
            ));
        }
        rows.push(&JsValue::from_str("-"));
        let weak = self.weak.clone();
        let open = self.guarded(move || {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().open_panel("git");
            }
        });
        rows.push(&action_row(
            self,
            JsValue::from_str(&self.tr("Open the Git panel", "打开 Git 面板")),
            open,
            "",
        ));
        let _ = self.bindings.pop_menu.call3(
            &JsValue::NULL,
            &self.workspace_button,
            &rows,
            &JsValue::from_str(""),
        );
    }

    fn draw_change_count(&mut self) {
        let Ok(Some(row)) = self
            .document
            .query_selector(".workspace-overview .overview-changes")
        else {
            return;
        };
        let count = changed_files(&self.bindings);
        let hint = if count == 0 {
            String::new()
        } else if self.zh() {
            format!("{count} 个文件")
        } else {
            self.bindings
                .plural
                .call2(
                    &JsValue::NULL,
                    &JsValue::from_f64(count as f64),
                    &JsValue::from_str("file"),
                )
                .ok()
                .and_then(|value| value.as_string())
                .unwrap_or_else(|| format!("{count} files"))
        };
        if let Ok(Some(node)) = row.query_selector(".overview-hint") {
            node.set_text_content(Some(&hint));
        }
        let label = field(&self.bindings.view, "changes")
            .ok()
            .and_then(|changes| string_prop(&changes, "label"))
            .filter(|label| !label.is_empty());
        let title = match (&label, self.zh()) {
            (_, false) => format!(
                "What the files changed {}",
                crate::changes::since(label.as_deref())
            ),
            (Some(label), true) => format!("自“{label}”以来的文件改动"),
            (None, true) => "自上一条消息以来的文件改动".to_owned(),
        };
        row.set_attribute("title", &title).ok();
    }

    fn open_panel(&mut self, key: &str) {
        let session_open = session(&self.bindings).is_some();
        let Some(nav) = field(&js_sys::global(), "freehandWorkbench")
            .ok()
            .and_then(|workbench| field(&workbench, "nav").ok())
        else {
            return;
        };
        let effective = field(&nav, "open_panel")
            .ok()
            .and_then(|function| function.dyn_into::<Function>().ok())
            .and_then(|function| {
                function
                    .call2(
                        &nav,
                        &JsValue::from_str(key),
                        &JsValue::from_bool(session_open),
                    )
                    .ok()
            })
            .and_then(|value| value.as_string());
        let Some(effective) = effective else {
            return;
        };
        keep_string(&self.bindings, PANEL_TAB_KEY, &effective);
        if effective == "changes" {
            let show = self.bindings.show_changes.clone();
            self.call_guarded(move || {
                let _ = show.call0(&JsValue::NULL);
            });
            return;
        }
        if let Ok(workbench) = field(&js_sys::global(), "freehandWorkbench")
            && let Ok(open) = field(&workbench, "open")
            && let Ok(open) = open.dyn_into::<Function>()
        {
            // Opening the drawer calls back into Panels to draw the tabs.
            spawn_local(async move {
                let _ = open.call1(&JsValue::NULL, &JsValue::from_str(&effective));
            });
        }
    }

    fn toggle_panel(&mut self) {
        if !self.drawer.has_attribute("hidden") {
            let close = self.bindings.close_drawer.clone();
            spawn_local(async move {
                let _ = close.call0(&JsValue::NULL);
            });
            return;
        }
        let session_open = session(&self.bindings).is_some();
        let saved = remember(&self.bindings, PANEL_TAB_KEY, &JsValue::NULL);
        let preview_urls = remember(&self.bindings, PREVIEW_URLS_KEY, &Object::new().into());
        let preview = session_open
            && session(&self.bindings)
                .and_then(|id| field(&preview_urls, &id).ok())
                .is_some_and(|url| url.is_truthy());
        let Some(nav) = field(&js_sys::global(), "freehandWorkbench")
            .ok()
            .and_then(|workbench| field(&workbench, "nav").ok())
        else {
            return;
        };
        let tab = field(&nav, "toggle")
            .ok()
            .and_then(|function| function.dyn_into::<Function>().ok())
            .and_then(|function| {
                function
                    .call5(
                        &nav,
                        &JsValue::from_bool(session_open),
                        &JsValue::from_bool(changed_files(&self.bindings) > 0),
                        &JsValue::from_bool(
                            self.summary.as_ref().is_some_and(|summary| summary.repo),
                        ),
                        &JsValue::from_bool(preview),
                        &saved,
                    )
                    .ok()
            })
            .and_then(|value| value.as_string());
        if let Some(tab) = tab {
            self.open_panel(&tab);
        }
    }

    fn draw_tabs(&mut self, kind: Option<&str>) {
        let selected = match field(&js_sys::global(), "freehandWorkbench")
            .ok()
            .and_then(|workbench| field(&workbench, "selected").ok())
            .and_then(|selected| selected.dyn_into::<Function>().ok())
            .and_then(|selected| selected.call0(&JsValue::NULL).ok())
        {
            Some(value) => value.as_string().unwrap_or_else(|| "files".to_owned()),
            None => "files".to_owned(),
        };
        let active = panels::active_panel_tab(kind, &selected);
        let focused = self
            .document
            .active_element()
            .filter(|element| self.tabs.contains(Some(element)))
            .and_then(|element| element.get_attribute("data-panel"));
        let shown = active.as_deref().is_some_and(panels::is_panel_tab);
        if shown {
            self.tabs.remove_attribute("hidden").ok();
        } else {
            self.tabs.set_attribute("hidden", "").ok();
        }
        if kind == Some("files") {
            self.back.remove_attribute("hidden").ok();
        } else {
            self.back.set_attribute("hidden", "").ok();
        }
        self.drawer
            .class_list()
            .toggle_with_force("tabbed", shown)
            .ok();
        if let Some(inbox) = self.document.get_element_by_id("inbox") {
            if active.as_deref() == Some("tasks") {
                inbox.set_attribute("aria-current", "page").ok();
            } else {
                inbox.remove_attribute("aria-current").ok();
            }
        }
        remove_children(&self.tabs);
        let labels: Vec<(&'static str, &'static str, &'static str)> = crate::navigation::PANEL_TABS
            .iter()
            .map(|tab| (tab.key, tab.label, tab.chinese))
            .collect();
        for (key, en, cn) in labels {
            let label = if self.zh() { cn } else { en };
            let node = button(
                &self.document,
                if active.as_deref() == Some(key) {
                    "on"
                } else {
                    ""
                },
                "",
            );
            node.set_text_content(Some(label));
            node.set_attribute("data-panel", key).ok();
            node.set_attribute(
                "aria-current",
                if active.as_deref() == Some(key) {
                    "true"
                } else {
                    "false"
                },
            )
            .ok();
            let weak = self.weak.clone();
            let key = key.to_owned();
            let click = Closure::<dyn FnMut()>::new(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.borrow_mut().open_panel(&key);
                }
            });
            node.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())
                .ok();
            click.forget();
            self.tabs.append_child(&node).ok();
        }
        if let (Some(focused), true) = (focused, shown) {
            let selector = format!("[data-panel=\"{focused}\"]");
            if let Ok(Some(node)) = self.tabs.query_selector(&selector)
                && let Some(node) = node.dyn_ref::<HtmlElement>()
            {
                let _ = node.focus();
            }
        }
        self.draw_header();
    }

    fn draw_branch(&mut self) {
        let summary = self.summary.clone().unwrap_or_default();
        let has_place = self.position().is_some();
        self.branch_chip.set_hidden(!summary.repo || !has_place);
        if !summary.repo || !has_place {
            return;
        }
        let next = next_worktree(&self.bindings);
        let label = panels::branch_label(&summary, next.as_ref(), self.zh()).unwrap_or_default();
        let main_short = self
            .bindings
            .short
            .call1(&JsValue::NULL, &JsValue::from_str(&summary.main))
            .ok()
            .and_then(|value| value.as_string())
            .unwrap_or_else(|| summary.main.clone());
        let title = panels::branch_title(&summary, next.as_ref(), &main_short, self.zh());
        remove_children(&self.branch_chip);
        if let Some(glyph) = icon(&self.bindings, "gitbranch") {
            self.branch_chip.append_child(&glyph).ok();
        }
        self.branch_chip
            .append_child(&text_node(&self.document, "", &label))
            .ok();
        if let Some(glyph) = icon(&self.bindings, "down") {
            self.branch_chip.append_child(&glyph).ok();
        }
        self.branch_chip
            .class_list()
            .toggle_with_force("worktree", next.is_some() || summary.worktree)
            .ok();
        self.branch_chip.set_title(&title);
    }

    fn soon(&mut self, delay: i32) {
        self.window.clear_timeout_with_handle(self.refresh_timer);
        self.refresh_timer = 0;
        let weak = self.weak.clone();
        let callback = Closure::once_into_js(move || {
            if let Some(inner) = weak.upgrade() {
                refresh_panels(&inner, true);
            }
        });
        self.refresh_timer = self
            .window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.unchecked_ref::<Function>(),
                delay,
            )
            .unwrap_or(0);
    }

    fn state_event(&mut self) {
        let key = place_key(&self.bindings);
        let busy = busy(&self.bindings);
        if key != self.last_key {
            self.last_key = key.clone();
            self.summary = None;
            self.scripts_for.clear();
            self.scripts.clear();
            if session(&self.bindings).is_some() {
                set_field(&self.bindings.view, "nextWorktree", &JsValue::NULL).ok();
            }
            self.draw_all();
            self.soon(0);
            self.terminal_session_changed();
        } else if self.was_busy && !busy {
            self.soon(400);
        }
        self.was_busy = busy;
        self.draw_header();
    }

    fn terminal_session_changed(&mut self) {
        let owner = session(&self.bindings).unwrap_or_default();
        self.terminal.session_changed(&owner);
        self.loading = None;
        self.polling.clear();
        self.window.clear_timeout_with_handle(self.timer);
        self.draw_term_tabs();
        self.screen.reset();
        self.draw_screen();
        if !self.terminal.hidden() {
            let rc = self.weak.upgrade();
            if let Some(rc) = rc {
                show_drawer(&rc);
            }
        }
    }

    fn draw_screen(&mut self) {
        let _ = terminal_dom::render(&self.screen, &self.screen_node);
    }

    fn draw_term_tabs(&mut self) {
        let transport = Object::new();
        {
            let weak = self.weak.clone();
            let choose = Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
                let id = value.as_string().unwrap_or_default();
                if let Some(inner) = weak.upgrade() {
                    choose_terminal(&inner, &id);
                }
            });
            Reflect::set(&transport, &JsValue::from_str("choose"), choose.as_ref()).ok();
            choose.forget();
        }
        {
            let weak = self.weak.clone();
            let close = Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
                let id = value.as_string().unwrap_or_default();
                if let Some(inner) = weak.upgrade() {
                    close_terminal(&inner, &id);
                }
            });
            Reflect::set(&transport, &JsValue::from_str("close"), close.as_ref()).ok();
            close.forget();
        }
        Reflect::set(
            &transport,
            &JsValue::from_str("icon"),
            self.bindings.icon.as_ref(),
        )
        .ok();
        let zh = self.zh();
        let _ = self
            .terminal
            .render_tabs(self.term_tabs.clone(), zh, transport.into());
    }
}

fn chinese() -> bool {
    window()
        .ok()
        .and_then(|window| window.document())
        .and_then(|document| document.document_element())
        .and_then(|element| element.get_attribute("lang"))
        .as_deref()
        == Some("zh-CN")
}

fn words(chinese: bool, en: &'static str, cn: &'static str) -> String {
    if chinese { cn } else { en }.to_owned()
}

fn no_place() -> JsValue {
    JsValue::from_str(if chinese() {
        "请先选择项目。"
    } else {
        "Choose a project first."
    })
}

fn encode(value: &str) -> String {
    js_sys::encode_uri_component(value)
        .as_string()
        .unwrap_or_default()
}

fn place_query(bindings: &Bindings) -> Result<Vec<(&'static str, String)>, JsValue> {
    match place(bindings).ok_or_else(no_place)? {
        panels::Place::Session(id) => Ok(vec![("session", id)]),
        panels::Place::Folder(path) => Ok(vec![("folder", path)]),
    }
}

fn place_fields(bindings: &Bindings) -> Result<Vec<(&'static str, JsValue)>, JsValue> {
    match place(bindings).ok_or_else(no_place)? {
        panels::Place::Session(id) => Ok(vec![("session", JsValue::from_str(&id))]),
        panels::Place::Folder(path) => Ok(vec![("folder", JsValue::from_str(&path))]),
    }
}

fn api_get(bindings: &Bindings, name: &str, fields: &[(&str, String)]) -> Result<JsValue, JsValue> {
    let query: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect();
    let path = format!("/api/workbench/{name}?{}", query.join("&"));
    bindings.api.call2(
        &JsValue::NULL,
        &JsValue::from_str(&path),
        &JsValue::UNDEFINED,
    )
}

fn api_post(
    bindings: &Bindings,
    name: &str,
    fields: Vec<(&str, JsValue)>,
) -> Result<JsValue, JsValue> {
    let body = Object::new();
    for (key, value) in fields {
        Reflect::set(&body, &JsValue::from_str(key), &value)?;
    }
    let path = format!("/api/workbench/{name}");
    bindings
        .api
        .call2(&JsValue::NULL, &JsValue::from_str(&path), &body)
}

async fn await_promise(promise: Result<JsValue, JsValue>) -> Result<JsValue, JsValue> {
    let promise = promise.and_then(|value| {
        value
            .dyn_into::<Promise>()
            .map_err(|_| JsValue::from_str("panels: the page returned no promise"))
    })?;
    JsFuture::from(promise).await
}

fn refresh_panels(rc: &Rc<RefCell<Inner>>, pr: bool) {
    let rc = rc.clone();
    spawn_local(async move {
        if let Err(error) = refresh_task(&rc, pr).await {
            report_failure(&rc, error);
        }
    });
}

async fn refresh_task(rc: &Rc<RefCell<Inner>>, pr: bool) -> Result<(), JsValue> {
    let (bindings, key) = {
        let inner = rc.borrow();
        (inner.bindings.clone(), place_key(&inner.bindings))
    };
    if key.is_empty() {
        let mut inner = rc.borrow_mut();
        inner.summary = None;
        inner.scripts.clear();
        inner.draw_all();
        return Ok(());
    }
    let ticket = rc.borrow_mut().sync.begin();
    let (scripts_for, scripts) = {
        let inner = rc.borrow();
        (inner.scripts_for.clone(), inner.scripts.clone())
    };
    let base = place_query(&bindings)?;
    let summary_fields = {
        let mut fields = base.clone();
        if !pr {
            fields.push(("pr", "0".to_owned()));
        }
        fields
    };
    let summary = match api_get(&bindings, "git-summary", &summary_fields) {
        Ok(promise) => promise,
        Err(error) => Promise::reject(&error).into(),
    };
    let scripts_promise = if scripts_for == key {
        Promise::resolve(&value_json(&scripts)?).into()
    } else {
        match api_get(&bindings, "scripts", &base) {
            Ok(promise) => promise,
            Err(error) => Promise::reject(&error).into(),
        }
    };
    let promises = Array::new();
    promises.push(&summary);
    promises.push(&scripts_promise);
    let all: JsValue = Promise::all(&promises).into();
    match await_promise(Ok(all)).await {
        Ok(values) => {
            let values = values.dyn_into::<Array>()?;
            let summary = values
                .get(0)
                .dyn_into::<JsValue>()
                .ok()
                .and_then(|value| json_value::<Summary>(&value).ok());
            let scripts = values
                .get(1)
                .dyn_into::<JsValue>()
                .ok()
                .and_then(|value| json_value::<serde_json::Value>(&value).ok())
                .and_then(|value| value.get("items").cloned())
                .and_then(|items| serde_json::from_value::<Vec<Script>>(items).ok());
            let mut inner = rc.borrow_mut();
            if !inner.sync.accept(ticket) {
                return Ok(());
            }
            inner.summary = summary;
            inner.summary_for = key.clone();
            if inner.sync.accept_scripts(ticket)
                && let Some(scripts) = scripts
            {
                inner.scripts = scripts;
                inner.scripts_for = key;
            }
            inner.draw_all();
            Ok(())
        }
        Err(_) => {
            let mut inner = rc.borrow_mut();
            if inner.sync.accept(ticket) {
                inner.summary = None;
                inner.draw_all();
            }
            Ok(())
        }
    }
}

fn current_id(inner: &Inner) -> Option<String> {
    inner
        .terminal
        .current_json()
        .and_then(|value| serde_json::from_str::<TerminalTab>(&value).ok())
        .map(|tab| tab.id)
}

fn current_tab(inner: &Inner) -> Option<TerminalTab> {
    inner
        .terminal
        .current_json()
        .and_then(|value| serde_json::from_str::<TerminalTab>(&value).ok())
}

fn layout_terminal(_rc: &Rc<RefCell<Inner>>, inner: &mut Inner) {
    if let Some(app) = inner.document.get_element_by_id("app") {
        app.class_list()
            .toggle_with_force("term", !inner.dock.hidden())
            .ok();
    }
    inner.draw_header();
    let weak = inner.weak.clone();
    let callback = Closure::once_into_js(move || {
        if let Some(rc) = weak.upgrade() {
            fit_terminal(&mut rc.borrow_mut());
        }
    });
    let _ = inner
        .window
        .request_animation_frame(callback.unchecked_ref::<Function>());
}

fn show_drawer(rc: &Rc<RefCell<Inner>>) {
    let version = {
        let mut inner = rc.borrow_mut();
        inner.terminal.show();
        inner.dock.set_hidden(false);
        layout_terminal(rc, &mut inner);
        inner
            .status
            .set_text_content(Some(&inner.tr("Loading…", "加载中…")));
        let version = inner.terminal.revision();
        if inner.loading == Some(version) {
            drop(inner);
            tick(rc);
            return;
        }
        inner.loading = Some(version);
        version
    };
    let task = rc.clone();
    spawn_local(async move {
        let result = load_drawer(&task, version).await;
        let mut inner = task.borrow_mut();
        if inner.loading == Some(version) {
            inner.loading = None;
        }
        if let Err(error) = result {
            if version != inner.terminal.revision() || inner.dock.hidden() {
                return;
            }
            let message = error_text(&error);
            remove_children(&inner.status);
            let text = inner.document.create_text_node(&format!("{message} "));
            inner.status.append_child(&text).ok();
            let retry = button(&inner.document, "quiet", "");
            retry.set_text_content(Some(&inner.tr("Try again", "重试")));
            let weak = inner.weak.clone();
            let click = Closure::<dyn FnMut()>::new(move || {
                if let Some(rc) = weak.upgrade() {
                    show_drawer(&rc);
                }
            });
            retry
                .add_event_listener_with_callback("click", click.as_ref().unchecked_ref())
                .ok();
            click.forget();
            inner.status.append_child(&retry).ok();
        }
    });
    tick(rc);
}

async fn load_drawer(rc: &Rc<RefCell<Inner>>, version: f64) -> Result<(), JsValue> {
    let (bindings, has_session, cwd_defined) = {
        let inner = rc.borrow();
        (
            inner.bindings.clone(),
            session(&inner.bindings).is_some(),
            field(&inner.bindings.view, "cwd")
                .ok()
                .is_some_and(|cwd| !cwd.is_undefined()),
        )
    };
    // A terminal belongs to a conversation: opened on the new-session page, it makes one.
    if !has_session && cwd_defined {
        let promise = bindings.ensure_session.call0(&JsValue::NULL)?;
        await_promise(Ok(promise)).await?;
    }
    let sid = session(&bindings);
    {
        let mut inner = rc.borrow_mut();
        inner.terminal.attach(sid.as_deref().unwrap_or(""));
    }
    let live = {
        let inner = rc.borrow();
        inner.terminal.live(version, sid.as_deref().unwrap_or(""))
    };
    if !live {
        return Ok(());
    }
    let Some(sid) = sid else {
        let mut inner = rc.borrow_mut();
        let empty = serde_json::json!({"items": []}).to_string();
        inner.terminal.listed("", &empty)?;
        inner.draw_term_tabs();
        inner.screen.reset();
        inner.draw_screen();
        inner.status.set_text_content(Some(&inner.tr(
            "A terminal belongs to a conversation. Send a first message, or create one.",
            "终端属于某个会话。请先发送一条消息，或新建会话。",
        )));
        return Ok(());
    };
    let list = api_get(&bindings, "terminals", &[("session", sid.clone())])?;
    let value = await_promise(Ok(list)).await?;
    let before = {
        let inner = rc.borrow();
        current_id(&inner)
    };
    let after = {
        let mut inner = rc.borrow_mut();
        if !inner.terminal.live(version, &sid) {
            return Ok(());
        }
        inner.terminal.attach(&sid);
        let json = js_sys::JSON::stringify(&value)?
            .as_string()
            .unwrap_or_default();
        inner.terminal.listed(&sid, &json)?;
        current_id(&inner)
    };
    let empty = {
        let inner = rc.borrow();
        let tabs = inner.terminal.tabs_json()?;
        serde_json::from_str::<Vec<TerminalTab>>(&tabs)
            .map_err(|error| JsValue::from_str(&error.to_string()))?
            .is_empty()
    };
    if empty {
        return start_terminal(rc, None, None, Some(version)).await;
    }
    match (before, after) {
        (before, Some(after)) if before.as_deref() != Some(after.as_str()) => {
            choose_terminal(rc, &after);
        }
        _ => {
            rc.borrow_mut().draw_term_tabs();
        }
    }
    Ok(())
}

async fn start_terminal(
    rc: &Rc<RefCell<Inner>>,
    command: Option<String>,
    label: Option<String>,
    version: Option<f64>,
) -> Result<(), JsValue> {
    let (bindings, sid, hidden) = {
        let inner = rc.borrow();
        (
            inner.bindings.clone(),
            session(&inner.bindings),
            inner.dock.hidden(),
        )
    };
    let Some(sid) = sid else {
        show_drawer(rc);
        return Ok(());
    };
    if hidden {
        let mut inner = rc.borrow_mut();
        inner.dock.set_hidden(false);
        layout_terminal(rc, &mut inner);
    }
    let version = version.unwrap_or_else(|| rc.borrow().terminal.revision());
    let pending = if command.is_none() {
        rc.borrow()
            .starting
            .as_ref()
            .filter(|(owner, _)| owner == &sid)
            .map(|(_, promise)| promise.clone())
    } else {
        None
    };
    let promise = match pending {
        Some(promise) => promise,
        None => {
            let mut fields = place_fields(&bindings)?;
            fields.push(("action", JsValue::from_str("start")));
            if let Some(command) = command.as_deref() {
                fields.push(("command", JsValue::from_str(command)));
                fields.push(("name", JsValue::from_str(label.as_deref().unwrap_or(""))));
            }
            let promise = api_post(&bindings, "terminal", fields)?;
            if command.is_none() {
                rc.borrow_mut().starting = Some((sid.clone(), promise.clone()));
            }
            promise
        }
    };
    let result = await_promise(Ok(promise)).await;
    {
        let mut inner = rc.borrow_mut();
        if command.is_none()
            && inner
                .starting
                .as_ref()
                .is_some_and(|(owner, _)| owner == &sid)
        {
            inner.starting = None;
        }
    }
    let value = result?;
    let tab: TerminalTab = json_value(&value)?;
    {
        let mut inner = rc.borrow_mut();
        if !inner.terminal.live(version, &sid) {
            return Ok(());
        }
        inner.terminal.attach(&sid);
        let tab_json = js_sys::JSON::stringify(&value)?
            .as_string()
            .unwrap_or_default();
        inner.terminal.started(&tab_json)?;
    }
    choose_terminal(rc, &tab.id);
    tick(rc);
    Ok(())
}

fn choose_terminal(rc: &Rc<RefCell<Inner>>, id: &str) {
    let mut inner = rc.borrow_mut();
    if !inner.terminal.choose(id) {
        return;
    }
    inner.cursor = 0;
    inner.screen.reset();
    inner.draw_screen();
    inner.draw_term_tabs();
    fit_terminal(&mut inner);
    if !inner.dock.hidden() && !inner.dialog_open() {
        let _ = inner.keys.focus();
    }
    drop(inner);
    tick(rc);
}

fn close_terminal(rc: &Rc<RefCell<Inner>>, id: &str) {
    let rc = rc.clone();
    let id = id.to_owned();
    spawn_local(async move {
        let (bindings, sid, version) = {
            let inner = rc.borrow();
            (
                inner.bindings.clone(),
                session(&inner.bindings),
                inner.terminal.revision(),
            )
        };
        let Some(sid) = sid else { return };
        let mut fields = place_fields(&bindings).unwrap_or_default();
        fields.push(("action", JsValue::from_str("close")));
        fields.push(("id", JsValue::from_str(&id)));
        let result = match api_post(&bindings, "terminal", fields)
            .map(|promise| await_promise(Ok(promise)))
        {
            Ok(future) => future.await,
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            report_failure(&rc, error);
            return;
        }
        let before = {
            let inner = rc.borrow();
            if !inner.terminal.live(version, &sid) {
                return;
            }
            current_id(&inner)
        };
        let (next, empty) = {
            let mut inner = rc.borrow_mut();
            let next = inner.terminal.closed(&id);
            inner.draw_term_tabs();
            let empty = inner.terminal.tabs_json().ok().is_some_and(|tabs| {
                serde_json::from_str::<Vec<TerminalTab>>(&tabs).is_ok_and(|tabs| tabs.is_empty())
            });
            (next, empty)
        };
        if before.as_deref() == Some(id.as_str()) && !next.is_empty() {
            choose_terminal(&rc, &next);
        }
        if empty {
            {
                let mut inner = rc.borrow_mut();
                inner.screen.reset();
                inner.draw_screen();
            }
            hide_drawer(&rc);
        }
    });
}

const POLL_RECENT_MS: f64 = 2000.0;

async fn poll_once(rc: &Rc<RefCell<Inner>>) -> bool {
    let (bindings, id, sid, version, cursor) = {
        let inner = rc.borrow_mut();
        if inner.terminal.hidden() {
            return false;
        }
        let Some(tab) = current_tab(&inner) else {
            return false;
        };
        (
            inner.bindings.clone(),
            tab.id,
            session(&inner.bindings).unwrap_or_default(),
            inner.terminal.revision(),
            inner.cursor,
        )
    };
    if sid.is_empty() {
        return false;
    }
    let request = format!("{version}:{id}");
    {
        let mut inner = rc.borrow_mut();
        if inner.polling == request {
            return false;
        }
        inner.polling = request.clone();
    }
    let promise = api_get(
        &bindings,
        "terminals",
        &[
            ("session", sid.clone()),
            ("id", id.clone()),
            ("after", cursor.to_string()),
        ],
    );
    let result = await_promise(promise).await;
    let mut answers = Vec::new();
    let recent = {
        let mut inner = rc.borrow_mut();
        if inner.polling == request {
            inner.polling.clear();
        }
        if !inner.terminal.live(version, &sid) || current_id(&inner).as_deref() != Some(&id) {
            return false;
        }
        match result {
            Ok(value) => {
                let found = json_value::<serde_json::Value>(&value)
                    .ok()
                    .and_then(|value| value.get("items").cloned())
                    .and_then(|items| items.get(0).cloned())
                    .and_then(|item| serde_json::from_value::<TerminalTab>(item).ok());
                if let Some(found) = found {
                    if found.reset {
                        inner.screen.reset();
                    }
                    if !found.output.is_empty() {
                        let replies = inner.replies.clone();
                        inner.screen.write(&found.output, |answer| {
                            replies.borrow_mut().push(answer.to_owned());
                        });
                        inner.last_output = js_sys::Date::now();
                        inner.draw_screen();
                    }
                    inner.cursor = found.cursor;
                    let chinese = inner.zh();
                    let status = workbench_terminal::status(
                        &found,
                        |path| {
                            inner
                                .bindings
                                .short
                                .call1(&JsValue::NULL, &JsValue::from_str(path))
                                .ok()
                                .and_then(|value| value.as_string())
                                .unwrap_or_else(|| path.to_owned())
                        },
                        chinese,
                    );
                    inner.status.set_text_content(Some(&status));
                    answers = std::mem::take(&mut *inner.replies.borrow_mut());
                }
            }
            Err(error) => {
                inner.status.set_text_content(Some(&error_text(&error)));
            }
        }
        js_sys::Date::now() - inner.last_output < POLL_RECENT_MS
    };
    for answer in answers {
        let mut inner = rc.borrow_mut();
        send_text(&mut inner, &answer);
    }
    recent
}

fn tick(rc: &Rc<RefCell<Inner>>) {
    let sequence = {
        let mut inner = rc.borrow_mut();
        inner.window.clear_timeout_with_handle(inner.timer);
        inner.timer = 0;
        if inner.terminal.hidden() || current_id(&inner).is_none() {
            return;
        }
        inner.tick_seq += 1;
        inner.tick_seq
    };
    let rc = rc.clone();
    spawn_local(async move {
        let recent = poll_once(&rc).await;
        let delay = {
            let inner = rc.borrow();
            if inner.terminal.hidden() || inner.tick_seq != sequence {
                None
            } else {
                Some(if recent { 60 } else { 250 })
            }
        };
        if let Some(delay) = delay {
            schedule_tick(&rc, delay);
        }
    });
}

fn schedule_tick(rc: &Rc<RefCell<Inner>>, delay: i32) {
    let weak = Rc::downgrade(rc);
    let callback = Closure::once_into_js(move || {
        if let Some(rc) = weak.upgrade() {
            tick(&rc);
        }
    });
    let handle = rc
        .borrow()
        .window
        .set_timeout_with_callback_and_timeout_and_arguments_0(
            callback.unchecked_ref::<Function>(),
            delay,
        )
        .unwrap_or(0);
    rc.borrow_mut().timer = handle;
}

fn send_text(inner: &mut Inner, text: &str) {
    let Some(id) = current_id(inner) else {
        return;
    };
    let Some(owner) = session(&inner.bindings) else {
        return;
    };
    if inner.terminal.owner() != owner {
        return;
    }
    inner
        .writes
        .entry(id.clone())
        .or_default()
        .push_back(text.to_owned());
    if inner.writing.insert(id.clone())
        && let Some(rc) = inner.weak.upgrade()
    {
        spawn_local(drain_writes(rc, id, owner));
    }
}

async fn drain_writes(rc: Rc<RefCell<Inner>>, id: String, owner: String) {
    loop {
        let (bindings, text) = {
            let mut inner = rc.borrow_mut();
            let Some(text) = inner
                .writes
                .get_mut(&id)
                .and_then(|queue| queue.pop_front())
            else {
                inner.writing.remove(&id);
                return;
            };
            (inner.bindings.clone(), text)
        };
        let fields = vec![
            ("session", JsValue::from_str(&owner)),
            ("action", JsValue::from_str("input")),
            ("id", JsValue::from_str(&id)),
            ("text", JsValue::from_str(&text)),
        ];
        let result = match api_post(&bindings, "terminal", fields) {
            Ok(promise) => await_promise(Ok(promise)).await,
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            let inner = rc.borrow();
            if inner.terminal.owner() == owner && current_id(&inner).as_deref() == Some(id.as_str())
            {
                inner.status.set_text_content(Some(&error_text(&error)));
            }
        }
    }
}

fn fit_terminal(inner: &mut Inner) {
    if inner.terminal.hidden() {
        return;
    }
    if inner.cell.is_none() {
        let probe = widget(&inner.document, "div", "", Some(&"W".repeat(10)));
        probe
            .set_attribute(
                "style",
                "position:absolute;visibility:hidden;width:max-content",
            )
            .ok();
        inner.screen_node.append_child(&probe).ok();
        let box_rect = probe.get_bounding_client_rect();
        let cell = (
            if box_rect.width() / 10.0 > 0.0 {
                box_rect.width() / 10.0
            } else {
                8.0
            },
            if box_rect.height() > 0.0 {
                box_rect.height()
            } else {
                17.0
            },
        );
        probe.remove();
        inner.cell = Some(cell);
    }
    let (cell_w, cell_h) = inner.cell.expect("a measured cell");
    let style = inner
        .window
        .get_computed_style(&inner.screen_node)
        .ok()
        .flatten();
    let padding = |name: &str| {
        style
            .as_ref()
            .and_then(|style| style.get_property_value(name).ok())
            .and_then(|value| value.trim_end_matches("px").parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    let width = inner.screen_node.client_width() as f64
        - padding("padding-left")
        - padding("padding-right");
    let height = inner.screen_node.client_height() as f64
        - padding("padding-top")
        - padding("padding-bottom");
    let mut rows = (height / cell_h).floor().max(0.0) as u32;
    let mut cols = (width / cell_w).floor().max(0.0) as u32;
    rows = rows.max(4);
    cols = cols.max(20);
    let fitted = inner.terminal.fit(rows, cols);
    let mut parts = fitted.split(',');
    let rows = parts
        .next()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(rows as usize);
    let cols = parts
        .next()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(cols as usize);
    if rows == inner.screen.rows() && cols == inner.screen.cols() {
        return;
    }
    inner.screen.resize(rows, cols);
    inner.draw_screen();
    if let Some(owner) = session(&inner.bindings)
        && let Some(id) = current_id(inner)
    {
        let fields = vec![
            ("session", JsValue::from_str(&owner)),
            ("action", JsValue::from_str("resize")),
            ("id", JsValue::from_str(&id)),
            ("rows", JsValue::from_f64(rows as f64)),
            ("cols", JsValue::from_f64(cols as f64)),
        ];
        swallow(api_post(&inner.bindings, "terminal", fields));
    }
}

fn hide_drawer(rc: &Rc<RefCell<Inner>>) {
    let mut inner = rc.borrow_mut();
    inner.terminal.hide();
    inner.loading = None;
    inner.dock.set_hidden(true);
    layout_terminal(rc, &mut inner);
    inner.window.clear_timeout_with_handle(inner.timer);
    inner.timer = 0;
    if let Some(input) = inner.document.get_element_by_id("input")
        && let Some(input) = input.dyn_ref::<HtmlElement>()
    {
        let _ = input.focus();
    }
}

fn spawn_git(rc: &Rc<RefCell<Inner>>, action: String) {
    let rc = rc.clone();
    spawn_local(async move {
        if let Err(error) = git_action(&rc, &action).await {
            report_failure(&rc, error);
        }
    });
}

async fn git_action(rc: &Rc<RefCell<Inner>>, action: &str) -> Result<(), JsValue> {
    let (bindings, summary) = {
        let inner = rc.borrow();
        (inner.bindings.clone(), inner.summary.clone())
    };
    let Some(summary) = summary.filter(|summary| summary.repo) else {
        return Ok(());
    };
    let chinese = chinese();
    let to = summary.target();
    let place = place_fields(&bindings)?;
    let post = |fields: Vec<(&str, JsValue)>| {
        let mut all = place.clone();
        all.extend(fields);
        api_post(&bindings, "git", all)
    };
    match action {
        "commit" => {
            let Some(message) = ask_commit(&bindings, &summary).await? else {
                return Ok(());
            };
            let result = await_promise(post(vec![
                ("action", JsValue::from_str("commit-all")),
                ("message", JsValue::from_str(&message)),
            ]))
            .await?;
            let _ = result;
            toast(rc, words(chinese, "Committed", "已提交"));
        }
        "commit-push" => {
            let Some(message) = ask_commit(&bindings, &summary).await? else {
                return Ok(());
            };
            let detail = if chinese {
                format!("全部改动将提交到 {} 并推送到 {to}。", summary.branch)
            } else {
                format!(
                    "All changes are committed on {} and pushed to {to}.",
                    summary.branch
                )
            };
            if !confirm(
                &bindings,
                words(chinese, "Commit and push?", "提交并推送？"),
                detail,
                words(chinese, "Commit & push", "提交并推送"),
            )
            .await?
            {
                return Ok(());
            }
            await_promise(post(vec![
                ("action", JsValue::from_str("commit-push")),
                ("message", JsValue::from_str(&message)),
                ("confirm", JsValue::TRUE),
            ]))
            .await?;
            toast(rc, words(chinese, "Committed and pushed", "已提交并推送"));
        }
        "commit-push-pr" | "push-pr" | "pr" => {
            let message = if action == "commit-push-pr" {
                match ask_commit(&bindings, &summary).await? {
                    Some(message) => message,
                    None => return Ok(()),
                }
            } else {
                String::new()
            };
            let how = match (summary.gh, chinese) {
                (true, false) => "with the GitHub CLI (gh)".to_owned(),
                (true, true) => "使用 GitHub CLI（gh）".to_owned(),
                (false, false) => "on the repository's web page, where you write it".to_owned(),
                (false, true) => "在仓库网页上，由你填写".to_owned(),
            };
            let detail = if chinese {
                format!(
                    "{} 将推送到 {}，并{how}向 {} 发起 PR。",
                    summary.branch, summary.remote, summary.default_branch
                )
            } else {
                format!(
                    "{} is pushed to {} and a pull request into {} is opened {how}.",
                    summary.branch, summary.remote, summary.default_branch
                )
            };
            if !confirm(
                &bindings,
                words(chinese, "Open a pull request?", "发起 PR？"),
                detail,
                words(chinese, "Continue", "继续"),
            )
            .await?
            {
                return Ok(());
            }
            let result = await_promise(post(vec![
                ("action", JsValue::from_str("create-pr")),
                ("message", JsValue::from_str(&message)),
                ("confirm", JsValue::TRUE),
            ]))
            .await?;
            let created = field(&result, "created")
                .ok()
                .is_some_and(|value| value.is_truthy());
            if let Some(url) = string_prop(&result, "url").filter(|url| !url.is_empty()) {
                let _ = window()?.open_with_url_and_target_and_features(&url, "_blank", "noopener");
            }
            let text = match created {
                true => words(chinese, "Pull request opened", "PR 已创建"),
                false => words(chinese, "Opened the pull request page", "已打开 PR 页面"),
            };
            toast(rc, text);
        }
        "push" => {
            let detail = if chinese {
                format!(
                    "{} 上的 {} 个提交将推送到 {to}。",
                    summary.branch, summary.ahead
                )
            } else {
                format!(
                    "{} commits on {} go to {to}.",
                    summary.ahead, summary.branch
                )
            };
            if !confirm(
                &bindings,
                words(chinese, "Push?", "推送？"),
                detail,
                words(chinese, "Push", "推送"),
            )
            .await?
            {
                return Ok(());
            }
            await_promise(post(vec![
                ("action", JsValue::from_str("push-auto")),
                ("confirm", JsValue::TRUE),
            ]))
            .await?;
            toast(rc, words(chinese, "Pushed", "已推送"));
        }
        "pull" => {
            let detail = if chinese {
                format!("将 {} 快进到 {to}。", summary.branch)
            } else {
                format!("Fast-forward {} to {to}.", summary.branch)
            };
            if !confirm(
                &bindings,
                words(chinese, "Pull?", "拉取？"),
                detail,
                words(chinese, "Pull", "拉取"),
            )
            .await?
            {
                return Ok(());
            }
            await_promise(post(vec![
                ("action", JsValue::from_str("pull")),
                ("confirm", JsValue::TRUE),
            ]))
            .await?;
            toast(rc, words(chinese, "Pulled", "已拉取"));
        }
        "view-pr" => {
            if let Some(url) = summary.pull_request_url() {
                let _ = window()?.open_with_url_and_target_and_features(url, "_blank", "noopener");
            }
        }
        "merge-back" => {
            let main = summary.main.clone();
            let main_short = {
                let inner = rc.borrow();
                inner
                    .bindings
                    .short
                    .call1(&JsValue::NULL, &JsValue::from_str(&main))
                    .ok()
                    .and_then(|value| value.as_string())
                    .unwrap_or_else(|| main.clone())
            };
            let detail = if chinese {
                format!(
                    "{} 的提交将合并到 {main_short} 当前检出的分支。若有冲突，将撤销合并。",
                    summary.branch
                )
            } else {
                format!(
                    "The commits of {} are merged into the branch checked out in {main_short}. \
                     A merge that conflicts is undone.",
                    summary.branch
                )
            };
            if !confirm(
                &bindings,
                words(chinese, "Merge into the main folder?", "合并回主目录？"),
                detail,
                words(chinese, "Merge", "合并"),
            )
            .await?
            {
                return Ok(());
            }
            let result = await_promise(post(vec![
                ("action", JsValue::from_str("merge-back")),
                ("confirm", JsValue::TRUE),
            ]))
            .await?;
            let into = string_prop(&result, "into").unwrap_or_default();
            let text = if chinese {
                format!("已合并到 {into}")
            } else {
                format!("Merged into {into}")
            };
            toast(rc, text);
        }
        _ => return Ok(()),
    }
    refresh_task(rc, true).await
}

fn toast(rc: &Rc<RefCell<Inner>>, text: String) {
    let inner = rc.borrow();
    let _ = inner
        .bindings
        .toast
        .call1(&JsValue::NULL, &JsValue::from_str(&text));
}

async fn confirm(
    bindings: &Bindings,
    title: String,
    detail: String,
    action: String,
) -> Result<bool, JsValue> {
    let promise = bindings.confirm_dialog.call3(
        &JsValue::NULL,
        &JsValue::from_str(&title),
        &JsValue::from_str(&detail),
        &JsValue::from_str(&action),
    )?;
    Ok(await_promise(Ok(promise)).await?.is_truthy())
}

async fn ask(
    bindings: &Bindings,
    title: String,
    detail: String,
    value: String,
    action: String,
) -> Result<Option<String>, JsValue> {
    let options = Object::new();
    Reflect::set(
        &options,
        &JsValue::from_str("action"),
        &JsValue::from_str(&action),
    )?;
    let promise = bindings.ask_text.call4(
        &JsValue::NULL,
        &JsValue::from_str(&title),
        &JsValue::from_str(&detail),
        &JsValue::from_str(&value),
        &options,
    )?;
    let answer = await_promise(Ok(promise)).await?;
    if !answer.is_truthy() {
        return Ok(None);
    }
    Ok(answer.as_string())
}

async fn ask_commit(bindings: &Bindings, summary: &Summary) -> Result<Option<String>, JsValue> {
    let chinese = chinese();
    let title = panels::commit_title(&view_title(bindings), &summary.changed, summary.changes);
    ask(
        bindings,
        words(chinese, "Commit message", "提交说明"),
        panels::describe(
            summary,
            summary.quick.action.as_deref().unwrap_or(""),
            chinese,
        ),
        title,
        words(chinese, "Continue", "继续"),
    )
    .await
}

fn run_script(rc: &Rc<RefCell<Inner>>, command: String, name: String) {
    let rc = rc.clone();
    spawn_local(async move {
        let bindings = rc.borrow().bindings.clone();
        if session(&bindings).is_none() {
            let Ok(promise) = bindings.ensure_session.call0(&JsValue::NULL) else {
                return;
            };
            match await_promise(Ok(promise)).await {
                Ok(value) if value.is_truthy() => {}
                Ok(_) => return,
                Err(error) => {
                    report_failure(&rc, error);
                    return;
                }
            }
        }
        if let Err(error) = start_terminal(&rc, Some(command), Some(name), None).await {
            report_failure(&rc, error);
        }
    });
}

fn edit_scripts(rc: &Rc<RefCell<Inner>>) {
    let rc = rc.clone();
    spawn_local(async move {
        if let Err(error) = edit_scripts_task(&rc).await {
            report_failure(&rc, error);
        }
    });
}

async fn edit_scripts_task(rc: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
    let (bindings, items) = {
        let inner = rc.borrow();
        (inner.bindings.clone(), inner.scripts.clone())
    };
    let promise = open_scripts_dialog(rc, &bindings, items)?;
    let saved = await_promise(Ok(promise)).await?;
    if !saved.is_truthy() {
        return Ok(());
    }
    let mut fields = place_fields(&bindings)?;
    fields.push(("items", saved));
    let result = await_promise(api_post(&bindings, "scripts", fields)).await?;
    let items = field(&result, "items")
        .ok()
        .and_then(|items| json_value::<Vec<Script>>(&items).ok())
        .unwrap_or_default();
    let mut inner = rc.borrow_mut();
    inner.scripts = items;
    inner.scripts_for = place_key(&bindings);
    inner.sync.saved_scripts();
    inner.draw_header();
    let text = inner.tr("Scripts saved", "脚本已保存");
    let _ = inner
        .bindings
        .toast
        .call1(&JsValue::NULL, &JsValue::from_str(&text));
    Ok(())
}

fn open_scripts_dialog(
    rc: &Rc<RefCell<Inner>>,
    bindings: &Bindings,
    items: Vec<Script>,
) -> Result<JsValue, JsValue> {
    let items = Rc::new(RefCell::new(items));
    let weak = Rc::downgrade(rc);
    let build =
        Closure::<dyn FnMut(JsValue, Function)>::new(move |box_value: JsValue, done: Function| {
            let Ok(box_element) = box_value.dyn_into::<Element>() else {
                return;
            };
            if let Some(inner) = weak.upgrade() {
                build_scripts_dialog(&inner, &items, &box_element, &done);
            }
        });
    let promise = bindings.open_dialog.call2(
        &JsValue::NULL,
        build.as_ref(),
        &JsValue::from_str("wide scripts"),
    );
    if let Err(error) = &promise {
        web_sys::console::error_1(&JsValue::from_str(&format!(
            "panels: open dialog {error:?}"
        )));
    }
    build.forget();
    promise
}

fn build_scripts_dialog(
    rc: &Rc<RefCell<Inner>>,
    items: &Rc<RefCell<Vec<Script>>>,
    box_element: &Element,
    done: &Function,
) {
    let inner = rc.borrow();
    let document = inner.document.clone();
    box_element
        .append_child(&widget(
            &document,
            "h2",
            "",
            Some(&inner.tr("Project scripts", "项目脚本")),
        ))
        .ok();
    box_element.append_child(&widget(&document, "p", "", Some(&inner.tr(
        "Commands you run often in this project. Run starts one in a terminal of the conversation's folder; \
         nothing is sent to the model. They are kept in your Freehand settings, not in the repository.",
        "此项目中常用的命令。点击“运行”会在会话目录的终端中启动，不会发送给模型。保存在你的 Freehand 设置中，而不是仓库里。",
    ))))
    .ok();
    let list = widget(&document, "div", "script-list", None);
    box_element.append_child(&list).ok();
    if items.borrow().is_empty() {
        items.borrow_mut().push(Script {
            name: String::new(),
            command: String::new(),
            setup: false,
        });
    }
    draw_script_rows(&inner, items, &list);
    let add = button(&document, "btn", "");
    add.set_text_content(Some(&inner.tr("Add a script", "添加脚本")));
    {
        let items = items.clone();
        let list = list.clone();
        let weak = inner.weak.clone();
        let click = Closure::<dyn FnMut()>::new(move || {
            items.borrow_mut().push(Script {
                name: String::new(),
                command: String::new(),
                setup: false,
            });
            if let Some(rc) = weak.upgrade() {
                let inner = rc.borrow();
                draw_script_rows(&inner, &items, &list);
            }
            if let Some(first) = list
                .last_element_child()
                .and_then(|row| row.query_selector("input").ok().flatten())
                && let Some(first) = first.dyn_ref::<HtmlElement>()
            {
                let _ = first.focus();
            }
        });
        add.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())
            .ok();
        click.forget();
    }
    box_element.append_child(&add).ok();
    let row = widget(&document, "div", "row", None);
    let cancel = button(&document, "quiet", "");
    cancel.set_text_content(Some(&inner.tr("Cancel", "取消")));
    {
        let done = done.clone();
        let click = Closure::<dyn FnMut()>::new(move || {
            let _ = done.call1(&JsValue::NULL, &JsValue::NULL);
        });
        cancel
            .add_event_listener_with_callback("click", click.as_ref().unchecked_ref())
            .ok();
        click.forget();
    }
    let save = button(&document, "primary", "");
    save.set_text_content(Some(&inner.tr("Save", "保存")));
    {
        let items = items.clone();
        let done = done.clone();
        let click = Closure::<dyn FnMut()>::new(move || {
            let clean: Vec<Script> = items
                .borrow()
                .iter()
                .filter(|item| !item.name.trim().is_empty() || !item.command.trim().is_empty())
                .cloned()
                .collect();
            let value = value_json(&clean).unwrap_or_else(|_| Array::new().into());
            let _ = done.call1(&JsValue::NULL, &value);
        });
        save.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())
            .ok();
        click.forget();
    }
    row.append_child(&cancel).ok();
    row.append_child(&save).ok();
    box_element.append_child(&row).ok();
}

fn draw_script_rows(inner: &Inner, items: &Rc<RefCell<Vec<Script>>>, list: &Element) {
    remove_children(list);
    let document = inner.document.clone();
    let snapshot = items.borrow().clone();
    for (index, item) in snapshot.into_iter().enumerate() {
        let row = widget(&document, "div", "script-row", None);
        let name = widget(&document, "input", "", None)
            .dyn_into::<HtmlInputElement>()
            .expect("an input");
        name.set_value(&item.name);
        name.set_placeholder(&inner.tr("Name (Dev server)", "名称（开发服务器）"));
        name.set_spellcheck(false);
        {
            let items = items.clone();
            let input = name.clone();
            let listener = Closure::<dyn FnMut(Event)>::new(move |_| {
                if let Some(item) = items.borrow_mut().get_mut(index) {
                    item.name = input.value();
                }
            });
            name.add_event_listener_with_callback("input", listener.as_ref().unchecked_ref())
                .ok();
            listener.forget();
        }
        let command = widget(&document, "input", "", None)
            .dyn_into::<HtmlInputElement>()
            .expect("an input");
        command.set_value(&item.command);
        command.set_placeholder("npm run dev");
        command.set_spellcheck(false);
        {
            let items = items.clone();
            let input = command.clone();
            let listener = Closure::<dyn FnMut(Event)>::new(move |_| {
                if let Some(item) = items.borrow_mut().get_mut(index) {
                    item.command = input.value();
                }
            });
            command
                .add_event_listener_with_callback("input", listener.as_ref().unchecked_ref())
                .ok();
            listener.forget();
        }
        let setup = widget(&document, "label", "setup", None);
        let check = widget(&document, "input", "", None)
            .dyn_into::<HtmlInputElement>()
            .expect("an input");
        check.set_type("checkbox");
        check.set_checked(item.setup);
        {
            let items = items.clone();
            let box_check = check.clone();
            let listener = Closure::<dyn FnMut(Event)>::new(move |_| {
                if let Some(item) = items.borrow_mut().get_mut(index) {
                    item.setup = box_check.checked();
                }
            });
            check
                .add_event_listener_with_callback("change", listener.as_ref().unchecked_ref())
                .ok();
            listener.forget();
        }
        setup.append_child(&check).ok();
        setup
            .append_child(&text_node(
                &document,
                "",
                &inner.tr("Run in new worktrees", "新工作树中自动运行"),
            ))
            .ok();
        let remove = button(&document, "icon", &inner.tr("Remove", "移除"));
        if let Some(glyph) = icon(&inner.bindings, "close") {
            remove.append_child(&glyph).ok();
        }
        {
            let items = items.clone();
            let list = list.clone();
            let weak = inner.weak.clone();
            let click = Closure::<dyn FnMut()>::new(move || {
                items.borrow_mut().remove(index);
                if let Some(rc) = weak.upgrade() {
                    let inner = rc.borrow();
                    draw_script_rows(&inner, &items, &list);
                }
            });
            remove
                .add_event_listener_with_callback("click", click.as_ref().unchecked_ref())
                .ok();
            click.forget();
        }
        row.append_child(&name).ok();
        row.append_child(&command).ok();
        row.append_child(&setup).ok();
        row.append_child(&remove).ok();
        list.append_child(&row).ok();
    }
}

fn suggest_worktree_branch(bindings: &Bindings) -> String {
    let input = bindings.view.as_ref().is_undefined();
    let _ = input;
    let text = window()
        .ok()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("input"))
        .and_then(|input| input.dyn_into::<HtmlTextAreaElement>().ok())
        .map(|input| input.value())
        .unwrap_or_default();
    let date = js_sys::Date::new_0()
        .to_iso_string()
        .as_string()
        .unwrap_or_default();
    let date: String = date.chars().take(10).collect();
    workbench_files::suggest_branch(&text, &date)
}

fn choose_worktree_action(inner: &Inner, base: String) -> Function {
    let weak = inner.weak.clone();
    inner.guarded(move || {
        if let Some(rc) = weak.upgrade() {
            let base = base.clone();
            spawn_local(async move {
                if let Err(error) = choose_worktree(&rc, &base).await {
                    report_failure(&rc, error);
                }
            });
        }
    })
}

async fn choose_worktree(rc: &Rc<RefCell<Inner>>, base: &str) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let chinese = chinese();
    let branch_label = if base.is_empty() { "HEAD" } else { base };
    let detail = if chinese {
        format!(
            "会话将获得独立目录，基于 {branch_label} 新建分支，可与其他会话并行而不影响当前检出。分支名："
        )
    } else {
        format!(
            "The conversation gets a folder of its own on a new branch from {branch_label}, \
             so it can work beside others without touching your checkout. Name the branch:"
        )
    };
    let Some(branch) = ask(
        &bindings,
        words(chinese, "New worktree", "新工作树"),
        detail,
        suggest_worktree_branch(&bindings),
        words(chinese, "Use worktree", "使用工作树"),
    )
    .await?
    else {
        return Ok(());
    };
    let branch = branch.trim().to_owned();
    if branch.is_empty() {
        return Ok(());
    }
    let object = Object::new();
    Reflect::set(
        &object,
        &JsValue::from_str("branch"),
        &JsValue::from_str(&branch),
    )?;
    Reflect::set(
        &object,
        &JsValue::from_str("base"),
        &JsValue::from_str(if base.is_empty() { "HEAD" } else { base }),
    )?;
    set_field(&bindings.view, "nextWorktree", &object)?;
    rc.borrow_mut().draw_branch();
    Ok(())
}

async fn switch_branch(rc: &Rc<RefCell<Inner>>, branch: String) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let mut fields = place_fields(&bindings)?;
    fields.push(("action", JsValue::from_str("switch")));
    fields.push(("branch", JsValue::from_str(&branch)));
    await_promise(api_post(&bindings, "git", fields)).await?;
    let text = if chinese() {
        format!("已切换到 {branch}")
    } else {
        format!("On {branch}")
    };
    toast(rc, text);
    refresh_task(rc, true).await
}

async fn new_branch(rc: &Rc<RefCell<Inner>>, current: String) -> Result<(), JsValue> {
    let bindings = rc.borrow().bindings.clone();
    let chinese = chinese();
    let head = if current.is_empty() {
        "HEAD".to_owned()
    } else {
        current
    };
    let detail = if chinese {
        format!("基于 {head}；未提交的改动会一起带过去。")
    } else {
        format!("From {head}; your changes come along.")
    };
    let Some(branch) = ask(
        &bindings,
        words(chinese, "New branch", "新建分支"),
        detail,
        suggest_worktree_branch(&bindings),
        words(chinese, "Create", "创建"),
    )
    .await?
    else {
        return Ok(());
    };
    let branch = branch.trim().to_owned();
    if branch.is_empty() {
        return Ok(());
    }
    let mut fields = place_fields(&bindings)?;
    fields.push(("action", JsValue::from_str("branch")));
    fields.push(("branch", JsValue::from_str(&branch)));
    await_promise(api_post(&bindings, "git", fields)).await?;
    refresh_task(rc, true).await
}

impl Inner {
    fn branch_click(&mut self) {
        let summary = self.summary.clone().unwrap_or_default();
        if !summary.repo {
            return;
        }
        let others: Vec<String> = summary
            .branches
            .iter()
            .filter(|branch| **branch != summary.branch)
            .cloned()
            .collect();
        let switching = session(&self.bindings).is_some();
        let chinese = self.zh();
        let head = if summary.branch.is_empty() {
            "HEAD".to_owned()
        } else {
            summary.branch.clone()
        };
        let mut before = Vec::new();
        let after;
        let select: Rc<dyn Fn(String)>;
        if switching {
            let mut heading = format!("{} {head}", words(chinese, "On", "当前"));
            if summary.changes > 0 {
                heading.push_str(&format!(
                    " · {} {}",
                    summary.changes,
                    words(chinese, "changed", "个改动")
                ));
            }
            before.push(MenuRow::heading(&heading));
            let weak = self.weak.clone();
            select = Rc::new(move |branch: String| {
                let Some(rc) = weak.upgrade() else { return };
                spawn_local(async move {
                    if let Err(error) = switch_branch(&rc, branch).await {
                        report_failure(&rc, error);
                    }
                });
            });
            let weak = self.weak.clone();
            let new = self.guarded(move || {
                if let Some(rc) = weak.upgrade() {
                    let current = rc
                        .borrow()
                        .summary
                        .as_ref()
                        .map(|summary| summary.branch.clone())
                        .unwrap_or_default();
                    spawn_local(async move {
                        if let Err(error) = new_branch(&rc, current).await {
                            report_failure(&rc, error);
                        }
                    });
                }
            });
            let weak = self.weak.clone();
            let git = self.guarded(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.borrow_mut().open_panel("git");
                }
            });
            after = vec![
                MenuRow::rule(),
                MenuRow::action(&words(chinese, "New branch…", "新建分支…"), new),
                MenuRow::rule(),
                MenuRow::action(&words(chinese, "Open the Git panel", "打开 Git 面板"), git),
            ];
        } else {
            before.push(MenuRow::heading(&words(
                chinese,
                "Where the conversation works",
                "会话工作位置",
            )));
            let checked = if next_worktree(&self.bindings).is_some() {
                ""
            } else {
                "✓ "
            };
            let local = format!("{checked}{} · {head}", words(chinese, "Local", "本地"));
            let weak = self.weak.clone();
            let clear = self.guarded(move || {
                if let Some(inner) = weak.upgrade() {
                    let mut inner = inner.borrow_mut();
                    set_field(&inner.bindings.view, "nextWorktree", &JsValue::NULL).ok();
                    inner.draw_branch();
                }
            });
            before.push(MenuRow::action(&local, clear));
            before.push(MenuRow::action(
                &if chinese {
                    format!("基于 {head} 新建工作树…")
                } else {
                    format!("New worktree from {head}…")
                },
                choose_worktree_action(self, head.clone()),
            ));
            if !others.is_empty() {
                before.push(MenuRow::rule());
                before.push(MenuRow::heading(&words(
                    chinese,
                    "New worktree from another branch",
                    "基于其他分支新建工作树",
                )));
            }
            let weak = self.weak.clone();
            select = Rc::new(move |branch: String| {
                let Some(rc) = weak.upgrade() else { return };
                spawn_local(async move {
                    if let Err(error) = choose_worktree(&rc, &branch).await {
                        report_failure(&rc, error);
                    }
                });
            });
            after = Vec::new();
        }
        self.branch_menu(before, others, select, after, switching);
    }

    fn branch_menu(
        &mut self,
        before: Vec<MenuRow>,
        branches: Vec<String>,
        select: Rc<dyn Fn(String)>,
        after: Vec<MenuRow>,
        switching: bool,
    ) {
        let closed = self
            .bindings
            .toggle_menu_closed
            .call1(&JsValue::NULL, &self.branch_chip)
            .ok()
            .is_some_and(|value| value.is_truthy());
        if closed {
            return;
        }
        let _ = self.bindings.close_menus.call0(&JsValue::NULL);
        set_field(&self.bindings.view, "menuFrom", &self.branch_chip).ok();
        self.branch_chip.set_attribute("aria-expanded", "true").ok();
        let pop = widget(&self.document, "div", "pop branches-menu", None);
        pop.set_attribute("role", "dialog").ok();
        pop.set_attribute("aria-label", &self.tr("Choose a branch", "选择分支"))
            .ok();
        self.append_actions(&pop, &before, "branch-before");
        let search = widget(&self.document, "input", "", None)
            .dyn_into::<HtmlInputElement>()
            .expect("an input");
        search.set_type("search");
        search.set_placeholder(&self.tr("Search branches", "搜索分支"));
        search
            .set_attribute("aria-label", &self.tr("Search branches", "搜索分支"))
            .ok();
        search.set_attribute("aria-controls", "branch-list").ok();
        search.set_autocomplete("off");
        let list = widget(&self.document, "div", "branch-list", None);
        list.set_id("branch-list");
        list.set_attribute("role", "menu").ok();
        list.set_attribute("aria-label", &self.tr("Branches", "分支"))
            .ok();
        fill_branch_list(self, &list, &branches, "", switching, &select);
        {
            let weak = self.weak.clone();
            let list = list.clone();
            let search = search.clone();
            let _branches = branches.clone();
            let select = select.clone();
            let keydown = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
                if event.is_composing() || event.ctrl_key() || event.meta_key() || event.alt_key() {
                    return;
                }
                let Some(inner) = weak.upgrade() else { return };
                let inner = inner.borrow();
                let target = event
                    .target()
                    .and_then(|target| target.dyn_into::<web_sys::Node>().ok());
                let on_search = target
                    .as_ref()
                    .is_some_and(|target| search.is_same_node(Some(target)));
                let in_list = target
                    .as_ref()
                    .is_some_and(|target| list.contains(Some(target)));
                if !on_search && !in_list {
                    return;
                }
                let items = list.query_selector_all("button").ok();
                let len = items
                    .as_ref()
                    .map(|items| items.length() as usize)
                    .unwrap_or(0);
                let active = inner.document.active_element().and_then(|element| {
                    (0..len).find(|index| {
                        items
                            .as_ref()
                            .and_then(|items| items.item(*index as u32))
                            .is_some_and(|node| node.is_same_node(Some(&element)))
                    })
                });
                if event.key() == "Enter" && on_search {
                    event.prevent_default();
                    if let Some(first) = items
                        .as_ref()
                        .and_then(|items| items.item(0))
                        .and_then(|node| node.dyn_into::<HtmlElement>().ok())
                    {
                        first.click();
                    }
                    return;
                }
                let nav = match event.key().as_str() {
                    "ArrowDown" => Some(workbench_files::NavKey::Down),
                    "ArrowUp" => Some(workbench_files::NavKey::Up),
                    "Home" => Some(workbench_files::NavKey::Home),
                    "End" => Some(workbench_files::NavKey::End),
                    _ => None,
                };
                let Some(nav) = nav else { return };
                if matches!(
                    nav,
                    workbench_files::NavKey::Home | workbench_files::NavKey::End
                ) && active.is_none()
                {
                    return;
                }
                event.prevent_default();
                if let Some(index) = workbench_files::next_focus(len, active, nav)
                    && let Some(node) = items
                        .as_ref()
                        .and_then(|items| items.item(index as u32))
                        .and_then(|node| node.dyn_into::<HtmlElement>().ok())
                {
                    let _ = node.focus();
                }
                let _ = &list;
                let _ = &select;
            });
            pop.add_event_listener_with_callback("keydown", keydown.as_ref().unchecked_ref())
                .ok();
            keydown.forget();
        }
        pop.append_child(&search).ok();
        pop.append_child(&list).ok();
        self.append_actions(&pop, &after, "branch-after");
        if let Some(body) = self.document.body() {
            body.append_child(&pop).ok();
        }
        place_branch_popup(self, &pop, &list, &self.branch_chip);
        {
            let weak = self.weak.clone();
            let list = list.clone();
            let pop_for_input = pop.clone();
            let search_value = search.clone();
            let branches_for_input = branches.clone();
            let select = select.clone();
            let input = Closure::<dyn FnMut(Event)>::new(move |_| {
                let Some(inner) = weak.upgrade() else { return };
                let inner = inner.borrow();
                fill_branch_list(
                    &inner,
                    &list,
                    &branches_for_input,
                    &search_value.value(),
                    switching,
                    &select,
                );
                place_branch_popup(&inner, &pop_for_input, &list, &inner.branch_chip);
            });
            search
                .add_event_listener_with_callback("input", input.as_ref().unchecked_ref())
                .ok();
            input.forget();
        }
        let _ = search.focus();
        let _ = self
            .bindings
            .watch_menu
            .call2(&JsValue::NULL, &pop, &self.branch_chip);
    }

    fn append_actions(&self, pop: &Element, rows: &[MenuRow], class: &str) {
        if rows.is_empty() {
            return;
        }
        let box_element = widget(&self.document, "div", class, None);
        let weak = self.weak.clone();
        for row in rows {
            if row.rule {
                box_element
                    .append_child(&widget(&self.document, "hr", "", None))
                    .ok();
            } else if let Some(heading) = &row.heading {
                box_element
                    .append_child(&widget(&self.document, "div", "sub", Some(heading)))
                    .ok();
            } else if let Some(action) = &row.action {
                let node = button(&self.document, &row.class, "");
                node.set_text_content(Some(&row.label));
                let action = action.clone();
                let weak = weak.clone();
                let click = Closure::<dyn FnMut()>::new(move || {
                    if let Some(inner) = weak.upgrade() {
                        let _ = inner.borrow().bindings.close_menus.call0(&JsValue::NULL);
                    }
                    let _ = action.call0(&JsValue::NULL);
                });
                node.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())
                    .ok();
                click.forget();
                box_element.append_child(&node).ok();
            }
        }
        pop.append_child(&box_element).ok();
    }
}

fn fill_branch_list(
    inner: &Inner,
    list: &Element,
    branches: &[String],
    query: &str,
    switching: bool,
    select: &Rc<dyn Fn(String)>,
) {
    remove_children(list);
    let found = workbench_files::filter_branches(branches, query);
    let weak = inner.weak.clone();
    for name in found {
        let label = if switching {
            let chinese = inner.zh();
            if chinese {
                format!("切换到 {name}")
            } else {
                format!("Switch to {name}")
            }
        } else {
            name.to_owned()
        };
        let label = label.as_str();
        let node = button(&inner.document, "", "");
        node.set_text_content(Some(label));
        node.set_title(name);
        node.set_tab_index(-1);
        node.set_attribute("role", "menuitem").ok();
        let select = select.clone();
        let chosen = name.to_owned();
        let weak = weak.clone();
        let click = Closure::<dyn FnMut()>::new(move || {
            if let Some(inner) = weak.upgrade() {
                let _ = inner.borrow().bindings.close_menus.call0(&JsValue::NULL);
            }
            select(chosen.to_owned());
        });
        node.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())
            .ok();
        click.forget();
        list.append_child(&node).ok();
    }
    if list.child_element_count() == 0 {
        let chinese = inner.zh();
        let text = if query.trim().is_empty() {
            if chinese {
                "没有其他分支"
            } else {
                "No other branches"
            }
        } else if chinese {
            "没有匹配的分支"
        } else {
            "No branches match"
        };
        list.append_child(&widget(&inner.document, "p", "empty", Some(text)))
            .ok();
    }
}

fn place_branch_popup(inner: &Inner, pop: &Element, list: &Element, chip: &Element) {
    let box_rect = chip.get_bounding_client_rect();
    let inner_height = inner
        .window
        .inner_height()
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or(1080.0);
    let inner_width = inner
        .window
        .inner_width()
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or(1440.0);
    let below_room = inner_height - box_rect.bottom() - 16.0;
    let above_room = box_rect.top() - 16.0;
    let pop_height = pop
        .dyn_ref::<HtmlElement>()
        .map(HtmlElement::offset_height)
        .unwrap_or(0);
    let list_height_measured = list
        .dyn_ref::<HtmlElement>()
        .map(HtmlElement::offset_height)
        .unwrap_or(0);
    let below = below_room >= pop_height as f64 || below_room >= above_room;
    let chrome = (pop_height - list_height_measured) as f64;
    let list_height = ((if below { below_room } else { above_room }) - chrome).clamp(0.0, 320.0);
    if let Some(list) = list.dyn_ref::<HtmlElement>() {
        list.style()
            .set_property("max-height", &format!("{list_height}px"))
            .ok();
    }
    let left = (box_rect.right()
        - pop
            .dyn_ref::<HtmlElement>()
            .map(HtmlElement::offset_width)
            .unwrap_or(0) as f64)
        .max(8.0)
        .min(
            inner_width
                - pop
                    .dyn_ref::<HtmlElement>()
                    .map(HtmlElement::offset_width)
                    .unwrap_or(0) as f64
                - 8.0,
        );
    let top = if below {
        box_rect.bottom() + 6.0
    } else {
        (box_rect.top() - pop_height as f64 - 6.0).max(8.0)
    };
    if let Some(pop) = pop.dyn_ref::<HtmlElement>() {
        let style = pop.style();
        style.set_property("left", &format!("{left}px")).ok();
        style.set_property("top", &format!("{top}px")).ok();
        let origin = (box_rect.left() + box_rect.width() / 2.0 - left)
            .max(0.0)
            .min(
                pop.dyn_ref::<HtmlElement>()
                    .map(HtmlElement::offset_width)
                    .unwrap_or(0) as f64,
            );
        style
            .set_property(
                "transform-origin",
                &format!("{origin}px {}", if below { "top" } else { "bottom" }),
            )
            .ok();
    }
}
