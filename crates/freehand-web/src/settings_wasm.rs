//! The native page's settings bodies that have no server data of their own.
//!
//! The browser applies the rendered settings and forwards platform events to the native runtime.

use serde_json::Value;
use wasm_bindgen::prelude::*;
use web_sys::{Document, Element};

/// Renders `key` into `host` when this module owns that settings body. Returns false for the others.
#[wasm_bindgen]
pub fn render_settings(host: Element, key: &str, data_json: &str) -> bool {
    let Ok(data) = serde_json::from_str::<Value>(data_json) else {
        return false;
    };
    let Some(document) = host.owner_document() else {
        return false;
    };
    match key {
        "appearance" => {
            appearance(&document, &host, &data);
            true
        }
        "shortcuts" => {
            shortcuts(&document, &host, &data);
            true
        }
        _ => false,
    }
}

#[wasm_bindgen]
pub fn validate_shortcut(id: &str, key: &str, combo: &str, bindings: &str) -> bool {
    serde_json::from_str::<serde_json::Map<String, Value>>(bindings)
        .is_ok_and(|bindings| crate::workbench_settings::valid_shortcut(id, key, combo, &bindings))
}

fn chinese(data: &Value) -> bool {
    data.get("chinese")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn words(data: &Value, en: &'static str, zh: &'static str) -> String {
    if chinese(data) { zh } else { en }.to_owned()
}

pub(crate) fn element(document: &Document, tag: &str, class: &str) -> Element {
    let node = document.create_element(tag).expect("a DOM element");
    if !class.is_empty() {
        node.set_class_name(class);
    }
    node
}

pub(crate) fn text(document: &Document, tag: &str, class: &str, words: &str) -> Element {
    let node = element(document, tag, class);
    node.set_text_content(Some(words));
    node
}

pub(crate) fn icon(name: &str) -> Option<Element> {
    let global = js_sys::global();
    let function = js_sys::Reflect::get(&global, &JsValue::from_str("freehandIcon"))
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    function
        .call1(&JsValue::NULL, &JsValue::from_str(name))
        .ok()?
        .dyn_into::<Element>()
        .ok()
}

pub(crate) fn card(
    document: &Document,
    title: &str,
    detail: &str,
    controls: &[Element],
) -> Element {
    let node = element(document, "div", "card");
    let what = element(document, "div", "what");
    what.append_child(&text(document, "b", "", title)).ok();
    if !detail.is_empty() {
        what.append_child(&text(document, "span", "", detail)).ok();
    }
    node.append_child(&what).ok();
    for control in controls {
        node.append_child(control).ok();
    }
    node
}

fn select(
    document: &Document,
    label: &str,
    choices: &[(String, String)],
    current: &str,
    attribute: &str,
) -> Element {
    let node = element(document, "select", "");
    node.set_attribute("aria-label", label).ok();
    node.set_attribute("data-appearance", attribute).ok();
    for (value, label) in choices {
        let option = element(document, "option", "");
        option.set_attribute("value", value).ok();
        option.set_text_content(Some(label));
        if value == current {
            option.set_attribute("selected", "").ok();
        }
        node.append_child(&option).ok();
    }
    node
}

fn segment(
    document: &Document,
    choices: &[(&str, String, Option<&str>)],
    current: &str,
    attribute: &str,
) -> Element {
    let node = element(document, "div", "seg");
    for (value, label, glyph) in choices {
        let button = element(
            document,
            "button",
            if *value == current { "on" } else { "" },
        );
        button.set_attribute("type", "button").ok();
        if let Some(glyph) = glyph {
            button
                .set_attribute(
                    "class",
                    if *value == current {
                        "on glyph"
                    } else {
                        "glyph"
                    },
                )
                .ok();
            button.set_attribute("title", label).ok();
            if let Some(icon) = icon(glyph) {
                button.append_child(&icon).ok();
            }
            button
                .append_child(&text(document, "span", "vh", label))
                .ok();
        } else {
            button.set_text_content(Some(label));
        }
        button.set_attribute(attribute, value).ok();
        node.append_child(&button).ok();
    }
    node
}

fn preference(data: &Value, key: &str, fallback: &str) -> String {
    data.get("prefs")
        .and_then(|prefs| prefs.get(key))
        .map(|value| match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .unwrap_or_else(|| fallback.to_owned())
}

fn appearance(document: &Document, host: &Element, data: &Value) {
    host.set_text_content(Some(""));
    let theme = data
        .get("theme")
        .and_then(Value::as_str)
        .unwrap_or("system");
    let font = preference(data, "font", "system");
    let size = preference(data, "size", "14");
    let density = preference(data, "density", "comfortable");
    let language = preference(data, "language", "en");
    let px = size.parse::<i64>().unwrap_or(14).clamp(12, 22);
    let sizes = [12, 13, 14, 15, 16, 17, 18, 20, 22, px];
    let mut unique = Vec::new();
    for size in sizes {
        if !unique.contains(&size) {
            unique.push(size);
        }
    }
    unique.sort_unstable();
    let size_choices: Vec<(String, String)> = unique
        .iter()
        .map(|size| (size.to_string(), format!("{size} px")))
        .collect();
    let font_choices = [
        ("system".to_owned(), words(data, "System", "系统")),
        ("serif".to_owned(), words(data, "Serif", "衬线")),
        ("mono".to_owned(), words(data, "Monospace", "等宽")),
    ];
    let language_choices = [
        ("en".to_owned(), "English".to_owned()),
        ("zh".to_owned(), "简体中文".to_owned()),
    ];
    let theme_choices = [
        ("system", words(data, "System", "系统"), Some("monitor")),
        ("light", words(data, "Light", "浅色"), Some("sun")),
        ("dark", words(data, "Dark", "深色"), Some("moon")),
    ];
    let density_choices = [
        ("comfortable", words(data, "Comfortable", "舒适"), None),
        ("compact", words(data, "Compact", "紧凑"), None),
    ];
    let theme_card = card(
        document,
        &words(data, "Theme", "主题"),
        &words(
            data,
            "System follows your computer's light or dark setting",
            "“系统”跟随电脑的浅色或深色设置",
        ),
        &[segment(
            document,
            &theme_choices,
            theme,
            "data-theme-choice",
        )],
    );
    let density_card = card(
        document,
        &words(data, "Density", "密度"),
        &words(
            data,
            "Room between lines of lists and messages",
            "列表与消息的间距",
        ),
        &[segment(
            document,
            &density_choices,
            &density,
            "data-appearance-density",
        )],
    );
    let font_control = select(document, "Font", &font_choices, &font, "font");
    let size_control = select(
        document,
        "Font size",
        &size_choices,
        &px.to_string(),
        "size",
    );
    let language_control = select(
        document,
        "Language",
        &language_choices,
        &language,
        "language",
    );
    host.append_child(&text(
        document,
        "h3",
        "",
        &words(data, "Appearance", "外观"),
    ))
    .ok();
    host.append_child(&theme_card).ok();
    host.append_child(&density_card).ok();
    host.append_child(&text(document, "h3", "", &words(data, "Text", "文字")))
        .ok();
    host.append_child(&card(
        document,
        &words(data, "Font", "字体"),
        &words(
            data,
            "Of conversations and the message box",
            "用于对话与输入框",
        ),
        &[font_control],
    ))
    .ok();
    host.append_child(&card(
        document,
        &words(data, "Font size", "字号"),
        "",
        &[size_control],
    ))
    .ok();
    host.append_child(&text(document, "h3", "", &words(data, "Language", "语言")))
        .ok();
    host.append_child(&card(
        document,
        &words(data, "Language", "语言"),
        &words(
            data,
            "Of Freehand's own words; the model answers in yours",
            "界面语言；模型会用你的语言回答",
        ),
        &[language_control],
    ))
    .ok();
}

fn shortcuts(document: &Document, host: &Element, data: &Value) {
    host.set_text_content(Some(""));
    let rows = data
        .get("rows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for row in rows {
        let id = row.get("id").and_then(Value::as_str).unwrap_or("");
        let title = row.get("title").and_then(Value::as_str).unwrap_or(id);
        let combo = row.get("combo").and_then(Value::as_str).unwrap_or("");
        let default = row.get("default").and_then(Value::as_str).unwrap_or("");
        let button = element(document, "button", "btn keys-button");
        button.set_attribute("type", "button").ok();
        button.set_attribute("data-shortcut", id).ok();
        button.set_attribute("data-default", default).ok();
        button.set_attribute("data-combo", combo).ok();
        button.set_text_content(Some(combo));
        button
            .set_attribute(
                "title",
                &words(
                    data,
                    "Choose, then press the new keys. Esc keeps this one.",
                    "点击后按下新的组合键，Esc 保持不变。",
                ),
            )
            .ok();
        host.append_child(&card(document, title, "", &[button]))
            .ok();
    }
    let actions = element(document, "div", "settings-actions");
    let restore = element(document, "button", "btn quiet-btn");
    restore.set_attribute("type", "button").ok();
    restore.set_attribute("data-shortcuts-reset", "").ok();
    restore.set_text_content(Some(&words(data, "Restore defaults", "恢复默认")));
    actions.append_child(&restore).ok();
    host.append_child(&actions).ok();
}
