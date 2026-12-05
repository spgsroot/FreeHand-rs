//! The page's session navigation and retirement decisions, ported from the `sessionLoad` block of
//! `src/freehand/web/app.js`.
//!
//! The browser adapter applies the plans: draft carry, stream replay and reconnect, project trust,
//! model overrides, and routing during navigation or startup.

use serde_json::Value;

/// `view.cwd === null` is No project; an empty/undefined cwd leaves the request to the server's own
/// folder, as `locationBody()` does.
pub fn location_body(no_project: bool, cwd: Option<&str>) -> String {
    if no_project {
        return "{\"project\":null}".to_owned();
    }
    match cwd {
        Some(cwd) => serde_json::json!({"cwd": cwd}).to_string(),
        None => "{}".to_owned(),
    }
}

/// The page's `withCwd`: a request path carrying the folder in view, or that there is no project.
pub fn with_cwd(path: &str, no_project: bool, cwd: Option<&str>) -> String {
    let separator = if path.contains('?') { "&" } else { "?" };
    if no_project {
        return format!("{path}{separator}no_project=1");
    }
    match cwd {
        Some(cwd) => format!("{path}{separator}cwd={}", encode_component(cwd)),
        None => path.to_owned(),
    }
}

/// `encodeURIComponent`: every byte but its unreserved set written as `%XX`.
fn encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => encoded.push(byte as char),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Whether opening `id` changes the session, and what that does to the draft in the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    pub switch: bool,
    /// `none`, `bring` (the target's draft), or `carry` (the input stays and is kept for the target).
    pub draft: &'static str,
}

pub fn switch_plan(current: Option<&str>, id: &str, carry: bool) -> Switch {
    if current == Some(id) {
        return Switch {
            switch: false,
            draft: "none",
        };
    }
    Switch {
        switch: true,
        draft: if carry { "carry" } else { "bring" },
    }
}

/// The page focuses the input after a load when the person has not moved focus elsewhere.
pub fn open_focus(active_is_start: bool, active_is_body: bool) -> bool {
    active_is_start || active_is_body
}

/// Where a loaded session is listed. `project_defined` is `state.project !== undefined`; a missing
/// field falls back to the session's cwd. A null project is No project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectTarget {
    pub project: Option<String>,
    pub reload: bool,
}

pub fn open_project(
    project_defined: bool,
    project: Option<&str>,
    cwd: Option<&str>,
    view_cwd: Option<&str>,
) -> ProjectTarget {
    let effective = if project_defined { project } else { cwd };
    ProjectTarget {
        project: effective.map(str::to_owned),
        reload: effective != view_cwd,
    }
}

/// `none` when the address is already the session's, otherwise the adapter may apply the page's
/// history helper and push when that helper declines.
pub fn open_hash(hash: &str, id: &str) -> &'static str {
    if hash == format!("#{id}") {
        "none"
    } else {
        "apply"
    }
}

/// One server-sent event's place in the load handshake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamMessage {
    pub stale: bool,
    pub greeted: bool,
    pub show: bool,
    pub reload: bool,
    pub ready: bool,
}

/// A message from a stream that may already belong to a replaced load.
///
/// A first `hello` marks the stream greeted. A second `hello` with `resumed` is the server replaying
/// missed events and is shown; without it the buffer gap asks for a clean reload instead.
pub fn stream_message(
    greeted: bool,
    current: bool,
    event_type: &str,
    resumed: bool,
) -> StreamMessage {
    if !current {
        return StreamMessage {
            stale: true,
            greeted,
            show: false,
            reload: false,
            ready: true,
        };
    }
    if event_type == "hello" && greeted {
        if resumed {
            return StreamMessage {
                stale: false,
                greeted,
                show: true,
                reload: false,
                ready: true,
            };
        }
        return StreamMessage {
            stale: false,
            greeted,
            show: false,
            reload: true,
            ready: false,
        };
    }
    StreamMessage {
        stale: false,
        greeted: greeted || event_type == "hello",
        show: true,
        reload: false,
        ready: true,
    }
}

/// What a stream error does: say it is reconnecting, and ask the server once the browser gave up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamError {
    pub reconnect: bool,
    pub watch: bool,
    pub ready: bool,
}

pub fn stream_error(greeted: bool, current: bool, same_stream: bool, closed: bool) -> StreamError {
    let reconnect = greeted && current && same_stream;
    StreamError {
        reconnect,
        watch: reconnect && closed,
        ready: true,
    }
}

/// The outcome of the reconnect check: reopen one session, or say why and maybe try again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerCheck {
    pub reopen: bool,
    pub clear_notice: bool,
    pub notice: Option<String>,
    pub retry: bool,
}

