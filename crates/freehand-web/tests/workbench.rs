//! Fixture checks for the browser workbench navigation and saved state.
//!
//! `workbench.json` was captured from the legacy page's `workbench.js`, `panels.js`, `state.js` and
//! `app.js`: the section and tab order, visible labels, shortcuts, route decisions and the exact
//! `POST /api/workbench/state` bodies the storage code produces. The Rust model must keep producing
//! the same values without the page.

use std::collections::BTreeMap;

use freehand_web::navigation::{self, DEFAULT_KEYS, PANEL_TABS, SECTIONS};
use freehand_web::ui_state::{self, Change, Failure, Flush, SavedState, UiState};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/workbench.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("the captured workbench fixture is JSON")
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("an array")
        .iter()
        .map(|item| item.as_str().expect("a string").to_owned())
        .collect()
}

#[test]
fn navigation_fixture_matches_sections_tabs_labels_and_shortcuts() {
    let fixture = fixture();
    let navigation = &fixture["navigation"];
    let workbench = navigation::Workbench::new();
    assert_eq!(
        workbench.selected(),
        navigation["default_section"].as_str().unwrap()
    );
    assert_eq!(
        workbench.selected(),
        navigation["panel_default"].as_str().unwrap()
    );

    let rows = navigation["sections"].as_array().unwrap();
    assert_eq!(rows.len(), SECTIONS.len());
    for (row, section) in rows.iter().zip(SECTIONS) {
        assert_eq!(row["key"], section.key);
        assert_eq!(row["label"], section.label);
        assert_eq!(row["chinese"], section.chinese);
        assert_eq!(
            row["settings"].as_str(),
            section.settings,
            "{} leaves for the Settings window",
            section.key
        );
    }

    let tabs = navigation["panel_tabs"].as_array().unwrap();
    assert_eq!(tabs.len(), PANEL_TABS.len());
    for (row, tab) in tabs.iter().zip(PANEL_TABS) {
        assert_eq!(row["key"], tab.key);
        assert_eq!(row["label"], tab.label);
        assert_eq!(row["chinese"], tab.chinese);
    }
    assert_eq!(
        strings(&navigation["panel_tab_order"]),
        ["changes", "files", "git", "preview"]
    );
    assert_eq!(navigation["panel_tab_key"], navigation::PANEL_TAB_KEY);
    assert_eq!(navigation["last_session_key"], navigation::LAST_SESSION_KEY);

    let keys = navigation["default_keys"].as_object().unwrap();
    assert_eq!(keys.len(), DEFAULT_KEYS.len());
    for (action, key) in keys {
        let found = DEFAULT_KEYS
            .iter()
            .find(|(name, _)| name == action)
            .map(|(_, key)| *key);
        assert_eq!(found, key.as_str(), "the stock shortcut for {action}");
    }
}

#[test]
fn navigation_fixture_opens_each_page_like_the_legacy_workbench() {
    let fixture = fixture();
    let opens = fixture["navigation"]["opens"].as_array().unwrap();
    for case in opens {
        let key = case["key"].as_str().unwrap();
        let mut workbench = navigation::Workbench::new();
        let target = workbench.open(Some(key));
        let (kind, page) = match target {
            navigation::OpenTarget::Ignored => ("ignored", None),
            navigation::OpenTarget::Drawer => ("drawer", None),
            navigation::OpenTarget::Terminal => ("terminal", None),
            navigation::OpenTarget::Settings(page) => ("settings", Some(page)),
        };
        assert_eq!(kind, case["target"].as_str().unwrap(), "opening {key}");
        assert_eq!(page, case["settings"].as_str(), "opening {key}");
        assert_eq!(workbench.selected(), case["selected"].as_str().unwrap());
    }
}

