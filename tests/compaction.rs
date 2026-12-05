//! Differential checks for the compaction port. Expected cuts, estimates and messages were read
//! from the Python 0.1.2 module on the same inputs; no model API or real profile is involved.

use std::collections::HashSet;
use std::path::Path;

use freehand::runtime::compaction::{self, PREFIX, SUFFIX};
use freehand::storage::transcript::Item;
use freehand::storage::{settings, transcript, write_private};
use serde_json::{Value, json};

fn object(value: Value) -> Item {
    value.as_object().expect("JSON object").clone()
}

fn user(text: impl Into<String>) -> Item {
    let text = text.into();
    object(json!({
        "type": "message",
        "role": "user",
        "content": [{"type": "input_text", "text": text}],
    }))
}

fn say(text: impl Into<String>) -> Item {
    let text = text.into();
    object(json!({
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}],
    }))
}

fn call(number: u8, command: &str) -> Item {
    object(json!({
        "type": "function_call",
        "call_id": format!("call_bash_{number}"),
        "name": "bash",
        "arguments": json!({"command": command}).to_string(),
    }))
}

fn output(number: u8, content: String) -> Item {
    object(json!({
        "type": "function_call_output",
        "call_id": format!("call_bash_{number}"),
        "output": content,
    }))
}

fn chat_user(text: impl Into<String>) -> Item {
    let text = text.into();
    object(json!({"role": "user", "content": text}))
}

fn chat_call(number: u8, command: &str) -> Item {
    object(json!({
        "role": "assistant",
        "content": "",
        "tool_calls": [{
            "id": format!("call_bash_{number}"),
            "type": "function",
            "function": {"name": "bash", "arguments": json!({"command": command}).to_string()},
        }],
    }))
}

fn chat_output(number: u8, content: &str) -> Item {
    object(json!({
        "role": "tool",
        "tool_call_id": format!("call_bash_{number}"),
        "content": content,
    }))
}

fn anthropic_user(text: impl Into<String>) -> Item {
    let text = text.into();
    object(json!({"role": "user", "content": [{"type": "text", "text": text}]}))
}

fn anthropic_assistant(text: impl Into<String>) -> Item {
    let text = text.into();
    object(json!({"role": "assistant", "content": [{"type": "text", "text": text}]}))
}

fn anthropic_call(number: u8, command: &str) -> Item {
    object(json!({
        "role": "assistant",
        "content": [{
            "type": "tool_use",
            "id": format!("call_bash_{number}"),
            "name": "bash",
            "input": {"command": command},
        }],
    }))
}

fn anthropic_output(number: u8, content: &str) -> Item {
    object(json!({
        "role": "user",
        "content": [{
            "type": "tool_result",
            "tool_use_id": format!("call_bash_{number}"),
            "content": content,
        }],
    }))
}

fn has_open_calls(items: &[Item]) -> bool {
    let mut pending: HashSet<Option<&str>> = HashSet::new();
    for item in items {
        let (calls, results) = compaction::calls_and_results(item);
        pending.extend(calls);
        for result in results {
            pending.remove(&result);
        }
    }
    !pending.is_empty()
}

fn contains(items: &[Item], needle: &str) -> bool {
    items.iter().any(|item| {
        serde_json::to_string(item)
            .expect("JSON item")
            .contains(needle)
    })
}

