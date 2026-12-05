//! The page's live transcript: server events in, the folded conversation out.
//!
//! [`Transcript`] owns one [`Conversation`] and draws it into `#log`. It is the WebAssembly seam for
//! the page's `showEvent`, `drawHistory` and their DOM nodes; the page keeps the SSE transport and
//! the controls outside the transcript.

use serde_json::Value;
use wasm_bindgen::prelude::*;
use web_sys::Element;

use crate::conversation::{Args, Conversation, Event, Markup, render_with};

/// Reuses the page's Markdown renderer, which keeps images, code toolbars and focus while text grows.
struct PageMarkup;

impl Markup for PageMarkup {
    fn draw(&self, node: &Element, source: &str) -> Result<(), JsValue> {
        let global = js_sys::global();
        if let Some(function) =
            js_sys::Reflect::get(&global, &JsValue::from_str("freehandRenderMarkdown"))
                .ok()
                .and_then(|value| value.dyn_into::<js_sys::Function>().ok())
        {
            function.call2(&JsValue::NULL, node.as_ref(), &JsValue::from_str(source))?;
        } else {
            node.set_inner_html(&crate::markdown::markdown(source));
        }
        Ok(())
    }
}

/// The transcript bound to the page's `#log`.
#[wasm_bindgen]
pub struct Transcript {
    log: Element,
    conversation: Conversation,
    session: Option<String>,
}

#[wasm_bindgen]
impl Transcript {
    #[wasm_bindgen(constructor)]
    pub fn new(log: Element) -> Transcript {
        Transcript {
            log,
            conversation: Conversation::new(),
            session: None,
        }
    }

    pub fn set_session(&mut self, session: Option<String>) {
        self.session = session;
    }

    /// Replays the session snapshot; `busy` keeps its running turn open for live events.
    pub fn replay(&mut self, events: JsValue, busy: bool) -> Result<(), JsValue> {
        let events = events_from_js(events, self.session.as_deref())?;
        self.conversation = if busy {
            Conversation::replay_open(events)
        } else {
            Conversation::replay(events)
        };
        if busy {
            self.conversation.begin_live();
        }
        self.render()
    }

    /// Applies one live server event.
    pub fn apply(&mut self, event: JsValue, now_ms: f64) -> Result<(), JsValue> {
        let value = json_from_js(event)?;
        if let Some(event) = event_from_value(&value, self.session.as_deref()) {
            self.conversation.apply(event, now_ms as i64);
        }
        self.render()
    }

    pub fn finish(&mut self) -> Result<(), JsValue> {
        self.conversation.finish();
        self.render()
    }

    /// Drops every transcript node the model owns, leaving the welcome or page-owned nodes alone.
    pub fn clear(&mut self) -> Result<(), JsValue> {
        self.conversation = Conversation::new();
        self.render()
    }

    pub fn render(&mut self) -> Result<(), JsValue> {
        render_with(&self.conversation, &self.log, &PageMarkup)
    }

    pub fn is_empty(&self) -> bool {
        self.conversation.items().is_empty()
    }

    pub fn turn_count(&self) -> usize {
        self.conversation.turns().len()
    }
}

fn json_from_js(value: JsValue) -> Result<Value, JsValue> {
    let text = js_sys::JSON::stringify(&value)?
        .as_string()
        .ok_or_else(|| JsValue::from_str("the transcript event is not JSON"))?;
    serde_json::from_str(&text).map_err(|error| JsValue::from_str(&error.to_string()))
}

fn events_from_js(value: JsValue, session: Option<&str>) -> Result<Vec<Event>, JsValue> {
    let value = json_from_js(value)?;
    let list = value.as_array().cloned().unwrap_or_else(|| vec![value]);
    Ok(list
        .iter()
        .filter_map(|value| event_from_value(value, session))
        .collect())
}