#[test]
fn navigation_fixture_routes_hashes_and_pushes_like_the_page() {
    let fixture = fixture();
    let routes = fixture["navigation"]["routes"].as_array().unwrap();
    for case in routes {
        let hash = case["hash"].as_str().unwrap();
        let last = case["last_session"].as_str().unwrap();
        assert_eq!(
            navigation::initial_route(hash, last).session(),
            case["initial"].as_str(),
            "startup at {hash:?} with last {last:?}"
        );
        assert_eq!(
            navigation::hashchange_route(hash).session(),
            case["hashchange"].as_str(),
            "hashchange at {hash:?}"
        );
    }
    for case in fixture["navigation"]["links"].as_array().unwrap() {
        assert_eq!(
            navigation::open_url(
                case["hash"].as_str().unwrap(),
                case["session"].as_str().unwrap()
            ),
            case["open_url"].as_str().map(str::to_owned)
        );
    }
    for case in fixture["navigation"]["clear"].as_array().unwrap() {
        assert_eq!(
            navigation::clear_url(
                case["hash"].as_str().unwrap(),
                case["pathname"].as_str().unwrap()
            ),
            case["url"].as_str().map(str::to_owned)
        );
    }
}

#[test]
fn state_fixture_keeps_storage_keys_and_limits() {
    let fixture = fixture();
    let state = &fixture["state"];
    for key in strings(&state["storage"]["mirrored"]) {
        assert!(ui_state::is_mirrored_key(&key), "{key} must be mirrored");
    }
    for key in strings(&state["storage"]["unmirrored"]) {
        assert!(!ui_state::is_mirrored_key(&key), "{key} must stay local");
    }
    for key in strings(&state["storage"]["dictionary"]) {
        assert!(
            ui_state::is_dictionary_key(&key),
            "{key} must save member by member"
        );
    }
    assert!(!ui_state::is_dictionary_key("freehand.lastSession"));
    let constants = &state["constants"];
    assert_eq!(ui_state::DEBOUNCE_MS, constants["debounce_ms"]);
    assert_eq!(
        ui_state::REQUEST_TIMEOUT_MS,
        constants["request_timeout_ms"]
    );
    assert_eq!(ui_state::RETRY_MS, constants["retry_ms"]);
    assert_eq!(
        ui_state::KEEPALIVE_MAX_BYTES,
        constants["keepalive_max_bytes"].as_u64().unwrap() as usize
    );
}

#[test]
fn state_fixture_reproduces_the_startup_round_trip() {
    let fixture = fixture();
    let bootstrap = &fixture["state"]["bootstrap"];
    let saved: SavedState =
        serde_json::from_value(bootstrap["saved"].clone()).expect("saved values are strings");
    let local: Vec<(String, String)> =
        serde_json::from_value(bootstrap["local"].clone()).expect("local entries are pairs");
    let mut state = UiState::load("test-window", saved, local);

    assert_eq!(state.get("freehand.sideWidth"), Some("300"));
    assert_eq!(state.get("folded"), Some(r#"["pinned"]"#));
    assert_eq!(state.get("sectionsFolded"), None);

    let actual: Vec<Value> = state
        .take_backups()
        .into_iter()
        .map(|(key, change)| {
            let mut row = serde_json::Map::new();
            row.insert(key, serde_json::to_value(change).unwrap());
            Value::Object(row)
        })
        .collect();
    assert_eq!(Value::Array(actual), bootstrap["backups"]);

    let Flush::Send(outgoing) = state.flush_start(false) else {
        panic!("startup changes must flush");
    };
    let body: Value = serde_json::from_str(&outgoing.body).unwrap();
    assert_eq!(body["changes"], bootstrap["changes"]);
    assert_eq!(body["seq"], bootstrap["seq"]);
    assert_eq!(body["client"], "test-window");
    assert_eq!(outgoing.keepalive, bootstrap["keepalive"]);
    assert!(state.finish(outgoing.seq, Ok(())).ok);
    assert_eq!(state.error(), "");
}

#[test]
fn state_fixture_supersedes_an_in_flight_save_while_unloading() {
    let fixture = fixture();
    let delta = &fixture["state"]["delta"];
    let mut state = UiState::load("test-window", SavedState::new(), []);
    let first = serde_json::to_string(&delta["first_changes"]["freehand.drafts"]).unwrap();
    assert!(state.set("freehand.drafts", &first));
    let Flush::Send(sent) = state.flush_start(false) else {
        panic!("first save");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&sent.body).unwrap()["changes"],
        delta["first_changes"]
    );
    assert_eq!(
        serde_json::from_str::<Value>(&sent.body).unwrap()["seq"],
        delta["first_seq"]
    );

    let latest = serde_json::to_string(&delta["leaving_changes"]["freehand.drafts"]).unwrap();
    assert!(state.set("freehand.drafts", &latest));
    let Flush::Send(leaving) = state.flush_start(true) else {
        panic!("unloading sends without waiting");
    };
    let body: Value = serde_json::from_str(&leaving.body).unwrap();
    assert_eq!(body["changes"], delta["leaving_changes"]);
    assert_eq!(body["seq"], delta["leaving_seq"]);
    assert_eq!(leaving.keepalive, delta["leaving_keepalive"]);
    assert!(state.finish(leaving.seq, Ok(())).ok);
    assert!(state.finish(sent.seq, Ok(())).ok);
    assert_eq!(state.error(), "");
}

#[test]
fn state_fixture_requeues_a_failed_save_with_member_removals() {
    let fixture = fixture();
    let removal = &fixture["state"]["removal"];
    let mut state = UiState::load("test-window", SavedState::new(), []);
    let drafts = serde_json::to_string(&removal["first_changes"]["freehand.drafts"]).unwrap();
    let last = removal["first_changes"]["freehand.lastSession"]
        .as_str()
        .unwrap();
    assert!(state.set("freehand.drafts", &drafts));
    assert!(state.set("freehand.lastSession", last));
    let Flush::Send(first) = state.flush_start(false) else {
        panic!("first save");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&first.body).unwrap()["changes"],
        removal["first_changes"]
    );

    let newer = serde_json::to_string(&removal["retry_changes"]["freehand.drafts"]).unwrap();
    assert!(state.set("freehand.drafts", &newer));
    assert!(state.remove("freehand.lastSession"));
    assert!(
        !state
            .finish(first.seq, Err(Failure::Message("Failed to fetch".into())))
            .ok
    );
    assert_eq!(state.error(), removal["failed_error"]);

    let Flush::Send(retry) = state.flush_start(false) else {
        panic!("a failed save retries");
    };
    let body: Value = serde_json::from_str(&retry.body).unwrap();
    assert_eq!(body["changes"], removal["retry_changes"]);
    assert_eq!(body["seq"], removal["retry_seq"]);
    assert!(state.finish(retry.seq, Ok(())).ok);
    assert_eq!(state.error(), removal["final_error"]);
}

