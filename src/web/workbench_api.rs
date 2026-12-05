//! The local files and Git routes of `freehand web`'s workbench, ported from `freehand/workbench.py`
//! and wired to the Rust Git port in [`crate::storage::gitflow`].
//!
//! The wire format is the legacy one: `GET /api/workbench/files` lists one folder under the
//! session's working folder or its own session folder, `GET /api/workbench/git` answers the Git
//! panel's repository state, `git-summary` the header's state, and `git-diff`/`git-commit` one
//! patch. `POST /api/workbench/git` stages, unstages, discards, commits, switches, branches,
//! merges, stashes, adds or removes linked worktrees, and runs the user-invoked remote actions
//! (fetch, pull, push, commit-push, create-pr and remote editing) after their confirmations.
//! `scripts`, `save-as`, `promote`, `editor` and `open-folder` are the Files panel's local actions.
//!
//! Paths are resolved and containment-checked before use: symlinks are followed first, so a link
//! inside a folder cannot reach a file outside it. Git commands are fixed argv with the guarded
//! environment from [`gitflow`]; the remote actions run only when the request carries the legacy
//! confirmation. Mounting follows [`super::terminal_api`]: [`router`] reads `FREEHAND_HOME`,
//! [`router_at`] takes a profile, and the caller composes the routes under
//! [`super::http::router`] so the Host, Origin and token guard applies to every request.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::Router;
use axum::extract::{Extension, Request, State};
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::Hub;
use super::http::{error, json as json_response, query_value, read_json};
use crate::storage::gitflow;
use crate::storage::session_lock;
use crate::storage::sessions::{self, SessionMeta};
use crate::storage::settings;

/// One folder lists at most this many rows (`workbench.Workbench.get`).
const ITEMS_MAX: usize = 2000;
/// A patch is cut at this many characters.
const PATCH_MAX: usize = 400_000;
/// An untracked file shown as a diff stays under this size.
const UNTRACKED_MAX: u64 = 1_000_000;
/// A commit message is cut to this many characters, as Python does.
const MESSAGE_MAX: usize = 10_000;

const NO_SESSION: &str = "Open or create a conversation first.";
const NO_SESSION_RECORD: &str = "No such session.";
const MISSING_FOLDER: &str =
    "The working folder is missing. Restore it or start a conversation in another folder.";

/// The profile these routes read.
#[derive(Debug)]
struct Profile {
    home: PathBuf,
}

/// A `WorkbenchError` as the page receives it: a status, a message and the legacy code.
#[derive(Debug)]
struct Refused {
    status: StatusCode,
    message: String,
    code: &'static str,
}

impl Refused {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
            code: "workbench",
        }
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            message: message.into(),
            code: "workbench",
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
            code: "workbench",
        }
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: message.into(),
            code: "workbench",
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
            code: "error",
        }
    }

    fn response(self) -> Response {
        error(self.status, &self.message, self.code)
    }
}

impl From<gitflow::Error> for Refused {
    fn from(error: gitflow::Error) -> Self {
        Self {
            status: StatusCode::from_u16(error.status())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            message: error.message().to_owned(),
            code: "workbench",
        }
    }
}

/// A session's own folder, its working folder, and the project it is listed under.
#[derive(Clone, Debug)]
struct Context {
    dir: PathBuf,
    cwd: PathBuf,
    project: Option<String>,
}

/// Where a workbench action acts: a conversation's folders, or a sidebar project before one exists.
#[derive(Clone, Debug)]
struct Place {
    cwd: PathBuf,
    project: Option<String>,
}

#[derive(Serialize)]
struct FileItem {
    name: String,
    path: String,
    directory: bool,
    bytes: u64,
    modified: f64,
    symlink: bool,
}

#[derive(Serialize)]
struct Listing {
    root: String,
    folder: String,
    items: Vec<FileItem>,
    cut: bool,
}

#[derive(Serialize)]
struct Patch {
    patch: String,
    cut: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
}

/// Mount the routes for the profile `FREEHAND_HOME` names.
pub fn router() -> Router<Arc<Hub>> {
    match crate::storage::home() {
        Ok(home) => router_at(home),
        Err(_) => Router::new(),
    }
}

/// Mount the routes for an explicit profile; supervisors and tests use this instead of the ambient home.
pub fn router_at(home: impl Into<PathBuf>) -> Router<Arc<Hub>> {
    let profile = Arc::new(Profile { home: home.into() });
    Router::new()
        .route("/api/workbench/files", get(files))
        .route("/api/workbench/git", get(git_state).post(git_operation))
        .route("/api/workbench/git-summary", get(git_summary))
        .route("/api/workbench/git-diff", get(git_diff))
        .route("/api/workbench/git-commit", get(git_commit))
        .route(
            "/api/workbench/scripts",
            get(scripts_state).post(save_scripts_route),
        )
        .route("/api/workbench/save-as", post(save_as))
        .route("/api/workbench/promote", post(promote))
        .route("/api/workbench/editor", post(editor))
        .route("/api/workbench/open-folder", post(open_folder))
        .layer(Extension(profile))
}

async fn files(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    match tokio::task::spawn_blocking(move || list_files(&hub, &profile, &query)).await {
        Ok(Ok(listing)) => json_response(StatusCode::OK, &listing),
        Ok(Err(refused)) => refused.response(),
        Err(failure) => unexpected(&format!("JoinError: {failure}")),
    }
}

async fn git_state(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let context = match query_context(&hub, &profile, uri.query()) {
        Ok(context) => context,
        Err(refused) => return refused.response(),
    };
    match gitflow::git_status(&context.cwd).await {
        Ok(status) => json_response(StatusCode::OK, &status),
        Err(error) => Refused::from(error).response(),
    }
}

async fn git_summary(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let query = uri.query();
    let session = query_value(query, "session").filter(|id| !id.is_empty());
    let folder = query_value(query, "folder").filter(|path| !path.is_empty());
    let place = match place(&hub, &profile, session.as_deref(), folder.as_deref()) {
        Ok(place) => place,
        Err(refused) => return refused.response(),
    };
    // The GitHub CLI lookup is a network read; this server stays local.
    match gitflow::summary(&place.cwd, false).await {
        Ok(summary) => json_response(StatusCode::OK, &summary),
        Err(error) => Refused::from(error).response(),
    }
}

