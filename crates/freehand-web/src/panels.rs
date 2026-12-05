//! The project panels' decisions, ported from `src/freehand/web/panels.js`: where the header's tools
//! act, the branch chip and its Git summary, the Git action dialogs and the side panel's tabs.
//!
//! Only decisions live here. The page's state (`view`), HTTP, dialogs and the pty stay with the
//! browser; [`crate::panels_wasm`] owns the DOM and closures that use these rules.

use serde::{Deserialize, Serialize};

/// One pull request as the Git summary reports it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct PullRequest {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub state: String,
}

/// The one action the header offers for the branch.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct QuickAction {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub hint: Option<String>,
}

/// `GET /api/workbench/git-summary`. A folder that is not a repository is `{"repo": false}`, so
/// every repository field keeps its serde default.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Summary {
    #[serde(default)]
    pub repo: bool,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub changes: usize,
    #[serde(default)]
    pub upstream: String,
    #[serde(default)]
    pub changed: Vec<String>,
    #[serde(default)]
    pub ahead: u64,
    #[serde(default)]
    pub behind: u64,
    #[serde(default)]
    pub remote: String,
    #[serde(default, rename = "default")]
    pub default_branch: String,
    #[serde(default)]
    pub web: Option<String>,
    #[serde(default)]
    pub worktree: bool,
    #[serde(default)]
    pub main: String,
    #[serde(default)]
    pub gh: bool,
    #[serde(default)]
    pub branches: Vec<String>,
    #[serde(default)]
    pub pr: Option<PullRequest>,
    #[serde(default)]
    pub quick: QuickAction,
}

impl Summary {
    /// The upstream branch, else `remote/branch`, as the dialogs name the destination.
    pub fn target(&self) -> String {
        if !self.upstream.is_empty() {
            return self.upstream.clone();
        }
        if self.remote.is_empty() {
            return String::new();
        }
        format!("{}/{}", self.remote, self.branch)
    }

    /// A pull request's open address, when the summary has one.
    pub fn pull_request_url(&self) -> Option<&str> {
        self.pr
            .as_ref()
            .map(|pr| pr.url.as_str())
            .filter(|url| !url.is_empty())
    }
}

/// The worktree a new conversation may start in, chosen in the branch menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewWorktree {
    pub branch: String,
    pub base: String,
}

/// Where the header's tools act: the open conversation, else the project before one exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Session(String),
    Folder(String),
}

impl Place {
    pub fn session(&self) -> Option<&str> {
        match self {
            Place::Session(id) => Some(id),
            Place::Folder(_) => None,
        }
    }

    pub fn folder(&self) -> Option<&str> {
        match self {
            Place::Folder(path) => Some(path),
            Place::Session(_) => None,
        }
    }

    /// The key that tells two places apart while refreshing.
    pub fn key(&self) -> String {
        match self {
            Place::Session(id) => format!("s:{id}"),
            Place::Folder(path) => format!("f:{path}"),
        }
    }
}

pub fn place(session: Option<&str>, cwd: Option<&str>) -> Option<Place> {
    session
        .filter(|id| !id.is_empty())
        .map(|id| Place::Session(id.to_owned()))
        .or_else(|| {
            cwd.filter(|path| !path.is_empty())
                .map(|path| Place::Folder(path.to_owned()))
        })
}

/// The refresh stale-request tokens: a late answer may only apply to the request that is still current.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SummaryTicket {
    request: u64,
    scripts_revision: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SummarySync {
    request: u64,
    scripts_revision: u64,
}

impl SummarySync {
    pub fn begin(&mut self) -> SummaryTicket {
        self.request += 1;
        SummaryTicket {
            request: self.request,
            scripts_revision: self.scripts_revision,
        }
    }

    pub fn accept(&self, ticket: SummaryTicket) -> bool {
        ticket.request == self.request
    }

    /// Scripts saved through the menu must survive a refresh that started before the save.
    pub fn accept_scripts(&self, ticket: SummaryTicket) -> bool {
        ticket.scripts_revision == self.scripts_revision
    }

    pub fn saved_scripts(&mut self) {
        self.scripts_revision += 1;
    }
}

/// The header's panel toggle title.
pub fn panel_toggle_title(open: bool, chinese: bool, shift: &str) -> String {
    let what = match (open, chinese) {
        (true, false) => "Hide the side panel",
        (true, true) => "隐藏侧边面板",
        (false, false) => "Show the side panel: changes, files, Git, preview",
        (false, true) => "显示侧边面板：改动、文件、Git、预览",
    };
    format!("{what} ({shift})")
}

/// The menu row that opens or hides the terminal dock.
pub fn terminal_row_label(hidden: bool, chinese: bool) -> &'static str {
    match (hidden, chinese) {
        (true, false) => "Terminal",
        (true, true) => "终端",
        (false, false) => "Hide terminal",
        (false, true) => "隐藏终端",
    }
}

