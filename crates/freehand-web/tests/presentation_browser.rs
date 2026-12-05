//! Real-Chrome proof for the page's presentation helpers: toasts and their timers, the notice and its
//! diagnostics, copy feedback, the theme, follow/latest, the working clock, the welcome page, the
//! resize handles with their stored widths, markdown focus preservation, and header state.

#![cfg(target_arch = "wasm32")]

use freehand_web::presentation_wasm::PagePresentation;
use js_sys::{Promise, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::*;
use web_sys::{Document, Element, HtmlElement, KeyboardEvent, KeyboardEventInit, Window};

wasm_bindgen_test_configure!(run_in_browser);

const MARKUP: &str = r#"
<div id="presentation-test">
  <style>
    #side { width: var(--sidebar-width, 264px); }
    #drawer { width: var(--drawer-width, 500px); }
  </style>
  <div id="app">
    <aside id="side"></aside>
    <aside id="drawer" hidden></aside>
    <main>
      <header id="head">
        <h1 id="title" tabindex="0">New conversation</h1>
        <span id="crumb"></span>
        <button id="more" disabled></button>
        <button id="new"></button>
      </header>
      <div id="log"></div>
      <div id="announce" role="status"></div>
      <button id="latest" hidden></button>
      <div id="notice" hidden></div>
      <div id="composer"></div>
      <input id="input">
    </main>
  </div>
  <div id="toasts"></div>
</div>
"#;

const FIXTURE: &str = r#"
(() => {
  const present = window.__present = {
    calls: { opened: [], connect: [], pick: 0, model: 0, changes: 0, bound: [], prefetch: 0 },
    sync: false,
    rows: [{ id: "other", busy: false }],
    view: {
      cwd: "/home/u/project",
      overview: { home: "/home/u", version: "9.0", ready: true, message_modes: ["queue"] },
      session: null, state: null, turnStart: 0, userMessages: new Set(), sent: [],
      notify: "system", stuck: true, unseenContent: false,
    },
    changes: undefined,
  };
  present.composer = {
    state: null, sent: undefined,
    set_state(state) { this.state = state; },
    set_sent(sent) { this.sent = sent; },
  };
  present.transcript = {
    cleared: 0, session: "unset", history: null, busy: null,
    clear() { this.cleared++; },
    set_session(session) { this.session = session; },
    replay(history, busy) { this.history = history; this.busy = busy; },
  };
  present.events = {
    hydrated: "unset", shown: [],
    hydrateHistory(history) { this.hydrated = history; },
    show(event) { this.shown.push(event); },
  };
  present.sidebar = {
    seen: new Set(["other"]),
    updated_since_seen(id) { return this.seen.has(String(id)); },
  };
  present.hooks = {
    openSession: (id) => { present.calls.opened.push(id); },
    connect: (tab) => { present.calls.connect.push(tab); },
    pickProject: () => { present.calls.pick++; },
    serviceTile: (id) => {
      const tile = document.createElement("span");
      tile.className = "svc-mark svc-" + id;
      return tile;
    },
    bindReplyImages: (node) => { present.calls.bound.push(node); },
    syncModels: () => present.sync,
    prefetchModels: () => { present.calls.prefetch++; },
    drawModel: () => { present.calls.model++; },
    setChanges: (changes) => { present.calls.changes++; present.changes = changes; },
    sessionGroups: () => present.rows.length ? [{ sessions: present.rows }] : [],
    composer: () => present.composer,
    transcript: () => present.transcript,
    events: () => present.events,
    sidebar: () => present.sidebar,
    sessionMenu: (id, title, flags, anchor, extra) => {
      present.calls.menu = {id, title, flags, extra};
      return ["This session", ["Rename", () => { present.calls.renamed = true; }], ...extra];
    },
    undo: () => { present.calls.undo = (present.calls.undo || 0) + 1; },
    pickRewind: () => { present.calls.rewind = (present.calls.rewind || 0) + 1; },
    showContext: () => { present.calls.context = (present.calls.context || 0) + 1; },
    copyLast: () => { present.calls.copyLast = (present.calls.copyLast || 0) + 1; },
    loadOverview: () => { present.calls.loadOverview = (present.calls.loadOverview || 0) + 1; },
  };
  return present;
})()
"#;

fn window() -> Window {
    web_sys::window().unwrap()
}

fn document() -> Document {
    window().document().unwrap()
}

fn eval(script: &str) -> JsValue {
    js_sys::eval(script).expect("the fixture script runs")
}

async fn wait(ms: i32) {
    let promise = Promise::new(&mut |resolve, _reject| {
        window()
            .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms)
            .unwrap();
    });
    JsFuture::from(promise).await.unwrap();
}

