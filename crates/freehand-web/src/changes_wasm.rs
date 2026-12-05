//! The changes drawer, undo, rewind, branch and the context view, drawn and lived by the browser module.
//!
//! The page keeps callable names (`setChanges`, `refreshChanged`, `showChanges`, `undo`, `rewind`,
//! `showContext`, ...) that forward here. Scoped requests, the diff's scroll and fold state, the rewind
//! dialog's live preview and its safety choice all belong to this module; the page's own state is read
//! and written through the pointers `app_previews_bind` installed.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::rc::Rc;

use js_sys::{Array, Function, Object, Promise, Reflect};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    Element, Event, HtmlButtonElement, HtmlDialogElement, HtmlElement, HtmlFormElement,
    HtmlInputElement, KeyboardEvent, Node,
};

use crate::app_dialogs_wasm::{app_confirm_dialog, app_open_dialog};
use crate::app_shell_wasm::{app_icon, request_json};
use crate::changes as words;
use crate::markdown;
use crate::markdown_wasm;
use crate::page_wasm as page;
use crate::preview_wasm;

thread_local! {
    static CHANGES: RefCell<Changes> = const { RefCell::new(Changes::new()) };
}

struct Changes {
    request: u64,
    diff_request: u64,
    split: Option<bool>,
    wrap: Option<bool>,
    diff_key: String,
    diff_data: Option<DiffData>,
    timer: Option<i32>,
    scroll: Option<page::Listener>,
}

impl Changes {
    const fn new() -> Self {
        Self {
            request: 0,
            diff_request: 0,
            split: None,
            wrap: None,
            diff_key: String::new(),
            diff_data: None,
            timer: None,
            scroll: None,
        }
    }

    fn split(&mut self) -> bool {
        *self
            .split
            .get_or_insert_with(|| page::recall_bool("freehand.diffSplit", false))
    }

    fn wrap(&mut self) -> bool {
        *self
            .wrap
            .get_or_insert_with(|| page::recall_bool("freehand.diffWrap", false))
    }
}

#[derive(Clone)]
struct DiffData {
    data: serde_json::Value,
    commit: Option<String>,
    key: String,
}

fn session_path(sid: &str, tail: &str) -> String {
    if tail.is_empty() {
        format!("/api/sessions/{sid}")
    } else {
        format!("/api/sessions/{sid}/{tail}")
    }
}

fn json_body(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn post(
    path: &str,
    body: &serde_json::Value,
) -> impl Future<Output = Result<JsValue, JsValue>> + 'static {
    let path = path.to_owned();
    let text = json_body(body);
    async move { request_json(&path, Some(&JsValue::from_str(&text))).await }
}

#[wasm_bindgen]
pub fn app_set_changes(data: JsValue) {
    set_changes(data);
}

fn set_changes(data: JsValue) {
    CHANGES.with(|changes| changes.borrow_mut().request += 1);
    let _ = page::set_view_field("changes", &data);
    if let Ok(window) = page::window()
        && let Ok(event) = Event::new("freehand-changes")
    {
        let _ = window.dispatch_event(&event);
    }
}

#[wasm_bindgen]
pub async fn app_refresh_changed() {
    page::guard(false, refresh_body()).await;
}

async fn refresh_body() -> Result<(), JsValue> {
    let Some(sid) = page::session() else {
        set_changes(JsValue::NULL);
        return Ok(());
    };
    let load = page::load_value();
    let request = CHANGES.with(|changes| {
        let mut changes = changes.borrow_mut();
        changes.request += 1;
        changes.request
    });
    let data = request_json(&session_path(&sid, "changes"), None)
        .await
        .unwrap_or(JsValue::NULL);
    if page::load_value() != load || CHANGES.with(|state| state.borrow().request) != request {
        return Ok(());
    }
    let files = page::field(&data, "files");
    let label = page::field(&data, "label");
    let snapshot = Object::new();
    let _ = Reflect::set(&snapshot, &JsValue::from_str("files"), &files);
    let _ = Reflect::set(&snapshot, &JsValue::from_str("label"), &label);
    set_changes(snapshot.into());
    if page::drawer() == "changes" && page::drawer_commit().is_none() {
        spawn_local(async {
            let _ = show_changes_body(None, None, true).await;
        });
    }
    Ok(())
}

#[wasm_bindgen]
pub fn app_refresh_changed_soon() {
    let callback = Closure::once_into_js(|| {
        spawn_local(app_refresh_changed());
    });
    CHANGES.with(|changes| {
        let mut changes = changes.borrow_mut();
        if let Some(timer) = changes.timer.take()
            && let Ok(window) = page::window()
        {
            window.clear_timeout_with_handle(timer);
        }
        if let Ok(window) = page::window()
            && let Ok(timer) = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.unchecked_ref(),
                700,
            )
        {
            changes.timer = Some(timer);
        }
    });
}

#[wasm_bindgen]
pub async fn app_show_changes(commit: Option<String>, to: Option<String>, background: bool) {
    page::guard(false, show_changes_body(commit, to, background)).await;
}

async fn show_changes_body(
    commit: Option<String>,
    to: Option<String>,
    background: bool,
) -> Result<(), JsValue> {
    let Some(sid) = page::session() else {
        page::toast("no session yet");
        return Ok(());
    };
    if background && (page::drawer() != "changes" || page::drawer_commit().is_some()) {
        return Ok(());
    }
    let load = page::load_value();
    let query = match (&commit, &to) {
        (Some(commit), Some(to)) => format!("?commit={}&to={}", encode(commit), encode(to)),
        (Some(commit), None) => format!("?commit={}", encode(commit)),
        _ => String::new(),
    };
    let key = format!(
        "{sid}:{}:{}",
        commit.as_deref().unwrap_or(""),
        to.as_deref().unwrap_or("")
    );
    let same =
        page::drawer() == "changes" && CHANGES.with(|changes| changes.borrow().diff_key == key);
    if !background && !same {
        page::set_drawer_commit(commit.as_deref());
        let loading = page::el("p", "lede", "Loading changes…")?;
        preview_wasm::open_drawer("changes", "Changes", &[], &[loading])?;
    }
    // A background diff refresh must not supersede a pending drawer selection.
    let drawer_request = if background {
        page::drawer_request()
    } else {
        page::next_drawer_request()
    };
    let diff_request = CHANGES.with(|changes| {
        let mut changes = changes.borrow_mut();
        changes.diff_request += 1;
        changes.diff_request
    });
    let current = || {
        page::load_value() == load
            && page::drawer_request() == drawer_request
            && CHANGES.with(|changes| changes.borrow().diff_request) == diff_request
            && page::drawer() == "changes"
    };
    let data = match request_json(&session_path(&sid, &format!("changes{query}")), None).await {
        Ok(data) => data,
        Err(error) => {
            if !current() {
                return Ok(());
            }
            if !background {
                let retry = page::el("button", "btn", "Try again")?;
                retry.set_attribute("type", "button")?;
                let retry_commit = commit.clone();
                let retry_to = to.clone();
                page::attach(
                    &retry,
                    "click",
                    Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                        let commit = retry_commit.clone();
                        let to = retry_to.clone();
                        spawn_local(async move {
                            let _ = show_changes_body(commit, to, false).await;
                        });
                    }),
                );
                let pane = page::by_id("drawer-body")?;
                pane.replace_children_with_node_0();
                page::append(&pane, &page::el("p", "lede", &page::message_of(&error))?);
                page::append(&pane, &retry);
            }
            return Ok(());
        }
    };
    if !current() {
        return Ok(());
    }
    let data = page::json_value(&data).unwrap_or(serde_json::Value::Null);
    CHANGES.with(|changes| {
        changes.borrow_mut().diff_data = Some(DiffData {
            data,
            commit: commit.clone(),
            key: key.clone(),
        });
    });
    draw_changes(same)
}

