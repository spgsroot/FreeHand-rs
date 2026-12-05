//! File actions, the picture viewer, preview tabs and the drawer, drawn and lived by the browser module.
//!
//! The page keeps callable names (`fileMenu`, `previewFile`, `openDrawer`, `closeDrawer`, ...) that forward
//! here, and the drawer helpers still used by the workbench take values or callback pointers. Everything
//! between — fetch, stale scoping, tab identity, zoom, pan and the sandboxed preview DOM — lives here.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use js_sys::{Array, Function, Reflect};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    Document, Element, Event, HtmlButtonElement, HtmlElement, HtmlImageElement, KeyboardEvent,
    MouseEvent, Node, PointerEvent, ResizeObserver, WheelEvent, console,
};

use crate::app_dialogs_wasm;
use crate::app_shell_wasm::{app_icon, request_json};
use crate::markdown;
use crate::markdown_wasm;
use crate::page_wasm as page;
use crate::preview;

thread_local! {
    static PREVIEW: RefCell<Preview> = const { RefCell::new(Preview::new()) };
}

struct Preview {
    tabs: Vec<Rc<RefCell<Tab>>>,
    active: Option<Rc<RefCell<Tab>>>,
    sequence: u64,
    focus_from: Option<Element>,
}

impl Preview {
    const fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active: None,
            sequence: 0,
            focus_from: None,
        }
    }
}

struct Tab {
    sid: String,
    path: String,
    loading: bool,
    source: bool,
    scroll: f64,
    id: u64,
    panel: Option<Element>,
    panel_loading: Option<bool>,
    data: Option<serde_json::Value>,
    info: Option<serde_json::Value>,
    error: Option<String>,
    requested: bool,
    pdf_controls: bool,
}

impl Tab {
    fn new(sid: &str, path: &str, id: u64) -> Self {
        Self {
            sid: sid.to_owned(),
            path: path.to_owned(),
            loading: true,
            source: false,
            scroll: 0.0,
            id,
            panel: None,
            panel_loading: None,
            data: None,
            info: None,
            error: None,
            requested: false,
            pdf_controls: false,
        }
    }
}

fn active_is(tab: &Rc<RefCell<Tab>>) -> bool {
    PREVIEW.with(|preview| {
        preview
            .borrow()
            .active
            .as_ref()
            .is_some_and(|active| Rc::ptr_eq(active, tab))
    })
}

fn encode(value: &str) -> String {
    js_sys::encode_uri_component(value)
        .as_string()
        .unwrap_or_else(|| value.to_owned())
}

#[wasm_bindgen]
pub fn app_previews_bind(view: JsValue, hooks: JsValue) -> Result<(), JsValue> {
    page::bind(view, hooks)
}

#[wasm_bindgen]
pub fn app_file_size(n: f64) -> String {
    preview::file_size(n)
}

#[wasm_bindgen]
pub fn app_file_action(sid: String, path: String, action: String) -> Result<(), JsValue> {
    spawn_local(async move {
        if let Err(error) = file_action(&sid, &path, &action).await {
            page::toast(&page::message_of(&error));
        }
    });
    Ok(())
}

async fn file_action(sid: &str, path: &str, action: &str) -> Result<(), JsValue> {
    let mut body = serde_json::Map::new();
    body.insert(
        "path".to_owned(),
        serde_json::Value::String(path.to_owned()),
    );
    body.insert(
        "action".to_owned(),
        serde_json::Value::String(action.to_owned()),
    );
    if action == "editor" {
        body.insert(
            "editor".to_owned(),
            serde_json::Value::String(page::recall_text("freehand.editor", "code")),
        );
    }
    let text = serde_json::to_string(&body).unwrap_or_default();
    request_json(
        &format!("/api/sessions/{sid}/file-action"),
        Some(&JsValue::from_str(&text)),
    )
    .await
    .map(|_| ())
}

#[wasm_bindgen]
pub fn app_file_menu(
    anchor: &Element,
    sid: &str,
    path: &str,
    extra: JsValue,
) -> Result<(), JsValue> {
    let anchor = anchor.clone();
    let sid = sid.to_owned();
    let path = path.to_owned();
    spawn_local(async move {
        if let Err(error) = file_menu(&anchor, &sid, &path, extra).await {
            page::toast(&page::message_of(&error));
        }
    });
    Ok(())
}

async fn file_menu(anchor: &Element, sid: &str, path: &str, extra: JsValue) -> Result<(), JsValue> {
    let info = request_json(
        &format!("/api/sessions/{sid}/file-info?path={}", encode(path)),
        None,
    )
    .await?;
    if page::session().as_deref() != Some(sid) || !anchor.is_connected() {
        return Ok(());
    }
    let name = page::string_field(&info, "name").unwrap_or_default();
    let image = crate::app_ui::preview_path_is_image(&name)
        || anchor.matches("img.md-img").unwrap_or(false);
    let rows = Array::new();
    rows.push(&JsValue::from_str(&name));
    let anchor_for_preview = anchor.clone();
    let sid_for_preview = sid.to_owned();
    let path_for_preview = path.to_owned();
    rows.push(&Array::of2(
        &JsValue::from_str(if image {
            "Preview image"
        } else {
            "Preview in sidebar"
        }),
        &page::once(move || {
            if anchor_for_preview.matches("img.md-img").unwrap_or(false) {
                view_picture_target(&anchor_for_preview);
            } else {
                start_preview(&sid_for_preview, &path_for_preview);
            }
        }),
    ));
    for (flag, action, label) in [
        ("can_browse", "browser", "Open in browser"),
        ("can_edit", "editor", "Open in editor"),
        ("can_open", "open", "Open with default app"),
        ("can_preview", "preview", "Open in Preview"),
    ] {
        if page::field(&info, flag).is_truthy() {
            let sid = sid.to_owned();
            let path = path.to_owned();
            let action = action.to_owned();
            rows.push(&Array::of2(
                &JsValue::from_str(label),
                &page::once(move || {
                    spawn_local(async move {
                        if let Err(error) = file_action(&sid, &path, &action).await {
                            page::toast(&page::message_of(&error));
                        }
                    });
                }),
            ));
        }
    }
    let reveal = page::string_field(&info, "reveal_label").unwrap_or_default();
    let sid_for_reveal = sid.to_owned();
    let path_for_reveal = path.to_owned();
    rows.push(&Array::of2(
        &JsValue::from_str(&reveal),
        &page::once(move || {
            spawn_local(async move {
                if let Err(error) = file_action(&sid_for_reveal, &path_for_reveal, "reveal").await {
                    page::toast(&page::message_of(&error));
                }
            });
        }),
    ));
    if let Some(items) = extra.dyn_ref::<Array>() {
        for index in 0..items.length() {
            rows.push(&items.get(index));
        }
    }
    rows.push(&JsValue::from_str("-"));
    let name_for_download = name.clone();
    let sid_for_download = sid.to_owned();
    let path_for_download = path.to_owned();
    rows.push(&Array::of2(
        &JsValue::from_str("Download"),
        &page::once(move || {
            let Ok(document) = page::document() else {
                return;
            };
            let Ok(link) = document.create_element("a") else {
                return;
            };
            let _ = link.set_attribute(
                "href",
                &format!(
                    "/api/sessions/{sid_for_download}/download?path={}",
                    encode(&path_for_download)
                ),
            );
            let _ = link.set_attribute("download", &name_for_download);
            if let Some(body) = document.body() {
                page::append(&body, &link);
            }
            if let Ok(anchor) = link.clone().dyn_into::<HtmlElement>() {
                anchor.click();
            }
            link.remove();
        }),
    ));
    let info_path = page::string_field(&info, "path").unwrap_or_default();
    rows.push(&Array::of2(
        &JsValue::from_str("Copy path"),
        &page::once(move || page::copy(&info_path, "file path copied")),
    ));
    let _ = app_dialogs_wasm::app_pop_menu(anchor, rows.into(), "")?;
    Ok(())
}

