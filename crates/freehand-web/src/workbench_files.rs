//! The Files and Git panels' decisions, ported from `panels.js` and the Git parts of
//! `workbench.js`/`app.js`: folder filtering and sorting, breadcrumbs, changed-file mode, Git
//! status rows, panel tabs, confirmations, branch-picker keyboard movement, project scripts and the
//! local web preview address.
//!
//! The module is DOM-free. The page still owns its elements and fetches the same
//! `/api/workbench/files`, `/api/workbench/git*` and session-change routes; it asks this module what
//! to show and whether an action needs confirmation.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// `workbench.ITEMS_MAX`: one folder lists at most this many entries.
pub const ITEMS_MAX: usize = 2000;
/// `clean_scripts` accepts at most this many project scripts.
pub const SCRIPT_MAX: usize = 30;
pub const SCRIPT_NAME_MAX: usize = 60;
pub const SCRIPT_COMMAND_MAX: usize = 4000;

/// One row of `GET /api/workbench/files`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct FileItem {
    pub name: String,
    pub path: String,
    pub directory: bool,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub modified: f64,
    #[serde(default)]
    pub symlink: bool,
}

/// The Files route's listing, with the folder it actually resolved.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Listing {
    pub root: String,
    pub folder: String,
    #[serde(default)]
    pub items: Vec<FileItem>,
    #[serde(default)]
    pub cut: bool,
}

/// Which tree the Files panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Root {
    #[default]
    Work,
    Session,
}

impl Root {
    pub fn as_str(self) -> &'static str {
        match self {
            Root::Work => "work",
            Root::Session => "session",
        }
    }

    pub fn parse(value: &str) -> Root {
        if value == "session" {
            Root::Session
        } else {
            Root::Work
        }
    }
}

/// The Files panel's sort menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Name,
    Modified,
}

impl Sort {
    pub fn as_str(self) -> &'static str {
        match self {
            Sort::Name => "name",
            Sort::Modified => "modified",
        }
    }
}

/// The Files panel's Show menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Show {
    #[default]
    All,
    Changed,
}

impl Show {
    pub fn as_str(self) -> &'static str {
        match self {
            Show::All => "all",
            Show::Changed => "changed",
        }
    }
}

/// One step of the Files panel breadcrumb.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Crumb {
    pub name: String,
    pub path: String,
    /// The last crumb is the open folder and is drawn disabled.
    pub current: bool,
}

/// The Files panel's per-conversation folder, filter and view options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilesView {
    pub root: Root,
    /// The absolute tree root the server resolved.
    pub base: String,
    pub folder: String,
    pub order: Sort,
    pub show: Show,
    pub query: String,
    changed: BTreeSet<String>,
}

impl FilesView {
    pub fn new(root: Root) -> Self {
        Self {
            root,
            base: String::new(),
            folder: ".".to_owned(),
            order: Sort::Name,
            show: Show::All,
            query: String::new(),
            changed: BTreeSet::new(),
        }
    }

    /// Take the server's resolved root and folder after a listing.
    pub fn listed(&mut self, listing: &Listing) {
        self.base = listing.root.clone();
        self.folder = listing.folder.clone();
    }

    /// The changes route's relative paths, turned into the absolute paths the Files route returns.
    pub fn set_changed(&mut self, paths: &[String]) {
        self.changed = paths
            .iter()
            .map(|path| {
                format!(
                    "{}/{}",
                    self.base.trim_end_matches('/'),
                    path.trim_start_matches('/')
                )
            })
            .collect();
    }

