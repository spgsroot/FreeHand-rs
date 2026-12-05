//! The page's line to the Rust workbench model.
//!
//! Each export is a thin adapter: browser objects come in, the environment's effects (localStorage,
//! history, timers, fetch) stay with the caller, and every decision stays in [`navigation`] and
//! [`ui_state`]. Keeping the seam this small means a JavaScript page and the WebAssembly page use the
//! same rules and neither grows a second copy of them.

use std::collections::BTreeMap;

use wasm_bindgen::prelude::*;
use web_sys::Window;

use crate::navigation::{self, DEFAULT_KEYS, OpenTarget, PANEL_TABS, PanelState, SECTIONS};
use crate::ui_state::{self, Change, Failure, Flush, SavedState as SavedStateMap};

fn window() -> Result<Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
}

/// Where opening a workbench page sent the page.
#[wasm_bindgen]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenKind {
    Ignored,
    Drawer,
    Terminal,
    Settings,
}

/// The result of `WorkbenchNav.open()`: the kind, plus the Settings page when there is one.
#[wasm_bindgen]
pub struct Opened {
    kind: OpenKind,
    page: Option<String>,
}

#[wasm_bindgen]
impl Opened {
    pub fn kind(&self) -> OpenKind {
        self.kind
    }

    pub fn settings_page(&self) -> Option<String> {
        self.page.clone()
    }
}

/// The workbench's selected page and side drawer.
#[wasm_bindgen]
pub struct WorkbenchNav {
    inner: navigation::Workbench,
}

impl Default for WorkbenchNav {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
impl WorkbenchNav {
    #[wasm_bindgen(constructor)]
    pub fn new() -> WorkbenchNav {
        WorkbenchNav {
            inner: navigation::Workbench::new(),
        }
    }

    pub fn selected(&self) -> String {
        self.inner.selected().to_owned()
    }

    pub fn drawer(&self) -> Option<String> {
        self.inner
            .drawer()
            .map(|drawer| match drawer {
                navigation::Drawer::Workbench => "workbench",
                navigation::Drawer::Changes => "changes",
                navigation::Drawer::Files => "files",
                navigation::Drawer::Context => "context",
            })
            .map(str::to_owned)
    }

    pub fn open(&mut self, key: Option<String>) -> Opened {
        match self.inner.open(key.as_deref()) {
            OpenTarget::Ignored => Opened {
                kind: OpenKind::Ignored,
                page: None,
            },
            OpenTarget::Drawer => Opened {
                kind: OpenKind::Drawer,
                page: None,
            },
            OpenTarget::Terminal => Opened {
                kind: OpenKind::Terminal,
                page: None,
            },
            OpenTarget::Settings(page) => Opened {
                kind: OpenKind::Settings,
                page: Some(page.to_owned()),
            },
        }
    }

    pub fn close(&mut self) -> bool {
        self.inner.close()
    }

    /// Returns the side panel tab the page should record in `freehand.panelTab`.
    pub fn open_panel(&mut self, key: &str, session: bool) -> Option<String> {
        self.inner.open_panel(key, session).map(str::to_owned)
    }

    pub fn toggle(
        &mut self,
        session: bool,
        changes: bool,
        repository: bool,
        preview: bool,
        saved: Option<String>,
    ) -> Option<String> {
        self.inner
            .toggle(PanelState {
                session,
                changes,
                repository,
                preview,
                saved: saved.as_deref(),
            })
            .map(str::to_owned)
    }

    pub fn active_panel_tab(&self) -> Option<String> {
        self.inner.active_panel_tab().map(str::to_owned)
    }

    pub fn label(&self, key: &str, chinese: bool) -> Option<String> {
        navigation::section(key).map(|section| {
            if chinese {
                section.chinese.to_owned()
            } else {
                section.label.to_owned()
            }
        })
    }

