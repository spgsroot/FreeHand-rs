//! The terminal drawer's decisions, ported from the terminal section of `panels.js`: which tab is
//! current, when a session switch discards the list, which poll is live, the drawer's size limits,
//! and which keyboard, paste and control bytes reach the PTY.
//!
//! The screen itself is [`crate::terminal`] and its drawing is [`crate::terminal_dom`]. This module
//! only owns the panel around them; HTTP and the pty stay with the page.

use serde::{Deserialize, Serialize};

use crate::terminal::{self, KeyEvent};

pub const TERMINAL_DEFAULT_HEIGHT: u32 = 260;
pub const TERMINAL_MIN_HEIGHT: u32 = 120;
pub const TERMINAL_BOTTOM_ROOM: u32 = 200;
pub const TERMINAL_MIN_ROWS: usize = 4;
pub const TERMINAL_MIN_COLS: usize = 20;
pub const CLEAR_SCREEN: &str = "\x1b[H\x1b[2J\x1b[3J";
pub const INTERRUPT: &str = "\x03";
pub const PASTE_START: &str = "\x1b[200~";
pub const PASTE_END: &str = "\x1b[201~";

/// One terminal as `GET /api/workbench/terminals` returns it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct TerminalTab {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub exit: Option<i32>,
    #[serde(default)]
    pub cursor: u64,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub reset: bool,
}

/// The terminals route's envelope.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct TerminalList {
    #[serde(default)]
    pub items: Vec<TerminalTab>,
}

/// What a key event does to the terminal input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyDecision {
    /// Let the textarea's normal input or copy/paste handling run.
    Ignore,
    /// Prevent the event and send these bytes.
    Send(String),
    /// Nothing to send and nothing to suppress.
    Nothing,
}

/// The terminal drawer's tab list, ownership and polling state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalPanel {
    tabs: Vec<TerminalTab>,
    current: Option<String>,
    owner: String,
    revision: u64,
    hidden: bool,
    height: u32,
}

impl Default for TerminalPanel {
    fn default() -> Self {
        Self::new(TERMINAL_DEFAULT_HEIGHT)
    }
}

impl TerminalPanel {
    pub fn new(height: u32) -> Self {
        Self {
            tabs: Vec::new(),
            current: None,
            owner: String::new(),
            revision: 0,
            hidden: true,
            height: clamp_height(height, 1080),
        }
    }

    pub fn tabs(&self) -> &[TerminalTab] {
        &self.tabs
    }