fn element(id: &str) -> Element {
    document().get_element_by_id(id).unwrap()
}

fn mount_presenter() -> PagePresentation {
    if let Some(host) = document().get_element_by_id("presentation-test") {
        host.remove();
    }
    if let Ok(nodes) = document().query_selector_all("#toasts, .pop") {
        for index in 0..nodes.length() {
            if let Some(node) = nodes.item(index)
                && let Some(parent) = node.parent_node()
            {
                let _ = parent.remove_child(&node);
            }
        }
    }
    let host = document().create_element("div").unwrap();
    host.set_inner_html(MARKUP);
    document().body().unwrap().append_child(&host).unwrap();
    let present = eval(FIXTURE);
    let view = Reflect::get(&present, &JsValue::from_str("view")).unwrap();
    let hooks = Reflect::get(&present, &JsValue::from_str("hooks")).unwrap();
    PagePresentation::new(view, JsValue::NULL, element("log"), hooks).unwrap()
}

fn text(id: &str) -> String {
    element(id).text_content().unwrap_or_default()
}

fn pressed(key: &str) {
    let init = KeyboardEventInit::new();
    init.set_key(key);
    init.set_bubbles(true);
    let event = KeyboardEvent::new_with_keyboard_event_init_dict("keydown", &init).unwrap();
    let handle = element("side")
        .query_selector(".resize-side")
        .unwrap()
        .unwrap();
    handle
        .dispatch_event(event.unchecked_ref::<web_sys::Event>())
        .unwrap();
}

#[wasm_bindgen_test]
async fn toasts_are_marked_timed_and_actionable() {
    let presenter = mount_presenter();
    let done = presenter
        .toast("all done", JsValue::NULL, JsValue::from_str("done"))
        .unwrap();
    assert_eq!(text("toasts"), "All done");
    assert!(done.query_selector(".toast-mark").unwrap().is_some());

    let action = eval("window.__actioned = false; ['Open', () => { window.__actioned = true; }]");
    let with_action = presenter.toast("open it", action, JsValue::NULL).unwrap();
    assert_eq!(text("toasts"), "All doneOpen itOpen");
    with_action
        .query_selector("button")
        .unwrap()
        .unwrap()
        .unchecked_ref::<HtmlElement>()
        .click();
    assert_eq!(eval("window.__actioned"), JsValue::TRUE);
    assert!(
        !with_action.is_connected(),
        "a pressed action closes its toast"
    );

    assert!(done.is_connected());
    wait(3400).await;
    assert!(
        !done.is_connected(),
        "a toast without a button leaves after its time"
    );
}

#[wasm_bindgen_test]
fn the_notice_carries_diagnostics_and_restores_focus() {
    let presenter = mount_presenter();
    eval(
        "Object.defineProperty(navigator, 'clipboard', {configurable: true, value: undefined}); true",
    );
    presenter.record_diag("ui", JsValue::from_str("first detail"));
    presenter.notice("Something broke", true).unwrap();
    let notice = element("notice");
    assert!(!notice.has_attribute("hidden"));
    assert_eq!(
        notice.text_content().unwrap_or_default(),
        "Something brokeCopy diagnostics✕"
    );
    let button = notice
        .query_selector(".btn")
        .unwrap()
        .expect("diagnostics button");
    assert_eq!(button.text_content().as_deref(), Some("Copy diagnostics"));

    let close = notice
        .query_selector(".close")
        .unwrap()
        .expect("close button");
    close.unchecked_ref::<HtmlElement>().click();
    assert!(notice.has_attribute("hidden"));
    assert_eq!(document().active_element().unwrap().id(), "input");

    presenter.record_diag("ui", JsValue::from_str("second detail"));
    presenter.notice("Again", true).unwrap();
    let payload = eval("window.__present.view.overview.version");
    assert_eq!(payload, JsValue::from_str("9.0"));
}

