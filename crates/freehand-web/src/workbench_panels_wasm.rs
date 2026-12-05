//! The page's line to the Files, Git, scripts and web-preview decisions.
//!
//! JavaScript keeps the DOM and the HTTP requests; these exports answer what the panels show, how
//! rows are classified, and what a confirmation says. No route is opened here.

use js_sys::{Function, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use web_sys::{Document, Element, Event, HtmlInputElement};

use crate::workbench_files::{
    self, FileItem, FilesView, GitAction, GitState, Listing, PreviewAddress, Root, Script, Show,
    Sort,
};

fn json<T: serde::Serialize>(value: &T) -> Result<String, JsValue> {
    serde_json::to_string(value).map_err(|error| JsValue::from_str(&error.to_string()))
}

/// One conversation's Files panel state.
#[wasm_bindgen]
pub struct FilesPanel {
    view: FilesView,
    items: Vec<FileItem>,
    host: Option<Element>,
    transport: Option<JsValue>,
    chinese: bool,
    clicks: Vec<Closure<dyn FnMut()>>,
    events: Vec<Closure<dyn FnMut(Event)>>,
}

#[wasm_bindgen]
impl FilesPanel {
    #[wasm_bindgen(constructor)]
    pub fn new(root: &str) -> FilesPanel {
        FilesPanel {
            view: FilesView::new(Root::parse(root)),
            items: Vec::new(),
            host: None,
            transport: None,
            chinese: false,
            clicks: Vec::new(),
            events: Vec::new(),
        }
    }

    /// Take `GET /api/workbench/files` and keep its rows for filtering.
    pub fn load(&mut self, listing_json: &str) -> Result<(), JsValue> {
        let listing: Listing = serde_json::from_str(listing_json)
            .map_err(|error| JsValue::from_str(&format!("files listing: {error}")))?;
        self.view.listed(&listing);
        self.items = listing.items;
        Ok(())
    }

    /// The session's changed relative paths; the full path is built from the listing root.
    pub fn set_changed(&mut self, paths_json: &str) -> Result<(), JsValue> {
        let paths: Vec<String> = serde_json::from_str(paths_json)
            .map_err(|error| JsValue::from_str(&format!("changed paths: {error}")))?;
        self.view.set_changed(&paths);
        Ok(())
    }

    pub fn set_query(&mut self, query: &str) {
        self.view.query = query.to_owned();
    }

    pub fn set_order(&mut self, order: &str) {
        self.view.order = if order == "modified" {
            Sort::Modified
        } else {
            Sort::Name
        };
    }

    pub fn set_show(&mut self, show: &str) {
        self.view.show = if show == "changed" {
            Show::Changed
        } else {
            Show::All
        };
    }

    pub fn root(&self) -> String {
        self.view.root.as_str().to_owned()
    }

    pub fn base(&self) -> String {
        self.view.base.clone()
    }

    pub fn folder(&self) -> String {
        self.view.folder.clone()
    }

    /// The rows the list draws, in display order.
    pub fn visible_json(&self) -> Result<String, JsValue> {
        json(&self.view.visible(&self.items))
    }

    /// The breadcrumb steps; `top` is the localized label for the tree root.
    pub fn crumbs_json(&self, top: &str) -> Result<String, JsValue> {
        json(&self.view.crumbs(top))
    }

    pub fn empty_message(&self, chinese: bool) -> String {
        self.view.empty_message(chinese).to_owned()
    }

    /// Bind the drawer body once; every later load is drawn by [`Self::render`].
    pub fn mount(
        &mut self,
        host: Element,
        chinese: bool,
        transport: JsValue,
    ) -> Result<(), JsValue> {
        self.host = Some(host);
        self.transport = Some(transport);
        self.chinese = chinese;
        self.render()
    }

    pub fn set_root(&mut self, root: &str) {
        self.view = FilesView::new(Root::parse(root));
        self.items.clear();
    }

    pub fn order(&self) -> String {
        self.view.order.as_str().to_owned()
    }

    pub fn show(&self) -> String {
        self.view.show.as_str().to_owned()
    }

    /// Draw the breadcrumb, filter and tree from the current listing and choices.
    pub fn render(&mut self) -> Result<(), JsValue> {
        clear_children(&mut self.clicks, &mut self.events);
        let Some(host) = self.host.clone() else {
            return Ok(());
        };
        let Some(transport) = self.transport.clone() else {
            return Ok(());
        };
        let document = host
            .owner_document()
            .ok_or_else(|| JsValue::from_str("the Files panel has no document"))?;
        remove_children(&host);

        let bar = element(&document, "div", "wb-row files-bar");
        let bread = element(&document, "div", "wb-breadcrumb");
        let tools = element(&document, "button", "icon");
        tools.set_attribute("type", "button")?;
        tools.set_attribute("aria-haspopup", "menu")?;
        let tools_title = if self.chinese {
            "显示选项与操作"
        } else {
            "View options and actions"
        };
        tools.set_attribute(
            "aria-label",
            if self.chinese {
                "文件夹操作"
            } else {
                "Folder actions"
            },
        )?;
        tools.set_attribute("title", tools_title)?;
        if let Some(icon) = icon(&transport, "more") {
            let _ = tools.append_child(&icon);
        }
        {
            let transport = transport.clone();
            let anchor = tools.clone();
            let click = Closure::<dyn FnMut()>::new(move || {
                let _ = call1(&transport, "tools", &anchor.clone().into());
            });
            tools.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
            self.clicks.push(click);
        }

        let top = workbench_files::top_label(self.view.root, &self.view.base, self.chinese);
        let crumbs = self.view.crumbs(&top);
        for (index, crumb) in crumbs.iter().enumerate() {
            if index > 0 {
                let separator = element(&document, "span", "crumb-sep");
                separator.set_text_content(Some("/"));
                let _ = bread.append_child(&separator);
            }
            let step = element(&document, "button", "crumb");
            step.set_attribute("type", "button")?;
            step.set_text_content(Some(&crumb.name));
            step.set_attribute("title", &crumb.path)?;
            if crumb.current {
                step.set_attribute("disabled", "")?;
            } else {
                let transport = transport.clone();
                let path = crumb.path.clone();
                let click = Closure::<dyn FnMut()>::new(move || {
                    let _ = call1(&transport, "openFolder", &JsValue::from_str(&path));
                });
                step.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
                self.clicks.push(click);
            }
            let _ = bread.append_child(&step);
        }
        bread.set_attribute("title", &self.view.folder)?;
        let _ = bar.append_child(&bread);
        let _ = bar.append_child(&tools);

        let tree = element(&document, "div", "file-tree");
        let search = element(&document, "input", "wb-filter");
        search.set_attribute("type", "search")?;
        let placeholder = if self.chinese {
            "筛选当前文件夹"
        } else {
            "Filter this folder"
        };
        search.set_attribute("placeholder", placeholder)?;
        search.set_attribute("aria-label", placeholder)?;
        search.set_attribute("autocomplete", "off")?;
        search.set_attribute("spellcheck", "false")?;
        if let Some(input) = search.dyn_ref::<HtmlInputElement>() {
            input.set_value(&self.view.query);
        }
        {
            let transport = transport.clone();
            let field = search.clone();
            let tree = tree.clone();
            let chinese = self.chinese;
            let input = Closure::<dyn FnMut(Event)>::new(move |_| {
                let value = field
                    .dyn_ref::<HtmlInputElement>()
                    .map(|input| input.value())
                    .unwrap_or_default();
                let _ = call1(&transport, "query", &JsValue::from_str(&value));
                let query = value.to_lowercase();
                let mut shown = 0;
                if let Ok(found) = tree.query_selector_all(".file-row") {
                    for index in 0..found.length() {
                        let Some(node) = found.item(index) else {
                            continue;
                        };
                        let Ok(row) = node.dyn_into::<Element>() else {
                            continue;
                        };
                        let name = row.get_attribute("data-name").unwrap_or_default();
                        if name.to_lowercase().contains(&query) {
                            let _ = row.remove_attribute("hidden");
                            shown += 1;
                        } else {
                            let _ = row.set_attribute("hidden", "");
                        }
                    }
                }
                if let Ok(Some(empty)) = tree.query_selector(".file-empty") {
                    let message = if query.is_empty() {
                        if chinese {
                            "此文件夹为空。"
                        } else {
                            "This folder is empty."
                        }
                    } else if chinese {
                        "没有匹配的文件。"
                    } else {
                        "Nothing here matches."
                    };
                    empty.set_text_content(Some(message));
                    if shown == 0 {
                        let _ = empty.remove_attribute("hidden");
                    } else {
                        let _ = empty.set_attribute("hidden", "");
                    }
                }
            });
            search.add_event_listener_with_callback("input", input.as_ref().unchecked_ref())?;
            self.events.push(input);
        }

        let items: Vec<FileItem> = self
            .view
            .visible(&self.items)
            .into_iter()
            .cloned()
            .collect();
        for item in items {
            let row = element(&document, "div", "file-row");
            row.set_attribute("data-name", &item.name)?;
            let name = element(
                &document,
                "button",
                if item.directory {
                    "file-name folder"
                } else {
                    "file-name"
                },
            );
            name.set_attribute("type", "button")?;
            name.set_attribute("title", &item.path)?;
            if let Some(icon) = icon(&transport, if item.directory { "folder" } else { "file" }) {
                let _ = name.append_child(&icon);
            }
            let label = element(&document, "span", "");
            label.set_text_content(Some(&item.name));
            let _ = name.append_child(&label);
            {
                let transport = transport.clone();
                let path = item.path.clone();
                let directory = item.directory;
                let tree = tree.clone();
                let row = row.clone();
                let click = Closure::<dyn FnMut()>::new(move || {
                    if let Ok(found) = tree.query_selector_all(".file-row.selected") {
                        for index in 0..found.length() {
                            if let Some(node) = found.item(index)
                                && let Ok(node) = node.dyn_into::<Element>()
                            {
                                let _ = node.class_list().remove_1("selected");
                            }
                        }
                    }
                    let _ = row.class_list().add_1("selected");
                    let _ = call1(
                        &transport,
                        if directory { "openFolder" } else { "preview" },
                        &JsValue::from_str(&path),
                    );
                });
                name.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
                self.clicks.push(click);
            }
            {
                let transport = transport.clone();
                let path = item.path.clone();
                let directory = item.directory;
                let anchor = name.clone();
                let menu = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                    event.prevent_default();
                    let _ = call3(
                        &transport,
                        "menu",
                        &anchor.clone().into(),
                        &JsValue::from_str(&path),
                        &JsValue::from_bool(directory),
                    );
                });
                name.add_event_listener_with_callback(
                    "contextmenu",
                    menu.as_ref().unchecked_ref(),
                )?;
                self.events.push(menu);
            }
            let more = element(&document, "button", "icon row-more");
            more.set_attribute("type", "button")?;
            let more_label = if self.chinese {
                format!("{} 的更多操作", item.name)
            } else {
                format!("More for {}", item.name)
            };
            more.set_attribute("aria-label", &more_label)?;
            if let Some(icon) = icon(&transport, "more") {
                let _ = more.append_child(&icon);
            }
            {
                let transport = transport.clone();
                let path = item.path.clone();
                let directory = item.directory;
                let anchor = more.clone();
                let menu = Closure::<dyn FnMut()>::new(move || {
                    let _ = call3(
                        &transport,
                        "menu",
                        &anchor.clone().into(),
                        &JsValue::from_str(&path),
                        &JsValue::from_bool(directory),
                    );
                });
                more.add_event_listener_with_callback("click", menu.as_ref().unchecked_ref())?;
                self.clicks.push(menu);
            }
            let _ = row.append_child(&name);
            if !item.directory {
                let details = element(&document, "span", "sub");
                let bytes = call1(&transport, "size", &JsValue::from_f64(item.bytes as f64))
                    .and_then(|value| value.as_string())
                    .unwrap_or_else(|| item.bytes.to_string());
                details.set_text_content(Some(&bytes));
                let _ = row.append_child(&details);
            }
            let _ = row.append_child(&more);
            let _ = tree.append_child(&row);
        }
        let empty = element(&document, "p", "lede empty file-empty");
        empty.set_text_content(Some(self.view.empty_message(self.chinese)));
        empty.set_attribute("hidden", "")?;
        if tree
            .query_selector(":scope > .file-row:not([hidden])")
            .ok()
            .flatten()
            .is_none()
        {
            let _ = empty.remove_attribute("hidden");
        }
        let _ = tree.append_child(&empty);

        let _ = host.append_child(&bar);
        let _ = host.append_child(&search);
        let _ = host.append_child(&tree);
        Ok(())
    }
}