    pub fn detail(&self, key: &str, chinese: bool) -> Option<String> {
        navigation::section(key).map(|section| navigation::detail(section, chinese).to_owned())
    }
}

/// The page's stock shortcut for an action key.
#[wasm_bindgen]
pub fn workbench_default_key(action: &str) -> Option<String> {
    navigation::DEFAULT_KEYS
        .iter()
        .find(|(name, _)| *name == action)
        .map(|(_, key)| (*key).to_owned())
}

/// Number of pages in command-palette order, so the page need not repeat the list.
#[wasm_bindgen]
pub fn workbench_section_count() -> u32 {
    SECTIONS.len() as u32
}

/// The workbench page keys in command-palette order.
#[wasm_bindgen]
pub fn workbench_sections() -> Vec<String> {
    SECTIONS
        .iter()
        .map(|section| section.key.to_owned())
        .collect()
}

/// The shortcut actions the page ships with, in its declaration order.
#[wasm_bindgen]
pub fn workbench_default_key_actions() -> Vec<String> {
    DEFAULT_KEYS
        .iter()
        .map(|(action, _)| (*action).to_owned())
        .collect()
}

/// The side panel's tab keys in the order the page draws them.
#[wasm_bindgen]
pub fn workbench_panel_tabs() -> Vec<String> {
    PANEL_TABS.iter().map(|tab| tab.key.to_owned()).collect()
}

/// A side panel tab's visible label.
#[wasm_bindgen]
pub fn workbench_panel_label(key: &str, chinese: bool) -> Option<String> {
    PANEL_TABS.iter().find(|tab| tab.key == key).map(|tab| {
        if chinese {
            tab.chinese.to_owned()
        } else {
            tab.label.to_owned()
        }
    })
}

/// The URL `history.pushState` needs when a conversation opens, or `None` when already there.
#[wasm_bindgen]
pub fn open_session_url(hash: &str, session: &str) -> Option<String> {
    navigation::open_url(hash, session)
}

/// The URL `history.pushState` needs when leaving a conversation.
#[wasm_bindgen]
pub fn clear_session_url(hash: &str, pathname: &str) -> Option<String> {
    navigation::clear_url(hash, pathname)
}

#[wasm_bindgen]
pub fn location_hash() -> Option<String> {
    window()
        .ok()
        .and_then(|window| window.location().hash().ok())
}

#[wasm_bindgen]
pub fn location_pathname() -> Option<String> {
    window()
        .ok()
        .and_then(|window| window.location().pathname().ok())
}

/// Push the conversation address when it changed. Returns whether a push happened.
#[wasm_bindgen]
pub fn apply_open_session_url(hash: &str, session: &str) -> Result<bool, JsValue> {
    apply_url(navigation::open_url(hash, session))
}

/// Remove a conversation address with a push, so Back returns to the page before it.
#[wasm_bindgen]
pub fn apply_clear_session_url(hash: &str, pathname: &str) -> Result<bool, JsValue> {
    apply_url(navigation::clear_url(hash, pathname))
}

fn apply_url(url: Option<String>) -> Result<bool, JsValue> {
    let Some(url) = url else {
        return Ok(false);
    };
    window()?
        .history()?
        .push_state_with_url(&JsValue::NULL, "", Some(&url))?;
    Ok(true)
}

/// What `SavedState.flush_start()` wants the page to do.
#[wasm_bindgen]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlushKind {
    Wait,
    Idle,
    Send,
}

/// One flush step: a request body, or the reason there is nothing to send.
#[wasm_bindgen]
pub struct FlushStep {
    kind: FlushKind,
    ok: bool,
    seq: u32,
    body: Option<String>,
    keepalive: bool,
}

#[wasm_bindgen]
impl FlushStep {
    pub fn kind(&self) -> FlushKind {
        self.kind
    }

    /// For `Idle`: whether no sync warning remains.
    pub fn ok(&self) -> bool {
        self.ok
    }

    /// For `Send`: the request sequence number to pass back to `finish`.
    pub fn seq(&self) -> u32 {
        self.seq
    }