fn encode(value: &str) -> String {
    js_sys::encode_uri_component(value)
        .as_string()
        .unwrap_or_else(|| value.to_owned())
}

fn element_list(nodes: web_sys::NodeList) -> Vec<Element> {
    let mut found = Vec::new();
    for index in 0..nodes.length() {
        if let Some(element) = nodes
            .item(index)
            .and_then(|node| node.dyn_into::<Element>().ok())
        {
            found.push(element);
        }
    }
    found
}

fn direct_child(parent: &Element, selector: &str) -> Element {
    parent
        .query_selector(selector)
        .ok()
        .flatten()
        .unwrap_or_else(|| page::el("div", "", "").expect("a throwaway child"))
}

fn path_of(element: &Element) -> String {
    element.get_attribute("data-path").unwrap_or_default()
}

fn can_undo(commit: Option<&str>) -> bool {
    commit.is_none() && !page::at_work(&page::view_field("state"))
}

fn draw_changes(preserve: bool) -> Result<(), JsValue> {
    let (data, commit, key) = CHANGES.with(|changes| {
        let changes = changes.borrow();
        match changes.diff_data.clone() {
            Some(diff) => (diff.data, diff.commit, diff.key),
            None => (serde_json::Value::Null, None, String::new()),
        }
    });
    if data.is_null() {
        return Ok(());
    }
    let (split, wrap) = CHANGES.with(|changes| {
        let mut changes = changes.borrow_mut();
        (changes.split(), changes.wrap())
    });
    let pane = page::by_id("drawer-body")?;
    let scroll = if preserve {
        page::scroll_top(&pane)
    } else {
        0.0
    };
    let folded: HashSet<String> = if preserve {
        element_list(pane.query_selector_all(".d-file:not([open])")?)
            .iter()
            .map(path_of)
            .collect()
    } else {
        HashSet::new()
    };
    let horizontal: HashMap<String, f64> = element_list(pane.query_selector_all(".d-file")?)
        .iter()
        .map(|file| {
            let body = direct_child(file, ".d-body");
            (path_of(file), page::scroll_left(&body))
        })
        .collect();
    let top = pane.get_bounding_client_rect().top();
    let anchor = if preserve {
        element_list(pane.query_selector_all(".d-file")?)
            .into_iter()
            .find(|file| file.get_bounding_client_rect().bottom() > top)
            .map(|file| (path_of(&file), file.get_bounding_client_rect().top()))
    } else {
        None
    };
    let off = data
        .get("off")
        .and_then(|off| off.as_str())
        .filter(|off| !off.is_empty())
        .map(str::to_owned);
    let files = data
        .get("files")
        .and_then(|files| files.as_array())
        .cloned()
        .unwrap_or_default();
    let mut body: Vec<Element> = Vec::new();
    if let Some(off) = off {
        body.push(preview_wasm::panel_empty(
            "pencil",
            "Changes are not tracked here",
            &off,
        )?);
    } else if files.is_empty() {
        let detail = if commit.is_some() {
            "No file has changed in that turn.".to_owned()
        } else {
            format!(
                "No file has changed {}. What the model edits shows up here, to review before you keep it.",
                words::since(data.get("label").and_then(|label| label.as_str()))
            )
        };
        body.push(preview_wasm::panel_empty(
            "pencil",
            if commit.is_some() {
                "Nothing changed"
            } else {
                "No changes yet"
            },
            &detail,
        )?);
    } else {
        let added: i64 = files
            .iter()
            .map(|file| {
                file.get("added")
                    .and_then(|added| added.as_i64())
                    .unwrap_or(0)
            })
            .sum();
        let deleted: i64 = files
            .iter()
            .map(|file| {
                file.get("deleted")
                    .and_then(|deleted| deleted.as_i64())
                    .unwrap_or(0)
            })
            .sum();
        let lede = page::el(
            "p",
            "lede",
            &format!("{} · ", words::plural(files.len() as i64, "file")),
        )?;
        page::append(&lede, &page::el("span", "plus", &format!("+{added}"))?);
        page::append_node(&lede, &page::text_node(" ")?);
        page::append(&lede, &page::el("span", "minus", &format!("−{deleted}"))?);
        page::append_node(
            &lede,
            &page::text_node(&if commit.is_some() {
                " in that turn".to_owned()
            } else {
                format!(
                    " {}",
                    words::since(data.get("label").and_then(|label| label.as_str()))
                )
            })?,
        );
        let list = page::el("div", "d-list", "")?;
        let diff = page::el("div", if wrap { "diff wrap" } else { "diff" }, "")?;
        diff.set_inner_html(&markdown_wasm::diff_html(
            data.get("patch")
                .and_then(|patch| patch.as_str())
                .unwrap_or(""),
            split,
        ));
        let file_nodes = element_list(diff.query_selector_all(".d-file")?);
        let workbench = page::optional_global("freehandWorkbench");
        for node in &file_nodes {
            let path = path_of(node);
            if folded.contains(&path) {
                let _ = node.remove_attribute("open");
            } else {
                let _ = node.set_attribute("open", "");
            }
            let body_node = direct_child(node, ".d-body");
            page::set_scroll_left(&body_node, horizontal.get(&path).copied().unwrap_or(0.0));
            let tools = page::el("div", "d-tools", "")?;
            if workbench.is_truthy() {
                let comment = page::el("button", "quiet review-feedback", "Comment / feedback")?;
                comment.set_attribute("type", "button")?;
                let feedback_workbench = workbench.clone();
                let feedback_path = path.clone();
                page::attach(
                    &comment,
                    "click",
                    Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                        let _ = page::call_global(
                            &feedback_workbench,
                            "feedback",
                            &[JsValue::from_str(&feedback_path)],
                        );
                    }),
                );
                page::append(&tools, &comment);
            }
            if can_undo(commit.as_deref()) {
                let back = page::el("button", "quiet danger", "Revert this file…")?;
                back.set_attribute("type", "button")?;
                let back_path = path.clone();
                page::attach(
                    &back,
                    "click",
                    Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                        let path = back_path.clone();
                        spawn_local(async move {
                            page::guard(false, revert_files(vec![path])).await;
                        });
                    }),
                );
                page::append(&tools, &back);
            }
            page::append(node, &tools);
            let click_workbench = workbench.clone();
            let click_path = path.clone();
            page::attach(
                &body_node,
                "click",
                Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                    if !click_workbench.is_truthy() {
                        return;
                    }
                    let Some(target) = event
                        .target()
                        .and_then(|target| target.dyn_into::<Element>().ok())
                    else {
                        return;
                    };
                    let Ok(Some(number)) = target.closest(".d-num") else {
                        return;
                    };
                    let text = number
                        .parent_element()
                        .and_then(|parent| parent.query_selector(".d-text").ok().flatten())
                        .and_then(|text| text.text_content())
                        .unwrap_or_default();
                    let line = number.get_attribute("data-line").unwrap_or_default();
                    let _ = page::call_global(
                        &click_workbench,
                        "feedback",
                        &[
                            JsValue::from_str(&click_path),
                            JsValue::from_str(&line),
                            JsValue::from_str(&text),
                        ],
                    );
                }),
            );
        }
        for file in &files {
            let path = file
                .get("path")
                .and_then(|path| path.as_str())
                .unwrap_or("")
                .to_owned();
            let status = file
                .get("status")
                .and_then(|status| status.as_str())
                .unwrap_or("");
            let binary = file
                .get("binary")
                .and_then(|binary| binary.as_bool())
                .unwrap_or(false);
            let row = page::el("button", "", "")?;
            row.set_attribute("type", "button")?;
            row.set_attribute("data-path", &path)?;
            let name = words::status_name(status);
            page::append(
                &row,
                &page::el(
                    "span",
                    &format!("st {status}"),
                    if name.is_empty() { status } else { name },
                )?,
            );
            page::append(&row, &page::el("span", "path", &format!("\u{200e}{path}"))?);
            page::append(
                &row,
                &page::el(
                    "span",
                    "plus",
                    &if binary {
                        String::new()
                    } else {
                        format!(
                            "+{}",
                            file.get("added").and_then(|n| n.as_i64()).unwrap_or(0)
                        )
                    },
                )?,
            );
            page::append(
                &row,
                &page::el(
                    "span",
                    "minus",
                    &if binary {
                        "bin".to_owned()
                    } else {
                        format!(
                            "−{}",
                            file.get("deleted").and_then(|n| n.as_i64()).unwrap_or(0)
                        )
                    },
                )?,
            );
            let diff_node = diff.clone();
            let row_path = path.clone();
            page::attach(
                &row,
                "click",
                Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                    if let Ok(files) = diff_node.query_selector_all(".d-file")
                        && let Some(target) = element_list(files)
                            .into_iter()
                            .find(|node| path_of(node) == row_path)
                    {
                        let _ = target.set_attribute("open", "");
                        page::scroll_into_view(&target, "start", "nearest");
                    }
                }),
            );
            page::append(&list, &row);
        }
        let summary = page::el("div", "d-summary", "")?;
        page::append(&summary, &lede);
        if can_undo(commit.as_deref()) {
            let button = page::el("button", "btn undo-these", "Undo these")?;
            button.set_attribute("type", "button")?;
            button.set_attribute(
                "title",
                &format!(
                    "Put every file back as it was {}",
                    words::since(data.get("label").and_then(|label| label.as_str()))
                ),
            )?;
            page::attach(
                &button,
                "click",
                Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                    spawn_local(async {
                        page::guard(false, undo_body()).await;
                    });
                }),
            );
            page::append(&summary, &button);
        }
        if files.len() > 1 {
            body.push(summary);
            body.push(list);
        } else {
            body.push(summary);
        }
        body.push(diff);
        if data
            .get("cut")
            .and_then(|cut| cut.as_bool())
            .unwrap_or(false)
        {
            body.push(page::el(
                "p",
                "lede",
                "The diff is long; only its beginning is shown.",
            )?);
        }
    }
    let mut tools: Vec<Element> = Vec::new();
    for (index, (kind, label, glyph)) in [
        ("split", "Side by side", "columns"),
        ("wrap", "Wrap long lines", "wrap"),
    ]
    .into_iter()
    .enumerate()
    {
        if files.is_empty() {
            continue;
        }
        let button = page::el("button", "icon toggle", "")?;
        button.set_attribute("type", "button")?;
        page::append(&button, &app_icon(glyph)?);
        button.set_attribute("title", label)?;
        let pressed = if kind == "split" { split } else { wrap };
        button.set_attribute("aria-pressed", if pressed { "true" } else { "false" })?;
        button.set_attribute(
            "aria-label",
            if kind == "split" {
                "Side-by-side diff"
            } else {
                "Wrap diff lines"
            },
        )?;
        let kind = kind.to_owned();
        page::attach(
            &button,
            "click",
            Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                let pressed = CHANGES.with(|changes| {
                    let mut changes = changes.borrow_mut();
                    if kind == "split" {
                        let next = !changes.split();
                        changes.split = Some(next);
                        next
                    } else {
                        let next = !changes.wrap();
                        changes.wrap = Some(next);
                        next
                    }
                });
                page::keep_bool(
                    if kind == "split" {
                        "freehand.diffSplit"
                    } else {
                        "freehand.diffWrap"
                    },
                    pressed,
                );
                if let Err(error) = draw_changes(true) {
                    page::report_error(&error, true);
                }
                if let Ok(tools) = page::by_id("drawer-tools")
                    && let Ok(buttons) = tools.query_selector_all("button")
                    && let Some(button) = buttons
                        .item(index as u32)
                        .and_then(|button| button.dyn_into::<Element>().ok())
                {
                    page::focus_prevent_scroll(&button);
                }
            }),
        );
        tools.push(button);
    }
    let label = data.get("label").and_then(|label| label.as_str());
    let title = if commit.is_some() {
        "What that turn changed".to_owned()
    } else {
        words::cap(&format!("changes {}", words::since(label)))
    };
    preview_wasm::open_drawer("changes", &title, &tools, &body)?;
    page::set_drawer_commit(commit.as_deref());
    CHANGES.with(|changes| changes.borrow_mut().diff_key = key);
    page::set_scroll_top(&pane, scroll);
    for node in element_list(pane.query_selector_all(".d-file")?) {
        let path = path_of(&node);
        let body_node = direct_child(&node, ".d-body");
        page::set_scroll_left(&body_node, horizontal.get(&path).copied().unwrap_or(0.0));
    }
    if let Some((anchor_path, anchor_y)) = anchor
        && let Some(target) = element_list(pane.query_selector_all(".d-file")?)
            .into_iter()
            .find(|node| path_of(node) == anchor_path)
    {
        page::set_scroll_top(
            &pane,
            page::scroll_top(&pane) + target.get_bounding_client_rect().top() - anchor_y,
        );
    }
    let mark_pane = pane.clone();
    let mark = move || {
        if page::drawer() != "changes" {
            return;
        }
        let edge = mark_pane.get_bounding_client_rect().top() + 8.0;
        let files = element_list(
            mark_pane
                .query_selector_all(".d-file")
                .unwrap_or_else(|_| panic!("the diff is in the drawer")),
        );
        let current = files
            .iter()
            .find(|node| node.get_bounding_client_rect().bottom() > edge)
            .or_else(|| files.last())
            .map(path_of)
            .unwrap_or_default();
        if let Ok(buttons) = mark_pane.query_selector_all(".d-list button") {
            for button in element_list(buttons) {
                if path_of(&button) == current {
                    let _ = button.set_attribute("aria-current", "true");
                } else {
                    let _ = button.remove_attribute("aria-current");
                }
            }
        }
    };
    mark();
    if let Ok(listener) = page::Listener::new(
        &pane,
        "scroll",
        false,
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| mark()),
    ) {
        CHANGES.with(|changes| changes.borrow_mut().scroll = Some(listener));
    }
    Ok(())
}

