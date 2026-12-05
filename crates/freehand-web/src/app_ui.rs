//! DOM-free decisions for the page shell: menu geometry and type-ahead, dialog stacking and dismissal,
//! conversation find, and the file-preview branch. The browser glue reads the rects and draws; these
//! functions own the choices so the page does not grow a second implementation of them.

use serde_json::{Value, json};

/// Space kept between a menu and the window edge.
pub const MENU_MARGIN: f64 = 8.0;
/// Space between a menu and the control it grows from.
pub const MENU_GAP: f64 = 6.0;

/// Where a menu goes and which side it grows from, in the coordinates the page sets.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuLayout {
    pub left: f64,
    pub top: f64,
    pub below: bool,
    pub origin_x: f64,
}

/// The menu is placed under its control when it fits, otherwise above it, clamped to the window.
#[allow(clippy::too_many_arguments)]
pub fn menu_layout(
    anchor_left: f64,
    anchor_top: f64,
    anchor_width: f64,
    anchor_height: f64,
    pop_width: f64,
    pop_height: f64,
    viewport_width: f64,
    viewport_height: f64,
) -> MenuLayout {
    let left = (anchor_left + anchor_width - pop_width)
        .max(MENU_MARGIN)
        .min(viewport_width - pop_width - MENU_MARGIN);
    let below = anchor_top + anchor_height + MENU_GAP + pop_height < viewport_height;
    let top = if below {
        anchor_top + anchor_height + MENU_GAP
    } else {
        (anchor_top - pop_height - MENU_GAP).max(MENU_MARGIN)
    };
    let origin_x = (anchor_left + anchor_width / 2.0 - left).clamp(0.0, pop_width);
    MenuLayout {
        left,
        top,
        below,
        origin_x,
    }
}

/// A project picker: centered under its chip, with the list's height bounded by the room it chose.
#[derive(Debug, Clone, PartialEq)]
pub struct PickerLayout {
    pub left: f64,
    pub top: f64,
    pub below: bool,
    pub max_height: f64,
    pub origin_x: f64,
}

#[allow(clippy::too_many_arguments)]
pub fn project_layout(
    anchor_left: f64,
    anchor_top: f64,
    anchor_width: f64,
    anchor_height: f64,
    pop_width: f64,
    pop_height: f64,
    list_height: f64,
    viewport_width: f64,
    viewport_height: f64,
) -> PickerLayout {
    let chrome = pop_height - list_height;
    let want = list_height.min(320.0);
    let room_below = viewport_height - anchor_top - anchor_height - 16.0;
    let room_above = anchor_top - 16.0;
    let below = room_below >= (want + chrome).min(260.0) || room_below >= room_above;
    let max_height = 96.0_f64.max(want.min((if below { room_below } else { room_above }) - chrome));
    let left = (anchor_left + anchor_width / 2.0 - pop_width / 2.0)
        .max(MENU_MARGIN)
        .min(viewport_width - pop_width - MENU_MARGIN);
    let top = if below {
        anchor_top + anchor_height + MENU_GAP
    } else {
        (anchor_top - pop_height - MENU_GAP).max(MENU_MARGIN)
    };
    PickerLayout {
        left,
        top,
        below,
        max_height,
        origin_x: (anchor_left + anchor_width / 2.0 - left).clamp(0.0, pop_width),
    }
}

/// The model picker's menu and its bounded list, anchored by its right edge.
#[allow(clippy::too_many_arguments)]
pub fn model_layout(
    anchor_left: f64,
    anchor_top: f64,
    anchor_width: f64,
    anchor_height: f64,
    pop_width: f64,
    pop_height: f64,
    list_height: f64,
    viewport_width: f64,
    viewport_height: f64,
) -> PickerLayout {
    let layout = menu_layout(
        anchor_left,
        anchor_top,
        anchor_width,
        anchor_height,
        pop_width,
        pop_height,
        viewport_width,
        viewport_height,
    );
    let room = anchor_top.max(viewport_height - anchor_top - anchor_height) - 16.0;
    let max_height = 120.0_f64.max(340.0_f64.min(room - (pop_height - list_height)));
    PickerLayout {
        left: layout.left,
        top: layout.top,
        below: layout.below,
        max_height,
        origin_x: layout.origin_x,
    }
}