/// The Git panel's repository body: tabs, status rows, selection and the actions' platform calls.
#[wasm_bindgen]
pub struct GitPanel {
    state: GitState,
    active: usize,
    selected: std::collections::BTreeSet<String>,
    host: Option<Element>,
    transport: Option<JsValue>,
    chinese: bool,
    detail: Option<Element>,
    clicks: Vec<Closure<dyn FnMut()>>,
    events: Vec<Closure<dyn FnMut(Event)>>,
}

#[wasm_bindgen]
impl GitPanel {
    #[wasm_bindgen(constructor)]
    pub fn new(data_json: &str) -> Result<GitPanel, JsValue> {
        Ok(GitPanel {
            state: serde_json::from_str(data_json)
                .map_err(|error| JsValue::from_str(&format!("git state: {error}")))?,
            active: 0,
            selected: Default::default(),
            host: None,
            transport: None,
            chinese: false,
            detail: None,
            clicks: Vec::new(),
            events: Vec::new(),
        })
    }

    pub fn set_data(&mut self, data_json: &str) -> Result<(), JsValue> {
        self.state = serde_json::from_str(data_json)
            .map_err(|error| JsValue::from_str(&format!("git state: {error}")))?;
        if self.host.is_some() {
            self.render()?;
        }
        Ok(())
    }

