//! The page's model chip, model picker and reasoning-effort controls.
//!
//! The classic page still owns `view`, its state setter and its helpers. This module owns what the
//! page's `model and effort` section used to implement: the chip drawn from the pending or current
//! choice, the picker's search/favorites/keyboard/popover behaviour, the model icon cache, and the
//! scoped config requests a pick makes. The page keeps its callable names as aliases.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::Future;
use std::rc::Rc;

use js_sys::{Array, Function, Object, Promise, Reflect};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, future_to_promise, spawn_local};
use web_sys::{
    Document, Element, Event, FocusOptions, HtmlButtonElement, HtmlElement, HtmlInputElement,
    KeyboardEvent, Node, Window,
};

use crate::app_shell_wasm::{app_icon, app_request};
use crate::model_controls::{self, NextModel};
use crate::model_picker::{self, Input};
use crate::{app_dialogs_wasm, app_ui};

const RECENT_KEY: &str = "freehand.recentModels";
const FAVORITES_KEY: &str = "freehand.favoriteModels";
const ICONS: &str = "/api/model-icons";
const UNLISTED: &str = "This service does not list its models. Type a model's name to use it.";

thread_local! {
    static PICKER: RefCell<Option<Picker>> = const { RefCell::new(None) };
    static ICONS_CACHE: RefCell<BTreeMap<String, String>> = const { RefCell::new(BTreeMap::new()) };
    static WANTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static WAITERS: RefCell<Vec<JsValue>> = const { RefCell::new(Vec::new()) };
    static ASKING: Cell<bool> = const { Cell::new(false) };
    static GENERATION: Cell<u64> = const { Cell::new(1) };
}

fn window() -> Result<Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
}

fn document() -> Result<Document, JsValue> {
    window()?
        .document()
        .ok_or_else(|| JsValue::from_str("the page has no document"))
}

fn field(object: &JsValue, name: &str) -> Result<JsValue, JsValue> {
    Reflect::get(object, &JsValue::from_str(name))
}

fn set_field(object: &JsValue, name: &str, value: &JsValue) -> Result<(), JsValue> {
    Reflect::set(object, &JsValue::from_str(name), value).map(|_| ())
}

fn string_prop(object: &JsValue, name: &str) -> Option<String> {
    field(object, name).ok().and_then(|value| value.as_string())
}

fn truthy_prop(object: &JsValue, name: &str) -> bool {
    field(object, name)
        .ok()
        .is_some_and(|value| value.is_truthy())
}

fn function(bindings: &JsValue, name: &str) -> Result<Function, JsValue> {
    field(bindings, name)?
        .dyn_into::<Function>()
        .map_err(|_| JsValue::from_str(&format!("model controls: {name} is not a function")))
}

fn error_text(error: &JsValue) -> String {
    if let Some(text) = error.as_string() {
        return text;
    }
    field(error, "message")
        .ok()
        .and_then(|message| message.as_string())
        .unwrap_or_else(|| "Something went wrong.".to_owned())
}

fn json_value(value: &JsValue) -> Option<serde_json::Value> {
    if value.is_null() || value.is_undefined() {
        return None;
    }
    let text = js_sys::JSON::stringify(value).ok()?.as_string()?;
    serde_json::from_str(&text).ok()
}

fn value_json<T: serde::Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let text =
        serde_json::to_string(value).map_err(|error| JsValue::from_str(&error.to_string()))?;
    js_sys::JSON::parse(&text)
}

fn string_array(value: &JsValue) -> Vec<String> {
    let Some(array) = value.dyn_ref::<Array>() else {
        return Vec::new();
    };
    (0..array.length())
        .filter_map(|index| array.get(index).as_string())
        .collect()
}

#[derive(Clone)]
struct Bindings {
    view: JsValue,
    set_state: Function,
    load_overview: Function,
    toast: Function,
    with_cwd: Function,
    keep: Function,
    recall: Function,
    guard: Function,
    mod_key: String,
}

impl Bindings {
    fn read(value: &JsValue) -> Result<Self, JsValue> {
        Ok(Self {
            view: field(value, "view")?,
            set_state: function(value, "setState")?,
            load_overview: function(value, "loadOverview")?,
            toast: function(value, "toast")?,
            with_cwd: function(value, "withCwd")?,
            keep: function(value, "keep")?,
            recall: function(value, "recall")?,
            guard: function(value, "guard")?,
            mod_key: string_prop(value, "mod").unwrap_or_else(|| "Ctrl+".to_owned()),
        })
    }
}

struct Inner {
    window: Window,
    document: Document,
    bindings: Bindings,
}

fn view(inner: &Inner) -> &JsValue {
    &inner.bindings.view
}

fn view_state(inner: &Inner) -> JsValue {
    field(view(inner), "state").unwrap_or(JsValue::UNDEFINED)
}

fn view_overview(inner: &Inner) -> JsValue {
    field(view(inner), "overview").unwrap_or(JsValue::UNDEFINED)
}

fn view_next(inner: &Inner) -> JsValue {
    field(view(inner), "next").unwrap_or(JsValue::UNDEFINED)
}

fn session(inner: &Inner) -> Option<String> {
    string_prop(view(inner), "session").filter(|id| !id.is_empty())
}

fn scope_value(inner: &Inner) -> Option<String> {
    let holder = if session(inner).is_some() {
        view_state(inner)
    } else {
        view_overview(inner)
    };
    string_prop(&holder, "models_scope").filter(|scope| !scope.is_empty())
}

