//! Saved browser UI state, ported from `src/freehand/web/state.js` and its
//! `POST /api/workbench/state` wire contract.
//!
//! The model is DOM-free. It mirrors the page's `localStorage` keys, computes draft deltas, and
//! drives one save at a time with the page's exact retry and unload rules. The browser seam performs
//! the storage write, the fetch and the timers; every decision about what to send and what to requeue
//! stays here. Values are UTF-8 byte-counted, as `new Blob([body]).size` counts them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The authenticated local service route the page saves through.
pub const STATE_ENDPOINT: &str = "/api/workbench/state";
/// The page debounces a change by this long before saving.
pub const DEBOUNCE_MS: u64 = 150;
/// A save that takes longer is aborted, as `state.js` aborts it.
pub const REQUEST_TIMEOUT_MS: u64 = 15_000;
/// A failed save is retried on this interval while the page stays open.
pub const RETRY_MS: u64 = 5_000;
/// `navigator.sendBeacon`-style keepalive is used only below this many UTF-8 bytes while unloading.
pub const KEEPALIVE_MAX_BYTES: usize = 50_000;
/// The warning shown when the desktop recovery backup cannot be written.
pub const DESKTOP_BACKUP_ERROR: &str =
    "Desktop recovery backup could not be saved. Check disk space.";

/// localStorage keys that are mirrored to the local service: any `freehand.*` key and the three
/// preference keys the page writes without that prefix.
pub fn is_mirrored_key(key: &str) -> bool {
    key.starts_with("freehand.") || matches!(key, "folded" | "next" | "noside")
}

/// Keys whose stored value is one JSON object and whose changes are saved member by member, so two
/// tabs can save different conversations without overwriting each other.
pub fn is_dictionary_key(key: &str) -> bool {
    matches!(
        key,
        "freehand.drafts" | "freehand.draftImages" | "freehand.draftFiles" | "freehand.seen"
    )
}

/// One value in a state change: a string, a draft dictionary delta, or a removal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Change {
    Null,
    Text(String),
    Object(BTreeMap<String, Value>),
}

pub type Changes = BTreeMap<String, Change>;

/// The request body `state.js` posts. Borrowed so a large draft dictionary is serialized once.
#[derive(Debug, PartialEq, Serialize)]
pub struct Patch<'a> {
    pub changes: &'a Changes,
    pub client: &'a str,
    pub seq: u64,
}

impl Patch<'_> {
    pub fn body(&self) -> String {
        serde_json::to_string(self).expect("maps and strings serialize without an error")
    }
}

/// The service's successful reply, `workbench_state.patch()`'s `{"ok": true}`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Accepted {
    pub ok: bool,
}

/// The service's refusal, whose `error` the page shows.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Rejected {
    pub error: String,
    #[serde(default)]
    pub code: String,
}

/// `window.freehandSavedState`: the values the service already has, keyed like localStorage.
pub type SavedState = BTreeMap<String, String>;

/// One request the page must send.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub seq: u64,
    pub body: String,
    pub keepalive: bool,
}

/// What `flush()` does now.
#[derive(Clone, Debug, PartialEq)]
pub enum Flush {
    /// A save is in flight; wait for it, then flush again.
    Wait,
    /// Nothing to send. `ok` is false while an earlier failure is still recorded.
    Idle {
        ok: bool,
    },
    Send(Outgoing),
}

/// Why a save failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The 15-second abort fired.
    Timeout,
    /// A fetch, unload or desktop acknowledgement error.
    Message(String),
}

impl Failure {
    fn reason(&self) -> &str {
        match self {
            Failure::Timeout => "the local service did not respond",
            Failure::Message(message) => message,
        }
    }
}

/// The result of one save settling.
#[derive(Clone, Debug, PartialEq)]
pub struct Finished {
    /// Whether no sync warning remains.
    pub ok: bool,
    /// On success, the changes the page confirms to the desktop backup.
    pub ack: Option<Changes>,
    /// Whether this was the newest request, so its result may update the warning.
    pub reported: bool,
}