pub fn server_check(
    current: bool,
    ping_ok: bool,
    error_code: &str,
    error_message: &str,
) -> ServerCheck {
    if !current {
        return ServerCheck {
            reopen: false,
            clear_notice: false,
            notice: None,
            retry: false,
        };
    }
    if ping_ok {
        return ServerCheck {
            reopen: true,
            clear_notice: true,
            notice: None,
            retry: false,
        };
    }
    ServerCheck {
        reopen: false,
        clear_notice: false,
        notice: Some(error_message.to_owned()),
        retry: error_code == "gone",
    }
}

/// A fork (the branch action) waits for the running turn, as the page does before it branches.
pub fn fork_step(busy: bool) -> &'static str {
    if busy { "wait" } else { "fork" }
}

/// The creation failure that asks the trust question, and every other failure the adapter throws.
pub fn create_step(code: &str) -> &'static str {
    if code == "needs_trust" {
        "trust"
    } else {
        "throw"
    }
}

/// One config update the new session receives after a model/effort was picked on its welcome page.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigChoice {
    pub key: String,
    pub value: Value,
}

/// The page sets a picked model only when its scope still matches; effort has no scope rule.
pub fn next_config(chosen: &Value, state: &Value) -> Vec<ConfigChoice> {
    let mut choices = Vec::new();
    for key in ["model", "reasoning_effort"] {
        let Some(value) = chosen.get(key).filter(|value| truthy(value)) else {
            continue;
        };
        if state.get(key) == Some(value) {
            continue;
        }
        if key == "model" && chosen.get("models_scope") != state.get("models_scope") {
            continue;
        }
        choices.push(ConfigChoice {
            key: key.to_owned(),
            value: value.clone(),
        });
    }
    choices
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// A session id from a hash/remembered pair, as `start` picks it after the Rust navigation helper.
pub fn hash_route(session: Option<&str>, id: &str) -> &'static str {
    match (session, id.is_empty()) {
        (_, true) => {
            if session.is_some() {
                "clear"
            } else {
                "none"
            }
        }
        (Some(current), false) if current == id => "none",
        (_, false) => "open",
    }
}

/// Startup opens the wanted session only when navigation has not moved since the first overview.
pub fn startup_route(wanted: bool, moved: bool, session_present: bool) -> &'static str {
    if moved || session_present {
        "wait"
    } else if wanted {
        "open"
    } else {
        "clear"
    }
}

/// A load counter for the page: every listening stop invalidates the old load.
#[derive(Debug, Default)]
pub struct Flow {
    load: u64,
}

