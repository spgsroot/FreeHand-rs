//! The person's local Git actions behind the workbench header and composer: what the repository
//! looks like, the commit that follows it, and linked worktrees for conversations.
//!
//! Rust port of the local parts of `freehand/gitflow.py` and of `run`, `git`, `git_root` and
//! `git_status` in `freehand/workbench.py`. Pushing and creating a pull request stay with the
//! caller; the only remote read is the cached GitHub CLI lookup in [`pull_request`].
//!
//! Every command is a fixed argv, never a shell: `core.fsmonitor=false` keeps a cloned repository's
//! own `.git/config` from running a command, `credential.interactive=false` and
//! `GIT_TERMINAL_PROMPT=0` keep Git from stopping for credentials, and inherited `GIT_*`
//! variables are dropped. A command that times out, cannot start, or exits nonzero is one
//! [`Error`] carrying the HTTP status the workbench answers: 400 for a malformed request, 409 for
//! Git state, 500 for a local filesystem failure.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Map, Value};
use tokio::process::Command;
use tokio::time::timeout;

/// The workbench's ordinary Git timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
/// A commit, merge or worktree creation.
pub const LONG_TIMEOUT: Duration = Duration::from_secs(120);
/// The GitHub CLI's own timeout.
pub const PR_TIMEOUT: Duration = Duration::from_secs(8);
/// How long a GitHub CLI answer is reused.
pub const PR_TTL: Duration = Duration::from_secs(60);

const OUTPUT_LIMIT: usize = 1_000_000;
const ERROR_TAIL: usize = 4_000;
const GIT_PREFIX: [&str; 5] = [
    "git",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "credential.interactive=false",
];

/// A refused or failed workbench action. `status` is the HTTP status the workbench answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    status: u16,
    message: String,
}

impl Error {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T, E = Error> = std::result::Result<T, E>;

fn require(condition: bool, status: u16, message: impl Into<String>) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(Error::new(status, message))
    }
}

/// Run one fixed argv in `cwd` with the workbench's environment: no shell, no inherited `GIT_*`,
/// literal pathspecs, and no terminal credential prompt. Output is UTF-8 with invalid bytes
/// replaced, stdout is capped at one million characters, and a failure message keeps the last
/// four thousand characters of stderr, else stdout.
pub async fn run(cwd: &Path, args: &[&str], limit: Duration) -> Result<String> {
    let Some((program, rest)) = args.split_first() else {
        return Err(Error::new(400, "No command to run."));
    };
    let program = *program;
    let mut command = Command::new(program);
    command
        .args(rest)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    let output = match timeout(limit, command.output()).await {
        Err(_) => {
            return Err(Error::new(
                409,
                "The operation timed out. Check the terminal before trying it again.",
            ));
        }
        Ok(Err(_)) => {
            return Err(Error::new(
                409,
                format!("Could not start {program}. Is it installed?"),
            ));
        }
        Ok(Ok(output)) => output,
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        let detail = if !stderr.is_empty() {
            stderr.into_owned()
        } else if !stdout.is_empty() {
            stdout.into_owned()
        } else {
            "The operation failed.".to_owned()
        };
        return Err(Error::new(409, tail_chars(&detail, ERROR_TAIL)));
    }
    Ok(head_chars(&stdout, OUTPUT_LIMIT))
}

/// Run one Git command with the workbench prefix and the ordinary timeout.
pub async fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    git_with_timeout(cwd, args, DEFAULT_TIMEOUT).await
}

/// Run one Git command with the workbench prefix and an explicit timeout.
pub async fn git_with_timeout(cwd: &Path, args: &[&str], limit: Duration) -> Result<String> {
    let mut argv = GIT_PREFIX.to_vec();
    argv.extend_from_slice(args);
    run(cwd, &argv, limit).await
}

/// Like the Python `_try`: a failed inspection is an empty answer, not an error.
async fn try_git(cwd: &Path, args: &[&str]) -> String {
    git(cwd, args)
        .await
        .map(|out| out.trim().to_owned())
        .unwrap_or_default()
}