#[wasm_bindgen]
pub fn app_file_click(event: &Event) -> Result<(), JsValue> {
    let Some(target) = event
        .target()
        .and_then(|target| target.dyn_into::<Element>().ok())
    else {
        return Ok(());
    };
    let Some(found) = target.closest("[data-file], img.md-img[data-path]")? else {
        return Ok(());
    };
    event.prevent_default();
    let Some(sid) = page::session() else {
        page::toast("Open a session to use this file.");
        return Ok(());
    };
    let path = found
        .get_attribute("data-file")
        .or_else(|| found.get_attribute("data-path"))
        .unwrap_or_default();
    if event.type_() == "contextmenu" || found.class_list().contains("file-more") {
        spawn_local(async move {
            if let Err(error) = file_menu(&found, &sid, &path, JsValue::UNDEFINED).await {
                page::toast(&page::message_of(&error));
            }
        });
    } else if found.matches("img.md-img").unwrap_or(false) {
        view_picture_target(&found);
    } else {
        start_preview(&sid, &path);
    }
    Ok(())
}

#[wasm_bindgen]
pub fn app_view_picture(event: &JsValue) {
    let target = page::field(event, "target");
    if let Some(target) = target.dyn_ref::<Element>() {
        view_picture_target(target);
    }
}

fn view_picture_target(target: &Element) {
    let source = target
        .closest(".image-preview")
        .ok()
        .flatten()
        .and_then(|box_| box_.query_selector("img").ok().flatten())
        .or_else(|| (target.tag_name() == "IMG").then(|| target.clone()));
    let Some(source) = source.and_then(|source| source.dyn_into::<HtmlImageElement>().ok()) else {
        return;
    };
    let current = source.current_src();
    let url = if current.is_empty() {
        source.src()
    } else {
        current
    };
    show_picture_later(url, source.alt());
}

#[wasm_bindgen]
pub fn app_show_picture(url: String, title: String) -> Result<(), JsValue> {
    show_picture_later(url, title);
    Ok(())
}

fn show_picture_later(url: String, title: String) {
    spawn_local(async move {
        let _ = show_picture(&url, &title).await;
    });
}

#[wasm_bindgen]
pub fn app_bind_reply_images(node: &Element) -> Result<(), JsValue> {
    let images = node.query_selector_all("img.md-img:not([src])")?;
    let session = page::session();
    for index in 0..images.length() {
        let Some(image) = images
            .item(index)
            .and_then(|image| image.dyn_into::<HtmlImageElement>().ok())
        else {
            continue;
        };
        let path = image.get_attribute("data-path").unwrap_or_default();
        let Some(session) = session.as_deref() else {
            let text = if image.alt().is_empty() {
                path
            } else {
                image.alt()
            };
            image.replace_with_with_node_1(&page::text_node(&text)?)?;
            continue;
        };
        let _ = image.set_attribute("loading", "lazy");
        let _ = image.set_attribute("title", &path);
        let _ = image.set_attribute("tabindex", "0");
        let _ = image.set_attribute("role", "button");
        let label = if image.alt().is_empty() {
            base_name(&path)
        } else {
            image.alt()
        };
        let _ = image.set_attribute("aria-label", &format!("Preview {label}"));
        let click = image.clone();
        page::attach(
            image.as_ref(),
            "keydown",
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Ok(event) = event.dyn_into::<KeyboardEvent>() else {
                    return;
                };
                if event.key() == "Enter" || event.key() == " " {
                    event.prevent_default();
                    click.click();
                }
            }),
        );
        let failed = image.clone();
        page::attach_once(
            image.as_ref(),
            "error",
            Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                let Ok(fallback) = page::el("code", "md-img-error", "") else {
                    return;
                };
                let path = failed.get_attribute("data-path").unwrap_or_default();
                let _ = fallback.set_attribute("data-path", &path);
                let _ = fallback.set_attribute("data-alt", &failed.alt());
                fallback.set_text_content(Some(&path));
                let _ = failed.replace_with_with_node_1(&fallback);
            }),
        );
        image.set_src(&format!(
            "/api/sessions/{session}/file?path={}",
            encode(&path)
        ));
    }
    Ok(())
}

fn base_name(path: &str) -> String {
    path.split('/')
        .rfind(|part| !part.is_empty())
        .unwrap_or("/")
        .to_owned()
}

#[wasm_bindgen]
pub fn app_preview_file(sid: &str, path: &str) -> Result<(), JsValue> {
    start_preview(sid, path);
    Ok(())
}

fn start_preview(sid: &str, path: &str) {
    if page::session().as_deref() != Some(sid) {
        return;
    }
    if crate::app_ui::preview_path_is_image(path) {
        show_picture_later(
            format!("/api/sessions/{sid}/file?path={}", encode(path)),
            base_name(path),
        );
        return;
    }
    page::next_drawer_request();
    let tab = PREVIEW.with(|cell| {
        let mut preview = cell.borrow_mut();
        let found = preview
            .tabs
            .iter()
            .find(|tab| {
                let tab = tab.borrow();
                tab.sid == sid && tab.path == path
            })
            .cloned();
        let tab = match found {
            Some(tab) => tab,
            None => {
                let id = preview.sequence + 1;
                preview.sequence = id;
                let tab = Rc::new(RefCell::new(Tab::new(sid, path, id)));
                preview.tabs.push(Rc::clone(&tab));
                if preview.tabs.len() > 12
                    && let Some(old) = preview.tabs.first().cloned()
                {
                    preview.tabs.remove(0);
                    if let Some(panel) = old.borrow_mut().panel.take() {
                        panel.remove();
                    }
                }
                tab
            }
        };
        let same = preview
            .active
            .as_ref()
            .is_some_and(|active| Rc::ptr_eq(active, &tab));
        if same && page::drawer() == "files" {
            let busy = tab.borrow().loading;
            let connected = tab
                .borrow()
                .panel
                .as_ref()
                .is_some_and(|panel| panel.is_connected());
            if connected && !busy {
                return None;
            }
        }
        if page::drawer() == "files"
            && let Some(active) = preview.active.as_ref()
        {
            let mut active = active.borrow_mut();
            if let Some(panel) = active.panel.as_ref()
                && active.panel_loading != Some(true)
                && !panel.has_attribute("hidden")
            {
                active.scroll = page::scroll_top(panel);
            }
        }
        preview.active = Some(Rc::clone(&tab));
        Some(tab)
    });
    let Some(tab) = tab else {
        return;
    };
    if let Err(error) = draw_file_preview() {
        page::report_error(&error, true);
        return;
    }
    let needs = {
        let tab = tab.borrow();
        tab.data.is_none() && tab.error.is_none() && !tab.requested
    };
    if !needs {
        return;
    }
    tab.borrow_mut().requested = true;
    spawn_local(load_tab(tab));
}

async fn load_tab(tab: Rc<RefCell<Tab>>) {
    let (sid, path) = {
        let tab = tab.borrow();
        (tab.sid.clone(), tab.path.clone())
    };
    let result = request_json(
        &format!("/api/sessions/{sid}/file-preview?path={}", encode(&path)),
        None,
    )
    .await;
    let (data, info, error) = match result {
        Ok(value) => {
            let value = page::json_value(&value);
            (value.clone(), value, None)
        }
        Err(failure) => {
            let info = Reflect::get(&failure, &JsValue::from_str("file"))
                .ok()
                .and_then(|file| page::json_value(&file));
            (None, info, Some(page::message_of(&failure)))
        }
    };
    {
        let mut tab = tab.borrow_mut();
        tab.data = data;
        tab.info = info;
        tab.error = error;
        tab.loading = false;
    }
    if page::session().as_deref() == Some(sid.as_str())
        && page::drawer() == "files"
        && active_is(&tab)
        && let Err(error) = draw_file_preview()
    {
        page::report_error(&error, true);
    }
}