#[test]
fn settings_stay_opt_in_and_apply_the_active_provider_override() -> Result<(), String> {
    let empty = object(json!({}));
    assert_eq!(
        compaction::settings(&empty)?,
        object(json!({
            "enabled": false,
            "threshold_tokens": null,
            "reserve_tokens": 16384,
            "keep_recent_tokens": 20000,
        }))
    );
    assert_eq!(
        compaction::threshold(&empty, &compaction::settings(&empty)?),
        None
    );

    let windowed = object(json!({
        "context_window": 200000,
        "compaction": {"enabled": true},
    }));
    assert_eq!(
        compaction::threshold(&windowed, &compaction::settings(&windowed)?),
        Some(183616)
    );

    let mut override_cfg = object(json!({
        "context_window": 200000,
        "compaction": {
            "enabled": true,
            "threshold_tokens": 100000,
            "model_overrides": {
                "anthropic/my-model": {"threshold_tokens": 80000, "keep_recent_tokens": 12000},
            },
        },
    }));
    assert_eq!(
        compaction::threshold(&override_cfg, &compaction::settings(&override_cfg)?),
        Some(100000)
    );
    override_cfg.insert("provider".to_owned(), json!("anthropic"));
    override_cfg.insert("model".to_owned(), json!("my-model"));
    let resolved = compaction::settings(&override_cfg)?;
    assert_eq!(resolved["threshold_tokens"], 80000);
    assert_eq!(resolved["keep_recent_tokens"], 12000);
    assert_eq!(compaction::threshold(&override_cfg, &resolved), Some(80000));

    let explicit = object(json!({"compaction": {"threshold_tokens": 1000}}));
    assert_eq!(
        compaction::threshold(&explicit, &compaction::settings(&explicit)?),
        Some(1000)
    );

    // The window is bounded below at one token and a non-positive one is ignored.
    let tight = object(json!({"context_window": 100, "compaction": {"reserve_tokens": 1000}}));
    assert_eq!(
        compaction::threshold(&tight, &compaction::settings(&tight)?),
        Some(1)
    );
    for window in [
        json!(0),
        json!(-5),
        json!(200000.0),
        json!("200000"),
        json!(false),
    ] {
        let cfg = object(json!({"context_window": window}));
        assert_eq!(
            compaction::threshold(&cfg, &compaction::settings(&cfg)?),
            None,
            "{window}"
        );
    }
    // Python's `isinstance(window, int)` reads a boolean window as one token.
    let boolean_window = object(json!({"context_window": true}));
    assert_eq!(
        compaction::threshold(&boolean_window, &compaction::settings(&boolean_window)?),
        Some(1)
    );
    Ok(())
}

#[test]
fn invalid_settings_match_the_python_messages() {
    let cases = [
        (json!(true), "compaction must be a JSON object"),
        (json!("compaction"), "compaction must be a JSON object"),
        (json!([]), "compaction must be a JSON object"),
        (
            json!({"enabled": "true"}),
            "compaction.enabled must be true or false",
        ),
        (
            json!({"threshold_tokens": 0}),
            "compaction.threshold_tokens must be a positive safe integer",
        ),
        (
            json!({"keep_recent_tokens": -1}),
            "compaction.keep_recent_tokens must be a non-negative safe integer",
        ),
        (
            json!({"reserve_tokens": true}),
            "compaction.reserve_tokens must be a non-negative safe integer",
        ),
        (
            json!({"threshold_tokens": 1.5}),
            "compaction.threshold_tokens must be a positive safe integer",
        ),
        (
            json!({"threshold_tokens": 9007199254740992_i64}),
            "compaction.threshold_tokens must be a positive safe integer",
        ),
        (
            json!({"model_overrides": []}),
            "compaction.model_overrides must be an object",
        ),
        (
            json!({"model_overrides": {"bad": {}}}),
            "compaction.model_overrides uses provider/model keys and object values",
        ),
        (
            json!({"model_overrides": {"p/m": {"enabled": false}}}),
            "model compaction overrides only accept token budgets",
        ),
        (json!({"typo": 1}), "unknown compaction setting"),
        (
            json!({"model_overrides": {"p/m": {"threshold_tokens": 0}}}),
            "compaction.threshold_tokens must be a positive safe integer",
        ),
        (
            json!({"model_overrides": {"p": {"threshold_tokens": 1}}}),
            "compaction.model_overrides uses provider/model keys and object values",
        ),
        (
            json!({"model_overrides": {"p/m": []}}),
            "compaction.model_overrides uses provider/model keys and object values",
        ),
        (
            json!({"model_overrides": {"p/m": {"reserve_tokens": -1}}}),
            "compaction.reserve_tokens must be a non-negative safe integer",
        ),
    ];
    for (value, message) in cases {
        assert_eq!(
            compaction::validate(Some(&value)).unwrap_err(),
            message,
            "{value}"
        );
    }
    for value in [
        Value::Null,
        json!({}),
        json!({"enabled": false}),
        json!({"threshold_tokens": null}),
        json!({"threshold_tokens": 9007199254740991_i64}),
        json!({"model_overrides": {}}),
        json!({"model_overrides": {"p/m": {"keep_recent_tokens": 0}}}),
    ] {
        assert_eq!(
            compaction::validate(Some(&value)).unwrap(),
            value.as_object().cloned().unwrap_or_default(),
            "{value}"
        );
    }
    assert!(compaction::validate(None).unwrap().is_empty());
    assert_eq!(
        compaction::settings(&object(json!({"compaction": {"typo": 1}}))).unwrap_err(),
        "unknown compaction setting"
    );
}

