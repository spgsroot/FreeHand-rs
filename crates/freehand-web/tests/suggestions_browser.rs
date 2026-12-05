//! Browser proof for the suggestion adapter: the real hint markup, the real timers, and a synthetic fetch that
//! stands in for the server. No model or server is involved.

#![cfg(target_arch = "wasm32")]

use freehand_web::suggestions::DEBOUNCE_MS;
use freehand_web::suggestions_wasm::Suggestions;
use js_sys::{Function, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::*;
use web_sys::{Document, HtmlElement, Window};

wasm_bindgen_test_configure!(run_in_browser);

const MARKUP: &str = r#"
<textarea id="input" rows="1" placeholder="Ask anything" aria-label="Message to the model"></textarea>
<div id="next-question" role="note" aria-label="Suggested next message" hidden>
  <span id="next-question-text"></span><kbd aria-hidden="true">Tab</kbd>
</div>
"#;

const FIXTURE: &str = r#"
window.__suggest = {
  session: "session", turn: "turn-one", enabled: true, busy: false, elsewhere: false,
  popup: 0, file: false, attachments: false,
};
window.__answer = {turn: "turn-one", status: "ready", text: "Next step?"};
window.__lastInput = null;
window.__options = {
  session: () => window.__suggest.session,
  state: () => ({
    suggestion_turn: window.__suggest.turn,
    next_question: window.__suggest.enabled,
    busy: window.__suggest.busy,
    elsewhere: window.__suggest.elsewhere,
  }),
  popupItems: () => window.__suggest.popup,
  filePending: () => window.__suggest.file,
  attachments: () => window.__suggest.attachments,
  setInput: (text) => { window.__lastInput = text; },
};
window.__realFetch = window.fetch;
window.fetch = () => Promise.resolve(new Response(JSON.stringify(window.__answer),
  {status: 200, headers: {"Content-Type": "application/json"}}));
"#;

fn window() -> Window {
    web_sys::window().expect("a window")
}

fn document() -> Document {
    window().document().expect("a document")
}

fn eval(script: &str) {
    let eval = Reflect::get(&js_sys::global(), &JsValue::from_str("eval"))
        .expect("the global eval")
        .dyn_into::<Function>()
        .expect("eval is a function");
    eval.call1(&JsValue::NULL, &JsValue::from_str(script))
        .expect("the fixture script");
}

fn hint() -> HtmlElement {
    document()
        .get_element_by_id("next-question")
        .expect("the hint")
        .dyn_into::<HtmlElement>()
        .expect("the hint is an element")
}

fn text() -> String {
    document()
        .get_element_by_id("next-question-text")
        .expect("the words")
        .text_content()
        .unwrap_or_default()
}

fn set_state(field: &str, value: &str) {
    let set = Reflect::set(
        &Reflect::get(&js_sys::global(), &JsValue::from_str("__suggest")).expect("the fixture"),
        &JsValue::from_str(field),
        &JsValue::from_str(value),
    );
    assert_eq!(set, Ok(true));
}

async fn sleep(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        window()
            .set_timeout_with_callback_and_timeout_and_arguments_0(resolve.unchecked_ref(), ms)
            .expect("a timeout");
    });
    let _ = JsFuture::from(promise).await;
}

async fn wait_until(check: impl Fn() -> bool, what: &str) {
    for _ in 0..80 {
        if check() {
            return;
        }
        sleep(25).await;
    }
    panic!("timed out waiting for {what}");
}

fn fixture() -> JsValue {
    eval(&format!(
        r#"(() => {{const host = document.createElement("div");
host.id = "suggestions-test-host";
host.innerHTML = {markup};
document.body.append(host);}})()"#,
        markup = serde_json::to_string(MARKUP).expect("markup")
    ));
    eval(FIXTURE);
    Reflect::get(&js_sys::global(), &JsValue::from_str("__options")).expect("the options")
}

fn cleanup() {
    eval(
        "window.fetch = window.__realFetch; document.getElementById(\"suggestions-test-host\")?.remove(); true",
    );
}

#[wasm_bindgen_test]
async fn hint_shows_after_the_debounce_and_accepts_into_the_draft() {
    let options = fixture();
    let suggestions = Suggestions::new(options).expect("the suggestion adapter");
    assert!(hint().hidden());
    sleep(DEBOUNCE_MS as i32 - 60).await;
    assert!(hint().hidden(), "shown before the debounce");
    wait_until(|| !hint().hidden(), "the first suggestion").await;
    assert_eq!(text(), "Next step?");
    assert_eq!(
        document()
            .get_element_by_id("input")
            .expect("the input")
            .get_attribute("placeholder")
            .as_deref(),
        Some("")
    );

    set_state("turn", "turn-two");
    eval(r#"window.__answer = {turn: "turn-one", status: "ready", text: "STALE"};"#);
    suggestions.sync();
    assert!(hint().hidden(), "the old turn stayed visible");
    suggestions.display(js_sys::Object::new().into());
    let stale = js_sys::Object::new();
    Reflect::set(
        &stale,
        &JsValue::from_str("turn"),
        &JsValue::from_str("turn-one"),
    )
    .unwrap();
    Reflect::set(
        &stale,
        &JsValue::from_str("status"),
        &JsValue::from_str("ready"),
    )
    .unwrap();
    Reflect::set(
        &stale,
        &JsValue::from_str("text"),
        &JsValue::from_str("STALE"),
    )
    .unwrap();
    suggestions.display(stale.into());
    assert!(hint().hidden(), "a stale display brought the hint back");
    assert_ne!(text(), "STALE");

    set_state("turn", "turn-three");
    eval(r#"window.__answer = {turn: "turn-three", status: "ready", text: "Third step?"};"#);
    suggestions.sync();
    wait_until(
        || !hint().hidden() && text() == "Third step?",
        "the third suggestion",
    )
    .await;
    assert!(suggestions.accept());
    assert!(hint().hidden());
    assert_eq!(
        js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("__lastInput"))
            .expect("the recorded input")
            .as_string()
            .as_deref(),
        Some("Third step?")
    );
    assert!(!suggestions.accept(), "a hidden hint accepted twice");

    suggestions.draft_changed();
    wait_until(
        || !hint().hidden() && text() == "Third step?",
        "the restored draft",
    )
    .await;

    eval("window.__suggest.attachments = true; true");
    suggestions.draft_changed();
    assert!(hint().hidden(), "an attachment kept the restored hint");
    assert_eq!(
        document()
            .get_element_by_id("input")
            .expect("the input")
            .get_attribute("aria-describedby"),
        None
    );
    cleanup();
}