/// The branch chip's visible label, without the worktree hint.
pub fn branch_label(
    summary: &Summary,
    next: Option<&NewWorktree>,
    chinese: bool,
) -> Option<String> {
    if !summary.repo {
        return None;
    }
    if let Some(next) = next {
        let new = if chinese {
            "新工作树"
        } else {
            "New worktree"
        };
        return Some(format!("{new} · {}", next.branch));
    }
    let branch = if summary.branch.is_empty() {
        if chinese { "游离 HEAD" } else { "detached" }
    } else {
        &summary.branch
    };
    if summary.worktree {
        let mark = if chinese { "工作树" } else { "worktree" };
        Some(format!("{branch} · {mark}"))
    } else {
        Some(branch.to_owned())
    }
}

/// The branch chip's tooltip.
pub fn branch_title(
    summary: &Summary,
    next: Option<&NewWorktree>,
    main_short: &str,
    chinese: bool,
) -> String {
    if let Some(next) = next {
        let base = if next.base.is_empty() {
            &summary.branch
        } else {
            &next.base
        };
        return match chinese {
            false => format!(
                "The conversation starts in a new folder on branch {}, from {base}",
                next.branch
            ),
            true => format!("会话将在新目录中开始，分支 {}，基于 {base}", next.branch),
        };
    }
    if summary.worktree {
        return match chinese {
            false => format!("A worktree of {main_short}"),
            true => format!("{main_short} 的工作树"),
        };
    }
    if chinese {
        "当前工作所在分支".to_owned()
    } else {
        "The branch the work is on".to_owned()
    }
}

/// What a Git action will do, for the commit message's hint and the quick action's tooltip.
pub fn describe(summary: &Summary, action: &str, chinese: bool) -> String {
    let to = summary.target();

    match (action, chinese) {
        ("commit", false) => {
            format!(
                "Commit all {} changed files on {}",
                summary.changes, summary.branch
            )
        }
        ("commit", true) => format!(
            "提交 {} 上全部 {} 个改动文件",
            summary.branch, summary.changes
        ),
        ("commit-push", false) => format!("Commit all changes and push to {to}"),
        ("commit-push", true) => format!("提交全部改动并推送到 {to}"),
        ("commit-push-pr", false) => format!(
            "Commit, push to {to} and open a pull request into {}",
            summary.default_branch
        ),
        ("commit-push-pr", true) => {
            format!("提交、推送到 {to}，并向 {} 发起 PR", summary.default_branch)
        }
        ("push", false) => format!("Push {} commits to {to}", summary.ahead),
        ("push", true) => format!("推送 {} 个提交到 {to}", summary.ahead),
        ("push-pr", false) => format!(
            "Push and open a pull request into {}",
            summary.default_branch
        ),
        ("push-pr", true) => format!("推送并向 {} 发起 PR", summary.default_branch),
        ("pr", false) => format!("Open a pull request into {}", summary.default_branch),
        ("pr", true) => format!("向 {} 发起 PR", summary.default_branch),
        ("pull", false) => format!("Pull {} commits from {to}", summary.behind),
        ("pull", true) => format!("从 {to} 拉取 {} 个提交", summary.behind),
        ("view-pr", _) => summary.pull_request_url().unwrap_or("").to_owned(),
        _ => String::new(),
    }
}

/// The quick action's visible Chinese label, for the labels the Git summary uses.
pub fn quick_label(label: &str, chinese: bool) -> String {
    if !chinese {
        return label.to_owned();
    }
    match label {
        "Commit" => "提交",
        "Commit & push" => "提交并推送",
        "Commit, push & PR" => "提交、推送并开 PR",
        "Push" => "推送",
        "Push & create PR" => "推送并创建 PR",
        "Pull" => "拉取",
        "View PR" => "查看 PR",
        "Create PR" => "创建 PR",
        "Sync" => "同步",
        "Up to date" => "已是最新",
        other => other,
    }
    .to_owned()
}

/// The commit dialog's starting message: the conversation's title, else the files it touches.
pub fn commit_title(state_title: &str, changed: &[String], changes: usize) -> String {
    if !state_title.is_empty() {
        return state_title.to_owned();
    }
    let names: Vec<&str> = changed
        .iter()
        .map(|path| path.rsplit('/').next().unwrap_or(path.as_str()))
        .collect();
    if names.is_empty() {
        return String::new();
    }
    let mut title = format!(
        "Update {}",
        names.iter().take(3).copied().collect::<Vec<_>>().join(", ")
    );
    if changes > 3 {
        title.push_str(&format!(" and {} more", changes - 3));
    }
    title
}

/// The editor row's label in the workspace menu.
pub fn editor_label(editor: &str, chinese: bool) -> String {
    let name = match editor {
        "cursor" => "Cursor",
        "windsurf" => "Windsurf",
        "zed" => "Zed",
        _ => "VS Code",
    };
    match chinese {
        false => format!("Open in {name}"),
        true => format!("在 {name} 中打开"),
    }
}

/// The tab the side panel marks as current, given the drawer's kind. `None` means the strip is hidden.
pub fn active_panel_tab(kind: Option<&str>, selected: &str) -> Option<String> {
    match kind {
        Some("workbench") => Some(selected.to_owned()),
        Some("files") => None,
        Some(other) => Some(other.to_owned()),
        None => None,
    }
}