/// The repository root of `cwd`, resolved.
pub async fn git_root(cwd: &Path) -> Result<PathBuf> {
    let out = git(cwd, &["rev-parse", "--show-toplevel"]).await?;
    resolve(&PathBuf::from(out.trim()))
}

fn resolve(path: &Path) -> Result<PathBuf> {
    path.canonicalize().map_err(|error| {
        Error::new(
            500,
            format!("Could not resolve {}: {error}", path.display()),
        )
    })
}

/// One row of `git status --porcelain=v1`: the index and worktree letters, the path, and for a
/// rename or copy the source path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileStatus {
    pub index: char,
    pub worktree: char,
    pub path: String,
    pub from: Option<String>,
}

/// The Git panel's view of a repository. Field names and content follow the Python dictionary so
/// the browser contract stays the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub root: String,
    pub branch: String,
    pub branches: Vec<String>,
    pub files: Vec<FileStatus>,
    pub log: String,
    pub upstream: String,
    pub ahead: u64,
    pub behind: u64,
    pub worktrees: Vec<BTreeMap<String, String>>,
    pub remotes: Vec<String>,
    pub stashes: Vec<String>,
}

/// The Git panel's repository state: root, branch, files, branches, worktrees, log, upstream
/// counts, remotes and stashes.
pub async fn git_status(cwd: &Path) -> Result<Status> {
    let root = git_root(cwd).await?;
    let fields = git(
        &root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
    )
    .await?;
    let mut files = Vec::new();
    let mut fields = fields.split('\0');
    while let Some(row) = fields.next() {
        if row.is_empty() {
            continue;
        }
        let mut letters = row.chars();
        let index = letters.next().unwrap_or(' ');
        let worktree = letters.next().unwrap_or(' ');
        let path = row.chars().skip(3).collect();
        let from = if "RC".contains(index) || "RC".contains(worktree) {
            fields.next().map(str::to_owned)
        } else {
            None
        };
        files.push(FileStatus {
            index,
            worktree,
            path,
            from,
        });
    }
    let branch = git(&root, &["branch", "--show-current"])
        .await?
        .trim()
        .to_owned();
    let branches = lines(
        &git(
            &root,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
        )
        .await?,
    );
    let worktrees = parse_worktrees(&git(&root, &["worktree", "list", "--porcelain"]).await?);
    let log = if branches.is_empty() {
        String::new()
    } else {
        git(&root, &["log", "-30", "--format=%h%x09%an%x09%ar%x09%s"]).await?
    };
    let mut upstream = String::new();
    let mut ahead = 0;
    let mut behind = 0;
    if let Ok(out) = git(&root, &["rev-parse", "--abbrev-ref", "@{upstream}"]).await {
        upstream = out.trim().to_owned();
        if let Ok(out) = git(
            &root,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
        )
        .await
        {
            let counts: Vec<&str> = out.split_whitespace().collect();
            if let [ours, theirs] = counts.as_slice() {
                ahead = ours.parse().unwrap_or(0);
                behind = theirs.parse().unwrap_or(0);
            }
        }
    }
    Ok(Status {
        root: root.to_string_lossy().into_owned(),
        branch,
        branches,
        files,
        log,
        upstream,
        ahead,
        behind,
        worktrees,
        remotes: lines(&git(&root, &["remote"]).await?),
        stashes: lines(&git(&root, &["stash", "list"]).await?),
    })
}

fn parse_worktrees(text: &str) -> Vec<BTreeMap<String, String>> {
    let mut found = Vec::new();
    for block in text.trim().split("\n\n") {
        let mut entry = BTreeMap::new();
        for line in block.lines() {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            entry.insert(key.to_owned(), value.to_owned());
        }
        if entry.get("worktree").is_some_and(|path| !path.is_empty()) {
            found.push(entry);
        }
    }
    found
}

