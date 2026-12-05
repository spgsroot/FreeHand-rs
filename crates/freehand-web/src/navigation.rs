//! Browser workbench navigation, ported from `src/freehand/web/workbench.js`, the side panel tabs in
//! `panels.js` and the session links in `app.js`.
//!
//! Only the decisions live here: which workbench page is selected, whether opening one fills the side
//! drawer, the terminal or the Settings window, the order and labels the page shows, and how a session
//! hash becomes a conversation. Drawing, panel contents and Settings bodies stay out of this module.

/// A workbench page and the visible labels the page gives it.
///
/// `settings` is the Settings page `open()` shows instead of drawing the section in the side drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    pub key: &'static str,
    pub label: &'static str,
    pub chinese: &'static str,
    pub settings: Option<&'static str>,
}

/// The pages in the order `workbench.js` declares them, which is also the command palette's order.
pub const SECTIONS: [Section; 13] = [
    Section {
        key: "files",
        label: "Files",
        chinese: "文件",
        settings: None,
    },
    Section {
        key: "git",
        label: "Git",
        chinese: "Git",
        settings: None,
    },
    Section {
        key: "terminal",
        label: "Terminal",
        chinese: "终端",
        settings: None,
    },
    Section {
        key: "preview",
        label: "Web preview",
        chinese: "网页预览",
        settings: None,
    },
    Section {
        key: "tasks",
        label: "Activity",
        chinese: "活动",
        settings: None,
    },
    Section {
        key: "workspaces",
        label: "Workspaces",
        chinese: "工作空间",
        settings: Some("workspaces"),
    },
    Section {
        key: "usage",
        label: "Usage",
        chinese: "用量",
        settings: Some("usage"),
    },
    Section {
        key: "trash",
        label: "Trash",
        chinese: "废纸篓",
        settings: Some("trash"),
    },
    Section {
        key: "skills",
        label: "Skills",
        chinese: "技能管理",
        settings: Some("skills"),
    },
    Section {
        key: "appearance",
        label: "Appearance",
        chinese: "外观",
        settings: Some("appearance"),
    },
    Section {
        key: "health",
        label: "About",
        chinese: "关于",
        settings: Some("about"),
    },
    Section {
        key: "compaction",
        label: "Context",
        chinese: "上下文",
        settings: Some("context"),
    },
    Section {
        key: "shortcuts",
        label: "Shortcuts",
        chinese: "快捷键",
        settings: Some("shortcuts"),
    },
];

/// The page the workbench starts on and falls back to.
pub const DEFAULT_SECTION: &str = "files";

/// The side panel's tabs, in the order the page draws them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelTab {
    pub key: &'static str,
    pub label: &'static str,
    pub chinese: &'static str,
}

pub const PANEL_TABS: [PanelTab; 4] = [
    PanelTab {
        key: "changes",
        label: "Changes",
        chinese: "改动",
    },
    PanelTab {
        key: "files",
        label: "Files",
        chinese: "文件",
    },
    PanelTab {
        key: "git",
        label: "Git",
        chinese: "Git",
    },
    PanelTab {
        key: "preview",
        label: "Preview",
        chinese: "预览",
    },
];

/// `panels.js` remembers the last side panel tab under this browser key.
pub const PANEL_TAB_KEY: &str = "freehand.panelTab";
/// `app.js` remembers the last opened conversation under this browser key.
pub const LAST_SESSION_KEY: &str = "freehand.lastSession";

/// The shortcuts `workbench.js` ships with, in its declaration order.
pub const DEFAULT_KEYS: [(&str, &str); 10] = [
    ("new", "Mod+N"),
    ("switcher", "Mod+K"),
    ("settings", "Mod+,"),
    ("sidebar", "Mod+B"),
    ("files", "Alt+1"),
    ("git", "Alt+2"),
    ("terminal", "Mod+J"),
    ("tasks", "Alt+4"),
    ("health", "Alt+5"),
    ("panel", "Mod+Alt+B"),
];

/// Where opening a workbench page sends the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenTarget {
    /// The page is a workbench section and fills the side drawer.
    Drawer,
    /// The terminal has its own dock; the drawer and the selected section stay as they were.
    Terminal,
    /// The page is a Settings page; the drawer and the selected section stay as they were.
    Settings(&'static str),
    /// An unknown key changes nothing.
    Ignored,
}