    /// For `Send`: the JSON body for `POST /api/workbench/state`.
    pub fn body(&self) -> Option<String> {
        self.body.clone()
    }

    /// For `Send`: whether the fetch must set `keepalive`.
    pub fn keepalive(&self) -> bool {
        self.keepalive
    }
}

/// A settled save.
#[wasm_bindgen]
pub struct FinishStep {
    ok: bool,
    reported: bool,
    ack: Option<String>,
}

#[wasm_bindgen]
impl FinishStep {
    /// Whether no sync warning remains.
    pub fn ok(&self) -> bool {
        self.ok
    }

    /// Whether this was the newest request and may update the warning.
    pub fn reported(&self) -> bool {
        self.reported
    }

    /// On success, the changes JSON to confirm to the desktop recovery backup.
    pub fn ack(&self) -> Option<String> {
        self.ack.clone()
    }
}

/// The page's mirrored localStorage values and save queue.
///
/// Construct it after `window.freehandSavedState` exists. The caller writes saved values only through
/// this object, drives the debounce from the `bool` returned by `set`/`remove`, sends `FlushStep`
/// bodies with fetch, and calls `finish` with `timed_out` when the 15-second abort fires.
#[wasm_bindgen]
pub struct SavedState {
    inner: ui_state::UiState,
    storage: Option<web_sys::Storage>,
}

#[wasm_bindgen]
impl SavedState {
    #[wasm_bindgen(constructor)]
    pub fn new(saved: JsValue) -> Result<SavedState, JsValue> {
        let saved = if saved.is_null() || saved.is_undefined() {
            JsValue::from_str("{}")
        } else {
            saved
        };
        let json = js_sys::JSON::stringify(&saved)?
            .as_string()
            .ok_or_else(|| JsValue::from_str("saved UI state is not a JSON object"))?;
        let saved: SavedStateMap = serde_json::from_str(&json)
            .map_err(|error| JsValue::from_str(&format!("saved UI state: {error}")))?;
        let window = window().ok();
        let storage = window
            .as_ref()
            .and_then(|window| window.local_storage().ok().flatten());
        let local = local_entries(storage.as_ref());
        let client = window
            .as_ref()
            .and_then(|window| window.crypto().ok())
            .map(|crypto| crypto.random_uuid())
            .unwrap_or_else(|| format!("{:.0}", js_sys::Date::now()));
        let inner = ui_state::UiState::load(client, saved.clone(), local);
        if let Some(storage) = &storage {
            for (key, value) in &saved {
                let _ = storage.set_item(key, value);
            }
        }
        Ok(SavedState { inner, storage })
    }

    /// A mirrored key's value, falling back to native storage for unmirrored keys.
    pub fn get(&self, key: &str) -> Option<String> {
        self.inner
            .get(key)
            .map(str::to_owned)
            .or_else(|| self.storage.as_ref()?.get_item(key).ok().flatten())
    }

    /// Mirror `localStorage.setItem`. Returns whether the debounce should restart.
    pub fn set(&mut self, key: &str, value: &str) -> bool {
        let scheduled = self.inner.set(key, value);
        if let Some(storage) = &self.storage {
            let _ = storage.set_item(key, value);
        }
        scheduled
    }

    /// Mirror `localStorage.removeItem`. Returns whether the debounce should restart.
    pub fn remove(&mut self, key: &str) -> bool {
        let scheduled = self.inner.remove(key);
        if let Some(storage) = &self.storage {
            let _ = storage.remove_item(key);
        }
        scheduled
    }

    /// A `storage` event from another tab.
    pub fn storage_changed(&mut self, key: &str, value: Option<String>) {
        self.inner.storage_changed(key, value.as_deref());
    }