#[test]
fn state_fixture_names_a_timeout_and_a_desktop_backup_failure() {
    let fixture = fixture();
    let timeout = &fixture["state"]["timeout"];
    let mut state = UiState::load("test-window", SavedState::new(), []);
    let draft = serde_json::to_string(&timeout["retry_changes"]["freehand.drafts"]).unwrap();
    assert!(state.set("freehand.drafts", &draft));
    let Flush::Send(first) = state.flush_start(false) else {
        panic!("first save");
    };
    assert!(!state.finish(first.seq, Err(Failure::Timeout)).ok);
    assert_eq!(state.error(), timeout["error"]);
    let Flush::Send(retry) = state.flush_start(false) else {
        panic!("a timeout retries");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&retry.body).unwrap()["changes"],
        timeout["retry_changes"]
    );
    assert!(state.finish(retry.seq, Ok(())).ok);
    assert_eq!(state.error(), timeout["recovered_error"]);

    let mut state = UiState::load("test-window", SavedState::new(), []);
    assert!(state.set("freehand.sideWidth", "300"));
    state.desktop_backup_failed();
    assert_eq!(state.error(), fixture["state"]["desktop_backup"]["error"]);
}

#[test]
fn fixture_change_values_round_trip_through_the_wire_enum() {
    let fixture = fixture();
    let changes = &fixture["state"]["bootstrap"]["changes"];
    for (key, value) in changes.as_object().unwrap() {
        let change: Change = serde_json::from_value(value.clone()).unwrap();
        let encoded = serde_json::to_value(change).unwrap();
        assert_eq!(&encoded, value, "{key} keeps its wire shape");
        assert!(ui_state::is_mirrored_key(key));
    }
    let removal: Change = serde_json::from_value(json!(null)).unwrap();
    assert_eq!(removal, Change::Null);
    assert_eq!(serde_json::to_value(removal).unwrap(), Value::Null);
    let drafts: Change = serde_json::from_value(json!({"a": "new", "b": null})).unwrap();
    assert_eq!(
        drafts,
        Change::Object(BTreeMap::from([
            ("a".to_owned(), Value::from("new")),
            ("b".to_owned(), Value::Null),
        ]))
    );
}
