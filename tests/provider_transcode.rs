//! The six transcript directions from `providers.py`'s `convert`, checked against the legacy
//! golden transcript: mixed text/images, calls/results, sanitized Anthropic IDs and dropped
//! reasoning.

use freehand::runtime::providers::transcode::{
    ANTHROPIC, COPILOT, Format, OTHER_URL_IMAGE, RESPONSES, convert, convert_named,
};
use serde_json::{Value, json};

fn data_url(media: &str, data: &str) -> String {
    format!("data:{media};base64,{data}")
}

#[test]
fn the_legacy_round_trip_keeps_order_images_calls_and_results() {
    let image = data_url("image/png", "QUJD");
    let responses = vec![
        json!({"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": "look"},
            {"type": "input_image", "image_url": image},
        ]}),
        json!({"type": "reasoning", "id": "rs_1", "encrypted_content": "enc", "summary": []}),
        json!({"type": "message", "role": "assistant", "id": "msg_1",
            "content": [{"type": "output_text", "text": "Checking."}]}),
        json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "bash",
            "arguments": "{\"command\": \"ls\"}"}),
        json!({"type": "function_call_output", "call_id": "call_1",
            "output": "a.txt\n[exit 0, 0.0s]"}),
        json!({"type": "message", "role": "developer",
            "content": [{"type": "input_text", "text": "[harness] turn 1"}]}),
    ];
    let claude = convert(&responses, Format::Responses, Format::Anthropic);
    assert_eq!(
        claude,
        vec![
            json!({"role": "user", "content": [
                {"type": "text", "text": "look"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}},
            ]}),
            json!({"role": "assistant", "content": [
                {"type": "text", "text": "Checking."},
                {"type": "tool_use", "id": "call_1", "name": "bash", "input": {"command": "ls"}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "call_1", "content": "a.txt\n[exit 0, 0.0s]"},
            ]}),
            json!({"role": "system", "content": "[harness] turn 1"}),
        ]
    );

    let mut with_thinking = claude.clone();
    with_thinking[1]["content"].as_array_mut().unwrap().insert(
        0,
        json!({"type": "thinking", "thinking": "hmm", "signature": "sig"}),
    );
    let back = convert(&with_thinking, Format::Anthropic, Format::Responses);
    assert_eq!(
        back,
        vec![
            json!({"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "look"},
                {"type": "input_image", "image_url": image},
            ]}),
            json!({"type": "message", "role": "assistant",
                "content": [{"type": "output_text", "text": "Checking."}]}),
            json!({"type": "function_call", "call_id": "call_1", "name": "bash",
                "arguments": "{\"command\": \"ls\"}"}),
            json!({"type": "function_call_output", "call_id": "call_1",
                "output": "a.txt\n[exit 0, 0.0s]"}),
            json!({"type": "message", "role": "developer",
                "content": [{"type": "input_text", "text": "[harness] turn 1"}]}),
        ]
    );

    let chat = convert(&back, Format::Responses, Format::Chat);
    assert_eq!(
        chat,
        vec![
            json!({"role": "user", "content": [
                {"type": "text", "text": "look"},
                {"type": "image_url", "image_url": {"url": image}},
            ]}),
            json!({"role": "assistant", "content": "Checking.", "tool_calls": [
                {"id": "call_1", "type": "function",
                 "function": {"name": "bash", "arguments": "{\"command\": \"ls\"}"}},
            ]}),
            json!({"role": "tool", "tool_call_id": "call_1", "content": "a.txt\n[exit 0, 0.0s]"}),
            json!({"role": "user", "content": "[harness] turn 1"}),
        ]
    );
    assert_eq!(
        convert(&chat, Format::Chat, Format::Anthropic),
        vec![
            json!({"role": "user", "content": [
                {"type": "text", "text": "look"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}},
            ]}),
            json!({"role": "assistant", "content": [
                {"type": "text", "text": "Checking."},
                {"type": "tool_use", "id": "call_1", "name": "bash", "input": {"command": "ls"}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "call_1", "content": "a.txt\n[exit 0, 0.0s]"},
            ]}),
            json!({"role": "user", "content": [{"type": "text", "text": "[harness] turn 1"}]}),
        ]
    );
    assert_eq!(convert_named(&back, RESPONSES, "unknown"), None);
}

#[test]
fn anthropic_tool_ids_are_sanitized_once_and_reused_for_the_result() {
    let bad = format!("call_abc|item_xyz_{}", "0".repeat(80));
    let items = vec![
        json!({"type": "function_call", "call_id": bad, "name": "bash", "arguments": "{\"command\": \"pwd\"}"}),
        json!({"type": "function_call_output", "call_id": bad, "output": "/tmp"}),
    ];
    let claude = convert(&items, Format::Responses, Format::Anthropic);
    let id = claude[0]["content"][0]["id"].as_str().unwrap();
    assert!(id.chars().count() <= 64);
    assert!(!id.contains('|'));
    assert_eq!(claude[1]["content"][0]["tool_use_id"], id);
    assert!(id.starts_with("call_abc_item_xyz_"));
}