pub fn is_panel_tab(key: &str) -> bool {
    crate::navigation::PANEL_TABS
        .iter()
        .any(|tab| tab.key == key)
}

/// The new branch name suggested from the composer's text.
pub fn suggest_branch(input: &str, date: &str) -> String {
    crate::workbench_files::suggest_branch(input, date)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary() -> Summary {
        Summary {
            repo: true,
            branch: "feature/panels".to_owned(),
            changes: 4,
            changed: vec![
                "src/one.rs".to_owned(),
                "src/two.rs".to_owned(),
                "src/three.rs".to_owned(),
                "notes/four.md".to_owned(),
            ],
            upstream: "origin/feature/panels".to_owned(),
            remote: "origin".to_owned(),
            default_branch: "main".to_owned(),
            ahead: 2,
            behind: 1,
            main: "/work/main".to_owned(),
            ..Summary::default()
        }
    }

    #[test]
    fn places_prefer_the_open_conversation_and_keep_distinct_keys() {
        assert_eq!(
            place(Some("s1"), Some("/work")),
            Some(Place::Session("s1".to_owned()))
        );
        assert_eq!(
            place(None, Some("/work")),
            Some(Place::Folder("/work".to_owned()))
        );
        assert_eq!(place(Some(""), Some("")), None);
        assert_eq!(Place::Session("s1".to_owned()).key(), "s:s1");
        assert_eq!(Place::Folder("/work".to_owned()).key(), "f:/work");
    }

    #[test]
    fn late_summary_answers_and_old_script_copies_are_dropped() {
        let mut sync = SummarySync::default();
        let first = sync.begin();
        let second = sync.begin();
        assert!(!sync.accept(first));
        assert!(sync.accept(second));
        let before_save = sync.begin();
        sync.saved_scripts();
        assert!(!sync.accept_scripts(before_save));
        let third = sync.begin();
        assert!(sync.accept(third));
    }

    #[test]
    fn branch_chip_names_the_branch_worktree_and_new_worktree() {
        let mut summary = summary();
        assert_eq!(
            branch_label(&summary, None, false).as_deref(),
            Some("feature/panels")
        );
        assert_eq!(
            branch_title(&summary, None, "/work/main", false),
            "The branch the work is on"
        );
        summary.worktree = true;
        assert_eq!(
            branch_label(&summary, None, false).as_deref(),
            Some("feature/panels · worktree")
        );
        assert_eq!(
            branch_title(&summary, None, "/work/main", false),
            "A worktree of /work/main"
        );
        let next = NewWorktree {
            branch: "freehand/fix".to_owned(),
            base: "main".to_owned(),
        };
        assert_eq!(
            branch_label(&summary, Some(&next), false).as_deref(),
            Some("New worktree · freehand/fix")
        );
        assert_eq!(
            branch_title(&summary, Some(&next), "/work/main", true),
            "会话将在新目录中开始，分支 freehand/fix，基于 main"
        );
        summary.repo = false;
        assert_eq!(branch_label(&summary, None, false), None);
    }

    #[test]
    fn git_descriptions_match_the_buttons_they_answer() {
        let summary = summary();
        assert_eq!(
            describe(&summary, "commit", false),
            "Commit all 4 changed files on feature/panels"
        );
        assert_eq!(
            describe(&summary, "commit-push", true),
            "提交全部改动并推送到 origin/feature/panels"
        );
        assert_eq!(
            describe(&summary, "pull", false),
            "Pull 1 commits from origin/feature/panels"
        );
        assert_eq!(describe(&summary, "unknown", false), "");
        assert_eq!(quick_label("Commit & push", true), "提交并推送");
        assert_eq!(quick_label("Sync", false), "Sync");
    }

    #[test]
    fn commit_message_starts_from_the_title_or_the_changed_files() {
        assert_eq!(commit_title("Rename panels", &[], 0), "Rename panels");
        assert_eq!(
            commit_title("", &summary().changed, 4),
            "Update one.rs, two.rs, three.rs and 1 more"
        );
        assert_eq!(commit_title("", &["a.rs".to_owned()], 1), "Update a.rs");
        assert_eq!(commit_title("", &[], 0), "");
    }

    #[test]
    fn side_panel_tabs_hide_for_documents_and_mark_the_drawer() {
        assert_eq!(
            active_panel_tab(Some("workbench"), "git").as_deref(),
            Some("git")
        );
        assert_eq!(active_panel_tab(Some("files"), "git"), None);
        assert_eq!(
            active_panel_tab(Some("changes"), "git").as_deref(),
            Some("changes")
        );
        assert_eq!(active_panel_tab(None, "git"), None);
        assert!(is_panel_tab("preview"));
        assert!(!is_panel_tab("terminal"));
        assert_eq!(
            panel_toggle_title(false, false, "⌘⌥B"),
            "Show the side panel: changes, files, Git, preview (⌘⌥B)"
        );
        assert_eq!(terminal_row_label(false, true), "隐藏终端");
    }
}
