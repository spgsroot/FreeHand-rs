//! Browser proof for the composer port, driven against the real `#composer` markup from `index.html`.
//!
//! The transport is a synthetic HTTP fixture: it records the exact path and JSON body a request would carry and
//! answers with scripted responses. No model, server or network is involved.

#![cfg(target_arch = "wasm32")]

use freehand_web::composer::Composer;
use js_sys::{Array, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::*;
use web_sys::{
    Document, Element, Event, HtmlButtonElement, HtmlTextAreaElement, KeyboardEvent,
    KeyboardEventInit, Storage, Window,
};

wasm_bindgen_test_configure!(run_in_browser);

const MARKUP: &str = r#"
<div id="dock">
  <section id="outbox" aria-label="Waiting messages" hidden></section>
  <div id="notice" hidden></div>
  <div id="popup" class="menu" role="listbox" aria-label="Suggestions" hidden></div>
  <form id="composer" autocomplete="off">
    <div id="thumbs" hidden></div>
    <div id="input-wrap">
      <textarea id="input" rows="1" placeholder="Ask anything" aria-label="Message to the model"></textarea>
    </div>
    <div class="bar">
      <button id="attach" class="icon" type="button" aria-label="Attach images or files"></button>
      <span class="grow"></span>
      <button id="send" class="round" type="submit" title="Send (Enter)"></button>
    </div>
  </form>
  <div id="hint"></div>
</div>
<input id="file" type="file" multiple hidden>
"#;

const FIXTURE: &str = r#"
window.calls = [];
window.toasts = [];
window.reply = null;
window.reject = null;
window.ensureId = null;
window.paths = {};
window.fileIcon = () => '<svg class="i"></svg>';
window.serverCommands = [];
window.effects = [];
window.__droppedPaths = [];
window.__desktopDrops = [];
window.desktopData = {};
window.freehandDesktop = window.freehandDesktop || {
  dropFile(path, read) {
    window.__droppedPaths.push([path, read]);
    const data = window.desktopData[path] || null;
    return Promise.resolve({name: path.split('/').pop(), size: 4,
      type: data ? 'text/plain' : '', data: data});
  },
  onDrop(callback) { window.__desktopDrops.push(callback); return () => {}; },
  pathFor(file) { return file?.path || ''; },
};
window.notices = [];
window.dialogs = 0;
window.transport = {
  post(path, body) {
    const call = {path: path, body: JSON.parse(JSON.stringify(body))};
    window.calls.push(call);
    if (window.reject) return Promise.reject(new Error(window.reject));
    if (window.reply) return Promise.resolve(window.reply(call));
    return Promise.resolve({result: "started"});
  },
  ensureSession: () => Promise.resolve(window.ensureId),
  toast: text => window.toasts.push(text),
  pathFor: file => window.paths[file.name] || "",
  now: () => window.clock || Date.now(),
  storage: window.localStorage,
  commands: () => window.serverCommands,
  workdir: () => window.workdir || "/work",
  desktop: () => false,
  openDialog: (build) => { window.dialogs += 1; build(document.createElement("div"), () => {}); },
  notice: text => window.notices.push(text),
  copy: text => { window.copied = text; },
  acceptSuggestion: () => false,
  cancelSuggestion: () => false,
  clearSession: () => window.effects.push("new"),
  pickModelAndEffort: () => window.effects.push("model"),
  pickEffort: () => window.effects.push("effort"),
  showChanges: () => window.effects.push("diff"),
  undo: () => window.effects.push("undo"),
  pickRewind: () => window.effects.push("rewind"),
  showContext: () => window.effects.push("context"),
  renameCurrent: () => window.effects.push("rename"),
  flagCurrent: name => window.effects.push(name),
  exportSession: () => window.effects.push("export"),
  openSettings: tab => window.effects.push(tab),
};
"#;

fn window() -> Window {
    web_sys::window().unwrap()
}

fn document() -> Document {
    window().document().unwrap()
}

fn storage() -> Option<Storage> {
    window().local_storage().ok().flatten()
}

fn mount() -> Composer {
    mount_with(true)
}

fn install_markup() {
    let document = document();
    if let Some(old) = document.get_element_by_id("composer-test-host") {
        old.remove();
    }
    let host = document.create_element("div").unwrap();
    host.set_id("composer-test-host");
    host.set_inner_html(MARKUP);
    document.body().unwrap().append_child(&host).unwrap();
}

fn mount_with(clear: bool) -> Composer {
    install_markup();
    if clear && let Some(storage) = storage() {
        storage.clear().ok();
    }
    js_sys::eval(FIXTURE).unwrap();
    let transport = Reflect::get(&js_sys::global(), &JsValue::from_str("transport")).unwrap();
    Composer::new(transport).unwrap()
}

fn input() -> HtmlTextAreaElement {
    document()
        .get_element_by_id("input")
        .unwrap()
        .dyn_into::<HtmlTextAreaElement>()
        .unwrap()
}

fn send() -> HtmlButtonElement {
    document()
        .get_element_by_id("send")
        .unwrap()
        .dyn_into::<HtmlButtonElement>()
        .unwrap()
}

fn element(id: &str) -> Element {
    document().get_element_by_id(id).unwrap()
}

fn set_text(text: &str) {
    input().set_value(text);
    input()
        .dispatch_event(&Event::new("input").unwrap())
        .unwrap();
}

fn key(name: &str, ctrl: bool, shift: bool, meta: bool, alt: bool) -> KeyboardEvent {
    let init = KeyboardEventInit::new();
    init.set_key(name);
    init.set_bubbles(true);
    init.set_cancelable(true);
    init.set_ctrl_key(ctrl);
    init.set_shift_key(shift);
    init.set_meta_key(meta);
    init.set_alt_key(alt);
    KeyboardEvent::new_with_keyboard_event_init_dict("keydown", &init).unwrap()
}

fn press(name: &str, ctrl: bool, shift: bool, meta: bool, alt: bool) -> KeyboardEvent {
    let event = key(name, ctrl, shift, meta, alt);
    input().dispatch_event(&event).unwrap();
    event
}

fn state(json: &str) -> JsValue {
    js_sys::JSON::parse(json).unwrap()
}

fn set_state(composer: &Composer, json: &str) {
    composer.set_state(state(json)).unwrap();
}

fn calls() -> Array {
    Reflect::get(&js_sys::global(), &JsValue::from_str("calls"))
        .unwrap()
        .dyn_into::<Array>()
        .unwrap()
}

fn calls_len() -> usize {
    calls().length() as usize
}

fn call_path(index: usize) -> String {
    let call = calls().get(index as u32);
    Reflect::get(&call, &JsValue::from_str("path"))
        .unwrap()
        .as_string()
        .unwrap()
}

fn call_body(index: usize) -> serde_json::Value {
    let call = calls().get(index as u32);
    let body = Reflect::get(&call, &JsValue::from_str("body")).unwrap();
    serde_json::from_str(&js_sys::JSON::stringify(&body).unwrap().as_string().unwrap()).unwrap()
}

fn eval(script: &str) -> JsValue {
    js_sys::eval(script).unwrap()
}

fn notice_text() -> String {
    element("notice").text_content().unwrap_or_default()
}

async fn tick() {
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        window()
            .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 0)
            .unwrap();
    });
    JsFuture::from(promise).await.unwrap();
}

