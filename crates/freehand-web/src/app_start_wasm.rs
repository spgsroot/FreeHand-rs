//! Browser startup, history routing, and overview polling.

use std::cell::Cell;
use std::rc::Rc;

use js_sys::{Array, Date, Function, JSON, Promise, Reflect};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{Document, EventTarget, Window};

use crate::{app_shell_wasm::request_json, navigation, session_flow};

#[wasm_bindgen]
pub fn app_start(view: JsValue, desktop: JsValue, hooks: JsValue) -> Result<(), JsValue> {
    let window = web_sys::window().expect("the page has a window");
    let document = window.document().expect("the page has a document");
    let start = Rc::new(Start {
        desktop,
        view,
        document,
        window,
        load: function(&hooks, "load")?,
        load_overview: function(&hooks, "loadOverview")?,
        open: function(&hooks, "openSession")?,
        clear: function(&hooks, "clearSession")?,
        draw: function(&hooks, "drawSessions")?,
        notice: function(&hooks, "notice")?,
        settings_path: function(&hooks, "settingsPath")?,
    });
    // Capture the route before the first await: sending a new message can change it.
    let load = start.load.call0(&JsValue::UNDEFINED)?;
    let remembered = start
        .saved("freehand.lastSession")
        .and_then(|value| JSON::parse(&value).ok()?.as_string())
        .unwrap_or_default();
    let route = navigation::initial_route(&start.window.location().hash()?, &remembered);
    listen(&start, &start.window, "hashchange", |start| {
        start.hash_changed()
    })?;
    listen(&start, &start.document, "visibilitychange", |start| {
        if !start.document.hidden() && field(&start.view, "overview")?.is_truthy() {
            start.draw.call0(&JsValue::UNDEFINED)?;
        }
        Ok(())
    })?;
    spawn_local(async move {
        if let Err(error) = start.restore(&load, route.session()).await {
            let message = field(&error, "message").unwrap_or(JsValue::UNDEFINED);
            let _ = start.notice.call1(&JsValue::UNDEFINED, &message);
        }
        if let Err(error) = start.poll() {
            wasm_bindgen::throw_val(error);
        }
    });
    Ok(())
}

struct Start {
    desktop: JsValue,
    view: JsValue,
    document: Document,
    window: Window,
    load: Function,
    load_overview: Function,
    open: Function,
    clear: Function,
    draw: Function,
    notice: Function,
    settings_path: Function,
}

impl Start {
    fn saved(&self, key: &str) -> Option<String> {
        self.window.local_storage().ok()??.get_item(key).ok()?
    }

    async fn restore(&self, load: &JsValue, wanted: Option<&str>) -> Result<(), JsValue> {
        let last = self.saved("freehand.cwd");
        let desktop = self.desktop.is_truthy();
        let fallback = if desktop {
            JsValue::NULL
        } else {
            JsValue::UNDEFINED
        };
        let saved = if desktop {
            let method = field(&self.desktop, "lastFolder")?;
            if method.is_truthy() {
                let result = method.dyn_into::<Function>()?.call0(&self.desktop)?;
                JsFuture::from(Promise::resolve(&result)).await?
            } else {
                fallback.clone()
            }
        } else {
            fallback.clone()
        };
        let folder = match last.as_deref() {
            Some("null") => JsValue::NULL,
            Some(last) if !last.is_empty() => JsValue::from_str(last),
            _ => saved,
        };
        if call_async(&self.load_overview, &folder).await.is_err() {
            call_async(&self.load_overview, &fallback).await?;
        }
        let moved = !js_sys::Object::is(load, &self.load.call0(&JsValue::UNDEFINED)?);
        let session = field(&self.view, "session")?.is_truthy();
        match (
            session_flow::startup_route(wanted.is_some(), moved, session),
            wanted,
        ) {
            ("open", Some(id)) => self.open_or_missing(id).await?,
            ("clear", _) => {
                self.clear.call1(&JsValue::UNDEFINED, &JsValue::TRUE)?;
            }
            _ => {}
        }
        let path = self.settings_path.call0(&JsValue::UNDEFINED)?;
        let path = path.as_string().expect("the settings path is text");
        if let Ok(data) = request_json(&path, None).await
            && field(&self.view, "notify")?.is_undefined()
        {
            let initial = field(&field(&data, "values")?, "notify")?;
            Reflect::set(&self.view, &JsValue::from_str("notify"), &initial)?;
        }
        Ok(())
    }