async fn confirm(
    title: &str,
    text: &str,
    action: &str,
    danger: bool,
    extra: Option<&Element>,
) -> Result<bool, JsValue> {
    let options = Object::new();
    if danger {
        let _ = Reflect::set(&options, &JsValue::from_str("danger"), &JsValue::TRUE);
    }
    if let Some(extra) = extra {
        let _ = Reflect::set(&options, &JsValue::from_str("extra"), extra);
    }
    let promise = app_confirm_dialog(title, text, action, options.into())?;
    let value = JsFuture::from(promise).await?;
    Ok(value.as_bool().unwrap_or(false))
}

#[wasm_bindgen]
pub async fn app_undo() {
    page::guard(false, undo_body()).await;
}

async fn undo_body() -> Result<(), JsValue> {
    let Some(sid) = page::session() else {
        page::toast("no session yet");
        return Ok(());
    };
    let state = page::view_field("state");
    if state.is_null() || state.is_undefined() {
        page::toast("no session yet");
        return Ok(());
    }
    if page::at_work(&state) {
        page::toast("this waits until the model is done");
        return Ok(());
    }
    let data = request_json(&session_path(&sid, "changes"), None).await?;
    let off = page::string_field(&data, "off").unwrap_or_default();
    if !off.is_empty() {
        page::notice(&off);
        return Ok(());
    }
    let files = page::field(&data, "files");
    let Some(files) = files.dyn_ref::<Array>() else {
        return Ok(());
    };
    if files.length() == 0 {
        page::toast("no file has changed since your last message");
        return Ok(());
    }
    let mut lines = Vec::new();
    for index in 0..files.length() {
        let file = files.get(index);
        let status = page::string_field(&file, "status").unwrap_or_default();
        let verb = match status.as_str() {
            "A" => "remove ",
            "M" | "D" => "restore",
            _ => "",
        };
        let path = page::string_field(&file, "path").unwrap_or_default();
        lines.push(format!("{verb}  {path}"));
    }
    let listing = page::el("div", "files-list", &lines.join("\n"))?;
    page::set_style(&listing, "white-space", "pre");
    let label = page::string_field(&data, "label").unwrap_or_default();
    let about = format!(
        "The files go back to how they were before “{label}”. The model is told with your next message."
    );
    if !confirm(
        "Undo these changes?",
        &about,
        "Yes, restore these files",
        false,
        Some(&listing),
    )
    .await?
    {
        return Ok(());
    }
    let done = post(&session_path(&sid, "undo"), &serde_json::json!({})).await?;
    let state = page::field(&done, "state");
    if !state.is_undefined() {
        page::set_state(&state);
    }
    let restored = page::field(&done, "files").dyn_into::<Array>().ok();
    let count = restored.as_ref().map_or(0, |files| files.length());
    page::toast(&format!("{} restored", words::plural(count as i64, "file")));
    refresh_body().await?;
    Ok(())
}

