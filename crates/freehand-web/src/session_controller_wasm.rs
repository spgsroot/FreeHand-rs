//! The page's session controller: one load at a time, drafts, creation and the event stream.
//!
//! `app.js` keeps only the names its callers use; this module owns the sequence those names stand
//! for. Decisions come from [`crate::session_flow`], the stream from [`SessionStream`], and
//! URLs from the workbench's existing history helpers. The hooks are the page's own presentational
//! components: the transcript, the sidebar, the composer, dialogs and the welcome page.

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Array, Function, JSON, Object, Promise, Reflect, Set};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{CustomEvent, CustomEventInit, Document, HtmlElement, Node, Window};

use crate::app_shell_wasm::{app_icon, app_request};
use crate::session_flow;
use crate::session_stream_wasm::SessionStream;
use crate::workbench_wasm::{apply_clear_session_url, apply_open_session_url};

/// The page's callbacks into its own components; each keeps the signature `app.js` already gave it.
struct Hooks {
    notice: Function,
    show: Function,
    set_state: Function,
    draw_history: Function,
    set_working: Function,
    close_drawer: Function,
    mark_seen: Function,
    refresh_changed: Function,
    load_commands: Function,
    load_overview: Function,
    draw_sessions: Function,
    welcome: Function,
    to_bottom: Function,
    hide_popup: Function,
    choose: Function,
    cancel_rewind: Function,
    record_diag: Function,
}

struct Inner {
    view: JsValue,
    hooks: Hooks,
    window: Window,
    document: Document,
    flow: RefCell<session_flow::Flow>,
    stream: SessionStream,
    callbacks: RefCell<Option<StreamCallbacks>>,
}

/// The two closures the stream may call back while it is the current load.
struct StreamCallbacks {
    _current: Closure<dyn FnMut() -> JsValue>,
    _reopen: Closure<dyn FnMut()>,
}

#[wasm_bindgen]
pub struct SessionController {
    inner: Rc<Inner>,
}

#[wasm_bindgen]
impl SessionController {
    #[wasm_bindgen(constructor)]
    pub fn new(view: JsValue, hooks: JsValue) -> Result<SessionController, JsValue> {
        let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
        let document = window
            .document()
            .ok_or_else(|| JsValue::from_str("no document"))?;
        Ok(SessionController {
            inner: Rc::new(Inner {
                view,
                hooks: Hooks {
                    notice: hook(&hooks, "notice")?,
                    show: hook(&hooks, "show")?,
                    set_state: hook(&hooks, "setState")?,
                    draw_history: hook(&hooks, "drawHistory")?,
                    set_working: hook(&hooks, "setWorking")?,
                    close_drawer: hook(&hooks, "closeDrawer")?,
                    mark_seen: hook(&hooks, "markSeen")?,
                    refresh_changed: hook(&hooks, "refreshChanged")?,
                    load_commands: hook(&hooks, "loadCommands")?,
                    load_overview: hook(&hooks, "loadOverview")?,
                    draw_sessions: hook(&hooks, "drawSessions")?,
                    welcome: hook(&hooks, "welcome")?,
                    to_bottom: hook(&hooks, "toBottom")?,
                    hide_popup: hook(&hooks, "hidePopup")?,
                    choose: hook(&hooks, "choose")?,
                    cancel_rewind: hook(&hooks, "cancelRewind")?,
                    record_diag: hook(&hooks, "recordDiag")?,
                },
                window,
                document,
                flow: RefCell::new(session_flow::Flow::new()),
                stream: SessionStream::new(),
                callbacks: RefCell::new(None),
            }),
        })
    }

    /// The page's `sessionLoad`: the counter every later consumer still reads as a value.
    pub fn load(&self) -> u32 {
        self.inner.flow.borrow().load() as u32
    }

    pub fn save_drafts(&self) -> Result<(), JsValue> {
        composer_call(&self.inner, "save_drafts", &[])
    }

    pub fn keep_draft(&self) -> Result<(), JsValue> {
        suggestions_call(&self.inner, "draftChanged")?;
        composer_call(&self.inner, "keep_draft", &[])
    }

    pub fn put_in_input(&self, text: String) -> Result<(), JsValue> {
        composer_call(
            &self.inner,
            "restore",
            &[JsValue::from_str(&text), Array::new().into()],
        )
    }