/// Which surface the side drawer currently holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawer {
    Workbench,
    Changes,
    Files,
    Context,
}

/// The side panel context `togglePanel()` uses before it picks a tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelState<'a> {
    pub session: bool,
    pub changes: bool,
    pub repository: bool,
    pub preview: bool,
    pub saved: Option<&'a str>,
}

/// The workbench's current page and drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workbench {
    selected: &'static str,
    drawer: Option<Drawer>,
}

impl Default for Workbench {
    fn default() -> Self {
        Self::new()
    }
}

impl Workbench {
    pub fn new() -> Self {
        Self {
            selected: DEFAULT_SECTION,
            drawer: None,
        }
    }

    pub fn selected(&self) -> &'static str {
        self.selected
    }

    pub fn drawer(&self) -> Option<Drawer> {
        self.drawer
    }

    pub fn is_open(&self) -> bool {
        self.drawer.is_some()
    }

    /// `open()`: a page fills the drawer, the terminal shows below the page, and a Settings page opens
    /// in the Settings window. A missing key means the page already selected.
    pub fn open(&mut self, key: Option<&str>) -> OpenTarget {
        let key = key.unwrap_or(self.selected);
        let Some(section) = section(key) else {
            return OpenTarget::Ignored;
        };
        if key == "terminal" {
            return OpenTarget::Terminal;
        }
        if let Some(page) = section.settings {
            return OpenTarget::Settings(page);
        }
        self.selected = section.key;
        self.drawer = Some(Drawer::Workbench);
        OpenTarget::Drawer
    }

    /// `closeDrawer()`. The selected page stays, so the next `open()` returns to it.
    pub fn close(&mut self) -> bool {
        self.drawer.take().is_some()
    }

    /// `openPanel()`: an unknown tab, or Changes without a conversation, falls back to Files. The
    /// returned key is the one the page stores in `freehand.panelTab`.
    pub fn open_panel(&mut self, key: &str, session: bool) -> Option<&'static str> {
        let effective = match panel_tab(key) {
            Some(_) if key == "changes" && !session => "files",
            Some(tab) => tab.key,
            None => "files",
        };
        if effective == "changes" {
            self.drawer = Some(Drawer::Changes);
            return Some(effective);
        }
        (self.open(Some(effective)) == OpenTarget::Drawer).then_some(effective)
    }

    /// `togglePanel()`: a second press closes the drawer; the first reopens the saved tab when it has
    /// something to show, else Changes for a conversation that changed files, else Files.
    pub fn toggle(&mut self, state: PanelState<'_>) -> Option<&'static str> {
        if self.is_open() {
            self.close();
            return None;
        }
        let shows = |key: &str| match key {
            "changes" => state.session,
            "files" => true,
            "git" => state.repository,
            "preview" => state.session && state.preview,
            _ => false,
        };
        let key = state
            .saved
            .filter(|key| shows(key))
            .or(if state.session && state.changes {
                Some("changes")
            } else {
                None
            })
            .unwrap_or("files");
        self.open_panel(key, state.session)
    }

    /// The side panel tab the header marks as current, or `None` when the drawer shows a document,
    /// Changes or another surface.
    pub fn active_panel_tab(&self) -> Option<&'static str> {
        match self.drawer? {
            Drawer::Workbench => panel_tab(self.selected).map(|tab| tab.key),
            Drawer::Changes => Some("changes"),
            Drawer::Files | Drawer::Context => None,
        }
    }
}

/// The page for a key, looked up in display order.
pub fn section(key: &str) -> Option<&'static Section> {
    SECTIONS.iter().find(|section| section.key == key)
}

/// The side panel tab for a key, looked up in strip order.
pub fn panel_tab(key: &str) -> Option<&'static PanelTab> {
    PANEL_TABS.iter().find(|tab| tab.key == key)
}

/// One row of the command palette that opens a workbench page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Action {
    pub key: &'static str,
    pub label: &'static str,
    pub detail: &'static str,
}

/// `freehandWorkbench.actions()`, in the order the page lists the sections.
pub fn actions(chinese: bool) -> impl Iterator<Item = Action> {
    SECTIONS.iter().map(move |section| Action {
        key: section.key,
        label: if chinese {
            section.chinese
        } else {
            section.label
        },
        detail: detail(section, chinese),
    })
}

