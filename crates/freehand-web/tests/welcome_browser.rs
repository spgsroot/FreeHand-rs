//! Real-Chrome proof for the welcome drawing: the page's images stay, the drawing overlays them, its
//! IDs are private to each draw, the pen and wipers move, and the settle leaves the still page.

#![cfg(target_arch = "wasm32")]

use freehand_web::welcome::start;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::*;
use web_sys::{Document, Element, Window};

wasm_bindgen_test_configure!(run_in_browser);

const SPLASH: &str = include_str!("../../../src/freehand/web/splash.svg");
const LOGO: &str = include_str!("../../../src/freehand/web/logo-on-light.svg");
const HAND: &str = include_str!("../../../src/freehand/web/welcome-tagline.svg");

const MARKUP: &str = r#"
<div id="welcome-test">
  <div class="welcome">
    <div class="welcome-brand"><img alt="Freehand" src="logo-on-light.svg"></div>
    <div class="welcome-tagline"><img alt="Freehand" src="welcome-tagline.svg"></div>
  </div>
</div>
"#;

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

fn eval(script: &str) {
    let _ = js_sys::eval(script);
}

fn box_() -> Element {
    document().get_element_by_id("welcome-test").unwrap()
}

fn prepare() {
    if let Some(old) = document().get_element_by_id("welcome-test") {
        old.remove();
    }
    let host = document().create_element("div").unwrap();
    host.set_inner_html(MARKUP);
    document().body().unwrap().append_child(&host).unwrap();
    let assets = js_sys::Object::new();
    for (name, source) in [
        ("/splash.svg", SPLASH),
        ("/logo-on-light.svg", LOGO),
        ("/welcome-tagline.svg", HAND),
    ] {
        let _ = js_sys::Reflect::set(
            &assets,
            &JsValue::from_str(name),
            &JsValue::from_str(source),
        );
    }
    let _ = js_sys::Reflect::set(&window(), &JsValue::from_str("__welcomeAssets"), &assets);
    eval(
        "Object.defineProperty(navigator, 'webdriver', {configurable: true, value: false});\
         window.__realMatchMedia = window.matchMedia;\
         window.matchMedia = () => ({matches: false});\
         window.__realFetch = window.fetch;\
         window.fetch = (url) => Promise.resolve({ok: true,\
           text: () => Promise.resolve(window.__welcomeAssets[url] || '')});\
         window.freehandPen = () => ({});\
         document.documentElement.classList.remove('splashing');",
    );
}

fn restore() {
    eval(
        "window.matchMedia = window.__realMatchMedia;\
         window.fetch = window.__realFetch;\
         delete window.freehandPen;",
    );
    if let Some(host) = document().get_element_by_id("welcome-test") {
        host.remove();
    }
}

#[wasm_bindgen_test]
async fn the_drawing_overlays_the_page_then_leaves_it_still() {
    prepare();
    assert!(start(&box_()), "the drawing starts");
    let brand = box_().query_selector(".welcome-brand").unwrap().unwrap();
    let tagline = box_().query_selector(".welcome-tagline").unwrap().unwrap();
    assert!(brand.class_list().contains("writing"));
    assert!(tagline.class_list().contains("writing"));
    for _ in 0..40 {
        if brand
            .query_selector(":scope > .welcome-motion")
            .unwrap()
            .is_some()
            && tagline
                .query_selector(":scope > .welcome-motion")
                .unwrap()
                .is_some()
        {
            break;
        }
        tick(25).await;
    }
    let logo = brand
        .query_selector(":scope > svg.welcome-motion")
        .unwrap()
        .expect("the logo drawing");
    let line = tagline
        .query_selector(":scope > svg.welcome-motion")
        .unwrap()
        .expect("the lettering drawing");
    assert_eq!(logo.get_attribute("aria-hidden").as_deref(), Some("true"));
    assert!(logo.get_attribute("role").is_none());
    assert!(logo.query_selector(".mark-still").unwrap().is_some());
    assert!(logo.get_attribute("viewBox").is_some());
    assert!(line.get_attribute("viewBox").is_some());
    let mark = logo.query_selector(".mark path").unwrap().unwrap();
    let first = mark.get_attribute("d").unwrap();
    let wipe = logo
        .query_selector("linearGradient[id$='wipe']")
        .unwrap()
        .expect("the logo's wiper");
    let first_edge = wipe.get_attribute("x1").unwrap();
    tick(1600).await;
    assert_ne!(first, mark.get_attribute("d").unwrap(), "the pen grows");
    assert_ne!(
        first_edge,
        wipe.get_attribute("x1").unwrap(),
        "the wipe moves"
    );

    let mut settled = false;
    for _ in 0..50 {
        tick(100).await;
        if brand
            .query_selector(":scope > .welcome-motion")
            .unwrap()
            .is_none()
        {
            settled = true;
            break;
        }
    }
    assert!(settled, "the drawing settles");
    assert!(!brand.class_list().contains("writing"));
    assert!(!tagline.class_list().contains("writing"));
    assert!(brand.query_selector("img").unwrap().is_some());
    assert!(tagline.query_selector("img").unwrap().is_some());
    restore();
}

#[wasm_bindgen_test]
async fn automation_reduced_motion_splashing_and_a_missing_pen_keep_it_still() {
    prepare();
    eval("Object.defineProperty(navigator, 'webdriver', {configurable: true, value: true})");
    assert!(!start(&box_()));
    eval(
        "Object.defineProperty(navigator, 'webdriver', {configurable: true, value: false});\
         window.matchMedia = () => ({matches: true});",
    );
    assert!(!start(&box_()));
    eval(
        "window.matchMedia = () => ({matches: false});\
          document.documentElement.classList.add('splashing')",
    );
    assert!(!start(&box_()));
    eval("document.documentElement.classList.remove('splashing'); delete window.freehandPen");
    assert!(!start(&box_()));
    assert!(
        box_()
            .query_selector(".welcome-brand.writing")
            .unwrap()
            .is_none()
    );
    restore();
}
