use std::borrow::Cow;
use std::io;

use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

use super::{deployment, truthy};
use crate::storage::transcript::Item;

/// The session's borrowed request inputs; `model` is the configured name before gateway routing.
pub struct Context<'a> {
    pub model: &'a str,
    pub instructions: &'a str,
    pub items: &'a [Item],
    pub tools: &'a [Value],
    pub session_id: &'a str,
}

#[derive(Serialize)]
pub struct Request<'a> {
    model: Cow<'a, str>,
    instructions: &'a str,
    input: Input<'a>,
    tools: &'a [Value],
    parallel_tool_calls: bool,
    reasoning: Reasoning<'a>,
    store: bool,
    include: [&'static str; 1],
    pub stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<i64>,
}

/// The Responses HTTP body. ChatGPT sign-in requires streaming and rejects a max-output override.
pub fn body<'a>(
    config: &'a Map<String, Value>,
    context: Context<'a>,
    chatgpt: bool,
) -> io::Result<Request<'a>> {
    let max_output_tokens = if chatgpt {
        None
    } else {
        config
            .get("max_output_tokens")
            .filter(|value| truthy(value))
            .map(output_limit)
            .transpose()?
    };
    Ok(Request {
        model: deployment(context.model, config.get("accounts")),
        instructions: context.instructions,
        input: Input(context.items),
        tools: context.tools,
        parallel_tool_calls: config.get("parallel_tool_calls").is_none_or(truthy),
        reasoning: Reasoning {
            effort: config.get("reasoning_effort").filter(|value| truthy(value)),
            summary: config
                .get("reasoning_summary")
                .filter(|value| truthy(value)),
        },
        store: false,
        include: ["reasoning.encrypted_content"],
        stream: chatgpt || config.get("stream").is_none_or(truthy),
        service_tier: config.get("service_tier").filter(|value| !value.is_null()),
        prompt_cache_key: config
            .get("prompt_cache_key")
            .is_none_or(truthy)
            .then_some(context.session_id),
        max_output_tokens,
    })
}

pub(super) fn output_limit(value: &Value) -> io::Result<i64> {
    let integer = match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|n| n as i64)),
        Value::String(number) => number.trim().parse().ok(),
        Value::Bool(flag) => Some(i64::from(*flag)),
        _ => None,
    };
    integer.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "max_output_tokens must be an integer",
        )
    })
}

struct Reasoning<'a> {
    effort: Option<&'a Value>,
    summary: Option<&'a Value>,
}

impl Serialize for Reasoning<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1 + usize::from(self.summary.is_some())))?;
        match self.effort {
            Some(effort) => map.serialize_entry("effort", effort)?,
            None => map.serialize_entry("effort", "medium")?,
        }
        if let Some(summary) = self.summary {
            map.serialize_entry("summary", summary)?;
        }
        map.end()
    }
}

struct Input<'a>(&'a [Item]);

impl Serialize for Input<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        for item in self.0 {
            let kind = item.get("type").and_then(Value::as_str);
            if kind == Some("reasoning") && !item.get("encrypted_content").is_some_and(truthy) {
                // Unsigned reasoning stays in the editable transcript, not in a stateless request.
                continue;
            }
            if matches!(kind, Some("message" | "reasoning" | "function_call"))
                && item.contains_key("id")
            {
                seq.serialize_element(&WithoutId(item))?;
            } else {
                seq.serialize_element(item)?;
            }
        }
        seq.end()
    }
}

struct WithoutId<'a>(&'a Item);