#[wasm_bindgen_test]
async fn copy_writes_and_marks_the_button_until_it_expires() {
    let presenter = mount_presenter();
    eval(
        "Object.defineProperty(navigator, 'clipboard', {configurable: true, \
value: {writeText(text) { window.__copied = text; return Promise.resolve(); }}}); true",
    );
    let button = eval(
        "var button = document.createElement('button'); button.id='copy'; button.title='Copy'; \
button.setAttribute('aria-label','Copy reply'); button.innerHTML='<svg class=\"i\"></svg>Copy'; \
document.getElementById('composer').append(button); button",
    );
    let button = button.dyn_into::<Element>().unwrap();
    let copied = presenter.copy(
        "hello".to_owned(),
        "reply copied".to_owned(),
        button.clone().into(),
    );
    JsFuture::from(copied).await.unwrap();
    assert_eq!(eval("window.__copied"), JsValue::from_str("hello"));
    assert!(button.class_list().contains("copied"));
    assert_eq!(button.get_attribute("title").as_deref(), Some("Copied"));
    assert!(button.query_selector("svg").unwrap().is_some());
    wait(60).await;
    assert_eq!(text("announce"), "reply copied");
    wait(1700).await;
    assert!(!button.class_list().contains("copied"));
    assert_eq!(button.get_attribute("title").as_deref(), Some("Copy"));
    assert_eq!(
        button.get_attribute("aria-label").as_deref(),
        Some("Copy reply")
    );
    assert!(button.inner_html().contains("Copy"));
}

#[wasm_bindgen_test]
async fn theme_follow_latest_and_the_working_clock_follow_the_page() {
    let presenter = mount_presenter();
    let root = document().document_element().unwrap();
    presenter.apply_theme(JsValue::from_str("light")).unwrap();
    assert_eq!(root.get_attribute("data-theme").as_deref(), Some("light"));
    presenter.apply_theme(JsValue::NULL).unwrap();
    assert!(root.get_attribute("data-theme").is_none());

    let log = element("log");
    log.set_attribute("style", "height: 100px; overflow: auto")
        .unwrap();
    let body = document().create_element("div").unwrap();
    body.set_attribute("style", "height: 1000px").unwrap();
    log.append_child(&body).unwrap();
    presenter.to_bottom().unwrap();
    assert_eq!(eval("window.__present.view.stuck"), JsValue::TRUE);
    assert!(element("latest").has_attribute("hidden"));

    eval(
        "window.__present.view.session = 'session-a'; \
document.getElementById('log').scrollTop = 0; true",
    );
    presenter.follow_scroll().unwrap();
    assert_eq!(eval("window.__present.view.stuck"), JsValue::FALSE);
    assert!(!element("latest").has_attribute("hidden"));
    assert_eq!(text("latest"), "Back to latest ↓");

    let event = eval("({type: 'text', text: 'streamed', delta: 'x'})");
    presenter.show(event).unwrap();
    assert_eq!(eval("window.__present.view.unseenContent"), JsValue::TRUE);
    assert_eq!(text("latest"), "New content · Back to latest ↓");

    presenter.latest().unwrap();
    assert_eq!(eval("window.__present.view.stuck"), JsValue::TRUE);
    assert_eq!(eval("window.__present.view.unseenContent"), JsValue::FALSE);

    let turn = document().create_element("details").unwrap();
    turn.set_class_name("turn live");
    let summary = document().create_element("summary").unwrap();
    let took = document().create_element("span").unwrap();
    took.set_class_name("took");
    summary.append_child(&took).unwrap();
    turn.append_child(&summary).unwrap();
    log.append_child(&turn).unwrap();
    eval("window.__present.view.turnStart = Date.now() - 3000; true");
    presenter.set_working(true).unwrap();
    wait(1100).await;
    assert!(
        matches!(took.text_content().as_deref(), Some("3s") | Some("4s")),
        "the working clock: {:?}",
        took.text_content()
    );
    presenter.set_working(false).unwrap();
    assert_eq!(
        eval("window.__present.view.turnStart"),
        JsValue::from_f64(0.0)
    );
}