/// A section's subtitle in the command palette.
pub fn detail(section: &Section, chinese: bool) -> &'static str {
    match (section.settings.is_some(), chinese) {
        (true, false) => "Settings",
        (true, true) => "设置",
        (false, false) => "Side panel",
        (false, true) => "侧边面板",
    }
}

/// The `location.hash` fragment after `#`, exactly as `hash.slice(1)` reads it.
pub fn hash_id(hash: &str) -> &str {
    hash.strip_prefix('#').unwrap_or("")
}

/// A session address. `Blank` is the new-conversation page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Session(String),
    Blank,
}

impl Route {
    pub fn session(&self) -> Option<&str> {
        match self {
            Route::Session(id) => Some(id),
            Route::Blank => None,
        }
    }
}

/// Startup: a non-empty hash wins, otherwise the last conversation this browser had open.
pub fn initial_route(hash: &str, last_session: &str) -> Route {
    let wanted = hash_id(hash);
    let wanted = if wanted.is_empty() {
        last_session
    } else {
        wanted
    };
    if wanted.is_empty() {
        Route::Blank
    } else {
        Route::Session(wanted.to_owned())
    }
}

/// `hashchange`: Back, Forward and a pasted address. An empty hash means the new-conversation page,
/// regardless of what was remembered.
pub fn hashchange_route(hash: &str) -> Route {
    let id = hash_id(hash);
    if id.is_empty() {
        Route::Blank
    } else {
        Route::Session(id.to_owned())
    }
}

/// The URL `openSession()` pushes, or `None` when the address is already the session's.
pub fn open_url(hash: &str, session: &str) -> Option<String> {
    let wanted = format!("#{session}");
    (hash != wanted).then_some(wanted)
}

