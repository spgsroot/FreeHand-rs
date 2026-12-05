//! The page's line to the Rust Markdown renderer.
//!
//! Each export is a thin adapter over [`crate::markdown`]: strings in, HTML out. The page decides
//! where the markup goes; the renderer never touches the DOM and never interprets the markup it
//! returns. Keeping the seam this small means the page and a native test render through the same
//! code.

use std::cell::RefCell;
use std::collections::HashSet;

use wasm_bindgen::prelude::*;

thread_local! {
    static FAILED_FAVICONS: RefCell<HashSet<String>> = RefCell::default();
}

/// Stop trying a failed icon in this page, and replace the current one with a local globe.
#[wasm_bindgen]
pub fn favicon_fallback(host: String) -> String {
    FAILED_FAVICONS.with_borrow_mut(|failed| failed.insert(host));
    crate::markdown::favicon_fallback()
}

/// The same file-type icon in links, attachments, and preview tabs.
#[wasm_bindgen]
pub fn file_icon(path: &str) -> String {
    crate::markdown::file_icon(path)
}

/// The model's Markdown as the page shows it.
#[wasm_bindgen]
pub fn markdown(source: &str) -> String {
    FAILED_FAVICONS
        .with_borrow(|failed| crate::markdown::markdown_with(source, &|host| failed.contains(host)))
}

/// One paragraph or heading's inline markup.
#[wasm_bindgen]
pub fn inline(source: &str) -> String {
    FAILED_FAVICONS
        .with_borrow(|failed| crate::markdown::inline_with(source, &|host| failed.contains(host)))
}

/// Native MathML for the page's TeX subset, or escaped source.
#[wasm_bindgen]
pub fn math_html(source: &str, display: bool, block: bool) -> String {
    crate::markdown::math_html(source, display, block)
}

/// A code block's markup, without the surrounding fence.
#[wasm_bindgen]
pub fn code_block(code: &str, lang: &str) -> String {
    crate::markdown::code_block(code, lang)
}

/// Token colours for a language the page knows, preserving every character.
#[wasm_bindgen]
pub fn highlight(code: &str, lang: &str) -> String {
    crate::markdown::highlight(code, lang)
}

/// A unified diff as one block per file.
#[wasm_bindgen]
pub fn diff_html(patch: &str, split: bool) -> String {
    crate::markdown::diff_html(patch, split)
}

/// The language a preview or diff colours a path as, or an empty string.
#[wasm_bindgen]
pub fn lang_of(path: &str) -> String {
    crate::markdown::lang_of(path).to_owned()
}

#[cfg(test)]
mod browser_tests {
    use super::*;
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    wasm_bindgen_test_configure!(run_in_browser);

    fn document() -> web_sys::Document {
        web_sys::window()
            .expect("a browser window")
            .document()
            .expect("a document")
    }

    #[wasm_bindgen_test]
    fn a_failed_site_icon_uses_the_local_globe_in_later_messages() {
        let host = document().create_element("div").expect("a host element");
        let content = "> - [Failed](https://failed-icon.com) and [Other](https://other-icon.com)";
        host.set_inner_html(&markdown(content));
        assert!(
            host.query_selector("[data-host='failed-icon.com']")
                .unwrap()
                .is_some()
        );

        let globe = favicon_fallback("failed-icon.com".to_owned());
        host.set_inner_html(&markdown(content));
        assert_eq!(
            host.query_selector("a svg").unwrap().unwrap().outer_html(),
            globe
        );
        assert!(
            host.query_selector("[data-host='other-icon.com']")
                .unwrap()
                .is_some()
        );
        assert!(
            host.query_selector("[data-host='failed-icon.com']")
                .unwrap()
                .is_none()
        );
    }

    #[wasm_bindgen_test]
    fn rendered_markdown_is_native_mathml_and_keeps_unsafe_text_as_text() {
        let host = document().create_element("div").expect("a host element");
        host.set_inner_html(&markdown(
            "## Title\n\nInline $x_i^2$ and **bold**.\n\n```rust\nfn main() {}\n```\n\n\
             $$\\sum_{i=1}^{n} x_i$$\n\n[file](notes.md) and <script>alert(1)</script>",
        ));
        let math = host
            .query_selector("math")
            .expect("a query")
            .expect("the rendered math");
        assert_eq!(
            math.namespace_uri().as_deref(),
            Some("http://www.w3.org/1998/Math/MathML")
        );
        assert!(
            host.query_selector("annotation")
                .expect("a query")
                .is_some()
        );
        assert!(host.query_selector("script").expect("a query").is_none());
        assert_eq!(
            host.query_selector("code")
                .expect("a query")
                .expect("the code block")
                .text_content()
                .as_deref(),
            Some("fn main() {}")
        );
        assert_eq!(
            host.query_selector(".file-open")
                .expect("a query")
                .expect("the local link")
                .get_attribute("data-file")
                .as_deref(),
            Some("notes.md")
        );
        assert_eq!(
            host.query_selector("h2")
                .expect("a query")
                .expect("the heading")
                .text_content()
                .as_deref(),
            Some("Title")
        );
    }

    #[wasm_bindgen_test]
    fn unsafe_math_and_failed_tex_stay_escaped_text() {
        let host = document().create_element("div").expect("a host element");
        host.set_inner_html(&math_html(
            r"\unknown{x} <img src=x onerror=alert(1)>",
            true,
            true,
        ));
        assert!(host.query_selector("math").expect("a query").is_none());
        assert!(host.query_selector("img").expect("a query").is_none());
        assert!(
            host.text_content()
                .expect("text")
                .contains("<img src=x onerror=alert(1)>")
        );
    }

    #[wasm_bindgen_test]
    fn the_page_golden_fixtures_match_inside_webassembly() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/markdown.json"))
                .expect("the captured fixture is JSON");
        let cases = fixture["cases"].as_array().expect("a list of cases");
        assert!(cases.len() > 200);
        for case in cases {
            let name = case["name"].as_str().expect("a case name");
            let source = case["source"].as_str().expect("a case source");
            let wanted = case["output"].as_str().expect("a captured output");
            let got = match case["kind"].as_str().expect("a case kind") {
                "markdown" => crate::markdown::markdown(source),
                "inline" => crate::markdown::inline(source),
                "math" => crate::markdown::math_html(
                    source,
                    case["display"].as_bool().expect("display"),
                    case["block"].as_bool().expect("block"),
                ),
                "highlight" => {
                    crate::markdown::highlight(source, case["lang"].as_str().expect("a language"))
                }
                "diff" => {
                    crate::markdown::diff_html(source, case["split"].as_bool().expect("split"))
                }
                "lang" => crate::markdown::lang_of(source).to_owned(),
                other => panic!("unknown case kind {other}"),
            };
            assert_eq!(got, wanted, "case {name}");
        }
    }
}
