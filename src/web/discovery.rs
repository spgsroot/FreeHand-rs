//! The browser's discovery routes: slash commands, session search, @-mention files, MCP servers,
//! and the model picker.
//!
//! Everything answers from the profile on disk or from a local fixture; no route here adds a tool
//! or a schema to a model's context. `/api/mcp` mutates only `mcp_servers` through the locked
//! settings update, so unknown fields elsewhere survive. Model discovery uses the native
//! credential and OAuth routing through [`super::state_api::discover_models`], shared with the
//! settings panel; this module only supplies the session's config and the picker identity.
//!
//! [`router`] resolves the profile from `FREEHAND_HOME`; [`router_at`] mounts the same routes for
//! a profile given by tests. Both are composed under [`super::http::router`], so the Host, Origin
//! and token guard applies to every request.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Extension, Path as UrlPath, Request, State};
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::Hub;
use super::http::{PythonFormatter, error, json as json_response, query_value, read_json};
use super::state_api::{DiscoveryError, discover_models};
use crate::mcp;
use crate::runtime::config;
use crate::storage::history::Entry;
use crate::storage::project::Project;
use crate::storage::sessions;
use crate::storage::{context, history, settings};

const SERVER_ERROR: &str = "Something went wrong in Freehand's local service. Try again; if it happens again, \
Service health in Settings has diagnostics to copy.";

/// Paths looked through for an @ mention, and how many are returned (`server.FILES_MAX`).
const FILES_MAX: usize = 20_000;
const FILES_SHOWN: usize = 30;
const FILES_TIMEOUT: Duration = Duration::from_secs(10);

/// Search hits and project suggestions the sidebar gets (`Hub.search`, `found_projects`).
const SEARCH_LIMIT: usize = 40;
const PROJECTS_LIMIT: usize = 10;

/// The page's own slash commands: a command file or skill of the same name does not take their
/// place (`server.PAGE_COMMANDS`).
const PAGE_COMMANDS: [&str; 17] = [
    "new", "model", "effort", "diff", "undo", "rewind", "context", "rename", "export", "copy",
    "mcp", "skills", "login", "settings", "help", "pin", "archive",
];

/// `usercommands.NAME`: a command file or skill name the page may list.
const COMMAND_NAME_MAX: usize = 40;

/// MCP tools are asked with this deadline, as the legacy route uses 30 seconds.
const MCP_TOOLS_TIMEOUT: Duration = Duration::from_secs(30);

/// The profile these routes read. The home is the `FREEHAND_HOME` directory.
#[derive(Debug)]
struct Profile {
    home: PathBuf,
}

/// Mount the routes for the profile `FREEHAND_HOME` names; an environment without one gets no
/// routes rather than a second, implicit profile.
pub fn router() -> Router<Arc<Hub>> {
    match crate::storage::home() {
        Ok(home) => router_at(home),
        Err(_) => Router::new(),
    }
}

/// Mount the routes for an explicit profile; tests and supervisors use this.
pub fn router_at(home: impl Into<PathBuf>) -> Router<Arc<Hub>> {
    let profile = Arc::new(Profile { home: home.into() });
    Router::new()
        .route("/api/commands", get(commands))
        .route("/api/search", get(search))
        .route("/api/files", get(files))
        .route("/api/mcp/{server}/tools", get(mcp_tools))
        .route("/api/mcp", post(mcp_update))
        .route("/api/models", get(models))
        .route("/api/sessions/{id}/models", get(session_models))
        .layer(Extension(profile))
}