async fn revert_files(paths: Vec<String>) -> Result<(), JsValue> {
    let Some(sid) = page::session() else {
        return Ok(());
    };
    let label = CHANGES.with(|changes| {
        changes.borrow().diff_data.as_ref().and_then(|diff| {
            diff.data
                .get("label")
                .and_then(|label| label.as_str())
                .map(str::to_owned)
        })
    });
    let what = if paths.len() == 1 {
        paths[0].clone()
    } else {
        words::plural(paths.len() as i64, "file")
    };
    let about = format!(
        "Back as {} {} {}. The other files keep their changes; the model is told with your next message.",
        if paths.len() == 1 {
            "it was"
        } else {
            "they were"
        },
        words::since(label.as_deref()),
        ""
    );
    if !confirm(
        &format!("Revert {what}?"),
        about.trim_end(),
        "Revert",
        true,
        None,
    )
    .await?
    {
        return Ok(());
    }
    let done = post(
        &session_path(&sid, "revert-files"),
        &serde_json::json!({"paths": paths}),
    )
    .await?;
    let count = page::field(&done, "files")
        .dyn_into::<Array>()
        .map(|files| files.length())
        .unwrap_or(0);
    page::toast(&if count > 0 {
        format!("Reverted {}", words::plural(count as i64, "file"))
    } else {
        "Nothing to revert".to_owned()
    });
    spawn_local(async {
        let _ = show_changes_body(None, None, true).await;
    });
    Ok(())
}

#[wasm_bindgen]
pub async fn app_rewind(n: f64, text: String) {
    page::guard(true, rewind_body(n.round() as i64, text)).await;
}

async fn rewind_body(n: i64, text: String) -> Result<(), JsValue> {
    let state = page::view_field("state");
    if state.is_null() || state.is_undefined() {
        return Ok(());
    }
    let Some(id) = page::session() else {
        return Ok(());
    };
    let load = page::load_value();
    let current = || page::load_value() == load && page::session().as_deref() == Some(id.as_str());
    let latest = request_json(&session_path(&id, ""), None).await?;
    if !current() {
        return Ok(());
    }
    let latest_state = page::field(&latest, "state");
    page::set_state(&latest_state);
    if page::at_work(&latest_state) {
        let stopping = page::field(&latest_state, "stopping").is_truthy();
        page::toast(if stopping {
            "still stopping — try again in a moment"
        } else {
            "this waits until the model is done"
        });
        return Ok(());
    }
    page::notice("");
    let what = confirm_rewind(&id, n).await?;
    let Some(what) = what else {
        return Ok(());
    };
    if !current() {
        return Ok(());
    }
    let done = post(
        &session_path(&id, "rewind"),
        &serde_json::json!({"n": n, "what": what}),
    )
    .await?;
    if !current() {
        return Ok(());
    }
    if page::field(&done, "conversation").is_truthy() {
        page::draw_history(&page::field(&done, "history"));
    }
    page::set_state(&page::field(&done, "state"));
    if let Some(restored) = page::string_field(&done, "text") {
        page::composer_restore(&restored);
    }
    let pictures = page::field(&done, "pictures");
    if pictures
        .dyn_ref::<Array>()
        .is_some_and(|pictures| pictures.length() > 0)
    {
        page::attach_stored(&pictures);
    }
    if !current() {
        return Ok(());
    }
    page::keep_draft();
    let files = page::field(&done, "files")
        .dyn_into::<Array>()
        .map(|files| files.length())
        .unwrap_or(0);
    let said = if page::field(&done, "conversation").is_truthy() {
        "rewound".to_owned()
    } else {
        format!("{} restored", words::plural(files as i64, "file"))
    };
    page::toast(&said);
    spawn_local(async {
        page::guard(false, refresh_body()).await;
    });
    page::load_overview();
    let _ = text;
    Ok(())
}