impl Serialize for WithoutId<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len() - 1))?;
        for (key, value) in self.0 {
            if key != "id" {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_matches_the_python_capture_for_each_turn_in_the_fixture()
    -> Result<(), Box<dyn std::error::Error>> {
        let expected: Vec<Value> = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/legacy_profile/cli/provider_requests.json"
        )))?;
        let config = json!({"reasoning_effort": "high"});
        for old in expected {
            let items = serde_json::from_value::<Vec<Item>>(old["input"].clone())?;
            let request = body(
                config.as_object().unwrap(),
                Context {
                    model: old["model"].as_str().unwrap(),
                    instructions: old["instructions"].as_str().unwrap(),
                    items: &items,
                    tools: old["tools"].as_array().unwrap(),
                    session_id: old["prompt_cache_key"].as_str().unwrap(),
                },
                false,
            )?;
            assert_eq!(serde_json::to_value(request)?, old);
        }
        Ok(())
    }

    #[test]
    fn reason_and_id_filtering_does_not_change_the_transcript()
    -> Result<(), Box<dyn std::error::Error>> {
        let items: Vec<Item> = serde_json::from_value(json!([
            {"type": "reasoning", "id": "unsigned", "summary": []},
            {"type": "reasoning", "id": "signed", "encrypted_content": "ciphertext"},
            {"type": "message", "id": "server-msg", "role": "assistant", "content": []},
            {"type": "function_call", "id": "server-call", "call_id": "same"},
            {"type": "function_call_output", "id": "left-alone", "call_id": "same", "output": "ok"}
        ]))?;
        let wire = serde_json::to_value(body(
            &Map::new(),
            Context {
                model: "local-test",
                instructions: "test",
                items: &items,
                tools: &[],
                session_id: "fixture",
            },
            false,
        )?)?;
        assert_eq!(
            wire["input"],
            json!([
                {"type": "reasoning", "encrypted_content": "ciphertext"},
                {"type": "message", "role": "assistant", "content": []},
                {"type": "function_call", "call_id": "same"},
                {"type": "function_call_output", "id": "left-alone", "call_id": "same", "output": "ok"}
            ])
        );
        assert_eq!(items[0]["id"], "unsigned");
        assert_eq!(items[1]["id"], "signed");
        Ok(())
    }

    #[test]
    fn signed_in_requests_force_streaming_and_leave_out_the_output_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        let config = json!({
            "stream": false, "max_output_tokens": "40", "prompt_cache_key": false,
            "parallel_tool_calls": false, "reasoning_summary": "auto", "service_tier": "flex"
        });
        for chatgpt in [false, true] {
            let wire = serde_json::to_value(body(
                config.as_object().unwrap(),
                Context {
                    model: "local-test",
                    instructions: "test",
                    items: &[],
                    tools: &[],
                    session_id: "fixture",
                },
                chatgpt,
            )?)?;
            assert_eq!(wire["stream"], chatgpt);
            assert_eq!(wire["parallel_tool_calls"], false);
            assert_eq!(
                wire["reasoning"],
                json!({"effort": "medium", "summary": "auto"})
            );
            assert_eq!(wire["service_tier"], "flex");
            if chatgpt {
                assert!(wire.get("max_output_tokens").is_none());
            } else {
                assert_eq!(wire["max_output_tokens"], 40);
            }
            assert!(wire.get("prompt_cache_key").is_none());
        }
        Ok(())
    }

    #[test]
    fn request_uses_the_first_configured_gateway_account_not_sorted_prefix_order()
    -> Result<(), Box<dyn std::error::Error>> {
        for (config, expected) in [
            (
                r#"{"accounts":{"gw-pro-":"preferred","gw-":"fallback"}}"#,
                "gw-pro/model@preferred",
            ),
            (
                r#"{"accounts":{"gw-":"fallback","gw-pro-":"preferred"}}"#,
                "gw/pro-model@fallback",
            ),
        ] {
            let config: Map<String, Value> = serde_json::from_str(config)?;
            let request = body(
                &config,
                Context {
                    model: "gw-pro-model",
                    instructions: "test",
                    items: &[],
                    tools: &[],
                    session_id: "fixture",
                },
                false,
            )?;
            assert_eq!(serde_json::to_value(request)?["model"], expected);
        }
        Ok(())
    }
}