/// The URL `clearSession()` pushes when leaving a session: the pathname without the fragment.
pub fn clear_url(hash: &str, pathname: &str) -> Option<String> {
    (!hash.is_empty()).then(|| pathname.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_keep_the_pages_labels_and_settings_routes() {
        assert_eq!(SECTIONS.len(), 13);
        assert_eq!(
            SECTIONS.map(|section| section.key),
            [
                "files",
                "git",
                "terminal",
                "preview",
                "tasks",
                "workspaces",
                "usage",
                "trash",
                "skills",
                "appearance",
                "health",
                "compaction",
                "shortcuts",
            ]
        );
        assert_eq!(section("health").unwrap().label, "About");
        assert_eq!(section("health").unwrap().settings, Some("about"));
        assert_eq!(section("files").unwrap().settings, None);
        assert_eq!(
            section("preview").unwrap().label,
            "Web preview",
            "the drawer title, not the side panel's shorter tab"
        );
        assert_eq!(section("missing"), None);
    }

    #[test]
    fn side_panel_tabs_keep_their_order_and_labels() {
        assert_eq!(
            PANEL_TABS.map(|tab| tab.key),
            ["changes", "files", "git", "preview"]
        );
        assert_eq!(
            PANEL_TABS.map(|tab| tab.label),
            ["Changes", "Files", "Git", "Preview"]
        );
        assert_eq!(panel_tab("git").unwrap().chinese, "Git");
        assert_eq!(panel_tab("bogus"), None);
    }

    #[test]
    fn opening_a_page_selects_it_and_a_terminal_or_settings_page_does_not() {
        let mut workbench = Workbench::new();
        assert_eq!(workbench.selected(), "files");
        assert_eq!(workbench.open(None), OpenTarget::Drawer);
        assert_eq!(workbench.selected(), "files");

        assert_eq!(workbench.open(Some("git")), OpenTarget::Drawer);
        assert_eq!(workbench.selected(), "git");
        assert_eq!(workbench.drawer(), Some(Drawer::Workbench));

        assert_eq!(workbench.open(Some("terminal")), OpenTarget::Terminal);
        assert_eq!(workbench.selected(), "git");
        assert_eq!(
            workbench.open(Some("appearance")),
            OpenTarget::Settings("appearance")
        );
        assert_eq!(workbench.selected(), "git");
        assert_eq!(
            workbench.open(Some("health")),
            OpenTarget::Settings("about")
        );
        assert_eq!(workbench.open(Some("bogus")), OpenTarget::Ignored);
        assert_eq!(workbench.selected(), "git");
    }

    #[test]
    fn closing_keeps_the_selected_page_for_the_next_open() {
        let mut workbench = Workbench::new();
        assert_eq!(workbench.open(Some("tasks")), OpenTarget::Drawer);
        assert!(workbench.close());
        assert!(!workbench.close());
        assert_eq!(workbench.drawer(), None);
        assert_eq!(workbench.selected(), "tasks");
        assert_eq!(workbench.open(None), OpenTarget::Drawer);
        assert_eq!(workbench.selected(), "tasks");
    }

    #[test]
    fn side_panel_tabs_fall_back_to_files_and_remember_the_effective_tab() {
        let mut workbench = Workbench::new();
        assert_eq!(workbench.open_panel("bogus", true), Some("files"));
        assert_eq!(workbench.open_panel("changes", false), Some("files"));
        assert_eq!(workbench.open_panel("changes", true), Some("changes"));
        assert_eq!(workbench.active_panel_tab(), Some("changes"));
        assert_eq!(
            workbench.selected(),
            "files",
            "Changes does not select a workbench section"
        );
        assert_eq!(workbench.open_panel("preview", true), Some("preview"));
        assert_eq!(workbench.selected(), "preview");
        assert_eq!(workbench.active_panel_tab(), Some("preview"));
    }

    #[test]
    fn toggling_prefers_the_saved_tab_only_while_it_has_something_to_show() {
        let mut workbench = Workbench::new();
        let state = PanelState {
            session: true,
            changes: true,
            repository: false,
            preview: false,
            saved: Some("git"),
        };
        assert_eq!(workbench.toggle(state), Some("changes"));
        assert_eq!(workbench.toggle(PanelState::default()), None);
        assert_eq!(workbench.drawer(), None);

        let state = PanelState {
            session: true,
            changes: false,
            repository: true,
            preview: true,
            saved: Some("preview"),
        };
        assert_eq!(workbench.toggle(state), Some("preview"));
        assert_eq!(workbench.toggle(PanelState::default()), None);

        let state = PanelState {
            session: false,
            changes: true,
            repository: true,
            preview: true,
            saved: Some("preview"),
        };
        assert_eq!(workbench.toggle(state), Some("files"));
    }

    #[test]
    fn actions_follow_section_order_and_translate_their_details() {
        let english: Vec<_> = actions(false).collect();
        assert_eq!(english.len(), SECTIONS.len());
        assert_eq!(english[0].key, "files");
        assert_eq!(english[0].label, "Files");
        assert_eq!(english[0].detail, "Side panel");
        assert_eq!(english[5].key, "workspaces");
        assert_eq!(english[5].detail, "Settings");
        let chinese: Vec<_> = actions(true).collect();
        assert_eq!(chinese[0].label, "文件");
        assert_eq!(chinese[0].detail, "侧边面板");
        assert_eq!(chinese[5].label, "工作空间");
        assert_eq!(chinese[5].detail, "设置");
    }

    #[test]
    fn startup_prefers_the_hash_then_the_remembered_session() {
        assert_eq!(
            initial_route("#abc", "last"),
            Route::Session("abc".to_owned())
        );
        assert_eq!(initial_route("", "last"), Route::Session("last".to_owned()));
        assert_eq!(initial_route("#", ""), Route::Blank);
        assert_eq!(initial_route("", ""), Route::Blank);
    }

    #[test]
    fn an_empty_hashchange_closes_the_session_even_if_one_was_remembered() {
        assert_eq!(hashchange_route("#next"), Route::Session("next".to_owned()));
        assert_eq!(hashchange_route("#"), Route::Blank);
        assert_eq!(hashchange_route(""), Route::Blank);
    }

    #[test]
    fn opening_pushes_only_when_the_hash_differs_and_clearing_removes_it() {
        assert_eq!(open_url("", "abc"), Some("#abc".to_owned()));
        assert_eq!(open_url("#abc", "abc"), None);
        assert_eq!(open_url("#old", "abc"), Some("#abc".to_owned()));
        assert_eq!(clear_url("#abc", "/"), Some("/".to_owned()));
        assert_eq!(clear_url("", "/"), None);
    }

    #[test]
    fn default_keys_keep_the_documented_combinations() {
        assert_eq!(DEFAULT_KEYS[4], ("files", "Alt+1"));
        assert_eq!(DEFAULT_KEYS[5], ("git", "Alt+2"));
        assert_eq!(DEFAULT_KEYS[6], ("terminal", "Mod+J"));
        assert_eq!(DEFAULT_KEYS[9], ("panel", "Mod+Alt+B"));
    }
}