fn save_preview_scroll() {
    PREVIEW.with(|cell| {
        let preview = cell.borrow();
        let Some(active) = preview.active.as_ref() else {
            return;
        };
        let mut tab = active.borrow_mut();
        let Some(panel) = tab.panel.as_ref() else {
            return;
        };
        if tab.panel_loading == Some(true) || panel.has_attribute("hidden") {
            return;
        }
        tab.scroll = page::scroll_top(panel);
    });
}

#[wasm_bindgen]
pub fn app_draw_file_preview() -> Result<(), JsValue> {
    draw_file_preview()
}

fn preview_icon(
    glyph: &str,
    label: &str,
    mut action: impl FnMut() + 'static,
) -> Result<Element, JsValue> {
    let button = page::el("button", "icon", "")?;
    button.set_attribute("type", "button")?;
    button.set_attribute("title", label)?;
    button.set_attribute("aria-label", label)?;
    page::append(&button, &app_icon(glyph)?);
    page::attach(
        &button,
        "click",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| action()),
    );
    Ok(button)
}

fn draw_file_preview() -> Result<(), JsValue> {
    let Some(tab) = PREVIEW.with(|cell| cell.borrow().active.clone()) else {
        return Ok(());
    };
    {
        let current = tab.borrow();
        if page::session().as_deref() != Some(current.sid.as_str()) {
            return Ok(());
        }
    }
    let (sid, path, source, loading, error, pdf_controls, data, info) = {
        let tab = tab.borrow();
        (
            tab.sid.clone(),
            tab.path.clone(),
            tab.source,
            tab.loading,
            tab.error.clone().unwrap_or_default(),
            tab.pdf_controls,
            tab.data.clone(),
            tab.info.clone(),
        )
    };
    let preview_json = data.as_ref().map(|data| {
        serde_json::json!({
            "kind": data.get("kind"), "name": data.get("name"), "path": data.get("path"),
            "size": data.get("size"), "cut": data.get("cut"),
        })
    });
    let info_json = info.as_ref().map(|info| {
        serde_json::json!({
            "path": info.get("path"), "can_browse": info.get("can_browse"),
            "can_open": info.get("can_open"),
        })
    });
    let plan = crate::app_ui::preview_plan(
        preview_json.as_ref(),
        source,
        loading,
        &error,
        info_json.as_ref(),
        pdf_controls,
    );
    let plan_view = plan["view"].as_str().unwrap_or("source").to_owned();
    let plan_path = plan["path"].as_str().unwrap_or("").to_owned();
    let plan_name = plan["name"].as_str().unwrap_or("").to_owned();
    let plan_path_display = plan_path.clone();
    if plan_view == "image" {
        PREVIEW.with(|cell| {
            let mut preview = cell.borrow_mut();
            preview.tabs.retain(|item| !Rc::ptr_eq(item, &tab));
            preview.active = preview
                .tabs
                .iter()
                .rev()
                .find(|item| item.borrow().sid == sid)
                .cloned();
        });
        if let Some(panel) = tab.borrow_mut().panel.take() {
            panel.remove();
        }
        let next = PREVIEW.with(|cell| cell.borrow().active.clone());
        if next.is_some() {
            draw_file_preview()?;
        } else {
            close_drawer()?;
        }
        show_picture_later(
            format!(
                "/api/sessions/{sid}/file?path={}",
                encode(&plan_path_display)
            ),
            plan_name,
        );
        return Ok(());
    }
    let tools_host = page::by_id("drawer-tools")?;
    let focus_tabs = document()?
        .active_element()
        .is_some_and(|active| tools_host.contains(Some(active.unchecked_ref::<Node>())));
    let preview_key = format!("{sid}:{path}");
    let body = page::by_id("drawer-body")?;
    if page::drawer() == "files"
        && body.get_attribute("data-preview-key").as_deref() == Some(preview_key.as_str())
    {
        save_preview_scroll();
    }
    let available: Vec<Rc<RefCell<Tab>>> = PREVIEW.with(|cell| {
        cell.borrow()
            .tabs
            .iter()
            .filter(|item| item.borrow().sid == sid)
            .cloned()
            .collect()
    });
    let tabs = page::el("div", "file-tabs", "")?;
    tabs.set_attribute("role", "tablist")?;
    tabs.set_attribute("aria-label", "Previewed files")?;
    for (index, item) in available.iter().enumerate() {
        let active = Rc::ptr_eq(item, &tab);
        let (id, path) = {
            let item = item.borrow();
            (item.id, item.path.clone())
        };
        let class = if active {
            "file-tab current"
        } else {
            "file-tab"
        };
        let node = page::el("span", class, "")?;
        let select = page::el("button", "tab-name", "")?;
        select.set_inner_html(&markdown::file_icon(&path));
        page::append(&select, &page::el("span", "file-name", &base_name(&path))?);
        select.set_attribute("type", "button")?;
        select.set_attribute("title", &path)?;
        select.set_attribute("role", "tab")?;
        select.set_attribute("id", &format!("file-tab-{id}"))?;
        select.set_attribute("aria-controls", &format!("file-preview-panel-{id}"))?;
        select.set_attribute("aria-selected", if active { "true" } else { "false" })?;
        select.set_attribute("tabindex", if active { "0" } else { "-1" })?;
        let click_sid = sid.clone();
        let select_path = path.clone();
        page::attach(
            &select,
            "click",
            Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                start_preview(&click_sid, &select_path);
            }),
        );
        let menu_anchor = select.clone();
        let menu_sid = sid.clone();
        let menu_path = path.clone();
        page::attach(
            &select,
            "contextmenu",
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                event.prevent_default();
                let anchor = menu_anchor.clone();
                let sid = menu_sid.clone();
                let path = menu_path.clone();
                spawn_local(async move {
                    if let Err(error) = file_menu(&anchor, &sid, &path, JsValue::UNDEFINED).await {
                        page::toast(&page::message_of(&error));
                    }
                });
            }),
        );
        let keys = available.clone();
        let focus_host = tools_host.clone();
        page::attach(
            &select,
            "keydown",
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Ok(event) = event.dyn_into::<KeyboardEvent>() else {
                    return;
                };
                if !["ArrowLeft", "ArrowRight", "Home", "End"].contains(&event.key().as_str()) {
                    return;
                }
                event.prevent_default();
                let total = keys.len();
                let next = match event.key().as_str() {
                    "Home" => 0,
                    "End" => total - 1,
                    "ArrowLeft" => (index + total - 1) % total,
                    _ => (index + 1) % total,
                };
                let chosen = keys[next].borrow();
                start_preview(&chosen.sid, &chosen.path);
                drop(chosen);
                if let Ok(Some(selected)) =
                    focus_host.query_selector("[role=\"tab\"][aria-selected=\"true\"]")
                {
                    page::focus_prevent_scroll(&selected);
                }
            }),
        );
        let close = page::el("button", "icon", "×")?;
        close.set_attribute("type", "button")?;
        close.set_attribute("aria-label", &format!("Close {}", base_name(&path)))?;
        let close_tab = Rc::clone(item);
        let close_host = tools_host.clone();
        let next_choice = available
            .get(index + 1)
            .or_else(|| {
                index
                    .checked_sub(1)
                    .and_then(|previous| available.get(previous))
            })
            .cloned();
        page::attach(
            &close,
            "click",
            Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                save_preview_scroll();
                PREVIEW.with(|cell| {
                    let mut preview = cell.borrow_mut();
                    preview.tabs.retain(|found| !Rc::ptr_eq(found, &close_tab));
                    let was_active = preview
                        .active
                        .as_ref()
                        .is_some_and(|active| Rc::ptr_eq(active, &close_tab));
                    if was_active {
                        preview.active = next_choice.clone();
                    }
                });
                if let Some(panel) = close_tab.borrow_mut().panel.take() {
                    panel.remove();
                }
                let next = PREVIEW.with(|cell| cell.borrow().active.clone());
                if next.is_some() {
                    if let Err(error) = draw_file_preview() {
                        page::report_error(&error, true);
                    }
                    if let Ok(Some(selected)) =
                        close_host.query_selector("[role=\"tab\"][aria-selected=\"true\"]")
                    {
                        page::focus_prevent_scroll(&selected);
                    }
                } else if let Err(error) = close_drawer() {
                    page::report_error(&error, true);
                }
            }),
        );
        page::append(&node, &select);
        page::append(&node, &close);
        page::append(&tabs, &node);
    }
    let toolbar = page::el("div", "preview-toolbar", "")?;
    let files = preview_icon("folder", "Browse files", || {
        let workbench = page::optional_global("freehandWorkbench");
        if workbench.is_truthy() {
            let _ = page::call_global(&workbench, "open", &[JsValue::from_str("files")]);
        }
    })?;
    let breadcrumb = page::el("div", "preview-breadcrumb", "")?;
    let full_path = if plan_path.is_empty() {
        info_json
            .as_ref()
            .and_then(|info| info.get("path"))
            .and_then(|path| path.as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| path.clone())
    } else {
        plan_path.clone()
    };
    breadcrumb.set_attribute("title", &full_path)?;
    let parent = plan["breadcrumb"]["parent"].as_str().unwrap_or("");
    if !parent.is_empty() && parent != "/" {
        page::append(
            &breadcrumb,
            &page::el("span", "preview-parent file-name", parent)?,
        );
        page::append(&breadcrumb, &page::el("span", "preview-separator", "›")?);
    }
    let filename = plan["breadcrumb"]["name"]
        .as_str()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| base_name(&path));
    page::append(
        &breadcrumb,
        &page::el("span", "preview-filename file-name", &filename)?,
    );
    let menu_anchor = breadcrumb.clone();
    let crumb_sid = sid.clone();
    let menu_path = path.clone();
    page::attach(
        &breadcrumb,
        "contextmenu",
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            event.prevent_default();
            let anchor = menu_anchor.clone();
            let sid = crumb_sid.clone();
            let path = menu_path.clone();
            spawn_local(async move {
                if let Err(error) = file_menu(&anchor, &sid, &path, JsValue::UNDEFINED).await {
                    page::toast(&page::message_of(&error));
                }
            });
        }),
    );
    let tools = page::el("div", "preview-tools", "")?;
    let refresh_tab = Rc::clone(&tab);
    let refresh = preview_icon("refresh", "Refresh", move || {
        refresh_file(refresh_tab.clone())
    })?;
    if loading && let Ok(refresh) = refresh.clone().dyn_into::<HtmlButtonElement>() {
        refresh.set_disabled(true);
    }
    let more = preview_icon("more", "File actions", || {})?;
    let more_anchor = more.clone();
    let more_tab = Rc::clone(&tab);
    let extra_plan = plan.clone();
    let more_sid = sid.clone();
    let more_path = path.clone();
    page::attach(
        &more,
        "click",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let extra = if extra_plan["view"].as_str() == Some("pdf") {
                let label = extra_plan["pdf_controls_label"]
                    .as_str()
                    .unwrap_or("Show PDF controls")
                    .to_owned();
                let tab = Rc::clone(&more_tab);
                Array::of2(
                    &JsValue::from_str("-"),
                    &Array::of2(
                        &JsValue::from_str(&label),
                        &page::once(move || {
                            let mut tab = tab.borrow_mut();
                            tab.pdf_controls = !tab.pdf_controls;
                            if let Some(panel) = tab.panel.take() {
                                panel.remove();
                            }
                            drop(tab);
                            if let Err(error) = draw_file_preview() {
                                page::report_error(&error, true);
                            }
                        }),
                    ),
                )
            } else {
                Array::new()
            };
            let anchor = more_anchor.clone();
            let sid = more_sid.clone();
            let path = more_path.clone();
            spawn_local(async move {
                if let Err(error) = file_menu(&anchor, &sid, &path, extra.into()).await {
                    page::toast(&page::message_of(&error));
                }
            });
        }),
    );
    more.set_attribute("aria-haspopup", "menu")?;
    if plan["actions"].as_array().is_some_and(|actions| {
        actions
            .iter()
            .any(|item| item["action"].as_str() == Some("browser"))
    }) {
        let sid = sid.clone();
        let path = path.clone();
        page::append(
            &tools,
            &preview_icon("external", "Open in browser", move || {
                let sid = sid.clone();
                let path = path.clone();
                spawn_local(async move {
                    if let Err(error) = file_action(&sid, &path, "browser").await {
                        page::toast(&page::message_of(&error));
                    }
                });
            })?,
        );
    }
    page::append(&tools, &refresh);
    page::append(&tools, &more);
    page::append(&toolbar, &files);
    page::append(&toolbar, &breadcrumb);
    page::append(&toolbar, &tools);

    let needs_panel = {
        let tab = tab.borrow();
        tab.panel.is_none() || tab.panel_loading != Some(tab.loading)
    };
    if needs_panel {
        let mut tab_ref = tab.borrow_mut();
        if let Some(panel) = tab_ref.panel.take() {
            panel.remove();
        }
        tab_ref.panel_loading = Some(tab_ref.loading);
        let panel = page::el("div", "file-preview", "")?;
        panel.set_attribute("id", &format!("file-preview-panel-{}", tab_ref.id))?;
        panel.set_attribute("aria-labelledby", &format!("file-tab-{}", tab_ref.id))?;
        panel.set_attribute("role", "tabpanel")?;
        panel.set_attribute("tabindex", "0")?;
        panel.set_attribute("aria-label", &base_name(&tab_ref.path))?;
        panel.set_attribute("aria-busy", if tab_ref.loading { "true" } else { "false" })?;
        if plan_view == "loading" {
            page::append(&panel, &page::el("p", "lede", "Loading file…")?);
        } else if plan_view == "error" {
            let empty = page::el("div", "preview-unavailable", "")?;
            let kind = page::el("span", "preview-file-icon", "")?;
            kind.set_inner_html(&markdown::file_icon(&tab_ref.path));
            page::append(&empty, &kind);
            page::append(&empty, &page::el("h3", "", "Preview unavailable")?);
            page::append(
                &empty,
                &page::el("p", "preview-error", plan["error"].as_str().unwrap_or(""))?,
            );
            let actions = page::el("div", "preview-fallback-actions", "")?;
            for item in plan["actions"].as_array().into_iter().flatten() {
                if item["action"].as_str() == Some("download") {
                    let download = page::el("a", "btn", "Download")?;
                    download.set_attribute(
                        "href",
                        &format!(
                            "/api/sessions/{}/download?path={}",
                            tab_ref.sid,
                            encode(&tab_ref.path)
                        ),
                    )?;
                    download.set_attribute("download", plan_name.as_str())?;
                    page::append(&actions, &download);
                } else {
                    let label = item["label"].as_str().unwrap_or("");
                    let action = item["action"].as_str().unwrap_or("").to_owned();
                    let button = page::el("button", "btn", label)?;
                    button.set_attribute("type", "button")?;
                    let sid = tab_ref.sid.clone();
                    let path = tab_ref.path.clone();
                    page::attach(
                        &button,
                        "click",
                        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                            let sid = sid.clone();
                            let path = path.clone();
                            let action = action.clone();
                            spawn_local(async move {
                                if let Err(error) = file_action(&sid, &path, &action).await {
                                    page::toast(&page::message_of(&error));
                                }
                            });
                        }),
                    );
                    page::append(&actions, &button);
                }
            }
            page::append(&empty, &actions);
            page::append(&panel, &empty);
        } else if plan_view == "html" {
            let frame = page::el("iframe", "preview-html", "")?;
            frame.set_attribute("title", &plan_name)?;
            frame.set_attribute("sandbox", "allow-scripts")?;
            frame.set_attribute("referrerpolicy", "no-referrer")?;
            frame.set_attribute(
                "src",
                data.as_ref()
                    .and_then(|data| data.get("preview_url"))
                    .and_then(|url| url.as_str())
                    .unwrap_or(""),
            )?;
            panel.class_list().add_1("html-document")?;
            page::append(&panel, &frame);
        } else if plan_view == "pdf" {
            let frame = page::el("iframe", "preview-pdf", "")?;
            frame.set_attribute("title", &plan_name)?;
            frame.set_attribute(
                "src",
                &format!(
                    "/api/sessions/{}/pdf?path={}#toolbar={}&navpanes=0&pagemode=none&view=FitH",
                    tab_ref.sid,
                    encode(&tab_ref.path),
                    if tab_ref.pdf_controls { 1 } else { 0 }
                ),
            )?;
            panel.class_list().add_1("pdf-document")?;
            page::append(&panel, &frame);
        } else if plan_view == "csv" {
            let table = page::el("table", "data-table", "")?;
            if let Some(rows) = data
                .as_ref()
                .and_then(|data| data.get("rows"))
                .and_then(|rows| rows.as_array())
            {
                for (index, row) in rows.iter().enumerate() {
                    let tr = page::el("tr", "", "")?;
                    page::append(&tr, &page::el("th", "", &(index + 1).to_string())?);
                    for cell in row.as_array().into_iter().flatten() {
                        let text = cell
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| cell.to_string());
                        let tag = if index == 0 { "th" } else { "td" };
                        page::append(&tr, &page::el(tag, "", &text)?);
                    }
                    page::append(&table, &tr);
                }
            }
            page::append(
                &panel,
                &page::el("p", "lede", plan["csv_note"].as_str().unwrap_or(""))?,
            );
            page::append(&panel, &table);
            if plan["csv_more"].as_bool().unwrap_or(false) {
                page::append(
                    &panel,
                    &page::el("p", "lede", "More rows available in the downloaded file.")?,
                );
            }
        } else {
            let is_markdown = plan_view == "markdown";
            let class = if is_markdown {
                "say preview-markdown"
            } else {
                "preview-source"
            };
            let body_node = page::el("div", class, "")?;
            if is_markdown {
                let text = data
                    .as_ref()
                    .and_then(|data| data.get("text"))
                    .and_then(|text| text.as_str())
                    .unwrap_or("");
                body_node.set_inner_html(&markdown_wasm::markdown(text));
                app_bind_reply_images(&body_node)?;
            } else {
                let text = data
                    .as_ref()
                    .and_then(|data| data.get("text"))
                    .and_then(|text| text.as_str())
                    .unwrap_or("");
                let name = data
                    .as_ref()
                    .and_then(|data| data.get("name"))
                    .and_then(|name| name.as_str())
                    .unwrap_or("");
                let language = name.rsplit('.').next().unwrap_or("");
                body_node.set_inner_html(&markdown_wasm::code_block(text, language));
            }
            page::append(
                &panel,
                &page::el("p", "lede", plan["read_only"].as_str().unwrap_or(""))?,
            );
            page::append(&panel, &body_node);
        }
        tab_ref.panel = Some(panel);
    }
    if plan["mode"].is_object() {
        let mode = page::el(
            "button",
            "preview-mode",
            plan["mode"]["label"].as_str().unwrap_or(""),
        )?;
        mode.set_attribute("type", "button")?;
        mode.set_attribute("aria-label", plan["mode"]["aria"].as_str().unwrap_or(""))?;
        let mode_tab = Rc::clone(&tab);
        page::attach(
            &mode,
            "click",
            Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                save_preview_scroll();
                {
                    let mut tab = mode_tab.borrow_mut();
                    tab.source = !tab.source;
                    if let Some(panel) = tab.panel.take() {
                        panel.remove();
                    }
                }
                if let Err(error) = draw_file_preview() {
                    page::report_error(&error, true);
                }
            }),
        );
        tools.insert_before(&mode, tools.first_child().as_ref())?;
    }
    let host =
        body.query_selector(".preview-content")?
            .unwrap_or(page::el("div", "preview-content", "")?);
    let all: Vec<Rc<RefCell<Tab>>> = PREVIEW.with(|cell| cell.borrow().tabs.clone());
    for item in all {
        let mut item_ref = item.borrow_mut();
        let Some(panel) = item_ref.panel.clone() else {
            continue;
        };
        if item_ref.sid != sid {
            panel.remove();
            item_ref.panel = None;
            continue;
        }
        if panel.parent_node().as_ref() != Some(host.as_ref()) {
            page::append(&host, &panel);
        }
        let hidden = !Rc::ptr_eq(&item, &tab);
        page::set_hidden(&panel, hidden);
    }
    open_drawer(
        "files",
        "File preview",
        std::slice::from_ref(&tabs),
        &[toolbar, host.clone()],
    )?;
    let panel = tab.borrow().panel.clone();
    if let Some(panel) = panel {
        page::set_scroll_top(&panel, tab.borrow().scroll);
    }
    body.set_attribute("data-preview-key", &preview_key)?;
    let selected = tabs.query_selector("[aria-selected=\"true\"]")?;
    if focus_tabs && let Some(selected) = selected.as_ref() {
        page::focus_prevent_scroll(selected);
    }
    if let Some(selected) = selected {
        page::scroll_into_view(&selected, "nearest", "nearest");
    }
    Ok(())
}