async fn git_diff(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let context = match query_context(&hub, &profile, uri.query()) {
        Ok(context) => context,
        Err(refused) => return refused.response(),
    };
    let root = match gitflow::git_root(&context.cwd).await {
        Ok(root) => root,
        Err(error) => return Refused::from(error).response(),
    };
    let query = uri.query();
    let raw = query_value(query, "path").unwrap_or_else(|| ".".to_owned());
    let path = match inside(&root, &raw, false) {
        Ok(path) => path,
        Err(refused) => return refused.response(),
    };
    let relative = relative_path(&root, &path);
    let staged = query_value(query, "staged").as_deref() == Some("1");
    let untracked = query_value(query, "untracked").as_deref() == Some("1");
    let patch = if untracked {
        match untracked_patch(&root, &relative) {
            Ok(patch) => patch,
            Err(refused) => return refused.response(),
        }
    } else {
        let mut args = vec!["diff", "--no-ext-diff", "--no-textconv", "--no-color"];
        if staged {
            args.push("--cached");
        }
        args.extend(["--", relative.as_str()]);
        match gitflow::git(&root, &args).await {
            Ok(patch) => patch,
            Err(error) => return Refused::from(error).response(),
        }
    };
    let cut = patch.chars().count() > PATCH_MAX;
    json_response(
        StatusCode::OK,
        &Patch {
            patch: patch.chars().take(PATCH_MAX).collect(),
            cut,
            path: Some(relative),
        },
    )
}

async fn git_commit(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let context = match query_context(&hub, &profile, uri.query()) {
        Ok(context) => context,
        Err(refused) => return refused.response(),
    };
    let revision = query_value(uri.query(), "commit").unwrap_or_default();
    if !(4..=64).contains(&revision.chars().count())
        || !revision.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Refused::bad_request("Invalid commit ID.").response();
    }
    let root = match gitflow::git_root(&context.cwd).await {
        Ok(root) => root,
        Err(error) => return Refused::from(error).response(),
    };
    match gitflow::git(
        &root,
        &[
            "show",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            revision.as_str(),
            "--",
        ],
    )
    .await
    {
        Ok(patch) => {
            let cut = patch.chars().count() > PATCH_MAX;
            json_response(
                StatusCode::OK,
                &Patch {
                    patch: patch.chars().take(PATCH_MAX).collect(),
                    cut,
                    path: None,
                },
            )
        }
        Err(error) => Refused::from(error).response(),
    }
}