fn current_draft(inner: &Inner) -> NextModel {
    model_controls::next_model(
        json_value(&view_next(inner)).as_ref(),
        json_value(&view_overview(inner)).as_ref(),
    )
}

fn model_now(inner: &Inner) -> Option<String> {
    let state = view_state(inner);
    let state = json_value(&state);
    model_controls::model_now(state.as_ref(), &current_draft(inner))
}

fn effort_now(inner: &Inner) -> Option<String> {
    let state = view_state(inner);
    let state = json_value(&state);
    model_controls::effort_now(state.as_ref(), &current_draft(inner))
}

fn view_models(inner: &Inner) -> Option<Vec<String>> {
    let value = field(view(inner), "models").ok()?;
    if value.is_null() || value.is_undefined() {
        None
    } else {
        Some(string_array(&value))
    }
}

fn models_error(inner: &Inner) -> Option<String> {
    string_prop(view(inner), "modelsError").filter(|error| !error.is_empty())
}

fn remember(inner: &Inner, key: &str, fallback: &JsValue) -> JsValue {
    inner
        .bindings
        .recall
        .call2(&JsValue::NULL, &JsValue::from_str(key), fallback)
        .unwrap_or(JsValue::UNDEFINED)
}

fn keep(inner: &Inner, key: &str, value: &JsValue) {
    let _ = inner
        .bindings
        .keep
        .call2(&JsValue::NULL, &JsValue::from_str(key), value);
}

fn recent(inner: &Inner) -> Vec<String> {
    string_array(&remember(inner, RECENT_KEY, &Array::new().into()))
}

fn favorites(inner: &Inner) -> Vec<String> {
    model_controls::favorites_json(string_array(&remember(
        inner,
        FAVORITES_KEY,
        &Array::new().into(),
    )))
}

fn elements(document: &Document, tag: &str, class: &str, text: Option<&str>) -> Element {
    let node = document.create_element(tag).expect("a DOM element");
    if !class.is_empty() {
        node.set_class_name(class);
    }
    if let Some(text) = text {
        node.set_text_content(Some(text));
    }
    node
}

fn clear_children(node: &Element) {
    while let Some(child) = node.first_child() {
        let _ = node.remove_child(&child);
    }
}

fn focus_input(inner: &Inner) {
    if let Some(input) = inner
        .document
        .get_element_by_id("input")
        .and_then(|element| element.dyn_into::<HtmlElement>().ok())
    {
        let _ = input.focus();
    }
}

fn apply_state(inner: &Inner, answer: &JsValue) -> Result<(), JsValue> {
    let state = field(answer, "state")?;
    inner.bindings.set_state.call1(&JsValue::NULL, &state)?;
    Ok(())
}

fn toast(inner: &Inner, text: &str) {
    let _ = inner
        .bindings
        .toast
        .call1(&JsValue::NULL, &JsValue::from_str(text));
}

fn update_recent(inner: &Inner, picked: &str) {
    let kept = model_controls::recent_after(recent(inner), picked);
    let value = value_json(&kept).unwrap_or_else(|_| Array::new().into());
    keep(inner, RECENT_KEY, &value);
}

fn models_path(inner: &Inner) -> Result<String, JsValue> {
    if let Some(id) = session(inner) {
        return Ok(format!("/api/sessions/{id}/models"));
    }
    inner
        .bindings
        .with_cwd
        .call1(&JsValue::NULL, &JsValue::from_str("/api/models"))?
        .as_string()
        .ok_or_else(|| JsValue::from_str("the models path is not text"))
}

fn quiet(result: JsValue) {
    if let Ok(promise) = result.dyn_into::<Promise>() {
        let noop = Closure::<dyn FnMut(JsValue)>::once_into_js(|_: JsValue| ());
        if let Ok(catch) = Reflect::get(&promise, &JsValue::from_str("catch"))
            .and_then(|function| function.dyn_into::<Function>())
        {
            let _ = catch.call1(&promise, &noop);
        }
    }
}

fn guarded(
    inner: &Rc<Inner>,
    future: impl Future<Output = Result<(), JsValue>> + 'static,
) -> JsValue {
    let promise = future_to_promise(async move {
        future.await?;
        Ok(JsValue::UNDEFINED)
    });
    let raw = Closure::once(move || promise.clone());
    let guarded = inner
        .bindings
        .guard
        .call1(&JsValue::NULL, raw.as_ref())
        .ok()
        .and_then(|value| value.dyn_into::<Function>().ok());
    raw.forget();
    guarded
        .and_then(|function| function.call0(&JsValue::NULL).ok())
        .unwrap_or(JsValue::UNDEFINED)
}

fn guarded_choose(inner: &Rc<Inner>, picked: String) -> JsValue {
    let owned = inner.clone();
    guarded(inner, async move {
        choose(owned, picked).await?;
        Ok(())
    })
}

fn guarded_effort(inner: &Rc<Inner>, effort: String) -> JsValue {
    let owned = inner.clone();
    guarded(inner, async move {
        set_effort(owned, effort).await?;
        Ok(())
    })
}