fn refresh_file(tab: Rc<RefCell<Tab>>) {
    {
        let tab = tab.borrow();
        if page::session().as_deref() != Some(tab.sid.as_str()) {
            return;
        }
    }
    if active_is(&tab) {
        save_preview_scroll();
    }
    {
        let mut tab = tab.borrow_mut();
        if let Some(panel) = tab.panel.take() {
            panel.remove();
        }
        tab.data = None;
        tab.info = None;
        tab.error = None;
        tab.requested = false;
        tab.loading = true;
    }
    let (sid, path) = {
        let tab = tab.borrow();
        (tab.sid.clone(), tab.path.clone())
    };
    start_preview(&sid, &path);
}

fn document() -> Result<Document, JsValue> {
    page::document()
}

pub(crate) fn open_drawer(
    kind: &str,
    title: &str,
    tools: &[Element],
    body: &[Element],
) -> Result<(), JsValue> {
    let prior = page::drawer();
    if prior.is_empty()
        && let Some(active) = document()?.active_element()
    {
        PREVIEW.with(|preview| preview.borrow_mut().focus_from = Some(active));
    }
    let reading = page::reading_position();
    if prior == "files" && kind != "files" {
        save_preview_scroll();
    }
    if prior != kind {
        page::next_drawer_request();
    }
    page::set_drawer(Some(kind));
    page::by_id("drawer-title")?.set_text_content(Some(title));
    let tools_host = page::by_id("drawer-tools")?;
    tools_host.replace_children_with_node_0();
    for tool in tools {
        tools_host.append_child(tool)?;
    }
    let container = page::by_id("drawer-body")?;
    if kind == "files" {
        let children = container.child_nodes();
        let mut existing = Vec::new();
        for index in 0..children.length() {
            if let Some(node) = children.item(index) {
                existing.push(node);
            }
        }
        for node in &existing {
            if !body.iter().any(|keep| keep.is_same_node(Some(node))) {
                let _ = container.remove_child(node);
            }
        }
        for (index, node) in body.iter().enumerate() {
            let current = container.child_nodes().item(index as u32);
            let same = current
                .as_ref()
                .is_some_and(|current| current.is_same_node(Some(node)));
            if !same {
                container.insert_before(node, current.as_ref())?;
            }
        }
    } else {
        container.replace_children_with_node_0();
        for node in body {
            container.append_child(node)?;
        }
    }
    let drawer = page::by_id("drawer")?;
    drawer
        .class_list()
        .toggle_with_force("document-preview", kind == "files")?;
    page::set_scroll_top(&container, 0.0);
    page::set_hidden(&drawer, false);
    let app = page::by_id("app")?;
    app.class_list().add_1("drawer")?;
    let panels = page::optional_global("freehandPanels");
    if panels.is_truthy() {
        let _ = page::call_global(&panels, "drawTabs", &[JsValue::from_str(kind)]);
    }
    page::restore_reading(&reading);
    app.class_list().remove_1("nav")?;
    page::side_buttons();
    Ok(())
}