async fn settle(composer: &Composer) {
    for _ in 0..100 {
        if composer.pending_attachments() == 0 {
            tick().await;
            tick().await;
            return;
        }
        tick().await;
    }
    panic!("attachments did not finish reading");
}

fn png_file() -> String {
    r#"
const raw = atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=');
const bytes = Uint8Array.from(raw, ch => ch.charCodeAt(0));
window.pngBase64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=';
window.png = new File([bytes], 'shot.png', {type: 'image/png'});
"#
    .to_owned()
}

#[wasm_bindgen_test]
async fn send_queue_and_ensure_session_keep_the_pages_wire_schema() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(
        &composer,
        r#"{"busy":false,"message_modes":["steer","queue"]}"#,
    );
    set_text("hello");
    composer.send("steer").await.unwrap();
    assert_eq!(calls_len(), 1);
    assert_eq!(call_path(0), "/api/sessions/s1/message");
    let body = call_body(0);
    assert_eq!(body["mode"], "steer");
    assert_eq!(body["text"], "hello");
    assert_eq!(body["images"], serde_json::json!([]));
    assert_eq!(body.as_object().unwrap().len(), 3);
    assert_eq!(composer.value(), "");
    assert!(input().value().is_empty());
    assert!(element("thumbs").has_attribute("hidden"));

    eval("window.reply = () => ({result: 'queued'})");
    set_text("later");
    set_state(
        &composer,
        r#"{"busy":true,"message_modes":["steer","queue"]}"#,
    );
    composer.send("queue").await.unwrap();
    assert_eq!(call_body(1)["mode"], "queue");
    assert!(!element("outbox").has_attribute("hidden"));
    let note = document()
        .query_selector("#outbox .note.queued")
        .unwrap()
        .unwrap();
    assert_eq!(note.get_attribute("data-text").as_deref(), Some("later"));
    assert_eq!(note.get_attribute("data-mode").as_deref(), Some("queue"));

    eval("window.ensureId = 'made'");
    composer.set_session(None, None).unwrap();
    set_text("first message");
    composer.send("steer").await.unwrap();
    assert_eq!(calls_len(), 3);
    assert_eq!(call_path(2), "/api/sessions/made/message");
    assert_eq!(composer.session().as_deref(), Some("made"));
    assert_eq!(composer.draft_key(), "made");
}