    pub fn set_tab(&mut self, index: usize) -> Result<(), JsValue> {
        if index < workbench_files::GIT_TABS.len() {
            self.active = index;
            self.render()?;
        }
        Ok(())
    }

    pub fn select(&mut self, path: &str, chosen: bool) {
        if chosen {
            self.selected.insert(path.to_owned());
        } else {
            self.selected.remove(path);
        }
    }

    pub fn selected_json(&self) -> String {
        serde_json::to_string(&self.selected.iter().collect::<Vec<_>>())
            .unwrap_or_else(|_| "[]".into())
    }

    /// Draw the selected file's patch in the reserved detail area.
    pub fn show_patch(
        &mut self,
        path: &str,
        patch: &str,
        cut: bool,
        staged: bool,
    ) -> Result<(), JsValue> {
        let Some(detail) = self.detail.clone() else {
            return Ok(());
        };
        let Some(transport) = self.transport.clone() else {
            return Ok(());
        };
        let document = detail
            .owner_document()
            .ok_or_else(|| JsValue::from_str("the Git detail has no document"))?;
        remove_children(&detail);
        let header = element(&document, "div", "wb-row");
        let label = element(&document, "p", "lede");
        label.set_text_content(Some(if staged {
            if self.chinese { "已暂存" } else { "Staged" }
        } else if self.chinese {
            "工作目录"
        } else {
            "Working tree"
        }));
        let _ = header.append_child(&label);
        let full = format!("{}/{}", self.state.root.trim_end_matches('/'), path);
        for (words, name, argument) in [
            (
                if self.chinese { "预览" } else { "Preview" },
                "preview",
                full.as_str(),
            ),
            (
                if self.chinese { "反馈" } else { "Feedback" },
                "feedback",
                path,
            ),
            (
                if self.chinese { "编辑器" } else { "Editor" },
                "editor",
                full.as_str(),
            ),
        ] {
            let button = element(&document, "button", "btn");
            button.set_attribute("type", "button")?;
            button.set_text_content(Some(words));
            let transport = transport.clone();
            let argument = argument.to_owned();
            let click = Closure::<dyn FnMut()>::new(move || {
                let _ = call1(&transport, name, &JsValue::from_str(&argument));
            });
            button.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
            self.clicks.push(click);
            let _ = header.append_child(&button);
        }
        let _ = detail.append_child(&header);
        let code = element(&document, "div", "git-patch diff");
        let _ = code.set_attribute("tabindex", "0");
        if patch.is_empty() {
            code.set_text_content(Some(if self.chinese {
                "没有文本差异。"
            } else {
                "No textual difference."
            }));
        } else if let Some(html) = call1(&transport, "diffHtml", &JsValue::from_str(patch))
            .and_then(|value| value.as_string())
        {
            code.set_inner_html(&html);
        } else {
            code.set_text_content(Some(patch));
        }
        let _ = detail.append_child(&code);
        if cut {
            let note = element(&document, "p", "lede");
            note.set_text_content(Some(if self.chinese {
                "差异已截断"
            } else {
                "Diff truncated"
            }));
            let _ = detail.append_child(&note);
        }
        Ok(())
    }

    /// Draw one commit's patch in the History detail.
    pub fn show_commit_patch(&mut self, patch: &str, cut: bool) -> Result<(), JsValue> {
        let Some(detail) = self.detail.clone() else {
            return Ok(());
        };
        remove_children(&detail);
        let pre = element(
            &detail
                .owner_document()
                .ok_or_else(|| JsValue::from_str("no document"))?,
            "pre",
            "git-patch",
        );
        pre.set_text_content(Some(&format!(
            "{patch}{}",
            if cut { "\n[Truncated]" } else { "" }
        )));
        let _ = detail.append_child(&pre);
        Ok(())
    }

    pub fn mount(
        &mut self,
        host: Element,
        chinese: bool,
        transport: JsValue,
    ) -> Result<(), JsValue> {
        self.host = Some(host);
        self.transport = Some(transport);
        self.chinese = chinese;
        self.render()
    }