#[wasm_bindgen]
pub fn app_open_drawer(
    kind: &str,
    title: &str,
    tools: JsValue,
    body: JsValue,
) -> Result<(), JsValue> {
    open_drawer(kind, title, &elements(&tools)?, &elements(&body)?)
}

fn elements(value: &JsValue) -> Result<Vec<Element>, JsValue> {
    let array = value
        .dyn_ref::<Array>()
        .ok_or_else(|| JsValue::from_str("drawer children are not an array"))?;
    let mut found = Vec::new();
    for index in 0..array.length() {
        if let Ok(element) = array.get(index).dyn_into::<Element>() {
            found.push(element);
        }
    }
    Ok(found)
}

#[wasm_bindgen]
pub fn app_panel_empty(
    glyph: &str,
    title: &str,
    detail: &str,
    actions: JsValue,
) -> Result<Element, JsValue> {
    let box_ = page::el("div", "panel-empty", "")?;
    let mark = page::el("span", "mark", "")?;
    page::append(&mark, &app_icon(glyph)?);
    page::append(&box_, &mark);
    page::append(&box_, &page::el("h3", "", title)?);
    if !detail.is_empty() {
        page::append(&box_, &page::el("p", "", detail)?);
    }
    let actions = elements(&actions)?;
    if !actions.is_empty() {
        let row = page::el("div", "actions", "")?;
        for action in actions {
            page::append(&row, &action);
        }
        page::append(&box_, &row);
    }
    Ok(box_)
}