/// What a key does in an open menu. `kind` is `focus`, `typed`, or `none`; `typed` also updates the
/// type-ahead prefix, and `index` is the item to focus (`-1` when nothing matched).
#[derive(Debug, Clone, PartialEq)]
pub struct MenuKey {
    pub kind: &'static str,
    pub index: i32,
    pub prefix: String,
}

/// Arrow/Home/End movement, and the prefix search the page uses for typed letters.
pub fn menu_key(
    key: &str,
    current: i32,
    labels: &[String],
    prefix: &str,
    elapsed_ms: f64,
) -> MenuKey {
    let count = labels.len() as i32;
    if count == 0 {
        return MenuKey {
            kind: "none",
            index: -1,
            prefix: prefix.to_owned(),
        };
    }
    if matches!(key, "ArrowDown" | "ArrowUp" | "Home" | "End") {
        let index = match key {
            "Home" => 0,
            "End" => count - 1,
            "ArrowDown" => (current + 1).rem_euclid(count),
            _ => {
                let from = if current < 0 { count } else { current };
                (from - 1).rem_euclid(count)
            }
        };
        return MenuKey {
            kind: "focus",
            index,
            prefix: prefix.to_owned(),
        };
    }
    let Some(letter) = key
        .chars()
        .next()
        .filter(|_| key.chars().count() == 1 && !key.trim().is_empty())
    else {
        return MenuKey {
            kind: "none",
            index: -1,
            prefix: prefix.to_owned(),
        };
    };
    let letter = letter.to_lowercase().to_string();
    let mut next = if elapsed_ms < 700.0 {
        format!("{prefix}{letter}")
    } else {
        letter.clone()
    };
    if next.chars().all(|c| c.to_string() == letter) {
        next = letter.clone();
    }
    let start = (current + 1).rem_euclid(count);
    for step in 0..count {
        let index = (start + step).rem_euclid(count);
        if labels[index as usize]
            .trim()
            .to_lowercase()
            .starts_with(&next)
        {
            return MenuKey {
                kind: "typed",
                index,
                prefix: next,
            };
        }
    }
    MenuKey {
        kind: "typed",
        index: -1,
        prefix: next,
    }
}

/// How an already-open dialog reacts to another open: replace it, stack over settings, or open normally.
pub fn dialog_mode(open: bool, settings: bool, incoming_settings: bool) -> &'static str {
    if open && settings && !incoming_settings {
        "stacked"
    } else if open {
        "replace"
    } else {
        "open"
    }
}

/// A pointer press is outside a dialog when it is on the backdrop. A picture dialog also dismisses on
/// empty space, but not on its own controls.
#[allow(clippy::too_many_arguments)]
pub fn dialog_outside(
    picture: bool,
    target_is_box: bool,
    target_in_control: bool,
    x: f64,
    y: f64,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
) -> bool {
    if picture {
        return !target_in_control;
    }
    target_is_box && (x < left || x > right || y < top || y > bottom)
}

/// A real dismissal is a short press that ends outside, not a drag that happens to end there.
pub fn dialog_drag_dismiss(
    down_id: i32,
    up_id: i32,
    down_x: f64,
    down_y: f64,
    x: f64,
    y: f64,
    outside: bool,
) -> bool {
    down_id == up_id && outside && (x - down_x).hypot(y - down_y) < 6.0
}

/// Start offsets, in UTF-16 units, of non-overlapping case-insensitive matches of `query` in `text`.
pub fn find_starts(text: &str, query: &str) -> Vec<u32> {
    if query.is_empty() {
        return Vec::new();
    }
    let hay: Vec<u16> = text.to_lowercase().encode_utf16().collect();
    let needle: Vec<u16> = query.to_lowercase().encode_utf16().collect();
    if needle.is_empty() || needle.len() > hay.len() {
        return Vec::new();
    }
    let mut starts = Vec::new();
    let mut at = 0;
    while at + needle.len() <= hay.len() {
        if hay[at..at + needle.len()] == needle[..] {
            starts.push(at as u32);
            at += needle.len();
        } else {
            at += 1;
        }
    }
    starts
}

