//! The wasm seam for the sidebar model.

use wasm_bindgen::prelude::*;

use crate::sidebar::Sidebar as Model;

#[wasm_bindgen]
pub struct Sidebar {
    inner: Model,
}

#[wasm_bindgen]
impl Sidebar {
    #[wasm_bindgen(constructor)]
    pub fn new(seen_json: &str) -> Sidebar {
        Sidebar {
            inner: Model::new(seen_json),
        }
    }

    pub fn load(&mut self, overview_json: &str) -> bool {
        self.inner.load(overview_json)
    }

    pub fn set_view(&mut self, session: Option<String>, hidden: bool) {
        self.inner.set_view(session, hidden);
    }

    pub fn mark_seen(&mut self, id: &str, at: f64) -> String {
        self.inner.mark_seen(id, at)
    }

    pub fn unmark_seen(&mut self, id: &str, at: f64) -> String {
        self.inner.unmark_seen(id, at)
    }

    pub fn unread(&self, id: &str) -> bool {
        self.inner.unread(id)
    }

    pub fn updated_since_seen(&self, id: &str) -> bool {
        self.inner.updated_since_seen(id)
    }

    pub fn set_folds(&mut self, folded_json: &str, unfolded_json: &str, sections_json: &str) {
        self.inner
            .set_folds(folded_json, unfolded_json, sections_json);
    }

    pub fn folds_json(&self) -> String {
        self.inner.folds_json()
    }

    pub fn project_open(&self, path: Option<String>) -> bool {
        self.inner.project_open(path.as_deref())
    }

    pub fn toggle_project(&mut self, path: Option<String>) -> bool {
        self.inner.toggle_project(path.as_deref())
    }

    pub fn is_unfolded(&self, path: Option<String>) -> bool {
        self.inner.is_unfolded(path.as_deref())
    }

    pub fn show_more(&mut self, path: Option<String>) {
        self.inner.show_more(path.as_deref());
    }

    pub fn show_fewer(&mut self, path: Option<String>) {
        self.inner.show_fewer(path.as_deref());
    }

    pub fn list_count(
        &self,
        path: Option<String>,
        total: usize,
        current: i32,
        limit: usize,
    ) -> usize {
        self.inner
            .list_count(path.as_deref(), total, current, limit)
    }

    pub fn section_folded(&self, id: &str) -> bool {
        self.inner.section_folded(id)
    }

    pub fn set_section_folded(&mut self, id: &str, folded: bool) {
        self.inner.set_section_folded(id, folded);
    }

    pub fn next_focus(&self, current: i32, total: usize, by: i32) -> i32 {
        self.inner.next_focus(current, total, by)
    }

    pub fn section_visibility(&self, query: &str, pinned: usize, loose: bool) -> String {
        self.inner.section_visibility(query, pinned, loose)
    }

    pub fn order(&self, sessions_json: &str, drafted_json: &str) -> String {
        self.inner.order(sessions_json, drafted_json)
    }

    pub fn finished(&mut self, overview_json: &str) -> String {
        self.inner.finished(overview_json)
    }
}
