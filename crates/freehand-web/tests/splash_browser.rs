//! Real-Chrome proof for the opening animation: the per-tab gate, the overlay and SVG, the pen
//! growing the mark, the skip to the flight, and the sidebar flight completing.

#![cfg(target_arch = "wasm32")]

use freehand_web::splash::start;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::*;
use web_sys::{Document, Element, Window};

wasm_bindgen_test_configure!(run_in_browser);

const SPLASH: &str = include_str!("../../../src/freehand/web/splash.svg");

fn window() -> Window {
    web_sys::window().unwrap()
}

fn document() -> Document {
    window().document().unwrap()
}

async fn tick(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        window()
            .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms)
            .unwrap();
    });
    JsFuture::from(promise).await.unwrap();
}

fn eval(script: &str) -> JsValue {
    js_sys::eval(script).unwrap()
}

fn element(selector: &str) -> Option<Element> {
    document().query_selector(selector).unwrap()
}

fn prepare() {
    if let Some(old) = document().get_element_by_id("splash-test") {
        old.remove();
    }
    if let Some(old) = document().get_element_by_id("splash") {
        old.remove();
    }
    let _ = document()
        .document_element()
        .unwrap()
        .class_list()
        .remove_1("splashing");
    let host = document().create_element("div").unwrap();
    host.set_id("splash-test");
    host.set_inner_html(
        r#"<aside id="side"><span class="logo"><img class="on-light" alt="Freehand"
            style="display:block;width:48px;height:48px"></span></aside>"#,
    );
    document().body().unwrap().append_child(&host).unwrap();
    let _ = js_sys::Reflect::set(
        &window(),
        &JsValue::from_str("__splashSvg"),
        &JsValue::from_str(SPLASH),
    );
    eval(
        "Object.defineProperty(navigator, 'webdriver', {configurable: true, value: false});\
         window.__realMatchMedia = window.matchMedia;\
         window.matchMedia = () => ({matches: false});\
         window.__realFetch = window.fetch;\
         window.fetch = (url) => Promise.resolve({ok: true, text: () => Promise.resolve(window.__splashSvg)});\
         sessionStorage.removeItem('freehand.splashed');",
    );
}

fn restore() {
    eval(
        "window.matchMedia = window.__realMatchMedia;\
         window.fetch = window.__realFetch;\
         sessionStorage.removeItem('freehand.splashed');",
    );
    if let Some(host) = document().get_element_by_id("splash-test") {
        host.remove();
    }
    if let Some(overlay) = document().get_element_by_id("splash") {
        overlay.remove();
    }
    let _ = document()
        .document_element()
        .unwrap()
        .class_list()
        .remove_1("splashing");
}

#[wasm_bindgen_test]
async fn the_mark_draws_the_overlay_skips_and_flies_away_once_per_tab() {
    prepare();
    assert!(start().unwrap(), "the first tab starts");
    for _ in 0..40 {
        if element("#splash svg").is_some() {
            break;
        }
        tick(25).await;
    }
    let overlay = element("#splash").expect("the overlay");
    assert_eq!(
        overlay.get_attribute("aria-hidden").as_deref(),
        Some("true")
    );
    assert!(
        document()
            .document_element()
            .unwrap()
            .class_list()
            .contains("splashing")
    );
    let svg = element("#splash svg").expect("the drawing");
    assert!(svg.query_selector(".mark").unwrap().is_some());
    assert!(svg.query_selector(".word").unwrap().is_some());
    let mark = svg.query_selector(".mark path").unwrap().unwrap();
    let first = mark.get_attribute("d").unwrap();
    tick(250).await;
    let grown = mark.get_attribute("d").unwrap();
    assert_ne!(first, grown, "the pen grows the mark");
    assert!(grown.len() > 10);

    eval(
        "document.getElementById('splash').dispatchEvent(new PointerEvent('pointerdown', {bubbles: true}))",
    );
    let mut gone = false;
    for _ in 0..80 {
        tick(25).await;
        if element("#splash").is_none() {
            gone = true;
            break;
        }
    }
    assert!(gone, "the flight removes the overlay");
    assert!(
        !document()
            .document_element()
            .unwrap()
            .class_list()
            .contains("splashing")
    );
    let storage = window().session_storage().unwrap().unwrap();
    assert_eq!(
        storage.get_item("freehand.splashed").unwrap().as_deref(),
        Some("1")
    );
    assert!(
        !start().unwrap(),
        "a reload in the same tab does not play again"
    );
    restore();
}

#[wasm_bindgen_test]
async fn automation_and_reduced_motion_keep_the_overlay_away() {
    prepare();
    eval("Object.defineProperty(navigator, 'webdriver', {configurable: true, value: true})");
    assert!(!start().unwrap());
    assert!(element("#splash").is_none());
    restore();
    prepare();
    eval("window.matchMedia = () => ({matches: true})");
    assert!(!start().unwrap());
    assert!(element("#splash").is_none());
    restore();
}
