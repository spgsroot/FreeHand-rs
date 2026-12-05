//! Benchmark config: the legacy `DEFAULT_CONFIG`, the forced transport, and `--ak` coercions.

use serde_json::{Map, Value, json};

pub const DEFAULT_CONFIG_JSON: &str = include_str!("defaults.json");

/// The session config the native CLI reads, before overrides.
pub fn defaults() -> Map<String, Value> {
    serde_json::from_str(DEFAULT_CONFIG_JSON).expect("defaults.json is a JSON object")
}

/// Build `config.json` for one trial.
///
/// The order matches the Python adapter: defaults, the benchmark transport, the model name,
/// then user kwargs coerced against the type of the default they replace.
pub fn build(model_name: Option<&str>, overrides: &Map<String, Value>) -> Result<Built, String> {
    let mut cfg = defaults();
    cfg.insert("stream".into(), Value::Bool(false));
    cfg.insert("prompt_cache_key".into(), Value::Bool(false));
    cfg.insert("auth".into(), Value::String("api_key".into()));
    cfg.insert(
        "pricing_per_token".into(),
        json!({"input": 1e-5, "cached_input": 1e-6, "output": 5e-5}),
    );
    if let Some(model) = model_name {
        cfg.insert("model".into(), Value::String(strip_gateway(model)));
    }
    let mut warnings = Vec::new();
    for (key, raw) in overrides {
        if key != "_doc"
            && let Some(like) = cfg.get(key)
        {
            let like = like.clone();
            cfg.insert(key.clone(), coerce(raw, &like)?);
            continue;
        }
        warnings.push(key.clone());
    }
    Ok(Built {
        values: cfg,
        warnings,
    })
}

pub struct Built {
    pub values: Map<String, Value>,
    pub warnings: Vec<String>,
}

/// `gw-gpt-6-astra` is a gateway deployment name; the model field is the logical name after the first slash.
fn strip_gateway(model: &str) -> String {
    model
        .split_once('/')
        .map_or(model, |(_, rest)| rest)
        .to_owned()
}

/// Port of the adapter's `_coerce`: a CLI string is read as the type it replaces, and a
/// dict/list default also accepts a JSON argument.
pub fn coerce(raw: &Value, like: &Value) -> Result<Value, String> {
    let text = as_text(raw);
    let lowered = text.to_lowercase();
    let bool_words = ["1", "0", "true", "false", "yes", "no", "on", "off"];
    let is_bool_word = bool_words.contains(&lowered.as_str());
    if matches!(like, Value::Bool(_)) || (like == &Value::String("auto".into()) && is_bool_word) {
        return Ok(Value::Bool(matches!(
            lowered.as_str(),
            "1" | "true" | "yes" | "on"
        )));
    }
    if like.is_null() || like.is_number() {
        let number = if text.contains('.') {
            text.parse::<f64>().ok().map(Value::from)
        } else {
            text.parse::<i64>().ok().map(Value::from)
        };
        return Ok(number.unwrap_or_else(|| {
            if matches!(lowered.as_str(), "null" | "none") {
                Value::Null
            } else {
                Value::String(text)
            }
        }));
    }
    if matches!(like, Value::Object(_) | Value::Array(_)) {
        if matches!(raw, Value::Object(_) | Value::Array(_)) {
            return Ok(raw.clone());
        }
        return serde_json::from_str(&text)
            .map_err(|error| format!("invalid JSON value for {text:?}: {error}"));
    }
    Ok(raw.clone())
}

fn as_text(raw: &Value) -> String {
    match raw {
        Value::String(text) => text.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(number) => number.to_string(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn override_map(values: Value) -> Map<String, Value> {
        values.as_object().unwrap().clone()
    }

    #[test]
    fn benchmark_transport_and_flat_prices_are_forced_after_the_defaults() {
        let built = build(None, &Map::new()).unwrap();
        let cfg = built.values;
        assert_eq!(cfg["stream"], json!(false));
        assert_eq!(cfg["prompt_cache_key"], json!(false));
        assert_eq!(cfg["auth"], json!("api_key"));
        assert_eq!(
            cfg["pricing_per_token"],
            json!({"input": 1e-5, "cached_input": 1e-6, "output": 5e-5})
        );
        assert_eq!(cfg["model"], json!("gpt-6-astra"));
        assert_eq!(cfg["reasoning_effort"], json!("high"));
        assert_eq!(cfg["workdir"], json!("/app"));
    }

    #[test]
    fn a_gateway_model_keeps_the_logical_name_after_the_first_slash() {
        let built = build(Some("gw/team/gpt-6-astra"), &Map::new()).unwrap();
        assert_eq!(built.values["model"], json!("team/gpt-6-astra"));
        let built = build(Some("gpt-6-astra"), &Map::new()).unwrap();
        assert_eq!(built.values["model"], json!("gpt-6-astra"));
    }

    #[test]
    fn overrides_are_coerced_by_the_default_they_replace() {
        let overrides = override_map(json!({
            "reasoning_effort": "low",
            "stream": "true",
            "max_turns": "7",
            "max_cost_usd": "1.5",
            "context_window": "none",
            "pricing_per_token": "{\"input\": 5e-6, \"output\": 1e-5}",
            "parallel_tool_calls": "off",
            "progress_updates": "yes",
        }));
        let built = build(None, &overrides).unwrap();
        let cfg = built.values;
        assert_eq!(cfg["reasoning_effort"], json!("low"));
        assert_eq!(cfg["stream"], json!(true));
        assert_eq!(cfg["max_turns"], json!(7));
        assert_eq!(cfg["max_cost_usd"], json!(1.5));
        assert_eq!(cfg["context_window"], Value::Null);
        assert_eq!(
            cfg["pricing_per_token"],
            json!({"input": 5e-6, "output": 1e-5})
        );
        assert_eq!(cfg["parallel_tool_calls"], json!(false));
        assert_eq!(cfg["progress_updates"], json!(true));
        assert!(built.warnings.is_empty());
    }

    #[test]
    fn a_tagged_proxy_api_base_is_kept_verbatim() {
        let overrides = override_map(json!({"api_base": "http://127.0.0.1:8080/t/job-7/v1"}));
        let cfg = build(None, &overrides).unwrap().values;
        assert_eq!(cfg["api_base"], json!("http://127.0.0.1:8080/t/job-7/v1"));
    }

    #[test]
    fn unknown_kwargs_warn_and_are_dropped() {
        let overrides = override_map(json!({"not_a_key": "x", "_doc": "ignored"}));
        let built = build(None, &overrides).unwrap();
        assert_eq!(built.warnings, vec!["not_a_key", "_doc"]);
        assert!(!built.values.contains_key("not_a_key"));
    }

    #[test]
    fn an_unparsable_dict_override_is_an_error() {
        let overrides = override_map(json!({"pricing_per_token": "not json"}));
        assert!(build(None, &overrides).is_err());
    }
}