    /// `render()`: filter by the search field and Show mode, directories first, then the chosen order.
    pub fn visible<'a>(&self, items: &'a [FileItem]) -> Vec<&'a FileItem> {
        let query = self.query.trim().to_lowercase();
        let mut found: Vec<&FileItem> = items
            .iter()
            .filter(|item| {
                (self.show == Show::All || item.directory || self.changed.contains(&item.path))
                    && (query.is_empty() || item.name.to_lowercase().contains(&query))
            })
            .collect();
        found.sort_by(|left, right| {
            right
                .directory
                .cmp(&left.directory)
                .then_with(|| match self.order {
                    Sort::Modified => right
                        .modified
                        .partial_cmp(&left.modified)
                        .unwrap_or(Ordering::Equal),
                    Sort::Name => left
                        .name
                        .to_lowercase()
                        .cmp(&right.name.to_lowercase())
                        .then_with(|| left.name.cmp(&right.name)),
                })
                .then_with(|| left.name.cmp(&right.name))
        });
        found
    }

    /// The folder as steps from the top of the tree, each a way back up.
    pub fn crumbs(&self, top: &str) -> Vec<Crumb> {
        let inside: Vec<&str> = self
            .folder
            .strip_prefix(&self.base)
            .unwrap_or("")
            .split('/')
            .filter(|part| !part.is_empty())
            .collect();
        let mut crumbs = Vec::with_capacity(inside.len() + 1);
        for index in 0..=inside.len() {
            let name = if index == 0 {
                top.to_owned()
            } else {
                inside[index - 1].to_owned()
            };
            let mut path = self.base.clone();
            for part in inside.iter().take(index) {
                path.push('/');
                path.push_str(part);
            }
            crumbs.push(Crumb {
                name,
                path,
                current: index == inside.len(),
            });
        }
        crumbs
    }

    /// The sentence the list shows when nothing matches.
    pub fn empty_message(&self, chinese: bool) -> &'static str {
        match (self.query.is_empty(), chinese) {
            (false, false) => "Nothing here matches.",
            (false, true) => "没有匹配的文件。",
            (true, false) => "This folder is empty.",
            (true, true) => "此文件夹为空。",
        }
    }
}

/// The top breadcrumb's words for the two roots.
pub fn top_label(root: Root, base: &str, chinese: bool) -> String {
    if root == Root::Session {
        return if chinese {
            "会话数据".to_owned()
        } else {
            "Conversation data".to_owned()
        };
    }
    let name = base
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(base);
    if name.is_empty() {
        base.to_owned()
    } else {
        name.to_owned()
    }
}

/// One row of the Git panel's `GET /api/workbench/git`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct GitFile {
    pub index: char,
    pub worktree: char,
    pub path: String,
    #[serde(default)]
    pub from: Option<String>,
}

/// The Git panel's repository state; field names match the route's JSON.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct GitState {
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub branches: Vec<String>,
    #[serde(default)]
    pub files: Vec<GitFile>,
    #[serde(default)]
    pub log: String,
    #[serde(default)]
    pub upstream: String,
    #[serde(default)]
    pub ahead: u64,
    #[serde(default)]
    pub behind: u64,
    #[serde(default)]
    pub worktrees: Vec<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    pub remotes: Vec<String>,
    #[serde(default)]
    pub stashes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GitTab {
    pub key: &'static str,
    pub label: &'static str,
}

/// The Git panel's tabs, in the order `panels.js` draws them.
pub const GIT_TABS: [GitTab; 5] = [
    GitTab {
        key: "Changes",
        label: "Changes",
    },
    GitTab {
        key: "History",
        label: "History",
    },
    GitTab {
        key: "Branches",
        label: "Branches",
    },
    GitTab {
        key: "Remotes",
        label: "Remotes",
    },
    GitTab {
        key: "Worktrees",
        label: "Worktrees",
    },
];

/// `f.index + f.worktree`, trimmed, with the page's `M` fallback.
pub fn status_code(file: &GitFile) -> String {
    let code = format!("{}{}", file.index, file.worktree).trim().to_owned();
    if code.is_empty() {
        "M".to_owned()
    } else {
        code
    }
}

/// The CSS status class for a row's two-letter code.
pub fn status_class(code: &str) -> String {
    let first = code.chars().next().unwrap_or('M');
    format!("st-{}", if first == '?' { 'U' } else { first })
}

/// Whether the Changes view offers the Staged button for this row.
pub fn can_show_staged(file: &GitFile) -> bool {
    file.index != ' ' && file.index != '?'
}

/// Whether any row is a merge conflict, as the page's "Resolve conflicting files" note detects it.
pub fn has_conflicts(files: &[GitFile]) -> bool {
    files.iter().any(|file| {
        let code = format!("{}{}", file.index, file.worktree);
        code.contains('U') || code == "AA" || code == "DD"
    })
}