    pub fn clear_session(&self, loading: bool) -> Result<(), JsValue> {
        let inner = &self.inner;
        suggestions_call(inner, "leave")?;
        if !loading {
            self.keep_draft()?;
        }
        keep_json(
            &inner.window,
            "freehand.lastSession",
            &JsValue::from_str(""),
        );
        stop_listening(inner)?;
        Reflect::set(&inner.view, &JsValue::from_str("session"), &JsValue::NULL)?;
        Reflect::set(
            &inner.view,
            &JsValue::from_str("userMessages"),
            &Set::new(&JsValue::UNDEFINED),
        )?;
        Reflect::set(&inner.view, &JsValue::from_str("sent"), &Array::new())?;
        bring_draft(inner)?;
        inner
            .hooks
            .set_working
            .call1(&JsValue::UNDEFINED, &JsValue::FALSE)?;
        inner.hooks.close_drawer.call0(&JsValue::UNDEFINED)?;
        let location = inner.window.location();
        let hash = location.hash()?;
        if !hash.is_empty() {
            let pathname = location.pathname()?;
            if !apply_clear_session_url(&hash, &pathname)? {
                inner
                    .window
                    .history()?
                    .push_state_with_url(&JsValue::NULL, "", Some(&pathname))?;
            }
        }
        let welcome = inner.hooks.welcome.call0(&JsValue::UNDEFINED)?;
        let log = inner
            .document
            .get_element_by_id("log")
            .ok_or_else(|| JsValue::from_str("no conversation"))?;
        log.replace_children_with_node_1(welcome.unchecked_ref::<Node>());
        transcript_clear(inner)?;
        inner.hooks.to_bottom.call0(&JsValue::UNDEFINED)?;
        inner
            .hooks
            .set_state
            .call1(&JsValue::UNDEFINED, &JsValue::NULL)?;
        suggestions_call(inner, "resume")?;
        if Reflect::get(&inner.view, &JsValue::from_str("overview"))?.is_truthy() {
            inner.hooks.draw_sessions.call0(&JsValue::UNDEFINED)?;
        }
        if inner.document.query_selector(".pop")?.is_none() {
            focus_input(&inner.document);
        }
        Ok(())
    }

    /// Opens `id`; `carry` keeps what is typed in the input for the session being made.
    pub async fn open_session(&self, id: String, carry: bool) -> Result<bool, JsValue> {
        open_session(Rc::clone(&self.inner), id, carry).await
    }

    pub async fn ensure_session(&self) -> Result<bool, JsValue> {
        ensure_session(Rc::clone(&self.inner)).await
    }

    pub fn location_body(&self) -> Result<String, JsValue> {
        location_body(&self.inner.view)
    }

    pub fn with_cwd(&self, path: &str) -> Result<String, JsValue> {
        let cwd = Reflect::get(&self.inner.view, &JsValue::from_str("cwd"))?;
        Ok(session_flow::with_cwd(
            path,
            cwd.is_null(),
            cwd.as_string().as_deref(),
        ))
    }

    /// The page's `sessionFlow.forkStep`, the one decision left outside this section.
    #[wasm_bindgen(js_name = forkStep)]
    pub fn fork_step(&self, busy: bool) -> String {
        session_flow::fork_step(busy).to_owned()
    }
}

fn stop_listening(inner: &Inner) -> Result<u32, JsValue> {
    let load = inner.flow.borrow_mut().stop();
    inner
        .hooks
        .notice
        .call1(&JsValue::UNDEFINED, &JsValue::from_str(""))?;
    inner.hooks.cancel_rewind.call0(&JsValue::UNDEFINED)?;
    inner.stream.stop();
    Ok(load as u32)
}

fn bring_draft(inner: &Inner) -> Result<(), JsValue> {
    inner.hooks.hide_popup.call0(&JsValue::UNDEFINED)?;
    let session = argument(&inner.view, "session")?;
    let cwd = argument(&inner.view, "cwd")?;
    composer_call(inner, "set_session", &[session, cwd])
}

