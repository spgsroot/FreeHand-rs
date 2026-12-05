//! DOM-free decisions for the model chip and its picker.
//!
//! The browser glue reads the live view, draws the elements and sends the requests; this module
//! keeps the next-model precedence, the chip's wording and the picker's selection rules together
//! so the chip and the dialog cannot disagree.

use serde_json::Value;

/// The page's `effortName`: `xhigh` is said in full, anything else is capitalized as written.
pub fn effort_name(effort: &str) -> String {
    if effort == "xhigh" {
        return "Extra high".to_owned();
    }
    let mut chars = effort.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_uppercase().collect::<String>() + chars.as_str()
}

/// The page's `modelsContext`: the session and the connection scope its model list belongs to.
pub fn context(session: Option<&str>, scope: Option<&str>) -> String {
    serde_json::json!([session, scope]).to_string()
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn text(value: Option<&Value>, key: &str) -> Option<String> {
    value?
        .get(key)?
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// What the next message or session would get: the picked values first, then the connection's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NextModel {
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

pub fn next_model(draft: Option<&Value>, overview: Option<&Value>) -> NextModel {
    NextModel {
        model: text(draft, "model").or_else(|| text(overview, "model")),
        reasoning_effort: text(draft, "reasoning_effort")
            .or_else(|| text(overview, "reasoning_effort")),
    }
}

pub fn model_now(state: Option<&Value>, draft: &NextModel) -> Option<String> {
    state
        .and_then(|state| {
            text(state.get("pending"), "model").or_else(|| text(Some(state), "model"))
        })
        .or_else(|| draft.model.clone())
}

pub fn effort_now(state: Option<&Value>, draft: &NextModel) -> Option<String> {
    state
        .and_then(|state| {
            text(state.get("pending"), "reasoning_effort")
                .or_else(|| text(Some(state), "reasoning_effort"))
        })
        .or_else(|| draft.reasoning_effort.clone())
}

/// The chip's name, effort, tooltip and visibility for one view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    pub model: String,
    pub effort: Option<String>,
    pub title: String,
    pub hidden: bool,
}

pub fn chip(state: Option<&Value>, overview: Option<&Value>, draft: Option<&Value>) -> Chip {
    let from = match state {
        Some(state) => Some(state),
        None => overview.filter(|overview| truthy(overview.get("ready").unwrap_or(&Value::Null))),
    };
    let next = match state {
        Some(state) => state.get("pending").filter(|pending| truthy(pending)),
        None => draft,
    };
    let from_model = text(from, "model");
    let model = text(next, "model")
        .or_else(|| from_model.clone())
        .unwrap_or_default();
    let effort = text(next, "reasoning_effort").or_else(|| text(from, "reasoning_effort"));
    let hint = if text(next, "model").is_none() && text(next, "reasoning_effort").is_none() {
        "Model and reasoning effort"
    } else if state.is_some() {
        "Set when the model is done, for your next message"
    } else {
        "For the session your message starts"
    };
    let account = state
        .and_then(|state| text(Some(state), "account"))
        .unwrap_or_default();
    let title = [model.clone(), hint.to_owned(), account]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Chip {
        model,
        effort,
        title,
        hidden: from_model.is_none(),
    }
}

/// A draft model belongs to the connection it was picked on; a different overview drops it.
pub fn draft_out_of_scope(draft: Option<&Value>, overview: Option<&Value>) -> bool {
    let has_model = text(draft, "model").is_some();
    if !has_model {
        return false;
    }
    let draft_scope = draft.and_then(|draft| draft.get("models_scope"));
    let overview_scope = overview.and_then(|overview| overview.get("models_scope"));
    draft_scope != overview_scope
}

/// Removes the model and its scope from a draft, keeping an effort picked alongside it.
pub fn drop_draft_scope(draft: &mut Value) {
    if let Some(object) = draft.as_object_mut() {
        object.remove("model");
        object.remove("models_scope");
    }
}

/// `pick` on a model also records the connection the pick belongs to.
pub fn put_choice(draft: &mut Value, key: &str, value: Value, scope: Option<&Value>) {
    if !draft.is_object() {
        *draft = Value::Object(serde_json::Map::new());
    }
    let object = draft.as_object_mut().expect("a draft object");
    object.insert(key.to_owned(), value);
    if key == "model" {
        match scope {
            Some(scope) => {
                object.insert("models_scope".to_owned(), scope.clone());
            }
            None => {
                object.remove("models_scope");
            }
        }
    }
}

/// The model list keeps the last eight picks, newest first, without repeats.
pub fn recent_after(recent: Vec<String>, picked: &str) -> Vec<String> {
    let mut kept: Vec<String> = Vec::with_capacity(9);
    kept.push(picked.to_owned());
    for name in recent {
        if name != picked && !kept.contains(&name) {
            kept.push(name);
        }
    }
    kept.truncate(8);
    kept
}

pub fn favorites_after(favorites: Vec<String>, name: &str) -> Vec<String> {
    let mut kept: Vec<String> = Vec::with_capacity(favorites.len() + 1);
    let mut found = false;
    for favorite in favorites {
        if favorite == name {
            found = true;
        } else if !kept.contains(&favorite) {
            kept.push(favorite);
        }
    }
    if !found {
        kept.push(name.to_owned());
    }
    kept
}

pub fn favorites_json(favorites: Vec<String>) -> Vec<String> {
    let mut kept = Vec::with_capacity(favorites.len());
    for favorite in favorites {
        if !kept.contains(&favorite) {
            kept.push(favorite);
        }
    }
    kept
}

/// The row a search or an open lands on: the configured one, or the first when it is absent.
pub fn shown_index(typed: bool, shown: &[String], now: Option<&str>) -> i32 {
    if typed {
        return if shown.is_empty() { -1 } else { 0 };
    }
    match shown.iter().position(|name| Some(name.as_str()) == now) {
        Some(index) => index as i32,
        None if shown.is_empty() => -1,
        None => 0,
    }
}

/// One arrow step through the rows, wrapping in both directions.
pub fn step_index(at: i32, length: usize, down: bool) -> i32 {
    if length == 0 {
        return at;
    }
    let length = length as i32;
    let delta = if down { 1 } else { length - 1 };
    (at + delta).rem_euclid(length)
}

/// What an absent model list says: the failure, or that it is still loading.
pub fn loading_text(error: Option<&str>) -> String {
    error
        .filter(|text| !text.is_empty())
        .unwrap_or("Loading models…")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn efforts_are_named_as_the_page_names_them() {
        assert_eq!(effort_name("xhigh"), "Extra high");
        assert_eq!(effort_name("high"), "High");
        assert_eq!(effort_name(""), "");
    }

    #[test]
    fn the_context_is_the_json_string_the_page_compares() {
        assert_eq!(context(None, None), "[null,null]");
        assert_eq!(context(Some("s"), Some("scope")), "[\"s\",\"scope\"]");
        assert_eq!(context(Some("s"), None), "[\"s\",null]");
    }

    #[test]
    fn a_pending_pick_comes_before_the_session_and_a_draft_before_the_connection() {
        let pending = json!({"model": "pending-model"});
        let state =
            json!({"model": "session-model", "reasoning_effort": "low", "pending": pending});
        let draft = json!({"model": "draft-model", "reasoning_effort": "high"});
        let overview =
            json!({"ready": true, "model": "default-model", "reasoning_effort": "medium"});

        let with_pending = chip(Some(&state), Some(&overview), Some(&draft));
        assert_eq!(with_pending.model, "pending-model");
        assert_eq!(with_pending.effort.as_deref(), Some("low"));
        assert_eq!(
            with_pending.title,
            "pending-model\nSet when the model is done, for your next message"
        );

        let next = next_model(Some(&draft), Some(&overview));
        assert_eq!(next.model.as_deref(), Some("draft-model"));
        assert_eq!(next.reasoning_effort.as_deref(), Some("high"));

        let no_session = chip(None, Some(&overview), Some(&draft));
        assert_eq!(no_session.model, "draft-model");
        assert_eq!(no_session.effort.as_deref(), Some("high"));
        assert_eq!(
            no_session.title,
            "draft-model\nFor the session your message starts"
        );

        let plain = chip(
            None,
            Some(&json!({"ready": false, "model": "hidden"})),
            None,
        );
        assert!(plain.hidden);
        assert_eq!(plain.title, "Model and reasoning effort");
    }

    #[test]
    fn the_account_is_the_tooltip_last_line_and_visibility_follows_the_model() {
        let state = json!({"model": "m", "account": "work key"});
        let chip = chip(Some(&state), None, None);
        assert!(!chip.hidden);
        assert_eq!(chip.title, "m\nModel and reasoning effort\nwork key");
        assert_eq!(chip.effort, None);
    }

    #[test]
    fn a_draft_model_is_only_dropped_when_its_connection_moved() {
        let overview = json!({"models_scope": "a"});
        assert!(draft_out_of_scope(
            Some(&json!({"model": "m", "models_scope": "b"})),
            Some(&overview)
        ));
        assert!(!draft_out_of_scope(
            Some(&json!({"model": "m", "models_scope": "a"})),
            Some(&overview)
        ));
        assert!(!draft_out_of_scope(
            Some(&json!({"reasoning_effort": "high", "models_scope": "b"})),
            Some(&overview)
        ));

        let mut draft = json!({"model": "m", "models_scope": "b", "reasoning_effort": "high"});
        drop_draft_scope(&mut draft);
        assert_eq!(draft, json!({"reasoning_effort": "high"}));
    }

    #[test]
    fn a_pick_that_names_a_model_records_the_connection_scope() {
        let mut draft = json!({});
        put_choice(&mut draft, "model", json!("m"), Some(&json!("scope")));
        assert_eq!(draft, json!({"model": "m", "models_scope": "scope"}));

        put_choice(&mut draft, "reasoning_effort", json!("high"), None);
        assert_eq!(
            draft,
            json!({"model": "m", "models_scope": "scope", "reasoning_effort": "high"})
        );
    }

    #[test]
    fn recents_keep_eight_picks_newest_first_and_favorites_toggle_in_place() {
        let recent = vec![
            "a".to_owned(),
            "b".to_owned(),
            "a".to_owned(),
            "c".to_owned(),
            "d".to_owned(),
            "e".to_owned(),
            "f".to_owned(),
            "g".to_owned(),
            "h".to_owned(),
        ];
        let kept = recent_after(recent, "b");
        assert_eq!(kept.len(), 8);
        assert_eq!(kept[0], "b");
        assert!(!kept[1..].contains(&"b".to_owned()));

        let favorites = vec!["a".to_owned(), "b".to_owned()];
        assert_eq!(favorites_after(favorites.clone(), "b"), vec!["a"]);
        assert_eq!(favorites_after(favorites, "c"), vec!["a", "b", "c"]);
        assert_eq!(
            favorites_json(vec!["a".to_owned(), "a".to_owned()]),
            vec!["a"]
        );
    }

    #[test]
    fn an_open_lands_on_the_current_model_and_a_search_on_the_first_row() {
        let shown = ["a".to_owned(), "b".to_owned()];
        assert_eq!(shown_index(false, &shown, Some("b")), 1);
        assert_eq!(shown_index(false, &shown, Some("missing")), 0);
        assert_eq!(shown_index(false, &[], Some("missing")), -1);
        assert_eq!(shown_index(true, &shown, None), 0);
        assert_eq!(shown_index(true, &[], None), -1);
    }

    #[test]
    fn arrows_wrap_in_both_directions() {
        assert_eq!(step_index(-1, 3, true), 0);
        assert_eq!(step_index(2, 3, true), 0);
        assert_eq!(step_index(0, 3, false), 2);
        assert_eq!(step_index(-1, 3, false), 1);
        assert_eq!(step_index(0, 1, true), 0);
        assert_eq!(step_index(0, 1, false), 0);
        assert_eq!(step_index(4, 0, true), 4);
    }

    #[test]
    fn an_absent_list_shows_its_error_or_that_it_is_loading() {
        assert_eq!(loading_text(None), "Loading models…");
        assert_eq!(loading_text(Some("")), "Loading models…");
        assert_eq!(
            loading_text(Some("The service refused.")),
            "The service refused."
        );
    }
}