    /// The next `{key: value}` to hand to the desktop recovery backup, as JSON.
    pub fn take_backup_json(&mut self) -> Option<String> {
        let (key, change) = self.inner.take_backup()?;
        let one: BTreeMap<String, Change> = [(key, change)].into();
        serde_json::to_string(&one).ok()
    }

    /// The desktop recovery backup could not be saved.
    pub fn backup_failed(&mut self) {
        self.inner.desktop_backup_failed();
    }

    /// The changes of a request that has not settled, for the desktop acknowledgement.
    pub fn changes_json(&self, seq: u32) -> Option<String> {
        self.inner.changes_json(u64::from(seq))
    }

    pub fn flush_start(&mut self, leaving: bool) -> FlushStep {
        match self.inner.flush_start(leaving) {
            Flush::Wait => FlushStep {
                kind: FlushKind::Wait,
                ok: false,
                seq: 0,
                body: None,
                keepalive: false,
            },
            Flush::Idle { ok } => FlushStep {
                kind: FlushKind::Idle,
                ok,
                seq: 0,
                body: None,
                keepalive: false,
            },
            Flush::Send(outgoing) => FlushStep {
                kind: FlushKind::Send,
                ok: true,
                seq: outgoing.seq as u32,
                body: Some(outgoing.body),
                keepalive: outgoing.keepalive,
            },
        }
    }

    /// Settle a send. `timed_out` distinguishes the 15-second abort from a fetch error.
    pub fn finish(
        &mut self,
        seq: u32,
        ok: bool,
        error: Option<String>,
        timed_out: bool,
    ) -> FinishStep {
        let failure = if timed_out {
            Failure::Timeout
        } else {
            Failure::Message(error.unwrap_or_else(|| "Failed to fetch".to_owned()))
        };
        let finished = self
            .inner
            .finish(u64::from(seq), if ok { Ok(()) } else { Err(failure) });
        FinishStep {
            ok: finished.ok,
            reported: finished.reported,
            ack: finished
                .ack
                .and_then(|changes| serde_json::to_string(&changes).ok()),
        }
    }

    pub fn error(&self) -> String {
        self.inner.error().to_owned()
    }

    pub fn has_pending(&self) -> bool {
        self.inner.has_pending()
    }
}

/// A JSON value for the desktop backup, parsed back so JavaScript receives an object, not text.
#[wasm_bindgen]
pub fn parse_json(text: &str) -> Result<JsValue, JsValue> {
    js_sys::JSON::parse(text)
}

fn local_entries(storage: Option<&web_sys::Storage>) -> Vec<(String, String)> {
    let Some(storage) = storage else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for index in 0..storage.length().unwrap_or(0) {
        let Some(key) = storage.key(index).ok().flatten() else {
            continue;
        };
        if let Some(value) = storage.get_item(&key).ok().flatten() {
            entries.push((key, value));
        }
    }
    entries
}

#[cfg(all(test, target_arch = "wasm32"))]
mod browser_tests {
    use super::*;
    use serde_json::Value;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn navigation_opens_closes_and_routes_like_the_page() {
        let mut nav = WorkbenchNav::new();
        assert_eq!(nav.selected(), "files");
        assert_eq!(nav.label("health", false).as_deref(), Some("About"));
        assert_eq!(nav.detail("health", false).as_deref(), Some("Settings"));
        assert_eq!(workbench_default_key("terminal").as_deref(), Some("Mod+J"));

        let opened = nav.open(Some("git".to_owned()));
        assert_eq!(opened.kind(), OpenKind::Drawer);
        assert_eq!(nav.selected(), "git");
        assert_eq!(nav.drawer().as_deref(), Some("workbench"));
        assert!(nav.close());
        assert_eq!(nav.drawer(), None);
        assert_eq!(nav.open(None).kind(), OpenKind::Drawer);
        assert_eq!(nav.selected(), "git");

        let terminal = nav.open(Some("terminal".to_owned()));
        assert_eq!(terminal.kind(), OpenKind::Terminal);
        assert_eq!(nav.selected(), "git");
        let settings = nav.open(Some("appearance".to_owned()));
        assert_eq!(settings.kind(), OpenKind::Settings);
        assert_eq!(settings.settings_page().as_deref(), Some("appearance"));
        assert_eq!(nav.open(Some("bogus".to_owned())).kind(), OpenKind::Ignored);

        assert_eq!(nav.open_panel("preview", true).as_deref(), Some("preview"));
        assert_eq!(nav.active_panel_tab().as_deref(), Some("preview"));
        assert_eq!(nav.toggle(false, false, false, false, None), None);
        assert_eq!(nav.active_panel_tab(), None);
    }

