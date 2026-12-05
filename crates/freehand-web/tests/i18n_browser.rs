//! Real-Chrome proof for the ported Chinese chrome: text nodes, attributes, exclusions, patterns and
//! the mutation observer, against the page's own roots and excluded selectors.

#![cfg(target_arch = "wasm32")]

use freehand_web::i18n_wasm::{freehand_language, install_i18n};
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::*;
use web_sys::{Document, Element, Window};

wasm_bindgen_test_configure!(run_in_browser);

const MARKUP: &str = r#"
<aside id="side">
  <button id="new" type="button"><span>New conversation</span></button>
  <input id="find" type="search" placeholder="Search sessions" aria-label="Search sessions">
  <button id="send" type="button" title="Send (Enter)" aria-label="Close"></button>
</aside>
<div id="log">
  <div class="welcome">
    <b id="welcome-title">Welcome to Freehand</b>
    <div class="say" id="kept-say">Working</div>
    <code id="kept-code">Working</code>
    <details class="work"><summary id="worked">Worked for 2s</summary></details>
    <div class="turn"><summary id="failed">1 failed</summary></div>
  </div>
</div>
"#;

fn window() -> Window {
    web_sys::window().unwrap()
}

fn document() -> Document {
    window().document().unwrap()
}

fn install() {
    if let Some(old) = document().get_element_by_id("i18n-test-host") {
        old.remove();
    }
    let host = document().create_element("div").unwrap();
    host.set_id("i18n-test-host");
    host.set_inner_html(MARKUP);
    document().body().unwrap().append_child(&host).unwrap();
}

fn element(id: &str) -> Element {
    document().get_element_by_id(id).unwrap()
}

fn text(id: &str) -> String {
    element(id).text_content().unwrap_or_default()
}

fn attribute(id: &str, name: &str) -> Option<String> {
    element(id).get_attribute(name)
}

async fn tick() {
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        window()
            .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 25)
            .unwrap();
    });
    JsFuture::from(promise).await.unwrap();
}

#[wasm_bindgen_test]
async fn chinese_covers_roots_text_attributes_and_patterns_but_not_the_conversation() {
    install();
    install_i18n();
    freehand_language("zh");
    assert_eq!(
        document()
            .document_element()
            .unwrap()
            .get_attribute("lang")
            .as_deref(),
        Some("zh-CN")
    );
    assert_eq!(text("new"), "新建会话");
    assert_eq!(text("welcome-title"), "欢迎使用 Freehand");
    assert_eq!(text("worked"), "已工作 2s");
    assert_eq!(text("failed"), "1 条失败");
    assert_eq!(text("kept-say"), "Working", "a message is never translated");
    assert_eq!(text("kept-code"), "Working", "code is never translated");
    assert_eq!(
        attribute("find", "placeholder").as_deref(),
        Some("搜索会话")
    );
    assert_eq!(
        attribute("find", "data-i18n-placeholder").as_deref(),
        Some("Search sessions")
    );
    assert_eq!(attribute("send", "aria-label").as_deref(), Some("关闭"));
    assert_eq!(attribute("send", "title").as_deref(), Some("发送（Enter）"));

    freehand_language("en");
    assert_eq!(
        document()
            .document_element()
            .unwrap()
            .get_attribute("lang")
            .as_deref(),
        Some("en")
    );
    assert_eq!(text("new"), "New conversation");
    assert_eq!(text("worked"), "Worked for 2s");
    assert_eq!(text("failed"), "1 failed");
    assert_eq!(
        attribute("find", "placeholder").as_deref(),
        Some("Search sessions")
    );
    assert_eq!(attribute("send", "title").as_deref(), Some("Send (Enter)"));
}

#[wasm_bindgen_test]
async fn the_observer_translates_a_node_added_after_the_language_was_chosen() {
    install();
    freehand_language("zh");
    let button = document().create_element("button").unwrap();
    button.set_id("later");
    button.set_text_content(Some("Settings"));
    element("side").append_child(&button).unwrap();
    for _ in 0..20 {
        tick().await;
        if text("later") == "设置" {
            freehand_language("en");
            return;
        }
    }
    panic!("the observer left {:?} untranslated", text("later"));
}

#[wasm_bindgen_test]
async fn a_page_that_rewrites_the_text_becomes_the_new_original() {
    install();
    freehand_language("zh");
    element("new").set_text_content(Some("Start here"));
    tick().await;
    freehand_language("zh");
    assert_eq!(
        text("new"),
        "Start here",
        "an unknown new sentence stays as written"
    );
    freehand_language("en");
    assert_eq!(text("new"), "Start here");
}
