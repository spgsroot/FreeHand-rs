//! The page's Chinese chrome, ported from `src/freehand/web/i18n.js`.
//!
//! [`translate`] is the DOM-free half: the exact table and the ordered patterns that carry a name
//! or a number. The wasm half walks the same roots and excluded subtrees, remembers each original in
//! the node, translates `placeholder`, `aria-label` and `title` in place, and watches the page with a
//! `MutationObserver`. Messages, code, paths, terminal output and provider diagnostics are never
//! reached: the excluded selector is the page's own.

use std::sync::OnceLock;

use regex::{Captures, Regex};

use crate::i18n_data::{EXACT, PATTERNS};

/// The page's `roots`: the chrome around the conversation, never the conversation itself.
pub const ROOTS: &str = concat!(
    "#side,#head,#drawer,#dialog,dialog,.pop,#findbar,#dock,#notice,#toasts,.termdock,",
    "#log .welcome,#log details.work > summary,#log .turn > summary,#log .retry-status,",
    "#log .transport-warning,#log .foot,#log .ctx,#log .tag,#log .chip,#latest"
);

/// The page's `excluded`: messages, code, the title, terminal bytes and raw diagnostics.
pub const EXCLUDED: &str = concat!(
    "#log .say,#log .you,#log .step,code,pre,.math,textarea,.file-name,.commit-row,",
    ".palette-option,#title,.terminal-screen,.d-body,.diagnostic,.model-status,",
    "#next-question-text,.raw"
);

static RULES: OnceLock<Vec<(Regex, String)>> = OnceLock::new();

fn rules() -> &'static [(Regex, String)] {
    RULES
        .get_or_init(|| {
            PATTERNS
                .iter()
                .map(|(source, replacement)| {
                    let regex = Regex::new(source)
                        .unwrap_or_else(|error| panic!("i18n pattern {source:?}: {error}"));
                    (regex, (*replacement).to_owned())
                })
                .collect()
        })
        .as_slice()
}

/// The page's `translate`: exact lookup first, then the first matching pattern, or `None`.
pub fn translate(source: &str) -> Option<String> {
    let key = source.trim();
    if let Ok(index) = EXACT.binary_search_by_key(&key, |(name, _)| *name) {
        return Some(EXACT[index].1.to_owned());
    }
    for (regex, replacement) in rules() {
        if let Some(captures) = regex.captures(key) {
            return Some(expand(replacement, &captures));
        }
    }
    None
}

/// JavaScript's `String.replace` replacement for the `$1`..`$9` and `$$` this table uses.
fn expand(template: &str, captures: &Captures<'_>) -> String {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '$' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('$') => {
                chars.next();
                out.push('$');
            }
            Some(digit) if digit.is_ascii_digit() => {
                chars.next();
                let index = digit.to_digit(10).unwrap_or(0) as usize;
                if index > 0
                    && let Some(capture) = captures.get(index)
                {
                    out.push_str(capture.as_str());
                }
            }
            _ => out.push('$'),
        }
    }
    out
}

#[cfg(target_arch = "wasm32")]
pub use browser::{install, language, set_language};

#[cfg(target_arch = "wasm32")]
mod browser {
    use std::cell::{Cell, RefCell};

    use wasm_bindgen::{JsCast, JsValue, closure::Closure};
    use web_sys::{Document, Element, MutationObserver, MutationObserverInit, Node, Window};

    use super::{EXCLUDED, ROOTS, translate};

    const ORIGINAL: &str = "__freehandI18n";

    type Tick = Closure<dyn FnMut(f64)>;
    type ObserverCallback = Closure<dyn FnMut(js_sys::Array, MutationObserver)>;

    thread_local! {
        static LANGUAGE: RefCell<String> = const { RefCell::new(String::new()) };
        static SCHEDULED: Cell<bool> = const { Cell::new(false) };
        static INSTALLED: Cell<bool> = const { Cell::new(false) };
        static RAF: RefCell<Option<Tick>> = const { RefCell::new(None) };
        static OBSERVER: RefCell<Option<MutationObserver>> = const { RefCell::new(None) };
    }

    fn window() -> Result<Window, JsValue> {
        web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
    }

    fn document() -> Result<Document, JsValue> {
        window()?
            .document()
            .ok_or_else(|| JsValue::from_str("the page has no document"))
    }

    /// Installs the observer once; calling it again is harmless.
    pub fn install() {
        if INSTALLED.replace(true) {
            return;
        }
        let Ok(document) = document() else {
            return;
        };
        let Some(body) = document.body() else {
            return;
        };
        let callback = Closure::wrap(Box::new(|_: js_sys::Array, _: MutationObserver| {
            schedule();
        })
            as Box<dyn FnMut(js_sys::Array, MutationObserver)>);
        let Ok(observer) = MutationObserver::new(callback.as_ref().unchecked_ref()) else {
            return;
        };
        let options = MutationObserverInit::new();
        options.set_child_list(true);
        options.set_subtree(true);
        options.set_character_data(true);
        if observer.observe_with_options(&body, &options).is_ok() {
            OBSERVER.with(|slot| *slot.borrow_mut() = Some(observer));
            CALLBACK.with(|slot| *slot.borrow_mut() = Some(callback));
        }
    }

    thread_local! {
        static CALLBACK: RefCell<Option<ObserverCallback>> = const { RefCell::new(None) };
    }