async fn confirm_rewind(id: &str, n: i64) -> Result<Option<String>, JsValue> {
    let promise = app_confirm_rewind(id.to_owned(), n)?;
    let value = JsFuture::from(promise).await?;
    Ok(value.as_string())
}

#[wasm_bindgen]
pub async fn app_try_again(n: f64, text: String) {
    page::guard(false, try_again_body(n.round() as i64, text)).await;
}

async fn try_again_body(n: i64, text: String) -> Result<(), JsValue> {
    let state = page::view_field("state");
    if page::at_work(&state) {
        page::toast("this waits until the model is done");
        return Ok(());
    }
    let Some(id) = page::session() else {
        return Ok(());
    };
    let load = page::load_value();
    let current = || page::session().as_deref() == Some(id.as_str()) && page::load_value() == load;
    let done = post(
        &session_path(&id, "rewind"),
        &serde_json::json!({"n": n, "what": "conversation"}),
    )
    .await?;
    if !current() {
        return Ok(());
    }
    page::draw_history(&page::field(&done, "history"));
    page::set_state(&page::field(&done, "state"));
    let pictures = page::field(&done, "pictures");
    let names = pictures
        .dyn_ref::<Array>()
        .map(|pictures| {
            pictures
                .iter()
                .filter_map(|name| name.as_string())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let sent = if names.is_empty() {
        JsValue::NULL
    } else {
        let urls = Array::new();
        for name in &names {
            urls.push(&JsValue::from_str(&format!(
                "/api/sessions/{id}/images/{name}"
            )));
        }
        urls.into()
    };
    let _ = page::set_view_field("sentPics", &sent);
    let sent_state = page::view_field("state");
    let result = post(
        &session_path(&id, "message"),
        &serde_json::json!({"text": text, "pictures": names}),
    )
    .await;
    if let Err(error) = result {
        if !current() {
            return Ok(());
        }
        let _ = page::set_view_field("sentPics", &JsValue::NULL);
        page::composer_restore(&text);
        page::attach_stored(&pictures);
        return Err(error);
    }
    if !current() {
        return Ok(());
    }
    let _ = page::set_view_field("turnStart", &JsValue::from_f64(js_sys::Date::now()));
    if page::same(&page::view_field("state"), &sent_state) {
        let next = Object::new();
        if let Some(state) = sent_state.dyn_ref::<Object>() {
            let _ = Object::assign(&next, state);
        }
        let _ = Reflect::set(&next, &JsValue::from_str("busy"), &JsValue::TRUE);
        let _ = Reflect::set(&next, &JsValue::from_str("stopping"), &JsValue::FALSE);
        page::set_state(&next.into());
    }
    page::focus_input();
    Ok(())
}

#[wasm_bindgen]
pub async fn app_branch(n: f64) {
    page::guard(false, branch_body(n.round() as i64)).await;
}

async fn branch_body(n: i64) -> Result<(), JsValue> {
    let busy = page::field(&page::view_field("state"), "busy").is_truthy();
    if crate::session_flow::fork_step(busy) == "wait" {
        page::toast("this waits until the model is done");
        return Ok(());
    }
    let Some(sid) = page::session() else {
        return Ok(());
    };
    let done = post(&session_path(&sid, "branch"), &serde_json::json!({"n": n})).await?;
    let id = page::string_field(&done, "id").unwrap_or_default();
    if let Some(promise) = page::open_session(&id) {
        let _ = JsFuture::from(promise).await;
    }
    page::load_overview();
    page::toast("branched into a new chat");
    Ok(())
}

#[wasm_bindgen]
pub fn app_pick_rewind() {
    let Ok(log) = page::by_id("log") else {
        return;
    };
    let Ok(buttons) = log.query_selector_all(".you .back") else {
        return;
    };
    let mut last = None;
    for index in 0..buttons.length() {
        if let Some(button) = buttons.item(index) {
            last = Some(button);
        }
    }
    match last.and_then(|button| button.dyn_into::<HtmlElement>().ok()) {
        Some(button) => button.click(),
        None => page::toast("nothing to go back to yet"),
    }
}

#[wasm_bindgen]
pub async fn app_show_context() {
    page::guard(false, show_context_body()).await;
}

async fn show_context_body() -> Result<(), JsValue> {
    let Some(sid) = page::session() else {
        page::toast("no session yet");
        return Ok(());
    };
    let load = page::load_value();
    let request = page::next_drawer_request();
    let data = request_json(&session_path(&sid, "context"), None).await?;
    if page::load_value() != load || page::drawer_request() != request {
        return Ok(());
    }
    let data = page::json_value(&data).unwrap_or(serde_json::Value::Null);
    let items = data
        .get("items")
        .and_then(|items| items.as_array())
        .cloned()
        .unwrap_or_default();
    let item_tokens = |item: &serde_json::Value| {
        item.get("tokens")
            .and_then(|tokens| tokens.as_i64())
            .unwrap_or(0)
    };
    let used = data
        .get("tokens")
        .and_then(|tokens| tokens.as_i64())
        .filter(|tokens| *tokens != 0)
        .unwrap_or_else(|| items.iter().map(item_tokens).sum());
    let window = data.get("window").and_then(|window| window.as_i64());
    let lede = page::el("p", "lede", &words::context_lede(items.len(), used, window))?;
    let strip = page::el("div", "strip", "")?;
    let legend = page::el("div", "legend", "")?;
    let mut sums: BTreeMap<String, i64> = BTreeMap::new();
    for item in &items {
        let kind = item
            .get("kind")
            .and_then(|kind| kind.as_str())
            .unwrap_or("")
            .to_owned();
        let tokens = item_tokens(item);
        *sums.entry(kind.clone()).or_default() += tokens;
        let Some((_, color)) = words::context_kind(&kind) else {
            continue;
        };
        if items.len() > 160
            && let Some(last) = strip.last_element_child()
            && last.get_attribute("data-kind").as_deref() == Some(kind.as_str())
        {
            let grow = page::style_value(&last, "flex-grow")
                .parse::<f64>()
                .unwrap_or(1.0);
            page::set_style(&last, "flex-grow", &(grow + tokens as f64).to_string());
            continue;
        }
        let block = page::el("i", "", "")?;
        block.set_attribute("data-kind", &kind)?;
        page::set_style(&block, "background", color);
        page::set_style(&block, "flex-grow", &tokens.max(1).to_string());
        let label = words::context_kind(&kind)
            .map(|(label, _)| label)
            .unwrap_or("");
        block.set_attribute("title", &format!("{label} · {}", words::tokens(tokens)))?;
        page::append(&strip, &block);
    }
    for kind in ["user", "assistant", "reasoning", "call", "result", "note"] {
        let Some((label, color)) = words::context_kind(kind) else {
            continue;
        };
        let Some(tokens) = sums.get(kind).copied().filter(|tokens| *tokens > 0) else {
            continue;
        };
        let entry = page::el("span", "", "")?;
        let dot = page::el("i", "", "")?;
        page::set_style(&dot, "background", color);
        page::append(&entry, &dot);
        page::append_node(
            &entry,
            &page::text_node(&format!("{label} {}", words::tokens(tokens)))?,
        );
        page::append(&legend, &entry);
    }
    let table = page::el("table", "items", "")?;
    for item in &items {
        let kind = item
            .get("kind")
            .and_then(|kind| kind.as_str())
            .unwrap_or("");
        let (label, color) = words::context_kind(kind).unwrap_or(("", ""));
        let row = page::el("tr", "", "")?;
        let kind_cell = page::el("td", "kind", label)?;
        page::set_style(&kind_cell, "color", color);
        page::append(&row, &kind_cell);
        page::append(
            &row,
            &page::el("td", "size", &words::tokens(item_tokens(item)))?,
        );
        let images = item
            .get("images")
            .and_then(|images| images.as_i64())
            .unwrap_or(0);
        let preview = item
            .get("preview")
            .and_then(|preview| preview.as_str())
            .unwrap_or("");
        let suffix = if images > 0 {
            format!("  [{}]", words::plural(images, "image"))
        } else {
            String::new()
        };
        page::append(
            &row,
            &page::el("td", "prev", &format!("{preview}{suffix}"))?,
        );
        page::append(&table, &row);
    }
    let path = page::el("button", "btn", "Copy the file's path")?;
    path.set_attribute("type", "button")?;
    let context_path = data
        .get("path")
        .and_then(|path| path.as_str())
        .unwrap_or("")
        .to_owned();
    page::attach(
        &path,
        "click",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            page::copy(&context_path, "path copied");
        }),
    );
    preview_wasm::open_drawer(
        "context",
        "The model's context",
        &[path],
        &[lede, strip, legend, table],
    )
}