    pub fn current(&self) -> Option<&TerminalTab> {
        let id = self.current.as_deref()?;
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn hidden(&self) -> bool {
        self.hidden
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn set_height(&mut self, height: u32, inner_height: u32) {
        self.height = clamp_height(height, inner_height);
    }

    /// `show()`: the drawer is visible; the page then loads the session's terminals.
    pub fn show(&mut self) {
        self.hidden = false;
    }

    /// `hideDock()`: bump the revision so a late poll or load cannot redraw the hidden screen.
    pub fn hide(&mut self) {
        self.hidden = true;
        self.revision += 1;
    }

    pub fn toggle(&mut self) {
        if self.hidden {
            self.show();
        } else {
            self.hide();
        }
    }

    /// A conversation switch discards the list and invalidates in-flight requests.
    /// Returns whether the drawer was visible and should load again.
    pub fn session_changed(&mut self, owner: &str) -> bool {
        self.revision += 1;
        self.tabs.clear();
        self.current = None;
        self.owner = owner.to_owned();
        !self.hidden
    }

    /// Whether a response from this revision and session may still touch the screen.
    pub fn live(&self, revision: u64, session: &str) -> bool {
        revision == self.revision && session == self.owner && !self.hidden
    }

    /// Follow the page's conversation without discarding the list or invalidating requests.
    pub fn attach(&mut self, owner: &str) {
        if self.owner != owner {
            self.owner = owner.to_owned();
            self.current = None;
        }
    }

    /// Take the route's list. The current tab survives when it is still there, else the first is chosen.
    pub fn listed(&mut self, owner: &str, list: TerminalList) {
        self.owner = owner.to_owned();
        self.tabs = list.items;
        if self
            .current
            .as_deref()
            .is_some_and(|id| self.tabs.iter().any(|tab| tab.id == id))
        {
            return;
        }
        self.current = self.tabs.first().map(|tab| tab.id.clone());
    }

    /// A newly started terminal becomes current.
    pub fn started(&mut self, mut tab: TerminalTab) {
        tab.name = tab.name.trim().to_owned();
        self.tabs.retain(|existing| existing.id != tab.id);
        self.current = Some(tab.id.clone());
        self.tabs.push(tab);
    }

    /// Choose a tab and reset its cursor; returns the tab.
    pub fn choose(&mut self, id: &str) -> Option<&TerminalTab> {
        if !self.tabs.iter().any(|tab| tab.id == id) {
            return None;
        }
        self.current = Some(id.to_owned());
        self.current()
    }

    /// Close a tab. Returns the tab that becomes current, if any, else `None` with an empty list.
    pub fn closed(&mut self, id: &str) -> Option<&TerminalTab> {
        self.tabs.retain(|tab| tab.id != id);
        if self.current.as_deref() == Some(id) || self.current.is_none() {
            self.current = self.tabs.first().map(|tab| tab.id.clone());
            return self.current();
        }
        self.current()
    }

    /// The tab's visible title; the page's fallback is one-based.
    pub fn title(&self, tab: &TerminalTab, chinese: bool) -> String {
        if !tab.name.is_empty() {
            return tab.name.clone();
        }
        let index = self
            .tabs
            .iter()
            .position(|candidate| candidate.id == tab.id)
            .unwrap_or(0);
        if chinese {
            format!("终端 {}", index + 1)
        } else {
            format!("Terminal {}", index + 1)
        }
    }

    /// The poll request for the current tab, or `None` when hidden or no tab is selected.
    pub fn poll_request(&self) -> Option<(&str, u64)> {
        if self.hidden {
            return None;
        }
        let tab = self.current()?;
        Some((&tab.id, tab.cursor))
    }

    /// `fit()`: rows and columns clamped to the page's minimums.
    pub fn fit(&self, rows: usize, cols: usize) -> (usize, usize) {
        (rows.max(TERMINAL_MIN_ROWS), cols.max(TERMINAL_MIN_COLS))
    }

    /// The drawer height while dragging or after release.
    pub fn drag_height(&self, from: u32, start_y: f64, current_y: f64, inner_height: u32) -> u32 {
        let moved = from as f64 + start_y - current_y;
        clamp_height(moved.round().max(0.0) as u32, inner_height)
    }
}

fn clamp_height(height: u32, inner_height: u32) -> u32 {
    height.max(TERMINAL_MIN_HEIGHT).min(
        inner_height
            .saturating_sub(TERMINAL_BOTTOM_ROOM)
            .max(TERMINAL_MIN_HEIGHT),
    )
}

/// The drawer's status line: the folder, or the exit code and folder.
pub fn status(tab: &TerminalTab, short: impl Fn(&str) -> String, chinese: bool) -> String {
    let cwd = short(&tab.cwd);
    match tab.exit {
        None => cwd,
        Some(code) => {
            let exited = if chinese { "已退出" } else { "Exited" };
            format!("{exited} ({code}) · {cwd}")
        }
    }
}

/// The terminal textarea's keyboard rule, before [`terminal::key_input_with`] translates the key.
///
/// Composition, copy with a selection and the paste shortcut stay with the browser; single printable
/// characters arrive through the `input` event. Everything else the terminal translates and sends.
pub fn key_decision(event: &KeyEvent<'_>, has_selection: bool, app_cursor: bool) -> KeyDecision {
    let key = event.key;
    if event.composing {
        return KeyDecision::Nothing;
    }
    if (event.ctrl || event.meta) && key.eq_ignore_ascii_case("c") && has_selection {
        return KeyDecision::Ignore;
    }
    if event.meta && key.eq_ignore_ascii_case("v") {
        return KeyDecision::Ignore;
    }
    if key.chars().count() == 1 && !event.ctrl && !event.alt && !event.meta {
        return KeyDecision::Ignore;
    }
    let value = terminal::key_input_with(event, app_cursor);
    if value.is_empty() {
        KeyDecision::Nothing
    } else {
        KeyDecision::Send(value)
    }
}

/// A paste, wrapped when the screen has enabled bracketed paste.
pub fn paste(text: &str, bracketed: bool) -> String {
    if bracketed {
        format!("{PASTE_START}{text}{PASTE_END}")
    } else {
        text.to_owned()
    }
}

/// The clear button: erase the screen locally, then ask the shell for a fresh prompt.
pub fn clear_input() -> &'static str {
    "\x0c"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: &str, name: &str) -> TerminalTab {
        TerminalTab {
            id: id.to_owned(),
            name: name.to_owned(),
            cwd: "/work/project".to_owned(),
            exit: None,
            cursor: 0,
            output: String::new(),
            reset: false,
        }
    }

    #[test]
    fn tabs_are_named_chosen_and_closed_like_the_drawer() {
        let mut panel = TerminalPanel::default();
        assert!(panel.hidden());
        panel.started(tab("one", ""));
        panel.started(tab("two", "Dev server"));
        assert_eq!(panel.current().unwrap().id, "two");
        assert_eq!(panel.title(&panel.tabs()[0], false), "Terminal 1");
        assert_eq!(panel.title(&panel.tabs()[1], false), "Dev server");
        assert_eq!(panel.title(&panel.tabs()[0], true), "终端 1");
        assert!(panel.choose("one").is_some());
        assert_eq!(panel.current().unwrap().id, "one");
        assert_eq!(panel.closed("one").unwrap().id, "two");
        assert_eq!(panel.closed("two"), None);
        assert!(panel.tabs().is_empty());
    }