#[wasm_bindgen_test]
async fn queue_on_an_older_service_writes_nothing_and_keeps_the_draft() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(&composer, r#"{"busy":true}"#);
    set_text("wait until the turn ends");
    composer
        .attach_files(
            eval(
                "window.office = [new File([new Uint8Array([80,75,3,4,0])], 'paper.docx', \
             {type: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'})]; \
             window.paths = {'paper.docx': '/tmp/paper.docx'}; window.office",
            ),
            false,
        )
        .unwrap();
    settle(&composer).await;
    composer.send("queue").await.unwrap();
    assert_eq!(calls_len(), 0);
    assert_eq!(composer.value(), "wait until the turn ends");
    assert!(notice_text().contains("message has not been sent"));
    assert!(notice_text().contains("restart the local service"));
    assert!(!element("thumbs").has_attribute("hidden"));
    assert!(
        document()
            .query_selector("#thumbs .file-card")
            .unwrap()
            .is_some()
    );
}

#[wasm_bindgen_test]
async fn a_failed_send_restores_text_files_and_notice() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(
        &composer,
        r#"{"busy":false,"message_modes":["steer","queue"]}"#,
    );
    set_text("Keep my question");
    eval(
        "window.attach = [new File(['Notes\\n'], 'notes.txt', {type: 'text/plain'})]; \
         window.attach",
    );
    let files = Reflect::get(&js_sys::global(), &JsValue::from_str("attach")).unwrap();
    composer.attach_files(files, false).unwrap();
    settle(&composer).await;
    eval("window.reject = 'Offline test'");
    composer.send("steer").await.unwrap();
    assert_eq!(calls_len(), 1);
    assert_eq!(composer.value(), "Keep my question");
    assert!(notice_text().contains("Offline test"));
    assert!(!element("thumbs").has_attribute("hidden"));
    assert!(
        element("thumbs")
            .text_content()
            .unwrap()
            .contains("notes.txt")
    );
    eval("window.reject = null");
    composer.send("steer").await.unwrap();
    assert_eq!(calls_len(), 2);
    assert_eq!(
        call_body(1)["text"],
        "Keep my question\n\nnotes.txt:\n```txt\nNotes\n```"
    );
    assert_eq!(composer.value(), "");
}