#[wasm_bindgen_test]
fn the_welcome_page_offers_services_and_the_chosen_project() {
    let presenter = mount_presenter();
    let drawn = presenter.welcome(false).unwrap();
    element("log").append_child(&drawn).unwrap();
    let welcome = element("log").query_selector(".welcome").unwrap().unwrap();
    assert_eq!(
        welcome
            .query_selector_all(".welcome-brand img")
            .unwrap()
            .length(),
        2
    );
    assert!(
        welcome
            .query_selector(".welcome-tagline img")
            .unwrap()
            .is_some()
    );
    let where_ = welcome.query_selector("button.where").unwrap().unwrap();
    assert!(
        where_
            .text_content()
            .unwrap_or_default()
            .contains("project")
    );
    where_.unchecked_ref::<HtmlElement>().click();
    assert_eq!(eval("window.__present.calls.pick"), JsValue::from_f64(1.0));

    eval("window.__present.view.overview.ready = false; true");
    let setup = presenter.welcome(true).unwrap();
    assert_eq!(setup.query_selector_all(".setup-tile").unwrap().length(), 4);
    assert!(
        setup
            .text_content()
            .unwrap_or_default()
            .contains("Pick the service")
    );
    let first = setup.query_selector(".setup-tile").unwrap().unwrap();
    first.unchecked_ref::<HtmlElement>().click();
    assert_eq!(
        eval("window.__present.calls.connect[0]"),
        JsValue::from_str("chatgpt")
    );
}

#[wasm_bindgen_test]
fn markdown_keeps_focus_code_and_images_across_a_redraw() {
    let presenter = mount_presenter();
    let node = document().create_element("div").unwrap();
    node.set_class_name("say");
    node.set_inner_html(
        "<div class=\"code\"><div class=\"code-bar\"><span>rust</span>\
<button id=\"inside\">inside</button></div>\
<pre><code>fn main() {}</code></pre></div>",
    );
    element("log").append_child(&node).unwrap();
    let focus = node.query_selector("#inside").unwrap().unwrap();
    focus.unchecked_ref::<HtmlElement>().focus().unwrap();
    let code = node.query_selector(".code").unwrap().unwrap();
    presenter
        .render_markdown(
            node.clone(),
            "**bold**\n\n```rust\nfn main() {}\n```\n\n![shot](a.png)".to_owned(),
        )
        .unwrap();
    assert!(node.text_content().unwrap_or_default().contains("bold"));
    let kept = node.query_selector(".code").unwrap().unwrap();
    assert!(kept.is_same_node(Some(code.unchecked_ref::<web_sys::Node>())));
    assert_eq!(
        document().active_element().unwrap().id(),
        "inside",
        "the focused control survives the replacement"
    );
    assert_eq!(
        eval("window.__present.calls.bound.length"),
        JsValue::from_f64(1.0)
    );
    assert!(
        node.query_selector("img.md-img[data-path=\"a.png\"]")
            .unwrap()
            .is_some()
    );
}