/// `GET /api/commands`: the slash commands that are messages, for the page's `/` menu.
async fn commands(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let location = match location(&hub, uri.query()) {
        Ok(location) => location,
        Err(response) => return response,
    };
    let session_id = query_value(uri.query(), "session").unwrap_or_default();
    let (cwd, project) = if session_id.is_empty() {
        match location {
            Some(cwd) => {
                let trusted = Project::discover(&cwd)
                    .await
                    .is_ok_and(|project| project.trust(&profile.home) == Some(true));
                (cwd, trusted)
            }
            None => (profile.home.clone(), false),
        }
    } else {
        let dir = match session_dir(&profile.home, &session_id) {
            Ok(dir) => dir,
            Err(response) => return response,
        };
        let session = match sessions::load(&dir) {
            Ok(session) => session,
            Err(_) => return error(StatusCode::NOT_FOUND, "No such session.", "error"),
        };
        let cwd = session
            .cwd()
            .filter(|cwd| !cwd.is_empty())
            .map_or_else(|| hub.cwd().to_path_buf(), PathBuf::from);
        let config = config::load_config(&dir).unwrap_or_default();
        let project = config.get("project_instructions") != Some(&Value::Bool(false));
        (cwd, project)
    };
    let listed = command_list(&profile.home, &cwd, project).await;
    json_response(StatusCode::OK, &json!({ "commands": listed }))
}

/// `GET /api/search`: matching conversations with the line they match, and matching projects.
async fn search(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let cwd = match location(&hub, uri.query()) {
        Ok(cwd) => cwd,
        Err(response) => return response,
    };
    let query: String = query_value(uri.query(), "q")
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect();
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return json_response(StatusCode::OK, &json!({ "hits": [], "projects": [] }));
    }
    let found = match sessions::all_sessions(&profile.home) {
        Ok(found) => found,
        Err(failure) => return unexpected(&format!("Error: {failure}")),
    };
    let hits = search_hits(&found, &needle);
    let projects = project_suggestions(&profile.home, &found, cwd.as_deref(), &needle);
    json_response(
        StatusCode::OK,
        &json!({ "hits": hits, "projects": projects }),
    )
}

/// `GET /api/files`: paths under the chosen folder that match what was typed after an `@`.
async fn files(State(hub): State<Arc<Hub>>, uri: Uri) -> Response {
    let cwd = match location(&hub, uri.query()) {
        Ok(cwd) => cwd,
        Err(response) => return response,
    };
    let Some(cwd) = cwd else {
        return json_response(StatusCode::OK, &json!({ "files": [] }));
    };
    let query = query_value(uri.query(), "q").unwrap_or_default();
    let found = match tokio::task::spawn_blocking(move || list_files(&cwd, &query)).await {
        Ok(found) => found,
        Err(failure) => return unexpected(&failure.to_string()),
    };
    json_response(StatusCode::OK, &json!({ "files": found }))
}

/// `GET /api/mcp/{server}/tools`: the tools one configured server offers.
async fn mcp_tools(
    Extension(profile): Extension<Arc<Profile>>,
    UrlPath(server): UrlPath<String>,
) -> Response {
    let settings = settings::load(&profile.home);
    let Some(spec) = mcp::servers(&settings)
        .get(&server)
        .and_then(Value::as_object)
        .cloned()
    else {
        return error(StatusCode::NOT_FOUND, "No such MCP server.", "error");
    };
    let name = server.clone();
    let answer = tokio::task::spawn_blocking(move || {
        let mut client = mcp::cli::open(&name, &spec, MCP_TOOLS_TIMEOUT)?;
        client.tools()
    })
    .await;
    let tools = match answer {
        Ok(Ok(tools)) => tools,
        Ok(Err(failure)) => {
            return error(
                StatusCode::BAD_GATEWAY,
                &format!("{server}: {failure}"),
                "error",
            );
        }
        Err(failure) => return unexpected(&failure.to_string()),
    };
    let tools: Vec<Value> = tools
        .iter()
        .map(|tool| {
            let description = stripped(tool.get("description"));
            json!({
                "name": tool.get("name").map(text).unwrap_or_default(),
                "description": take_chars(description, 400),
            })
        })
        .collect();
    json_response(StatusCode::OK, &json!({ "tools": tools }))
}

