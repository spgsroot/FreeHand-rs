//! A gateway model switch converts the native transcript before the session's provider and model
//! change, and a failed conversion leaves the old transcript and its last-good copy untouched.

use std::fs;
use std::path::{Path, PathBuf};

use freehand::storage::{history, model_switch, session_lock, transcript};
use serde_json::{Value, json};

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let session = root.path().join("session");
    fs::create_dir_all(session.join(".state")).unwrap();
    fs::write(
        session.join("config.json"),
        serde_json::to_vec(&json!({
            "provider": "openai-responses",
            "model": "gpt-6-astra",
            "api_base": "http://127.0.0.1:4000/v1",
            "api_key_env": "GW_KEY",
            "auth": "api_key",
            "gateway": {
                "api_base": "http://127.0.0.1:4000/v1",
                "api_key_env": "GW_KEY",
                "anthropic_api_base": "http://127.0.0.1:4001",
                "accounts": {"gw-": "team-a"}
            }
        }))
        .unwrap(),
    )
    .unwrap();
    (root, session)
}

fn put_transcript(session: &Path, items: Value) {
    fs::write(
        session.join("transcript.json"),
        serde_json::to_vec_pretty(&json!({"items": items})).unwrap(),
    )
    .unwrap();
}

#[test]
fn a_gateway_switch_converts_pairs_records_the_switch_and_updates_the_fingerprint() {
    let (_root, session) = fixture();
    put_transcript(
        &session,
        json!([
            {"type": "message", "role": "user",
             "content": [{"type": "input_text", "text": "look"}]},
            {"type": "reasoning", "id": "rs_1", "encrypted_content": "secret"},
            {"type": "message", "role": "assistant",
             "content": [{"type": "output_text", "text": "Checking."}]},
            {"type": "function_call", "call_id": "call_1", "name": "bash",
             "arguments": "{\"command\": \"pwd\"}"},
            {"type": "function_call_output", "call_id": "call_1", "output": "/tmp"}
        ]),
    );
    fs::write(
        session.join(".state/transcript.last_good.json"),
        b"{\"items\":[]}",
    )
    .unwrap();
    fs::write(
        session.join(".state/meta.json"),
        b"{\"transcript_sha\":\"old\",\"transcript_edit_pending\":true}",
    )
    .unwrap();
    let lock = session_lock::acquire(&session.join(".state")).unwrap();

    let switched =
        model_switch::switch_model(&session, &session, "claude-opus-5-5", &lock).unwrap();

    assert_eq!(switched.provider, "anthropic");
    assert_eq!(switched.items_before, 5);
    assert_eq!(switched.items_after, 3);
    let config: Value =
        serde_json::from_slice(&fs::read(session.join("config.json")).unwrap()).unwrap();
    assert_eq!(config["provider"], "anthropic");
    assert_eq!(config["model"], "claude-opus-5-5");
    assert_eq!(config["api_base"], "http://127.0.0.1:4001");
    assert_eq!(config["api_key_env"], "GW_KEY");
    assert_eq!(config["auth"], "api_key");
    assert_eq!(config["accounts"]["gw-"], "team-a");

    let raw = fs::read(session.join("transcript.json")).unwrap();
    let value: Value = serde_json::from_slice(&raw).unwrap();
    let items = value["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(items[0]["role"], "user");
    assert_eq!(items[1]["role"], "assistant");
    let blocks = items[1]["content"].as_array().unwrap();
    assert!(
        blocks
            .iter()
            .any(|block| block["type"] == "tool_use" && block["id"] == "call_1")
    );
    assert_eq!(items[2]["role"], "user");
    assert_eq!(items[2]["content"][0]["type"], "tool_result");
    assert_eq!(items[2]["content"][0]["tool_use_id"], "call_1");
    assert!(!String::from_utf8_lossy(&raw).contains("encrypted_content"));
    let note = format!(
        "[harness] the person switched the model from gpt-6-astra to claude-opus-5-5. {} was converted to the \
         Anthropic Messages API format; earlier reasoning could not be carried over.",
        session.join("transcript.json").display()
    );
    assert_eq!(items[3], json!({"role": "system", "content": note}));
    assert_eq!(switched.note.as_deref(), Some(note.as_str()));

    let saved = transcript::read_edit(&session).unwrap().unwrap();
    assert_eq!(
        saved.fingerprint.unwrap().sha256,
        fs::read_to_string(session.join(".state/meta.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|meta| meta["transcript_sha"].as_str().map(str::to_owned))
            .unwrap()
    );
    assert_eq!(
        fs::read(session.join(".state/transcript.last_good.json")).unwrap(),
        raw
    );
    let event = history::journal(&session)
        .filter(|event| event.get("kind").and_then(Value::as_str) == Some("api_switch"))
        .last()
        .unwrap();
    assert_eq!(event["model"], "claude-opus-5-5");
    assert_eq!(event["before"], "openai-responses");
    assert_eq!(event["after"], "anthropic");
    assert_eq!(event["items_before"], 5);
    assert_eq!(event["items_after"], 3);
    let meta: Value =
        serde_json::from_slice(&fs::read(session.join(".state/meta.json")).unwrap()).unwrap();
    assert_eq!(meta["transcript_edit_pending"], false);
}

#[test]
fn a_failed_conversion_keeps_the_old_transcript_and_last_good_copy() {
    let (_root, session) = fixture();
    fs::write(session.join("transcript.json"), b"{not json").unwrap();
    fs::write(
        session.join(".state/transcript.last_good.json"),
        b"{\"items\":[]}",
    )
    .unwrap();
    let lock = session_lock::acquire(&session.join(".state")).unwrap();

    let result = model_switch::switch_model(&session, &session, "claude-opus-5-5", &lock);

    assert!(result.is_err());
    assert_eq!(
        fs::read(session.join("transcript.json")).unwrap(),
        b"{not json"
    );
    assert_eq!(
        fs::read(session.join(".state/transcript.last_good.json")).unwrap(),
        b"{\"items\":[]}"
    );
    let config: Value =
        serde_json::from_slice(&fs::read(session.join("config.json")).unwrap()).unwrap();
    assert_eq!(config["provider"], "openai-responses");
    assert!(
        !history::journal(&session)
            .any(|event| event.get("kind").and_then(Value::as_str) == Some("api_switch"))
    );
}

#[test]
fn a_fresh_session_switches_without_writing_an_empty_transcript() {
    let (_root, session) = fixture();
    let lock = session_lock::acquire(&session.join(".state")).unwrap();

    let switched =
        model_switch::switch_model(&session, &session, "claude-opus-5-5", &lock).unwrap();

    assert_eq!(switched.provider, "anthropic");
    assert!(!session.join("transcript.json").exists());
    assert!(!session.join(".state/transcript.last_good.json").exists());
    let config: Value =
        serde_json::from_slice(&fs::read(session.join("config.json")).unwrap()).unwrap();
    assert_eq!(config["provider"], "anthropic");
    assert_eq!(config["model"], "claude-opus-5-5");
    assert!(
        !history::journal(&session)
            .any(|event| event.get("kind").and_then(Value::as_str) == Some("api_switch"))
    );
}