async fn open_session(inner: Rc<Inner>, id: String, carry: bool) -> Result<bool, JsValue> {
    suggestions_call(&inner, "leave")?;
    let focus_start = inner.document.active_element();
    let load = stop_listening(&inner)?;
    let data = match app_request(format!("/api/sessions/{id}"), JsValue::UNDEFINED).await {
        Ok(data) => data,
        Err(error) => {
            if !current(&inner, load) {
                return Ok(false);
            }
            suggestions_call(&inner, "resume")?;
            return Err(error);
        }
    };
    if !current(&inner, load) {
        return Ok(false);
    }
    let session = Reflect::get(&inner.view, &JsValue::from_str("session"))?.as_string();
    let plan = session_flow::switch_plan(session.as_deref(), &id, carry);
    if plan.switch {
        inner.hooks.close_drawer.call0(&JsValue::UNDEFINED)?;
        Reflect::set(
            &inner.view,
            &JsValue::from_str("session"),
            &JsValue::from_str(&id),
        )?;
        if plan.draft == "carry" {
            let session = argument(&inner.view, "session")?;
            let cwd = argument(&inner.view, "cwd")?;
            composer_call(&inner, "carry_session", &[session, cwd])?;
        } else {
            bring_draft(&inner)?;
        }
    }
    let session = argument(&inner.view, "session")?;
    let cwd = argument(&inner.view, "cwd")?;
    composer_call(&inner, "set_session", &[session, cwd])?;
    inner
        .hooks
        .mark_seen
        .call1(&JsValue::UNDEFINED, &JsValue::from_str(&id))?;
    keep_json(
        &inner.window,
        "freehand.lastSession",
        &JsValue::from_str(&id),
    );
    let location = inner.window.location();
    let hash = location.hash()?;
    if session_flow::open_hash(&hash, &id) == "apply" && !apply_open_session_url(&hash, &id)? {
        inner
            .window
            .history()?
            .push_state_with_url(&JsValue::NULL, "", Some(&format!("#{id}")))?;
    }
    let state = Reflect::get(&data, &JsValue::from_str("state"))?;
    let history = Reflect::get(&data, &JsValue::from_str("history"))?;
    inner
        .hooks
        .set_state
        .call1(&JsValue::UNDEFINED, &JsValue::NULL)?;
    inner.hooks.draw_history.call2(
        &JsValue::UNDEFINED,
        &history,
        &JsValue::from_bool(at_work(&state)?),
    )?;
    inner.hooks.set_state.call1(&JsValue::UNDEFINED, &state)?;
    suggestions_call(&inner, "resume")?;
    let active = inner.document.active_element();
    let same_start = match (&active, &focus_start) {
        (Some(active), Some(start)) => Object::is(active, start),
        (None, None) => true,
        _ => false,
    };
    let body = inner.document.body();
    let on_body = match (&active, &body) {
        (Some(active), Some(body)) => Object::is(active, body),
        _ => false,
    };
    if session_flow::open_focus(same_start, on_body) {
        focus_input(&inner.document);
    }
    let project_value = Reflect::get(&state, &JsValue::from_str("project"))?;
    let target = session_flow::open_project(
        !project_value.is_undefined(),
        project_value.as_string().as_deref(),
        Reflect::get(&state, &JsValue::from_str("cwd"))?
            .as_string()
            .as_deref(),
        Reflect::get(&inner.view, &JsValue::from_str("cwd"))?
            .as_string()
            .as_deref(),
    );
    let project = target
        .project
        .as_deref()
        .map(JsValue::from_str)
        .unwrap_or(JsValue::NULL);
    inner
        .hooks
        .load_commands
        .call1(&JsValue::UNDEFINED, &project)?;
    if target.reload {
        let weak = Rc::downgrade(&inner);
        let current_load: Closure<dyn FnMut() -> JsValue> = Closure::new(move || {
            weak.upgrade().map_or(JsValue::FALSE, |inner| {
                JsValue::from_bool(current(&inner, load))
            })
        });
        let overview = inner.hooks.load_overview.call2(
            &JsValue::UNDEFINED,
            &project,
            current_load.as_ref(),
        )?;
        if JsFuture::from(Promise::resolve(&overview)).await.is_err() && current(&inner, load) {
            inner.hooks.draw_sessions.call0(&JsValue::UNDEFINED)?;
        }
    } else {
        inner.hooks.draw_sessions.call0(&JsValue::UNDEFINED)?;
    }
    if !current(&inner, load) {
        return Ok(false);
    }
    inner.hooks.refresh_changed.call0(&JsValue::UNDEFINED)?;
    let weak = Rc::downgrade(&inner);
    let stream_id = id.clone();
    let stream_current: Closure<dyn FnMut() -> JsValue> = Closure::new(move || {
        weak.upgrade().map_or(JsValue::FALSE, |inner| {
            let session = Reflect::get(&inner.view, &JsValue::from_str("session"))
                .ok()
                .and_then(|session| session.as_string());
            JsValue::from_bool(
                current(&inner, load) && session.as_deref() == Some(stream_id.as_str()),
            )
        })
    });
    let weak = Rc::downgrade(&inner);
    let reopen_id = id.clone();
    let reopen: Closure<dyn FnMut()> = Closure::new(move || {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let id = reopen_id.clone();
        spawn_local(async move {
            if let Err(error) = open_session(Rc::clone(&inner), id, false).await {
                let _ = report(&inner, &error);
            }
        });
    });
    let ready = inner.stream.start(
        &id,
        stream_current.as_ref().unchecked_ref::<Function>().clone(),
        inner.hooks.show.clone(),
        inner.hooks.notice.clone(),
        reopen.as_ref().unchecked_ref::<Function>().clone(),
    )?;
    inner.callbacks.replace(Some(StreamCallbacks {
        _current: stream_current,
        _reopen: reopen,
    }));
    JsFuture::from(ready).await?;
    Ok(current(&inner, load))
}