/// `POST /api/mcp`: add, replace or remove one server in `mcp_servers`.
async fn mcp_update(Extension(profile): Extension<Arc<Profile>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    if let Err(failure) = settings::read(&profile.home) {
        return refused(&failure);
    }
    let name = if truthy(data.get("name")) {
        text(data.get("name").expect("checked above"))
    } else {
        String::new()
    };
    if truthy(data.get("remove")) {
        if let Err(failure) = settings::update(&profile.home, |settings| {
            let mut raw = raw_servers(settings);
            raw.shift_remove(&name);
            settings.insert("mcp_servers".to_owned(), Value::Object(raw));
            Ok(())
        }) {
            return refused(&failure);
        }
        return mcp_document(&profile.home);
    }
    if !valid_name(&name) {
        return error(
            StatusCode::BAD_REQUEST,
            "A server's name is letters, digits, `_`, `.` and `-`.",
            "error",
        );
    }
    let parsed = if data.contains_key("command_line") || data.contains_key("pairs_line") {
        let command = text_or_empty(data.get("command_line"));
        let pairs = text_or_empty(data.get("pairs_line"));
        match parse_mcp(&command, &pairs) {
            Ok(parsed) => Some(parsed),
            Err(message) => return error(StatusCode::BAD_REQUEST, &message, "error"),
        }
    } else {
        None
    };
    let pairs = match &parsed {
        Some((_, pairs)) => pairs.clone(),
        None => {
            let mut pairs = Map::new();
            if let Some(fields) = data.get("pairs").and_then(Value::as_object) {
                for (key, value) in fields {
                    if let Value::String(value) = value {
                        pairs.insert(key.clone(), Value::String(value.clone()));
                    }
                }
            }
            pairs
        }
    };
    let url = text_or_empty(data.get("url"));
    let argv = match &parsed {
        Some((argv, _)) => Some(argv.clone()),
        None => argv_from(&data),
    };
    let spec = if url.starts_with("http://") || url.starts_with("https://") {
        let mut spec = Map::new();
        spec.insert("url".to_owned(), Value::String(url));
        if !pairs.is_empty() {
            spec.insert("headers".to_owned(), Value::Object(pairs));
        }
        spec
    } else if let Some(argv) = argv.filter(|argv| !argv.is_empty()) {
        let mut spec = Map::new();
        spec.insert("command".to_owned(), Value::String(argv[0].clone()));
        spec.insert(
            "args".to_owned(),
            Value::Array(argv[1..].iter().cloned().map(Value::String).collect()),
        );
        if !pairs.is_empty() {
            spec.insert("env".to_owned(), Value::Object(pairs));
        }
        spec
    } else {
        return error(
            StatusCode::BAD_REQUEST,
            "Give the command that starts the server, or its http(s) address.",
            "error",
        );
    };
    if let Err(failure) = settings::update(&profile.home, |settings| {
        let mut raw = raw_servers(settings);
        raw.insert(name.clone(), Value::Object(spec.clone()));
        settings.insert("mcp_servers".to_owned(), Value::Object(raw));
        Ok(())
    }) {
        return refused(&failure);
    }
    mcp_document(&profile.home)
}

/// `GET /api/models`: what a session started here could use, before there is one.
async fn models(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let cwd = match location(&hub, uri.query()) {
        Ok(cwd) => cwd.unwrap_or_else(|| hub.cwd().to_path_buf()),
        Err(response) => return response,
    };
    let settings = settings::load(&profile.home);
    let config = match config::effective_with_settings(&profile.home, &cwd, true, &settings, None) {
        Ok(config) => config,
        Err(failure) => return unexpected(&format!("ValueError: {failure}")),
    };
    model_document(&profile.home, &config).await
}

/// `GET /api/sessions/{id}/models`: what an existing session may switch to.
async fn session_models(
    Extension(profile): Extension<Arc<Profile>>,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let dir = match session_dir(&profile.home, &id) {
        Ok(dir) => dir,
        Err(response) => return response,
    };
    let config = match config::load_config(&dir) {
        Ok(config) => config,
        Err(failure) => return unexpected(&format!("ValueError: {failure}")),
    };
    model_document(&profile.home, &config).await
}