pub(crate) fn panel_empty(glyph: &str, title: &str, detail: &str) -> Result<Element, JsValue> {
    app_panel_empty(glyph, title, detail, Array::new().into())
}

#[wasm_bindgen]
pub fn app_close_drawer() -> Result<(), JsValue> {
    close_drawer()
}

pub(crate) fn close_drawer() -> Result<(), JsValue> {
    let workbench = page::optional_global("freehandWorkbench");
    if workbench.is_truthy() {
        let nav = page::field(&workbench, "nav");
        if nav.is_truthy() {
            let _ = page::call_global(&nav, "close", &[]);
        }
    }
    let drawer = page::by_id("drawer")?;
    let active = document()?.active_element();
    let return_focus = active
        .as_ref()
        .is_some_and(|active| drawer.contains(Some(active.unchecked_ref::<Node>())));
    let reading = page::reading_position();
    if page::drawer() == "files" {
        save_preview_scroll();
    }
    page::next_drawer_request();
    page::set_drawer(None);
    page::set_drawer_commit(None);
    page::set_hidden(&drawer, true);
    let app = page::by_id("app")?;
    app.class_list().remove_1("drawer")?;
    app.class_list().remove_1("nav")?;
    let panels = page::optional_global("freehandPanels");
    if panels.is_truthy() {
        let _ = page::call_global(&panels, "drawTabs", &[JsValue::NULL]);
    }
    page::restore_reading(&reading);
    page::side_buttons();
    if return_focus {
        let focus_from = PREVIEW.with(|preview| preview.borrow_mut().focus_from.take());
        let body = document()?.body();
        let target = focus_from
            .filter(|element| {
                page::visible(element)
                    && !body.as_ref().is_some_and(|body| {
                        element.is_same_node(Some(body.unchecked_ref::<Node>()))
                    })
            })
            .or_else(|| {
                document()
                    .ok()?
                    .query_selector(".panel-toggle")
                    .ok()
                    .flatten()
            });
        if let Some(target) = target {
            page::focus_prevent_scroll(&target);
        }
    } else {
        PREVIEW.with(|preview| preview.borrow_mut().focus_from = None);
    }
    Ok(())
}

// ---- the picture viewer -------------------------------------------------------------------------------------------

struct PictureShared {
    stage: Element,
    img: HtmlImageElement,
    less: HtmlButtonElement,
    more: HtmlButtonElement,
    actual: HtmlButtonElement,
    fit: HtmlButtonElement,
    percent: Element,
    state: RefCell<Photo>,
    pointers: RefCell<Vec<(i32, f64, f64)>>,
    pinched: Cell<bool>,
    alive: Cell<bool>,
}

struct Photo {
    scale: f64,
    x: f64,
    y: f64,
    fitted: bool,
    loaded: bool,
}

struct Picture {
    shared: Rc<PictureShared>,
    resize: Option<ResizeObserver>,
    listeners: Vec<page::Listener>,
    key: Option<page::Listener>,
}

impl Picture {
    fn cleanup(&mut self) {
        self.shared.alive.set(false);
        if let Some(resize) = self.resize.take() {
            resize.disconnect();
        }
        self.shared.pointers.borrow_mut().clear();
        self.listeners.clear();
        self.key.take();
    }
}

fn paint(shared: &PictureShared) {
    let mut state = shared.state.borrow_mut();
    for button in [&shared.less, &shared.more, &shared.actual, &shared.fit] {
        button.set_disabled(!state.loaded);
    }
    let width = shared.stage.client_width() as f64;
    let height = shared.stage.client_height() as f64;
    if !state.loaded || !shared.alive.get() || width == 0.0 || height == 0.0 {
        return;
    }
    let fit = preview::fit_scale(
        width,
        height,
        shared.img.natural_width() as f64,
        shared.img.natural_height() as f64,
    );
    if state.fitted {
        state.scale = fit;
    }
    let image_width = shared.img.natural_width() as f64 * state.scale;
    let image_height = shared.img.natural_height() as f64 * state.scale;
    let max_x = (image_width - width).max(0.0) / 2.0;
    let max_y = (image_height - height).max(0.0) / 2.0;
    state.x = preview::clamp(state.x, -max_x, max_x);
    state.y = preview::clamp(state.y, -max_y, max_y);
    let _ = shared.img.style().set_property("max-width", "none");
    let _ = shared.img.style().set_property("max-height", "none");
    let _ = shared
        .img
        .style()
        .set_property("width", &format!("{image_width}px"));
    let _ = shared
        .img
        .style()
        .set_property("height", &format!("{image_height}px"));
    let _ = shared.img.style().set_property(
        "transform",
        &format!("translate({}px, {}px)", state.x, state.y),
    );
    let _ = shared
        .stage
        .class_list()
        .toggle_with_force("pannable", max_x > 0.0 || max_y > 0.0);
    shared
        .percent
        .set_text_content(Some(&preview::percent(state.scale)));
    shared
        .less
        .set_disabled(state.scale <= preview::min_scale(fit));
    shared.more.set_disabled(state.scale >= 8.0);
}