/// The web page of a GitHub (or GitHub-like) remote, for its compare and pull request pages.
pub fn web_url(remote: &str) -> Option<String> {
    let remote = remote.trim();
    if let Some((user, rest)) = remote.split_once('@')
        && !user.is_empty()
        && user.chars().all(|c| is_word(c) || c == '.' || c == '-')
        && let Some((host, path)) = rest.split_once(':')
        && valid_host(host)
        && valid_path(path)
    {
        return Some(format!("https://{host}/{}", trimmed_path(path)));
    }
    for scheme in ["https://", "ssh://"] {
        let Some(rest) = remote.strip_prefix(scheme) else {
            continue;
        };
        let (authority, path) = rest.split_once('/')?;
        let authority = match authority.split_once('@') {
            Some((user, host)) if !user.is_empty() => host,
            Some(_) => return None,
            None => authority,
        };
        let host = match authority.split_once(':') {
            Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_numeric()) => host,
            Some(_) => return None,
            None => authority,
        };
        if valid_host(host) && valid_path(path) {
            return Some(format!("https://{host}/{}", trimmed_path(path)));
        }
        return None;
    }
    None
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn valid_host(host: &str) -> bool {
    !host.is_empty() && host.chars().all(|c| is_word(c) || c == '.' || c == '-')
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path
            .chars()
            .all(|c| is_word(c) || c == '.' || c == '/' || c == '-')
}

/// Python's regex leaves one optional trailing `/` and one optional `.git` out of the path.
fn trimmed_path(path: &str) -> String {
    let path = path.strip_suffix('/').unwrap_or(path);
    path.strip_suffix(".git").unwrap_or(path).to_owned()
}

/// The repository's default branch: the remote's `HEAD` when it is known, else the first local
/// branch among `main`, `master` and `trunk`.
pub async fn default_branch(root: &Path, remote: &str) -> String {
    if !remote.is_empty() {
        let head = try_git(
            root,
            &[
                "symbolic-ref",
                "--quiet",
                "--short",
                &format!("refs/remotes/{remote}/HEAD"),
            ],
        )
        .await;
        if !head.is_empty() {
            return match head.split_once('/') {
                Some((_, branch)) => branch.to_owned(),
                None => head,
            };
        }
    }
    let branches = lines(
        &try_git(
            root,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
        )
        .await,
    );
    ["main", "master", "trunk"]
        .into_iter()
        .find(|candidate| branches.iter().any(|branch| branch == candidate))
        .map(str::to_owned)
        .unwrap_or_default()
}

/// The folder of the repository's main worktree, even when `root` is a linked worktree.
pub async fn main_worktree(root: &Path) -> PathBuf {
    let out = try_git(root, &["worktree", "list", "--porcelain"]).await;
    let first = out
        .split_once('\n')
        .map_or(out.as_str(), |(first, _)| first);
    match first.strip_prefix("worktree ") {
        Some(path) => resolve_lexical(Path::new(path)).unwrap_or_else(|| root.to_path_buf()),
        None => root.to_path_buf(),
    }
}

fn resolve_lexical(path: &Path) -> Option<PathBuf> {
    path.canonicalize()
        .ok()
        .or_else(|| std::path::absolute(path).ok())
}

/// The header's one button: what most people do next with the branch, and no action when there is
/// nothing useful to offer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct QuickAction {
    pub label: &'static str,
    pub action: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<&'static str>,
}

fn action(label: &'static str, name: &'static str) -> QuickAction {
    QuickAction {
        label,
        action: Some(name),
        hint: None,
    }
}

fn hint(label: &'static str, why: &'static str) -> QuickAction {
    QuickAction {
        label,
        action: None,
        hint: Some(why),
    }
}

/// What the header and composer show about the repository `cwd` is in. A folder that is not a
/// repository is `{"repo": false}`, like the Python dictionary.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub repo: bool,
    #[serde(flatten)]
    pub repository: Option<RepositorySummary>,
}

/// The repository part of [`Summary`], flat in its JSON form.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RepositorySummary {
    pub root: String,
    pub branch: String,
    pub changes: usize,
    pub upstream: String,
    pub changed: Vec<String>,
    pub ahead: u64,
    pub behind: u64,
    pub remote: String,
    #[serde(rename = "default")]
    pub default: String,
    pub web: Option<String>,
    pub worktree: bool,
    pub main: String,
    pub gh: bool,
    pub branches: Vec<String>,
    pub pr: Option<Map<String, Value>>,
    pub quick: QuickAction,
}

