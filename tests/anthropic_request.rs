//! Wire fixtures for the Anthropic Messages request encoder.
//!
//! `requests.json` was captured by running the legacy Python provider against its scripted `FakeAnthropic` receiver:
//! every case holds the request body the SDK actually sent, the headers it sent with it and the message indexes the
//! provider marked for prompt caching.

use freehand::runtime::providers::{anthropic, responses::Context};
use freehand::storage::transcript::Item;
use serde_json::{Map, Value, json};
use std::path::PathBuf;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/anthropic/requests.json")).expect("fixture parses")
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/anthropic")
}

#[test]
fn wire_requests_match_the_legacy_receiver() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture();
    let instructions = fixture["instructions"].as_str().expect("instructions");
    let tools = fixture["tools"].as_array().expect("tools");
    for case in fixture["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("case name");
        let mut config: Map<String, Value> = serde_json::from_value(case["config"].clone())?;
        // The fixture was captured with a repo-relative workdir; resolve the same files from this checkout.
        config.insert("workdir".to_owned(), json!(fixture_dir()));
        let items: Vec<Item> = serde_json::from_value(case["items"].clone())?;
        let ends: Vec<usize> = serde_json::from_value(case["request_ends"].clone())?;
        let request = anthropic::body(
            &config,
            Context {
                model: config["model"].as_str().expect("model"),
                instructions,
                items: &items,
                tools,
                session_id: "fixture",
            },
            &ends,
        )?;
        assert_eq!(
            serde_json::to_value(&request)?,
            case["request"].clone(),
            "{name}: wire body"
        );
        let points: Vec<usize> = serde_json::from_value(case["cache_points"].clone())?;
        assert_eq!(request.cache_points, points, "{name}: cache points");
        assert_eq!(
            serde_json::to_value(&items)?,
            case["items"].clone(),
            "{name}: transcript unchanged"
        );
        assert_eq!(
            anthropic::url("http://127.0.0.1:1234/"),
            format!(
                "http://127.0.0.1:1234{}",
                case["path"].as_str().expect("path")
            ),
            "{name}: URL"
        );
        let expected: Map<String, Value> = serde_json::from_value(case["headers"].clone())?;
        let actual: Map<String, Value> = anthropic::headers("sk-ant-fixture")
            .into_iter()
            .map(|(name, value)| (name.to_owned(), Value::String(value.to_owned())))
            .collect();
        assert_eq!(
            Value::Object(actual),
            Value::Object(expected),
            "{name}: headers"
        );
    }
    Ok(())
}

#[test]
fn output_limits_follow_python_int_and_the_model_defaults() -> Result<(), Box<dyn std::error::Error>>
{
    let items: Vec<Item> = serde_json::from_value(json!([
        {"role": "user", "content": [{"type": "text", "text": "hello"}]}
    ]))?;
    let tools: Vec<Value> = serde_json::from_value(json!([
        {"name": "bash", "description": "run", "parameters": {"type": "object"}}
    ]))?;
    let request = |model: &str, limit: Option<Value>| {
        let mut config = Map::new();
        config.insert("model".to_owned(), json!(model));
        if let Some(limit) = limit {
            config.insert("max_output_tokens".to_owned(), limit);
        }
        anthropic::body(
            &config,
            Context {
                model,
                instructions: "test",
                items: &items,
                tools: &tools,
                session_id: "fixture",
            },
            &[],
        )
        .map(|request| serde_json::to_value(request).expect("request serializes"))
    };
    for (limit, expected) in [
        (json!("4096"), 4096),
        (json!(" 42 "), 42),
        (json!(3.9), 3),
        (json!(true), 1),
        (json!(false), 128_000),
        (json!(0), 128_000),
        (json!(""), 128_000),
        (json!("0"), 0),
        (json!("-5"), -5),
    ] {
        assert_eq!(
            request("claude-opus-5-5", Some(limit.clone()))?["max_tokens"],
            expected,
            "{limit}"
        );
    }
    assert_eq!(request("claude-sonnet-4-5", None)?["max_tokens"], 64_000);
    assert_eq!(request("claude-opus-5-5", None)?["max_tokens"], 128_000);
    let error = request("claude-opus-5-5", Some(json!("many"))).expect_err("not an integer");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    Ok(())
}

#[test]
fn malformed_tool_specs_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let items: Vec<Item> = serde_json::from_value(json!([]))?;
    let error = |tools: Value| {
        anthropic::body(
            &Map::new(),
            Context {
                model: "claude-opus-5-5",
                instructions: "test",
                items: &items,
                tools: tools.as_array().expect("tools array"),
                session_id: "fixture",
            },
            &[],
        )
        .map(|_| ())
        .expect_err("malformed tool spec")
    };
    for (tools, message) in [
        (
            json!([{"name": "bash"}]),
            "a tool spec is missing description",
        ),
        (
            json!([{"name": "bash", "description": "run"}]),
            "a tool spec is missing parameters",
        ),
        (json!(["bash"]), "a tool spec must be an object"),
    ] {
        assert_eq!(error(tools).to_string(), message);
    }
    Ok(())
}

#[test]
fn request_ends_out_of_range_do_not_panic() -> Result<(), Box<dyn std::error::Error>> {
    let items: Vec<Item> = serde_json::from_value(json!([
        {"role": "user", "content": [{"type": "text", "text": "one"}]},
        {"role": "assistant", "content": [{"type": "text", "text": "two"}]},
        {"role": "user", "content": [{"type": "text", "text": "three"}]}
    ]))?;
    let config = Map::new();
    let request = anthropic::body(
        &config,
        Context {
            model: "claude-opus-5-5",
            instructions: "test",
            items: &items,
            tools: &[],
            session_id: "fixture",
        },
        &[0, usize::MAX, 99],
    )?;
    // Newest first: 99 and usize::MAX cap at the last markable message, 0 marks nothing.
    assert_eq!(request.cache_points, vec![1]);
    Ok(())
}