    pub fn render(&mut self) -> Result<(), JsValue> {
        self.clicks.clear();
        self.events.clear();
        let Some(host) = self.host.clone() else {
            return Ok(());
        };
        let Some(transport) = self.transport.clone() else {
            return Ok(());
        };
        let document = host
            .owner_document()
            .ok_or_else(|| JsValue::from_str("the Git panel has no document"))?;
        remove_children(&host);

        let heading = element(&document, "div", "wb-row git-heading");
        let summary = element(&document, "span", "git-branch");
        if let Some(icon) = icon(&transport, "gitbranch") {
            let _ = summary.append_child(&icon);
        }
        let branch = element(&document, "b", "");
        branch.set_text_content(Some(if self.state.branch.is_empty() {
            if self.chinese {
                "游离 HEAD"
            } else {
                "Detached HEAD"
            }
        } else {
            &self.state.branch
        }));
        let _ = summary.append_child(&branch);
        let sync = element(&document, "span", "git-sync");
        let words = if self.state.ahead != 0 || self.state.behind != 0 {
            format!("↑{} ↓{}", self.state.ahead, self.state.behind)
        } else if self.state.upstream.is_empty() {
            if self.chinese {
                "未设置上游"
            } else {
                "No upstream"
            }
            .to_owned()
        } else {
            if self.chinese {
                "已同步"
            } else {
                "Up to date"
            }
            .to_owned()
        };
        sync.set_text_content(Some(&words));
        let _ = summary.append_child(&sync);
        summary.set_attribute(
            "title",
            &format!(
                "{}\n{}",
                self.state.root,
                if self.state.upstream.is_empty() {
                    if self.chinese {
                        "未设置上游"
                    } else {
                        "No upstream"
                    }
                } else {
                    &self.state.upstream
                }
            ),
        )?;
        let more = element(&document, "button", "icon git-options");
        more.set_attribute("type", "button")?;
        more.set_attribute("aria-haspopup", "menu")?;
        more.set_attribute(
            "aria-label",
            if self.chinese {
                "Git 操作"
            } else {
                "Git actions"
            },
        )?;
        if let Some(icon) = icon(&transport, "more") {
            let _ = more.append_child(&icon);
        }
        {
            let transport = transport.clone();
            let anchor = more.clone();
            let click = Closure::<dyn FnMut()>::new(move || {
                let _ = call1(&transport, "gitMenu", &anchor.clone().into());
            });
            more.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
            self.clicks.push(click);
        }
        let _ = heading.append_child(&summary);
        let _ = heading.append_child(&more);
        let _ = host.append_child(&heading);

        let tabs = element(&document, "div", "wb-tabs");
        for (index, tab) in workbench_files::GIT_TABS.iter().enumerate() {
            let button = element(
                &document,
                "button",
                if index == self.active { "on" } else { "" },
            );
            button.set_attribute("type", "button")?;
            button.set_text_content(Some(tab.label));
            button.set_attribute(
                "aria-selected",
                if index == self.active {
                    "true"
                } else {
                    "false"
                },
            )?;
            {
                let transport = transport.clone();
                let click = Closure::<dyn FnMut()>::new(move || {
                    let _ = call1(&transport, "gitTab", &JsValue::from_f64(index as f64));
                });
                button.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
                self.clicks.push(click);
            }
            let _ = tabs.append_child(&button);
        }
        let _ = host.append_child(&tabs);
        let content = element(&document, "div", "git-content");
        match self.active {
            0 => self.changes(&document, &content, &transport)?,
            1 => self.history(&document, &content, &transport)?,
            2 => self.branches(&document, &content, &transport)?,
            3 => self.remotes(&document, &content, &transport)?,
            _ => self.worktrees(&document, &content, &transport)?,
        }
        let _ = host.append_child(&content);
        Ok(())
    }