#[wasm_bindgen_test]
async fn keys_send_queue_newline_and_walk_the_backlog() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(
        &composer,
        r#"{"busy":false,"message_modes":["steer","queue"]}"#,
    );

    set_text("keyboard");
    let enter = press("Enter", false, false, false, false);
    assert!(enter.default_prevented());
    tick().await;
    assert_eq!(calls_len(), 1);
    assert_eq!(call_body(0)["mode"], "steer");

    set_text("queued by key");
    press("Enter", true, false, false, false);
    tick().await;
    assert_eq!(calls_len(), 2);
    assert_eq!(call_body(1)["mode"], "queue");
    assert_eq!(call_body(1)["text"], "queued by key");

    let before = calls_len();
    set_text("1. one");
    input().set_selection_range(6, 6).unwrap();
    let newline = press("Enter", false, true, false, false);
    assert!(newline.default_prevented());
    assert_eq!(input().value(), "1. one\n2. ");
    assert_eq!(input().selection_start().unwrap().unwrap(), 10);
    assert_eq!(calls_len(), before);

    eval(
        "input.dispatchEvent(new KeyboardEvent('keydown', \
         {key: 'Enter', isComposing: true, bubbles: true, cancelable: true}))",
    );
    tick().await;
    assert_eq!(calls_len(), before);

    composer.set_sent(vec!["first message".to_owned()]);
    set_text("unfinished");
    input().set_selection_range(0, 0).unwrap();
    press("ArrowUp", false, false, false, false);
    assert_eq!(input().value(), "first message");
    press("ArrowDown", false, false, false, false);
    assert_eq!(input().value(), "unfinished");
}

#[wasm_bindgen_test]
async fn attachments_read_paste_encode_and_hold_back_send() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(
        &composer,
        r#"{"busy":false,"message_modes":["steer","queue"]}"#,
    );
    eval(&png_file());
    eval(
        "window.attach = [new File(['Notes\\n'], 'notes.txt', {type: 'text/plain'}), \
         new File([new Uint8Array([0])], 'bad.txt', {type: 'text/plain'}), \
         new File(['x'.repeat(200001)], 'large.txt', {type: 'text/plain'}), \
         new File(['spreadsheet'], 'wechat.xls', {type: 'application/vnd.ms-excel'}), \
         window.png]; \
         window.paths = {'wechat.xls': '/Users/example/temp/wechat.xls'}; window.attach",
    );
    let files = Reflect::get(&js_sys::global(), &JsValue::from_str("attach")).unwrap();
    composer.attach_files(files, false).unwrap();
    settle(&composer).await;
    assert_eq!(composer.pending_attachments(), 0);
    assert_eq!(composer.failed_attachments(), 2);
    let bad = element("thumbs").text_content().unwrap();
    assert!(bad.contains("Too large · limit 200.0 KB"), "{bad}");
    assert!(bad.contains("Not a text file"), "{bad}");
    assert!(bad.contains("wechat.xls"));
    assert!(
        document()
            .query_selector("#thumbs .file-card")
            .unwrap()
            .is_some()
    );
    assert_eq!(
        document()
            .query_selector("#thumbs .file-card")
            .unwrap()
            .unwrap()
            .get_attribute("title")
            .as_deref(),
        Some("/Users/example/temp/wechat.xls")
    );
    assert_eq!(
        document()
            .query_selector_all("#thumbs .image-thumb")
            .unwrap()
            .length(),
        1
    );

    set_text("Keep my question");
    let before = calls_len();
    composer.send("steer").await.unwrap();
    assert_eq!(calls_len(), before);
    assert!(notice_text().contains("Remove or reattach"));
    assert_eq!(composer.value(), "Keep my question");

    eval(concat!(
        "while (document.querySelector('#thumbs .bad button')) ",
        "document.querySelector('#thumbs .bad button').click()",
    ));
    assert_eq!(
        composer.failed_attachments(),
        0,
        "{}",
        element("thumbs").text_content().unwrap()
    );
    assert_eq!(composer.pending_attachments(), 0);
    composer.send("steer").await.unwrap();
    assert_eq!(calls_len(), before + 1);
    let body = call_body(before);
    assert!(
        body["text"]
            .as_str()
            .unwrap()
            .contains("notes.txt:\n```txt\nNotes\n```")
    );
    assert!(
        body["text"]
            .as_str()
            .unwrap()
            .contains("/Users/example/temp/wechat.xls")
    );
    assert_eq!(body["images"][0]["name"], "shot.png");
    assert_eq!(
        body["images"][0]["data"].as_str().unwrap(),
        eval("window.pngBase64").as_string().unwrap()
    );
}