#[wasm_bindgen_test]
fn resizing_stores_widths_and_keys_move_them() {
    let presenter = mount_presenter();
    let storage = window().local_storage().unwrap().unwrap();
    storage.remove_item("freehand.sideWidth").unwrap();
    storage.remove_item("freehand.drawerWidth").unwrap();
    presenter.init_panel_resize().unwrap();
    let handle = element("side")
        .query_selector(".resize-side")
        .unwrap()
        .unwrap();
    assert_eq!(handle.get_attribute("role").as_deref(), Some("separator"));
    assert_eq!(
        handle.get_attribute("aria-valuenow").as_deref(),
        Some("264")
    );
    handle.unchecked_ref::<HtmlElement>().focus().unwrap();
    pressed("ArrowRight");
    assert_eq!(
        element("app")
            .unchecked_ref::<HtmlElement>()
            .style()
            .get_property_value("--sidebar-width")
            .unwrap(),
        "284px"
    );
    assert_eq!(
        storage.get_item("freehand.sideWidth").unwrap().as_deref(),
        Some("284")
    );
    pressed("Home");
    assert_eq!(
        element("app")
            .unchecked_ref::<HtmlElement>()
            .style()
            .get_property_value("--sidebar-width")
            .unwrap(),
        "210px"
    );
    assert_eq!(
        handle.get_attribute("aria-valuenow").as_deref(),
        Some("210")
    );

    storage.set_item("freehand.drawerWidth", "400").unwrap();
    let presenter = mount_presenter();
    presenter.init_panel_resize().unwrap();
    assert_eq!(
        element("app")
            .unchecked_ref::<HtmlElement>()
            .style()
            .get_property_value("--drawer-width")
            .unwrap(),
        "400px"
    );
    assert_eq!(
        element("drawer")
            .query_selector(".resize-drawer")
            .unwrap()
            .unwrap()
            .get_attribute("aria-valuenow")
            .as_deref(),
        Some("400")
    );
}

#[wasm_bindgen_test]
fn header_state_composer_and_title_follow_the_page() {
    let presenter = mount_presenter();
    eval("window.__present.sync = true; true");
    let state = eval(
        "({title: 'Header acceptance', cwd: '/home/u/project', project: null, busy: true, \
archived: true, since: Date.now() / 1000 - 5, message_modes: ['queue']})",
    );
    presenter.set_state(state.clone()).unwrap();
    assert_eq!(text("title"), "Header acceptance");
    assert!(element("title").class_list().contains("archived"));
    assert_eq!(text("crumb"), "No project");
    assert_eq!(
        element("crumb").get_attribute("title").as_deref(),
        Some("/home/u/project")
    );
    assert_eq!(element("more").get_attribute("disabled"), None);
    assert!(!element("new").has_attribute("aria-current"));
    assert!(element("composer").class_list().contains("busy"));
    assert_eq!(eval("window.__present.calls.model"), JsValue::from_f64(1.0));
    assert_eq!(
        eval("window.__present.calls.prefetch"),
        JsValue::from_f64(1.0)
    );
    assert_eq!(
        eval("window.__present.composer.state.message_modes[0]"),
        JsValue::from_str("queue")
    );
    assert_eq!(eval("window.__present.composer.state.busy"), JsValue::TRUE);
    assert_eq!(document().title(), "● Header acceptance · Freehand");

    presenter.set_stopping(true).unwrap();
    assert_eq!(eval("window.__present.view.state.stopping"), JsValue::TRUE);

    eval(
        "window.__present.rows = [{id: 'other', busy: false}]; \
window.__present.view.state = {title: 'Header acceptance', busy: false}; true",
    );
    presenter.draw_title().unwrap();
    assert_eq!(document().title(), "✓ Header acceptance · Freehand");

    eval(
        "window.__present.view.state = {title: 'Header acceptance', busy: true, stopping: false}; true",
    );
    presenter.set_state(JsValue::NULL).unwrap();
    assert_eq!(text("title"), "New conversation");
    assert!(element("more").has_attribute("disabled"));
    assert_eq!(
        element("new").get_attribute("aria-current").as_deref(),
        Some("page")
    );
    assert_eq!(
        eval("window.__present.calls.changes"),
        JsValue::from_f64(1.0)
    );
    assert_eq!(eval("window.__present.changes"), JsValue::NULL);
}