    fn changes(
        &mut self,
        document: &Document,
        content: &Element,
        transport: &JsValue,
    ) -> Result<(), JsValue> {
        let list = element(document, "div", "git-files");
        for file in self.state.files.clone() {
            let code = workbench_files::status_code(&file);
            let line = element(document, "div", "wb-row");
            line.set_attribute("data-path", &file.path)?;
            let check = element(document, "input", "");
            check.set_attribute("type", "checkbox")?;
            check.set_attribute(
                "aria-label",
                &format!(
                    "{} {}",
                    if self.chinese { "选择" } else { "Select" },
                    file.path
                ),
            )?;
            if let Some(input) = check.dyn_ref::<HtmlInputElement>() {
                input.set_checked(self.selected.contains(&file.path));
            }
            {
                let transport = transport.clone();
                let path = file.path.clone();
                let field = check.clone();
                let toggle = Closure::<dyn FnMut(Event)>::new(move |_| {
                    let chosen = field
                        .dyn_ref::<HtmlInputElement>()
                        .is_some_and(|input| input.checked());
                    let _ = call3(
                        &transport,
                        "gitSelect",
                        &JsValue::from_str(&path),
                        &JsValue::from_bool(chosen),
                        &JsValue::UNDEFINED,
                    );
                });
                check
                    .add_event_listener_with_callback("change", toggle.as_ref().unchecked_ref())?;
                self.events.push(toggle);
            }
            let name = element(document, "button", "file-name");
            name.set_attribute("type", "button")?;
            let status = element(
                document,
                "span",
                &format!("git-st {}", workbench_files::status_class(&code)),
            );
            status.set_text_content(Some(&code));
            let path = element(document, "span", "");
            path.set_text_content(Some(&file.path));
            let _ = name.append_child(&status);
            let _ = name.append_child(&path);
            {
                let transport = transport.clone();
                let path = file.path.clone();
                let click = Closure::<dyn FnMut()>::new(move || {
                    let _ = call3(
                        &transport,
                        "gitShow",
                        &JsValue::from_str(&path),
                        &JsValue::FALSE,
                        &JsValue::UNDEFINED,
                    );
                });
                name.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
                self.clicks.push(click);
            }
            let _ = line.append_child(&check);
            let _ = line.append_child(&name);
            if workbench_files::can_show_staged(&file) {
                let staged = element(document, "button", "");
                staged.set_attribute("type", "button")?;
                staged.set_text_content(Some(if self.chinese { "已暂存" } else { "Staged" }));
                let transport = transport.clone();
                let path = file.path.clone();
                let click = Closure::<dyn FnMut()>::new(move || {
                    let _ = call3(
                        &transport,
                        "gitShow",
                        &JsValue::from_str(&path),
                        &JsValue::TRUE,
                        &JsValue::UNDEFINED,
                    );
                });
                staged.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
                self.clicks.push(click);
                let _ = line.append_child(&staged);
            }
            let _ = list.append_child(&line);
        }
        if self.state.files.is_empty() {
            let empty = element(document, "p", "lede empty");
            empty.set_text_content(Some(if self.chinese {
                "工作区干净"
            } else {
                "Working tree clean"
            }));
            let _ = list.append_child(&empty);
        }
        let detail = element(document, "div", "wb-review");
        self.detail = Some(detail.clone());
        let selection = element(document, "div", "wb-row git-selection");
        if self.selected.is_empty() {
            selection.set_attribute("hidden", "")?;
        }
        for (name, action) in [
            (
                if self.chinese {
                    "暂存所选"
                } else {
                    "Stage selected"
                },
                "stage",
            ),
            (
                if self.chinese {
                    "取消暂存"
                } else {
                    "Unstage"
                },
                "unstage",
            ),
            (
                if self.chinese {
                    "放弃…"
                } else {
                    "Discard unstaged…"
                },
                "discard",
            ),
        ] {
            let button = element(
                document,
                "button",
                if action == "discard" {
                    "btn danger"
                } else {
                    "btn"
                },
            );
            button.set_attribute("type", "button")?;
            button.set_text_content(Some(name));
            let transport = transport.clone();
            let selected = self.selected.iter().cloned().collect::<Vec<_>>();
            let click = Closure::<dyn FnMut()>::new(move || {
                let paths = serde_json::to_string(&selected).unwrap_or_else(|_| "[]".into());
                let _ = call3(
                    &transport,
                    "gitAction",
                    &JsValue::from_str(action),
                    &JsValue::from_str(&paths),
                    &JsValue::UNDEFINED,
                );
            });
            button.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
            self.clicks.push(click);
            let _ = selection.append_child(&button);
        }
        let _ = content.append_child(&list);
        let _ = content.append_child(&selection);
        let _ = content.append_child(&detail);
        let message = element(document, "label", "wb-field");
        let caption = element(document, "span", "");
        caption.set_text_content(Some(if self.chinese {
            "提交说明"
        } else {
            "Commit message"
        }));
        let input = element(document, "input", "");
        input.set_attribute("type", "text")?;
        input.set_attribute(
            "aria-label",
            caption.text_content().unwrap_or_default().as_str(),
        )?;
        let _ = message.append_child(&caption);
        let _ = message.append_child(&input);
        let commit = element(document, "button", "btn");
        commit.set_attribute("type", "button")?;
        commit.set_text_content(Some(if self.chinese {
            "提交已暂存"
        } else {
            "Commit staged"
        }));
        {
            let transport = transport.clone();
            let field = input.clone();
            let click = Closure::<dyn FnMut()>::new(move || {
                let text = field
                    .dyn_ref::<HtmlInputElement>()
                    .map(|input| input.value())
                    .unwrap_or_default();
                let _ = call3(
                    &transport,
                    "gitAction",
                    &JsValue::from_str("commit"),
                    &JsValue::from_str(&text),
                    &JsValue::UNDEFINED,
                );
            });
            commit.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
            self.clicks.push(click);
        }
        let _ = content.append_child(&message);
        let _ = content.append_child(&commit);
        if workbench_files::has_conflicts(&self.state.files) {
            let note = element(document, "p", "lede");
            note.set_text_content(Some(if self.chinese {
                "请在编辑器中解决冲突，然后暂存。"
            } else {
                "Resolve conflicting files in your editor, then stage."
            }));
            let _ = content.append_child(&note);
        }
        Ok(())
    }

    fn history(
        &mut self,
        document: &Document,
        content: &Element,
        transport: &JsValue,
    ) -> Result<(), JsValue> {
        for line in self.state.log.split('\n').filter(|line| !line.is_empty()) {
            let button = element(document, "button", "commit-row");
            button.set_attribute("type", "button")?;
            button.set_text_content(Some(line));
            let revision = line.split('\t').next().unwrap_or(line).to_owned();
            let transport = transport.clone();
            let click = Closure::<dyn FnMut()>::new(move || {
                let _ = call3(
                    &transport,
                    "gitCommit",
                    &JsValue::from_str(&revision),
                    &JsValue::UNDEFINED,
                    &JsValue::UNDEFINED,
                );
            });
            button.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
            self.clicks.push(click);
            let _ = content.append_child(&button);
        }
        let detail = element(document, "div", "wb-review");
        self.detail = Some(detail.clone());
        let _ = content.append_child(&detail);
        let stash_text = if self.state.stashes.is_empty() {
            "No stashes".to_owned()
        } else {
            self.state.stashes.join("\n")
        };
        let stash = element(document, "pre", "");
        stash.set_text_content(Some(&stash_text));
        let _ = content.append_child(&stash);
        Ok(())
    }

    fn branches(
        &mut self,
        document: &Document,
        content: &Element,
        transport: &JsValue,
    ) -> Result<(), JsValue> {
        for branch in self.state.branches.clone() {
            let row = element(document, "div", "wb-row");
            let name = element(document, "code", "file-name");
            name.set_text_content(Some(&branch));
            let _ = row.append_child(&name);
            for (label, action) in [
                ("Switch", "switch"),
                ("Delete…", "branch-delete"),
                ("Merge…", "merge"),
            ] {
                let button = element(document, "button", "btn");
                button.set_attribute("type", "button")?;
                button.set_text_content(Some(label));
                let transport = transport.clone();
                let branch = branch.clone();
                let click = Closure::<dyn FnMut()>::new(move || {
                    let _ = call3(
                        &transport,
                        "gitAction",
                        &JsValue::from_str(action),
                        &JsValue::from_str(&branch),
                        &JsValue::UNDEFINED,
                    );
                });
                button.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
                self.clicks.push(click);
                let _ = row.append_child(&button);
            }
            let _ = content.append_child(&row);
        }
        let create = element(document, "button", "btn");
        create.set_attribute("type", "button")?;
        create.set_text_content(Some(if self.chinese {
            "新建并切换分支…"
        } else {
            "Create & switch branch…"
        }));
        let transport = transport.clone();
        let click = Closure::<dyn FnMut()>::new(move || {
            let _ = call1(&transport, "gitPrompt", &JsValue::from_str("branch"));
        });
        create.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
        self.clicks.push(click);
        let _ = content.append_child(&create);
        Ok(())
    }