#[wasm_bindgen_test]
async fn pasted_files_and_paths_insert_follow_the_page() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(
        &composer,
        r#"{"busy":false,"message_modes":["steer","queue"]}"#,
    );
    eval(
        "const data = new DataTransfer(); \
         data.items.add(new File(['pasted'], 'pasted.md', {type: 'text/markdown'})); \
         input.dispatchEvent(new ClipboardEvent('paste', {clipboardData: data, bubbles: true, \
           cancelable: true}));",
    );
    settle(&composer).await;
    assert!(
        element("thumbs")
            .text_content()
            .unwrap()
            .contains("pasted.md")
    );

    eval(
        "window.paths = {'a b.pdf': '/tmp/a b.pdf'}; \
         window.files = [new File([new Uint8Array([1])], 'a b.pdf', {type: 'application/pdf'})]; \
         window.files",
    );
    let files = Reflect::get(&js_sys::global(), &JsValue::from_str("files")).unwrap();
    composer.attach_files(files, true).unwrap();
    assert_eq!(input().value(), "\"/tmp/a b.pdf\" ");
    assert!(
        element("thumbs")
            .query_selector(".file-card")
            .unwrap()
            .is_none()
    );
    let toasts = Reflect::get(&js_sys::global(), &JsValue::from_str("toasts")).unwrap();
    assert!(
        js_sys::JSON::stringify(&toasts)
            .unwrap()
            .as_string()
            .unwrap()
            .contains("Paths inserted only")
    );
}

#[wasm_bindgen_test]
async fn send_button_disables_for_pending_reads_and_stop_is_interrupt() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(
        &composer,
        r#"{"busy":true,"steer":true,"message_modes":["steer","queue"]}"#,
    );
    assert!(send().class_list().contains("stop"));
    assert!(!send().disabled());
    assert_eq!(send().title(), "Stop (Esc)");
    assert!(
        element("hint")
            .text_content()
            .unwrap()
            .contains("Enter steers")
    );
    assert!(
        element("hint")
            .text_content()
            .unwrap()
            .contains("Enter queues")
    );

    set_state(
        &composer,
        r#"{"busy":true,"steer":true,"stopping":true,"message_modes":["steer","queue"]}"#,
    );
    assert!(send().disabled());
    assert!(send().class_list().contains("stopping"));
    assert_eq!(send().title(), "Stopping…");
    assert!(
        element("hint")
            .text_content()
            .unwrap()
            .contains("Stopping…")
    );

    set_state(
        &composer,
        r#"{"busy":true,"steer":true,"stopping":false,"message_modes":["steer","queue"]}"#,
    );
    composer.stop().await.unwrap();
    assert_eq!(calls_len(), 1);
    assert_eq!(call_path(0), "/api/sessions/s1/interrupt");
    assert_eq!(call_body(0), serde_json::json!({}));
    assert!(send().disabled());
    assert!(
        element("hint")
            .text_content()
            .unwrap()
            .contains("Stopping…")
    );

    eval("window.reject = 'Stop failed'");
    set_state(
        &composer,
        r#"{"busy":true,"steer":true,"stopping":false,"message_modes":["steer","queue"]}"#,
    );
    composer.stop().await.unwrap();
    assert!(notice_text().contains("Stop failed"));
    assert!(!send().disabled());
    assert!(!send().class_list().contains("stopping"));
    eval("window.reject = null");

    eval(
        "window.slow = new File(['slow'], 'slow.txt', {type: 'text/plain'}); \
         window.slow.text = () => new Promise(resolve => { window.releaseText = resolve; }); \
         window.slow",
    );
    let slow = Reflect::get(&js_sys::global(), &JsValue::from_str("slow")).unwrap();
    composer
        .attach_files(Array::of1(&slow).into(), false)
        .unwrap();
    tick().await;
    assert!(send().disabled(), "a pending read holds the button");
    eval("window.releaseText('slow contents')");
    settle(&composer).await;
    assert!(!send().disabled());
    assert!(
        element("thumbs")
            .text_content()
            .unwrap()
            .contains("slow.txt")
    );
}