/// The page's mirrored UI state and save queue.
///
/// `load()` arranges the startup enqueue; `set()` and `remove()` mirror a localStorage operation and
/// report whether the debounce timer should be restarted. The caller writes the native storage entry,
/// calls `take_backups()` for the desktop backup, and drives `flush_start()` / `finish()` with fetch.
#[derive(Debug)]
pub struct UiState {
    values: BTreeMap<String, String>,
    pending: Changes,
    flights: BTreeMap<u64, Rc<Changes>>,
    latest: Option<u64>,
    seq: u64,
    client: String,
    last_error: String,
    backups: VecDeque<(String, Change)>,
}

impl UiState {
    /// Build the mirror from the service's saved values and the page's current localStorage entries.
    ///
    /// Saved values are authoritative and are written back into localStorage by the caller. A known
    /// local key the service has not seen yet is queued, exactly as `state.js` does on startup.
    pub fn load(
        client: impl Into<String>,
        saved: SavedState,
        local: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        let mut state = Self {
            values: saved,
            pending: Changes::new(),
            flights: BTreeMap::new(),
            latest: None,
            seq: 0,
            client: client.into(),
            last_error: String::new(),
            backups: VecDeque::new(),
        };
        for (key, value) in local {
            if !is_mirrored_key(&key) || state.values.contains_key(&key) {
                continue;
            }
            state.values.insert(key.clone(), value.clone());
            state.enqueue(&key, Change::Text(value), None);
        }
        state
    }

    pub fn client(&self) -> &str {
        &self.client
    }

    pub fn error(&self) -> &str {
        &self.last_error
    }

    /// The mirrored value for a known key. The caller falls back to native storage for `None`.
    pub fn get(&self, key: &str) -> Option<&str> {
        if is_mirrored_key(key) {
            self.values.get(key).map(String::as_str)
        } else {
            None
        }
    }

    /// A page `localStorage.setItem` for a known key. Returns whether the debounce should restart.
    pub fn set(&mut self, key: &str, value: &str) -> bool {
        if !is_mirrored_key(key) {
            return false;
        }
        let old = self.values.get(key).cloned();
        self.values.insert(key.to_owned(), value.to_owned());
        if old.as_deref() == Some(value) {
            return false;
        }
        self.enqueue(key, Change::Text(value.to_owned()), old.as_deref())
    }

    /// A page `localStorage.removeItem` for a known key. Returns whether the debounce should restart.
    pub fn remove(&mut self, key: &str) -> bool {
        if !is_mirrored_key(key) {
            return false;
        }
        let old = self.values.remove(key);
        self.enqueue(key, Change::Null, old.as_deref())
    }

    /// Another tab's `storage` event: update the mirror without saving it again.
    pub fn storage_changed(&mut self, key: &str, value: Option<&str>) {
        if !is_mirrored_key(key) {
            return;
        }
        if let Some(value) = value {
            self.values.insert(key.to_owned(), value.to_owned());
        } else {
            self.values.remove(key);
        }
    }

    /// The desktop backup writes awaiting a caller. The page passes one `{key: value}` at a time.
    pub fn take_backup(&mut self) -> Option<(String, Change)> {
        self.backups.pop_front()
    }

    /// Drain every awaiting desktop backup, for callers that batch them.
    pub fn take_backups(&mut self) -> Vec<(String, Change)> {
        std::mem::take(&mut self.backups).into()
    }

    /// The desktop recovery backup failed; the page shows this until a save succeeds.
    pub fn desktop_backup_failed(&mut self) {
        self.last_error = DESKTOP_BACKUP_ERROR.to_owned();
    }

