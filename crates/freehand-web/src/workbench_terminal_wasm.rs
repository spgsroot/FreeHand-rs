//! The page's line to the terminal drawer controller.
//!
//! The screen is already [`crate::terminal_wasm`]; this handle owns only the tabs, attachment to a
//! session, polling gate, size limits and the textarea's key/paste rules. [`crate::panels_wasm`]
//! owns the dock's DOM; the page keeps the HTTP calls and the pty.

use js_sys::{Function, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use web_sys::{Element, KeyboardEvent};

use crate::terminal::KeyEvent;
use crate::workbench_terminal::{
    self, KeyDecision, TerminalList, TerminalPanel as Panel, TerminalTab,
};

fn json<T: serde::Serialize>(value: &T) -> Result<String, JsValue> {
    serde_json::to_string(value).map_err(|error| JsValue::from_str(&error.to_string()))
}

#[wasm_bindgen]
pub struct TerminalPanel {
    inner: Panel,
    clicks: Vec<Closure<dyn FnMut()>>,
}

impl Default for TerminalPanel {
    fn default() -> Self {
        Self::new(workbench_terminal::TERMINAL_DEFAULT_HEIGHT)
    }
}

#[wasm_bindgen]
impl TerminalPanel {
    #[wasm_bindgen(constructor)]
    pub fn new(height: u32) -> TerminalPanel {
        TerminalPanel {
            inner: Panel::new(height),
            clicks: Vec::new(),
        }
    }

    pub fn show(&mut self) {
        self.inner.show();
    }

    pub fn hide(&mut self) {
        self.inner.hide();
    }

    pub fn toggle(&mut self) {
        self.inner.toggle();
    }

    pub fn hidden(&self) -> bool {
        self.inner.hidden()
    }

    pub fn height(&self) -> u32 {
        self.inner.height()
    }

    pub fn set_height(&mut self, height: u32, inner_height: u32) {
        self.inner.set_height(height, inner_height);
    }

    pub fn revision(&self) -> f64 {
        self.inner.revision() as f64
    }

    /// A conversation switch: returns whether the visible drawer should load again.
    pub fn session_changed(&mut self, owner: &str) -> bool {
        self.inner.session_changed(owner)
    }

    pub fn live(&self, revision: f64, session: &str) -> bool {
        self.inner.live(revision as u64, session)
    }

    /// Follow the page's conversation without discarding the list or invalidating requests.
    pub fn attach(&mut self, owner: &str) {
        self.inner.attach(owner);
    }

    pub fn owner(&self) -> String {
        self.inner.owner().to_owned()
    }

    /// Take `GET /api/workbench/terminals`; JSON is `{items: [...]}`.
    pub fn listed(&mut self, owner: &str, list_json: &str) -> Result<(), JsValue> {
        let list: TerminalList = serde_json::from_str(list_json)
            .map_err(|error| JsValue::from_str(&format!("terminals: {error}")))?;
        self.inner.listed(owner, list);
        Ok(())
    }

    /// Add a started terminal, as JSON, and make it current.
    pub fn started(&mut self, tab_json: &str) -> Result<(), JsValue> {
        let tab: TerminalTab = serde_json::from_str(tab_json)
            .map_err(|error| JsValue::from_str(&format!("terminal: {error}")))?;
        self.inner.started(tab);
        Ok(())
    }

    pub fn choose(&mut self, id: &str) -> bool {
        self.inner.choose(id).is_some()
    }

    /// Close a tab; returns the current tab's id, or empty when the list is now empty.
    pub fn closed(&mut self, id: &str) -> String {
        self.inner
            .closed(id)
            .map(|tab| tab.id.clone())
            .unwrap_or_default()
    }

    /// The visible title for a tab id.
    pub fn title(&self, id: &str, chinese: bool) -> Option<String> {
        self.inner
            .tabs()
            .iter()
            .find(|tab| tab.id == id)
            .map(|tab| self.inner.title(tab, chinese))
    }

    /// The poll request for the current tab: `{id, after}`, or empty.
    pub fn poll_json(&self) -> Option<String> {
        let (id, after) = self.inner.poll_request()?;
        json(&serde_json::json!({"id": id, "after": after})).ok()
    }

    /// Rows and columns after the page's minimums.
    pub fn fit(&self, rows: u32, cols: u32) -> String {
        let (rows, cols) = self.inner.fit(rows as usize, cols as usize);
        format!("{rows},{cols}")
    }

    /// The drawer height while dragging, clamped to the page's limits.
    #[wasm_bindgen(js_name = dragHeight)]
    pub fn drag_height(&self, from: u32, start_y: f64, current_y: f64, inner_height: u32) -> u32 {
        self.inner
            .drag_height(from, start_y, current_y, inner_height)
    }

    pub fn tabs_json(&self) -> Result<String, JsValue> {
        json(&self.inner.tabs())
    }

    pub fn current_json(&self) -> Option<String> {
        self.inner.current().and_then(|tab| json(tab).ok())
    }

    /// Draw the terminal tab strip; choosing or closing a tab is forwarded to the page's
    /// lifecycle owner, which owns the PTY and screen reset.
    pub fn render_tabs(
        &mut self,
        container: Element,
        chinese: bool,
        transport: JsValue,
    ) -> Result<(), JsValue> {
        self.clicks.clear();
        let document = container
            .owner_document()
            .ok_or_else(|| JsValue::from_str("the tab strip has no document"))?;
        while let Some(child) = container.first_child() {
            let _ = container.remove_child(&child);
        }
        for tab in self.inner.tabs() {
            let node = document.create_element("span")?;
            let active = self
                .inner
                .current()
                .is_some_and(|current| current.id == tab.id);
            node.set_class_name(if active { "term-tab on" } else { "term-tab" });
            let pick = document.create_element("button")?;
            pick.set_attribute("type", "button")?;
            pick.set_text_content(Some(&self.inner.title(tab, chinese)));
            {
                let transport = transport.clone();
                let id = tab.id.clone();
                let callback = Closure::<dyn FnMut()>::new(move || {
                    call(&transport, "choose", &id);
                });
                pick.add_event_listener_with_callback("click", callback.as_ref().unchecked_ref())?;
                self.clicks.push(callback);
            }
            let close = document.create_element("button")?;
            close.set_class_name("icon");
            close.set_attribute("type", "button")?;
            close.set_attribute(
                "aria-label",
                if chinese {
                    "关闭此终端"
                } else {
                    "Close this terminal"
                },
            )?;
            close.set_attribute(
                "title",
                if chinese {
                    "关闭此终端"
                } else {
                    "Close this terminal"
                },
            )?;
            if let Some(icon) = function(&transport, "icon")
                .and_then(|icon| icon.call1(&transport, &JsValue::from_str("close")).ok())
                .and_then(|icon| icon.dyn_into::<Element>().ok())
            {
                let _ = close.append_child(&icon);
            }
            {
                let transport = transport.clone();
                let id = tab.id.clone();
                let callback = Closure::<dyn FnMut()>::new(move || {
                    call(&transport, "close", &id);
                });
                close
                    .add_event_listener_with_callback("click", callback.as_ref().unchecked_ref())?;
                callback.forget();
            }
            let _ = node.append_child(&pick);
            let _ = node.append_child(&close);
            let _ = container.append_child(&node);
        }
        Ok(())
    }
}

fn function(transport: &JsValue, name: &str) -> Option<Function> {
    Reflect::get(transport, &JsValue::from_str(name))
        .ok()?
        .dyn_into::<Function>()
        .ok()
}

fn call(transport: &JsValue, name: &str, argument: &str) {
    if let Some(function) = function(transport, name) {
        let _ = function.call1(transport, &JsValue::from_str(argument));
    }
}

/// The bytes a real key event sends, or empty when the browser should keep the event.
#[wasm_bindgen]
pub fn terminal_key_action(event: &KeyboardEvent, has_selection: bool, app_cursor: bool) -> String {
    let key = event.key();
    match workbench_terminal::key_decision(
        &KeyEvent {
            key: &key,
            ctrl: event.ctrl_key(),
            alt: event.alt_key(),
            meta: event.meta_key(),
            shift: event.shift_key(),
            composing: event.is_composing(),
        },
        has_selection,
        app_cursor,
    ) {
        KeyDecision::Send(value) => value,
        KeyDecision::Ignore | KeyDecision::Nothing => String::new(),
    }
}

#[wasm_bindgen]
pub fn terminal_paste(text: &str, bracketed: bool) -> String {
    workbench_terminal::paste(text, bracketed)
}

#[wasm_bindgen]
pub fn terminal_clear_input() -> String {
    workbench_terminal::clear_input().to_owned()
}

#[wasm_bindgen]
pub fn terminal_status(exit: Option<i32>, cwd_short: &str, chinese: bool) -> String {
    let tab = TerminalTab {
        exit,
        cwd: cwd_short.to_owned(),
        ..TerminalTab::default()
    };
    workbench_terminal::status(&tab, |path| path.to_owned(), chinese)
}

#[cfg(all(test, target_arch = "wasm32"))]
mod browser_tests {
    use super::*;
    use web_sys::KeyboardEventInit;

    fn event(key: &str, ctrl: bool, meta: bool, composing: bool) -> KeyboardEvent {
        let init = KeyboardEventInit::new();
        init.set_key(key);
        init.set_ctrl_key(ctrl);
        init.set_meta_key(meta);
        init.set_is_composing(composing);
        KeyboardEvent::new_with_keyboard_event_init_dict("keydown", &init).unwrap()
    }

    #[wasm_bindgen_test::wasm_bindgen_test]
    fn real_key_events_keep_copy_and_paste_but_send_terminal_keys() {
        assert_eq!(
            terminal_key_action(&event("c", true, false, false), true, false),
            ""
        );
        assert_eq!(
            terminal_key_action(&event("v", false, true, false), false, false),
            ""
        );
        assert_eq!(
            terminal_key_action(&event("a", false, false, false), false, false),
            ""
        );
        assert_eq!(
            terminal_key_action(&event("Enter", false, false, false), false, false),
            "\r"
        );
        assert_eq!(
            terminal_key_action(&event("ArrowUp", false, false, false), false, true),
            "\x1bOA"
        );
    }

    #[wasm_bindgen_test::wasm_bindgen_test]
    fn terminal_tabs_are_real_buttons_with_choose_and_close_events() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use web_sys::HtmlElement;

        let document = web_sys::window().unwrap().document().unwrap();
        let host = document.create_element("div").unwrap();
        document.body().unwrap().append_child(&host).unwrap();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let transport = js_sys::Object::new();
        for name in ["choose", "close"] {
            let calls = calls.clone();
            let key = name.to_owned();
            let name = key.clone();
            let callback = Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
                calls
                    .borrow_mut()
                    .push(format!("{name}:{}", value.as_string().unwrap_or_default()));
            });
            js_sys::Reflect::set(&transport, &JsValue::from_str(&key), callback.as_ref()).unwrap();
            callback.forget();
        }
        let mut panel = TerminalPanel::new(260);
        panel.show();
        panel
            .listed(
                "s1",
                r#"{"items":[{"id":"a","name":"","cwd":"/p"},{"id":"b","name":"Dev","cwd":"/p"}]}"#,
            )
            .unwrap();
        panel
            .render_tabs(host.clone(), false, transport.into())
            .unwrap();
        assert_eq!(host.query_selector_all(".term-tab").unwrap().length(), 2);
        let first = host
            .query_selector(".term-tab button")
            .unwrap()
            .unwrap()
            .dyn_into::<HtmlElement>()
            .unwrap();
        assert_eq!(first.get_attribute("type").as_deref(), Some("button"));
        first.click();
        assert_eq!(calls.borrow().last().map(String::as_str), Some("choose:a"));
        let close = host
            .query_selector(".term-tab .icon")
            .unwrap()
            .unwrap()
            .dyn_into::<HtmlElement>()
            .unwrap();
        close.click();
        assert_eq!(calls.borrow().last().map(String::as_str), Some("close:a"));
        host.remove();
    }

    #[wasm_bindgen_test::wasm_bindgen_test]
    fn a_panel_keeps_real_tab_state_and_paste_rules() {
        let mut panel = TerminalPanel::new(260);
        assert!(panel.hidden());
        panel.show();
        panel
            .listed(
                "s1",
                r#"{"items":[{"id":"a","name":"","cwd":"/p","cursor":4}]}"#,
            )
            .unwrap();
        assert_eq!(panel.title("a", false).as_deref(), Some("Terminal 1"));
        assert_eq!(
            panel.poll_json().as_deref(),
            Some(r#"{"after":4,"id":"a"}"#)
        );
        assert_eq!(panel.fit(2, 10), "4,20");
        assert_eq!(terminal_paste("hi", true), "\x1b[200~hi\x1b[201~");
    }
}