#[test]
fn settings_read_surfaces_the_exact_compaction_message() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    write_private(
        &settings::path(home.path()),
        br#"{"compaction":{"threshold_tokens":0}}"#,
    )?;
    let error = settings::read(home.path()).unwrap_err();
    assert!(matches!(error, settings::Error::Validation { .. }));
    assert_eq!(
        error.to_string(),
        format!(
            "{}: compaction.threshold_tokens must be a positive safe integer",
            settings::path(home.path()).display()
        )
    );

    write_private(&settings::path(home.path()), br#"{"compaction":null}"#)?;
    let data = settings::read(home.path())?;
    assert_eq!(data["compaction"], Value::Null);
    Ok(())
}

#[test]
fn estimate_counts_characters_and_keeps_the_python_image_budget() {
    let cases = [
        (json!("abc"), 1),
        (json!("abcd"), 1),
        (json!("abcde"), 2),
        (json!("тёмная"), 2),
        (json!("😀😀"), 1),
        (json!(["ab", "cd"]), 1),
        (
            json!({"type": "image", "source": {"data": "x".repeat(10000)}}),
            1200,
        ),
        (
            json!({
                "id": "x".repeat(100),
                "signature": "y".repeat(100),
                "encrypted_content": "z".repeat(100),
                "thought_signature": "w".repeat(100),
                "text": "abcd",
            }),
            1,
        ),
        (
            json!({
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "hello"}],
            }),
            7,
        ),
        (
            json!({
                "type": "function_call",
                "call_id": "call_1",
                "name": "bash",
                "arguments": "{}",
            }),
            7,
        ),
        (json!(5), 0),
        (json!(true), 0),
        (Value::Null, 0),
        (json!({}), 0),
    ];
    for (value, expected) in cases {
        assert_eq!(compaction::estimate(&value), expected, "{value}");
    }

    assert_eq!(compaction::text(None), "");
    assert_eq!(compaction::text(Some(&json!(5))), "");
    assert_eq!(compaction::text(Some(&json!("hi"))), "hi");
    assert_eq!(
        compaction::text(Some(&json!([
            {"type": "input_text", "text": "a"},
            {"type": "output_text", "text": "b"},
            {"type": "text", "text": "c"},
            {"type": "summary_text", "text": "no"},
            {"text": "t"},
        ]))),
        "abc"
    );
}