fn zoom(shared: &PictureShared, next: f64, cx: Option<f64>, cy: Option<f64>, dx: f64, dy: f64) {
    let loaded = shared.state.borrow().loaded;
    if !loaded {
        return;
    }
    let rect = shared.stage.get_bounding_client_rect();
    let px = cx.map_or(0.0, |cx| cx - rect.left() - rect.width() / 2.0);
    let py = cy.map_or(0.0, |cy| cy - rect.top() - rect.height() / 2.0);
    let (scale, low, high) = {
        let state = shared.state.borrow();
        let fit = preview::fit_scale(
            shared.stage.client_width() as f64,
            shared.stage.client_height() as f64,
            shared.img.natural_width() as f64,
            shared.img.natural_height() as f64,
        );
        (state.scale, preview::min_scale(fit), 8.0)
    };
    let pan = preview::zoom_at(
        scale,
        shared.state.borrow().x,
        shared.state.borrow().y,
        next,
        px,
        py,
        dx,
        dy,
        low,
        high,
    );
    {
        let mut state = shared.state.borrow_mut();
        state.scale = pan.scale;
        state.x = pan.x;
        state.y = pan.y;
        state.fitted = false;
    }
    paint(shared);
}

fn gesture(shared: &PictureShared) -> (f64, f64, f64) {
    let pointers = shared.pointers.borrow();
    let first = pointers.first().copied().unwrap_or((0, 0.0, 0.0));
    let second = pointers.get(1).copied().unwrap_or(first);
    (
        (first.1 + second.1) / 2.0,
        (first.2 + second.2) / 2.0,
        ((first.1 - second.1).powi(2) + (first.2 - second.2).powi(2)).sqrt(),
    )
}

async fn show_picture(url: &str, title: &str) -> Result<(), JsValue> {
    let slot: Rc<RefCell<Option<Picture>>> = Rc::new(RefCell::new(None));
    let slot_for_build = Rc::clone(&slot);
    let url = url.to_owned();
    let title = title.to_owned();
    let builder = Closure::<dyn FnMut(JsValue, JsValue)>::new(
        move |box_value: JsValue, done_value: JsValue| {
            let Ok(done) = done_value.dyn_into::<Function>() else {
                return;
            };
            if let Err(error) = build_picture(&box_value, &done, &url, &title, &slot_for_build) {
                console::error_1(&error);
                let _ = done.call1(&JsValue::NULL, &JsValue::NULL);
            }
        },
    );
    let function: Function = builder.as_ref().unchecked_ref::<Function>().clone();
    let promise = app_dialogs_wasm::app_open_dialog(&function, "picture")?;
    drop(builder);
    let picture = slot.borrow_mut().take();
    let outcome = JsFuture::from(promise).await;
    if let Some(mut picture) = picture {
        picture.cleanup();
    }
    outcome.map(|_| ())
}