#[wasm_bindgen_test]
async fn drafts_follow_the_session_and_a_new_folder_and_survive_reload() {
    let composer = mount();
    composer.set_session(Some("a".to_owned()), None).unwrap();
    set_text("alpha");
    composer.set_session(Some("b".to_owned()), None).unwrap();
    assert_eq!(composer.value(), "");
    set_text("beta");
    composer.set_session(Some("a".to_owned()), None).unwrap();
    assert_eq!(composer.value(), "alpha");
    composer.set_session(None, Some("/p".to_owned())).unwrap();
    assert_eq!(composer.value(), "");
    set_text("new draft");
    composer.set_session(Some("a".to_owned()), None).unwrap();
    assert_eq!(composer.value(), "alpha");
    composer.set_session(None, Some("/q".to_owned())).unwrap();
    set_text("q draft");
    composer.set_session(Some("b".to_owned()), None).unwrap();
    assert_eq!(composer.value(), "beta");
    composer.set_session(None, Some("/q".to_owned())).unwrap();
    assert_eq!(composer.value(), "q draft");
    composer.save_drafts();
    let stored = eval("localStorage.getItem('freehand.drafts')")
        .as_string()
        .unwrap();
    let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored["a"], "alpha");
    assert_eq!(stored["b"], "beta");
    assert_eq!(stored["new:/q"], "q draft");

    composer.set_session(Some("a".to_owned()), None).unwrap();
    eval("window.attach = [new File(['Notes'], 'notes.txt', {type: 'text/plain'})]; window.attach");
    let files = Reflect::get(&js_sys::global(), &JsValue::from_str("attach")).unwrap();
    composer.attach_files(files, false).unwrap();
    settle(&composer).await;
    composer.set_session(Some("b".to_owned()), None).unwrap();
    assert!(element("thumbs").has_attribute("hidden"));
    composer.set_session(Some("a".to_owned()), None).unwrap();
    assert_eq!(composer.value(), "alpha");
    assert!(
        element("thumbs")
            .text_content()
            .unwrap()
            .contains("notes.txt")
    );

    composer.save_drafts();
    drop(composer);
    let reloaded = mount_with(false);
    reloaded.set_session(Some("a".to_owned()), None).unwrap();
    assert_eq!(reloaded.value(), "alpha");
    assert!(
        element("thumbs")
            .text_content()
            .unwrap()
            .contains("notes.txt")
    );
}