#[test]
fn calls_and_results_reads_every_native_shape_and_user_starts_exclude_results() {
    let responses_call = call(1, "cat file");
    assert_eq!(
        compaction::calls_and_results(&responses_call),
        (vec![Some("call_bash_1")], vec![])
    );
    assert_eq!(
        compaction::calls_and_results(&output(1, "done".to_owned())),
        (vec![], vec![Some("call_bash_1")])
    );
    assert_eq!(
        compaction::calls_and_results(&chat_call(1, "cat file")),
        (vec![Some("call_bash_1")], vec![])
    );
    assert_eq!(
        compaction::calls_and_results(&chat_output(1, "done")),
        (vec![], vec![Some("call_bash_1")])
    );
    assert_eq!(
        compaction::calls_and_results(&anthropic_call(1, "cat file")),
        (vec![Some("call_bash_1")], vec![])
    );
    assert_eq!(
        compaction::calls_and_results(&anthropic_output(1, "done")),
        (vec![], vec![Some("call_bash_1")])
    );
    assert_eq!(
        compaction::calls_and_results(&object(json!({"type": "function_call"}))),
        (vec![None], vec![])
    );

    assert!(compaction::user_start(&user("hello")));
    assert!(compaction::user_start(&object(json!({"role": "user"}))));
    assert!(!compaction::user_start(&user("[harness] note")));
    assert!(!compaction::user_start(&user(format!(
        "{PREFIX}old{SUFFIX}"
    ))));
    assert!(!compaction::user_start(&object(json!({
        "role": "user",
        "content": [{"type": "tool_result", "tool_use_id": "call_1"}],
    }))));
    assert!(!compaction::user_start(&say("assistant")));
    assert!(!compaction::user_start(&object(
        json!({"role": "developer"})
    )));
}

#[test]
fn a_split_turn_keeps_native_reasoning_and_closed_tool_pairs() {
    let items = vec![
        user("earlier task"),
        say("earlier answer"),
        user("current task"),
        object(json!({
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": "private thought"}],
            "encrypted_content": "do not summarize",
        })),
        call(1, "cat file"),
        output(1, "a".repeat(12000)),
        object(json!({"type": "reasoning", "summary": [], "encrypted_content": "recent thought"})),
        call(2, "echo next"),
        output(2, "b".repeat(1200)),
    ];
    let plan = compaction::prepare(&items, 200).expect("split is possible");
    assert_eq!(plan.cut, 6);
    assert_eq!(plan.history, &items[0..2]);
    assert_eq!(plan.prefix, &items[2..6]);
    assert_eq!(plan.kept, &items[6..]);
    assert!(std::ptr::eq(plan.kept.as_ptr(), items[6..].as_ptr()));
    assert!(plan.previous.is_empty());
    assert!(!has_open_calls(plan.prefix));
    assert!(!has_open_calls(plan.kept));
    assert!(contains(plan.prefix, "cat file"));
    assert!(contains(plan.prefix, &"a".repeat(12000)));
    assert!(contains(plan.kept, "echo next"));
    assert!(contains(plan.kept, &"b".repeat(1200)));

    let chat = vec![
        chat_user("earlier task"),
        object(json!({"role": "assistant", "content": "earlier answer"})),
        chat_user("current task"),
        chat_call(1, "cat file"),
        chat_output(1, &"a".repeat(12000)),
        chat_call(2, "echo next"),
        chat_output(2, &"b".repeat(1200)),
    ];
    let plan = compaction::prepare(&chat, 200).expect("split is possible");
    assert_eq!(plan.cut, 5);
    assert_eq!(plan.history, &chat[0..2]);
    assert_eq!(plan.prefix, &chat[2..5]);
    assert_eq!(plan.kept, &chat[5..]);
    assert!(!has_open_calls(plan.prefix));
    assert!(!has_open_calls(plan.kept));
    assert!(contains(plan.prefix, "cat file"));
    assert!(contains(plan.kept, "echo next"));

    let anthropic = vec![
        anthropic_user("earlier task"),
        anthropic_assistant("earlier answer"),
        anthropic_user("current task"),
        anthropic_call(1, "cat file"),
        anthropic_output(1, &"a".repeat(12000)),
        anthropic_call(2, "echo next"),
        anthropic_output(2, &"b".repeat(1200)),
    ];
    let plan = compaction::prepare(&anthropic, 200).expect("split is possible");
    assert_eq!(plan.cut, 5);
    assert_eq!(plan.history, &anthropic[0..2]);
    assert_eq!(plan.prefix, &anthropic[2..5]);
    assert_eq!(plan.kept, &anthropic[5..]);
    assert!(!has_open_calls(plan.prefix));
    assert!(!has_open_calls(plan.kept));
    assert!(contains(plan.prefix, "cat file"));
    assert!(contains(plan.kept, "echo next"));
}