    #[test]
    fn listing_keeps_the_current_tab_and_session_switch_invalidates() {
        let mut panel = TerminalPanel::default();
        panel.show();
        panel.listed(
            "s1",
            TerminalList {
                items: vec![tab("a", ""), tab("b", "")],
            },
        );
        assert_eq!(panel.current().unwrap().id, "a");
        panel.choose("b");
        panel.listed(
            "s1",
            TerminalList {
                items: vec![tab("b", ""), tab("c", "")],
            },
        );
        assert_eq!(panel.current().unwrap().id, "b");
        let before = panel.revision();
        assert!(panel.session_changed("s2"));
        assert!(panel.revision() > before);
        assert!(panel.tabs().is_empty());
        assert!(panel.poll_request().is_none());
        assert!(!panel.live(before, "s2"));
        assert!(panel.live(panel.revision(), "s2"));
    }

    #[test]
    fn attaching_a_conversation_keeps_the_tabs_and_only_drops_anothers_current() {
        let mut panel = TerminalPanel::default();
        panel.show();
        panel.listed(
            "s1",
            TerminalList {
                items: vec![tab("a", ""), tab("b", "")],
            },
        );
        panel.choose("b");
        let revision = panel.revision();
        panel.attach("s1");
        assert_eq!(panel.current().unwrap().id, "b");
        assert_eq!(panel.revision(), revision);
        panel.attach("s2");
        assert!(panel.current().is_none());
        assert_eq!(panel.tabs().len(), 2);
        assert_eq!(panel.revision(), revision);
    }

    #[test]
    fn hiding_bumps_the_revision_and_polling_needs_a_visible_current_tab() {
        let mut panel = TerminalPanel::default();
        panel.listed(
            "s1",
            TerminalList {
                items: vec![tab("a", "")],
            },
        );
        assert!(panel.poll_request().is_none());
        panel.show();
        assert_eq!(panel.poll_request(), Some(("a", 0)));
        let revision = panel.revision();
        panel.hide();
        assert!(panel.revision() > revision);
        assert!(panel.poll_request().is_none());
        panel.toggle();
        assert!(!panel.hidden());
    }

    #[test]
    fn fit_and_drag_keep_the_pages_limits() {
        let panel = TerminalPanel::default();
        assert_eq!(panel.fit(2, 10), (4, 20));
        assert_eq!(panel.fit(30, 100), (30, 100));
        assert_eq!(panel.drag_height(260, 500.0, 400.0, 900), 360);
        assert_eq!(panel.drag_height(260, 500.0, 800.0, 900), 120);
        assert_eq!(panel.drag_height(260, 500.0, 0.0, 900), 700);
        assert_eq!(TerminalPanel::new(50).height(), 120);
    }

    #[test]
    fn status_names_the_folder_or_the_exit_code() {
        let short = |path: &str| path.rsplit('/').next().unwrap_or(path).to_owned();
        let mut found = tab("a", "");
        assert_eq!(status(&found, short, false), "project");
        found.exit = Some(1);
        assert_eq!(status(&found, short, false), "Exited (1) · project");
        assert_eq!(status(&found, short, true), "已退出 (1) · project");
    }

    fn event<'a>(key: &'a str, ctrl: bool, alt: bool, meta: bool, composing: bool) -> KeyEvent<'a> {
        KeyEvent {
            key,
            ctrl,
            alt,
            meta,
            shift: false,
            composing,
        }
    }

    #[test]
    fn keyboard_exceptions_and_terminal_bytes_match_the_page() {
        assert_eq!(
            key_decision(&event("c", true, false, false, false), true, false),
            KeyDecision::Ignore
        );
        assert_eq!(
            key_decision(&event("v", false, false, true, false), false, false),
            KeyDecision::Ignore
        );
        assert_eq!(
            key_decision(&event("a", false, false, false, false), false, false),
            KeyDecision::Ignore
        );
        assert_eq!(
            key_decision(&event("a", false, false, false, true), false, false),
            KeyDecision::Nothing
        );
        assert_eq!(
            key_decision(&event("Enter", false, false, false, false), false, false),
            KeyDecision::Send("\r".to_owned())
        );
        assert_eq!(
            key_decision(&event("ArrowUp", false, false, false, false), false, true),
            KeyDecision::Send("\x1bOA".to_owned())
        );
        assert_eq!(
            key_decision(&event("Control", true, false, false, false), false, false),
            KeyDecision::Nothing
        );
    }

    #[test]
    fn paste_and_clear_keep_the_screens_private_modes() {
        assert_eq!(paste("hello", false), "hello");
        assert_eq!(paste("hello", true), "\x1b[200~hello\x1b[201~");
        assert_eq!(clear_input(), "\x0c");
        assert_eq!(CLEAR_SCREEN, "\x1b[H\x1b[2J\x1b[3J");
        assert_eq!(INTERRUPT, "\x03");
    }
}