    /// Sets the page's language (`"zh"` or `"en"`) and translates the chrome now.
    pub fn set_language(value: &str) {
        install();
        LANGUAGE.with(|language| *language.borrow_mut() = value.to_owned());
        if let Ok(document) = document()
            && let Some(root) = document.document_element()
        {
            let lang = if language() == "zh" { "zh-CN" } else { "en" };
            let _ = root.set_attribute("lang", lang);
        }
        update();
    }

    /// The current language, `"en"` when the page has not chosen one.
    pub fn language() -> String {
        LANGUAGE.with(|language| {
            let language = language.borrow();
            if language.is_empty() {
                "en".to_owned()
            } else {
                language.clone()
            }
        })
    }

    fn schedule() {
        if SCHEDULED.replace(true) {
            return;
        }
        let Ok(window) = window() else {
            SCHEDULED.set(false);
            return;
        };
        RAF.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_none() {
                *slot = Some(Closure::wrap(Box::new(|_: f64| {
                    SCHEDULED.set(false);
                    update();
                }) as Box<dyn FnMut(f64)>));
            }
            if let Some(tick) = slot.as_ref() {
                let _ = window.request_animation_frame(tick.as_ref().unchecked_ref());
            }
        });
    }

    fn update() {
        let Ok(document) = document() else {
            return;
        };
        let language = language();
        let roots = document.query_selector_all(ROOTS);
        let Ok(roots) = roots else {
            return;
        };
        for index in 0..roots.length() {
            let Some(node) = roots.get(index) else {
                continue;
            };
            let Ok(root) = node.dyn_into::<Element>() else {
                continue;
            };
            walk_text(root.unchecked_ref::<Node>(), &language);
            if let Ok(attributes) = root.query_selector_all("[placeholder],[aria-label],[title]") {
                for index in 0..attributes.length() {
                    if let Some(node) = attributes
                        .get(index)
                        .and_then(|node| node.dyn_into::<Element>().ok())
                    {
                        translate_attributes(&node, &language);
                    }
                }
            }
        }
    }

    fn walk_text(node: &Node, language: &str) {
        if node.node_type() == Node::TEXT_NODE {
            translate_text(node, language);
            return;
        }
        let mut child = node.first_child();
        while let Some(current) = child {
            child = current.next_sibling();
            walk_text(&current, language);
        }
    }

    fn translate_text(node: &Node, language: &str) {
        if let Some(parent) = node.parent_element()
            && parent.closest(EXCLUDED).ok().flatten().is_some()
        {
            return;
        }
        let Some(now) = node.node_value() else {
            return;
        };
        let remembered = js_sys::Reflect::get(node, &JsValue::from_str(ORIGINAL))
            .ok()
            .and_then(|value| value.as_string());
        let mut source = remembered.unwrap_or_else(|| now.clone());
        if now != source && translate(&source).as_deref() != Some(now.as_str()) {
            source = now.clone();
        }
        let Some(translated) = translate(&source) else {
            return;
        };
        let _ = js_sys::Reflect::set(
            node,
            &JsValue::from_str(ORIGINAL),
            &JsValue::from_str(&source),
        );
        let value = if language == "zh" { translated } else { source };
        if value != now {
            node.set_node_value(Some(&value));
        }
    }

    fn translate_attributes(node: &Element, language: &str) {
        if node.closest(EXCLUDED).ok().flatten().is_some() {
            return;
        }
        for key in ["placeholder", "aria-label", "title"] {
            let original_key = format!("data-i18n-{key}");
            let now = node.get_attribute(key);
            let mut original = node
                .get_attribute(&original_key)
                .filter(|value| !value.is_empty())
                .or_else(|| now.clone());
            if let (Some(now), Some(original_now)) = (now.as_deref(), original.as_deref())
                && now != original_now
                && translate(original_now).as_deref() != Some(now)
            {
                original = Some(now.to_owned());
            }
            let Some(original) = original else {
                continue;
            };
            let Some(translated) = translate(&original) else {
                let _ = node.remove_attribute(&original_key);
                continue;
            };
            let _ = node.set_attribute(&original_key, &original);
            let value = if language == "zh" {
                translated
            } else {
                original
            };
            let _ = node.set_attribute(key, &value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_strings_trim_and_later_overrides_are_the_pages() {
        assert_eq!(
            translate("Saved connections").as_deref(),
            Some("已保存的连接")
        );
        assert_eq!(
            translate("  Saved connections  ").as_deref(),
            Some("已保存的连接")
        );
        assert_eq!(translate("Split").as_deref(), Some("并排"));
        assert_eq!(translate("No such chrome string"), None);
        assert_eq!(translate("   "), None);
    }

    #[test]
    fn numeric_and_named_patterns_replace_captures_in_order() {
        assert_eq!(translate("Retrying in 5s").as_deref(), Some("5 秒后重试"));
        assert_eq!(
            translate("Worked for 2m 10s").as_deref(),
            Some("已工作 2m 10s")
        );
        assert_eq!(
            translate("3 files changed").as_deref(),
            Some("3 个文件有改动")
        );
        assert_eq!(
            translate("$12.50 estimated · 3 sessions").as_deref(),
            Some("预估 $12.50 · 3 个会话")
        );
        assert_eq!(
            translate("Model: gpt-5, from your next message").as_deref(),
            Some("模型：gpt-5，从下一条消息起生效")
        );
    }

    #[test]
    fn every_generated_pattern_compiles_and_keeps_its_order() {
        assert_eq!(rules().len(), PATTERNS.len());
        for (source, _) in PATTERNS {
            assert!(
                Regex::new(source).is_ok(),
                "the generated pattern compiles: {source}"
            );
        }
    }
}