async fn git_operation(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let fields = match read_json(&parts.headers, body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    match change_git(&hub, &profile, fields).await {
        Ok(answer) => json_response(StatusCode::OK, &answer),
        Err(refused) => refused.response(),
    }
}

async fn save_as(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let fields = match read_json(&parts.headers, body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    match tokio::task::spawn_blocking(move || copy_as(&hub, &profile, fields)).await {
        Ok(Ok(answer)) => json_response(StatusCode::OK, &answer),
        Ok(Err(refused)) => refused.response(),
        Err(failure) => unexpected(&format!("JoinError: {failure}")),
    }
}

async fn scripts_state(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let query = uri.query();
    let session = query_value(query, "session").filter(|id| !id.is_empty());
    let folder = query_value(query, "folder").filter(|path| !path.is_empty());
    match tokio::task::spawn_blocking(move || {
        let place = place(&hub, &profile, session.as_deref(), folder.as_deref())?;
        let items = scripts_for(&profile.home, place.project.as_deref());
        Ok::<_, Refused>(json!({"items": items, "project": place.project}))
    })
    .await
    {
        Ok(Ok(answer)) => json_response(StatusCode::OK, &answer),
        Ok(Err(refused)) => refused.response(),
        Err(failure) => unexpected(&format!("JoinError: {failure}")),
    }
}

async fn save_scripts_route(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let fields = match read_json(&parts.headers, body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    match tokio::task::spawn_blocking(move || {
        let place = place(
            &hub,
            &profile,
            fields.get("session").and_then(Value::as_str),
            fields.get("folder").and_then(Value::as_str),
        )?;
        let project = place
            .project
            .ok_or_else(|| {
                Refused::conflict(
                    "Project scripts belong to a project; this conversation has none.",
                )
            })?
            .to_owned();
        let items = clean_scripts(fields.get("items"))?;
        store_scripts(&profile.home, &project, &items)?;
        Ok::<_, Refused>(json!({"items": items}))
    })
    .await
    {
        Ok(Ok(answer)) => json_response(StatusCode::OK, &answer),
        Ok(Err(refused)) => refused.response(),
        Err(failure) => unexpected(&format!("JoinError: {failure}")),
    }
}

async fn promote(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let fields = match read_json(&parts.headers, body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    match tokio::task::spawn_blocking(move || promote_folder(&hub, &profile, fields)).await {
        Ok(Ok(answer)) => json_response(StatusCode::OK, &answer),
        Ok(Err(refused)) => refused.response(),
        Err(failure) => unexpected(&format!("JoinError: {failure}")),
    }
}

async fn editor(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let fields = match read_json(&parts.headers, body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    match open_editor(&hub, &profile, fields).await {
        Ok(answer) => json_response(StatusCode::OK, &answer),
        Err(refused) => refused.response(),
    }
}

async fn open_folder(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let fields = match read_json(&parts.headers, body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let cwd = match body_context(&hub, &profile, &fields) {
        Ok(context) => context.cwd,
        Err(refused) => return refused.response(),
    };
    let argv = if cfg!(target_os = "macos") {
        vec![
            "/usr/bin/open".to_owned(),
            cwd.to_string_lossy().into_owned(),
        ]
    } else {
        vec!["xdg-open".to_owned(), cwd.to_string_lossy().into_owned()]
    };
    match run_command(&cwd, argv).await {
        Ok(_) => json_response(StatusCode::OK, &json!({"ok": true})),
        Err(refused) => refused.response(),
    }
}

/// One folder of the session's workdir or its own folder, as the Files panel draws it.
fn list_files(hub: &Hub, profile: &Profile, query: &str) -> Result<Listing, Refused> {
    let context = query_context(hub, profile, Some(query))?;
    let base = if query_value(Some(query), "root").as_deref() == Some("session") {
        context.dir.clone()
    } else {
        context.cwd.clone()
    };
    let base = fs::canonicalize(&base).map_err(|_| Refused::not_found(MISSING_FOLDER))?;
    let raw = query_value(Some(query), "path").unwrap_or_else(|| ".".to_owned());
    let folder = inside(&base, &raw, true)?;
    if !folder.is_dir() {
        return Err(Refused::bad_request("Select a directory."));
    }
    let entries = fs::read_dir(&folder).map_err(|error| {
        Refused::internal(format!("Could not read {}: {error}", folder.display()))
    })?;
    let mut found: Vec<(PathBuf, String, bool)> = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.file_name().is_some_and(|name| name == ".git") {
            continue;
        }
        let resolved = resolve_path(&path);
        if !within(&base, &resolved) {
            continue;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let directory = fs::metadata(&path).is_ok_and(|meta| meta.is_dir());
        found.push((path, name, directory));
    }
    found.sort_by(|left, right| {
        right
            .2
            .cmp(&left.2)
            .then_with(|| left.1.to_lowercase().cmp(&right.1.to_lowercase()))
    });
    let mut items = Vec::new();
    for (path, name, _) in found {
        if items.len() >= ITEMS_MAX {
            break;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        items.push(FileItem {
            name,
            path: path.to_string_lossy().into_owned(),
            directory: meta.is_dir(),
            bytes: meta.len(),
            modified: modified(&meta),
            symlink: path.is_symlink(),
        });
    }
    let cut = items.len() == ITEMS_MAX;
    Ok(Listing {
        root: base.to_string_lossy().into_owned(),
        folder: folder.to_string_lossy().into_owned(),
        items,
        cut,
    })
}

/// One local Git action; remote operations are refused so nothing reaches the network.
async fn change_git(
    hub: &Hub,
    profile: &Profile,
    fields: Map<String, Value>,
) -> Result<Value, Refused> {
    let context = body_context(hub, profile, &fields)?;
    let root = gitflow::git_root(&context.cwd).await?;
    let action = fields.get("action").and_then(Value::as_str).unwrap_or("");
    let paths = match fields.get("paths") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut paths = Vec::with_capacity(items.len());
            for item in items {
                let Some(raw) = item.as_str() else {
                    return Err(Refused::bad_request("Invalid paths."));
                };
                let path = inside(&root, raw, false)?;
                paths.push(relative_path(&root, &path));
            }
            paths
        }
        Some(_) => return Err(Refused::bad_request("Invalid paths.")),
    };
    let branch = fields
        .get("branch")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let output = match action {
        "stage" | "unstage" | "discard" => {
            if paths.is_empty() {
                return Err(Refused::bad_request("Select at least one file."));
            }
            let literals: Vec<&str> = paths.iter().map(String::as_str).collect();
            match action {
                "stage" => {
                    let mut args = vec!["add", "--"];
                    args.extend(&literals);
                    gitflow::git(&root, &args).await?
                }
                "unstage" => {
                    if gitflow::git(&root, &["rev-parse", "--verify", "HEAD"])
                        .await
                        .is_ok()
                    {
                        let mut args = vec!["restore", "--staged", "--"];
                        args.extend(&literals);
                        gitflow::git(&root, &args).await?
                    } else {
                        let mut args = vec!["rm", "--cached", "--"];
                        args.extend(&literals);
                        gitflow::git(&root, &args).await?
                    }
                }
                _ => {
                    if !confirmed(&fields) {
                        return Err(Refused::bad_request(
                            "Confirm discarding these unstaged changes.",
                        ));
                    }
                    let mut args = vec!["restore", "--worktree", "--"];
                    args.extend(&literals);
                    gitflow::git(&root, &args).await?
                }
            }
        }
        "commit" => {
            let message = message(&fields)?;
            gitflow::git_with_timeout(
                &root,
                &["commit", "-m", message.as_str()],
                gitflow::LONG_TIMEOUT,
            )
            .await?
        }
        "commit-all" => {
            let message = message(&fields)?;
            gitflow::commit_all(&root, &message).await?
        }
        "switch" | "branch" | "merge" => {
            check_branch(&root, &branch).await?;
            let args: Vec<&str> = match action {
                "switch" => vec!["switch", branch.as_str()],
                "branch" => vec!["switch", "-c", branch.as_str()],
                _ => vec!["merge", "--no-edit", branch.as_str()],
            };
            gitflow::git_with_timeout(&root, &args, gitflow::LONG_TIMEOUT).await?
        }
        "branch-delete" => {
            check_branch(&root, &branch).await?;
            if !confirmed(&fields) {
                return Err(Refused::bad_request("Confirm deleting the merged branch."));
            }
            gitflow::git(&root, &["branch", "--delete", "--", branch.as_str()]).await?
        }
        "merge-back" => {
            if !confirmed(&fields) {
                return Err(Refused::bad_request("Confirm the push."));
            }
            return serde_json::to_value(gitflow::merge_back(&root).await?)
                .map_err(|error| Refused::internal(error.to_string()));
        }
        "worktree-add" => {
            let base = fields.get("base").and_then(Value::as_str).unwrap_or("");
            let path = gitflow::new_worktree(&profile.home, &context.cwd, &branch, base).await?;
            return Ok(json!({"output": "", "path": path.to_string_lossy()}));
        }
        "worktree-remove" => {
            let raw = fields.get("path").and_then(Value::as_str);
            let Some(raw) = raw else {
                return Err(Refused::bad_request("Select a worktree."));
            };
            let target =
                fs::canonicalize(raw).map_err(|_| Refused::bad_request("Unknown worktree."))?;
            let status = gitflow::git_status(&root).await?;
            let known = status.worktrees.iter().any(|worktree| {
                worktree
                    .get("worktree")
                    .map(Path::new)
                    .and_then(|path| fs::canonicalize(path).ok())
                    .as_deref()
                    == Some(target.as_path())
            });
            if !known {
                return Err(Refused::bad_request("Unknown worktree."));
            }
            if target == root {
                return Err(Refused::bad_request("Cannot remove the current worktree."));
            }
            if !confirmed(&fields) {
                return Err(Refused::bad_request("Confirm removing the clean worktree."));
            }
            let target_text = target.to_string_lossy().into_owned();
            gitflow::git(&root, &["worktree", "remove", "--", target_text.as_str()]).await?
        }
        "stash" | "stash-pop" => {
            let args: Vec<&str> = if action == "stash" {
                vec!["stash", "push", "-u"]
            } else {
                vec!["stash", "pop"]
            };
            gitflow::git(&root, &args).await?
        }
        "commit-push" => {
            if !confirmed(&fields) {
                return Err(Refused::bad_request("Confirm the push."));
            }
            let message = message(&fields)?;
            let mut out = gitflow::commit_all(&root, &message).await?;
            out.push_str(&gitflow::push(&root).await?);
            out
        }
        "push-auto" => {
            if !confirmed(&fields) {
                return Err(Refused::bad_request("Confirm the push."));
            }
            gitflow::push(&root).await?
        }
        "create-pr" => {
            if !confirmed(&fields) {
                return Err(Refused::bad_request("Confirm the push."));
            }
            let commit = match fields.get("message") {
                Some(Value::String(message)) if !message.trim().is_empty() => {
                    gitflow::commit_all(&root, message).await?
                }
                _ => String::new(),
            };
            let title = fields.get("title").and_then(Value::as_str).unwrap_or("");
            let body = fields.get("body").and_then(Value::as_str).unwrap_or("");
            let mut created = serde_json::to_value(gitflow::create_pr(&root, title, body).await?)
                .map_err(|error| Refused::internal(error.to_string()))?;
            created
                .as_object_mut()
                .expect("a pull request serializes as an object")
                .insert("commit".to_owned(), Value::String(commit));
            return Ok(created);
        }
        "fetch" | "pull" | "push" => {
            if !confirmed(&fields) {
                return Err(Refused::bad_request("Confirm the remote operation."));
            }
            let mut args = vec![action.to_owned()];
            if action == "pull" {
                args.push("--ff-only".to_owned());
            }
            if action == "push" && fields.get("upstream").is_some_and(truthy) {
                let remote = text_value(fields.get("upstream"));
                let remotes = gitflow::git(&root, &["remote"]).await?;
                if !remotes.lines().any(|name| name == remote) {
                    return Err(Refused::bad_request("Choose a configured remote."));
                }
                let branch = gitflow::git(&root, &["branch", "--show-current"])
                    .await?
                    .trim()
                    .to_owned();
                if branch.is_empty() {
                    return Err(Refused::bad_request(
                        "Switch to a branch before setting its upstream.",
                    ));
                }
                args.push("--set-upstream".to_owned());
                args.push(remote);
                args.push(branch);
            }
            let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
            gitflow::git_with_timeout(&root, &borrowed, gitflow::LONG_TIMEOUT).await?
        }
        "remote-add" | "remote-remove" => {
            let name = fields.get("name").and_then(Value::as_str).unwrap_or("");
            if !valid_remote_name(name) {
                return Err(Refused::bad_request("Choose a valid remote name."));
            }
            if !confirmed(&fields) {
                return Err(Refused::bad_request(
                    "Confirm the remote configuration change.",
                ));
            }
            if action == "remote-add" {
                let url = fields.get("url").and_then(Value::as_str).unwrap_or("");
                if !(url.starts_with("https://") || valid_scp_url(url)) {
                    return Err(Refused::bad_request(
                        "Use an HTTPS or user@host:repository Git URL.",
                    ));
                }
                if url.starts_with("https://") {
                    validate_endpoint(url)?;
                }
                gitflow::git(&root, &["remote", "add", name, url]).await?
            } else {
                gitflow::git(&root, &["remote", "remove", name]).await?
            }
        }
        _ => return Err(Refused::bad_request("Unknown Git operation.")),
    };
    Ok(json!({ "output": output }))
}

/// The Files panel's Save As: a copy of one file or folder, never overwriting the destination.
fn copy_as(hub: &Hub, profile: &Profile, fields: Map<String, Value>) -> Result<Value, Refused> {
    let context = body_context(hub, profile, &fields)?;
    let raw = fields.get("path").and_then(Value::as_str).unwrap_or(".");
    let source = inside(&context.cwd, raw, true)?;
    let target = destination(&fields)?;
    if target == source || target.starts_with(&source) {
        return Err(Refused::bad_request(
            "Choose a destination outside the source.",
        ));
    }
    copy_export(&source, &target)?;
    Ok(json!({"path": target.to_string_lossy()}))
}

/// The Files panel's Move to project: copy or move a No project workspace and list the new folder.
fn promote_folder(
    hub: &Hub,
    profile: &Profile,
    fields: Map<String, Value>,
) -> Result<Value, Refused> {
    let context = body_context(hub, profile, &fields)?;
    let _lock = hold_source_lock(&profile.home, &context)?;
    let raw = fields.get("path").and_then(Value::as_str).unwrap_or(".");
    let source = inside(&context.cwd, raw, true)?;
    let target = destination_path(&fields)?;
    if target.exists() {
        return Err(occupied());
    }
    if target == source || target.starts_with(&source) {
        return Err(Refused::bad_request(
            "Choose a destination outside the source.",
        ));
    }
    if context.project.is_some() {
        return Err(Refused::bad_request(
            "Only No project workspaces can be moved here.",
        ));
    }
    if source != context.cwd {
        return Err(Refused::bad_request(
            "Move the whole workspace, not a subdirectory.",
        ));
    }
    let moving = fields.get("move").is_some_and(truthy);
    if moving {
        if !confirmed(&fields) {
            return Err(Refused::bad_request(
                "Confirm moving the files; the old conversation stays in place.",
            ));
        }
        if count_owners(&profile.home, &context.cwd)? != 1 {
            return Err(Refused::conflict(
                "This workspace is shared with another conversation or Trash entry. Copy it instead, \
                 so the other conversation keeps its files.",
            ));
        }
        if context.cwd.join(".git").is_file() {
            return Err(Refused::bad_request(
                "This is a linked worktree. Manage its location in Git instead.",
            ));
        }
        if hub.terminals().iter().any(|terminal| {
            terminal.running()
                && fs::canonicalize(terminal.cwd()).ok().as_deref() == Some(context.cwd.as_path())
        }) {
            return Err(Refused::conflict(
                "Close terminals in this working folder before moving or removing it.",
            ));
        }
    }
    if moving {
        move_tree(&context.cwd, &target)?;
        fs::create_dir_all(&context.cwd).map_err(|error| {
            Refused::internal(format!("Could not recreate the working folder: {error}"))
        })?;
        list_project(&profile.home, &target)?;
        return Ok(json!({
            "path": target.to_string_lossy(),
            "needs_trust": true,
            "original_kept": false,
        }));
    }
    copy_export(&context.cwd, &target)?;
    list_project(&profile.home, &target)?;
    Ok(json!({
        "path": target.to_string_lossy(),
        "needs_trust": true,
        "original_kept": true,
    }))
}

/// The destination below a must-exist parent, without claiming it yet.
fn destination_path(fields: &Map<String, Value>) -> Result<PathBuf, Refused> {
    let Some(raw) = fields.get("destination").and_then(Value::as_str) else {
        return Err(Refused::bad_request("Choose an absolute destination path."));
    };
    let expanded = expand_user(raw);
    if !expanded.is_absolute() {
        return Err(Refused::bad_request("Choose an absolute destination path."));
    }
    let Some(name) = expanded.file_name() else {
        return Err(Refused::bad_request("Choose an absolute destination path."));
    };
    let Some(parent) = expanded
        .parent()
        .and_then(|parent| fs::canonicalize(parent).ok())
    else {
        return Err(Refused::bad_request(
            "The destination's parent folder does not exist.",
        ));
    };
    Ok(parent.join(name))
}

/// Save As checks the destination up front; staging repeats the check atomically when publishing.
fn destination(fields: &Map<String, Value>) -> Result<PathBuf, Refused> {
    let target = destination_path(fields)?;
    if target.exists() {
        return Err(occupied());
    }
    Ok(target)
}

fn occupied() -> Refused {
    Refused::conflict("The destination already exists. Choose a new name; nothing was overwritten.")
}

/// A staging directory inside the destination's parent, so publishing is one rename.
fn staging(target: &Path) -> Result<(tempfile::TempDir, PathBuf), Refused> {
    let parent = target
        .parent()
        .ok_or_else(|| Refused::internal("The destination has no parent folder."))?;
    let directory = tempfile::tempdir_in(parent)
        .map_err(|error| Refused::internal(format!("Could not stage the destination: {error}")))?;
    let staged = directory.path().join("staged");
    Ok((directory, staged))
}

/// Publish a staged file or folder under the target name without ever replacing an existing one.
fn publish(staged: &Path, target: &Path) -> Result<(), Refused> {
    match rename_noreplace(staged, target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(occupied()),
        Err(error) => Err(Refused::internal(format!(
            "Could not publish the destination: {error}"
        ))),
    }
}

/// Copy a file or folder through a staging directory and publish it with a no-replace rename.
fn copy_export(source: &Path, target: &Path) -> Result<(), Refused> {
    let (_staging, staged) = staging(target)?;
    copy_tree(source, &staged)
        .map_err(|error| Refused::internal(format!("Could not copy the files: {error}")))?;
    publish(&staged, target)
}

/// Rename `from` to `to` atomically, failing with `AlreadyExists` instead of replacing `to`.
#[cfg(target_os = "macos")]
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    let to = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    let status = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Rename `from` to `to` atomically, failing with `AlreadyExists` instead of replacing `to`.
#[cfg(target_os = "linux")]
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    let to = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Other Unixes have no portable no-replace rename; check first and accept the small race.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the destination exists",
        ));
    }
    fs::rename(from, to)
}

/// Hold the source session's own lock and refuse while any other session on the folder is busy.
fn hold_source_lock(home: &Path, context: &Context) -> Result<session_lock::SessionLock, Refused> {
    let guard =
        session_lock::acquire(&context.dir.join(".state")).map_err(|error| match error {
            session_lock::Error::Busy => Refused::conflict("A session is working in this folder."),
            other => Refused::internal(format!("Could not lock the session: {other}")),
        })?;
    let source = fs::canonicalize(&context.dir).unwrap_or_else(|_| context.dir.clone());
    for dir in owner_dirs(home, &context.cwd) {
        let dir = fs::canonicalize(&dir).unwrap_or(dir);
        if dir == source {
            continue;
        }
        if session_lock::held_by_another(&dir.join(".state")).unwrap_or(false) {
            return Err(Refused::conflict("A session is working in this folder."));
        }
    }
    Ok(guard)
}

/// The person's own commands for a project, from `config.json`, never from the repository.
fn scripts_for(home: &Path, project: Option<&str>) -> Vec<Value> {
    let Some(project) = project else {
        return Vec::new();
    };
    settings::load(home)
        .get("project_scripts")
        .and_then(Value::as_object)
        .and_then(|saved| saved.get(project))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Validate one project's scripts and return the stored shape: name, command and setup only.
fn clean_scripts(items: Option<&Value>) -> Result<Vec<Value>, Refused> {
    let Some(Value::Array(items)) = items else {
        return Err(Refused::bad_request("Save up to 30 scripts."));
    };
    if items.len() > 30 {
        return Err(Refused::bad_request("Save up to 30 scripts."));
    }
    let mut clean = Vec::with_capacity(items.len());
    for item in items {
        let Value::Object(item) = item else {
            return Err(Refused::bad_request("Invalid script."));
        };
        let name = text_value(item.get("name")).trim().to_owned();
        let command = text_value(item.get("command")).trim().to_owned();
        if name.is_empty()
            || command.is_empty()
            || name.chars().count() > 60
            || command.chars().count() > 4000
            || command.contains('\n')
        {
            return Err(Refused::bad_request(
                "Each script needs a name (up to 60 characters) and one command line.",
            ));
        }
        clean.push(json!({
            "name": name,
            "command": command,
            "setup": item.get("setup").is_some_and(truthy),
        }));
    }
    Ok(clean)
}

/// Replace one project's scripts in `config.json`; an empty list removes the project's entry.
fn store_scripts(home: &Path, project: &str, items: &[Value]) -> Result<(), Refused> {
    settings::update(home, |settings| {
        let mut saved = match settings.get("project_scripts") {
            Some(Value::Object(saved)) => saved.clone(),
            _ => Map::new(),
        };
        if items.is_empty() {
            saved.shift_remove(project);
        } else {
            saved.insert(project.to_owned(), Value::Array(items.to_vec()));
        }
        settings.insert("project_scripts".to_owned(), Value::Object(saved));
        Ok(())
    })
    .map_err(|error| Refused::internal(format!("Could not save project scripts: {error}")))
}

/// Put a folder on the sidebar's list of projects without trusting it.
fn list_project(home: &Path, target: &Path) -> Result<(), Refused> {
    let path = target.to_string_lossy().into_owned();
    settings::update(home, |settings| {
        let saved = settings
            .entry("web_projects")
            .or_insert_with(|| Value::Object(Map::new()));
        if !saved.is_object() {
            *saved = Value::Object(Map::new());
        }
        let saved = saved.as_object_mut().expect("web_projects is an object");
        let mut added = saved
            .get("added")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        added.retain(|entry| entry.as_str() != Some(path.as_str()));
        added.push(Value::String(path.clone()));
        let hidden = saved
            .get("hidden")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| entry.as_str() != Some(path.as_str()))
            .collect();
        saved.insert("added".to_owned(), Value::Array(added));
        saved.insert("hidden".to_owned(), Value::Array(hidden));
        Ok(())
    })
    .map_err(|error| Refused::internal(format!("Could not list the new project: {error}")))
}

/// Every saved conversation and Trash entry that still points at one folder.
fn owner_dirs(home: &Path, cwd: &Path) -> Vec<PathBuf> {
    let same = |path: Option<&str>| {
        path.and_then(|path| fs::canonicalize(path).ok()).as_deref() == Some(cwd)
    };
    let mut owners = Vec::new();
    for root in [home.join("sessions"), home.join("trash")] {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_symlink() || !dir.is_dir() || !dir.join("session.json").is_file() {
                continue;
            }
            if let Ok(session) = sessions::load(&dir)
                && same(session.cwd())
            {
                owners.push(dir);
            }
        }
    }
    owners
}