/// Inspect the repository `cwd` is in. `include_pull_request` mirrors Python's `pr` argument: when
/// false, the GitHub CLI is not asked and the quick action sees no pull request.
pub async fn summary(cwd: &Path, include_pull_request: bool) -> Result<Summary> {
    let Ok(root) = git_root(cwd).await else {
        return Ok(Summary {
            repo: false,
            repository: None,
        });
    };
    let branch = try_git(&root, &["branch", "--show-current"]).await;
    let files = lines(
        &git(
            &root,
            &["status", "--porcelain=v1", "--untracked-files=normal"],
        )
        .await?,
    );
    let remotes = lines(&try_git(&root, &["remote"]).await);
    let upstream = try_git(&root, &["rev-parse", "--abbrev-ref", "@{upstream}"]).await;
    let (ahead, behind) = if !upstream.is_empty() {
        let counts = try_git(
            &root,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
        )
        .await;
        let counts: Vec<&str> = counts.split_whitespace().collect();
        match counts.as_slice() {
            [ours, theirs] => (ours.parse().unwrap_or(0), theirs.parse().unwrap_or(0)),
            _ => (0, 0),
        }
    } else if !branch.is_empty() {
        (
            try_git(&root, &["rev-list", "--count", "HEAD"])
                .await
                .parse()
                .unwrap_or(0),
            0,
        )
    } else {
        (0, 0)
    };
    let remote = if !upstream.is_empty() {
        match upstream.split_once('/') {
            Some((remote, _)) => remote.to_owned(),
            None => upstream.clone(),
        }
    } else if remotes.iter().any(|remote| remote == "origin") {
        "origin".to_owned()
    } else {
        remotes.first().cloned().unwrap_or_default()
    };
    let base = default_branch(&root, &remote).await;
    let main = main_worktree(&root).await;
    let web = if remote.is_empty() {
        None
    } else {
        web_url(&try_git(&root, &["remote", "get-url", &remote]).await)
    };
    let changed = files
        .iter()
        .take(20)
        .map(|line| changed_path(line))
        .collect();
    let gh = which("gh").is_some();
    let branches = lines(
        &try_git(
            &root,
            &[
                "for-each-ref",
                "--sort=-committerdate",
                "--format=%(refname:short)",
                "refs/heads",
            ],
        )
        .await,
    );
    let pr = if include_pull_request && !remote.is_empty() && !branch.is_empty() && branch != base {
        pull_request(&root, &branch).await
    } else {
        None
    };
    let mut summary = Summary {
        repo: true,
        repository: Some(RepositorySummary {
            root: root.to_string_lossy().into_owned(),
            branch,
            changes: files.len(),
            upstream,
            changed,
            ahead,
            behind,
            remote,
            default: base,
            web,
            worktree: main != root,
            main: main.to_string_lossy().into_owned(),
            gh,
            branches,
            pr,
            quick: QuickAction::default(),
        }),
    };
    let quick = quick_action(&summary);
    if let Some(repository) = summary.repository.as_mut() {
        repository.quick = quick;
    }
    Ok(summary)
}

fn changed_path(line: &str) -> String {
    let rest = line
        .char_indices()
        .nth(3)
        .map_or("", |(index, _)| &line[index..]);
    rest.rsplit(" -> ")
        .next()
        .unwrap_or(rest)
        .trim_matches('"')
        .to_owned()
}

