//! The page's line to the Settings drawer rules for Skills and saved connections.
//!
//! The page still owns the settings window's elements and requests; these exports decide names,
//! descriptions, row status, validation and destructive confirmations.

use js_sys::{Function, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use web_sys::{Document, Element, Event, HtmlInputElement, HtmlTextAreaElement};

use crate::workbench_settings::{
    self, CONNECTIONS_MAX, ConnectionProfile, SKILL_MAX_BYTES, SettingsConfirmation, Skill,
};

fn json<T: serde::Serialize>(value: &T) -> Result<String, JsValue> {
    serde_json::to_string(value).map_err(|error| JsValue::from_str(&error.to_string()))
}

/// The one sentence under a skill's name.
#[wasm_bindgen]
pub fn workbench_skill_about(text: &str) -> String {
    workbench_settings::about(text)
}

/// The editor name a pasted or imported SKILL.md gets.
#[wasm_bindgen]
pub fn workbench_skill_import_name(filename: &str, text: &str) -> String {
    workbench_settings::import_name(filename, text)
}

#[wasm_bindgen]
pub fn workbench_skill_name_valid(name: &str) -> bool {
    workbench_settings::valid_skill_name(name)
}

#[wasm_bindgen]
pub fn workbench_skill_text_valid(text: &str) -> bool {
    workbench_settings::skill_text_ok(text)
}

/// Empty when the submit may go on, else the sentence to show.
#[wasm_bindgen]
pub fn workbench_skill_validate(name: &str, text: &str, exists: bool, editing: bool) -> String {
    match workbench_settings::validate_skill(name, text, exists, editing) {
        Ok(()) => String::new(),
        Err(error) => error.message().to_owned(),
    }
}

#[wasm_bindgen]
pub fn workbench_skill_max_bytes() -> u32 {
    SKILL_MAX_BYTES as u32
}

/// The saved connection's row status, as JSON.
#[wasm_bindgen]
pub fn workbench_connection_status(profile_json: &str, chinese: bool) -> Result<String, JsValue> {
    let profile: ConnectionProfile = serde_json::from_str(profile_json)
        .map_err(|error| JsValue::from_str(&format!("connection: {error}")))?;
    json(&profile.status(chinese))
}

#[wasm_bindgen]
pub fn workbench_key_variable_valid(name: &str) -> bool {
    workbench_settings::valid_key_variable(name)
}

#[wasm_bindgen]
pub fn workbench_chatgpt_endpoint_ok(provider: &str, gateway: bool, api_base: &str) -> bool {
    workbench_settings::chatgpt_endpoint_ok(provider, gateway, api_base)
}

#[wasm_bindgen]
pub fn workbench_unique_name(taken_json: &str, proposed: &str) -> Result<String, JsValue> {
    let taken: Vec<String> = serde_json::from_str(taken_json)
        .map_err(|error| JsValue::from_str(&format!("connection names: {error}")))?;
    Ok(workbench_settings::unique_name(
        taken.iter().map(String::as_str),
        proposed,
    ))
}

/// Empty for a JSON object, else the page's field error.
#[wasm_bindgen]
pub fn workbench_json_object(text: &str) -> bool {
    workbench_settings::json_object(text).is_some()
}

#[wasm_bindgen]
pub fn workbench_connection_name_valid(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 80
}

#[wasm_bindgen]
pub fn workbench_connections_max() -> u32 {
    CONNECTIONS_MAX as u32
}

fn confirmation_json(confirmation: SettingsConfirmation) -> Result<String, JsValue> {
    json(&confirmation)
}

#[wasm_bindgen]
pub fn workbench_confirm_delete_connection(name: &str, chinese: bool) -> Result<String, JsValue> {
    confirmation_json(workbench_settings::confirm_delete_connection(name, chinese))
}

#[wasm_bindgen]
pub fn workbench_confirm_remove_skill(name: &str, chinese: bool) -> Result<String, JsValue> {
    confirmation_json(workbench_settings::confirm_remove_skill(name, chinese))
}

#[wasm_bindgen]
pub fn workbench_confirm_replace_skill(chinese: bool) -> Result<String, JsValue> {
    confirmation_json(workbench_settings::confirm_replace_skill(chinese))
}

#[wasm_bindgen]
pub fn workbench_confirm_discard_changes(chinese: bool) -> Result<String, JsValue> {
    confirmation_json(workbench_settings::confirm_discard_changes(chinese))
}

#[wasm_bindgen]
pub fn workbench_cleanup_matches(id: &str, typed: &str) -> bool {
    workbench_settings::cleanup_name_matches(id, typed)
}

/// The skills drawer's list and per-row description.
#[wasm_bindgen]
pub struct SkillsPanel {
    items: Vec<Skill>,
    host: Option<Element>,
    transport: Option<JsValue>,
    chinese: bool,
    editor_open: bool,
    editing: Option<String>,
    editor_name: String,
    editor_text: String,
    clicks: Vec<Closure<dyn FnMut()>>,
    events: Vec<Closure<dyn FnMut(Event)>>,
}

impl Default for SkillsPanel {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
impl SkillsPanel {
    #[wasm_bindgen(constructor)]
    pub fn new() -> SkillsPanel {
        SkillsPanel {
            items: Vec::new(),
            host: None,
            transport: None,
            chinese: false,
            editor_open: false,
            editing: None,
            editor_name: String::new(),
            editor_text: String::new(),
            clicks: Vec::new(),
            events: Vec::new(),
        }
    }

    /// Take `GET /api/workbench/skills`; JSON is `{items: [...]}`.
    pub fn load(&mut self, list_json: &str) -> Result<(), JsValue> {
        #[derive(serde::Deserialize)]
        struct List {
            #[serde(default)]
            items: Vec<Skill>,
        }
        let list: List = serde_json::from_str(list_json)
            .map_err(|error| JsValue::from_str(&format!("skills: {error}")))?;
        self.items = list.items;
        if self.host.is_some() {
            self.render()?;
        }
        Ok(())
    }

    /// The sentence under one skill's name, or its path when it has no description.
    pub fn about(&self, name: &str) -> String {
        self.items
            .iter()
            .find(|skill| skill.name == name)
            .map(|skill| {
                let description = workbench_settings::about(&skill.text);
                if description.is_empty() {
                    skill.path.clone()
                } else {
                    description
                }
            })
            .unwrap_or_default()
    }

    pub fn names_json(&self) -> Result<String, JsValue> {
        json(
            &self
                .items
                .iter()
                .map(|skill| skill.name.clone())
                .collect::<Vec<_>>(),
        )
    }

    pub fn has(&self, name: &str) -> bool {
        self.items.iter().any(|skill| skill.name == name)
    }

    /// Bind the Skills body and draw list and editor.
    pub fn mount(
        &mut self,
        host: Element,
        chinese: bool,
        transport: JsValue,
    ) -> Result<(), JsValue> {
        self.host = Some(host);
        self.transport = Some(transport);
        self.chinese = chinese;
        self.render()
    }

    /// Open the editor with an existing or imported skill's words.
    pub fn set_editor(&mut self, name: &str, text: &str) -> Result<(), JsValue> {
        self.editor_open = true;
        self.editing = (!name.is_empty()).then(|| name.to_owned());
        self.editor_name = name.to_owned();
        self.editor_text = text.to_owned();
        self.render()
    }

    pub fn close_editor(&mut self) -> Result<(), JsValue> {
        self.editor_open = false;
        self.render()
    }

    pub fn render(&mut self) -> Result<(), JsValue> {
        self.clicks.clear();
        self.events.clear();
        let Some(host) = self.host.clone() else {
            return Ok(());
        };
        let Some(transport) = self.transport.clone() else {
            return Ok(());
        };
        let document = host
            .owner_document()
            .ok_or_else(|| JsValue::from_str("the Skills panel has no document"))?;
        while let Some(child) = host.first_child() {
            let _ = host.remove_child(&child);
        }
        let heading = element(&document, "div", "section-head");
        let title = element(&document, "h3", "");
        title.set_text_content(Some(if self.chinese {
            "你的技能"
        } else {
            "Your skills"
        }));
        let tools = element(&document, "span", "section-tools");
        let import = button(
            &document,
            if self.chinese {
                "导入…"
            } else {
                "Import…"
            },
        );
        {
            let transport = transport.clone();
            let click = Closure::<dyn FnMut()>::new(move || {
                call(&transport, "import");
            });
            import.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
            self.clicks.push(click);
        }
        let new = button(
            &document,
            if self.chinese {
                "新建技能"
            } else {
                "New skill"
            },
        );
        {
            let transport = transport.clone();
            let edit = Closure::<dyn FnMut()>::new(move || {
                call_values(
                    &transport,
                    "edit",
                    &[&JsValue::from_str(""), &JsValue::from_str("")],
                );
            });
            new.add_event_listener_with_callback("click", edit.as_ref().unchecked_ref())?;
            self.clicks.push(edit);
        }
        let _ = tools.append_child(&import);
        let _ = tools.append_child(&new);
        let _ = heading.append_child(&title);
        let _ = heading.append_child(&tools);
        let _ = host.append_child(&heading);
        if self.items.is_empty() {
            let empty = element(&document, "div", "card empty");
            empty.set_text_content(Some(if self.chinese {
                "还没有技能。新建一个，或导入 SKILL.md。"
            } else {
                "No skills yet. Write one, or import a SKILL.md."
            }));
            let _ = host.append_child(&empty);
        }
        for skill in self.items.clone() {
            let card = element(&document, "div", "card");
            let what = element(&document, "div", "what");
            let name = element(&document, "b", "raw");
            name.set_text_content(Some(&skill.name));
            let detail = element(&document, "span", "");
            let description = workbench_settings::about(&skill.text);
            detail.set_text_content(Some(if description.is_empty() {
                &skill.path
            } else {
                &description
            }));
            let _ = what.append_child(&name);
            let _ = what.append_child(&detail);
            let _ = card.append_child(&what);
            let edit = button(&document, if self.chinese { "编辑" } else { "Edit" });
            {
                let transport = transport.clone();
                let name = skill.name.clone();
                let text = skill.text.clone();
                let click = Closure::<dyn FnMut()>::new(move || {
                    call_values(
                        &transport,
                        "edit",
                        &[&JsValue::from_str(&name), &JsValue::from_str(&text)],
                    );
                });
                edit.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
                self.clicks.push(click);
            }
            let remove = button(
                &document,
                if self.chinese {
                    "移除…"
                } else {
                    "Remove…"
                },
            );
            remove.set_class_name("btn danger");
            {
                let transport = transport.clone();
                let name = skill.name.clone();
                let click = Closure::<dyn FnMut()>::new(move || {
                    call_values(&transport, "remove", &[&JsValue::from_str(&name)]);
                });
                remove.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
                self.clicks.push(click);
            }
            let _ = card.append_child(&edit);
            let _ = card.append_child(&remove);
            let _ = host.append_child(&card);
        }
        if self.editor_open {
            let sheet = element(&document, "div", "settings-block skill-editor");
            let title = element(&document, "h3", "");
            title.set_text_content(Some(if self.chinese {
                "编写技能"
            } else {
                "Write a skill"
            }));
            let _ = sheet.append_child(&title);
            let name_card = element(&document, "label", "wb-field");
            let caption = element(&document, "span", "");
            caption.set_text_content(Some(if self.chinese { "名称" } else { "Name" }));
            let name_input = element(&document, "input", "");
            name_input.set_attribute("type", "text")?;
            name_input.set_attribute("placeholder", "release-notes")?;
            name_input.set_attribute(
                "aria-label",
                if self.chinese {
                    "技能名称"
                } else {
                    "Skill name"
                },
            )?;
            if let Some(input) = name_input.dyn_ref::<HtmlInputElement>() {
                input.set_value(&self.editor_name);
            }
            let _ = name_card.append_child(&caption);
            let _ = name_card.append_child(&name_input);
            let _ = sheet.append_child(&name_card);
            let content = element(&document, "label", "wb-field");
            let caption = element(&document, "span", "");
            caption.set_text_content(Some("SKILL.md"));
            let text = element(&document, "textarea", "");
            let _ = text.set_attribute("rows", "14");
            text.set_attribute(
                "aria-label",
                if self.chinese {
                    "SKILL.md 内容"
                } else {
                    "SKILL.md text"
                },
            )?;
            if let Some(input) = text.dyn_ref::<HtmlTextAreaElement>() {
                input.set_value(&self.editor_text);
            }
            let _ = content.append_child(&caption);
            let _ = content.append_child(&text);
            let _ = sheet.append_child(&content);
            let actions = element(&document, "div", "settings-actions");
            let note = element(&document, "span", "note");
            note.set_text_content(Some(if self.chinese {
                "保存前请检查：会话会照做。"
            } else {
                "Review a skill before you save it: conversations follow it."
            }));
            let _ = actions.append_child(&note);
            let cancel = button(&document, if self.chinese { "取消" } else { "Cancel" });
            {
                let transport = transport.clone();
                let click = Closure::<dyn FnMut()>::new(move || call(&transport, "cancel"));
                cancel.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
                self.clicks.push(click);
            }
            let save = button(
                &document,
                if self.chinese {
                    "保存技能"
                } else {
                    "Save skill"
                },
            );
            save.set_class_name("btn ink");
            {
                let transport = transport.clone();
                let name_node = name_input.clone();
                let text_node = text.clone();
                let editing = self.editing.is_some();
                let names: Vec<String> =
                    self.items.iter().map(|skill| skill.name.clone()).collect();
                let click = Closure::<dyn FnMut()>::new(move || {
                    let name = node_value(&name_node);
                    let text = node_value(&text_node);
                    let exists = names.iter().any(|known| known == &name);
                    if let Err(error) =
                        workbench_settings::validate_skill(&name, &text, exists, editing)
                    {
                        call_values(&transport, "error", &[&JsValue::from_str(error.message())]);
                        return;
                    }
                    call_values(
                        &transport,
                        "save",
                        &[
                            &JsValue::from_str(&name),
                            &JsValue::from_str(&text),
                            &JsValue::from_bool(exists),
                            &JsValue::from_bool(editing),
                        ],
                    );
                });
                save.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
                self.clicks.push(click);
            }
            let _ = actions.append_child(&cancel);
            let _ = actions.append_child(&save);
            let _ = sheet.append_child(&actions);
            let _ = host.append_child(&sheet);
        }
        Ok(())
    }
}

fn element(document: &Document, tag: &str, class: &str) -> Element {
    let node = document.create_element(tag).expect("a DOM element");
    node.set_class_name(class);
    node
}

fn button(document: &Document, words: &str) -> Element {
    let node = element(document, "button", "btn");
    node.set_attribute("type", "button").ok();
    node.set_text_content(Some(words));
    node
}

fn node_value(node: &Element) -> String {
    if let Some(input) = node.dyn_ref::<HtmlInputElement>() {
        input.value()
    } else if let Some(text) = node.dyn_ref::<HtmlTextAreaElement>() {
        text.value()
    } else {
        String::new()
    }
}

fn function(transport: &JsValue, name: &str) -> Option<Function> {
    Reflect::get(transport, &JsValue::from_str(name))
        .ok()?
        .dyn_into::<Function>()
        .ok()
}

fn call(transport: &JsValue, name: &str) {
    if let Some(function) = function(transport, name) {
        let _ = function.call0(transport);
    }
}

fn call_values(transport: &JsValue, name: &str, values: &[&JsValue]) {
    let Some(function) = function(transport, name) else {
        return;
    };
    let arguments = js_sys::Array::new();
    for value in values {
        arguments.push(value);
    }
    let _ = function.apply(transport, &arguments);
}

#[cfg(all(test, target_arch = "wasm32"))]
mod browser_tests {
    use super::*;

    #[wasm_bindgen_test::wasm_bindgen_test]
    fn skill_fields_and_names_are_validated_like_the_drawer() {
        let text = "---\nname: release-notes\ndescription: Write release notes\n---\n";
        assert_eq!(workbench_skill_about(text), "Write release notes");
        assert_eq!(
            workbench_skill_import_name("SKILL.md", text),
            "release-notes"
        );
        assert!(workbench_skill_name_valid("release-notes"));
        assert!(!workbench_skill_name_valid("release notes"));
        assert_eq!(
            workbench_skill_validate("release notes", "x", false, false),
            "Use letters, numbers, dots, underscores or dashes for the skill name."
        );
        assert_eq!(workbench_skill_validate("ok", "x", false, false), "");
    }

    fn record(
        transport: &JsValue,
        name: &str,
        calls: &std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    ) {
        let calls = calls.clone();
        let key = name.to_owned();
        let callback_key = key.clone();
        let callback = Closure::<dyn FnMut(JsValue, JsValue, JsValue, JsValue)>::new(
            move |first: JsValue, second: JsValue, third: JsValue, fourth: JsValue| {
                calls.borrow_mut().push(format!(
                    "{callback_key}:{}|{}|{}|{}",
                    first.as_string().unwrap_or_default(),
                    second.as_string().unwrap_or_default(),
                    third.as_bool().unwrap_or(false),
                    fourth.as_bool().unwrap_or(false),
                ));
            },
        );
        js_sys::Reflect::set(transport, &JsValue::from_str(&key), callback.as_ref()).unwrap();
        callback.forget();
    }

    #[wasm_bindgen_test::wasm_bindgen_test]
    fn skills_body_builds_real_inputs_and_validates_before_save() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use web_sys::HtmlElement;

        let document = web_sys::window().unwrap().document().unwrap();
        let host = document.create_element("div").unwrap();
        document.body().unwrap().append_child(&host).unwrap();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let transport = js_sys::Object::new();
        for name in ["import", "edit", "remove", "cancel", "save", "error"] {
            record(&transport, name, &calls);
        }
        let mut panel = SkillsPanel::new();
        panel
            .load(
                r#"{"items":[{"name":"notes","text":"---\ndescription: Write notes\n---\n","path":"/skills/notes/SKILL.md"}]}"#,
            )
            .unwrap();
        panel.mount(host.clone(), false, transport.into()).unwrap();
        assert!(
            host.text_content().unwrap().contains("Write notes"),
            "{:?}",
            host.text_content()
        );
        let edit = host.query_selector(".card .btn").unwrap().unwrap();
        edit.dyn_into::<HtmlElement>().unwrap().click();
        assert_eq!(
            calls.borrow().last().map(String::as_str),
            Some("edit:notes|---\ndescription: Write notes\n---\n|false|false")
        );
        panel
            .set_editor(
                "notes",
                "---
description: Write notes
---
",
            )
            .unwrap();
        let name = host
            .query_selector(".skill-editor input")
            .unwrap()
            .unwrap()
            .dyn_into::<HtmlInputElement>()
            .unwrap();
        assert_eq!(
            name.get_attribute("aria-label").as_deref(),
            Some("Skill name")
        );
        name.set_value("bad name");
        let save = host
            .query_selector(".skill-editor .btn.ink")
            .unwrap()
            .unwrap();
        save.clone().dyn_into::<HtmlElement>().unwrap().click();
        assert!(
            calls
                .borrow()
                .last()
                .unwrap()
                .starts_with("error:Use letters, numbers")
        );
        name.set_value("notes");
        save.clone().dyn_into::<HtmlElement>().unwrap().click();
        assert!(calls.borrow().last().unwrap().starts_with("save:notes|"));
        host.remove();
    }

    #[wasm_bindgen_test::wasm_bindgen_test]
    fn connection_rows_and_confirmations_are_typed() {
        let status = workbench_connection_status(
            r#"{"config":{"provider":"openai-chat","auth":"api_key"},"credential":{}}"#,
            false,
        )
        .unwrap();
        let status: serde_json::Value = serde_json::from_str(&status).unwrap();
        assert_eq!(status["missing"], true);
        assert_eq!(status["model"], "Service default");
        assert_eq!(status["state"], "Needs a key");
        assert!(workbench_key_variable_valid("CUSTOM_API_KEY"));
        let confirmation = workbench_confirm_delete_connection("Work", false).unwrap();
        assert!(confirmation.contains("\"danger\":true"));
        assert!(workbench_json_object("{}"));
        assert!(!workbench_json_object("[]"));
    }
}