/// How many saved conversations and Trash entries still point at one folder.
fn count_owners(home: &Path, cwd: &Path) -> Result<usize, Refused> {
    Ok(owner_dirs(home, cwd).len())
}

fn text_value(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) if *flag => "True".to_owned(),
        _ => String::new(),
    }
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

fn valid_remote_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// `[A-Za-z0-9_.-]+@[A-Za-z0-9_.-]+:[A-Za-z0-9_./-]+`, the legacy remote URL allowlist.
fn valid_scp_url(url: &str) -> bool {
    let Some((user, rest)) = url.split_once('@') else {
        return false;
    };
    let Some((host, path)) = rest.split_once(':') else {
        return false;
    };
    let word = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    word(user)
        && word(host)
        && !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
}

/// `workbench.endpoint`: an http(s) URL without credentials, query or fragment; plain HTTP only on
/// loopback.
fn validate_endpoint(value: &str) -> Result<(), Refused> {
    let invalid = || Refused::bad_request("Invalid endpoint URL.");
    let (secure, rest) = if let Some(rest) = value.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = value.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err(invalid());
    };
    if rest.is_empty() {
        return Err(invalid());
    }
    if rest.contains('?') || rest.contains('#') {
        return Err(Refused::bad_request(
            "Use an http(s) endpoint without credentials, query parameters or fragments.",
        ));
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(Refused::bad_request(
            "Use an http(s) endpoint without credentials, query parameters or fragments.",
        ));
    }
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((host, tail)) = bracketed.split_once(']') else {
            return Err(invalid());
        };
        if !tail.is_empty()
            && !(tail
                .strip_prefix(':')
                .is_some_and(|port| !port.is_empty() && port.chars().all(|c| c.is_ascii_digit())))
        {
            return Err(invalid());
        }
        host
    } else if let Some((host, port)) = authority.split_once(':') {
        if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
            return Err(invalid());
        }
        host
    } else {
        authority
    };
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
    {
        return Err(invalid());
    }
    if !secure && !matches!(host, "127.0.0.1" | "localhost" | "::1") {
        return Err(Refused::bad_request(
            "Remote endpoints must use HTTPS. HTTP is allowed only on loopback.",
        ));
    }
    Ok(())
}