// ---- the rewind dialog --------------------------------------------------------------------------------------------

type Repeat = Rc<Closure<dyn FnMut()>>;

struct RewindDialog {
    box_: HtmlDialogElement,
    form: HtmlFormElement,
    files: HtmlInputElement,
    listing: Element,
    status: Element,
    confirm: HtmlButtonElement,
    desired: Cell<bool>,
    loading: Cell<bool>,
    id: String,
    n: i64,
    done: Function,
    listeners: RefCell<Vec<page::Listener>>,
    repeat: RefCell<Option<Repeat>>,
}

impl RewindDialog {
    fn active(&self) -> bool {
        self.box_.open()
            && self.form.is_connected()
            && page::session().as_deref() == Some(self.id.as_str())
    }

    fn cleanup(&self) {
        self.listeners.borrow_mut().clear();
        self.repeat.borrow_mut().take();
    }
}

fn composing(event: &KeyboardEvent) -> bool {
    event.is_composing() || event.key_code() == 229
}

#[wasm_bindgen]
pub fn app_confirm_rewind(id: String, n: i64) -> Result<Promise, JsValue> {
    let slot: Rc<RefCell<Option<Rc<RewindDialog>>>> = Rc::new(RefCell::new(None));
    let slot_for_build = Rc::clone(&slot);
    let builder = Closure::<dyn FnMut(JsValue, JsValue)>::new(
        move |box_value: JsValue, done_value: JsValue| {
            let Ok(done) = done_value.dyn_into::<Function>() else {
                return;
            };
            if let Err(error) = build_rewind(&box_value, done.clone(), &id, n, &slot_for_build) {
                web_sys::console::error_1(&error);
                let _ = done.call1(&JsValue::NULL, &JsValue::NULL);
            }
        },
    );
    let function: Function = builder.as_ref().unchecked_ref::<Function>().clone();
    let promise = app_open_dialog(&function, "rewind-dialog")?;
    drop(builder);
    let dialog = slot.borrow_mut().take();
    if let Some(dialog) = dialog {
        let settle = promise.clone();
        spawn_local(async move {
            let _ = JsFuture::from(settle).await;
            dialog.cleanup();
        });
    }
    Ok(promise)
}

fn build_rewind(
    box_value: &JsValue,
    done: Function,
    id: &str,
    n: i64,
    slot: &Rc<RefCell<Option<Rc<RewindDialog>>>>,
) -> Result<(), JsValue> {
    let box_ = box_value
        .clone()
        .dyn_into::<HtmlDialogElement>()
        .map_err(|_| JsValue::from_str("the rewind dialog is not a dialog"))?;
    let form = page::el("form", "", "")?
        .dyn_into::<HtmlFormElement>()
        .map_err(|_| JsValue::from_str("the rewind form is not a form"))?;
    let header = page::el("div", "rewind-header", "")?;
    let title = page::el("h2", "", "Confirm Undo")?;
    title.set_attribute("id", "rewind-title")?;
    box_.set_attribute("aria-labelledby", "rewind-title")?;
    let close = page::el("button", "icon rewind-close", "")?;
    close.set_attribute("type", "button")?;
    close.set_attribute("aria-label", "Close")?;
    page::append(&close, &app_icon("close")?);
    page::append(&header, &title);
    page::append(&header, &close);
    let about = page::el(
        "p",
        "",
        "The conversation will go back to before this message.",
    )?;
    let label = page::el("label", "rewind-option", "")?;
    let files = page::el("input", "", "")?
        .dyn_into::<HtmlInputElement>()
        .map_err(|_| JsValue::from_str("the rewind checkbox is not an input"))?;
    files.set_type("checkbox");
    files.set_name("revert-files");
    files.set_checked(true);
    page::append(&label, &files);
    page::append(&label, &page::el("span", "", "Revert file changes")?);
    let listing = page::el("div", "rewind-files", "")?;
    let status = page::el("p", "rewind-status", "Loading changes…")?;
    status.set_attribute("role", "status")?;
    let actions = page::el("div", "row", "")?;
    let cancel = page::el("button", "btn", "Cancel")?;
    cancel.set_attribute("type", "button")?;
    let confirm = page::el("button", "btn rewind-confirm", "Confirm")?
        .dyn_into::<HtmlButtonElement>()
        .map_err(|_| JsValue::from_str("the rewind confirm is not a button"))?;
    confirm.set_type("submit");
    confirm.set_disabled(true);
    let enter = page::el("kbd", "", "↵")?;
    enter.set_attribute("aria-hidden", "true")?;
    page::append(&confirm, &enter);
    page::append(&actions, &cancel);
    page::append(&actions, &confirm);
    page::append(&form, &header);
    page::append(&form, &about);
    page::append(&form, &label);
    page::append(&form, &listing);
    page::append(&form, &status);
    page::append(&form, &actions);
    page::append(&box_, &form);
    let dialog = Rc::new(RewindDialog {
        box_: box_.clone(),
        form,
        files,
        listing,
        status,
        confirm,
        desired: Cell::new(true),
        loading: Cell::new(true),
        id: id.to_owned(),
        n,
        done,
        listeners: RefCell::new(Vec::new()),
        repeat: RefCell::new(None),
    });
    install_rewind(&dialog)?;
    let weak = Rc::downgrade(&dialog);
    let again: Rc<Closure<dyn FnMut()>> = Rc::new(Closure::new(move || {
        if let Some(dialog) = weak.upgrade() {
            spawn_local(load_rewind(dialog));
        }
    }));
    *dialog.repeat.borrow_mut() = Some(Rc::clone(&again));
    *slot.borrow_mut() = Some(Rc::clone(&dialog));
    spawn_local(load_rewind(Rc::clone(&dialog)));
    Ok(())
}