async fn choose(inner: Rc<Inner>, picked: String) -> Result<(), JsValue> {
    app_dialogs_wasm::app_close_menus();
    focus_input(&inner);
    let live = view(&inner);
    match session(&inner) {
        None => {
            let mut draft = json_value(&view_next(&inner))
                .filter(serde_json::Value::is_object)
                .unwrap_or_else(|| serde_json::json!({}));
            let scope = json_value(&view_overview(&inner))
                .and_then(|overview| overview.get("models_scope").cloned());
            model_controls::put_choice(
                &mut draft,
                "model",
                serde_json::Value::String(picked.clone()),
                scope.as_ref(),
            );
            let draft = value_json(&draft)?;
            set_field(live, "next", &draft)?;
            keep(&inner, "next", &draft);
            draw(&inner)?;
            toast(&inner, &format!("model: {picked}, for this new session"));
        }
        Some(id) => {
            let now = model_now(&inner);
            let state = view_state(&inner);
            let pending = field(&state, "pending")
                .ok()
                .is_some_and(|pending| truthy_prop(&pending, "model"));
            if now.as_deref() != Some(picked.as_str()) || pending {
                let body = value_json(&serde_json::json!({"key": "model", "value": picked}))?;
                let answer = app_request(format!("/api/sessions/{id}/config"), body).await?;
                apply_state(&inner, &answer)?;
                let busy = truthy_prop(&view_state(&inner), "busy");
                toast(
                    &inner,
                    &if busy {
                        format!("model: {picked}, from your next message")
                    } else {
                        format!("model: {picked}")
                    },
                );
            }
        }
    }
    update_recent(&inner, &picked);
    Ok(())
}

async fn set_effort(inner: Rc<Inner>, effort: String) -> Result<(), JsValue> {
    match session(&inner) {
        None => {
            let mut draft = json_value(&view_next(&inner))
                .filter(serde_json::Value::is_object)
                .unwrap_or_else(|| serde_json::json!({}));
            model_controls::put_choice(
                &mut draft,
                "reasoning_effort",
                serde_json::Value::String(effort),
                None,
            );
            let draft = value_json(&draft)?;
            set_field(view(&inner), "next", &draft)?;
            keep(&inner, "next", &draft);
            draw(&inner)?;
        }
        Some(id) => {
            let body =
                value_json(&serde_json::json!({"key": "reasoning_effort", "value": effort}))?;
            let answer = app_request(format!("/api/sessions/{id}/config"), body).await?;
            apply_state(&inner, &answer)?;
        }
    }
    focus_input(&inner);
    Ok(())
}

fn cached_logo(name: &str) -> Option<Element> {
    let slug = ICONS_CACHE.with(|cache| cache.borrow().get(name).cloned())?;
    if slug.is_empty() {
        return None;
    }
    let document = document().ok()?;
    let logo = elements(
        &document,
        "span",
        if slug.ends_with("-color") {
            "model-logo"
        } else {
            "model-logo mono"
        },
        None,
    );
    let encoded = js_sys::encode_uri_component(&slug)
        .as_string()
        .unwrap_or_default();
    if let Some(html) = logo.dyn_ref::<HtmlElement>() {
        let _ = html
            .style()
            .set_property("--logo", &format!("url(\"{ICONS}/{encoded}.svg\")"));
    }
    let _ = logo.set_attribute("aria-hidden", "true");
    Some(logo)
}

fn want_icons(inner: &Rc<Inner>, names: Vec<String>, redraw: Option<JsValue>) {
    if let Some(redraw) = redraw {
        WAITERS.with(|waiters| waiters.borrow_mut().push(redraw));
    }
    WANTED.with(|wanted| {
        let mut wanted = wanted.borrow_mut();
        for name in names {
            if name.is_empty() {
                continue;
            }
            let known = ICONS_CACHE.with(|cache| cache.borrow().contains_key(&name));
            if !known && !wanted.contains(&name) {
                wanted.push(name);
            }
        }
    });
    let pending = WANTED.with(|wanted| !wanted.borrow().is_empty());
    if !pending || ASKING.with(Cell::get) {
        return;
    }
    ASKING.with(|asking| asking.set(true));
    let _ = inner;
    spawn_local(async move {
        loop {
            let asked = WANTED.with(|wanted| std::mem::take(&mut *wanted.borrow_mut()));
            if asked.is_empty() {
                break;
            }
            let body = value_json(&serde_json::json!({"models": asked}))
                .unwrap_or_else(|_| Object::new().into());
            let data = app_request(ICONS.to_owned(), body)
                .await
                .unwrap_or(JsValue::UNDEFINED);
            let icons = field(&data, "icons").unwrap_or(JsValue::UNDEFINED);
            for name in &asked {
                let slug = field(&icons, name)
                    .ok()
                    .and_then(|value| value.as_string())
                    .unwrap_or_default();
                ICONS_CACHE.with(|cache| {
                    cache.borrow_mut().insert(name.clone(), slug);
                });
            }
            let waiting = WAITERS.with(|waiters| std::mem::take(&mut *waiters.borrow_mut()));
            for waiter in waiting {
                if let Ok(callback) = waiter.dyn_into::<Function>() {
                    let _ = callback.call0(&JsValue::NULL);
                }
            }
        }
        ASKING.with(|asking| asking.set(false));
    });
}

fn name_element(inner: &Rc<Inner>, name: &str, text: &str) -> Element {
    let span = elements(&inner.document, "span", "name", Some(text));
    if name.is_empty() {
        return span;
    }
    let known = ICONS_CACHE.with(|cache| cache.borrow().contains_key(name));
    if known {
        if let Some(logo) = cached_logo(name) {
            let _ = span.insert_before(&logo, span.first_child().as_ref());
        }
        return span;
    }
    let target = span.clone();
    let outstanding = name.to_owned();
    let waiter: JsValue = Closure::once_into_js(move || {
        if !target.is_connected() {
            return;
        }
        if let Some(logo) = cached_logo(&outstanding) {
            let _ = target.insert_before(&logo, target.first_child().as_ref());
        }
    });
    want_icons(inner, vec![name.to_owned()], Some(waiter));
    span
}