    fn remotes(
        &mut self,
        document: &Document,
        content: &Element,
        transport: &JsValue,
    ) -> Result<(), JsValue> {
        let note = element(document, "p", "lede");
        note.set_text_content(Some(if self.chinese {
            "Git 使用自己的凭据；请勿在远程 URL 中填写密码。"
        } else {
            "Git uses its own credentials. Do not put passwords in remote URLs."
        }));
        let _ = content.append_child(&note);
        for remote in self.state.remotes.clone() {
            let row = element(document, "div", "wb-row");
            let name = element(document, "b", "");
            name.set_text_content(Some(&remote));
            let remove = element(document, "button", "btn danger");
            remove.set_attribute("type", "button")?;
            remove.set_text_content(Some(if self.chinese {
                "移除…"
            } else {
                "Remove…"
            }));
            let transport = transport.clone();
            let click = Closure::<dyn FnMut()>::new(move || {
                let _ = call3(
                    &transport,
                    "gitAction",
                    &JsValue::from_str("remote-remove"),
                    &JsValue::from_str(&remote),
                    &JsValue::UNDEFINED,
                );
            });
            remove.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
            self.clicks.push(click);
            let _ = row.append_child(&name);
            let _ = row.append_child(&remove);
            let _ = content.append_child(&row);
        }
        let add = element(document, "button", "btn");
        add.set_attribute("type", "button")?;
        add.set_text_content(Some(if self.chinese {
            "添加远程…"
        } else {
            "Add remote…"
        }));
        let transport = transport.clone();
        let click = Closure::<dyn FnMut()>::new(move || {
            let _ = call1(&transport, "gitPrompt", &JsValue::from_str("remote-add"));
        });
        add.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
        self.clicks.push(click);
        let _ = content.append_child(&add);
        Ok(())
    }

    fn worktrees(
        &mut self,
        document: &Document,
        content: &Element,
        transport: &JsValue,
    ) -> Result<(), JsValue> {
        let note = element(document, "p", "lede");
        note.set_text_content(Some(if self.chinese {
            "工作树隔离文件与 Git 索引，共享仓库历史。"
        } else {
            "A worktree isolates files and the Git index while sharing repository history."
        }));
        let _ = content.append_child(&note);
        for worktree in self.state.worktrees.clone() {
            let row = element(document, "div", "wb-row");
            let branch = element(document, "b", "");
            branch.set_text_content(Some(
                worktree
                    .get("branch")
                    .map(String::as_str)
                    .unwrap_or("Detached HEAD"),
            ));
            let path = element(document, "span", "sub");
            path.set_text_content(Some(
                worktree.get("worktree").map(String::as_str).unwrap_or(""),
            ));
            let remove = element(document, "button", "btn danger");
            remove.set_attribute("type", "button")?;
            remove.set_text_content(Some(if self.chinese {
                "移除…"
            } else {
                "Remove…"
            }));
            let target = worktree.get("worktree").cloned().unwrap_or_default();
            let transport = transport.clone();
            let click = Closure::<dyn FnMut()>::new(move || {
                let _ = call3(
                    &transport,
                    "gitAction",
                    &JsValue::from_str("worktree-remove"),
                    &JsValue::from_str(&target),
                    &JsValue::UNDEFINED,
                );
            });
            remove.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
            self.clicks.push(click);
            let _ = row.append_child(&branch);
            let _ = row.append_child(&path);
            let _ = row.append_child(&remove);
            let _ = content.append_child(&row);
        }
        let create = element(document, "button", "btn");
        create.set_attribute("type", "button")?;
        create.set_text_content(Some(if self.chinese {
            "新建隔离工作树…"
        } else {
            "New isolated worktree…"
        }));
        let transport = transport.clone();
        let click = Closure::<dyn FnMut()>::new(move || {
            let _ = call1(&transport, "gitPrompt", &JsValue::from_str("worktree-add"));
        });
        create.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
        self.clicks.push(click);
        let _ = content.append_child(&create);
        Ok(())
    }
}

#[wasm_bindgen]
pub fn workbench_file_top_label(root: &str, base: &str, chinese: bool) -> String {
    workbench_files::top_label(Root::parse(root), base, chinese)
}

/// The Git panel's tabs in drawing order.
#[wasm_bindgen]
pub fn workbench_git_tabs() -> Vec<String> {
    workbench_files::GIT_TABS
        .iter()
        .map(|tab| tab.key.to_owned())
        .collect()
}

/// `f.index + f.worktree`, trimmed, with the page's `M` fallback.
#[wasm_bindgen]
pub fn workbench_git_status(index: &str, worktree: &str) -> String {
    workbench_files::status_code(&workbench_files::GitFile {
        index: index.chars().next().unwrap_or(' '),
        worktree: worktree.chars().next().unwrap_or(' '),
        path: String::new(),
        from: None,
    })
}

#[wasm_bindgen]
pub fn workbench_git_status_class(code: &str) -> String {
    workbench_files::status_class(code)
}

#[wasm_bindgen]
pub fn workbench_git_can_stage(index: &str) -> bool {
    workbench_files::can_show_staged(&workbench_files::GitFile {
        index: index.chars().next().unwrap_or(' '),
        worktree: ' ',
        path: String::new(),
        from: None,
    })
}

#[wasm_bindgen]
pub fn workbench_git_conflicts(files_json: &str) -> Result<bool, JsValue> {
    let files: Vec<workbench_files::GitFile> = serde_json::from_str(files_json)
        .map_err(|error| JsValue::from_str(&format!("git files: {error}")))?;
    Ok(workbench_files::has_conflicts(&files))
}

/// The confirmation for a Git action, as JSON, or empty when the action is immediate.
#[wasm_bindgen]
pub fn workbench_git_confirmation(
    action: &str,
    branch: &str,
    target: &str,
    paths_json: &str,
    chinese: bool,
) -> Result<Option<String>, JsValue> {
    let Some(action) = GitAction::parse(action) else {
        return Ok(None);
    };
    let paths: Vec<String> = serde_json::from_str(paths_json)
        .map_err(|error| JsValue::from_str(&format!("selected paths: {error}")))?;
    workbench_files::confirmation(action, branch, target, &paths, chinese)
        .map(|confirmation| json(&confirmation))
        .transpose()
}

#[wasm_bindgen]
pub fn workbench_git_needs_confirmation(action: &str) -> bool {
    GitAction::parse(action).is_some_and(GitAction::needs_confirmation)
}

