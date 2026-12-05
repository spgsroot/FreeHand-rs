//! The sidebar's session state: what is seen, unread, working, drafted, and in what order.
//!
//! The page still draws the rows; this model decides the facts those rows show. Stored `seen` values
//! and the previous busy set live here, so the page's periodic overview refresh cannot drift from the
//! marks it paints.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Session {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub updated: f64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub asked: f64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Group {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub missing: bool,
    #[serde(default)]
    pub archived: usize,
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub sessions: Vec<Session>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Overview {
    #[serde(default)]
    pub no_project: Option<Group>,
    #[serde(default)]
    pub projects: Vec<Group>,
    #[serde(default)]
    pub pinned: Vec<Session>,
    #[serde(default)]
    pub projects_total: usize,
}

/// One session's place in the list and the mark beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marks {
    pub unread: bool,
    pub drafted: bool,
    pub busy: bool,
}

#[derive(Debug, Default)]
pub struct Sidebar {
    overview: Overview,
    seen: BTreeMap<String, f64>,
    session: Option<String>,
    hidden: bool,
    busy: BTreeSet<String>,
    folded: BTreeSet<Option<String>>,
    unfolded: BTreeSet<Option<String>>,
    sections: BTreeSet<String>,
}

impl Sidebar {
    pub fn new(seen_json: &str) -> Self {
        Self {
            seen: serde_json::from_str(seen_json).unwrap_or_default(),
            ..Self::default()
        }
    }

    pub fn load(&mut self, overview_json: &str) -> bool {
        let Ok(overview) = serde_json::from_str::<Overview>(overview_json) else {
            return false;
        };
        self.overview = overview;
        self.busy = self
            .overview
            .projects
            .iter()
            .chain(self.overview.no_project.iter())
            .flat_map(|group| group.sessions.iter())
            .chain(self.overview.pinned.iter())
            .filter(|session| session.busy)
            .map(|session| session.id.clone())
            .collect();
        true
    }

    pub fn set_view(&mut self, session: Option<String>, hidden: bool) {
        self.session = session;
        self.hidden = hidden;
    }

    /// Mirrors the page's storage-backed folding choice into the model.
    pub fn set_folds(&mut self, folded_json: &str, unfolded_json: &str, sections_json: &str) {
        self.folded = serde_json::from_str(folded_json).unwrap_or_default();
        self.unfolded = serde_json::from_str(unfolded_json).unwrap_or_default();
        self.sections = serde_json::from_str(sections_json).unwrap_or_default();
    }

    pub fn folds_json(&self) -> String {
        serde_json::json!({
            "folded": self.folded,
            "unfolded": self.unfolded,
            "sections": self.sections,
        })
        .to_string()
    }

    fn path_key(path: Option<&str>) -> Option<String> {
        path.map(str::to_owned)
    }

    pub fn project_open(&self, path: Option<&str>) -> bool {
        !self.folded.contains(&Self::path_key(path))
    }

    /// Flips one project and returns whether it is open now.
    pub fn toggle_project(&mut self, path: Option<&str>) -> bool {
        let key = Self::path_key(path);
        if self.folded.remove(&key) {
            true
        } else {
            self.folded.insert(key);
            false
        }
    }

    pub fn is_unfolded(&self, path: Option<&str>) -> bool {
        self.unfolded.contains(&Self::path_key(path))
    }

    pub fn show_more(&mut self, path: Option<&str>) {
        self.unfolded.insert(Self::path_key(path));
    }

    pub fn show_fewer(&mut self, path: Option<&str>) {
        self.unfolded.remove(&Self::path_key(path));
    }

    /// How many rows a group shows before "Show more": all when unfolded, else the latest few.
    pub fn list_count(
        &self,
        path: Option<&str>,
        total: usize,
        current: i32,
        limit: usize,
    ) -> usize {
        if self.is_unfolded(path) {
            total
        } else {
            total.min(limit.max((current.max(-1) + 1) as usize))
        }
    }

    pub fn section_folded(&self, id: &str) -> bool {
        self.sections.contains(id)
    }

    pub fn set_section_folded(&mut self, id: &str, folded: bool) {
        if folded {
            self.sections.insert(id.to_owned());
        } else {
            self.sections.remove(id);
        }
    }

    /// The next focusable row, or -1 at either end (no wrap).
    pub fn next_focus(&self, current: i32, total: usize, by: i32) -> i32 {
        let next = current + by;
        if next >= 0 && (next as usize) < total {
            next
        } else {
            -1
        }
    }