#[wasm_bindgen_test]
fn history_replays_through_the_transcript_and_its_empty_case_draws_the_welcome() {
    let presenter = mount_presenter();
    presenter.draw_history(eval("[]"), false).unwrap();
    assert_eq!(
        eval("window.__present.transcript.cleared"),
        JsValue::from_f64(1.0)
    );
    assert!(element("log").query_selector(".welcome").unwrap().is_some());
    presenter
        .draw_history(eval("[{type: 'user', text: 'hi'}]"), true)
        .unwrap();
    assert_eq!(
        eval("window.__present.transcript.history[0].text"),
        JsValue::from_str("hi")
    );
    assert_eq!(eval("window.__present.transcript.busy"), JsValue::TRUE);
    assert_eq!(
        eval("window.__present.events.hydrated.length"),
        JsValue::from_f64(1.0)
    );
    assert_eq!(eval("window.__present.transcript.session"), JsValue::NULL);
}

#[wasm_bindgen_test]
fn a_finished_other_session_toasts_and_keeps_a_session_duplicate_once() {
    let presenter = mount_presenter();
    eval(
        "Object.defineProperty(document, 'hasFocus', {configurable: true, value: () => true}); \
window.__present.view.notify = 'system'; true",
    );
    presenter
        .ended(
            JsValue::from_str("other"),
            JsValue::from_str("Other chat"),
            JsValue::from_str("The model is done."),
        )
        .unwrap();
    assert!(text("toasts").contains("“Other chat” is done"));
    assert!(
        element("toasts")
            .query_selector(".toast-mark")
            .unwrap()
            .is_some()
    );

    let event = eval("({type: 'user', n: 1, seq: 4, text: 'hello'})");
    presenter.show(event.clone()).unwrap();
    presenter.show(event).unwrap();
    assert_eq!(
        eval("window.__present.events.shown.length"),
        JsValue::from_f64(1.0)
    );
}

#[wasm_bindgen_test]
async fn code_actions_copy_and_wrap_in_place() {
    let presenter = mount_presenter();
    eval(
        "Object.defineProperty(navigator, 'clipboard', {configurable: true, \
value: {writeText(text) { window.__copied = text; return Promise.resolve(); }}}); \
document.getElementById('log').innerHTML = \
'<div class=\"code\"><div class=\"code-bar\"><button data-copy>copy</button>\
<button data-wrap>wrap</button><span>txt</span></div>\
<pre><code>one long line</code></pre></div>'; true",
    );
    let wrap = element("log")
        .query_selector("[data-wrap]")
        .unwrap()
        .unwrap();
    let event = eval("({target: document.querySelector('[data-wrap]')})");
    presenter.code_action(event).unwrap();
    assert!(
        element("log")
            .query_selector(".code")
            .unwrap()
            .unwrap()
            .class_list()
            .contains("wrap")
    );
    assert_eq!(wrap.get_attribute("aria-pressed").as_deref(), Some("true"));
    assert_eq!(wrap.get_attribute("title").as_deref(), Some("Unwrap lines"));
    let event = eval("({target: document.querySelector('[data-wrap]')})");
    presenter.code_action(event).unwrap();
    assert!(
        !element("log")
            .query_selector(".code")
            .unwrap()
            .unwrap()
            .class_list()
            .contains("wrap")
    );
    assert_eq!(wrap.get_attribute("aria-pressed").as_deref(), Some("false"));
    let event = eval("({target: document.querySelector('[data-copy]')})");
    presenter.code_action(event).unwrap();
    wait(30).await;
    assert_eq!(eval("window.__copied"), JsValue::from_str("one long line"));
}