#[wasm_bindgen]
pub fn workbench_git_needs_message(action: &str) -> bool {
    GitAction::parse(action).is_some_and(GitAction::needs_message)
}

/// Branches matching the dialog's search, as a JSON array.
#[wasm_bindgen]
pub fn workbench_branch_filter(branches_json: &str, query: &str) -> Result<String, JsValue> {
    let branches: Vec<String> = serde_json::from_str(branches_json)
        .map_err(|error| JsValue::from_str(&format!("branches: {error}")))?;
    json(&workbench_files::filter_branches(&branches, query))
}

/// The branch dialog's next focus, or -1 when nothing matches.
#[wasm_bindgen]
pub fn workbench_branch_focus(len: usize, at: i32, key: &str) -> i32 {
    let key = match key {
        "ArrowDown" => workbench_files::NavKey::Down,
        "ArrowUp" => workbench_files::NavKey::Up,
        "Home" => workbench_files::NavKey::Home,
        "End" => workbench_files::NavKey::End,
        "Enter" => workbench_files::NavKey::Enter,
        _ => return -1,
    };
    let at = (at >= 0).then_some(at as usize);
    workbench_files::next_focus(len, at, key)
        .map(|index| index as i32)
        .unwrap_or(-1)
}

/// Validate the scripts editor and return the rows the route stores.
#[wasm_bindgen]
pub fn workbench_clean_scripts(scripts_json: &str) -> Result<String, JsValue> {
    let scripts: Vec<Script> = serde_json::from_str(scripts_json)
        .map_err(|error| JsValue::from_str(&format!("scripts: {error}")))?;
    let clean = workbench_files::clean_scripts(&scripts)
        .map_err(|error| JsValue::from_str(error.message()))?;
    json(&clean)
}

#[wasm_bindgen]
pub fn workbench_suggest_branch(input: &str, date: &str) -> String {
    workbench_files::suggest_branch(input, date)
}

/// The validated and cookie-safe local preview address, as JSON.
#[wasm_bindgen]
pub fn workbench_preview_address(
    typed: &str,
    page_hostname: &str,
    page_port: &str,
) -> Result<String, JsValue> {
    let address: PreviewAddress = workbench_files::preview_address(typed, page_hostname, page_port)
        .map_err(|error| JsValue::from_str(&error))?;
    json(&address)
}

fn element(document: &Document, tag: &str, class: &str) -> Element {
    let node = document.create_element(tag).expect("a DOM element");
    node.set_class_name(class);
    node
}

fn icon(transport: &JsValue, name: &str) -> Option<Element> {
    function(transport, "icon")?
        .call1(transport, &JsValue::from_str(name))
        .ok()?
        .dyn_into::<Element>()
        .ok()
}

fn function(transport: &JsValue, name: &str) -> Option<Function> {
    Reflect::get(transport, &JsValue::from_str(name))
        .ok()?
        .dyn_into::<Function>()
        .ok()
}

fn call1(transport: &JsValue, name: &str, argument: &JsValue) -> Option<JsValue> {
    function(transport, name)?.call1(transport, argument).ok()
}

fn call3(
    transport: &JsValue,
    name: &str,
    first: &JsValue,
    second: &JsValue,
    third: &JsValue,
) -> Option<JsValue> {
    function(transport, name)?
        .call3(transport, first, second, third)
        .ok()
}

fn remove_children(host: &Element) {
    while let Some(child) = host.first_child() {
        let _ = host.remove_child(&child);
    }
}

fn clear_children(
    clicks: &mut Vec<Closure<dyn FnMut()>>,
    events: &mut Vec<Closure<dyn FnMut(Event)>>,
) {
    clicks.clear();
    events.clear();
}

#[cfg(all(test, target_arch = "wasm32"))]
mod browser_tests {
    use super::*;
    use serde_json::Value;
    use wasm_bindgen_test::wasm_bindgen_test;