/// The next match, wrapping in both directions; `-1` when there is none.
pub fn find_step(at: i32, total: usize, by: i32) -> i32 {
    if total == 0 {
        return -1;
    }
    let total = total as i64;
    ((at as i64 + by as i64).rem_euclid(total)) as i32
}

/// The find bar's position label.
pub fn find_label(query: &str, at: i32, total: usize) -> String {
    if query.is_empty() {
        String::new()
    } else if total == 0 {
        "none".to_owned()
    } else {
        format!("{} of {}", at + 1, total)
    }
}

/// The quick switcher's status line.
pub fn palette_status(empty: bool) -> &'static str {
    if empty {
        "No matches"
    } else {
        "↑ ↓ to choose · Enter to open · Esc to close"
    }
}

fn row_text(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn row_updated(row: &Value) -> f64 {
    row.get("updated").and_then(Value::as_f64).unwrap_or(0.0)
}

fn project_detail(overview: Option<&Value>, path: &str) -> String {
    let home = overview
        .and_then(|overview| overview.get("home"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !home.is_empty() && path.starts_with(home) {
        format!("~{}", &path[home.len()..])
    } else {
        path.to_owned()
    }
}

fn archive_count(overview: Option<&Value>) -> Option<String> {
    let archived = overview?.get("no_project")?.get("archived")?;
    let count = archived.as_f64().unwrap_or(0.0);
    (count != 0.0).then(|| archived.to_string())
}

/// The quick switcher's rows, grouped and ordered as the page draws them. `found` is the server's
/// response to the typed query; without it the overview's sessions and projects are matched here.
pub fn palette_plan(
    overview: Option<&Value>,
    found: Option<&Value>,
    query: &str,
    workbench: &[Value],
    commands: &Value,
    mod_key: &str,
) -> Value {
    let needle = query.trim().to_lowercase();
    let matches = |text: &str| text.to_lowercase().contains(&needle);
    let mut sessions: Vec<Value> = match found {
        Some(found) => found
            .get("hits")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        None => {
            let mut all = Vec::new();
            if let Some(overview) = overview {
                let mut groups = Vec::new();
                if let Some(group) = overview.get("no_project") {
                    groups.push(group);
                }
                if let Some(projects) = overview.get("projects").and_then(Value::as_array) {
                    groups.extend(projects.iter());
                }
                for group in groups {
                    if let Some(rows) = group.get("sessions").and_then(Value::as_array) {
                        all.extend(rows.iter().cloned());
                    }
                }
            }
            all.sort_by(|left, right| {
                row_updated(right)
                    .partial_cmp(&row_updated(left))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            all.retain(|session| matches(&row_text(session, "title")));
            all
        }
    };
    sessions.truncate(40);
    let session_rows: Vec<Value> = sessions
        .iter()
        .map(|session| {
            let title = row_text(session, "title");
            let project = row_text(session, "project");
            json!({
                "label": if title.is_empty() { "(no title)" } else { title.as_str() },
                "detail": if project.is_empty() { "No project" } else { project.as_str() },
                "hint": "",
                "kind": "session",
                "value": row_text(session, "id"),
            })
        })
        .collect();

    let mut projects: Vec<Value> = match found {
        Some(found) => found
            .get("projects")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        None => overview
            .and_then(|overview| overview.get("projects"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|project| matches(&row_text(project, "name")))
            .collect(),
    };
    projects.retain(|project| {
        !project
            .get("missing")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    });
    projects.truncate(20);
    let project_rows: Vec<Value> = projects
        .iter()
        .map(|project| {
            let path = row_text(project, "path");
            json!({
                "label": row_text(project, "name"),
                "detail": project_detail(overview, &path),
                "hint": "",
                "kind": "project",
                "value": path,
            })
        })
        .collect();

    let mut actions = Vec::new();
    if matches("Filter sessions") {
        actions.push(json!({
            "label": "Filter sessions", "detail": "Search in the sidebar",
            "hint": "", "kind": "filter", "value": "",
        }));
    }
    if let Some(archived) = archive_count(overview)
        && matches("Archived conversations")
    {
        actions.push(json!({
            "label": "Archived conversations", "detail": archived,
            "hint": "", "kind": "archived", "value": "",
        }));
    }
    if matches("New conversation Start without a project") {
        actions.push(json!({
            "label": "New conversation", "detail": "Start without a project",
            "hint": "", "kind": "new", "value": "",
        }));
    }
    for (index, action) in workbench.iter().enumerate() {
        let label = row_text(action, "label");
        let detail = row_text(action, "detail");
        if matches(&format!("{label} {detail}")) {
            actions.push(json!({
                "label": label, "detail": detail, "hint": "",
                "kind": "workbench", "value": index,
            }));
        }
    }
    if let Some(list) = commands.as_array() {
        for command in list {
            let Some(pair) = command.as_array() else {
                continue;
            };
            let name = pair.first().and_then(Value::as_str).unwrap_or("");
            let detail = pair.get(1).and_then(Value::as_str).unwrap_or("");
            if matches(&format!("{name} {detail}")) {
                actions.push(json!({
                    "label": name, "detail": detail,
                    "hint": if name == "/new" { format!("{mod_key}N") } else { String::new() },
                    "kind": "command", "value": name,
                }));
            }
        }
    }

    let groups: Vec<Value> = [
        ("Sessions", session_rows),
        ("Projects", project_rows),
        ("Actions", actions),
    ]
    .into_iter()
    .filter(|(_, rows)| !rows.is_empty())
    .map(|(title, rows)| json!({"title": title, "items": rows}))
    .collect();
    json!({"groups": groups})
}

/// What the page's general keydown handler does for a key, before it looks at the page's own state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    ClearSession,
    Palette,
    Settings,
    Sidebar,
    Help,
    Rename,
    None,
}

/// A modified key, as the page routes it. Escape and typing are page-state decisions and stay out.
pub fn shortcut(key: &str, code: &str, meta: bool, ctrl: bool, alt: bool, shift: bool) -> Shortcut {
    let mod_key = meta || ctrl;
    let lower = key.to_lowercase();
    if mod_key && ((lower == "n" && !shift) || (lower == "o" && shift)) {
        Shortcut::ClearSession
    } else if mod_key && lower == "k" {
        Shortcut::Palette
    } else if mod_key && key == "," {
        Shortcut::Settings
    } else if mod_key && lower == "b" && !shift && !alt {
        Shortcut::Sidebar
    } else if mod_key && (key == "/" || code == "Slash") {
        Shortcut::Help
    } else if key == "F2" {
        Shortcut::Rename
    } else {
        Shortcut::None
    }
}

/// What the find shortcuts do: open the bar, or step through its matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindShortcut {
    Open,
    Step(i32),
    None,
}

/// `⌘F` opens find in the desktop app only (a browser has its own); `⌘G` steps while it is open.
pub fn find_shortcut(
    key: &str,
    meta: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    desktop: bool,
    find_open: bool,
) -> FindShortcut {
    if !(meta || ctrl) || alt {
        return FindShortcut::None;
    }
    match key.to_lowercase().as_str() {
        "f" if !shift && desktop => FindShortcut::Open,
        "g" if find_open => FindShortcut::Step(if shift { -1 } else { 1 }),
        _ => FindShortcut::None,
    }
}

/// A file the page opens as an image without asking the server first.
pub fn preview_path_is_image(path: &str) -> bool {
    let extension = path.rsplit('.').next().unwrap_or("").to_lowercase();
    matches!(extension.as_str(), "png" | "jpeg" | "jpg" | "gif" | "webp")
}

fn text(value: Option<&Value>, key: &str) -> String {
    value
        .and_then(|value| value.get(key))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn flag(value: Option<&Value>, key: &str) -> bool {
    value
        .and_then(|value| value.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn size_label(n: u64) -> String {
    if n < 1000 {
        format!("{n} B")
    } else if n < 1_000_000 {
        format!("{:.1} KB", n as f64 / 1000.0)
    } else {
        format!("{:.1} MB", n as f64 / 1_000_000.0)
    }
}

/// The branch, labels and actions the page draws for one file preview. `data` is the server's
/// preview payload, `info` its linked-file metadata.
pub fn preview_plan(
    data: Option<&Value>,
    source: bool,
    loading: bool,
    error: &str,
    info: Option<&Value>,
    pdf_controls: bool,
) -> Value {
    let name = text(data, "name");
    let path = if text(info, "path").is_empty() {
        text(data, "path")
    } else {
        text(info, "path")
    };
    let file_name = if name.is_empty() {
        path.rsplit('/').next().unwrap_or("").to_owned()
    } else {
        name.clone()
    };
    let parent = path
        .rsplit_once('/')
        .map(|(parent, _)| parent.rsplit('/').next().unwrap_or(parent).to_owned())
        .unwrap_or_default();
    let mut actions = Vec::new();
    if flag(info, "can_browse") {
        actions.push(json!({"action": "browser", "label": "Open in browser"}));
    } else if flag(info, "can_open") {
        actions.push(json!({"action": "open", "label": "Open with default app"}));
    }
    if info.is_some() {
        actions.push(json!({"action": "download", "label": "Download"}));
    }
    let mode = if matches!(text(data, "kind").as_str(), "html" | "text")
        && (text(data, "kind") == "html"
            || file_name.to_lowercase().ends_with(".md")
            || file_name.to_lowercase().ends_with(".markdown"))
    {
        let language = if text(data, "kind") == "html" {
            "HTML"
        } else {
            "Markdown"
        };
        Some(json!({
            "label": if source { "Rendered" } else { "Source" },
            "aria": if source { format!("Show rendered {language}") } else { format!("Show {language} source") },
        }))
    } else {
        None
    };
    let (view, markdown) = if loading {
        ("loading", false)
    } else if !error.is_empty() {
        ("error", false)
    } else if data.is_none() {
        ("source", false)
    } else {
        match text(data, "kind").as_str() {
            "image" => ("image", false),
            "html" if !source => ("html", false),
            "pdf" => ("pdf", false),
            "csv" => ("csv", false),
            "text"
                if (file_name.to_lowercase().ends_with(".md")
                    || file_name.to_lowercase().ends_with(".markdown"))
                    && !source =>
            {
                ("markdown", true)
            }
            _ => ("source", false),
        }
    };
    let size = data
        .and_then(|data| data.get("size"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let read_only = if matches!(view, "markdown" | "source") {
        format!("Read only · {}", size_label(size))
    } else {
        String::new()
    };
    json!({
        "view": view,
        "markdown": markdown,
        "name": file_name,
        "path": path,
        "breadcrumb": {"parent": parent, "name": file_name},
        "read_only": read_only,
        "csv_note": "Read only · first 1,000 rows / 100 columns",
        "csv_more": data.and_then(|data| data.get("cut")).and_then(Value::as_bool).unwrap_or(false),
        "mode": mode,
        "pdf_controls": pdf_controls,
        "pdf_controls_label": if pdf_controls { "Hide PDF controls" } else { "Show PDF controls" },
        "actions": actions,
        "error": error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_prefers_below_then_flips_and_clamps() {
        let below = menu_layout(100.0, 100.0, 40.0, 20.0, 200.0, 120.0, 800.0, 600.0);
        assert!(below.below);
        assert_eq!(below.top, 126.0);
        assert_eq!(below.left, 8.0);
        let above = menu_layout(700.0, 500.0, 20.0, 20.0, 200.0, 120.0, 800.0, 600.0);
        assert!(!above.below);
        assert_eq!(above.top, 374.0);
        assert_eq!(above.left, 520.0);
    }

    #[test]
    fn menu_keys_wrap_and_type_ahead_matches_labels() {
        let labels = vec!["Alpha".to_owned(), "Beta".to_owned(), "Copy".to_owned()];
        assert_eq!(menu_key("ArrowDown", 2, &labels, "", 0.0).index, 0);
        assert_eq!(menu_key("ArrowUp", -1, &labels, "", 0.0).index, 2);
        let typed = menu_key("b", 0, &labels, "", 0.0);
        assert_eq!(
            (typed.kind, typed.index, typed.prefix.as_str()),
            ("typed", 1, "b")
        );
        let repeat = menu_key("c", 2, &labels, "c", 100.0);
        assert_eq!(repeat.index, 2);
        assert_eq!(menu_key("Tab", 0, &labels, "", 0.0).kind, "none");
    }

    #[test]
    fn dialogs_replace_or_stack_and_require_a_short_outside_press() {
        assert_eq!(dialog_mode(true, true, false), "stacked");
        assert_eq!(dialog_mode(true, false, false), "replace");
        assert_eq!(dialog_mode(false, false, false), "open");
        assert!(dialog_outside(
            false, true, false, 1.0, 1.0, 10.0, 10.0, 20.0, 20.0
        ));
        assert!(!dialog_outside(
            false, true, false, 15.0, 15.0, 10.0, 10.0, 20.0, 20.0
        ));
        assert!(dialog_drag_dismiss(1, 1, 2.0, 2.0, 4.0, 4.0, true));
        assert!(!dialog_drag_dismiss(1, 2, 2.0, 2.0, 4.0, 4.0, true));
    }

    #[test]
    fn find_is_case_insensitive_non_overlapping_and_wraps() {
        assert_eq!(find_starts("Aa aA a", "aa"), vec![0, 3]);
        assert_eq!(find_starts("abc", ""), Vec::<u32>::new());
        assert_eq!(find_step(2, 3, 1), 0);
        assert_eq!(find_step(0, 3, -1), 2);
        assert_eq!(find_label("x", 1, 3), "2 of 3");
        assert_eq!(find_label("", 0, 0), "");
    }

    #[test]
    fn pickers_bound_their_list_and_stay_centered() {
        let project = project_layout(100.0, 100.0, 40.0, 20.0, 240.0, 300.0, 240.0, 800.0, 600.0);
        assert!(project.below);
        assert_eq!(project.left, 8.0);
        assert_eq!(project.max_height, 240.0);
        let model = model_layout(700.0, 100.0, 40.0, 20.0, 220.0, 300.0, 200.0, 800.0, 600.0);
        assert!(model.below);
        assert_eq!(model.left, 520.0);
        assert_eq!(model.max_height, 340.0);
    }

    #[test]
    fn palette_orders_sessions_projects_and_actions() {
        let overview = json!({
            "home": "/home/me",
            "no_project": {"archived": 2, "sessions": [
                {"id": "old", "title": "Older", "project": "No project", "updated": 10.0},
                {"id": "new", "title": "Newer", "project": "No project", "updated": 20.0},
            ]},
            "projects": [
                {"path": "/home/me/work/app", "name": "app", "sessions": [
                    {"id": "deep", "title": "Deep work", "project": "app", "updated": 30.0},
                ]},
                {"path": "/srv/missing", "name": "missing", "missing": true, "sessions": []},
                {"path": "/elsewhere/lib", "name": "lib", "sessions": []},
            ],
        });
        let commands = json!([
            ["/new", "start a new session"],
            ["/help", "keys and commands"]
        ]);
        let workbench = vec![json!({"label": "Files", "detail": "Browse the folder"})];
        let plan = palette_plan(Some(&overview), None, "", &workbench, &commands, "⌘");
        let groups = plan["groups"].as_array().expect("groups");
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0]["title"], "Sessions");
        let sessions = groups[0]["items"].as_array().expect("sessions");
        assert_eq!(sessions.len(), 3, "the newest session comes first");
        assert_eq!(sessions[0]["label"], "Deep work");
        assert_eq!(sessions[0]["detail"], "app");
        assert_eq!(sessions[0]["value"], "deep");
        assert_eq!(sessions[2]["label"], "Older");
        let projects = groups[1]["items"].as_array().expect("projects");
        assert_eq!(projects.len(), 2, "a missing project is not offered");
        assert_eq!(projects[0]["detail"], "~/work/app");
        assert_eq!(projects[1]["detail"], "/elsewhere/lib");
        let actions = groups[2]["items"].as_array().expect("actions");
        let labels: Vec<&str> = actions
            .iter()
            .filter_map(|row| row["label"].as_str())
            .collect();
        assert_eq!(
            labels,
            [
                "Filter sessions",
                "Archived conversations",
                "New conversation",
                "Files",
                "/new",
                "/help"
            ]
        );
        assert_eq!(actions[1]["detail"], "2");
        assert_eq!(actions[4]["hint"], "⌘N");
        assert_eq!(actions[5]["hint"], "");
        assert_eq!(actions[3]["kind"], "workbench");
        assert_eq!(actions[3]["value"], 0);
        assert_eq!(actions[4]["kind"], "command");

        let filtered = palette_plan(Some(&overview), None, "deep", &workbench, &commands, "⌘");
        assert_eq!(filtered["groups"].as_array().expect("groups").len(), 1);
        assert_eq!(filtered["groups"][0]["items"][0]["value"], "deep");

        let found = json!({
            "hits": [{"id": "hit", "title": "Found line", "project": "app", "updated": 1.0}],
            "projects": [{"path": "/elsewhere/lib", "name": "lib"}],
        });
        let searched = palette_plan(
            Some(&overview),
            Some(&found),
            "ignored",
            &[],
            &json!([]),
            "⌘",
        );
        let groups = searched["groups"].as_array().expect("groups");
        assert_eq!(groups[0]["items"][0]["label"], "Found line");
        assert_eq!(groups[1]["items"][0]["label"], "lib");
        assert_eq!(groups.len(), 2, "the search response drives both lists");

        let empty = palette_plan(None, None, "", &[], &json!([]), "⌘");
        let groups = empty["groups"].as_array().expect("groups");
        assert_eq!(
            groups.len(),
            1,
            "nothing to list but the page's own actions"
        );
        assert_eq!(groups[0]["title"], "Actions");
        assert_eq!(groups[0]["items"].as_array().expect("items").len(), 2);
        assert_eq!(palette_status(true), "No matches");
        assert_eq!(
            palette_status(false),
            "↑ ↓ to choose · Enter to open · Esc to close"
        );
    }

    #[test]
    fn shortcuts_keep_their_conditions() {
        use Shortcut::*;
        assert_eq!(
            shortcut("n", "KeyN", false, true, false, false),
            ClearSession
        );
        assert_eq!(
            shortcut("N", "KeyN", true, false, false, false),
            ClearSession
        );
        assert_eq!(shortcut("n", "KeyN", false, true, false, true), None);
        assert_eq!(
            shortcut("o", "KeyO", true, false, false, true),
            ClearSession
        );
        assert_eq!(shortcut("k", "KeyK", false, true, false, false), Palette);
        assert_eq!(shortcut(",", "Comma", true, false, false, false), Settings);
        assert_eq!(shortcut("b", "KeyB", true, false, false, false), Sidebar);
        assert_eq!(shortcut("b", "KeyB", true, false, false, true), None);
        assert_eq!(shortcut("b", "KeyB", true, false, true, false), None);
        assert_eq!(shortcut("/", "Slash", true, false, false, false), Help);
        assert_eq!(shortcut("F2", "F2", false, false, false, false), Rename);
        assert_eq!(shortcut("k", "KeyK", false, false, false, false), None);
    }

    #[test]
    fn find_shortcuts_need_the_modifier_and_their_own_state() {
        use FindShortcut::*;
        assert_eq!(
            find_shortcut("f", true, false, false, false, true, false),
            Open
        );
        assert_eq!(
            find_shortcut("f", false, true, false, false, false, false),
            None,
            "a browser has its own find"
        );
        assert_eq!(
            find_shortcut("g", true, false, false, false, true, true),
            Step(1)
        );
        assert_eq!(
            find_shortcut("G", false, true, false, true, true, true),
            Step(-1)
        );
        assert_eq!(
            find_shortcut("g", true, false, false, false, true, false),
            None
        );
        assert_eq!(
            find_shortcut("f", true, false, true, false, true, false),
            None
        );
    }

    #[test]
    fn preview_plan_chooses_the_document_branch_and_labels() {
        let data = json!({"kind": "text", "name": "notes.md", "path": "/p/notes.md", "size": 1200});
        let plan = preview_plan(Some(&data), false, false, "", None, false);
        assert_eq!(plan["view"], "markdown");
        assert_eq!(plan["read_only"], "Read only · 1.2 KB");
        assert_eq!(plan["mode"]["label"], "Source");
        assert_eq!(plan["breadcrumb"]["name"], "notes.md");
        let source = preview_plan(Some(&data), true, false, "", None, false);
        assert_eq!(source["view"], "source");
        assert_eq!(source["mode"]["label"], "Rendered");
        assert!(preview_path_is_image("/p/a.PNG"));
        assert!(!preview_path_is_image("/p/a.txt"));
    }
}