fn install_rewind(dialog: &Rc<RewindDialog>) -> Result<(), JsValue> {
    let close_done = dialog.done.clone();
    let close = page::by_id("dialog")?
        .query_selector(".rewind-close")?
        .ok_or_else(|| JsValue::from_str("the rewind close is missing"))?;
    dialog.listeners.borrow_mut().push(page::Listener::new(
        &close,
        "click",
        false,
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let _ = close_done.call1(&JsValue::NULL, &JsValue::NULL);
        }),
    )?);
    let submit = Rc::downgrade(dialog);
    dialog.listeners.borrow_mut().push(page::Listener::new(
        &dialog.form,
        "submit",
        false,
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            event.prevent_default();
            let Some(dialog) = submit.upgrade() else {
                return;
            };
            if dialog.confirm.disabled() || !dialog.active() {
                return;
            }
            let what = if dialog.files.checked() && !dialog.files.disabled() {
                "both"
            } else {
                "conversation"
            };
            let _ = dialog.done.call1(&JsValue::NULL, &JsValue::from_str(what));
        }),
    )?);
    let change = Rc::downgrade(dialog);
    dialog.listeners.borrow_mut().push(page::Listener::new(
        &dialog.files,
        "change",
        false,
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let Some(dialog) = change.upgrade() else {
                return;
            };
            dialog.desired.set(dialog.files.checked());
            let _ = dialog
                .listing
                .class_list()
                .toggle_with_force("not-restoring", !dialog.files.checked());
            dialog
                .confirm
                .set_disabled(dialog.loading.get() && dialog.desired.get());
        }),
    )?);
    let keys = Rc::downgrade(dialog);
    dialog.listeners.borrow_mut().push(page::Listener::new(
        &dialog.box_,
        "keydown",
        false,
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Ok(event) = event.dyn_into::<KeyboardEvent>() else {
                return;
            };
            let Some(dialog) = keys.upgrade() else {
                return;
            };
            let on_box = event
                .target()
                .and_then(|target| target.dyn_ref::<Node>().cloned())
                .is_some_and(|target| {
                    target.is_same_node(Some(dialog.box_.unchecked_ref::<Node>()))
                });
            if event.key() == "Enter" && on_box && !composing(&event) {
                event.prevent_default();
                if !dialog.confirm.disabled() {
                    let _ = dialog.form.request_submit();
                }
            }
        }),
    )?);
    Ok(())
}

async fn load_rewind(dialog: Rc<RewindDialog>) {
    let result = load_rewind_result(Rc::clone(&dialog)).await;
    if let Err(error) = result
        && dialog.active()
    {
        load_rewind_failed(&dialog, &error);
        dialog.loading.set(false);
        dialog.confirm.set_disabled(false);
    }
}

async fn load_rewind_result(dialog: Rc<RewindDialog>) -> Result<(), JsValue> {
    dialog.loading.set(true);
    dialog.status.set_text_content(Some("Loading changes…"));
    page::set_hidden(&dialog.status, false);
    dialog.confirm.set_disabled(dialog.desired.get());
    let data = rewind_preview(&dialog.id, dialog.n).await?;
    if !dialog.active() {
        dialog.loading.set(false);
        return Ok(());
    }
    let data = page::json_value(&data).unwrap_or(serde_json::Value::Null);
    let Some(files) = data
        .get("files")
        .and_then(|files| files.as_array())
        .cloned()
    else {
        return Err(page::tagged_error(
            "The service returned an invalid file preview.",
            "invalid_preview",
        ));
    };
    dialog.listing.replace_children_with_node_0();
    for file in &files {
        let path = file
            .get("path")
            .and_then(|path| path.as_str())
            .unwrap_or("");
        let row = page::el("div", "rewind-file", "")?;
        let mark = page::el("span", "rewind-file-icon", "")?;
        mark.set_inner_html(&markdown::file_icon(path));
        mark.set_attribute("aria-hidden", "true")?;
        let name = page::el("span", "file-name", path)?;
        name.set_attribute("title", path)?;
        page::append(&row, &mark);
        page::append(&row, &name);
        let status = file
            .get("status")
            .and_then(|status| status.as_str())
            .unwrap_or("");
        if status == "A" {
            page::append(&row, &page::el("span", "removed", "Delete")?);
        } else if status == "D" {
            page::append(&row, &page::el("span", "added", "Restore")?);
        } else if file
            .get("binary")
            .and_then(|binary| binary.as_bool())
            .unwrap_or(false)
        {
            page::append(&row, &page::el("span", "", "Restore")?);
        } else {
            page::append(
                &row,
                &page::el(
                    "span",
                    "added",
                    &format!(
                        "+{}",
                        file.get("added").and_then(|n| n.as_i64()).unwrap_or(0)
                    ),
                )?,
            );
            page::append(
                &row,
                &page::el(
                    "span",
                    "removed",
                    &format!(
                        "−{}",
                        file.get("deleted").and_then(|n| n.as_i64()).unwrap_or(0)
                    ),
                )?,
            );
        }
        page::append(&dialog.listing, &row);
    }
    let off = data
        .get("off")
        .and_then(|off| off.as_str())
        .filter(|off| !off.is_empty());
    let disabled = off.is_some() || files.is_empty();
    dialog.files.set_disabled(disabled);
    dialog.files.set_checked(dialog.desired.get() && !disabled);
    let _ = dialog
        .listing
        .class_list()
        .toggle_with_force("not-restoring", !dialog.files.checked());
    let partial = data
        .get("partial")
        .and_then(|partial| partial.as_bool())
        .unwrap_or(false);
    let legacy = data
        .get("legacy")
        .and_then(|legacy| legacy.as_bool())
        .unwrap_or(false);
    let text = words::rewind_status(off, partial, files.len(), legacy);
    dialog.status.set_text_content(Some(&text));
    page::set_hidden(&dialog.status, text.is_empty());
    dialog.loading.set(false);
    if dialog.active() {
        dialog.confirm.set_disabled(false);
    }
    Ok(())
}