#[wasm_bindgen_test]
async fn queue_cards_render_take_back_and_follow_events() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(
        &composer,
        r#"{"busy":true,"message_modes":["steer","queue"],"queued_messages":[
             {"id":"q1","text":"one","mode":"queue","images":[]},
             {"id":"q2","text":"two","mode":"steer","images":[]}]}"#,
    );
    assert_eq!(element("outbox").child_element_count(), 2);
    assert_eq!(
        document()
            .query_selector("#outbox .note.queued")
            .unwrap()
            .unwrap()
            .get_attribute("data-id")
            .as_deref(),
        Some("q1")
    );
    set_text("Draft already here");
    eval(
        "window.reply = call => call.path.endsWith('/unqueue') \
           ? {state: {queued_messages: [{id: 'q2', text: 'two', mode: 'steer', images: []}]}} \
           : {result: 'started'}",
    );
    document()
        .query_selector("#outbox .link")
        .unwrap()
        .unwrap()
        .dyn_into::<HtmlButtonElement>()
        .unwrap()
        .click();
    tick().await;
    tick().await;
    let last = calls_len() - 1;
    assert_eq!(call_path(last), "/api/sessions/s1/unqueue");
    assert_eq!(call_body(last)["text"], "one");
    assert_eq!(call_body(last)["queue_id"], "q1");
    assert_eq!(input().value(), "one\n\nDraft already here");
    assert_eq!(element("outbox").child_element_count(), 1);
    assert_eq!(
        document()
            .query_selector("#outbox .note.queued")
            .unwrap()
            .unwrap()
            .get_attribute("data-id")
            .as_deref(),
        Some("q2")
    );

    composer
        .apply_event(state(
            r#"{"type":"user","text":"two","queue_id":"q2","queued":true}"#,
        ))
        .unwrap();
    assert!(element("outbox").has_attribute("hidden"));
    assert_eq!(element("outbox").child_element_count(), 0);

    set_text("typed");
    composer
        .apply_event(state(
            r#"{"type":"returned","texts":["later"],
                "images":[{"name":"shot.png","data":"aGVsbG8="}]}"#,
        ))
        .unwrap();
    assert_eq!(input().value(), "later\n\ntyped");
    assert!(notice_text().contains("back in the input"));
    assert!(document().query_selector("#thumbs img").unwrap().is_some());

    set_state(&composer, r#"{"busy":true,"queued":["waiting text"]}"#);
    assert_eq!(element("outbox").child_element_count(), 1);
    composer
        .apply_event(state(r#"{"type":"turn_end","status":"replied"}"#))
        .unwrap();
    assert!(element("outbox").has_attribute("hidden"));
}

async fn wait_until(check: impl Fn() -> bool) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tick().await;
    }
    panic!("the condition did not hold");
}

fn popup_keys() -> Vec<String> {
    let buttons = document().query_selector_all("#popup button .k").unwrap();
    (0..buttons.length())
        .filter_map(|index| buttons.get(index).and_then(|node| node.text_content()))
        .collect()
}

fn effects() -> Vec<String> {
    let value = Reflect::get(&js_sys::global(), &JsValue::from_str("effects")).unwrap();
    Array::from(&value)
        .iter()
        .filter_map(|value| value.as_string())
        .collect()
}

#[wasm_bindgen_test]
async fn the_slash_menu_runs_a_local_command_and_keeps_service_commands_as_messages() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(&composer, r#"{"busy":false}"#);

    set_text("/he");
    assert!(!element("popup").has_attribute("hidden"));
    assert_eq!(popup_keys(), ["/help"]);
    let enter = press("Enter", false, false, false, false);
    assert!(enter.default_prevented());
    tick().await;
    assert_eq!(
        Reflect::get(&js_sys::global(), &JsValue::from_str("dialogs"))
            .unwrap()
            .as_f64(),
        Some(1.0)
    );
    assert_eq!(input().value(), "");
    assert!(element("popup").has_attribute("hidden"));

    eval(
        "window.serverCommands = [{name: 'servercmd', description: 'from the service'}]; \
         window.serverCommands",
    );
    set_text("/ser");
    assert_eq!(popup_keys(), ["/servercmd"]);
    press("Enter", false, false, false, false);
    tick().await;
    assert_eq!(input().value(), "/servercmd ");
    assert!(element("popup").has_attribute("hidden"));
    assert_eq!(
        effects(),
        Vec::<String>::new(),
        "a service command is a message"
    );
}