fn draw(inner: &Rc<Inner>) -> Result<(), JsValue> {
    let chip = inner
        .document
        .get_element_by_id("model")
        .ok_or_else(|| JsValue::from_str("the page has no model chip"))?;
    let state = view_state(inner);
    let overview = view_overview(inner);
    let draft = view_next(inner);
    let plan = model_controls::chip(
        json_value(&state).as_ref(),
        json_value(&overview).as_ref(),
        json_value(&draft).as_ref(),
    );
    clear_children(&chip);
    chip.append_child(&name_element(
        inner,
        &plan.model,
        &model_picker::label(&plan.model),
    ))?;
    if let Some(effort) = &plan.effort {
        let node = elements(
            &inner.document,
            "span",
            "effort",
            Some(&model_controls::effort_name(effort)),
        );
        chip.append_child(&node)?;
    }
    let _ = chip.set_attribute("title", &plan.title);
    chip.append_child(app_icon("down")?.unchecked_ref::<Node>())?;
    if let Ok(element) = chip.clone().dyn_into::<HtmlElement>() {
        element.set_hidden(plan.hidden);
    }
    Ok(())
}

struct Picker {
    pop: Element,
    search: HtmlInputElement,
    list: Element,
    anchor: Element,
    shown: Vec<String>,
    at: i32,
    favorites: Vec<String>,
    _input: Closure<dyn FnMut(Event)>,
    _keys: Closure<dyn FnMut(KeyboardEvent)>,
    _efforts: Vec<Closure<dyn FnMut(Event)>>,
    rows: Vec<Closure<dyn FnMut(Event)>>,
}

fn picker_parts() -> Option<(Element, HtmlInputElement, Element, Element)> {
    PICKER.with(|slot| {
        slot.borrow().as_ref().map(|picker| {
            (
                picker.pop.clone(),
                picker.search.clone(),
                picker.list.clone(),
                picker.anchor.clone(),
            )
        })
    })
}

fn mark() -> Result<(), JsValue> {
    let Some((_, _, list, _)) = picker_parts() else {
        return Ok(());
    };
    let at = PICKER.with(|slot| slot.borrow().as_ref().map(|picker| picker.at).unwrap_or(-1));
    let buttons = list.query_selector_all("button")?;
    for index in 0..buttons.length() {
        let Some(button) = buttons
            .item(index)
            .and_then(|node| node.dyn_into::<Element>().ok())
        else {
            continue;
        };
        let selected = index as i32 == at;
        let _ = button.class_list().toggle_with_force("on", selected);
        if selected {
            let options = Object::new();
            let _ = Reflect::set(
                &options,
                &JsValue::from_str("block"),
                &JsValue::from_str("nearest"),
            );
            if let Ok(scroll) = Reflect::get(&button, &JsValue::from_str("scrollIntoView"))
                .and_then(|function| function.dyn_into::<Function>())
            {
                let _ = scroll.call1(button.unchecked_ref::<JsValue>(), &options);
            }
        }
    }
    Ok(())
}