/// A Git action the page can send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitAction {
    Stage,
    Unstage,
    Discard,
    Commit,
    CommitAll,
    CommitPush,
    CommitPushPr,
    Push,
    PushAuto,
    Pull,
    Fetch,
    CreatePr,
    Pr,
    ViewPr,
    Merge,
    MergeBack,
    Switch,
    Branch,
    BranchDelete,
    RemoteAdd,
    RemoteRemove,
    WorktreeAdd,
    WorktreeRemove,
    Stash,
    StashPop,
}

impl GitAction {
    pub fn parse(value: &str) -> Option<GitAction> {
        Some(match value {
            "stage" => GitAction::Stage,
            "unstage" => GitAction::Unstage,
            "discard" => GitAction::Discard,
            "commit" => GitAction::Commit,
            "commit-all" => GitAction::CommitAll,
            "commit-push" => GitAction::CommitPush,
            "commit-push-pr" => GitAction::CommitPushPr,
            "push" => GitAction::Push,
            "push-auto" => GitAction::PushAuto,
            "pull" => GitAction::Pull,
            "fetch" => GitAction::Fetch,
            "create-pr" | "push-pr" => GitAction::CreatePr,
            "pr" => GitAction::Pr,
            "view-pr" => GitAction::ViewPr,
            "merge" => GitAction::Merge,
            "merge-back" => GitAction::MergeBack,
            "switch" => GitAction::Switch,
            "branch" => GitAction::Branch,
            "branch-delete" => GitAction::BranchDelete,
            "remote-add" => GitAction::RemoteAdd,
            "remote-remove" => GitAction::RemoteRemove,
            "worktree-add" => GitAction::WorktreeAdd,
            "worktree-remove" => GitAction::WorktreeRemove,
            "stash" => GitAction::Stash,
            "stash-pop" => GitAction::StashPop,
            _ => return None,
        })
    }

    /// The action name the route receives.
    pub fn wire(self) -> &'static str {
        match self {
            GitAction::Stage => "stage",
            GitAction::Unstage => "unstage",
            GitAction::Discard => "discard",
            GitAction::Commit => "commit",
            GitAction::CommitAll => "commit-all",
            GitAction::CommitPush => "commit-push",
            GitAction::CommitPushPr => "commit-push-pr",
            GitAction::Push => "push",
            GitAction::PushAuto => "push-auto",
            GitAction::Pull => "pull",
            GitAction::Fetch => "fetch",
            GitAction::CreatePr => "create-pr",
            GitAction::Pr => "pr",
            GitAction::ViewPr => "view-pr",
            GitAction::Merge => "merge",
            GitAction::MergeBack => "merge-back",
            GitAction::Switch => "switch",
            GitAction::Branch => "branch",
            GitAction::BranchDelete => "branch-delete",
            GitAction::RemoteAdd => "remote-add",
            GitAction::RemoteRemove => "remote-remove",
            GitAction::WorktreeAdd => "worktree-add",
            GitAction::WorktreeRemove => "worktree-remove",
            GitAction::Stash => "stash",
            GitAction::StashPop => "stash-pop",
        }
    }

    /// Whether the page asks before sending the action.
    pub fn needs_confirmation(self) -> bool {
        matches!(
            self,
            GitAction::Discard
                | GitAction::Commit
                | GitAction::CommitPush
                | GitAction::CommitPushPr
                | GitAction::Push
                | GitAction::PushAuto
                | GitAction::Pull
                | GitAction::CreatePr
                | GitAction::Pr
                | GitAction::Merge
                | GitAction::MergeBack
                | GitAction::BranchDelete
                | GitAction::RemoteRemove
                | GitAction::WorktreeRemove
        )
    }

    pub fn needs_message(self) -> bool {
        matches!(
            self,
            GitAction::CommitAll | GitAction::CommitPush | GitAction::CommitPushPr
        )
    }
}

/// The words a confirmation shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Confirmation {
    pub title: String,
    pub detail: String,
    pub action: String,
    pub danger: bool,
}