fn string(value: &Value, field: &str) -> String {
    value
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn bool(value: &Value, field: &str) -> bool {
    value.get(field).and_then(Value::as_bool).unwrap_or(false)
}

fn integer(value: &Value, field: &str) -> Option<i64> {
    value.get(field).and_then(|value| {
        value
            .as_i64()
            .or_else(|| value.as_u64().and_then(|n| i64::try_from(n).ok()))
            .or_else(|| value.as_f64().map(|n| n as i64))
    })
}

fn number(value: &Value, field: &str) -> i64 {
    integer(value, field).unwrap_or(0)
}

fn args(value: &Value) -> Args {
    let Some(args) = value.get("args") else {
        return Args::Raw("{}".to_owned());
    };
    if let Some(command) = args.get("command").and_then(Value::as_str) {
        Args::described(
            command,
            args.get("description")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )
    } else {
        Args::Raw(serde_json::to_string(args).unwrap_or_else(|_| "{}".to_owned()))
    }
}

fn pictures(value: &Value, session: Option<&str>) -> Vec<String> {
    let direct: Vec<String> = value
        .get("pics")
        .and_then(Value::as_array)
        .map(|pics| {
            pics.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if !direct.is_empty() {
        return direct;
    }
    value
        .get("pictures")
        .and_then(Value::as_array)
        .map(|pictures| {
            pictures
                .iter()
                .filter_map(Value::as_str)
                .map(|name| match session {
                    Some(session) => format!("/api/sessions/{session}/images/{name}"),
                    None => name.to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn image_count(value: &Value) -> usize {
    value
        .get("images")
        .and_then(|images| {
            images
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .or_else(|| images.as_array().map(Vec::len))
        })
        .unwrap_or(0)
}

fn change_counts(value: &Value) -> (usize, i64, i64) {
    let Some(files) = value.get("files").and_then(Value::as_array) else {
        return (
            value
                .get("files")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(0),
            number(value, "added"),
            number(value, "deleted"),
        );
    };
    let added = files.iter().map(|file| number(file, "added")).sum::<i64>();
    let deleted = files
        .iter()
        .map(|file| number(file, "deleted"))
        .sum::<i64>();
    (files.len(), added, deleted)
}

fn event_from_value(value: &Value, session: Option<&str>) -> Option<Event> {
    Some(match value.get("type")?.as_str()? {
        "user" => Event::User {
            n: integer(value, "n").and_then(|n| usize::try_from(n).ok()),
            at: integer(value, "at"),
            text: string(value, "text"),
            queued: bool(value, "queued"),
            images: image_count(value),
            pics: pictures(value, session),
        },
        "assistant" => Event::Assistant {
            at: integer(value, "at"),
            text: string(value, "text"),
            cut: bool(value, "cut"),
        },
        "text" => Event::Text {
            delta: string(value, "delta"),
        },
        "block_end" => Event::BlockEnd,
        "model_call" => Event::ModelCall,
        "tool_start" => Event::ToolStart {
            name: string(value, "name"),
            args: args(value),
        },
        "tool_output" => Event::ToolOutput {
            delta: string(value, "delta"),
        },
        "tool_end" => Event::ToolEnd {
            output: string(value, "output"),
            ok: value.get("ok").and_then(Value::as_bool).unwrap_or(true),
            status: string(value, "status"),
        },
        "tool" => Event::Tool {
            name: string(value, "name"),
            args: args(value),
            output: string(value, "output"),
            ok: value.get("ok").and_then(Value::as_bool).unwrap_or(true),
            status: string(value, "status"),
            done: value.get("done").and_then(Value::as_bool).unwrap_or(true),
        },
        "context_edit" => Event::ContextEdit {
            you: bool(value, "you"),
            viewed: bool(value, "viewed"),
            note: string(value, "note"),
        },
        "shared" => Event::Shared {
            text: string(value, "text"),
        },
        "finish" => Event::Finish {
            at: integer(value, "at"),
            summary: string(value, "summary"),
        },
        "compaction" => Event::Compaction {
            note: string(value, "note"),
        },
        "interrupt" => Event::Interrupt {
            at: integer(value, "at"),
        },
        "turn_end" => Event::TurnEnd {
            at: integer(value, "at"),
            status: string(value, "status"),
            summary: string(value, "summary"),
            kept: value.get("kept").and_then(Value::as_bool),
        },
        "changes" => {
            let (files, added, deleted) = change_counts(value);
            Event::Changes {
                files,
                added,
                deleted,
                commit: value
                    .get("commit")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                to: value.get("to").and_then(Value::as_str).map(str::to_owned),
            }
        }
        "shell" => Event::Shell {
            command: string(value, "command"),
            output: string(value, "output"),
            rc: integer(value, "rc").unwrap_or(0) as i32,
            shared: bool(value, "shared"),
        },
        _ => return None,
    })
}