fn draw_picker(inner: &Rc<Inner>) -> Result<(), JsValue> {
    let (_, search, list, _) =
        picker_parts().ok_or_else(|| JsValue::from_str("the model picker is closed"))?;
    let typed = search.value().trim().to_owned();
    let now = model_now(inner);
    let models = view_models(inner);
    let rows = model_picker::rows(&Input {
        models: models.clone(),
        configured: now.clone(),
        recent: recent(inner),
        favorites: PICKER.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|picker| picker.favorites.clone())
                .unwrap_or_default()
        }),
        query: typed.clone(),
    });
    let shown: Vec<String> = rows.iter().map(|row| row.name.clone()).collect();
    clear_children(&list);
    if models.is_none() {
        let node = elements(
            &inner.document,
            "p",
            "empty",
            Some(&model_controls::loading_text(
                models_error(inner).as_deref(),
            )),
        );
        list.append_child(&node)?;
    }
    let mut section = String::new();
    let mut listeners: Vec<Closure<dyn FnMut(Event)>> = Vec::with_capacity(rows.len() * 2);
    for (index, row) in rows.iter().enumerate() {
        if row.group != section {
            section = row.group.to_owned();
            let heading = elements(&inner.document, "h3", "model-heading", Some(row.group));
            list.append_child(&heading)?;
        }
        let button_element = elements(
            &inner.document,
            "button",
            if now.as_deref() == Some(row.name.as_str()) {
                "current"
            } else {
                ""
            },
            None,
        );
        let button = button_element
            .clone()
            .dyn_into::<HtmlButtonElement>()
            .map_err(|_| JsValue::from_str("a model row is not a button"))?;
        button.set_type("button");
        button.set_tab_index(-1);
        let _ = button.set_attribute("role", "option");
        let _ = button.set_attribute(
            "aria-selected",
            if now.as_deref() == Some(row.name.as_str()) {
                "true"
            } else {
                "false"
            },
        );
        if row.listed {
            button.append_child(&name_element(inner, &row.name, &row.label))?;
        } else {
            let name = elements(
                &inner.document,
                "span",
                "name",
                Some(&format!("Use “{}”", row.name)),
            );
            button.append_child(&name)?;
        }
        if now.as_deref() == Some(row.name.as_str()) {
            button.append_child(app_icon("check")?.unchecked_ref::<Node>())?;
        }
        if row.listed && !row.source.is_empty() {
            let source = elements(&inner.document, "span", "source", Some(&row.source));
            button.append_child(&source)?;
        }
        let _ = button.set_attribute("title", &row.name);
        if row.listed {
            let star = elements(
                &inner.document,
                "span",
                if row.favorite { "star on" } else { "star" },
                None,
            );
            let action = if row.favorite {
                "Remove from favorites"
            } else {
                "Add to favorites"
            };
            let _ = star.set_attribute("title", &format!("{action} ({}D)", inner.bindings.mod_key));
            star.append_child(app_icon("star")?.unchecked_ref::<Node>())?;
            button.append_child(&star)?;
        }
        let weak = Rc::downgrade(inner);
        let name = row.name.clone();
        let click = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let star = event
                .target()
                .and_then(|target| target.dyn_into::<Element>().ok())
                .and_then(|element| element.closest(".star").ok().flatten())
                .is_some();
            if star {
                toggle_favorite(&inner, &name);
            } else {
                let _ = guarded_choose(&inner, name.clone());
            }
        });
        let _ = button.add_event_listener_with_callback("click", click.as_ref().unchecked_ref());
        listeners.push(click);
        let pointer = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let changed = PICKER.with(|slot| {
                let mut slot = slot.borrow_mut();
                let Some(picker) = slot.as_mut() else {
                    return false;
                };
                if picker.at == index as i32 {
                    return false;
                }
                picker.at = index as i32;
                true
            });
            if changed {
                let _ = mark();
            }
        });
        let _ = button
            .add_event_listener_with_callback("pointermove", pointer.as_ref().unchecked_ref());
        listeners.push(pointer);
        list.append_child(button.as_ref())?;
    }
    if models.as_ref().is_some_and(Vec::is_empty) && typed.is_empty() {
        let node = elements(&inner.document, "p", "empty", Some(UNLISTED));
        list.append_child(&node)?;
    }
    let at = model_controls::shown_index(!typed.is_empty(), &shown, now.as_deref());
    PICKER.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(picker) = slot.as_mut() {
            picker.shown = shown;
            picker.at = at;
            picker.rows = listeners;
        }
    });
    mark()
}

fn toggle_favorite(inner: &Rc<Inner>, name: &str) {
    let favorites = PICKER.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|picker| picker.favorites.clone())
            .unwrap_or_default()
    });
    let updated = model_controls::favorites_after(favorites, name);
    let value = value_json(&updated).unwrap_or_else(|_| Array::new().into());
    keep(inner, FAVORITES_KEY, &value);
    PICKER.with(|slot| {
        if let Some(picker) = slot.borrow_mut().as_mut() {
            picker.favorites = updated;
        }
    });
    let _ = draw_picker(inner);
    let at = PICKER.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|picker| picker.shown.iter().position(|shown| shown == name))
            .map(|index| index as i32)
            .unwrap_or(-1)
    });
    PICKER.with(|slot| {
        if let Some(picker) = slot.borrow_mut().as_mut() {
            picker.at = at;
        }
    });
    let _ = mark();
    if let Some((_, search, _, _)) = picker_parts() {
        let _ = search.focus();
    }
}

fn search_keys(inner: &Rc<Inner>, event: KeyboardEvent) {
    if event.is_composing() || event.key_code() == 229 {
        return;
    }
    let key = event.key();
    if key == "ArrowDown" || key == "ArrowUp" {
        event.prevent_default();
        let (length, at) = PICKER.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|picker| (picker.shown.len(), picker.at))
                .unwrap_or((0, -1))
        });
        if length == 0 {
            return;
        }
        let at = model_controls::step_index(at, length, key == "ArrowDown");
        PICKER.with(|slot| {
            if let Some(picker) = slot.borrow_mut().as_mut() {
                picker.at = at;
            }
        });
        let _ = mark();
    } else if key == "Enter" {
        event.prevent_default();
        let name = PICKER.with(|slot| {
            slot.borrow()
                .as_ref()
                .filter(|picker| picker.at >= 0)
                .and_then(|picker| picker.shown.get(picker.at as usize).cloned())
        });
        if let Some(name) = name {
            let _ = guarded_choose(inner, name);
        }
    } else if (event.meta_key() || event.ctrl_key()) && key.to_lowercase() == "d" {
        event.prevent_default();
        let (name, starred) = PICKER.with(|slot| {
            let slot = slot.borrow();
            let Some(picker) = slot.as_ref() else {
                return (None, false);
            };
            let name = picker.shown.get(picker.at.max(0) as usize).cloned();
            let starred = picker
                .list
                .query_selector_all("button")
                .ok()
                .and_then(|buttons| buttons.item(picker.at.max(0) as u32))
                .and_then(|node| node.dyn_into::<Element>().ok())
                .and_then(|button| button.query_selector(".star").ok().flatten())
                .is_some();
            (name, starred)
        });
        if let Some(name) = name.filter(|_| starred) {
            toggle_favorite(inner, &name);
        }
    }
}