/// The Git confirmation a page action needs, with the branch/target the words name.
///
/// `branch` and `target` are the current branch and the remote it pushes to; `paths` are the
/// selected files for Discard. The caller shows the dialog and sends only on acceptance.
pub fn confirmation(
    action: GitAction,
    branch: &str,
    target: &str,
    paths: &[String],
    chinese: bool,
) -> Option<Confirmation> {
    let remote_detail = match action {
        GitAction::Push | GitAction::PushAuto => {
            Some(format!("The commits on {branch} go to {target}."))
        }
        GitAction::Pull => Some(format!("Fast-forward {branch} to {target}.")),
        GitAction::CommitPush => Some(format!(
            "All changes are committed on {branch} and pushed to {target}."
        )),
        _ => None,
    };
    let (title, detail, label, danger) = match action {
        GitAction::Discard => ("Discard unstaged changes?", "", "Discard", true),
        GitAction::Commit => (
            "Commit staged files?",
            "Git hooks and signing run as configured. Only the index is committed.",
            "Commit",
            false,
        ),
        GitAction::CommitPush => ("Commit and push?", "", "Commit & push", false),
        GitAction::CommitPushPr => (
            "Open a pull request?",
            "The branch is pushed and a pull request is opened.",
            "Continue",
            false,
        ),
        GitAction::Push | GitAction::PushAuto => ("Push?", "", "Push", false),
        GitAction::Pull => ("Pull?", "", "Pull", false),
        GitAction::CreatePr | GitAction::Pr => (
            "Open a pull request?",
            "The branch is pushed and a pull request is opened.",
            "Continue",
            false,
        ),
        GitAction::Merge => (
            "Merge branch?",
            "Merge the branch into the current one?",
            "Merge",
            true,
        ),
        GitAction::MergeBack => (
            "Merge into the main folder?",
            "A merge that conflicts is undone.",
            "Merge",
            true,
        ),
        GitAction::BranchDelete => (
            "Delete branch?",
            "Only merged branches can be deleted here. Worktrees are kept.",
            "Delete",
            true,
        ),
        GitAction::RemoteRemove => (
            "Remove remote?",
            "Local branches and commits are kept.",
            "Remove",
            true,
        ),
        GitAction::WorktreeRemove => (
            "Remove worktree?",
            "Only a clean worktree without active conversations can be removed. The branch and history are kept.",
            "Remove",
            true,
        ),
        _ => return None,
    };
    let detail = if action == GitAction::Discard {
        paths.join("\n")
    } else {
        remote_detail.unwrap_or_else(|| detail.to_owned())
    };
    let (title, detail, label) = if chinese {
        translated(action, &detail)
    } else {
        (title.to_owned(), detail, label.to_owned())
    };
    Some(Confirmation {
        title,
        detail,
        action: label,
        danger,
    })
}

fn translated(action: GitAction, detail: &str) -> (String, String, String) {
    let (title, translated_detail, label) = match action {
        GitAction::Discard => ("放弃未暂存的改动？", detail, "放弃"),
        GitAction::Commit => (
            "提交已暂存的文件？",
            "Git 钩子与签名按配置运行，只提交暂存区。",
            "提交",
        ),
        GitAction::CommitPush => ("提交并推送？", "全部改动将提交并推送到远程。", "提交并推送"),
        GitAction::CommitPushPr | GitAction::CreatePr | GitAction::Pr => {
            ("发起 PR？", "分支将推送，并打开拉取请求。", "继续")
        }
        GitAction::Push | GitAction::PushAuto => ("推送？", "当前分支的提交将推送到远程。", "推送"),
        GitAction::Pull => ("拉取？", "分支将快进到远程。", "拉取"),
        GitAction::Merge => ("合并分支？", "将该分支合并到当前分支？", "合并"),
        GitAction::MergeBack => ("合并回主目录？", "若有冲突，将撤销合并。", "合并"),
        GitAction::BranchDelete => (
            "删除分支？",
            "这里只能删除已合并的分支，工作树保留。",
            "删除",
        ),
        GitAction::RemoteRemove => ("移除远程？", "本地分支和提交保留。", "移除"),
        GitAction::WorktreeRemove => (
            "移除工作树？",
            "只能移除干净且没有活跃会话的工作树；分支和历史保留。",
            "移除",
        ),
        _ => return (String::new(), String::new(), String::new()),
    };
    (
        title.to_owned(),
        translated_detail.to_owned(),
        label.to_owned(),
    )
}

/// Branches matching the branch dialog's search, in their received order.
pub fn filter_branches<'a>(branches: &'a [String], query: &str) -> Vec<&'a str> {
    let query = query.trim().to_lowercase();
    branches
        .iter()
        .filter(|branch| branch.to_lowercase().contains(&query))
        .map(String::as_str)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavKey {
    Down,
    Up,
    Home,
    End,
    Enter,
}