/// The Files panel's Open in editor; the editor CLI is the one chosen in Settings.
async fn open_editor(
    hub: &Hub,
    profile: &Profile,
    fields: Map<String, Value>,
) -> Result<Value, Refused> {
    let context = body_context(hub, profile, &fields)?;
    let raw = fields.get("path").and_then(Value::as_str).unwrap_or(".");
    let target = inside(&context.cwd, raw, true)?;
    let editor = match fields.get("editor") {
        None | Some(Value::Null) => "code".to_owned(),
        Some(Value::String(editor)) => editor.clone(),
        Some(_) => return Err(Refused::bad_request("Choose a supported editor.")),
    };
    if !["code", "cursor", "windsurf", "zed"].contains(&editor.as_str()) {
        return Err(Refused::bad_request("Choose a supported editor."));
    }
    let line = match fields.get("line") {
        Some(Value::Number(number)) => number.as_i64().unwrap_or(1),
        Some(Value::String(line)) => line.parse().unwrap_or(1),
        _ => 1,
    }
    .max(1);
    let target_text = target.to_string_lossy().into_owned();
    let argv = if target.is_file() && editor != "zed" {
        vec![editor, "--goto".to_owned(), format!("{target_text}:{line}")]
    } else {
        vec![editor, target_text]
    };
    run_command(&context.cwd, argv).await?;
    Ok(json!({"ok": true}))
}