#[test]
fn a_previous_summary_is_stripped_and_its_unfinished_turn_splits() {
    let items = vec![
        user(format!("{PREFIX}previous checkpoint{SUFFIX}")),
        user("old request"),
        say("old answer"),
        user("current request"),
        call(1, "cat log"),
        output(1, "a".repeat(14000)),
        call(2, "tail log"),
        output(2, "b".repeat(1200)),
    ];
    let plan = compaction::prepare(&items, 200).expect("splittable");
    assert_eq!(plan.cut, 6);
    assert_eq!(plan.previous, "previous checkpoint");
    assert_eq!(plan.history, &items[1..3]);
    assert_eq!(plan.prefix, &items[3..6]);
    assert_eq!(plan.kept, &items[6..]);
    assert!(!has_open_calls(plan.prefix));
    assert!(!has_open_calls(plan.kept));
    assert!(contains(plan.history, "old request"));
    assert!(contains(plan.prefix, "current request"));

    // Both wrapper ends are required before the first item stops being ordinary history.
    let unclosed = vec![user(format!("{PREFIX}checkpoint")), user("next")];
    let plan = compaction::prepare(&unclosed, 0).expect("a later user turn is removable");
    assert_eq!(plan.cut, 1);
    assert!(plan.previous.is_empty());
}

#[test]
fn parallel_calls_are_never_cut_between_results() {
    fn check(items: &[Item], cut: usize, prefix: usize, kept: usize) {
        let plan = compaction::prepare(items, 200).expect("splittable");
        assert_eq!(plan.cut, cut);
        assert_eq!(plan.prefix.len(), prefix);
        assert_eq!(plan.kept.len(), kept);
        assert!(!has_open_calls(plan.prefix));
        assert!(!has_open_calls(plan.kept));
        assert!(contains(plan.kept, "first"));
        assert!(contains(plan.kept, "second"));
        assert!(contains(plan.kept, &"a".repeat(2000)));
        assert!(contains(plan.kept, &"b".repeat(1200)));
    }

    let responses = vec![
        user("old user x".to_owned() + &"x".repeat(12000)),
        say("old answer"),
        user("new task"),
        call(1, "first"),
        call(2, "second"),
        output(1, "a".repeat(4000)),
        output(2, "b".repeat(1200)),
    ];
    check(&responses, 3, 1, 4);

    let chat = vec![
        chat_user("old user x".to_owned() + &"x".repeat(12000)),
        object(json!({"role": "assistant", "content": "old answer"})),
        chat_user("new task"),
        chat_call(1, "first"),
        chat_call(2, "second"),
        chat_output(1, &"a".repeat(4000)),
        chat_output(2, &"b".repeat(1200)),
    ];
    check(&chat, 3, 1, 4);

    let anthropic = vec![
        anthropic_user("old user x".to_owned() + &"x".repeat(12000)),
        anthropic_assistant("old answer"),
        anthropic_user("new task"),
        anthropic_call(1, "first"),
        anthropic_call(2, "second"),
        anthropic_output(1, &"a".repeat(4000)),
        anthropic_output(2, &"b".repeat(1200)),
    ];
    check(&anthropic, 3, 1, 4);
}

#[test]
fn prepare_refuses_open_pairs_unsplittable_history_and_a_fitting_tail() {
    let unfinished = vec![user("old"), call(1, "long task")];
    assert!(compaction::prepare(&unfinished, 0).is_none());
    assert!(compaction::prepare(&[user("x".repeat(10000))], 200).is_none());
    assert!(compaction::prepare(&[], 0).is_none());

    let fitting = vec![user("old request"), say("answer"), user("new request")];
    assert!(compaction::prepare(&fitting, 1_000_000).is_none());
}