#[wasm_bindgen_test]
async fn the_session_menu_is_composed_from_the_sidebar_menu() {
    let presenter = mount_presenter();
    eval(
        "Object.defineProperty(navigator, 'clipboard', {configurable: true, \
value: {writeText(text) { window.__copied = text; return Promise.resolve(); }}}); \
window.__present.view.session = 'session-a'; \
window.__present.view.state = {title: 'Session A', cwd: '/home/u/project', \
context_window: 200000, context_tokens: 4200, cost: '$0.42'}; true",
    );
    presenter.more_menu().unwrap();
    let pop = document()
        .query_selector(".pop")
        .unwrap()
        .expect("the session menu");
    let labels: Vec<String> = (0..pop.query_selector_all("button").unwrap().length())
        .map(|index| {
            pop.query_selector_all("button")
                .unwrap()
                .item(index)
                .unwrap()
                .text_content()
                .unwrap_or_default()
        })
        .collect();
    assert!(labels.iter().any(|label| label == "Undo those changes"));
    assert!(labels.iter().any(|label| label == "Copy working directory"));
    assert!(
        labels
            .iter()
            .any(|label| label.contains("4.2K of 200.0K tokens in context"))
            || labels
                .iter()
                .any(|label| label.contains("4.2K of 200K tokens in context")),
        "menu labels: {labels:?}"
    );
    let buttons = pop.query_selector_all("button").unwrap();
    let copy = (0..buttons.length())
        .filter_map(|index| buttons.item(index))
        .find(|button| button.text_content().as_deref() == Some("Copy working directory"))
        .expect("the copy-working-directory row");
    copy.unchecked_ref::<HtmlElement>().click();
    wait(150).await;
    assert_eq!(
        eval("window.__copied"),
        JsValue::from_str("/home/u/project")
    );
    freehand_web::app_dialogs_wasm::app_close_menus();
    assert!(document().query_selector(".pop").unwrap().is_none());
}

#[wasm_bindgen_test]
async fn renaming_keeps_ime_and_cancel_and_saves_once() {
    let _presenter = mount_presenter();
    eval(
        "window.__fetches = []; \
window.fetch = (path, init) => { window.__fetches.push({path, body: init?.body}); \
return Promise.resolve({ok: true, status: 200, json: () => Promise.resolve(\
{state: {title: 'Renamed', cwd: '/home/u/project', busy: false}})}); }; \
window.__present.view.session = 'session-a'; \
window.__present.view.state = {title: 'Original', cwd: '/home/u/project', busy: false}; \
document.getElementById('title').textContent = 'Original'; true",
    );
    element("title").unchecked_ref::<HtmlElement>().click();
    assert!(
        element("title")
            .unchecked_ref::<HtmlElement>()
            .is_content_editable()
    );
    eval(
        "document.getElementById('title').dispatchEvent(new KeyboardEvent('keydown', \
{key: 'Enter', isComposing: true, bubbles: true, cancelable: true})); true",
    );
    assert!(
        element("title")
            .unchecked_ref::<HtmlElement>()
            .is_content_editable(),
        "a composing Enter does not end the rename"
    );
    eval(
        "document.getElementById('title').textContent = 'Renamed'; \
document.getElementById('title').blur(); true",
    );
    wait(120).await;
    assert_eq!(eval("window.__fetches.length"), JsValue::from_f64(1.0));
    assert_eq!(
        eval("window.__fetches[0].path"),
        JsValue::from_str("/api/sessions/session-a/title")
    );
    assert_eq!(
        eval("window.__present.calls.loadOverview"),
        JsValue::from_f64(1.0)
    );
    assert_eq!(text("title"), "Renamed");

    element("title").unchecked_ref::<HtmlElement>().click();
    element("title").set_text_content(Some("Discarded"));
    eval(
        "document.getElementById('title').dispatchEvent(new KeyboardEvent('keydown', \
{key: 'Escape', bubbles: true, cancelable: true})); true",
    );
    assert!(
        !element("title")
            .unchecked_ref::<HtmlElement>()
            .is_content_editable()
    );
    assert_eq!(text("title"), "Renamed");
    assert_eq!(document().active_element().unwrap().id(), "input");
    assert_eq!(eval("window.__fetches.length"), JsValue::from_f64(1.0));
    assert_eq!(
        eval("window.__present.calls.loadOverview"),
        JsValue::from_f64(1.0)
    );
}