async fn create_session(inner: Rc<Inner>) -> Result<JsValue, JsValue> {
    let extra = new_session_extra(&inner)?;
    match create_request(&inner, &extra).await {
        Ok(id) => Ok(made(&inner, &extra, id)),
        Err(error) => {
            let code = Reflect::get(&error, &JsValue::from_str("code"))?
                .as_string()
                .unwrap_or_default();
            if session_flow::create_step(&code) != "trust" {
                return Err(error);
            }
            let project = Reflect::get(&error, &JsValue::from_str("project"))?;
            let project_text = project.as_string().unwrap_or_default();
            let short = if project.is_null() {
                "No project".to_owned()
            } else {
                short_path(&inner, &project_text)?
            };
            let about = inner.document.create_element("div")?;
            let folder = inner.document.create_element("div")?;
            folder.set_attribute("class", "trust-folder")?;
            folder.set_attribute("title", &project_text)?;
            let mark = app_icon("folder")?;
            let label = inner.document.create_element("span")?;
            label.set_text_content(Some(&short));
            folder.append_child(mark.as_ref())?;
            folder.append_child(label.as_ref())?;
            about.append_child(folder.as_ref())?;
            let detail = inner.document.create_element("p")?;
            detail.set_text_content(Some(
                "Either way, commands run with your permissions: Freehand has no sandbox. \
                 Use a container for code you do not trust.",
            ));
            about.append_child(detail.as_ref())?;
            let options = Array::new();
            options.push(&option(
                true,
                "Yes, I trust this folder",
                "Its AGENTS.md and project skills are loaded",
            ));
            options.push(&option(
                false,
                "No",
                "Its AGENTS.md and project skills are left out",
            ));
            let answer = inner.hooks.choose.call3(
                &JsValue::UNDEFINED,
                &JsValue::from_str("Do you trust the files in this folder?"),
                &about,
                &options,
            )?;
            let trusted = JsFuture::from(Promise::resolve(&answer)).await?;
            if trusted.is_null() {
                return Ok(JsValue::NULL);
            }
            let body = Object::new();
            Reflect::set(
                &body,
                &JsValue::from_str("cwd"),
                &Reflect::get(&inner.view, &JsValue::from_str("cwd"))?,
            )?;
            Reflect::set(&body, &JsValue::from_str("trusted"), &trusted)?;
            app_request("/api/trust".to_owned(), body.into()).await?;
            let id = create_request(&inner, &extra).await?;
            Ok(made(&inner, &extra, id))
        }
    }
}