#[test]
fn overflow_classifies_context_limits_but_not_rate_limit_or_network_failures() {
    let cases = [
        (Some(400), None, "maximum context length exceeded", true),
        (Some(400), None, "prompt is too long", true),
        (
            Some(400),
            None,
            "input token count exceeds the maximum",
            true,
        ),
        (Some(400), None, "exceeds the available context size", true),
        (Some(413), None, "", true),
        (
            Some(200),
            None,
            "invalid_request_error: context_length_exceeded",
            true,
        ),
        (Some(0), Some("context_length_exceeded"), "unusable", true),
        (Some(400), None, "maximum prompt length exceeded", true),
        (Some(400), None, "reduce the length of the messages", true),
        (Some(400), None, "exceeded model token limit", true),
        (Some(400), None, "context window exceeds", true),
        (Some(400), None, "exceeds the model context length", true),
        (Some(400), None, "Prompt IS too long", true),
        (Some(400), None, "CONTEXT_WINDOW LIMIT", true),
        (
            Some(400),
            None,
            "this model's maximum context length is 8192 tokens. However your messages resulted in 10000 tokens",
            true,
        ),
        (
            Some(400),
            None,
            "Input token count (10000) exceeds the maximum",
            true,
        ),
        (
            Some(400),
            None,
            "Error code: 400 - {'error': {'message': 'context_length_exceeded', 'type': 'invalid_request_error'}}",
            true,
        ),
        (Some(400), None, "prompt too long", true),
        (
            Some(429),
            None,
            "rate limit: input token count exceeds the maximum",
            false,
        ),
        (Some(413), None, "rate limit exceeded", false),
        (Some(413), None, "Throttled", false),
        (Some(400), None, "too many requests", false),
        (None, None, "connection reset by peer", false),
        (Some(0), None, "connection reset by peer", false),
        (Some(503), None, "service unavailable", false),
        (Some(400), None, "invalid api key", false),
        (Some(400), None, "request too large", false),
        (Some(400), None, "bad request", false),
    ];
    for (status, code, body, expected) in cases {
        assert_eq!(
            compaction::overflow(status, code, body),
            expected,
            "{status:?} {code:?} {body}"
        );
    }
}

#[test]
fn the_legacy_transcript_uses_the_same_cut_and_estimates_as_python()
-> Result<(), Box<dyn std::error::Error>> {
    let session = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/legacy_profile/home/sessions/20260101-000000-abc123");
    let items = transcript::read_edit(&session)?
        .expect("fixture transcript")
        .items;
    let estimates: Vec<u64> = items.iter().map(compaction::estimate_item).collect();
    assert_eq!(estimates, vec![88, 3, 23, 12, 30, 3, 12, 31]);

    let plan = compaction::prepare(&items, 0).expect("known cut");
    assert_eq!(plan.cut, 5);
    assert_eq!(plan.previous, "");
    assert!(plan.history.is_empty());
    assert_eq!(plan.prefix, &items[0..5]);
    assert_eq!(plan.kept, &items[5..]);
    assert!(!has_open_calls(plan.prefix));
    assert!(!has_open_calls(plan.kept));
    assert!(contains(plan.prefix, "call_bash_1"));
    assert_eq!(plan.kept[0]["type"], "reasoning");
    assert_eq!(plan.kept[1]["content"][0]["text"], "Recorded the note.");

    assert!(compaction::prepare(&items, 200).is_none());
    Ok(())
}