/// The header's one action, after the state of the branch. The person still confirms what it does.
pub fn quick_action(summary: &Summary) -> QuickAction {
    let Some(repository) = summary.repository.as_ref().filter(|_| summary.repo) else {
        return hint("Commit", "This folder is not a Git repository.");
    };
    if repository.branch.is_empty() {
        return hint(
            "Commit",
            "Switch to a branch first (the repository is on a detached HEAD).",
        );
    }
    let open_pr = repository
        .pr
        .as_ref()
        .and_then(|pr| pr.get("state"))
        .and_then(Value::as_str)
        .is_some_and(|state| state.eq_ignore_ascii_case("OPEN"));
    let on_default = repository.branch == repository.default;
    if repository.changes > 0 {
        if repository.remote.is_empty() || repository.behind > 0 {
            return action("Commit", "commit");
        }
        if open_pr || on_default {
            return action("Commit & push", "commit-push");
        }
        return action("Commit, push & PR", "commit-push-pr");
    }
    if repository.remote.is_empty() {
        return hint("Commit", "Nothing to commit, and no remote to push to.");
    }
    if repository.behind > 0 && repository.ahead > 0 {
        return hint(
            "Sync",
            "The branch and its upstream have diverged: pull or rebase in the terminal.",
        );
    }
    if repository.behind > 0 {
        return action("Pull", "pull");
    }
    if repository.ahead > 0 {
        if open_pr || on_default {
            return action("Push", "push");
        }
        return action("Push & create PR", "push-pr");
    }
    if open_pr {
        return action("View PR", "view-pr");
    }
    if !on_default && !repository.upstream.is_empty() {
        return action("Create PR", "pr");
    }
    hint("Up to date", "Nothing to commit or push.")
}

/// Add everything and commit with `message`, cut to Python's ten thousand characters.
pub async fn commit_all(root: &Path, message: &str) -> Result<String> {
    require(!message.trim().is_empty(), 400, "Write a commit message.")?;
    git(root, &["add", "--all"]).await?;
    let message: String = message.chars().take(10_000).collect();
    git_with_timeout(root, &["commit", "-m", &message], LONG_TIMEOUT).await
}

/// Push the current branch to its upstream, or set the first remote as the upstream.
pub async fn push(root: &Path) -> Result<String> {
    let branch = try_git(root, &["branch", "--show-current"]).await;
    require(
        !branch.is_empty(),
        400,
        "Switch to a branch before pushing.",
    )?;
    if !try_git(root, &["rev-parse", "--abbrev-ref", "@{upstream}"])
        .await
        .is_empty()
    {
        return git_with_timeout(root, &["push"], LONG_TIMEOUT).await;
    }
    let remotes = lines(&try_git(root, &["remote"]).await);
    require(
        !remotes.is_empty(),
        400,
        "Add a remote in the Git panel before pushing.",
    )?;
    let remote = if remotes.iter().any(|name| name == "origin") {
        "origin".to_owned()
    } else {
        remotes[0].clone()
    };
    git_with_timeout(
        root,
        &["push", "--set-upstream", remote.as_str(), branch.as_str()],
        LONG_TIMEOUT,
    )
    .await
}

/// A created pull request, or the compare page the person writes one on when `gh` is absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CreatedPullRequest {
    pub url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub output: String,
    pub created: bool,
}

/// A pull request of the current branch into the default one: through `gh` when installed, else
/// the repository's compare page. Pushing first is part of the action.
pub async fn create_pr(root: &Path, title: &str, body: &str) -> Result<CreatedPullRequest> {
    let summary = summary(root, false).await?;
    let Some(state) = summary.repository else {
        return Err(Error::new(400, "This folder is not a Git repository."));
    };
    require(
        !state.branch.is_empty() && state.branch != state.default,
        400,
        format!(
            "Create a branch for this work first: pull requests go into {}.",
            if state.default.is_empty() {
                "the default branch"
            } else {
                state.default.as_str()
            }
        ),
    )?;
    if state.upstream.is_empty() || state.ahead > 0 {
        push(root).await?;
    }
    forget_pull_request(root, &state.branch);
    if which("gh").is_some() {
        let mut args = vec![
            "gh".to_owned(),
            "pr".to_owned(),
            "create".to_owned(),
            "--head".to_owned(),
            state.branch.clone(),
        ];
        if !state.default.is_empty() {
            args.extend(["--base".to_owned(), state.default.clone()]);
        }
        if title.trim().is_empty() {
            args.push("--fill".to_owned());
        } else {
            let title: String = title.chars().take(300).collect();
            let body: String = body.chars().take(20_000).collect();
            args.extend(["--title".to_owned(), title, "--body".to_owned(), body]);
        }
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = run(root, &borrowed, LONG_TIMEOUT).await?;
        let url = output
            .split_whitespace()
            .rev()
            .find(|word| word.starts_with("https://"))
            .unwrap_or("")
            .to_owned();
        return Ok(CreatedPullRequest {
            url,
            output,
            created: true,
        });
    }
    let Some(web) = state.web else {
        return Err(Error::new(
            400,
            "Install the GitHub CLI (gh), or add a GitHub remote, to open a pull request from here.",
        ));
    };
    let base = if state.default.is_empty() {
        "main"
    } else {
        state.default.as_str()
    };
    Ok(CreatedPullRequest {
        url: compare_url(&web, base, &state.branch),
        output: String::new(),
        created: false,
    })
}