async fn ensure_session(inner: Rc<Inner>) -> Result<bool, JsValue> {
    if Reflect::get(&inner.view, &JsValue::from_str("session"))?.is_truthy() {
        return Ok(true);
    }
    let opening = Reflect::get(&inner.view, &JsValue::from_str("opening"))?;
    if opening.is_truthy() {
        let _ = JsFuture::from(Promise::resolve(&opening)).await;
    }
    if Reflect::get(&inner.view, &JsValue::from_str("session"))?.is_truthy() {
        return Ok(true);
    }
    let id = create_session(Rc::clone(&inner)).await?;
    if !id.is_truthy() {
        return Ok(false);
    }
    let id = id.as_string().unwrap_or_default();
    if !open_session(Rc::clone(&inner), id.clone(), true).await? {
        return Ok(false);
    }
    let chosen = json_value(
        &Reflect::get(&inner.view, &JsValue::from_str("next"))?,
        true,
    )?;
    let state = json_value(
        &Reflect::get(&inner.view, &JsValue::from_str("state"))?,
        false,
    )?;
    let choices = session_flow::next_config(&chosen, &state);
    Reflect::set(&inner.view, &JsValue::from_str("next"), &JsValue::NULL)?;
    keep_json(&inner.window, "next", &JsValue::NULL);
    for choice in choices {
        let body = Object::new();
        Reflect::set(
            &body,
            &JsValue::from_str("key"),
            &JsValue::from_str(&choice.key),
        )?;
        Reflect::set(&body, &JsValue::from_str("value"), &json_js(&choice.value)?)?;
        let data = app_request(format!("/api/sessions/{id}/config"), body.into()).await?;
        inner.hooks.set_state.call1(
            &JsValue::UNDEFINED,
            &Reflect::get(&data, &JsValue::from_str("state"))?,
        )?;
    }
    Ok(true)
}

fn made(inner: &Inner, extra: &JsValue, id: JsValue) -> JsValue {
    let detail = Object::new();
    let _ = Reflect::set(&detail, &JsValue::from_str("id"), &id);
    if let Some(extra) = extra.dyn_ref::<Object>() {
        Object::assign(&detail, extra);
    }
    let init = CustomEventInit::new();
    init.set_detail(&detail);
    if let Ok(event) = CustomEvent::new_with_event_init_dict("freehand-session-created", &init) {
        let _ = inner.window.dispatch_event(&event);
    }
    id
}

async fn create_request(inner: &Inner, extra: &JsValue) -> Result<JsValue, JsValue> {
    let location = JSON::parse(&location_body(&inner.view)?)?;
    let body: Object = location.unchecked_into();
    if let Some(extra) = extra.dyn_ref::<Object>() {
        Object::assign(&body, extra);
    }
    let data = app_request("/api/sessions".to_owned(), body.into()).await?;
    Reflect::get(&data, &JsValue::from_str("id"))
}

fn new_session_extra(inner: &Inner) -> Result<JsValue, JsValue> {
    let function = Reflect::get(&inner.window, &JsValue::from_str("freehandNewSession"))?;
    let Some(function) = function.dyn_ref::<Function>() else {
        return Ok(Object::new().into());
    };
    let extra = function.call0(&JsValue::UNDEFINED)?;
    if extra.is_truthy() {
        Ok(extra)
    } else {
        Ok(Object::new().into())
    }
}

fn location_body(view: &JsValue) -> Result<String, JsValue> {
    let cwd = Reflect::get(view, &JsValue::from_str("cwd"))?;
    Ok(session_flow::location_body(
        cwd.is_null(),
        cwd.as_string().as_deref(),
    ))
}

fn option(value: bool, label: &str, detail: &str) -> JsValue {
    let option = Object::new();
    let _ = Reflect::set(
        &option,
        &JsValue::from_str("value"),
        &JsValue::from_bool(value),
    );
    let _ = Reflect::set(
        &option,
        &JsValue::from_str("label"),
        &JsValue::from_str(label),
    );
    let _ = Reflect::set(
        &option,
        &JsValue::from_str("detail"),
        &JsValue::from_str(detail),
    );
    option.into()
}

fn short_path(inner: &Inner, path: &str) -> Result<String, JsValue> {
    let overview = Reflect::get(&inner.view, &JsValue::from_str("overview"))?;
    let home = if overview.is_truthy() {
        Reflect::get(&overview, &JsValue::from_str("home"))?
            .as_string()
            .unwrap_or_default()
    } else {
        String::new()
    };
    if !home.is_empty() && path.starts_with(&home) {
        Ok(format!("~{}", &path[home.len()..]))
    } else {
        Ok(path.to_owned())
    }
}