async fn model_document(home: &Path, config: &Map<String, Value>) -> Response {
    let current = config.get("model").cloned().unwrap_or(Value::Null);
    let scope = models_scope(config);
    match discover_models(home, config).await {
        Ok(models) => {
            let names: Vec<&str> = models.iter().map(|model| model.slug.as_str()).collect();
            json_response(
                StatusCode::OK,
                &json!({
                    "models": names,
                    "current": current,
                    "models_scope": scope,
                }),
            )
        }
        Err(DiscoveryError { code, message }) => error(StatusCode::BAD_GATEWAY, &message, code),
    }
}

/// The slash commands a folder has: builtins, skills and `.md` files, later ones replacing earlier
/// ones of the same name, page commands left out, sorted by name (`usercommands.available`).
async fn command_list(home: &Path, cwd: &Path, project: bool) -> Vec<Value> {
    let mut found: BTreeMap<String, Value> = BTreeMap::new();
    found.insert(
        "init".to_owned(),
        command_row("init", "write an AGENTS.md for this repository", "builtin"),
    );
    found.insert(
        "review".to_owned(),
        command_row("review", "review the uncommitted changes", "builtin"),
    );
    let project = if project {
        Some(Project::discover(cwd).await.unwrap_or_else(|_| Project {
            cwd: cwd.to_path_buf(),
            git_root: None,
        }))
    } else {
        None
    };
    let mut skill_dirs = vec![home.join("skills")];
    let mut command_dirs = vec![home.join("commands")];
    if let Some(project) = &project {
        for base in bases(project.key(), cwd) {
            skill_dirs.push(base.join(".agents/skills"));
            skill_dirs.push(base.join(".freehand/skills"));
            command_dirs.push(base.join(".freehand/commands"));
        }
    }
    for skill in context::skills(&skill_dirs) {
        let name = skill.name.to_lowercase();
        if !valid_command_name(&name) {
            continue;
        }
        let description = if skill.description.is_empty() {
            "a skill".to_owned()
        } else {
            skill.description
        };
        found.insert(
            name.clone(),
            command_row(&name, &take_chars(description, 200), "skill"),
        );
    }
    for root in command_dirs {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("md"))
            .collect();
        paths.sort();
        for path in paths {
            let Some(name) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_lowercase)
            else {
                continue;
            };
            if !valid_command_name(&name) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let text: String = text.chars().take(20_000).collect();
            let (_, front) = context::front_matter(&text);
            let about = if !front.is_empty() {
                front
            } else {
                first_body_line(&text)
            };
            let about = about.split_whitespace().collect::<Vec<_>>().join(" ");
            found.insert(
                name.clone(),
                command_row(&name, &take_chars(about, 200), "file"),
            );
        }
    }
    for page in PAGE_COMMANDS {
        found.remove(page);
    }
    found.into_values().collect()
}

fn command_row(name: &str, description: &str, kind: &str) -> Value {
    json!({"name": name, "description": description, "kind": kind})
}

fn valid_command_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && name.chars().count() <= COMMAND_NAME_MAX
        && chars.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '_' | '-')
        })
}

/// `usercommands._first_line`: the first non-empty line after an optional front matter block.
fn first_body_line(text: &str) -> String {
    let mut lines = text.lines();
    if lines
        .clone()
        .next()
        .is_some_and(|line| line.trim() == "---")
    {
        lines.next();
        for line in lines.by_ref() {
            if line.trim() == "---" {
                break;
            }
        }
    }
    lines
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().trim_start_matches('#').trim())
        .unwrap_or("")
        .to_owned()
}