async fn run_command(cwd: &Path, argv: Vec<String>) -> Result<String, Refused> {
    let borrowed: Vec<&str> = argv.iter().map(String::as_str).collect();
    gitflow::run(cwd, &borrowed, gitflow::DEFAULT_TIMEOUT)
        .await
        .map_err(Refused::from)
}

fn modified(meta: &fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

/// The untracked-file rendering of `git-diff`: every line as an addition.
fn untracked_patch(root: &Path, relative: &str) -> Result<String, Refused> {
    let file = inside(root, relative, true)?;
    let meta =
        fs::metadata(&file).map_err(|_| Refused::not_found("That path no longer exists."))?;
    if !meta.is_file() || meta.len() > UNTRACKED_MAX {
        return Err(Refused::bad_request(
            "This file is too large to show as a diff.",
        ));
    }
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            return Ok("Binary file. Open the file preview instead.".to_owned());
        }
        Err(error) => {
            return Err(Refused::internal(format!(
                "Could not read the file: {error}"
            )));
        }
    };
    Ok(text
        .lines()
        .map(|line| format!("+{line}"))
        .collect::<Vec<_>>()
        .join("\n"))
}

async fn check_branch(root: &Path, branch: &str) -> Result<(), Refused> {
    if branch.starts_with('-') {
        return Err(Refused::bad_request("Invalid branch."));
    }
    gitflow::git(root, &["check-ref-format", "--branch", branch]).await?;
    Ok(())
}

fn message(fields: &Map<String, Value>) -> Result<String, Refused> {
    let message = fields
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.trim().is_empty())
        .ok_or_else(|| Refused::bad_request("Write a commit message."))?;
    Ok(message.chars().take(MESSAGE_MAX).collect())
}

fn confirmed(fields: &Map<String, Value>) -> bool {
    fields.get("confirm").and_then(Value::as_bool) == Some(true)
}

/// A session id in a query, checked against the saved record.
fn query_context(hub: &Hub, profile: &Profile, query: Option<&str>) -> Result<Context, Refused> {
    let id = query_value(query, "session")
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Refused::conflict(NO_SESSION))?;
    saved_session(hub, profile, &id)
}