    /// The changes of a request that has not settled yet, for the desktop acknowledgement.
    pub fn changes_json(&self, seq: u64) -> Option<String> {
        self.flights
            .get(&seq)
            .and_then(|changes| serde_json::to_string(changes.as_ref()).ok())
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Begin a save. While one is in flight, a normal flush waits; an unloading flush supersedes it
    /// with the merged pending changes and a higher sequence number.
    pub fn flush_start(&mut self, leaving: bool) -> Flush {
        if self.latest.is_some() {
            if !leaving {
                return Flush::Wait;
            }
            if let Some(sent) = self.latest
                && let Some(changes) = self.flights.get(&sent)
            {
                let merged = merge(changes.as_ref().clone(), std::mem::take(&mut self.pending));
                self.pending = merged;
            }
        }
        if self.pending.is_empty() {
            return Flush::Idle {
                ok: self.last_error.is_empty(),
            };
        }
        let changes = Rc::new(std::mem::take(&mut self.pending));
        self.seq += 1;
        let seq = self.seq;
        self.latest = Some(seq);
        self.flights.insert(seq, Rc::clone(&changes));
        let body = Patch {
            changes: changes.as_ref(),
            client: &self.client,
            seq,
        }
        .body();
        let keepalive = leaving && body.len() < KEEPALIVE_MAX_BYTES;
        Flush::Send(Outgoing {
            seq,
            body,
            keepalive,
        })
    }

    /// A save settled. The newest result owns the warning; an obsolete failure never requeues an
    /// older payload. A success returns the changes to acknowledge to the desktop.
    pub fn finish(&mut self, seq: u64, result: Result<(), Failure>) -> Finished {
        let Some(changes) = self.flights.remove(&seq) else {
            return Finished {
                ok: self.last_error.is_empty(),
                ack: None,
                reported: false,
            };
        };
        let current = seq == self.seq;
        if self.latest == Some(seq) {
            self.latest = None;
        }
        let mut ack = None;
        match result {
            Ok(()) => {
                let changes =
                    Rc::try_unwrap(changes).unwrap_or_else(|shared| shared.as_ref().clone());
                ack = Some(changes);
                if current {
                    self.last_error.clear();
                }
            }
            Err(failure) => {
                if current {
                    let older =
                        Rc::try_unwrap(changes).unwrap_or_else(|shared| shared.as_ref().clone());
                    self.pending = merge(older, std::mem::take(&mut self.pending));
                    self.last_error = format!(
                        "Changes have not synced to the local service: {}. Retrying automatically; \
                         keep this window open or export your draft.",
                        failure.reason()
                    );
                }
            }
        }
        Finished {
            ok: self.last_error.is_empty(),
            ack,
            reported: current,
        }
    }

    /// `enqueue()` from `state.js`: dictionary values become member deltas; anything else is sent as
    /// the stored string. Returns whether a save is now pending.
    fn enqueue(&mut self, key: &str, value: Change, old: Option<&str>) -> bool {
        if let Change::Text(text) = &value
            && old == Some(text.as_str())
        {
            return false;
        }
        let value = match (&value, is_dictionary_key(key)) {
            (Change::Text(text), true) => {
                match draft_delta(self.pending.get(key), old.unwrap_or("{}"), text) {
                    Some(delta) => Change::Object(delta),
                    None => Change::Text(text.clone()),
                }
            }
            _ => value,
        };
        if matches!(&value, Change::Object(delta) if delta.is_empty()) {
            return false;
        }
        self.pending.insert(key.to_owned(), value.clone());
        self.backups.push_back((key.to_owned(), value));
        true
    }
}

/// `merge()` from `state.js`: a newer dictionary delta overlays an older one; every other value wins
/// whole. Used when an unload supersedes a save and when a failed save is requeued.
fn merge(mut older: Changes, newer: Changes) -> Changes {
    for (key, value) in newer {
        if is_dictionary_key(&key)
            && let Change::Object(delta) = &value
            && let Some(Change::Object(previous)) = older.get_mut(&key)
        {
            previous.extend(
                delta
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone())),
            );
            continue;
        }
        older.insert(key, value);
    }
    older
}