fn search_hits(found: &[sessions::Session], needle: &str) -> Vec<Value> {
    let mut hits = Vec::new();
    for session in found {
        if !session.interactive() || session.cwd().is_none_or(str::is_empty) {
            continue;
        }
        let title = session.title().to_lowercase();
        let project = project_name(session).to_lowercase();
        let mut line = String::new();
        if !title.contains(needle) && !project.contains(needle) {
            let Ok(raw) = fs::read(session.dir.join("log").join("journal.jsonl")) else {
                continue;
            };
            let raw = String::from_utf8_lossy(&raw).to_lowercase();
            if !raw.contains(needle) {
                continue;
            }
            let Some(found_line) = matching_line(&session.dir, needle) else {
                continue;
            };
            line = found_line;
        }
        let mut row = session_row(session);
        if let Value::Object(row) = &mut row {
            row.insert("line".to_owned(), Value::String(line));
        }
        hits.push(row);
        if hits.len() >= SEARCH_LIMIT {
            break;
        }
    }
    hits
}

fn matching_line(dir: &Path, needle: &str) -> Option<String> {
    for entry in history::timeline(dir) {
        let text = match entry {
            Entry::User { text, .. } | Entry::Assistant { text, .. } => text,
            _ => continue,
        };
        for line in text.lines() {
            let line = line.trim();
            if line.to_lowercase().contains(needle) {
                return Some(excerpt(line, needle));
            }
        }
    }
    None
}

/// `line[max(0, at - 40):at + 80]`, prefixed with `…` when the match is far in.
fn excerpt(line: &str, needle: &str) -> String {
    let lower = line.to_lowercase();
    let Some(index) = lower.find(needle) else {
        return String::new();
    };
    let at = lower[..index].chars().count();
    let start = at.saturating_sub(40);
    let excerpt: String = line
        .chars()
        .skip(start)
        .take(at.saturating_add(80).saturating_sub(start))
        .collect();
    if at > 40 {
        format!("…{excerpt}")
    } else {
        excerpt
    }
}