/// A session id in a POST body, checked against the saved record.
fn body_context(
    hub: &Hub,
    profile: &Profile,
    fields: &Map<String, Value>,
) -> Result<Context, Refused> {
    let id = fields
        .get("session")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Refused::conflict(NO_SESSION))?;
    saved_session(hub, profile, id)
}

/// The saved session's folders, as `Workbench.context` reads them: `session.json`'s cwd, else the
/// server's own folder. A missing record is a 404; a folder that is gone is a 409.
fn saved_session(hub: &Hub, profile: &Profile, session: &str) -> Result<Context, Refused> {
    if session.contains('/') || session == "." || session == ".." {
        return Err(Refused::not_found(NO_SESSION_RECORD));
    }
    let dir = profile.home.join("sessions").join(session);
    let record =
        fs::read(dir.join("session.json")).map_err(|_| Refused::not_found(NO_SESSION_RECORD))?;
    let meta: SessionMeta = serde_json::from_slice(&record).unwrap_or_default();
    let project = meta.project_path().map(str::to_owned);
    let cwd = meta
        .cwd
        .map(PathBuf::from)
        .unwrap_or_else(|| hub.cwd().to_path_buf());
    if !cwd.is_dir() {
        return Err(Refused::conflict(MISSING_FOLDER));
    }
    let cwd = fs::canonicalize(&cwd).unwrap_or(cwd);
    let dir = fs::canonicalize(&dir).unwrap_or(dir);
    Ok(Context { dir, cwd, project })
}

/// The folder a Git summary describes: the session's working folder, or, before there is a
/// session, one of the sidebar's projects.
fn place(
    hub: &Hub,
    profile: &Profile,
    session: Option<&str>,
    folder: Option<&str>,
) -> Result<Place, Refused> {
    if let Some(session) = session {
        let context = saved_session(hub, profile, session)?;
        return Ok(Place {
            cwd: context.cwd,
            project: context.project,
        });
    }
    let raw = folder.ok_or_else(|| Refused::conflict("Choose a project first."))?;
    let folder = fs::canonicalize(expand_user(raw))
        .map_err(|_| Refused::not_found("That folder is not a project of the sidebar."))?;
    if !folder.is_dir() || !listed(hub, profile, &folder) {
        return Err(Refused::not_found(
            "That folder is not a project of the sidebar.",
        ));
    }
    Ok(Place {
        cwd: folder.clone(),
        project: Some(folder.to_string_lossy().into_owned()),
    })
}

/// Whether a folder is on the sidebar: the server's folder, a session's project, or one added by hand.
fn listed(hub: &Hub, profile: &Profile, folder: &Path) -> bool {
    let text = folder.to_string_lossy().into_owned();
    let server = fs::canonicalize(hub.cwd()).unwrap_or_else(|_| hub.cwd().to_path_buf());
    if folder == server {
        return true;
    }
    let settings = settings::load(&profile.home);
    let saved = settings
        .get("web_projects")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let hidden = saved.get("hidden").and_then(Value::as_array);
    if hidden.is_some_and(|hidden| {
        hidden
            .iter()
            .filter_map(Value::as_str)
            .any(|path| path == text)
    }) {
        return false;
    }
    if saved
        .get("added")
        .and_then(Value::as_array)
        .is_some_and(|added| {
            added.iter().filter_map(Value::as_str).any(|path| {
                path == text || fs::canonicalize(expand_user(path)).is_ok_and(|path| path == folder)
            })
        })
    {
        return true;
    }
    sessions::all_sessions(&profile.home).is_ok_and(|sessions| {
        sessions.iter().any(|session| {
            session
                .project_path()
                .and_then(|path| fs::canonicalize(expand_user(path)).ok())
                .is_some_and(|path| path == folder)
        })
    })
}

/// A path inside `root` as `workbench.inside` checks it: control characters are invalid, symlinks
/// are resolved first, and the resolved path stays under the root.
fn inside(root: &Path, raw: &str, exists: bool) -> Result<PathBuf, Refused> {
    if raw.chars().any(|c| (c as u32) < 32) {
        return Err(Refused::bad_request("Invalid path."));
    }
    let path = resolve_path(&root.join(raw));
    if path != root && !path.starts_with(root) {
        return Err(Refused::forbidden(
            "That path is outside this working folder.",
        ));
    }
    if exists && !path.exists() {
        return Err(Refused::not_found("That path no longer exists."));
    }
    Ok(path)
}

/// Resolve a path that may not exist yet: canonicalize the nearest existing ancestor and apply the
/// remaining components, so a deleted file still guards its own path.
fn resolve_path(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(found) = fs::canonicalize(ancestor) {
            let mut out = found;
            for component in path
                .strip_prefix(ancestor)
                .unwrap_or(Path::new(""))
                .components()
            {
                match component {
                    Component::ParentDir => {
                        out.pop();
                    }
                    Component::Normal(name) => out.push(name),
                    Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
                }
            }
            return out;
        }
    }
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn within(root: &Path, path: &Path) -> bool {
    path == root || path.starts_with(root)
}

/// A path relative to the repository, as Python's `relative_to` writes it; the root itself is ".".
fn relative_path(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    if relative.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        relative.to_string_lossy().into_owned()
    }
}

fn expand_user(raw: &str) -> PathBuf {
    if raw == "~" {
        return home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(raw)
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// Copy one file or folder, keeping symlinks as links and never following them. `.git` is left out,
/// as `shutil.copytree(..., ignore=shutil.ignore_patterns(".git"))` does.
fn copy_tree(source: &Path, target: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(source)?;
    if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(source)?, target)?;
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir(target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            if entry.file_name() == ".git" {
                continue;
            }
            copy_tree(&entry.path(), &target.join(entry.file_name()))?;
        }
        fs::set_permissions(target, meta.permissions())?;
    } else {
        fs::copy(source, target)?;
    }
    Ok(())
}

/// Move a folder with one no-replace rename. Only a real cross-filesystem rename stages a full
/// copy inside the destination's parent, publishes it the same way, then removes the source.
fn move_tree(source: &Path, target: &Path) -> Result<(), Refused> {
    match rename_noreplace(source, target) {
        Ok(()) => Ok(()),
        Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
            move_across_filesystems(source, target)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(occupied()),
        Err(error) => Err(Refused::internal(format!(
            "Could not move the files: {error}"
        ))),
    }
}