/// The branch dialog's focus movement: arrows wrap, Home/End jump, Enter chooses the first match.
pub fn next_focus(len: usize, at: Option<usize>, key: NavKey) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match key {
        NavKey::Home => 0,
        NavKey::End => len - 1,
        NavKey::Down => match at {
            Some(index) if index < len => (index + 1) % len,
            _ => 0,
        },
        NavKey::Up => match at {
            Some(index) if index < len => (index + len - 1) % len,
            _ => len - 1,
        },
        NavKey::Enter => 0,
    })
}

/// A project script as `panels.js` edits it.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Script {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub setup: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptError {
    TooMany,
    Missing,
    NameTooLong,
    CommandTooLong,
    Multiline,
}

impl ScriptError {
    pub fn message(self) -> &'static str {
        match self {
            ScriptError::TooMany => "Save up to 30 scripts.",
            ScriptError::Missing => "Each script needs a name and one command line.",
            ScriptError::NameTooLong => "A script name is limited to 60 characters.",
            ScriptError::CommandTooLong => "A script command is limited to 4000 characters.",
            ScriptError::Multiline => "A script command must be one line.",
        }
    }
}

/// Validate the editor's rows into the stored shape: trimmed name/command, setup flag.
pub fn clean_scripts(items: &[Script]) -> Result<Vec<Script>, ScriptError> {
    if items.len() > SCRIPT_MAX {
        return Err(ScriptError::TooMany);
    }
    let mut clean = Vec::with_capacity(items.len());
    for item in items {
        let name = item.name.trim().to_owned();
        let command = item.command.trim().to_owned();
        if name.is_empty() || command.is_empty() {
            return Err(ScriptError::Missing);
        }
        if name.chars().count() > SCRIPT_NAME_MAX {
            return Err(ScriptError::NameTooLong);
        }
        if command.chars().count() > SCRIPT_COMMAND_MAX {
            return Err(ScriptError::CommandTooLong);
        }
        if command.contains('\n') {
            return Err(ScriptError::Multiline);
        }
        clean.push(Script {
            name,
            command,
            setup: item.setup,
        });
    }
    Ok(clean)
}

/// `suggestBranch()`: the first five words under `freehand/`, capped at 40 characters.
pub fn suggest_branch(input: &str, date: &str) -> String {
    let mut words = Vec::new();
    let mut word = String::new();
    for ch in input.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            word.push(ch);
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    let slug = words.iter().take(5).cloned().collect::<Vec<_>>().join("-");
    let slug = slug.chars().take(40).collect::<String>();
    format!("freehand/{}", if slug.is_empty() { date } else { &slug })
}

/// A local development address the Web preview panel can frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PreviewAddress {
    /// The text kept in the address field, without an added scheme.
    pub display: String,
    /// The framed URL, with the other loopback spelling so the page's cookie is never sent.
    pub href: String,
}

const PREVIEW_EXAMPLE: &str = "Use a different local development port, not Freehand's own service. Example: http://localhost:3000";

/// Validate and rewrite the preview address exactly as the panel does.
///
/// Only `http`/`https`, `localhost`/`127.0.0.1`, an explicit non-Freehand port, and no credentials
/// are accepted. Cookies are host-scoped, so the other loopback spelling is used for the frame.
pub fn preview_address(
    typed: &str,
    page_hostname: &str,
    page_port: &str,
) -> Result<PreviewAddress, String> {
    let display = if typed.trim().is_empty() {
        "localhost:3000"
    } else {
        typed.trim()
    }
    .to_owned();
    let with_scheme = if has_scheme(&display) {
        display.clone()
    } else {
        format!("http://{display}")
    };
    let Some((scheme, rest)) = with_scheme.split_once("://") else {
        return Err(PREVIEW_EXAMPLE.to_owned());
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(PREVIEW_EXAMPLE.to_owned());
    }
    let end = rest
        .find(|ch| ['/', '?', '#'].contains(&ch))
        .unwrap_or(rest.len());
    let authority = &rest[..end];
    let tail = &rest[end..];
    if authority.contains('@') {
        return Err(PREVIEW_EXAMPLE.to_owned());
    }
    let Some((host, port)) = authority.rsplit_once(':') else {
        return Err(PREVIEW_EXAMPLE.to_owned());
    };
    if host.contains(':') || port.parse::<u16>().is_err() {
        return Err(PREVIEW_EXAMPLE.to_owned());
    }
    let loopback = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1";
    if !loopback || port == page_port {
        return Err(PREVIEW_EXAMPLE.to_owned());
    }
    let rewritten = if page_hostname == "localhost" {
        "127.0.0.1"
    } else {
        "localhost"
    };
    Ok(PreviewAddress {
        display,
        href: format!("{scheme}://{rewritten}:{port}{tail}"),
    })
}