fn place(inner: &Rc<Inner>) -> Result<(), JsValue> {
    let Some((pop, _, list, anchor)) = picker_parts() else {
        return Ok(());
    };
    let pop = pop
        .dyn_into::<HtmlElement>()
        .map_err(|_| JsValue::from_str("the model picker is not an element"))?;
    let box_rect = anchor.get_bounding_client_rect();
    let viewport_width = inner
        .window
        .inner_width()?
        .as_f64()
        .ok_or_else(|| JsValue::from_str("the page has no width"))?;
    let viewport_height = inner
        .window
        .inner_height()?
        .as_f64()
        .ok_or_else(|| JsValue::from_str("the page has no height"))?;
    let layout = app_ui::model_layout(
        box_rect.left(),
        box_rect.top(),
        box_rect.width(),
        box_rect.height(),
        f64::from(pop.offset_width()),
        f64::from(pop.offset_height()),
        f64::from(list.scroll_height()),
        viewport_width,
        viewport_height,
    );
    list.dyn_ref::<HtmlElement>()
        .ok_or_else(|| JsValue::from_str("the model list is not an element"))?
        .style()
        .set_property("max-height", &format!("{}px", layout.max_height))?;
    let style = pop.style();
    style.set_property("left", &format!("{}px", layout.left))?;
    style.set_property("top", &format!("{}px", layout.top))?;
    style.set_property(
        "transform-origin",
        &format!(
            "{}px {}",
            layout.origin_x.round() as i64,
            if layout.below { "top" } else { "bottom" }
        ),
    )?;
    Ok(())
}

fn pick(inner: &Rc<Inner>) -> Result<(), JsValue> {
    let anchor = inner
        .document
        .get_element_by_id("model")
        .ok_or_else(|| JsValue::from_str("the page has no model chip"))?;
    let _ = sync(inner);
    if app_dialogs_wasm::app_toggle_menu_closed(&anchor) {
        return Ok(());
    }
    app_dialogs_wasm::app_close_menus();
    set_field(view(inner), "menuFrom", &anchor)?;
    let _ = anchor.set_attribute("aria-expanded", "true");
    PICKER.with(|slot| *slot.borrow_mut() = None);

    let pop = elements(&inner.document, "div", "pop models", None);
    pop.set_attribute("role", "dialog")?;
    pop.set_attribute("aria-label", "Model and reasoning effort")?;
    let search = inner
        .document
        .create_element("input")?
        .dyn_into::<HtmlInputElement>()
        .map_err(|_| JsValue::from_str("the model search is not an input"))?;
    search.set_type("search");
    search.set_placeholder("Search models");
    search.set_autocomplete("off");
    let _ = search.set_attribute("aria-label", "Search models");
    let list = elements(&inner.document, "div", "model-list", None);
    list.set_attribute("role", "listbox")?;
    list.set_attribute("aria-label", "Models")?;

    let favorites = favorites(inner);
    let mut effort_listeners: Vec<Closure<dyn FnMut(Event)>> = Vec::new();
    let efforts = elements(&inner.document, "div", "efforts", None);
    efforts.append_child(&elements(
        &inner.document,
        "span",
        "sub",
        Some("Reasoning effort"),
    ))?;
    let segment = elements(&inner.document, "div", "seg", None);
    segment.set_attribute("role", "group")?;
    segment.set_attribute("aria-label", "Reasoning effort")?;
    let now_effort = effort_now(inner);
    let available: Vec<String> = field(&view_overview(inner), "efforts")
        .ok()
        .map(|value| string_array(&value))
        .unwrap_or_default();
    for effort in available {
        let current = now_effort.as_deref() == Some(effort.as_str());
        let button = elements(
            &inner.document,
            "button",
            if current { "on" } else { "" },
            Some(&model_controls::effort_name(&effort)),
        )
        .dyn_into::<HtmlButtonElement>()
        .map_err(|_| JsValue::from_str("an effort is not a button"))?;
        button.set_type("button");
        let _ = button.set_attribute("aria-pressed", if current { "true" } else { "false" });
        let weak = Rc::downgrade(inner);
        let choice = effort.clone();
        let click = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            app_dialogs_wasm::app_close_menus();
            let _ = guarded_effort(&inner, choice.clone());
        });
        button.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
        effort_listeners.push(click);
        segment.append_child(button.as_ref())?;
    }
    efforts.append_child(&segment)?;
    pop.append_child(search.as_ref())?;
    pop.append_child(&list)?;
    pop.append_child(&efforts)?;
    inner
        .document
        .body()
        .ok_or_else(|| JsValue::from_str("the page has no body"))?
        .append_child(&pop)?;

    let weak = Rc::downgrade(inner);
    let input = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
        if let Some(inner) = weak.upgrade() {
            let _ = draw_picker(&inner);
        }
    });
    search.add_event_listener_with_callback("input", input.as_ref().unchecked_ref())?;
    let weak = Rc::downgrade(inner);
    let keys = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
        if let Some(inner) = weak.upgrade() {
            search_keys(&inner, event);
        }
    });
    search.add_event_listener_with_callback("keydown", keys.as_ref().unchecked_ref())?;
    PICKER.with(|slot| {
        *slot.borrow_mut() = Some(Picker {
            pop: pop.clone(),
            search: search.clone(),
            list: list.clone(),
            anchor: anchor.clone(),
            shown: Vec::new(),
            at: -1,
            favorites,
            _input: input,
            _keys: keys,
            _efforts: effort_listeners,
            rows: Vec::new(),
        });
    });
    draw_picker(inner)?;
    place(inner)?;
    let options = FocusOptions::new();
    options.set_prevent_scroll(true);
    let _ = search.focus_with_options(&options);
    app_dialogs_wasm::app_watch_menu(&pop, &anchor)?;

    let promise = prefetch(inner);
    if let Ok(promise) = promise.dyn_into::<Promise>() {
        let weak = Rc::downgrade(inner);
        spawn_local(async move {
            if JsFuture::from(promise).await.is_ok()
                && pop.is_connected()
                && let Some(inner) = weak.upgrade()
            {
                let _ = draw_picker(&inner);
                let _ = place(&inner);
            }
        });
    }
    Ok(())
}