    #[wasm_bindgen_test]
    fn history_helpers_push_and_clear_the_session_fragment() {
        let window = web_sys::window().unwrap();
        let original = window.location().href().unwrap();

        assert!(apply_open_session_url("", "wasm-navigation-test").unwrap());
        assert_eq!(location_hash().as_deref(), Some("#wasm-navigation-test"));
        assert!(!apply_open_session_url("#wasm-navigation-test", "wasm-navigation-test").unwrap());
        assert!(apply_clear_session_url("#wasm-navigation-test", "/").unwrap());
        assert_eq!(location_hash().unwrap_or_default(), "");

        window
            .history()
            .unwrap()
            .replace_state_with_url(&JsValue::NULL, "", Some(&original))
            .unwrap();
    }

    #[wasm_bindgen_test]
    fn saved_state_mirrors_storage_and_settles_requests() {
        let window = web_sys::window().unwrap();
        let storage = window.local_storage().unwrap().expect("localStorage");
        let key = "freehand.__wasm_state_test";
        let draft = "freehand.drafts";
        storage.remove_item(key).unwrap();
        storage.remove_item(draft).unwrap();

        let saved = js_sys::JSON::parse(r#"{"freehand.__wasm_state_test":"saved"}"#).unwrap();
        let mut state = SavedState::new(saved).unwrap();
        assert_eq!(state.get(key).as_deref(), Some("saved"));
        assert_eq!(storage.get_item(key).unwrap().as_deref(), Some("saved"));
        assert!(state.set(key, "local"));
        let backup = state.take_backup_json().expect("a backup");
        let backup: Value = serde_json::from_str(&backup).unwrap();
        assert_eq!(backup[key], "local");

        let flush = state.flush_start(false);
        assert_eq!(flush.kind(), FlushKind::Send);
        assert!(!flush.keepalive());
        let body: Value = serde_json::from_str(&flush.body().unwrap()).unwrap();
        assert_eq!(body["changes"][key], "local");
        assert_eq!(body["seq"], 1);
        assert!(state.changes_json(flush.seq()).is_some());
        let finished = state.finish(flush.seq(), true, None, false);
        assert!(finished.ok() && finished.reported());
        assert!(finished.ack().is_some());
        assert_eq!(state.error(), "");

        assert!(state.set(draft, r#"{"a":"first"}"#));
        let first = state.flush_start(false);
        assert!(state.set(draft, r#"{"a":"latest"}"#));
        let leaving = state.flush_start(true);
        assert_eq!(leaving.kind(), FlushKind::Send);
        assert!(leaving.seq() > first.seq());
        let body: Value = serde_json::from_str(&leaving.body().unwrap()).unwrap();
        assert_eq!(body["changes"][draft]["a"], "latest");
        assert!(state.finish(leaving.seq(), true, None, false).ok());
        assert!(state.finish(first.seq(), true, None, false).ok());

        assert!(state.set(draft, r#"{"a":"again"}"#));
        let retry = state.flush_start(false);
        let finished = state.finish(retry.seq(), false, None, true);
        assert!(!finished.ok());
        assert!(state.error().contains("the local service did not respond"));

        state.remove(draft);
        state.remove(key);
        storage.remove_item(draft).unwrap();
        storage.remove_item(key).unwrap();
    }
}
