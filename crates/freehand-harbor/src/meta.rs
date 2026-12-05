//! `.state/meta.json` polling: Harbor's token/cost fields and the metadata it records.

use serde_json::{Map, Value, json};

pub struct Metrics {
    pub input_tokens: i64,
    pub cached_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
}

/// Parse one `meta.json` snapshot. Malformed JSON or a non-object is an error the poller logs
/// and the final refresh reports as a warning, as in the Python adapter.
pub fn parse(
    text: &str,
    version: &str,
    logs: &str,
    run_elapsed_s: f64,
) -> Result<(Metrics, Map<String, Value>), String> {
    let mut meta: Map<String, Value> = match serde_json::from_str(text) {
        Ok(Value::Object(meta)) => meta,
        Ok(_) => return Err("meta.json is not a JSON object".into()),
        Err(error) => return Err(format!("meta.json is not valid JSON: {error}")),
    };
    let metrics = Metrics {
        input_tokens: int_or_zero(meta.get("input_tokens"), "input_tokens")?,
        cached_tokens: int_or_zero(meta.get("cached_tokens"), "cached_tokens")?,
        output_tokens: int_or_zero(meta.get("output_tokens"), "output_tokens")?,
        cost_usd: float_or_zero(meta.get("cost_usd"))?,
    };
    meta.remove("t0");
    let mut metadata = Map::new();
    metadata.insert("harness".into(), json!("freehand"));
    metadata.insert("version".into(), json!(version));
    for (key, value) in meta {
        metadata.insert(key, value);
    }
    metadata.insert("run_elapsed_s".into(), json!(run_elapsed_s));
    metadata.insert("logs".into(), json!(logs));
    Ok((metrics, metadata))
}

fn int_or_zero(value: Option<&Value>, field: &str) -> Result<i64, String> {
    match value {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Bool(flag)) => Ok(i64::from(*flag)),
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value as i64))
            .ok_or_else(|| format!("meta.json {field} is not a number")),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(0),
        Some(Value::String(text)) => text
            .parse::<i64>()
            .map_err(|_| format!("meta.json {field} is not an integer: {text:?}")),
        Some(other) => Err(format!("meta.json {field} is not an integer: {other}")),
    }
}

fn float_or_zero(value: Option<&Value>) -> Result<f64, String> {
    match value {
        None | Some(Value::Null) => Ok(0.0),
        Some(Value::Number(number)) => number
            .as_f64()
            .ok_or_else(|| "meta.json cost_usd is not a number".to_owned()),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(0.0),
        Some(Value::String(text)) => text
            .parse::<f64>()
            .map_err(|_| format!("meta.json cost_usd is not a number: {text:?}")),
        Some(other) => Err(format!("meta.json cost_usd is not a number: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harbor_fields_map_to_metrics_and_metadata_drops_t0_only() {
        let text = r#"{"t0": 1.0, "turn": 2, "input_tokens": 123, "cached_tokens": 7,
                       "output_tokens": 45, "cost_usd": 0.125, "status": "done"}"#;
        let (metrics, metadata) = parse(text, "0.1.2", "/logs/harness", 1.24).unwrap();
        assert_eq!(
            (
                metrics.input_tokens,
                metrics.cached_tokens,
                metrics.output_tokens
            ),
            (123, 7, 45)
        );
        assert_eq!(metrics.cost_usd, 0.125);
        assert_eq!(metadata["harness"], json!("freehand"));
        assert_eq!(metadata["version"], json!("0.1.2"));
        assert_eq!(metadata["turn"], json!(2));
        assert_eq!(metadata["status"], json!("done"));
        assert_eq!(metadata["run_elapsed_s"], json!(1.24));
        assert_eq!(metadata["logs"], json!("/logs/harness"));
        assert!(!metadata.contains_key("t0"));
    }

    #[test]
    fn missing_and_null_counters_are_zero_and_strings_are_accepted() {
        let text = r#"{"input_tokens": null, "cached_tokens": "7", "cost_usd": "0.5"}"#;
        let (metrics, _) = parse(text, "v", "l", 0.0).unwrap();
        assert_eq!(
            (
                metrics.input_tokens,
                metrics.cached_tokens,
                metrics.output_tokens
            ),
            (0, 7, 0)
        );
        assert_eq!(metrics.cost_usd, 0.5);
        let (metrics, _) = parse("{}", "v", "l", 0.0).unwrap();
        assert_eq!(
            (
                metrics.input_tokens,
                metrics.cached_tokens,
                metrics.output_tokens,
                metrics.cost_usd
            ),
            (0, 0, 0, 0.0)
        );
    }

    #[test]
    fn malformed_meta_is_an_error() {
        assert!(parse("not json", "v", "l", 0.0).is_err());
        assert!(parse("[]", "v", "l", 0.0).is_err());
        assert!(parse(r#"{"input_tokens": "many"}"#, "v", "l", 0.0).is_err());
    }

    #[test]
    fn meta_fields_override_the_default_harness_and_version_but_not_logs() {
        let text = r#"{"harness": "other", "version": "9", "logs": "/elsewhere"}"#;
        let (_, metadata) = parse(text, "0.1.2", "/logs/harness", 0.0).unwrap();
        assert_eq!(metadata["harness"], json!("other"));
        assert_eq!(metadata["version"], json!("9"));
        assert_eq!(metadata["logs"], json!("/logs/harness"));
    }
}