fn pick_effort(inner: &Rc<Inner>, anchor: &Element) -> Result<JsValue, JsValue> {
    let rows = Array::new();
    rows.push(&JsValue::from_str("reasoning effort"));
    let now = effort_now(inner);
    let available: Vec<String> = field(&view_overview(inner), "efforts")
        .ok()
        .map(|value| string_array(&value))
        .unwrap_or_default();
    for effort in available {
        let label = format!(
            "{effort}{}",
            if now.as_deref() == Some(effort.as_str()) {
                "  ✓"
            } else {
                ""
            }
        );
        let weak = Rc::downgrade(inner);
        let choice = effort.clone();
        let action: JsValue = Closure::once_into_js(move || {
            if let Some(inner) = weak.upgrade() {
                let _ = guarded_effort(&inner, choice.clone());
            }
        });
        let row = Array::new();
        row.push(&JsValue::from_str(&label));
        row.push(&action);
        rows.push(&row);
    }
    app_dialogs_wasm::app_pop_menu(anchor, rows.into(), "")
}

fn sync(inner: &Rc<Inner>) -> bool {
    let overview = view_overview(inner);
    let draft = view_next(inner);
    let draft_json = json_value(&draft);
    let overview_json = json_value(&overview);
    if model_controls::draft_out_of_scope(draft_json.as_ref(), overview_json.as_ref()) {
        if let Some(object) = draft.dyn_ref::<Object>() {
            let _ = Reflect::delete_property(object, &JsValue::from_str("model"));
            let _ = Reflect::delete_property(object, &JsValue::from_str("models_scope"));
        }
        keep(inner, "next", &draft);
    }
    let context = model_controls::context(session(inner).as_deref(), scope_value(inner).as_deref());
    if string_prop(view(inner), "modelsContext").as_deref() == Some(context.as_str()) {
        return false;
    }
    let view = view(inner);
    let _ = set_field(view, "modelsContext", &JsValue::from_str(&context));
    let _ = set_field(view, "models", &JsValue::NULL);
    let _ = set_field(view, "modelsError", &JsValue::NULL);
    let _ = set_field(view, "modelsLoading", &JsValue::NULL);
    GENERATION.with(|generation| generation.set(generation.get() + 1));
    if inner
        .document
        .query_selector(".pop.models")
        .ok()
        .flatten()
        .is_some()
    {
        app_dialogs_wasm::app_close_menus();
    }
    true
}

fn prefetch(inner: &Rc<Inner>) -> JsValue {
    let _ = sync(inner);
    let loading = field(view(inner), "modelsLoading").unwrap_or(JsValue::UNDEFINED);
    if loading.is_truthy() {
        return loading;
    }
    let path = match models_path(inner) {
        Ok(path) => path,
        Err(_) => return Promise::resolve(&JsValue::UNDEFINED).into(),
    };
    let scope = scope_value(inner);
    let generation = GENERATION.with(|generation| {
        let next = generation.get() + 1;
        generation.set(next);
        next
    });
    let owned = inner.clone();
    let promise = future_to_promise(async move {
        let result = fill_models(&owned, path, scope, generation).await;
        if GENERATION.with(Cell::get) == generation {
            let _ = set_field(view(&owned), "modelsLoading", &JsValue::NULL);
        }
        result.map(|_| JsValue::UNDEFINED)
    });
    let _ = set_field(view(inner), "modelsLoading", &promise);
    promise.into()
}

async fn fill_models(
    inner: &Rc<Inner>,
    path: String,
    scope: Option<String>,
    generation: u64,
) -> Result<(), JsValue> {
    let answer = app_request(path, JsValue::UNDEFINED).await;
    if GENERATION.with(Cell::get) != generation {
        return Ok(());
    }
    match answer {
        Ok(got) => {
            let got_scope = string_prop(&got, "models_scope").filter(|scope| !scope.is_empty());
            if let Some(got_scope) = got_scope
                && Some(&got_scope) != scope.as_ref()
            {
                quiet(
                    inner
                        .bindings
                        .load_overview
                        .call0(&JsValue::NULL)
                        .unwrap_or(JsValue::UNDEFINED),
                );
                return Ok(());
            }
            let models = field(&got, "models").unwrap_or(JsValue::UNDEFINED);
            let models = if models.is_truthy() {
                models
            } else {
                Array::new().into()
            };
            set_field(view(inner), "models", &models)?;
            set_field(view(inner), "modelsError", &JsValue::NULL)?;
        }
        Err(error) => {
            let current = field(view(inner), "models").unwrap_or(JsValue::UNDEFINED);
            if !current.is_truthy() {
                set_field(
                    view(inner),
                    "modelsError",
                    &JsValue::from_str(&error_text(&error)),
                )?;
            }
        }
    }
    Ok(())
}