fn build_picture(
    box_value: &JsValue,
    done: &Function,
    url: &str,
    title: &str,
    slot: &Rc<RefCell<Option<Picture>>>,
) -> Result<(), JsValue> {
    let box_ = box_value
        .clone()
        .dyn_into::<Element>()
        .map_err(|_| JsValue::from_str("the picture dialog is not an element"))?;
    box_.set_attribute("aria-label", "Image preview")?;
    let header = page::el("div", "picture-header", "")?;
    let name = page::el("span", "picture-name file-name", title)?;
    name.set_attribute("title", title)?;
    let controls = page::el("div", "picture-controls", "")?;
    let make = |class: &str, text: &str, label: &str| -> Result<HtmlButtonElement, JsValue> {
        let button = page::el("button", &format!("picture-control {class}"), text)?;
        button.set_attribute("type", "button")?;
        button.set_attribute("title", label)?;
        button.set_attribute("aria-label", label)?;
        button
            .dyn_into::<HtmlButtonElement>()
            .map_err(|_| JsValue::from_str("a picture control is not a button"))
    };
    let less = make("picture-zoom-out", "−", "Zoom out")?;
    let more = make("picture-zoom-in", "+", "Zoom in")?;
    let percent = page::el("span", "picture-scale", "—")?;
    percent.set_attribute("aria-label", "Zoom level")?;
    let actual = make("picture-actual", "100%", "Actual size")?;
    let fit = make("picture-fit", "Fit", "Fit to window")?;
    let close = make("icon picture-close", "", "Close")?;
    page::append(&close, &app_icon("close")?);
    page::append(&controls, &less);
    page::append(&controls, &percent);
    page::append(&controls, &more);
    page::append(&controls, &actual);
    page::append(&controls, &fit);
    page::append(&header, &name);
    page::append(&header, &controls);
    page::append(&header, &close);
    let stage = page::el("div", "picture-stage", "")?;
    stage.set_attribute(
        "title",
        "Scroll to zoom · Drag to pan · Double-click to fit",
    )?;
    let img = page::el("img", "", "")?
        .dyn_into::<HtmlImageElement>()
        .map_err(|_| JsValue::from_str("the picture is not an image"))?;
    img.set_alt(title);
    let _ = img.set_attribute("draggable", "false");
    page::append(&stage, &img);
    page::append(&box_, &header);
    page::append(&box_, &stage);
    let shared = Rc::new(PictureShared {
        stage: stage.clone(),
        img: img.clone(),
        less: less.clone(),
        more: more.clone(),
        actual: actual.clone(),
        fit: fit.clone(),
        percent: percent.clone(),
        state: RefCell::new(Photo {
            scale: 1.0,
            x: 0.0,
            y: 0.0,
            fitted: true,
            loaded: false,
        }),
        pointers: RefCell::new(Vec::new()),
        pinched: Cell::new(false),
        alive: Cell::new(true),
    });
    let mut picture = Picture {
        shared: Rc::clone(&shared),
        resize: None,
        listeners: Vec::new(),
        key: None,
    };
    let close_shared = Rc::clone(&shared);
    let close_done = done.clone();
    page::attach(
        &close,
        "click",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            close_shared.alive.set(false);
            let _ = close_done.call1(&JsValue::NULL, &JsValue::NULL);
        }),
    );
    let controls_shared = Rc::clone(&shared);
    page::attach(
        &less,
        "click",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let scale = controls_shared.state.borrow().scale;
            zoom(&controls_shared, scale / 1.25, None, None, 0.0, 0.0);
        }),
    );
    let controls_shared = Rc::clone(&shared);
    page::attach(
        &more,
        "click",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let scale = controls_shared.state.borrow().scale;
            zoom(&controls_shared, scale * 1.25, None, None, 0.0, 0.0);
        }),
    );
    let controls_shared = Rc::clone(&shared);
    page::attach(
        &actual,
        "click",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            zoom(&controls_shared, 1.0, None, None, 0.0, 0.0);
        }),
    );
    let controls_shared = Rc::clone(&shared);
    page::attach(
        &fit,
        "click",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            {
                let mut state = controls_shared.state.borrow_mut();
                state.fitted = true;
                state.x = 0.0;
                state.y = 0.0;
            }
            paint(&controls_shared);
        }),
    );
    let wheel_shared = Rc::clone(&shared);
    picture.listeners.push(page::Listener::new(
        &stage,
        "wheel",
        false,
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            event.prevent_default();
            let Ok(event) = event.dyn_into::<WheelEvent>() else {
                return;
            };
            let scale = wheel_shared.state.borrow().scale;
            let next = preview::wheel_scale(
                scale,
                event.delta_y(),
                event.delta_mode(),
                wheel_shared.stage.client_height() as f64,
                event.ctrl_key(),
            );
            zoom(
                &wheel_shared,
                next,
                Some(event.client_x() as f64),
                Some(event.client_y() as f64),
                0.0,
                0.0,
            );
        }),
    )?);
    let double_shared = Rc::clone(&shared);
    picture.listeners.push(page::Listener::new(
        &stage,
        "dblclick",
        false,
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Ok(event) = event.clone().dyn_into::<MouseEvent>() else {
                return;
            };
            let on_image = event
                .target()
                .and_then(|target| target.dyn_ref::<Node>().cloned())
                .is_some_and(|target| {
                    target.is_same_node(Some(double_shared.img.unchecked_ref::<Node>()))
                });
            if !on_image && !double_shared.stage.class_list().contains("pannable") {
                return;
            }
            event.prevent_default();
            let (fitted, scale) = {
                let state = double_shared.state.borrow();
                (state.fitted, state.scale)
            };
            if fitted {
                zoom(
                    &double_shared,
                    scale.max(1.0) * 2.0,
                    Some(event.client_x() as f64),
                    Some(event.client_y() as f64),
                    0.0,
                    0.0,
                );
            } else {
                {
                    let mut state = double_shared.state.borrow_mut();
                    state.fitted = true;
                    state.x = 0.0;
                    state.y = 0.0;
                }
                paint(&double_shared);
            }
        }),
    )?);
    let down_shared = Rc::clone(&shared);
    picture.listeners.push(page::Listener::new(
        &stage,
        "pointerdown",
        false,
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Ok(event) = event.dyn_into::<PointerEvent>() else {
                return;
            };
            let loaded = down_shared.state.borrow().loaded;
            if !loaded
                || event.button() != 0
                || (event.pointer_type() != "touch"
                    && !down_shared.stage.class_list().contains("pannable"))
            {
                return;
            }
            down_shared.pointers.borrow_mut().push((
                event.pointer_id(),
                event.client_x() as f64,
                event.client_y() as f64,
            ));
            let _ = down_shared.stage.set_pointer_capture(event.pointer_id());
            let _ = down_shared.stage.class_list().add_1("dragging");
            if down_shared.pointers.borrow().len() > 1 {
                down_shared.pinched.set(true);
                event.stop_propagation();
            }
        }),
    )?);
    let move_shared = Rc::clone(&shared);
    picture.listeners.push(page::Listener::new(
        &stage,
        "pointermove",
        false,
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Ok(event) = event.dyn_into::<PointerEvent>() else {
                return;
            };
            if !move_shared
                .pointers
                .borrow()
                .iter()
                .any(|(id, _, _)| *id == event.pointer_id())
            {
                return;
            }
            let (bx, by, distance) = gesture(&move_shared);
            {
                let mut pointers = move_shared.pointers.borrow_mut();
                if let Some(pointer) = pointers
                    .iter_mut()
                    .find(|(id, _, _)| *id == event.pointer_id())
                {
                    pointer.1 = event.client_x() as f64;
                    pointer.2 = event.client_y() as f64;
                }
            }
            let (ax, ay, _) = gesture(&move_shared);
            let dx = ax - bx;
            let dy = ay - by;
            if move_shared.pointers.borrow().len() > 1 && distance > 0.0 {
                let scale = move_shared.state.borrow().scale;
                zoom(
                    &move_shared,
                    scale * (gesture(&move_shared).2) / distance,
                    Some(bx),
                    Some(by),
                    dx,
                    dy,
                );
            } else {
                {
                    let mut state = move_shared.state.borrow_mut();
                    state.x += dx;
                    state.y += dy;
                }
                paint(&move_shared);
            }
        }),
    )?);
    for event in ["pointerup", "pointercancel", "lostpointercapture"] {
        let release_shared = Rc::clone(&shared);
        picture.listeners.push(page::Listener::new(
            &stage,
            event,
            false,
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Ok(event) = event.dyn_into::<PointerEvent>() else {
                    return;
                };
                let removed = {
                    let mut pointers = release_shared.pointers.borrow_mut();
                    let len = pointers.len();
                    pointers.retain(|(id, _, _)| *id != event.pointer_id());
                    pointers.len() != len
                };
                if !removed {
                    return;
                }
                if release_shared.pinched.get() {
                    event.stop_propagation();
                }
                if release_shared.pointers.borrow().is_empty() {
                    let _ = release_shared.stage.class_list().remove_1("dragging");
                    release_shared.pinched.set(false);
                }
            }),
        )?);
    }
    let key_shared = Rc::clone(&shared);
    picture.key = Some(page::Listener::new(
        &box_,
        "keydown",
        false,
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Ok(event) = event.dyn_into::<KeyboardEvent>() else {
                return;
            };
            let composing = event.is_composing() || event.key_code() == 229;
            let loaded = key_shared.state.borrow().loaded;
            if composing || event.ctrl_key() || event.meta_key() || event.alt_key() || !loaded {
                return;
            }
            let key = event.key();
            let scale = key_shared.state.borrow().scale;
            match key.as_str() {
                "+" | "=" => zoom(&key_shared, scale * 1.25, None, None, 0.0, 0.0),
                "-" => zoom(&key_shared, scale / 1.25, None, None, 0.0, 0.0),
                "0" => {
                    {
                        let mut state = key_shared.state.borrow_mut();
                        state.fitted = true;
                        state.x = 0.0;
                        state.y = 0.0;
                    }
                    paint(&key_shared);
                }
                "1" => zoom(&key_shared, 1.0, None, None, 0.0, 0.0),
                other
                    if other.starts_with("Arrow")
                        && key_shared.stage.class_list().contains("pannable") =>
                {
                    {
                        let mut state = key_shared.state.borrow_mut();
                        match other {
                            "ArrowLeft" => state.x += 40.0,
                            "ArrowRight" => state.x -= 40.0,
                            "ArrowUp" => state.y += 40.0,
                            "ArrowDown" => state.y -= 40.0,
                            _ => {}
                        }
                    }
                    paint(&key_shared);
                }
                _ => return,
            }
            event.prevent_default();
            event.stop_propagation();
        }),
    )?);
    let load_shared = Rc::clone(&shared);
    let load_img = img.clone();
    page::attach_once(
        load_img.as_ref(),
        "load",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            if !load_shared.alive.get() {
                return;
            }
            load_shared.state.borrow_mut().loaded = true;
            paint(&load_shared);
        }),
    );
    let error_shared = Rc::clone(&shared);
    page::attach_once(
        img.as_ref(),
        "error",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            if !error_shared.alive.get() {
                return;
            }
            if let Ok(message) = page::el("p", "picture-error", "Could not load this image.") {
                error_shared.stage.replace_children_with_node_0();
                page::append(&error_shared.stage, &message);
            }
        }),
    );
    let resize_shared = Rc::clone(&shared);
    let resize = ResizeObserver::new(
        Closure::<dyn FnMut()>::new(move || paint(&resize_shared))
            .into_js_value()
            .unchecked_ref(),
    )?;
    resize.observe(&stage);
    picture.resize = Some(resize);
    paint(&shared);
    img.set_src(url);
    // A cached image can be complete before the load event is delivered; draw it now rather than wait.
    if img.complete() && img.natural_width() > 0 {
        shared.state.borrow_mut().loaded = true;
        paint(&shared);
    }
    *slot.borrow_mut() = Some(picture);
    Ok(())
}