/// A branch ref as one path segment: Python's `quote(ref, safe="")`.
fn encode_ref(reference: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(reference.len());
    for byte in reference.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

fn compare_url(web: &str, base: &str, branch: &str) -> String {
    format!(
        "{web}/compare/{}...{}?expand=1",
        encode_ref(base),
        encode_ref(branch)
    )
}

/// A branch name from the person: trimmed, at most two hundred characters and never an option.
pub fn branch_name(raw: &str) -> Result<String> {
    let name = raw.trim();
    require(!name.is_empty(), 400, "Name the branch.")?;
    require(
        !name.starts_with('-') && name.chars().count() <= 200,
        400,
        "Invalid branch name.",
    )?;
    Ok(name.to_owned())
}

/// A worktree of `project`'s repository on a new `branch` from `base` (else from what is checked
/// out), under `<home>/worktrees/<repository>/`.
pub async fn new_worktree(
    home: &Path,
    project: &Path,
    branch: &str,
    base: &str,
) -> Result<PathBuf> {
    let root = git_root(project).await?;
    let branch = branch_name(branch)?;
    git(&root, &["check-ref-format", "--branch", &branch]).await?;
    let existing = lines(
        &try_git(
            &root,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
        )
        .await,
    );
    require(
        !existing.iter().any(|name| name == &branch),
        409,
        format!("A branch named {branch} already exists. Choose another name."),
    )?;
    if !base.is_empty() {
        require(!base.starts_with('-'), 400, "Invalid base branch.")?;
        git(
            &root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{base}^{{commit}}"),
            ],
        )
        .await?;
    }
    let repository = root
        .file_name()
        .map(|name| sanitize(&name.to_string_lossy()))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "repository".to_owned());
    let parent = home.join("worktrees").join(repository);
    std::fs::create_dir_all(&parent).map_err(|error| {
        Error::new(
            500,
            format!("Could not create {}: {error}", parent.display()),
        )
    })?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() % 16u128.pow(6))
        .unwrap_or(0);
    let name = sanitize(&branch);
    let name: String = name.chars().take(60).collect();
    let target = parent.join(format!("{name}-{nanos:06x}"));
    let path = target.to_string_lossy().into_owned();
    let mut args = vec!["worktree", "add", "-b", &branch, &path];
    if !base.is_empty() {
        args.push(base);
    }
    git_with_timeout(&root, &args, LONG_TIMEOUT).await?;
    resolve(&target)
}

fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// The result of [`merge_back`]: Git's output and the branches and folders involved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergeBack {
    pub output: String,
    pub into: String,
    pub main: String,
    pub branch: String,
}