    async fn open_or_missing(&self, id: &str) -> Result<(), JsValue> {
        if call_async(&self.open, &JsValue::from_str(id))
            .await
            .is_err()
        {
            self.clear.call0(&JsValue::UNDEFINED)?;
            self.notice.call1(
                &JsValue::UNDEFINED,
                &JsValue::from_str("That session is not here: deleted, or from another machine."),
            )?;
        }
        Ok(())
    }

    fn hash_changed(self: &Rc<Self>) -> Result<(), JsValue> {
        let route = navigation::hashchange_route(&self.window.location().hash()?);
        let id = route.session().unwrap_or_default();
        let current = field(&self.view, "session")?.as_string();
        match session_flow::hash_route(current.as_deref(), id) {
            "open" => {
                let start = Rc::clone(self);
                spawn_local(async move {
                    if let Err(error) = start
                        .open_or_missing(route.session().unwrap_or_default())
                        .await
                    {
                        wasm_bindgen::throw_val(error);
                    }
                });
            }
            "clear" => {
                self.clear.call0(&JsValue::UNDEFINED)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn poll(self: &Rc<Self>) -> Result<(), JsValue> {
        let start = Rc::clone(self);
        let last = Cell::new(Date::now());
        let tick = Closure::<dyn FnMut()>::new(move || {
            if let Err(error) = start.poll_once(&last) {
                wasm_bindgen::throw_val(error);
            }
        });
        self.window
            .set_interval_with_callback_and_timeout_and_arguments_0(
                tick.as_ref().unchecked_ref(),
                3000,
            )?;
        tick.forget();
        Ok(())
    }

    fn poll_once(&self, last: &Cell<f64>) -> Result<(), JsValue> {
        let overview = field(&self.view, "overview")?;
        let working = sessions_working(&overview)?;
        let hidden = self.document.hidden();
        if hidden && !working {
            return Ok(());
        }
        if !hidden {
            let sessions = self
                .document
                .get_element_by_id("sessions")
                .expect("the sidebar exists");
            let active = self.document.active_element();
            if sessions.contains(active.as_ref().map(AsRef::as_ref))
                || self.document.query_selector(".pop")?.is_some()
            {
                return Ok(());
            }
        }
        let now = Date::now();
        if working || now - last.get() >= 20_000.0 {
            last.set(now);
            let load = self.load_overview.clone();
            spawn_local(async move {
                let _ = call_async(&load, &JsValue::UNDEFINED).await;
            });
        }
        Ok(())
    }
}

fn sessions_working(overview: &JsValue) -> Result<bool, JsValue> {
    if !overview.is_truthy() {
        return Ok(false);
    }
    fn busy(group: &JsValue) -> Result<bool, JsValue> {
        let sessions: Array = field(group, "sessions")?.unchecked_into();
        for session in sessions.iter() {
            if field(&session, "busy")?.is_truthy() {
                return Ok(true);
            }
        }
        Ok(false)
    }
    let ungrouped = field(overview, "no_project")?;
    if ungrouped.is_truthy() && busy(&ungrouped)? {
        return Ok(true);
    }
    if let Ok(projects) = field(overview, "projects")?.dyn_into::<Array>() {
        for group in projects.iter() {
            if busy(&group)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn listen(
    start: &Rc<Start>,
    target: &EventTarget,
    event: &str,
    action: fn(&Rc<Start>) -> Result<(), JsValue>,
) -> Result<(), JsValue> {
    let start = Rc::clone(start);
    let listener = Closure::<dyn FnMut()>::new(move || {
        if let Err(error) = action(&start) {
            wasm_bindgen::throw_val(error);
        }
    });
    target.add_event_listener_with_callback(event, listener.as_ref().unchecked_ref())?;
    listener.forget();
    Ok(())
}

fn field(object: &JsValue, name: &str) -> Result<JsValue, JsValue> {
    Reflect::get(object, &JsValue::from_str(name))
}

fn function(hooks: &JsValue, name: &str) -> Result<Function, JsValue> {
    field(hooks, name)?.dyn_into()
}

async fn call_async(function: &Function, argument: &JsValue) -> Result<JsValue, JsValue> {
    let value = function.call1(&JsValue::UNDEFINED, argument)?;
    JsFuture::from(Promise::resolve(&value)).await
}