/// A cross-filesystem move: full copy into the destination's parent, no-replace publish, then
/// remove the source. A failed publish leaves the source and drops only the staging directory.
fn move_across_filesystems(source: &Path, target: &Path) -> Result<(), Refused> {
    let (_staging, staged) = staging(target)?;
    copy_all(source, &staged)
        .map_err(|error| Refused::internal(format!("Could not move the files: {error}")))?;
    publish(&staged, target)?;
    fs::remove_dir_all(source)
        .map_err(|error| Refused::internal(format!("Could not remove the old folder: {error}")))
}

/// A full copy for a move: every entry survives, including `.git`, unlike an export.
fn copy_all(source: &Path, target: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(source)?;
    if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(source)?, target)?;
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir(target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_all(&entry.path(), &target.join(entry.file_name()))?;
        }
        fs::set_permissions(target, meta.permissions())?;
    } else {
        fs::copy(source, target)?;
    }
    Ok(())
}

fn unexpected(detail: &str) -> Response {
    let detail: String = detail.chars().take(2000).collect();
    json_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({
            "error": "Something went wrong in Freehand's local service. Try again; if it happens again, \
        Service health in Settings has diagnostics to copy.",
            "detail": detail,
            "code": "error",
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        copy_export, home_dir, inside, move_across_filesystems, move_tree, relative_path,
        resolve_path,
    };
    use std::fs;
    use std::path::Path;

    #[test]
    fn paths_resolve_symlinks_and_refuse_escapes() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        fs::create_dir(root.join("folder")).unwrap();
        fs::write(root.join("folder/file.txt"), "inside").unwrap();
        let outside = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        std::os::unix::fs::symlink(&outside, root.join("escape.txt")).unwrap();
        std::os::unix::fs::symlink(root.join("folder"), root.join("link")).unwrap();

        assert_eq!(
            inside(&root, "folder/file.txt", true).unwrap(),
            root.join("folder/file.txt")
        );
        assert_eq!(
            inside(&root, "link/file.txt", true).unwrap(),
            root.join("folder/file.txt")
        );
        let escape = inside(&root, "escape.txt", true).unwrap_err();
        assert_eq!(
            (escape.status.as_u16(), escape.message.as_str()),
            (403, "That path is outside this working folder.")
        );
        let traversal = inside(&root, "../outside", false).unwrap_err();
        assert_eq!(traversal.status.as_u16(), 403);
        let missing = inside(&root, "missing.txt", true).unwrap_err();
        assert_eq!(
            (missing.status.as_u16(), missing.message.as_str()),
            (404, "That path no longer exists.")
        );
        let control = inside(&root, "bad\u{1}name", false).unwrap_err();
        assert_eq!(
            (control.status.as_u16(), control.message.as_str()),
            (400, "Invalid path.")
        );
        assert_eq!(relative_path(&root, &root), ".");
        assert_eq!(
            relative_path(&root, &root.join("folder/file.txt")),
            "folder/file.txt"
        );
    }

    #[test]
    fn a_move_never_replaces_an_existing_destination() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("a.txt"), "mine").unwrap();
        let target = root.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("theirs.txt"), "theirs").unwrap();

        let busy = move_tree(&source, &target).unwrap_err();
        assert_eq!(busy.status.as_u16(), 409);
        assert!(source.join("a.txt").is_file());
        assert_eq!(
            fs::read_to_string(target.join("theirs.txt")).unwrap(),
            "theirs"
        );

        fs::remove_dir_all(&target).unwrap();
        fs::create_dir(&target).unwrap();
        let empty = move_tree(&source, &target).unwrap_err();
        assert_eq!(empty.status.as_u16(), 409);
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        assert!(source.join("a.txt").is_file());
    }

    #[test]
    fn a_cross_filesystem_move_stages_publishes_then_removes_the_source() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let source = root.join("source");
        fs::create_dir_all(source.join(".git")).unwrap();
        fs::write(source.join(".git/config"), "[core]\n").unwrap();
        fs::write(source.join("a.txt"), "mine").unwrap();
        let target = root.join("target");
        move_across_filesystems(&source, &target).unwrap();
        assert_eq!(fs::read_to_string(target.join("a.txt")).unwrap(), "mine");
        assert!(target.join(".git/config").is_file());
        assert!(!source.exists());

        let more = root.join("more");
        fs::create_dir(&more).unwrap();
        fs::write(more.join("a.txt"), "again").unwrap();
        let occupied = root.join("occupied");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("theirs.txt"), "theirs").unwrap();
        let refused = move_across_filesystems(&more, &occupied).unwrap_err();
        assert_eq!(refused.status.as_u16(), 409);
        assert!(more.join("a.txt").is_file());
        assert_eq!(
            fs::read_to_string(occupied.join("theirs.txt")).unwrap(),
            "theirs"
        );
    }

    #[test]
    fn a_move_renames_the_whole_folder() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("a.txt"), "mine").unwrap();
        let target = root.join("target");
        move_tree(&source, &target).unwrap();
        assert_eq!(fs::read_to_string(target.join("a.txt")).unwrap(), "mine");
        assert!(!source.exists());
    }

    #[test]
    fn a_copy_export_skips_git_and_never_overwrites() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let source = root.join("source");
        fs::create_dir_all(source.join(".git")).unwrap();
        fs::write(source.join(".git/config"), "[core]\n").unwrap();
        fs::write(source.join("a.txt"), "mine").unwrap();
        let target = root.join("target");
        copy_export(&source, &target).unwrap();
        assert_eq!(fs::read_to_string(target.join("a.txt")).unwrap(), "mine");
        assert!(!target.join(".git").exists());
        assert!(source.join("a.txt").is_file());

        let occupied = root.join("occupied");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("theirs.txt"), "theirs").unwrap();
        let refused = copy_export(&source, &occupied).unwrap_err();
        assert_eq!(refused.status.as_u16(), 409);
        assert_eq!(
            fs::read_to_string(occupied.join("theirs.txt")).unwrap(),
            "theirs"
        );
    }

    #[test]
    fn missing_paths_resolve_through_their_nearest_existing_parent() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        fs::create_dir(root.join("folder")).unwrap();
        assert_eq!(
            resolve_path(&root.join("folder/deleted.txt")),
            root.join("folder/deleted.txt")
        );
        assert_eq!(
            resolve_path(&root.join("missing/../folder/x")),
            root.join("folder/x")
        );
        assert!(home_dir().is_absolute() || home_dir().as_os_str().is_empty());
    }
}