#[test]
fn thinking_and_reasoning_are_dropped_in_every_direction() {
    let responses = vec![
        json!({"type": "reasoning", "id": "rs", "encrypted_content": "enc"}),
        json!({"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": "done"}]}),
    ];
    let chat = convert(&responses, Format::Responses, Format::Chat);
    assert_eq!(chat, vec![json!({"role": "assistant", "content": "done"})]);
    let anthropic = vec![json!({"role": "assistant", "content": [
        {"type": "thinking", "thinking": "hmm", "signature": "sig"},
        {"type": "text", "text": "done"},
    ]})];
    assert_eq!(
        convert(&anthropic, Format::Anthropic, Format::Responses),
        vec![json!({"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": "done"}]})]
    );
}

#[test]
fn a_tool_result_with_an_image_leaves_the_text_then_a_user_image_message() {
    let claude = vec![
        json!({"role": "assistant", "content": [
            {"type": "text", "text": "Look:"},
            {"type": "tool_use", "id": "toolu_1", "name": "screenshot", "input": {}},
        ]}),
        json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "toolu_1", "content": [
                {"type": "text", "text": "captured"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}},
            ]},
        ]}),
    ];
    let responses = convert(&claude, Format::Anthropic, Format::Responses);
    assert_eq!(
        responses,
        vec![
            json!({"type": "message", "role": "assistant",
                "content": [{"type": "output_text", "text": "Look:"}]}),
            json!({"type": "function_call", "call_id": "toolu_1", "name": "screenshot",
                "arguments": "{}"}),
            json!({"type": "function_call_output", "call_id": "toolu_1", "output": "captured"}),
            json!({"type": "message", "role": "user", "content": [
                {"type": "input_image", "image_url": data_url("image/png", "QUJD")},
            ]}),
        ]
    );
}

#[test]
fn non_inline_images_keep_chat_urls_but_become_the_placeholder_for_anthropic() {
    let responses = vec![json!({"type": "message", "role": "user", "content": [
        {"type": "input_image", "image_url": "https://example.test/a.png"},
    ]})];
    let chat = convert(&responses, Format::Responses, Format::Chat);
    assert_eq!(
        chat,
        vec![json!({"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "https://example.test/a.png"}},
        ]})]
    );
    let anthropic = convert(&responses, Format::Responses, Format::Anthropic);
    assert_eq!(
        anthropic,
        vec![json!({"role": "user", "content": [{"type": "text", "text": OTHER_URL_IMAGE}]})]
    );
}

#[test]
fn chat_and_responses_tool_calls_keep_their_pairing_and_text_order() {
    let responses = vec![
        json!({"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": "first"}]}),
        json!({"type": "function_call", "call_id": "call_a", "name": "bash", "arguments": "{}"}),
        json!({"type": "function_call", "call_id": "call_b", "name": "read", "arguments": "{\"path\": \"x\"}"}),
        json!({"type": "function_call_output", "call_id": "call_a", "output": "one"}),
        json!({"type": "function_call_output", "call_id": "call_b", "output": "two"}),
    ];
    let chat = convert(&responses, Format::Responses, Format::Chat);
    assert_eq!(chat[0]["content"], "first");
    assert_eq!(chat[0]["tool_calls"].as_array().unwrap().len(), 2);
    assert_eq!(
        chat[1],
        json!({"role": "tool", "tool_call_id": "call_a", "content": "one"})
    );
    assert_eq!(
        chat[2],
        json!({"role": "tool", "tool_call_id": "call_b", "content": "two"})
    );
    let back = convert(&chat, Format::Chat, Format::Responses);
    assert_eq!(back[0]["content"][0]["text"], "first");
    assert_eq!(back[1]["call_id"], "call_a");
    assert_eq!(back[2]["call_id"], "call_b");
}

#[test]
fn identity_copilot_and_empty_content_keep_the_legacy_shapes() {
    let items = vec![json!({"role": "user", "content": "hello"})];
    assert_eq!(convert(&items, Format::Chat, Format::Chat), items);
    assert_eq!(convert(&items, Format::Copilot, Format::Copilot), items);
    for target in [Format::Chat, Format::Responses, Format::Anthropic] {
        let converted = convert(&items, Format::Copilot, target);
        assert_eq!(convert(&converted, target, Format::Copilot), items);
    }
    assert_eq!(
        convert_named(&items, COPILOT, ANTHROPIC),
        Some(convert(&items, Format::Copilot, Format::Anthropic))
    );
    assert_eq!(
        convert(&[], Format::Responses, Format::Anthropic),
        Vec::<Value>::new()
    );
    let empty = vec![json!({"role": "user", "content": []})];
    assert_eq!(
        convert(&empty, Format::Responses, Format::Chat),
        vec![json!({"role": "user", "content": ""})]
    );
}

#[test]
fn tool_input_json_uses_python_spacing_and_ascii_escapes() {
    let anthropic = vec![json!({"role": "assistant", "content": [
        {"type": "tool_use", "id": "t1", "name": "bash", "input": {"command": "ls", "note": "漢"}},
    ]})];
    let responses = convert(&anthropic, Format::Anthropic, Format::Responses);
    assert_eq!(
        responses[0]["arguments"],
        "{\"command\": \"ls\", \"note\": \"\\u6f22\"}"
    );
}