impl Flow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&mut self) -> u64 {
        self.load += 1;
        self.load
    }

    pub fn current(&self, load: u64) -> bool {
        self.load == load
    }

    pub fn load(&self) -> u64 {
        self.load
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn location_body_distinguishes_no_project_from_the_servers_folder() {
        assert_eq!(location_body(true, Some("/work")), r#"{"project":null}"#);
        assert_eq!(location_body(false, Some("/work")), r#"{"cwd":"/work"}"#);
        assert_eq!(location_body(false, Some("")), r#"{"cwd":""}"#);
        assert_eq!(location_body(false, None), "{}");
    }

    #[test]
    fn a_cwd_path_keeps_its_query_and_encodes_the_folder() {
        assert_eq!(
            with_cwd("/api/search", false, Some("/work/a b")),
            "/api/search?cwd=%2Fwork%2Fa%20b"
        );
        assert_eq!(
            with_cwd("/api/search?q=x", false, Some("/work")),
            "/api/search?q=x&cwd=%2Fwork"
        );
        assert_eq!(
            with_cwd("/api/state", true, None),
            "/api/state?no_project=1"
        );
        assert_eq!(with_cwd("/api/state", false, None), "/api/state");
        assert_eq!(
            with_cwd("/api/x", false, Some("a!~*'()_-.")),
            "/api/x?cwd=a!~*'()_-."
        );
    }

    #[test]
    fn a_switch_brings_the_target_draft_except_when_it_carries_the_input() {
        assert_eq!(
            switch_plan(Some("a"), "a", false),
            Switch {
                switch: false,
                draft: "none"
            }
        );
        assert_eq!(
            switch_plan(Some("a"), "b", false),
            Switch {
                switch: true,
                draft: "bring"
            }
        );
        assert_eq!(
            switch_plan(None, "b", true),
            Switch {
                switch: true,
                draft: "carry"
            }
        );
    }

    #[test]
    fn focus_project_and_hash_choices_match_the_page() {
        assert!(open_focus(true, false));
        assert!(open_focus(false, true));
        assert!(!open_focus(false, false));
        assert_eq!(
            open_project(false, Some("ignored"), Some("/cwd"), Some("/old")),
            ProjectTarget {
                project: Some("/cwd".to_owned()),
                reload: true
            }
        );
        assert_eq!(
            open_project(true, None, Some("/cwd"), Some("/cwd")),
            ProjectTarget {
                project: None,
                reload: true
            }
        );
        assert_eq!(open_hash("#a", "a"), "none");
        assert_eq!(open_hash("", "a"), "apply");
    }

    #[test]
    fn a_stream_gap_reloads_but_a_resumed_hello_is_shown() {
        let first = stream_message(false, true, "hello", false);
        assert_eq!(
            first,
            StreamMessage {
                stale: false,
                greeted: true,
                show: true,
                reload: false,
                ready: true
            }
        );
        let resumed = stream_message(true, true, "hello", true);
        assert_eq!(
            resumed,
            StreamMessage {
                stale: false,
                greeted: true,
                show: true,
                reload: false,
                ready: true
            }
        );
        let gap = stream_message(true, true, "hello", false);
        assert!(gap.reload && !gap.show && !gap.ready);
        let stale = stream_message(true, false, "text", false);
        assert!(stale.stale && stale.ready && !stale.show);
        let text = stream_message(true, true, "text", false);
        assert!(text.show && text.ready && !text.reload);
    }

    #[test]
    fn stream_errors_watch_only_a_live_stream_the_browser_closed() {
        assert_eq!(
            stream_error(false, true, true, true),
            StreamError {
                reconnect: false,
                watch: false,
                ready: true
            }
        );
        assert_eq!(
            stream_error(true, true, false, true),
            StreamError {
                reconnect: false,
                watch: false,
                ready: true
            }
        );
        let live = stream_error(true, true, true, true);
        assert!(live.reconnect && live.watch && live.ready);
        let open = stream_error(true, true, true, false);
        assert!(open.reconnect && !open.watch && open.ready);
    }

    #[test]
    fn the_reconnect_check_reopens_clears_the_notice_or_retries_a_gone_server() {
        assert_eq!(
            server_check(false, false, "gone", "offline"),
            ServerCheck {
                reopen: false,
                clear_notice: false,
                notice: None,
                retry: false
            }
        );
        let back = server_check(true, true, "", "");
        assert!(back.reopen && back.clear_notice && back.notice.is_none());
        let gone = server_check(true, false, "gone", "connection refused");
        assert_eq!(gone.notice.as_deref(), Some("connection refused"));
        assert!(gone.retry && !gone.reopen);
        let failed = server_check(true, false, "error", "bad");
        assert!(!failed.retry);
    }

    #[test]
    fn only_needs_trust_asks_the_trust_question_and_a_fork_waits_for_the_turn() {
        assert_eq!(create_step("needs_trust"), "trust");
        assert_eq!(create_step("gone"), "throw");
        assert_eq!(create_step(""), "throw");
        assert_eq!(fork_step(true), "wait");
        assert_eq!(fork_step(false), "fork");
    }

    #[test]
    fn picked_settings_apply_in_model_then_effort_order_with_the_model_scope_rule() {
        let chosen = json!({"model": "gpt", "reasoning_effort": "high",
            "models_scope": "account-a"});
        let state = json!({"model": "old", "reasoning_effort": "low",
            "models_scope": "account-a"});
        assert_eq!(
            next_config(&chosen, &state),
            vec![
                ConfigChoice {
                    key: "model".to_owned(),
                    value: json!("gpt")
                },
                ConfigChoice {
                    key: "reasoning_effort".to_owned(),
                    value: json!("high")
                }
            ]
        );
        let other_scope = json!({"model": "gpt", "models_scope": "account-b"});
        let state = json!({"model": "old", "models_scope": "account-a"});
        assert!(next_config(&other_scope, &state).is_empty());
        let same = json!({"model": "same", "models_scope": "a"});
        let state = json!({"model": "same", "models_scope": "a"});
        assert!(next_config(&same, &state).is_empty());
        assert!(next_config(&json!({"model": ""}), &state).is_empty());
    }

    #[test]
    fn hash_and_startup_routes_keep_the_current_session_or_act_once() {
        assert_eq!(hash_route(Some("a"), "a"), "none");
        assert_eq!(hash_route(Some("a"), "b"), "open");
        assert_eq!(hash_route(Some("a"), ""), "clear");
        assert_eq!(hash_route(None, ""), "none");
        assert_eq!(startup_route(true, false, false), "open");
        assert_eq!(startup_route(false, false, false), "clear");
        assert_eq!(startup_route(true, true, false), "wait");
        assert_eq!(startup_route(true, false, true), "wait");
    }

    #[test]
    fn the_load_counter_invalidates_each_older_load() {
        let mut flow = Flow::new();
        let first = flow.stop();
        assert!(flow.current(first));
        let second = flow.stop();
        assert!(!flow.current(first));
        assert!(flow.current(second));
        assert_eq!(flow.load(), second);
    }
}