fn project_suggestions(
    home: &Path,
    found: &[sessions::Session],
    cwd: Option<&Path>,
    needle: &str,
) -> Vec<Value> {
    let saved = settings::load(home);
    let saved = saved.get("web_projects").and_then(Value::as_object);
    let added: Vec<String> = saved
        .and_then(|saved| saved.get("added"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let hidden: HashSet<String> = saved
        .and_then(|saved| saved.get("hidden"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let cwd = cwd.map(|cwd| cwd.to_string_lossy().into_owned());
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    let push = |path: String, ordered: &mut Vec<String>, seen: &mut HashSet<String>| {
        if !path.is_empty() && seen.insert(path.clone()) {
            ordered.push(path);
        }
    };
    if let Some(cwd) = &cwd {
        push(cwd.clone(), &mut ordered, &mut seen);
    }
    for session in found {
        if session.interactive()
            && let Some(project) = session.project_path()
        {
            push(project.to_owned(), &mut ordered, &mut seen);
        }
    }
    for project in added.into_iter().rev() {
        push(project, &mut ordered, &mut seen);
    }
    let shown: Vec<String> = ordered
        .into_iter()
        .filter(|project| cwd.as_deref() == Some(project.as_str()) || !hidden.contains(project))
        .filter(|project| Path::new(project).is_dir())
        .collect();
    let names: Vec<String> = shown.iter().map(|project| project_label(project)).collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for name in &names {
        *counts.entry(name.as_str()).or_insert(0) += 1;
    }
    shown
        .iter()
        .zip(names.iter())
        .map(|(project, name)| {
            let label = if counts.get(name.as_str()).copied().unwrap_or(0) > 1 {
                let parent = Path::new(project)
                    .parent()
                    .and_then(Path::file_name)
                    .map(|parent| parent.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if parent.is_empty() {
                    name.clone()
                } else {
                    format!("{parent}/{name}")
                }
            } else {
                name.clone()
            };
            (project, label)
        })
        .filter(|(_, name)| name.to_lowercase().contains(needle))
        .take(PROJECTS_LIMIT)
        .map(|(project, name)| {
            let count = found
                .iter()
                .filter(|session| {
                    session.interactive()
                        && !session.archived()
                        && session.project_path() == Some(project.as_str())
                })
                .count();
            json!({"path": project, "name": name, "count": count})
        })
        .collect()
}

fn project_label(project: &str) -> String {
    Path::new(project)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| project.to_owned())
}

fn session_row(session: &sessions::Session) -> Value {
    let branch = session
        .meta
        .worktree
        .as_ref()
        .and_then(|worktree| worktree.branch.clone())
        .unwrap_or_default();
    json!({
        "id": session.id,
        "title": session.title,
        "updated": session.updated,
        "asked": session.asked,
        "project": project_name(session),
        "branch": branch,
        "calls": session.turns,
        "busy": false,
        "pinned": session.pinned(),
        "archived": session.archived(),
    })
}

fn project_name(session: &sessions::Session) -> String {
    session
        .project_path()
        .filter(|project| !project.is_empty())
        .map(project_label)
        .unwrap_or_else(|| "No project".to_owned())
}

/// Paths in *cwd* that match *query*, best first: git's own list where there is one.
fn list_files(cwd: &Path, query: &str) -> Vec<String> {
    let names = git_names(cwd).unwrap_or_else(|| walk_files(cwd));
    let needle = query.to_lowercase();
    let mut hits: Vec<&String> = names
        .iter()
        .take(FILES_MAX)
        .filter(|name| name.to_lowercase().contains(&needle))
        .collect();
    hits.sort_by_key(|name| {
        let base = name.rsplit('/').next().unwrap_or(name).to_lowercase();
        (
            !base.contains(&needle),
            !base.starts_with(&needle),
            name.chars().count(),
        )
    });
    hits.into_iter().take(FILES_SHOWN).cloned().collect()
}

fn git_names(cwd: &Path) -> Option<Vec<String>> {
    let mut child = Command::new("git")
        .args([
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let output = child.wait_with_output().ok()?;
                if !status.success() {
                    return None;
                }
                return Some(
                    String::from_utf8_lossy(&output.stdout)
                        .split('\0')
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .collect(),
                );
            }
            Ok(None) if started.elapsed() < FILES_TIMEOUT => {
                thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn walk_files(root: &Path) -> Vec<String> {
    let mut names = Vec::new();
    walk_dir(root, root, &mut names);
    names
}

fn walk_dir(root: &Path, dir: &Path, names: &mut Vec<String>) {
    if names.len() > FILES_MAX {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files = Vec::new();
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with('.') && name != "node_modules" && name != "__pycache__" {
                folders.push(path);
            }
        } else {
            files.push(path);
        }
    }
    files.sort();
    folders.sort();
    for file in files {
        let Ok(relative) = file.strip_prefix(root) else {
            continue;
        };
        names.push(relative.to_string_lossy().replace('\\', "/"));
        if names.len() > FILES_MAX {
            return;
        }
    }
    for folder in folders {
        walk_dir(root, &folder, names);
        if names.len() > FILES_MAX {
            return;
        }
    }
}

fn mcp_document(home: &Path) -> Response {
    let settings = match settings::read(home) {
        Ok(settings) => settings,
        Err(failure) => return refused(&failure),
    };
    json_response(
        StatusCode::OK,
        &json!({"mcp": mcp_rows(&settings), "ok": true}),
    )
}

fn mcp_rows(settings: &Map<String, Value>) -> Vec<Value> {
    mcp::servers(settings)
        .into_iter()
        .filter_map(|(name, spec)| {
            let spec = spec.as_object()?;
            let kind = if truthy(spec.get("url")) {
                "url"
            } else {
                "command"
            };
            Some(json!({
                "name": name,
                "target": mcp::describe(spec),
                "kind": kind,
            }))
        })
        .collect()
}

fn raw_servers(settings: &Map<String, Value>) -> Map<String, Value> {
    settings
        .get("mcp_servers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn valid_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-')
        })
}

fn argv_from(data: &Map<String, Value>) -> Option<Vec<String>> {
    let items = data.get("argv")?.as_array()?;
    if items.is_empty() {
        return None;
    }
    items
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// `workbench.parse_mcp`: shell words and NAME=VALUE entries, with the same refusal wording.
fn parse_mcp(command: &str, pairs: &str) -> Result<(Vec<String>, Map<String, Value>), String> {
    let argv = shell_split(command).map_err(|error| format!("Check the quotes: {error}"))?;
    let entries = shell_split(pairs).map_err(|error| format!("Check the quotes: {error}"))?;
    let mut values = Map::new();
    for entry in entries {
        let Some((name, value)) = entry.split_once('=') else {
            return Err("Use NAME=VALUE for each entry.".to_owned());
        };
        if name.is_empty() {
            return Err("Use NAME=VALUE for each entry.".to_owned());
        }
        values.insert(name.to_owned(), Value::String(value.to_owned()));
    }
    Ok((argv, values))
}

/// Python's `shlex.split` for the quotes and escapes a command line uses here.
fn shell_split(text: &str) -> Result<Vec<String>, &'static str> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = text.chars();
    while let Some(character) = chars.next() {
        match quote {
            Some(expected) => {
                if character == expected {
                    quote = None;
                    started = true;
                } else if character == '\\' && expected == '"' {
                    let Some(next) = chars.next() else {
                        return Err("No escaped character");
                    };
                    match next {
                        '\\' | '"' | '$' | '`' => current.push(next),
                        '\n' => {}
                        other => {
                            current.push('\\');
                            current.push(other);
                        }
                    }
                } else {
                    current.push(character);
                }
            }
            None => match character {
                ' ' | '\t' | '\r' | '\n' => {
                    if started {
                        words.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                '\'' | '"' => {
                    quote = Some(character);
                    started = true;
                }
                '\\' => {
                    let Some(next) = chars.next() else {
                        return Err("No escaped character");
                    };
                    current.push(next);
                    started = true;
                }
                _ => {
                    current.push(character);
                    started = true;
                }
            },
        }
    }
    if quote.is_some() {
        return Err("No closing quotation");
    }
    if started {
        words.push(current);
    }
    Ok(words)
}

fn location(hub: &Hub, query: Option<&str>) -> Result<Option<PathBuf>, Response> {
    if query_value(query, "no_project").as_deref() == Some("1") {
        return Ok(None);
    }
    let raw = query_value(query, "cwd").unwrap_or_default();
    folder(hub, &raw).map(Some)
}

fn folder(hub: &Hub, raw: &str) -> Result<PathBuf, Response> {
    let path = if raw.is_empty() {
        hub.cwd().to_path_buf()
    } else {
        expand_user(raw)
    };
    if !path.exists() {
        return Err(error(
            StatusCode::BAD_REQUEST,
            &format!("{} does not exist.", path.display()),
            "error",
        ));
    }
    if !path.is_dir() {
        return Err(error(
            StatusCode::BAD_REQUEST,
            &format!("{} is not a folder.", path.display()),
            "error",
        ));
    }
    Ok(fs::canonicalize(&path).unwrap_or(path))
}

fn expand_user(raw: &str) -> PathBuf {
    let Some(home) = std::env::home_dir() else {
        return PathBuf::from(raw);
    };
    if raw == "~" {
        return home;
    }
    match raw.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(raw),
    }
}

fn session_dir(home: &Path, id: &str) -> Result<PathBuf, Response> {
    if id.contains('/') || id == "." || id == ".." {
        return Err(error(StatusCode::NOT_FOUND, "No such session.", "error"));
    }
    let dir = sessions::sessions_dir(home).join(id);
    if !dir.join("session.json").is_file() {
        return Err(error(StatusCode::NOT_FOUND, "No such session.", "error"));
    }
    Ok(dir)
}

fn refused(failure: &settings::Error) -> Response {
    json_response(
        StatusCode::CONFLICT,
        &json!({"error": failure.to_string(), "code": "refused", "detail": ""}),
    )
}

fn unexpected(detail: &str) -> Response {
    let detail: String = detail.chars().take(2000).collect();
    json_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({"error": SERVER_ERROR, "detail": detail, "code": "error"}),
    )
}

/// The config's picker identity (`ui.models_scope`): a hash of the connection and its route, so a
/// connection edit invalidates a cached list without exposing the connection.
fn models_scope(config: &Map<String, Value>) -> String {
    let key = match config.get("gateway").filter(|value| truthy(Some(*value))) {
        Some(Value::Object(gateway)) => json!([
            "gateway",
            text_or_empty(gateway.get("api_base")),
            text_or_empty(gateway.get("api_key_env")),
            ensure_ascii(&python_json(&sorted(gateway))),
        ]),
        _ => json!([
            string_or(config.get("provider"), "openai-responses"),
            text_or_empty(config.get("api_base")),
            text_or_empty(config.get("api_key_env")),
            string_or(config.get("auth"), "auto"),
        ]),
    };
    let connection = config
        .get("connection_id")
        .filter(|value| truthy(Some(*value)))
        .cloned()
        .unwrap_or_else(|| json!("current"));
    let identity = json!([connection, key]);
    let bytes = ensure_ascii(&python_json(&identity)).into_bytes();
    format!("{:x}", Sha256::digest(bytes))
}

fn python_json(payload: &impl Serialize) -> String {
    let mut serializer = serde_json::Serializer::with_formatter(Vec::new(), PythonFormatter);
    payload
        .serialize(&mut serializer)
        .expect("a JSON payload from storage is serializable");
    String::from_utf8(serializer.into_inner()).expect("JSON is UTF-8")
}

fn ensure_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_ascii() {
            out.push(character);
            continue;
        }
        let code = character as u32;
        if code <= 0xFFFF {
            out.push_str(&format!("\\u{code:04x}"));
        } else {
            let offset = code - 0x1_0000;
            let high = 0xD800 + (offset >> 10);
            let low = 0xDC00 + (offset & 0x3FF);
            out.push_str(&format!("\\u{high:04x}\\u{low:04x}"));
        }
    }
    out
}

fn sorted(value: &Map<String, Value>) -> Map<String, Value> {
    let mut keys: Vec<&String> = value.keys().collect();
    keys.sort();
    keys.into_iter()
        .map(|key| (key.clone(), sorted_value(&value[key.as_str()])))
        .collect()
}

fn sorted_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(sorted(map)),
        Value::Array(items) => Value::Array(items.iter().map(sorted_value).collect()),
        other => other.clone(),
    }
}

fn bases(root: &Path, cwd: &Path) -> Vec<PathBuf> {
    if root == cwd {
        vec![root.to_path_buf()]
    } else {
        vec![root.to_path_buf(), cwd.to_path_buf()]
    }
}

fn stripped(value: Option<&Value>) -> String {
    match value {
        Some(value) if truthy(Some(value)) => text(value).trim().to_owned(),
        _ => String::new(),
    }
}

fn take_chars(text: impl Into<String>, limit: usize) -> String {
    let text = text.into();
    text.chars().take(limit).collect()
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
    }
}

fn text(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        other => other.to_string(),
    }
}

fn text_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(value) if truthy(Some(value)) => text(value),
        _ => String::new(),
    }
}

fn string_or(value: Option<&Value>, fallback: &str) -> String {
    match value {
        Some(value) if truthy(Some(value)) => text(value),
        _ => fallback.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_names_keep_literal_quotes_backslashes_tabs_and_newlines() {
        let root = tempfile::tempdir().unwrap();
        let init = Command::new("git")
            .args(["init", "-q"])
            .current_dir(root.path())
            .status()
            .expect("run git init");
        assert!(init.success());
        let names = [
            "quoted\"name.py",
            "back\\slash.py",
            "tab\tname.py",
            "line\nname.py",
            "中文.py",
        ];
        for name in names {
            fs::write(root.path().join(name), b"x").unwrap();
        }
        let added = Command::new("git")
            .args(["add", "--", "中文.py"])
            .current_dir(root.path())
            .status()
            .expect("run git add");
        assert!(added.success());

        let mut found = git_names(root.path()).expect("Git names");
        found.sort();
        let mut expected: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        expected.sort();
        assert_eq!(found, expected);
    }
}