/// The page's handle to the model chip and picker. Constructed once, after the page's state exists.
#[wasm_bindgen]
pub struct ModelControls {
    inner: Rc<Inner>,
    _chip: Closure<dyn FnMut(Event)>,
}

#[wasm_bindgen]
impl ModelControls {
    #[wasm_bindgen(constructor)]
    pub fn new(bindings: JsValue) -> Result<ModelControls, JsValue> {
        let bindings = Bindings::read(&bindings)?;
        let window = window()?;
        let document = window
            .document()
            .ok_or_else(|| JsValue::from_str("the page has no document"))?;
        let inner = Rc::new(Inner {
            window,
            document,
            bindings,
        });
        let chip = inner
            .document
            .get_element_by_id("model")
            .ok_or_else(|| JsValue::from_str("the page has no model chip"))?;
        let weak = Rc::downgrade(&inner);
        let chip_click = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            if let Some(inner) = weak.upgrade() {
                let _ = pick(&inner);
            }
        });
        chip.add_event_listener_with_callback("click", chip_click.as_ref().unchecked_ref())?;
        Ok(ModelControls {
            inner,
            _chip: chip_click,
        })
    }

    /// The Rust row model as the page's `modelMeta`: one row, or an empty object.
    pub fn meta(&self, id: &str) -> JsValue {
        let rows = model_picker::rows(&Input {
            models: Some(vec![id.to_owned()]),
            configured: Some(id.to_owned()),
            ..Input::default()
        });
        let value = rows
            .first()
            .and_then(|row| serde_json::to_value(row).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        value_json(&value).unwrap_or_else(|_| Object::new().into())
    }

    pub fn label(&self, id: &str) -> String {
        model_picker::label(id)
    }

    pub fn source(&self, id: &str) -> String {
        model_picker::source(id)
    }

    /// A brand mark, or null while its name is being looked up; `redraw` runs once it is known.
    #[wasm_bindgen(js_name = logo)]
    pub fn logo(&self, name: &str, redraw: Option<Function>) -> JsValue {
        if name.is_empty() {
            return JsValue::NULL;
        }
        let known = ICONS_CACHE.with(|cache| cache.borrow().contains_key(name));
        if known {
            return cached_logo(name)
                .map(JsValue::from)
                .unwrap_or(JsValue::NULL);
        }
        want_icons(
            &self.inner,
            vec![name.to_owned()],
            redraw.map(JsValue::from),
        );
        JsValue::NULL
    }

    /// A model's name with its mark before it.
    pub fn name(&self, name: &str, text: &str) -> Result<Element, JsValue> {
        Ok(name_element(&self.inner, name, text))
    }

    pub fn draw(&self) -> Result<(), JsValue> {
        draw(&self.inner)
    }

    pub fn context(&self) -> String {
        model_controls::context(
            session(&self.inner).as_deref(),
            scope_value(&self.inner).as_deref(),
        )
    }

    pub fn next(&self) -> JsValue {
        let next = current_draft(&self.inner);
        let object = Object::new();
        let _ = Reflect::set(
            &object,
            &JsValue::from_str("model"),
            &next
                .model
                .as_deref()
                .map(JsValue::from_str)
                .unwrap_or(JsValue::UNDEFINED),
        );
        let _ = Reflect::set(
            &object,
            &JsValue::from_str("reasoning_effort"),
            &next
                .reasoning_effort
                .as_deref()
                .map(JsValue::from_str)
                .unwrap_or(JsValue::UNDEFINED),
        );
        object.into()
    }

    #[wasm_bindgen(js_name = chooseNext)]
    pub fn choose_next(&self, key: &str, value: JsValue) -> Result<(), JsValue> {
        let live = view(&self.inner);
        let next = view_next(&self.inner);
        let copy = Object::new();
        if next.is_object() {
            Object::assign(&copy, next.unchecked_ref::<Object>());
        }
        let _ = Reflect::set(&copy, &JsValue::from_str(key), &value);
        if key == "model" {
            let scope =
                field(&view_overview(&self.inner), "models_scope").unwrap_or(JsValue::UNDEFINED);
            let _ = Reflect::set(&copy, &JsValue::from_str("models_scope"), &scope);
        }
        let copy: JsValue = copy.into();
        set_field(live, "next", &copy)?;
        keep(&self.inner, "next", &copy);
        draw(&self.inner)
    }

    pub fn sync(&self) -> bool {
        sync(&self.inner)
    }

    pub fn prefetch(&self) -> JsValue {
        prefetch(&self.inner)
    }

    #[wasm_bindgen(js_name = modelNow)]
    pub fn model_now(&self) -> Option<String> {
        model_now(&self.inner)
    }

    #[wasm_bindgen(js_name = effortNow)]
    pub fn effort_now(&self) -> Option<String> {
        effort_now(&self.inner)
    }

    #[wasm_bindgen(js_name = chooseModel)]
    pub fn choose_model(&self, picked: String) -> JsValue {
        guarded_choose(&self.inner, picked)
    }

    #[wasm_bindgen(js_name = setEffort)]
    pub fn set_effort(&self, effort: String) -> JsValue {
        guarded_effort(&self.inner, effort)
    }

    pub fn pick(&self) -> Result<(), JsValue> {
        pick(&self.inner)
    }

    #[wasm_bindgen(js_name = pickEffort)]
    pub fn pick_effort(&self, anchor: &Element) -> Result<JsValue, JsValue> {
        pick_effort(&self.inner, anchor)
    }
}