/// Merge the branch of a linked worktree into the branch checked out in the repository's main
/// folder. Refused, not half done, when either folder has changes of its own; a merge that
/// conflicts is aborted.
pub async fn merge_back(worktree: &Path) -> Result<MergeBack> {
    let root = git_root(worktree).await?;
    let main = main_worktree(&root).await;
    require(
        main != root,
        400,
        "This conversation is not in a linked worktree.",
    )?;
    let branch = try_git(&root, &["branch", "--show-current"]).await;
    require(!branch.is_empty(), 400, "The worktree is not on a branch.")?;
    let dirty = git(&root, &["status", "--porcelain=v1", "--untracked-files=no"]).await?;
    require(
        dirty.trim().is_empty(),
        409,
        "Commit the worktree's changes first: only commits are merged.",
    )?;
    let target = try_git(&main, &["branch", "--show-current"]).await;
    require(
        !target.is_empty(),
        409,
        "The main folder is not on a branch.",
    )?;
    require(
        target != branch,
        409,
        "The main folder has this branch checked out already.",
    )?;
    let dirty = git(&main, &["status", "--porcelain=v1", "--untracked-files=no"]).await?;
    require(
        dirty.trim().is_empty(),
        409,
        format!(
            "The main folder ({}) has uncommitted changes. Commit or stash them, then merge again.",
            main.display()
        ),
    )?;
    let output = match git_with_timeout(
        &main,
        &["merge", "--no-ff", "--no-edit", branch.as_str()],
        LONG_TIMEOUT,
    )
    .await
    {
        Ok(output) => output,
        Err(error) => {
            let _ = git(&main, &["merge", "--abort"]).await;
            return Err(Error::new(
                409,
                format!(
                    "The merge into {target} conflicts, so it was undone; nothing changed in {}. \
                     Merge in a terminal to resolve it.\n\n{error}",
                    main.display()
                ),
            ));
        }
    };
    Ok(MergeBack {
        output,
        into: target,
        main: main.to_string_lossy().into_owned(),
        branch,
    })
}

type PrKey = (PathBuf, String);
type PrCache = BTreeMap<PrKey, (Instant, Option<Map<String, Value>>)>;

static PULL_REQUESTS: Mutex<PrCache> = Mutex::new(BTreeMap::new());

fn pull_requests() -> std::sync::MutexGuard<'static, PrCache> {
    PULL_REQUESTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The open or last pull request of `branch`, through the GitHub CLI when it is installed and
/// signed in. A minute's cache: the header asks after every turn, and `gh` asks the network.
pub async fn pull_request(root: &Path, branch: &str) -> Option<Map<String, Value>> {
    if branch.is_empty() || which("gh").is_none() {
        return None;
    }
    let key = (root.to_path_buf(), branch.to_owned());
    {
        let cached = pull_requests();
        if let Some((at, found)) = cached.get(&key)
            && at.elapsed() < PR_TTL
        {
            return found.clone();
        }
    }
    let mut found = None;
    if let Ok(out) = run(
        root,
        &[
            "gh",
            "pr",
            "view",
            branch,
            "--json",
            "number,url,state,title",
        ],
        PR_TIMEOUT,
    )
    .await
        && let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&out)
        && data.get("url").is_some_and(truthy)
    {
        let mut entry = Map::new();
        for field in ["number", "url", "state", "title"] {
            entry.insert(
                field.to_owned(),
                data.get(field).cloned().unwrap_or(Value::Null),
            );
        }
        found = Some(entry);
    }
    pull_requests().insert(key, (Instant::now(), found.clone()));
    found
}

/// Drop a cached pull request, after the branch's pull request was created or changed.
pub fn forget_pull_request(root: &Path, branch: &str) {
    pull_requests().remove(&(root.to_path_buf(), branch.to_owned()));
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/bin:/usr/bin"));
    std::env::split_paths(&path)
        .map(|directory| directory.join(program))
        .find(|candidate| {
            candidate.metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

fn head_chars(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((index, _)) => text[..index].to_owned(),
        None => text.to_owned(),
    }
}

fn tail_chars(text: &str, limit: usize) -> String {
    let length = text.chars().count();
    if length <= limit {
        return text.to_owned();
    }
    text.char_indices()
        .nth(length - limit)
        .map_or_else(String::new, |(index, _)| text[index..].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_links_encode_both_refs() {
        let web = "https://github.com/example/project";
        let base = "release/#stable";
        for (branch, encoded) in [
            ("fix/#123", "fix%2F%23123"),
            ("feature/100%done", "feature%2F100%25done"),
            ("feature/a&b", "feature%2Fa%26b"),
            ("feature/中文", "feature%2F%E4%B8%AD%E6%96%87"),
        ] {
            assert_eq!(
                compare_url(web, base, branch),
                format!("{web}/compare/release%2F%23stable...{encoded}?expand=1")
            );
        }
    }
}