/// The per-member delta from `before` to `after`, or `None` when either side is not a JSON object
/// (the page then saves the whole string, as its `catch` does).
fn draft_delta(
    pending: Option<&Change>,
    before: &str,
    after: &str,
) -> Option<BTreeMap<String, Value>> {
    let before: Map<String, Value> = serde_json::from_str(before).ok()?;
    let after: Map<String, Value> = serde_json::from_str(after).ok()?;
    let mut delta: BTreeMap<String, Value> = match pending {
        Some(Change::Object(delta)) => delta.clone(),
        _ => BTreeMap::new(),
    };
    let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    for name in names {
        if before.get(name) != after.get(name) {
            delta.insert(
                name.clone(),
                after.get(name).cloned().unwrap_or(Value::Null),
            );
        }
    }
    Some(delta)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(body: &str) -> Value {
        serde_json::from_str::<Value>(body).unwrap()["changes"].clone()
    }

    #[test]
    fn storage_keys_match_the_page() {
        for key in [
            "freehand.drafts",
            "freehand.anything",
            "folded",
            "next",
            "noside",
        ] {
            assert!(is_mirrored_key(key), "{key} must be mirrored");
        }
        for key in [
            "sectionsFolded",
            "freehand",
            "theme",
            "sidebar",
            "drawer",
            "codeWrap",
        ] {
            assert!(!is_mirrored_key(key), "{key} must stay browser-local");
        }
        for key in [
            "freehand.drafts",
            "freehand.draftImages",
            "freehand.draftFiles",
            "freehand.seen",
        ] {
            assert!(is_dictionary_key(key));
        }
        assert!(!is_dictionary_key("freehand.lastSession"));
    }

    #[test]
    fn bootstrap_queues_local_drafts_as_deltas_and_keeps_saved_values() {
        let saved = SavedState::from([("freehand.sideWidth".to_owned(), "300".to_owned())]);
        let local = [
            (
                "freehand.drafts".to_owned(),
                r#"{"chat":"local"}"#.to_owned(),
            ),
            ("folded".to_owned(), r#"["pinned"]"#.to_owned()),
            ("sectionsFolded".to_owned(), r#"["projects"]"#.to_owned()),
        ];
        let mut state = UiState::load("test-window", saved, local);
        assert_eq!(state.get("freehand.drafts"), Some(r#"{"chat":"local"}"#));
        assert_eq!(state.get("folded"), Some(r#"["pinned"]"#));
        assert_eq!(state.get("sectionsFolded"), None);
        assert_eq!(state.get("freehand.sideWidth"), Some("300"));
        let backups = state.take_backups();
        assert_eq!(
            backups,
            [
                (
                    "freehand.drafts".to_owned(),
                    Change::Object(BTreeMap::from([("chat".to_owned(), Value::from("local"))]))
                ),
                (
                    "folded".to_owned(),
                    Change::Text(r#"["pinned"]"#.to_owned())
                ),
            ]
        );
        let Flush::Send(outgoing) = state.flush_start(false) else {
            panic!("startup changes must flush");
        };
        assert_eq!(outgoing.seq, 1);
        assert_eq!(
            changes(&outgoing.body),
            serde_json::json!({
                "freehand.drafts": {"chat": "local"},
                "folded": "[\"pinned\"]",
            })
        );
        assert!(!outgoing.keepalive);
    }

    #[test]
    fn unchanged_and_empty_draft_values_do_not_create_spurious_saves() {
        let mut state = UiState::load("test-window", SavedState::new(), []);
        assert!(!state.set("freehand.drafts", "{}"));
        assert!(!state.has_pending());
        assert!(state.set("freehand.sideWidth", "300"));
        let Flush::Send(first) = state.flush_start(false) else {
            panic!("a preference must flush");
        };
        assert_eq!(first.seq, 1);
        state.finish(first.seq, Ok(()));
        assert!(!state.set("freehand.sideWidth", "300"));
        assert!(matches!(state.flush_start(false), Flush::Idle { ok: true }));
    }

    #[test]
    fn a_flush_waits_for_the_request_in_flight_and_then_sends_the_latest() {
        let mut state = UiState::load("test-window", SavedState::new(), []);
        assert!(state.set("freehand.drafts", r#"{"chat":"first"}"#));
        let Flush::Send(first) = state.flush_start(false) else {
            panic!("first save");
        };
        assert!(state.set("freehand.drafts", r#"{"chat":"latest"}"#));
        assert_eq!(state.flush_start(false), Flush::Wait);
        state.finish(first.seq, Ok(()));
        let Flush::Send(second) = state.flush_start(false) else {
            panic!("pending save after the first settles");
        };
        assert_eq!(second.seq, 2);
        assert_eq!(
            changes(&second.body),
            serde_json::json!({"freehand.drafts": {"chat": "latest"}})
        );
        assert!(state.finish(second.seq, Ok(())).ok);
        assert_eq!(state.error(), "");
    }

    #[test]
    fn an_unloading_flush_supersedes_the_request_in_flight() {
        let mut state = UiState::load("test-window", SavedState::new(), []);
        assert!(state.set("freehand.drafts", r#"{"a":"first","b":"unchanged"}"#));
        let Flush::Send(first) = state.flush_start(false) else {
            panic!("first save");
        };
        assert!(state.set("freehand.drafts", r#"{"a":"latest","b":"unchanged"}"#));
        let Flush::Send(leaving) = state.flush_start(true) else {
            panic!("unloading sends without waiting");
        };
        assert!(leaving.seq > first.seq);
        assert_eq!(
            changes(&leaving.body),
            serde_json::json!({"freehand.drafts": {"a": "latest", "b": "unchanged"}})
        );
        assert!(state.finish(leaving.seq, Ok(())).ok);
        assert!(
            state
                .finish(
                    first.seq,
                    Err(Failure::Message("old request failed".into()))
                )
                .ok
        );
        assert_eq!(state.error(), "", "an obsolete failure is ignored");
    }

    #[test]
    fn a_failed_save_requeues_the_latest_values_and_removes_deleted_members() {
        let mut state = UiState::load("test-window", SavedState::new(), []);
        assert!(state.set("freehand.drafts", r#"{"a":"old","b":"remove me"}"#));
        assert!(state.set("freehand.lastSession", "old"));
        let Flush::Send(first) = state.flush_start(false) else {
            panic!("first save");
        };
        assert!(state.set("freehand.drafts", r#"{"a":"new","c":"new chat"}"#));
        assert!(state.remove("freehand.lastSession"));
        assert!(
            !state
                .finish(first.seq, Err(Failure::Message("Failed to fetch".into())))
                .ok
        );
        assert!(state.error().contains("Retrying automatically"));
        let Flush::Send(retry) = state.flush_start(false) else {
            panic!("a failed save retries");
        };
        assert_eq!(retry.seq, 2);
        assert_eq!(
            changes(&retry.body),
            serde_json::json!({
                "freehand.drafts": {"a": "new", "b": null, "c": "new chat"},
                "freehand.lastSession": null,
            })
        );
        assert!(state.finish(retry.seq, Ok(())).ok);
        assert_eq!(state.error(), "");
    }

    #[test]
    fn a_timeout_names_the_service_and_keeps_the_draft() {
        let mut state = UiState::load("test-window", SavedState::new(), []);
        assert!(state.set("freehand.drafts", r#"{"chat":"keep this"}"#));
        let Flush::Send(first) = state.flush_start(false) else {
            panic!("first save");
        };
        assert!(!state.finish(first.seq, Err(Failure::Timeout)).ok);
        assert!(state.error().contains("the local service did not respond"));
        let Flush::Send(retry) = state.flush_start(false) else {
            panic!("a timeout retries");
        };
        assert_eq!(
            changes(&retry.body),
            serde_json::json!({"freehand.drafts": {"chat": "keep this"}})
        );
    }

    #[test]
    fn unicode_drafts_count_bytes_not_characters_for_keepalive() {
        let draft = format!(r#"{{"chat":"{}"}}"#, "草".repeat(30_000));
        for leaving in [false, true] {
            let mut state = UiState::load("test-window", SavedState::new(), []);
            assert!(state.set("freehand.drafts", &draft));
            let Flush::Send(outgoing) = state.flush_start(leaving) else {
                panic!("draft save");
            };
            assert!(outgoing.body.encode_utf16().count() < KEEPALIVE_MAX_BYTES);
            assert!(outgoing.body.len() > 65_536);
            assert!(
                !outgoing.keepalive,
                "a body above the keepalive byte quota must not use it"
            );
            state.finish(outgoing.seq, Ok(()));
        }
    }

    #[test]
    fn keepalive_is_used_only_while_unloading() {
        for leaving in [false, true] {
            let mut state = UiState::load("test-window", SavedState::new(), []);
            assert!(state.set("freehand.drafts", r#"{"chat":"draft"}"#));
            let Flush::Send(outgoing) = state.flush_start(leaving) else {
                panic!("draft save");
            };
            assert_eq!(outgoing.keepalive, leaving);
        }
    }

    #[test]
    fn an_ancient_completion_cannot_requeue_or_clear_the_newest_warning() {
        let mut state = UiState::load("test-window", SavedState::new(), []);
        assert!(state.set("freehand.drafts", r#"{"a":"first"}"#));
        let Flush::Send(first) = state.flush_start(false) else {
            panic!("first save");
        };
        assert!(state.set("freehand.drafts", r#"{"a":"latest"}"#));
        let Flush::Send(second) = state.flush_start(true) else {
            panic!("unloading save");
        };
        let latest = state.finish(second.seq, Err(Failure::Message("new failed".into())));
        assert!(!latest.ok && latest.reported);
        let old = state.finish(first.seq, Ok(()));
        assert!(!old.ok, "the newer failure still stands");
        assert!(!old.reported);
        let Flush::Send(retry) = state.flush_start(false) else {
            panic!("the newer payload retries");
        };
        assert_eq!(
            changes(&retry.body),
            serde_json::json!({"freehand.drafts": {"a": "latest"}})
        );
    }

    #[test]
    fn the_wire_contract_keeps_the_page_field_names_and_server_errors() {
        let mut state = UiState::load("test-window", SavedState::new(), []);
        assert!(state.set("freehand.sideWidth", "300"));
        let Flush::Send(outgoing) = state.flush_start(false) else {
            panic!("preference save");
        };
        assert_eq!(
            outgoing.body,
            r#"{"changes":{"freehand.sideWidth":"300"},"client":"test-window","seq":1}"#
        );
        assert_eq!(STATE_ENDPOINT, "/api/workbench/state");
        let accepted: Accepted = serde_json::from_str(r#"{"ok": true}"#).unwrap();
        assert!(accepted.ok);
        let rejected: Rejected =
            serde_json::from_str(r#"{"error":"Unknown UI state key.","code":"refused"}"#).unwrap();
        assert_eq!(rejected.error, "Unknown UI state key.");
        assert_eq!(rejected.code, "refused");
    }

    #[test]
    fn dictionary_json_that_is_not_an_object_falls_back_to_the_whole_string() {
        let mut state = UiState::load("test-window", SavedState::new(), []);
        assert!(state.set("freehand.drafts", "not json"));
        let Flush::Send(outgoing) = state.flush_start(false) else {
            panic!("fallback save");
        };
        assert_eq!(
            changes(&outgoing.body),
            serde_json::json!({"freehand.drafts": "not json"})
        );
    }

    #[test]
    fn a_storage_event_updates_the_mirror_without_saving_it_back() {
        let mut state = UiState::load("test-window", SavedState::new(), []);
        state.storage_changed("freehand.drafts", Some(r#"{"other":"tab"}"#));
        assert_eq!(state.get("freehand.drafts"), Some(r#"{"other":"tab"}"#));
        state.storage_changed("freehand.drafts", None);
        assert_eq!(state.get("freehand.drafts"), None);
        assert!(!state.has_pending());
    }
}