#[wasm_bindgen_test]
async fn a_file_mention_inserts_the_server_path_at_the_caret() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(&composer, r#"{"busy":false}"#);
    eval(
        "window.__realFetch = window.__realFetch || window.fetch; \
         window.fetch = (input, init) => String(input).includes('/api/files') \
           ? Promise.resolve(new Response(JSON.stringify({files: ['src/main.rs']}), \
             {status: 200, headers: {'Content-Type': 'application/json'}})) \
           : window.__realFetch(input, init); \
         document.getElementById('input').focus(); true",
    );
    set_text("@src");
    wait_until(|| !element("popup").has_attribute("hidden")).await;
    assert_eq!(popup_keys(), ["src/main.rs"]);
    press("Tab", false, false, false, false);
    tick().await;
    assert_eq!(input().value(), "src/main.rs ");
    assert_eq!(input().selection_start().unwrap().unwrap(), 12);
    assert!(element("popup").has_attribute("hidden"));
}

#[wasm_bindgen_test]
async fn a_drop_attaches_its_files_to_the_message() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(&composer, r#"{"busy":false}"#);
    eval(
        "const data = new DataTransfer(); \
         data.items.add(new File(['dropped'], 'dropped.txt', {type: 'text/plain'})); \
         document.dispatchEvent(new DragEvent('drop', {dataTransfer: data, bubbles: true, \
           cancelable: true})); true",
    );
    settle(&composer).await;
    assert!(
        element("thumbs")
            .text_content()
            .unwrap()
            .contains("dropped.txt")
    );
}

#[wasm_bindgen_test]
async fn one_native_desktop_drop_attaches_its_file_once_and_keeps_shift_paths() {
    let composer = mount();
    composer.set_session(Some("s1".to_owned()), None).unwrap();
    set_state(&composer, r#"{"busy":false}"#);
    eval(
        "window.__droppedPaths = []; window.desktopData = {'/tmp/notes.txt': 'Tm90ZXM='}; \
         window.__desktopDrops[window.__desktopDrops.length - 1](['/tmp/notes.txt'], false); true",
    );
    wait_until(|| {
        element("thumbs")
            .text_content()
            .unwrap_or_default()
            .contains("notes.txt")
    })
    .await;
    let cards = document()
        .query_selector_all("#thumbs .file")
        .unwrap()
        .length();
    assert_eq!(
        cards,
        1,
        "one native drop attaches one file once: {}",
        element("thumbs").text_content().unwrap_or_default()
    );
    assert_eq!(
        eval("window.__droppedPaths.length").as_f64(),
        Some(1.0),
        "the bridge read the path once"
    );

    composer.set_session(None, Some("/tmp".to_owned())).unwrap();
    eval(
        "window.__droppedPaths = []; \
         window.__desktopDrops[window.__desktopDrops.length - 1](['/tmp/binary.bin'], true); true",
    );
    wait_until(|| input().value().contains("/tmp/binary.bin")).await;
    assert_eq!(
        eval("JSON.stringify(window.__droppedPaths)").as_string(),
        Some(r#"[["/tmp/binary.bin",false]]"#.to_owned()),
        "shift asks for the path, not the contents"
    );
    assert!(
        element("thumbs")
            .text_content()
            .unwrap_or_default()
            .is_empty(),
        "a shifted path is text, not an attachment card"
    );
    let toasts = Reflect::get(&js_sys::global(), &JsValue::from_str("toasts")).unwrap();
    assert!(
        js_sys::JSON::stringify(&toasts)
            .unwrap()
            .as_string()
            .unwrap()
            .contains("Paths inserted only")
    );
}

#[wasm_bindgen_test]
async fn carrying_a_draft_keeps_the_input_and_moves_it_to_the_new_session() {
    let composer = mount();
    composer
        .set_session(None, Some("/work".to_owned()))
        .expect("the new-session page");
    composer
        .restore("carry me".to_owned(), JsValue::NULL)
        .expect("type");
    assert_eq!(input().value(), "carry me");
    composer
        .carry_session(Some("session-carry".to_owned()), Some("/work".to_owned()))
        .expect("carry");
    assert_eq!(composer.draft_key(), "session-carry");
    assert_eq!(input().value(), "carry me", "the input stays in place");
    composer
        .set_session(None, Some("/work".to_owned()))
        .expect("back to the new page");
    assert_eq!(
        input().value(),
        "",
        "the old new-session draft was moved, not duplicated"
    );
}