fn load_rewind_failed(dialog: &Rc<RewindDialog>, error: &JsValue) {
    dialog.files.set_disabled(false);
    dialog.files.set_checked(dialog.desired.get());
    page::record_diag("rewind-preview", &page::message_of(error));
    dialog.status.replace_children_with_node_0();
    let _ = dialog.status.append_child(
        &page::el(
            "span",
            "",
            "File preview unavailable. Your selection has not changed.",
        )
        .unwrap_or_else(|_| panic!("a status line")),
    );
    let _ = dialog.status.append_child(
        &page::el("span", "rewind-error-detail", &page::message_of(error))
            .unwrap_or_else(|_| panic!("an error detail")),
    );
    let retry = page::el("button", "btn", "Try again").unwrap_or_else(|_| panic!("a retry"));
    retry.set_attribute("type", "button").ok();
    let repeat = dialog.repeat.borrow().clone();
    page::attach(
        &retry,
        "click",
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            if let Some(repeat) = &repeat {
                let js: &JsValue = AsRef::<JsValue>::as_ref(&**repeat);
                let _ = js.unchecked_ref::<Function>().call0(&JsValue::NULL);
            }
        }),
    );
    page::append(&dialog.status, &retry);
    let code = Reflect::get(error, &JsValue::from_str("code"))
        .ok()
        .and_then(|code| code.as_string())
        .unwrap_or_default();
    let workbench = page::optional_global("freehandWorkbench");
    if code == "preview_unsupported" && workbench.is_truthy() {
        let health =
            page::el("button", "btn", "Service health").unwrap_or_else(|_| panic!("health"));
        health.set_attribute("type", "button").ok();
        let done = dialog.done.clone();
        page::attach(
            &health,
            "click",
            Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                let _ = done.call1(&JsValue::NULL, &JsValue::NULL);
                let workbench = page::optional_global("freehandWorkbench");
                let _ = page::call_global(&workbench, "open", &[JsValue::from_str("health")]);
            }),
        );
        page::append(&dialog.status, &health);
    }
    page::set_hidden(&dialog.status, false);
}

async fn rewind_preview(id: &str, n: i64) -> Result<JsValue, JsValue> {
    let base = session_path(id, "");
    let first = request_json(&format!("{base}/rewind-preview?n={n}"), None).await;
    let first = match first {
        Ok(value) => return Ok(value),
        Err(error) => {
            let status = Reflect::get(&error, &JsValue::from_str("httpStatus"))
                .ok()
                .and_then(|status| status.as_f64())
                .unwrap_or(0.0);
            if status != 404.0 {
                return Err(error);
            }
            error
        }
    };
    let _ = first;
    let latest = request_json(&base, None).await?;
    let history = page::field(&latest, "history");
    let state = page::field(&latest, "state");
    if page::at_work(&state) {
        return Err(JsValue::from_str("This waits until the model is done."));
    }
    let history: Vec<serde_json::Value> = page::json_value(&history)
        .and_then(|history| history.as_array().cloned())
        .unwrap_or_default();
    let start = history
        .iter()
        .position(|event| {
            event.get("type").and_then(|kind| kind.as_str()) == Some("user")
                && event.get("n").and_then(|value| value.as_i64()) == Some(n)
        })
        .ok_or_else(|| JsValue::from_str("There is no such message to go back to."))?;
    let later = &history[start + 1..];
    let next = later.iter().position(|event| {
        event.get("type").and_then(|kind| kind.as_str()) == Some("user")
            && event.get("n").and_then(|value| value.as_i64()).is_some()
    });
    let turn = match next {
        Some(next) => &later[..next],
        None => later,
    };
    let checkpoint = turn.iter().find_map(|event| {
        (event.get("type").and_then(|kind| kind.as_str()) == Some("changes"))
            .then(|| event.get("commit").and_then(|commit| commit.as_str()))
            .flatten()
            .filter(|commit| words::checkpoint(commit))
            .map(str::to_owned)
    });
    let Some(checkpoint) = checkpoint else {
        if next.is_none() {
            let current = request_json(&session_path(id, "changes"), None).await?;
            let label = page::string_field(&current, "label").unwrap_or_default();
            let text = history[start]
                .get("text")
                .and_then(|text| text.as_str())
                .unwrap_or("");
            let text: String = text.chars().take(200).collect();
            let files_empty = page::field(&current, "files")
                .dyn_ref::<Array>()
                .is_none_or(|files| files.length() == 0);
            if page::field(&current, "off").is_falsy() && label == text && files_empty {
                return Ok(current);
            }
        }
        return Err(page::tagged_error(
            "This running service cannot preview this message. You can still choose whether to revert \
             files; they will be checked when you confirm.",
            "preview_unsupported",
        ));
    };
    let owned: HashSet<String> = later
        .iter()
        .filter(|event| event.get("type").and_then(|kind| kind.as_str()) == Some("changes"))
        .flat_map(|event| {
            event
                .get("files")
                .and_then(|files| files.as_array())
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|file| {
            file.get("path")
                .and_then(|path| path.as_str())
                .map(str::to_owned)
        })
        .collect();
    let data = request_json(
        &session_path(id, &format!("changes?commit={}", encode(&checkpoint))),
        None,
    )
    .await?;
    let mut value = page::json_value(&data).unwrap_or(serde_json::Value::Null);
    let Some(files) = value
        .get_mut("files")
        .and_then(|files| files.as_array_mut())
    else {
        return Err(JsValue::from_str(
            "The service returned an invalid file preview.",
        ));
    };
    files.retain(|file| {
        file.get("path")
            .and_then(|path| path.as_str())
            .is_some_and(|path| owned.contains(path))
    });
    if let Some(object) = value.as_object_mut() {
        object.insert("legacy".to_owned(), serde_json::Value::Bool(true));
        object.insert(
            "partial".to_owned(),
            serde_json::Value::Bool(later.iter().any(|event| {
                event.get("type").and_then(|kind| kind.as_str()) == Some("changes")
                    && event
                        .get("files")
                        .and_then(|files| files.as_array())
                        .map(|files| files.len() >= 200)
                        .unwrap_or(false)
            })),
        );
    }
    page::json_js(&value)
}