    /// Which of the sidebar's lists are visible for one search/no-search draw.
    pub fn section_visibility(&self, query: &str, pinned: usize, loose: bool) -> String {
        let searching = !query.trim().is_empty();
        serde_json::json!({
            "pinned": !searching && pinned > 0,
            "conversations": !searching && loose,
            "projects": !searching,
            "results": searching,
        })
        .to_string()
    }

    pub fn seen_json(&self) -> String {
        serde_json::to_string(&self.seen).unwrap_or_else(|_| "{}".to_owned())
    }

    /// Marks a session seen, keeping the newest time. Returns the updated map as JSON.
    pub fn mark_seen(&mut self, id: &str, at: f64) -> String {
        let entry = self.seen.entry(id.to_owned()).or_insert(0.0);
        *entry = entry.max(at);
        self.seen_json()
    }

    pub fn unmark_seen(&mut self, id: &str, at: f64) -> String {
        self.seen.insert(id.to_owned(), at);
        self.seen_json()
    }

    pub fn seen(&self, id: &str) -> f64 {
        self.seen.get(id).copied().unwrap_or(0.0)
    }

    fn session(&self, id: &str) -> Option<&Session> {
        self.overview
            .projects
            .iter()
            .chain(self.overview.no_project.iter())
            .flat_map(|group| group.sessions.iter())
            .chain(self.overview.pinned.iter())
            .find(|session| session.id == id)
    }

    pub fn unread(&self, id: &str) -> bool {
        let Some(session) = self.session(id) else {
            return false;
        };
        !session.busy
            && session.updated > self.seen(id) + 1.0
            && !(self.session.as_deref() == Some(id) && !self.hidden)
    }

    /// A finished project row still says someone worked in it while the rows are folded away.
    pub fn updated_since_seen(&self, id: &str) -> bool {
        let Some(session) = self.session(id) else {
            return false;
        };
        !session.busy && session.updated > self.seen(id) + 1.0
    }

    pub fn marks(&self, id: &str, drafted: bool) -> Marks {
        let busy = self.session(id).is_some_and(|session| session.busy);
        Marks {
            unread: self.unread(id),
            drafted: drafted && !busy && !self.unread(id),
            busy,
        }
    }