    fn listing() -> &'static str {
        r#"{"root":"/work","folder":"/work/src","cut":false,"items":[
            {"name":"z.txt","path":"/work/src/z.txt","directory":false,"bytes":2,"modified":2.0},
            {"name":"a.txt","path":"/work/src/a.txt","directory":false,"bytes":1,"modified":1.0},
            {"name":"notes","path":"/work/src/notes","directory":true,"bytes":0,"modified":3.0}
        ]}"#
    }

    #[wasm_bindgen_test]
    fn files_panel_orders_filters_and_builds_real_breadcrumb_targets() {
        let mut panel = FilesPanel::new("work");
        panel.load(listing()).unwrap();
        let rows: Value = serde_json::from_str(&panel.visible_json().unwrap()).unwrap();
        assert_eq!(rows[0]["name"], "notes");
        assert_eq!(rows[1]["name"], "a.txt");
        panel.set_query("Z");
        let rows: Value = serde_json::from_str(&panel.visible_json().unwrap()).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["name"], "z.txt");
        assert_eq!(panel.empty_message(false), "Nothing here matches.");
        let crumbs: Value = serde_json::from_str(&panel.crumbs_json("project").unwrap()).unwrap();
        assert_eq!(crumbs[0]["path"], "/work");
        assert_eq!(crumbs[1]["path"], "/work/src");
        assert_eq!(crumbs[1]["current"], true);
        panel.set_changed(r#"["src/a.txt"]"#).unwrap();
        panel.set_show("changed");
        panel.set_query("");
        let rows: Value = serde_json::from_str(&panel.visible_json().unwrap()).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert_eq!(rows[1]["name"], "a.txt");
    }

    fn record(
        transport: &JsValue,
        name: &str,
        calls: &std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    ) {
        let calls = calls.clone();
        let key = name.to_owned();
        let name = key.clone();
        let callback =
            wasm_bindgen::closure::Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
                calls
                    .borrow_mut()
                    .push(format!("{name}:{}", value.as_string().unwrap_or_default()));
            });
        js_sys::Reflect::set(transport, &JsValue::from_str(&key), callback.as_ref()).unwrap();
        callback.forget();
    }

    #[wasm_bindgen_test]
    fn files_body_builds_real_accessible_controls_and_events() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use web_sys::{Event, HtmlInputElement};

        let document = web_sys::window().unwrap().document().unwrap();
        let host = document.create_element("div").unwrap();
        document.body().unwrap().append_child(&host).unwrap();
        let transport = js_sys::Object::new();
        let calls = Rc::new(RefCell::new(Vec::new()));
        for name in ["preview", "openFolder", "menu", "tools", "query", "size"] {
            record(&transport, name, &calls);
        }
        let mut panel = FilesPanel::new("work");
        panel
            .load(
                r#"{"root":"/work","folder":"/work","items":[
                    {"name":"alpha.txt","path":"/work/alpha.txt","directory":false,"bytes":12},
                    {"name":"notes","path":"/work/notes","directory":true}
                ]}"#,
            )
            .unwrap();
        panel.mount(host.clone(), false, transport.into()).unwrap();

        let filter = host
            .query_selector(".wb-filter")
            .unwrap()
            .unwrap()
            .dyn_into::<HtmlInputElement>()
            .unwrap();
        assert_eq!(
            filter.get_attribute("aria-label").as_deref(),
            Some("Filter this folder")
        );
        filter.set_value("alpha");
        filter
            .dispatch_event(&Event::new("input").unwrap())
            .unwrap();
        assert_eq!(
            calls.borrow().last().map(String::as_str),
            Some("query:alpha")
        );

        panel.set_query("alpha");
        panel.render().unwrap();
        assert_eq!(
            host.query_selector_all(".file-tree .file-row")
                .unwrap()
                .length(),
            1
        );
        let row = host.query_selector(".file-name").unwrap().unwrap();
        assert_eq!(row.get_attribute("type").as_deref(), Some("button"));
        assert_eq!(
            row.get_attribute("title").as_deref(),
            Some("/work/alpha.txt")
        );
        row.dyn_into::<web_sys::HtmlElement>().unwrap().click();
        assert_eq!(
            calls.borrow().last().map(String::as_str),
            Some("preview:/work/alpha.txt")
        );
        assert!(host.query_selector(".crumb[disabled]").unwrap().is_some());
        host.remove();
    }

    fn shown_value(value: &JsValue) -> String {
        value
            .as_string()
            .or_else(|| value.as_f64().map(|number| number.to_string()))
            .unwrap_or_default()
    }

    fn record_three(
        transport: &JsValue,
        name: &str,
        calls: &std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    ) {
        use wasm_bindgen::closure::Closure;
        let calls = calls.clone();
        let key = name.to_owned();
        let shown = key.clone();
        let callback = Closure::<dyn FnMut(JsValue, JsValue, JsValue)>::new(
            move |first: JsValue, second: JsValue, third: JsValue| {
                calls.borrow_mut().push(format!(
                    "{shown}:{}|{}|{}",
                    shown_value(&first),
                    shown_value(&second),
                    shown_value(&third),
                ));
            },
        );
        js_sys::Reflect::set(transport, &JsValue::from_str(&key), callback.as_ref()).unwrap();
        callback.forget();
    }

    #[wasm_bindgen_test]
    fn git_body_builds_tabs_rows_selection_and_actions() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use web_sys::{HtmlElement, HtmlInputElement};

        let document = web_sys::window().unwrap().document().unwrap();
        let host = document.create_element("div").unwrap();
        document.body().unwrap().append_child(&host).unwrap();
        let transport = js_sys::Object::new();
        let calls = Rc::new(RefCell::new(Vec::new()));
        for name in [
            "gitMenu",
            "gitTab",
            "gitSelect",
            "gitShow",
            "gitAction",
            "gitCommit",
        ] {
            record_three(&transport, name, &calls);
        }
        let mut panel = GitPanel::new(
            r#"{"root":"/work","branch":"main","branches":["main","dev"],"files":[
                {"index":"?","worktree":"?","path":"alpha.txt","from":null}],
                "log":"abc123\tone","upstream":"origin/main","ahead":1,"behind":0,
                "worktrees":[],"remotes":["origin"],"stashes":[]}"#,
        )
        .unwrap();
        panel.mount(host.clone(), false, transport.into()).unwrap();
        assert_eq!(
            host.query_selector_all(".wb-tabs button").unwrap().length(),
            5
        );
        let status = host.query_selector(".git-st").unwrap().unwrap();
        assert_eq!(
            status.get_attribute("class").as_deref(),
            Some("git-st st-U")
        );
        let check = host
            .query_selector(".git-files input[type=checkbox]")
            .unwrap()
            .unwrap()
            .dyn_into::<HtmlInputElement>()
            .unwrap();
        assert_eq!(
            check.get_attribute("aria-label").as_deref(),
            Some("Select alpha.txt")
        );
        check.set_checked(true);
        check
            .dispatch_event(&web_sys::Event::new("change").unwrap())
            .unwrap();
        assert!(
            calls
                .borrow()
                .last()
                .unwrap()
                .starts_with("gitSelect:alpha.txt|"),
            "{:?}",
            calls.borrow()
        );
        panel.select("alpha.txt", true);
        panel.render().unwrap();
        let stage = host.query_selector(".git-selection .btn").unwrap().unwrap();
        stage.dyn_into::<HtmlElement>().unwrap().click();
        assert!(
            calls
                .borrow()
                .last()
                .unwrap()
                .starts_with("gitAction:stage|[\"alpha.txt\"]")
        );
        let branch_tab = host
            .query_selector_all(".wb-tabs button")
            .unwrap()
            .item(2)
            .unwrap();
        branch_tab.dyn_into::<HtmlElement>().unwrap().click();
        assert_eq!(
            calls.borrow().last().map(String::as_str),
            Some("gitTab:2||")
        );
        host.remove();
    }

    #[wasm_bindgen_test]
    fn preview_and_branch_inputs_keep_the_pages_refusals() {
        assert!(workbench_preview_address("http://localhost:3000", "127.0.0.1", "8080").is_ok());
        assert!(workbench_preview_address("http://localhost:8080", "127.0.0.1", "8080").is_err());
        assert_eq!(
            workbench_branch_filter(r#"["main","feature/x"]"#, "FEAT").unwrap(),
            r#"["feature/x"]"#
        );
        assert_eq!(workbench_branch_focus(2, -1, "ArrowUp"), 1);
        assert_eq!(workbench_branch_focus(2, 1, "ArrowDown"), 0);
        assert_eq!(workbench_branch_focus(0, -1, "Enter"), -1);
    }
}