fn has_scheme(value: &str) -> bool {
    value.split_once("://").is_some_and(|(scheme, _)| {
        !scheme.is_empty() && scheme.chars().all(|ch| ch.is_ascii_alphabetic())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, directory: bool, modified: f64) -> FileItem {
        FileItem {
            name: name.to_owned(),
            path: format!("/work/{name}"),
            directory,
            bytes: 1,
            modified,
            symlink: false,
        }
    }

    #[test]
    fn folders_sort_before_files_then_by_the_chosen_order() {
        let items = [
            item("z.txt", false, 10.0),
            item("a.txt", false, 30.0),
            item("notes", true, 5.0),
            item("docs", true, 20.0),
        ];
        let mut view = FilesView::new(Root::Work);
        let names = |view: &FilesView| {
            view.visible(&items)
                .iter()
                .map(|i| i.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&view), ["docs", "notes", "a.txt", "z.txt"]);
        view.order = Sort::Modified;
        assert_eq!(names(&view), ["docs", "notes", "a.txt", "z.txt"]);
        view.query = "TXT".to_owned();
        assert_eq!(names(&view), ["a.txt", "z.txt"]);
    }

    #[test]
    fn changed_mode_keeps_folders_and_only_changed_files() {
        let items = [
            item("changed.txt", false, 1.0),
            item("quiet.txt", false, 1.0),
            item("folder", true, 1.0),
        ];
        let mut view = FilesView::new(Root::Work);
        view.base = "/work".to_owned();
        view.show = Show::Changed;
        view.set_changed(&["changed.txt".to_owned()]);
        assert_eq!(
            view.visible(&items)
                .iter()
                .map(|i| i.name.as_str())
                .collect::<Vec<_>>(),
            ["folder", "changed.txt"]
        );
    }

    #[test]
    fn breadcrumbs_walk_from_the_top_of_the_tree_and_disable_the_open_folder() {
        let mut view = FilesView::new(Root::Work);
        view.base = "/home/me/project".to_owned();
        view.folder = "/home/me/project/src/lib".to_owned();
        let crumbs = view.crumbs(&top_label(view.root, &view.base, false));
        assert_eq!(
            crumbs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["project", "src", "lib"]
        );
        assert_eq!(
            crumbs.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
            [
                "/home/me/project",
                "/home/me/project/src",
                "/home/me/project/src/lib"
            ]
        );
        assert_eq!(
            crumbs.iter().map(|c| c.current).collect::<Vec<_>>(),
            [false, false, true]
        );
        assert_eq!(top_label(Root::Session, "/home/me/data", true), "会话数据");
    }

    #[test]
    fn git_rows_keep_the_pages_status_codes_and_conflict_rule() {
        let modified = GitFile {
            index: 'M',
            worktree: ' ',
            path: " src/lib.rs".trim_start().to_owned(),
            from: None,
        };
        assert_eq!(status_code(&modified), "M");
        assert_eq!(status_class("M "), "st-M");
        assert!(can_show_staged(&modified));
        let untracked = GitFile {
            index: '?',
            worktree: '?',
            path: "new.txt".to_owned(),
            from: None,
        };
        assert_eq!(status_code(&untracked), "??");
        assert_eq!(status_class("??"), "st-U");
        assert!(!can_show_staged(&untracked));
        let conflict = GitFile {
            index: 'U',
            worktree: 'U',
            path: "both.txt".to_owned(),
            from: None,
        };
        assert!(has_conflicts(&[conflict]));
        assert!(!has_conflicts(&[modified]));
    }

    #[test]
    fn git_tabs_and_action_confirmation_contracts_hold() {
        assert_eq!(
            GIT_TABS.map(|tab| tab.key),
            ["Changes", "History", "Branches", "Remotes", "Worktrees"]
        );
        assert_eq!(GitAction::parse("stage"), Some(GitAction::Stage));
        assert_eq!(GitAction::parse("bogus"), None);
        assert!(!GitAction::Stage.needs_confirmation());
        assert!(GitAction::Discard.needs_confirmation());
        assert!(GitAction::CommitPush.needs_message());
        assert!(!GitAction::Push.needs_message());
        let discard = confirmation(
            GitAction::Discard,
            "main",
            "origin/main",
            &["a.txt".to_owned(), "b.txt".to_owned()],
            false,
        )
        .unwrap();
        assert_eq!(discard.title, "Discard unstaged changes?");
        assert_eq!(discard.detail, "a.txt\nb.txt");
        assert_eq!(discard.action, "Discard");
        assert!(discard.danger);
        assert_eq!(GitAction::Stage.wire(), "stage");
        assert_eq!(GitAction::CreatePr.wire(), "create-pr");
    }

    #[test]
    fn branch_search_and_focus_follow_the_dialogs_keyboard() {
        let branches = [
            "main".to_owned(),
            "feature/x".to_owned(),
            "Feature/y".to_owned(),
        ];
        assert_eq!(
            filter_branches(&branches, "FEATURE"),
            ["feature/x", "Feature/y"]
        );
        assert_eq!(filter_branches(&branches, "  main "), ["main"]);
        assert_eq!(next_focus(3, None, NavKey::Down), Some(0));
        assert_eq!(next_focus(3, None, NavKey::Up), Some(2));
        assert_eq!(next_focus(3, Some(2), NavKey::Down), Some(0));
        assert_eq!(next_focus(3, Some(0), NavKey::Up), Some(2));
        assert_eq!(next_focus(3, Some(1), NavKey::Home), Some(0));
        assert_eq!(next_focus(3, Some(1), NavKey::End), Some(2));
        assert_eq!(next_focus(0, None, NavKey::Enter), None);
    }

    #[test]
    fn scripts_are_trimmed_validated_and_limited() {
        let clean = clean_scripts(&[Script {
            name: " Dev server ".to_owned(),
            command: " npm run dev ".to_owned(),
            setup: true,
        }])
        .unwrap();
        assert_eq!(clean[0].name, "Dev server");
        assert_eq!(clean[0].command, "npm run dev");
        assert!(clean[0].setup);
        assert_eq!(
            clean_scripts(&[Script {
                name: "x".to_owned(),
                command: "a\nb".to_owned(),
                setup: false,
            }]),
            Err(ScriptError::Multiline)
        );
        assert_eq!(
            clean_scripts(&[Script {
                name: " ".to_owned(),
                command: "run".to_owned(),
                setup: false,
            }]),
            Err(ScriptError::Missing)
        );
        assert_eq!(
            clean_scripts(&vec![
                Script {
                    name: "x".to_owned(),
                    command: "y".to_owned(),
                    setup: false,
                };
                SCRIPT_MAX + 1
            ]),
            Err(ScriptError::TooMany)
        );
    }

    #[test]
    fn branch_suggestions_keep_the_pages_word_rule() {
        assert_eq!(
            suggest_branch("Fix the broken build now please", "2026-12-05"),
            "freehand/fix-the-broken-build-now"
        );
        assert_eq!(suggest_branch("   ", "2026-12-05"), "freehand/2026-12-05");
    }

    #[test]
    fn preview_accepts_only_another_loopback_port_and_rewrites_the_host() {
        assert_eq!(
            preview_address("", "127.0.0.1", "8080").unwrap(),
            PreviewAddress {
                display: "localhost:3000".to_owned(),
                href: "http://localhost:3000".to_owned(),
            }
        );
        assert_eq!(
            preview_address("https://localhost:5173/app?q=1", "127.0.0.1", "8080").unwrap(),
            PreviewAddress {
                display: "https://localhost:5173/app?q=1".to_owned(),
                href: "https://localhost:5173/app?q=1".to_owned(),
            }
        );
        for bad in [
            "http://localhost:8080",
            "http://example.com:3000",
            "http://user@localhost:3000",
            "http://localhost",
            "ftp://localhost:3000",
            "http://127.0.0.1:70000",
        ] {
            assert!(preview_address(bad, "127.0.0.1", "8080").is_err(), "{bad}");
        }
    }
}