#[test]
fn summary_serialization_and_prompt_match_the_python_original() {
    let items = vec![
        user("First task"),
        say("First answer"),
        object(json!({
            "type": "function_call",
            "call_id": "call_1",
            "name": "bash",
            "arguments": r#"{"command": "ls"}"#,
        })),
        object(json!({
            "type": "function_call_output",
            "call_id": "call_1",
            "output": "ok",
        })),
    ];
    let serialized = concat!(
        "[User]: First task\n\n",
        "[Assistant]: First answer\n\n",
        "[Assistant tool call]: bash({\"command\": \"ls\"})\n\n",
        "[Tool result]: ok",
    );
    assert_eq!(
        compaction::serialize(&items, "openai-responses"),
        serialized
    );
    assert_eq!(
        compaction::prompt(&items, "openai-responses", "", false),
        format!(
            "<conversation>\n{serialized}\n</conversation>\n\n{}",
            compaction::FORMAT
        )
    );
    assert_eq!(
        compaction::prompt(&items, "openai-responses", "Earlier summary", true),
        format!(
            "<conversation>\n{serialized}\n</conversation>\n\n\
             <previous-summary>\nEarlier summary\n</previous-summary>\n\n{}",
            compaction::SPLIT_FORMAT
        )
    );

    let chat = vec![
        chat_user("Chat task"),
        object(json!({
            "role": "assistant",
            "content": "Working",
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {"name": "bash", "arguments": r#"{"command": "pwd"}"#},
            }],
        })),
        chat_output(1, "/tmp"),
    ];
    let anthropic = vec![
        anthropic_user("Anthropic task"),
        object(json!({
            "role": "assistant",
            "content": [
                {"type": "text", "text": "Working"},
                {"type": "tool_use", "id": "toolu_1", "name": "bash", "input": {"command": "pwd"}},
            ],
        })),
        anthropic_output(1, "/tmp"),
    ];
    let expected = concat!(
        "[User]: Chat task\n\n",
        "[Assistant]: Working\n\n",
        "[Assistant tool call]: bash({\"command\": \"pwd\"})\n\n",
        "[Tool result]: /tmp",
    );
    assert_eq!(compaction::serialize(&chat, "openai-chat"), expected);
    assert_eq!(
        compaction::serialize(&anthropic, "anthropic"),
        expected.replace("Chat task", "Anthropic task")
    );
}

#[test]
fn fingerprint_and_context_checkpoint_match_python() {
    let items = vec![
        user("First task"),
        say("First answer"),
        object(json!({
            "type": "function_call",
            "call_id": "call_1",
            "name": "bash",
            "arguments": r#"{"command": "ls"}"#,
        })),
        object(json!({
            "type": "function_call_output",
            "call_id": "call_1",
            "output": "ok",
        })),
    ];
    assert_eq!(
        compaction::fingerprint(&Value::Array(
            items.iter().cloned().map(Value::Object).collect()
        )),
        "a6a11efa3bee6e194cc02c4d3eb66dc126fd7e24426811a56b5ed70583ca948b"
    );

    let checkpoint = compaction::usage_checkpoint(
        "fixture-model",
        "openai-responses",
        "Fixture prompt",
        &[],
        &items,
    );
    assert_eq!(checkpoint["count"], json!(items.len()));
    assert_eq!(
        checkpoint["prefix"],
        "a6a11efa3bee6e194cc02c4d3eb66dc126fd7e24426811a56b5ed70583ca948b"
    );
    let mut tokens = checkpoint.clone();
    tokens.insert("tokens".to_owned(), json!(100));
    assert_eq!(
        compaction::context_tokens(
            "fixture-model",
            "openai-responses",
            "Fixture prompt",
            &[],
            &items,
            Some(&tokens),
        ),
        100
    );
    let mut extended = items.clone();
    extended.push(user("Second task"));
    assert_eq!(
        compaction::context_tokens(
            "fixture-model",
            "openai-responses",
            "Fixture prompt",
            &[],
            &extended,
            Some(&tokens),
        ),
        100 + compaction::estimate_item(extended.last().expect("new item"))
    );
    assert_eq!(
        compaction::context_tokens(
            "fixture-model",
            "openai-responses",
            "Other prompt",
            &[],
            &items,
            Some(&tokens),
        ),
        compaction::estimate_text("Other prompt") + compaction::estimate_items(&items)
    );
}