    pub fn order(&self, sessions_json: &str, drafted_json: &str) -> String {
        let Ok(mut sessions) = serde_json::from_str::<Vec<Session>>(sessions_json) else {
            return "[]".to_owned();
        };
        let drafted: BTreeSet<String> = serde_json::from_str(drafted_json).unwrap_or_default();
        sessions.sort_by(|left, right| {
            self.rank(left, &drafted)
                .cmp(&self.rank(right, &drafted))
                .then_with(|| right.pinned.cmp(&left.pinned))
        });
        serde_json::to_string(
            &sessions
                .into_iter()
                .map(|session| session.id)
                .collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".to_owned())
    }

    fn rank(&self, session: &Session, drafted: &BTreeSet<String>) -> u8 {
        if session.busy {
            0
        } else if self.unread(&session.id) {
            1
        } else if drafted.contains(&session.id) {
            2
        } else {
            3
        }
    }

    /// Sessions that were working on the previous overview and are not on this one.
    pub fn finished(&mut self, overview_json: &str) -> String {
        let Ok(overview) = serde_json::from_str::<Overview>(overview_json) else {
            return "[]".to_owned();
        };
        let now: BTreeSet<String> = overview
            .projects
            .iter()
            .chain(overview.no_project.iter())
            .flat_map(|group| group.sessions.iter())
            .chain(overview.pinned.iter())
            .filter(|session| session.busy)
            .map(|session| session.id.clone())
            .collect();
        let finished: Vec<String> = self
            .busy
            .difference(&now)
            .filter(|id| self.session.as_deref() != Some(id.as_str()))
            .cloned()
            .collect();
        self.busy = now;
        serde_json::to_string(&finished).unwrap_or_else(|_| "[]".to_owned())
    }

    pub fn group(&self, path: Option<&str>) -> Option<&Group> {
        if path.is_none() {
            return self.overview.no_project.as_ref();
        }
        self.overview
            .projects
            .iter()
            .find(|group| group.path.as_deref() == path)
    }

    pub fn overview(&self) -> &Overview {
        &self.overview
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, busy: bool, updated: f64, pinned: bool) -> Session {
        Session {
            id: id.to_owned(),
            busy,
            updated,
            pinned,
            ..Session::default()
        }
    }

    fn overview(sessions: Vec<Session>) -> String {
        serde_json::to_string(&Overview {
            no_project: Some(Group {
                name: "No project".to_owned(),
                count: sessions.len(),
                sessions,
                ..Group::default()
            }),
            ..Overview::default()
        })
        .unwrap()
    }

    #[test]
    fn folds_unfold_show_more_and_focus_stay_in_the_model() {
        let mut sidebar = Sidebar::new("{}");
        sidebar.set_folds(r#"["/p"]"#, r#"["/p"]"#, r#"["pinned"]"#);
        assert!(!sidebar.project_open(Some("/p")));
        assert!(sidebar.project_open(Some("/q")));
        assert!(sidebar.project_open(None));
        assert!(sidebar.toggle_project(Some("/p")));
        assert!(sidebar.project_open(Some("/p")));
        assert!(!sidebar.toggle_project(None));
        assert!(!sidebar.project_open(None));
        sidebar.toggle_project(None);
        assert!(sidebar.project_open(None));
        assert!(sidebar.is_unfolded(Some("/p")));
        assert_eq!(sidebar.list_count(Some("/p"), 40, 2, 6), 40);
        sidebar.show_fewer(Some("/p"));
        assert_eq!(sidebar.list_count(Some("/p"), 40, 2, 6), 6);
        assert_eq!(sidebar.list_count(Some("/p"), 40, 8, 6), 9);
        assert!(sidebar.section_folded("pinned"));
        sidebar.set_section_folded("pinned", false);
        assert!(!sidebar.section_folded("pinned"));
        assert_eq!(sidebar.next_focus(0, 3, 1), 1);
        assert_eq!(sidebar.next_focus(2, 3, 1), -1);
        assert_eq!(sidebar.next_focus(0, 3, -1), -1);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&sidebar.section_visibility("", 1, true))
                .unwrap(),
            serde_json::json!({"conversations": true, "pinned": true, "projects": true, "results": false})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&sidebar.section_visibility("x", 1, true))
                .unwrap(),
            serde_json::json!({"conversations": false, "pinned": false, "projects": false, "results": true})
        );
    }

    #[test]
    fn working_then_unread_then_drafted_then_quiet_and_pinned_breaks_ties() {
        let mut sidebar = Sidebar::new(r#"{"drafted":100,"quiet":100,"pinned":100}"#);
        sidebar.set_view(Some("open".to_owned()), false);
        assert!(sidebar.load(&overview(vec![
            session("quiet", false, 50.0, false),
            session("drafted", false, 10.0, false),
            session("unread", false, 20.0, false),
            session("working", true, 1.0, false),
            session("pinned", false, 5.0, true),
        ])));
        let json = serde_json::to_string(&vec![
            session("quiet", false, 50.0, false),
            session("drafted", false, 10.0, false),
            session("unread", false, 20.0, false),
            session("working", true, 1.0, false),
            session("pinned", false, 5.0, true),
        ])
        .unwrap();
        assert_eq!(
            sidebar.order(&json, r#"["drafted"]"#),
            r#"["working","unread","drafted","pinned","quiet"]"#
        );
    }

    #[test]
    fn a_seen_value_is_monotonic_and_the_open_visible_session_is_not_unread() {
        let mut sidebar = Sidebar::new("{}");
        sidebar.set_view(Some("a".to_owned()), false);
        assert!(sidebar.load(&overview(vec![session("a", false, 100.0, false)])));
        assert!(!sidebar.unread("a"));
        sidebar.mark_seen("a", 50.0);
        sidebar.mark_seen("a", 90.0);
        assert_eq!(sidebar.seen("a"), 90.0);
        sidebar.set_view(None, false);
        assert!(sidebar.unread("a"));
        sidebar.mark_seen("a", 200.0);
        assert!(!sidebar.unread("a"));
    }

    #[test]
    fn finished_reports_only_work_that_stopped_elsewhere() {
        let mut sidebar = Sidebar::new("{}");
        sidebar.set_view(Some("open".to_owned()), false);
        assert!(sidebar.load(&overview(vec![
            session("open", true, 1.0, false),
            session("other", true, 1.0, false),
        ])));
        let stopped = sidebar.finished(&overview(vec![
            session("open", true, 1.0, false),
            session("other", false, 2.0, false),
        ]));
        assert_eq!(stopped, r#"["other"]"#);
    }
}