fn report(inner: &Inner, error: &JsValue) -> Result<(), JsValue> {
    let detail = Reflect::get(error, &JsValue::from_str("stack"))?
        .as_string()
        .or_else(|| {
            Reflect::get(error, &JsValue::from_str("message"))
                .ok()
                .and_then(|message| message.as_string())
        })
        .unwrap_or_default();
    let _ = inner.hooks.record_diag.call2(
        &JsValue::UNDEFINED,
        &JsValue::from_str("ui"),
        &JsValue::from_str(&detail),
    );
    let message = Reflect::get(error, &JsValue::from_str("message"))?
        .as_string()
        .unwrap_or_else(|| "Something went wrong.".to_owned());
    let code = Reflect::get(error, &JsValue::from_str("code"))?
        .as_string()
        .unwrap_or_default();
    let options = Object::new();
    Reflect::set(
        &options,
        &JsValue::from_str("copyDiag"),
        &JsValue::from_bool(code.is_empty()),
    )?;
    inner
        .hooks
        .notice
        .call2(&JsValue::UNDEFINED, &JsValue::from_str(&message), &options)?;
    Ok(())
}

fn current(inner: &Inner, load: u32) -> bool {
    inner.flow.borrow().current(u64::from(load))
}

fn keep_json(window: &Window, key: &str, value: &JsValue) {
    let text = JSON::stringify(value)
        .ok()
        .and_then(|value| value.as_string());
    if let Some(text) = text
        && let Ok(Some(storage)) = window.local_storage()
    {
        let _ = storage.set_item(key, &text);
    }
}

fn json_value(value: &JsValue, empty_object: bool) -> Result<serde_json::Value, JsValue> {
    if empty_object && !value.is_truthy() {
        return Ok(serde_json::Value::Object(serde_json::Map::new()));
    }
    let text = JSON::stringify(value)?.as_string().unwrap_or_default();
    Ok(serde_json::from_str(&text).unwrap_or(serde_json::Value::Null))
}

fn json_js(value: &serde_json::Value) -> Result<JsValue, JsValue> {
    JSON::parse(&value.to_string())
}

fn hook(hooks: &JsValue, name: &str) -> Result<Function, JsValue> {
    Reflect::get(hooks, &JsValue::from_str(name))?
        .dyn_into::<Function>()
        .map_err(|_| JsValue::from_str(&format!("sessions: no {name} hook")))
}

fn argument(object: &JsValue, name: &str) -> Result<JsValue, JsValue> {
    let value = Reflect::get(object, &JsValue::from_str(name))?;
    if value.is_undefined() {
        Ok(JsValue::NULL)
    } else {
        Ok(value)
    }
}

fn suggestions_call(inner: &Inner, method: &str) -> Result<(), JsValue> {
    let suggestions = Reflect::get(&inner.window, &JsValue::from_str("freehandSuggestions"))?;
    if !suggestions.is_truthy() {
        return Ok(());
    }
    if let Ok(function) = Reflect::get(&suggestions, &JsValue::from_str(method))
        .and_then(|function| function.dyn_into::<Function>())
    {
        function.call0(&suggestions)?;
    }
    Ok(())
}

fn composer_call(inner: &Inner, method: &str, args: &[JsValue]) -> Result<(), JsValue> {
    let composer = Reflect::get(&inner.window, &JsValue::from_str("freehandComposer"))?;
    let function = Reflect::get(&composer, &JsValue::from_str(method))?.dyn_into::<Function>()?;
    let arguments = Array::new();
    for argument in args {
        arguments.push(argument);
    }
    function.apply(&composer, &arguments)?;
    Ok(())
}

fn transcript_clear(inner: &Inner) -> Result<(), JsValue> {
    let transcript = Reflect::get(&inner.window, &JsValue::from_str("freehandTranscript"))?;
    if !transcript.is_truthy() {
        return Ok(());
    }
    if let Ok(clear) = Reflect::get(&transcript, &JsValue::from_str("clear"))
        .and_then(|clear| clear.dyn_into::<Function>())
    {
        clear.call0(&transcript)?;
    }
    Ok(())
}

fn at_work(state: &JsValue) -> Result<bool, JsValue> {
    if !state.is_truthy() {
        return Ok(false);
    }
    Ok(Reflect::get(state, &JsValue::from_str("busy"))?.is_truthy()
        || Reflect::get(state, &JsValue::from_str("elsewhere"))?.is_truthy())
}

fn focus_input(document: &Document) {
    if let Some(input) = document
        .get_element_by_id("input")
        .and_then(|input| input.dyn_into::<HtmlElement>().ok())
    {
        let _ = input.focus();
    }
}
