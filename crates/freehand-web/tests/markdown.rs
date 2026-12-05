//! Golden checks for the browser Markdown port.
//!
//! `fixtures/markdown.json` records the classic renderer's exact HTML for streaming text, links,
//! code, math, and diffs.

use freehand_web::markdown::{
    code_block, diff_html, esc, highlight, inline, lang_of, markdown, math_html,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/markdown.json");

fn around(text: &str, position: usize) -> String {
    let start = position.saturating_sub(80);
    text.chars().skip(start).take(200).collect()
}

#[test]
fn every_captured_page_render_matches_the_rust_renderer() {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("the captured fixture is JSON");
    let cases = fixture["cases"].as_array().expect("a list of cases");
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().expect("a case name");
        let source = case["source"].as_str().expect("a case source");
        let wanted = case["output"].as_str().expect("a captured output");
        let got = match case["kind"].as_str().expect("a case kind") {
            "markdown" => markdown(source),
            "inline" => inline(source),
            "math" => math_html(
                source,
                case["display"].as_bool().expect("display"),
                case["block"].as_bool().expect("block"),
            ),
            "highlight" => highlight(source, case["lang"].as_str().expect("a language")),
            "diff" => diff_html(source, case["split"].as_bool().expect("split")),
            "lang" => lang_of(source).to_owned(),
            other => panic!("unknown case kind {other}"),
        };
        if got != wanted {
            let position = got
                .chars()
                .zip(wanted.chars())
                .position(|(left, right)| left != right)
                .unwrap_or_else(|| got.chars().count().min(wanted.chars().count()));
            panic!(
                "case {name} differs at character {position}\n got: {:?}\nwant: {:?}",
                around(&got, position),
                around(wanted, position)
            );
        }
    }
}

#[test]
fn a_large_code_block_stays_plain_and_keeps_every_character() {
    let huge = "x ".repeat(31_000);
    assert_eq!(highlight(&huge, "python"), esc(&huge));
    let long_line = "x".repeat(59_000);
    assert_eq!(highlight(&long_line, "html"), long_line);
}

#[test]
fn a_code_block_carries_the_page_controls() {
    let block = code_block("let x = 1;", "rust");
    assert!(block.contains(r#"<button type="button" data-wrap"#));
    assert!(block.contains(r#"<button type="button" data-copy"#));
    assert!(block.contains(r#"<span class="t-k">let</span>"#));
}

#[test]
fn diff_keeps_line_numbers_and_colours_the_file() {
    let patch = "diff --git a/a.rs b/a.rs\n@@ -1,2 +1,2 @@\n fn a() {}\n-let x = 1;\n+let x = 2;\n";
    let out = diff_html(patch, false);
    assert!(out.contains("@@ -1,2 +1,2 @@"));
    assert!(out.contains(r#"<span class="d-num" data-line="2""#));
    assert!(out.contains(r#"<span class="t-k">let</span>"#));
}
