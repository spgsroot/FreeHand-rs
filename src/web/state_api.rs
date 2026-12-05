//! Profile and session data routes of `freehand web`.
//!
//! The routes answer from the profile and the session folders on disk: the sidebar's session lists
//! (`/api/state`, `/api/archived`), the settings panel's stored metadata (`/api/settings`), the saved
//! workbench drafts (`/api/workbench/state` and `/api/workbench/bootstrap.js`), and a session's
//! HTML/Markdown export. None of them needs a live controller, a provider call, or a terminal.
//!
//! The live routes serve the conversation, events, queue and stored images; the terminal routes
//! serve the workbench PTYs. Provider discovery, Git and file operations are separate from these data routes.
//!
//! [`router`] resolves the profile from `FREEHAND_HOME`; [`router_at`] mounts the same routes for a
//! profile given by the caller (tests and supervisors). Both return a router a supervisor composes
//! under [`super::http::router`], so every request passes the Host, Origin, and token guard.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::extract::{Extension, Path as UrlPath, State};
use axum::http::header::{
    CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_SECURITY_POLICY, CONTENT_TYPE,
};
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::Hub;
use super::http::{PythonFormatter, error, json as json_response, query_value, read_json, reply};
use crate::mcp;
use crate::runtime::auth as runtime_auth;
use crate::runtime::providers::copilot;
use crate::runtime::{compaction, config, tls};
use crate::storage::project::Project;
use crate::storage::{auth, context, history, html_export, sessions, settings, workbench_state};

/// Projects and sessions the sidebar sends at first, as `server.MAX_LISTED`.
const MAX_LISTED: usize = 60;

/// The UI settings the page may read and write, in the panel's order (`server.SETTINGS`).
const SETTINGS: [&str; 5] = [
    "show_thinking",
    "web_theme",
    "notify",
    "progress_updates",
    "next_question",
];

const SERVER_ERROR: &str = "Something went wrong in Freehand's local service. Try again; if it happens again, \
Service health in Settings has diagnostics to copy.";

/// The profile these routes read. The home is the `FREEHAND_HOME` directory, not the user's home.
#[derive(Debug)]
struct Profile {
    home: PathBuf,
    /// When the web composition was built, reported as the service's start time.
    started: f64,
    /// The sign-in under way, as `/api/settings` reports it.
    signin: Arc<Mutex<SignIn>>,
}

/// The five fields the page polls while a browser or device sign-in runs, plus the stop signal and
/// generation that keep a cancelled or superseded flow from writing back.
#[derive(Debug, Default)]
struct SignIn {
    url: Option<String>,
    error: Option<String>,
    done: Option<bool>,
    code: Option<String>,
    service: Option<String>,
    /// Set when a logout cancels this flow, so its late completion also clears the runtime status.
    cancel: Option<Arc<AtomicBool>>,
    generation: u64,
}

impl SignIn {
    fn value(&self) -> Value {
        json!({
            "url": self.url,
            "error": self.error,
            "done": self.done,
            "code": self.code,
            "service": self.service,
        })
    }
}

static SIGNIN_GENERATION: AtomicU64 = AtomicU64::new(0);

fn next_signin_generation() -> u64 {
    SIGNIN_GENERATION.fetch_add(1, Ordering::Relaxed) + 1
}

/// Stop the flow the page is polling, and invalidate its late writes. A cancelled Copilot device
/// flow leaves the cancellation visible so the page stops waiting.
fn cancel_signin(profile: &Profile) -> bool {
    let mut signin = profile
        .signin
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(cancel) = signin.cancel.take() {
        cancel.store(true, Ordering::Relaxed);
    }
    let active = signin.service.as_deref() == Some("copilot")
        && signin.done != Some(true)
        && signin.error.is_none();
    signin.generation = next_signin_generation();
    if active {
        signin.url = None;
        signin.code = None;
        signin.done = None;
        signin.error = Some("Sign-in cancelled.".to_owned());
    }
    active
}

/// Mount the read-only data routes for the profile `FREEHAND_HOME` names.
///
/// The CLI resolves the same home before it starts the server; an environment without one gets no
/// routes rather than a second, implicit profile.
pub fn router() -> Router<Arc<Hub>> {
    match crate::storage::home() {
        Ok(home) => router_at(home),
        Err(_) => Router::new(),
    }
}

/// Mount the routes for an explicit profile; supervisors and tests use this instead of the ambient home.
pub fn router_at(home: impl Into<PathBuf>) -> Router<Arc<Hub>> {
    let profile = Arc::new(Profile {
        home: home.into(),
        started: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs_f64())
            .unwrap_or_default(),
        signin: Arc::new(Mutex::new(SignIn::default())),
    });
    Router::new()
        .route("/api/state", get(session_state))
        .route("/api/archived", get(archived_list))
        .route("/api/settings", get(settings_page).post(update_settings))
        .route("/api/projects", post(update_projects))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/provider", post(provider))
        .route(
            "/api/workbench/state",
            get(saved_workbench).post(save_workbench),
        )
        .route("/api/workbench/bootstrap.js", get(workbench_bootstrap))
        .route(
            "/api/workbench/advanced",
            get(advanced).post(update_advanced),
        )
        .route("/api/workbench/health", get(health))
        .route("/api/workbench/model-metadata", get(model_metadata_page))
        .route("/api/workbench/connections", get(connections_page))
        .route("/api/workbench/connection", post(connection_update))
        .route("/api/workbench/connection-models", post(connection_models))
        .route("/api/workbench/skills", get(skills_page).post(skill_update))
        .route("/api/workbench/skill", post(skill_update))
        .route("/api/workbench/endpoint-key", post(endpoint_key))
        .route("/api/workbench/repair-config", post(repair_config))
        .route("/api/sessions/{id}/export", get(session_export))
        .layer(Extension(profile))
}

async fn session_state(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let query = uri.query();
    let cwd = match location(&hub, query) {
        Ok(cwd) => cwd,
        Err(response) => return response,
    };
    let found = match sessions::all_sessions(&profile.home) {
        Ok(found) => found,
        Err(failure) => return unexpected(&format!("Error: {failure}")),
    };
    let every = every_set(query);
    let every_no_project = query_value(query, "all_no_project").as_deref() == Some("1");
    let limit = listed_limit(query);
    let settings = settings::load(&profile.home);
    let all_projects = project_list(cwd.as_deref(), usize::MAX / 2, &every, &found, &settings);
    let listed: HashSet<&str> = all_projects
        .iter()
        .filter_map(|project| project.get("path").and_then(Value::as_str))
        .collect();
    let loose: Vec<&sessions::Session> = found
        .iter()
        .filter(|session| session.interactive() && session.project_path().is_none())
        .collect();
    let archived = loose.iter().filter(|session| session.archived()).count();
    let mut loose_rows: Vec<Value> = loose
        .iter()
        .filter(|session| !session.archived())
        .map(|session| session_row(session))
        .collect();
    sort_rows_pinned_first(&mut loose_rows);
    let no_project_sessions = if every_no_project {
        loose_rows.clone()
    } else {
        loose_rows[..loose_rows.len().min(MAX_LISTED)].to_vec()
    };
    let no_project = json!({
        "path": null,
        "name": "No project",
        "missing": false,
        "sessions": no_project_sessions,
        "count": loose_rows.len(),
        "archived": archived,
    });
    let pinned: Vec<Value> = found
        .iter()
        .filter(|session| {
            session.interactive()
                && session.pinned()
                && !session.archived()
                && match session.project_path() {
                    None => true,
                    Some(project) => listed.contains(project),
                }
        })
        .map(session_row)
        .collect();
    let total = all_projects.len();
    let projects: Vec<Value> = all_projects.into_iter().take(limit.max(1)).collect();
    let sessions = if let Some(cwd) = &cwd {
        let path = cwd.to_string_lossy();
        projects
            .iter()
            .find(|project| project.get("path").and_then(Value::as_str) == Some(path.as_ref()))
            .and_then(|project| project.get("sessions"))
            .cloned()
            .unwrap_or_else(|| json!([]))
    } else {
        no_project["sessions"].clone()
    };
    let fresh = match fresh_config(
        &profile.home,
        &settings,
        cwd.as_deref().unwrap_or(hub.cwd()),
    ) {
        Ok(fresh) => fresh,
        Err(message) => return unexpected(&message),
    };
    let (trust, project, git) = match &cwd {
        Some(cwd) => match Project::discover(cwd).await {
            Ok(project) => (
                match project.trust(&profile.home) {
                    Some(true) => json!(true),
                    Some(false) => json!(false),
                    None => Value::Null,
                },
                json!(project.key().to_string_lossy()),
                project.git_root.is_some(),
            ),
            Err(_) => (Value::Null, json!(cwd.to_string_lossy()), false),
        },
        None => (Value::Null, Value::Null, false),
    };
    let ready = match settings_ready(&profile, &settings) {
        Ok(ready) => ready,
        Err(message) => return unexpected(&message),
    };
    let theme = settings
        .get("web_theme")
        .filter(|value| truthy(Some(*value)))
        .cloned()
        .unwrap_or_else(|| json!("dark"));
    let show_thinking = settings
        .get("show_thinking")
        .filter(|value| truthy(Some(*value)))
        .cloned()
        .unwrap_or_else(|| json!("full"));
    let home = env::home_dir()
        .map(|home| home.to_string_lossy().into_owned())
        .unwrap_or_default();
    json_response(
        StatusCode::OK,
        &json!({
            "version": super::VERSION,
            "message_modes": ["steer", "queue"],
            "cwd": cwd.as_ref().map(|cwd| cwd.to_string_lossy().into_owned()),
            "no_project": no_project,
            "home": home,
            "sessions": sessions,
            "model": fresh.model,
            "reasoning_effort": fresh.effort,
            "models_scope": fresh.scope,
            "projects": projects,
            "projects_total": total,
            "pinned": pinned,
            "trust": trust,
            "project": project,
            "efforts": ["low", "medium", "high", "xhigh", "max"],
            "theme": theme,
            "show_thinking": show_thinking,
            "ready": ready,
            "git": git,
        }),
    )
}

async fn archived_list(Extension(profile): Extension<Arc<Profile>>, uri: Uri) -> Response {
    let query = uri.query();
    let project = if query_value(query, "no_project").as_deref() == Some("1") {
        None
    } else {
        Some(query_value(query, "path").unwrap_or_default())
    };
    match sessions::archived_sessions(&profile.home, project.as_deref()) {
        Ok(rows) => {
            let hits: Vec<Value> = rows.iter().map(session_row).collect();
            json_response(StatusCode::OK, &json!({ "hits": hits }))
        }
        Err(failure) => unexpected(&format!("Error: {failure}")),
    }
}

async fn settings_page(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    uri: Uri,
) -> Response {
    let cwd = match location(&hub, uri.query()) {
        Ok(cwd) => cwd,
        Err(response) => return response,
    };
    settings_document(&hub, &profile, cwd).await
}

/// `POST /api/settings`: one of the page's own five settings, or its removal with `null`.
async fn update_settings(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let key = text(data.get("key").unwrap_or(&Value::Null));
    let value = data.get("value").cloned().unwrap_or(Value::Null);
    if !page_setting_allowed(&key, &value) {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("{key} cannot be set to that here."),
            "error",
        );
    }
    if let Err(failure) = settings::read(&profile.home) {
        return refused_settings(&failure);
    }
    let mutation = if value.is_null() {
        settings::update(&profile.home, |settings| {
            settings.shift_remove(&key);
            Ok(())
        })
    } else {
        settings::update(&profile.home, |settings| {
            settings.insert(key.clone(), value.clone());
            settings::sync_connection(settings);
            Ok(())
        })
    };
    if let Err(failure) = mutation {
        return unexpected(&format!("Error: {failure}"));
    }
    let cwd = match location_from_body(&hub, &data) {
        Ok(cwd) => cwd,
        Err(response) => return response,
    };
    settings_document(&hub, &profile, cwd).await
}

/// `POST /api/projects`: put a folder on the sidebar's list, or take it off.
async fn update_projects(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let listed = !truthy(data.get("remove"));
    let path = if listed {
        match folder_from_value(&hub, data.get("path")) {
            Ok(path) => path.to_string_lossy().into_owned(),
            Err(response) => return response,
        }
    } else {
        data.get("path")
            .filter(|value| truthy(Some(value)))
            .map(text)
            .unwrap_or_default()
    };
    if path.is_empty() {
        return error(StatusCode::BAD_REQUEST, "Which folder?", "error");
    }
    let saved = settings::load(&profile.home)
        .get("web_projects")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut added: Vec<String> = saved
        .get("added")
        .and_then(Value::as_array)
        .map(|added| {
            added
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut hidden: Vec<String> = saved
        .get("hidden")
        .and_then(Value::as_array)
        .map(|hidden| {
            hidden
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    added.retain(|entry| entry != &path);
    hidden.retain(|entry| entry != &path);
    if listed {
        added.push(path.clone());
    } else {
        hidden.push(path.clone());
    }
    let projects = json!({"added": added, "hidden": hidden});
    if let Err(failure) = settings::set(&profile.home, "web_projects", projects) {
        return refused_settings(&failure);
    }
    json_response(StatusCode::OK, &json!({"path": path}))
}

fn page_setting_allowed(key: &str, value: &Value) -> bool {
    if value.is_null() {
        return SETTINGS.contains(&key);
    }
    match key {
        "progress_updates" | "next_question" => value.is_boolean(),
        "show_thinking" => matches!(value.as_str(), Some("titles" | "full" | "off")),
        "web_theme" => matches!(value.as_str(), Some("system" | "light" | "dark")),
        "notify" => matches!(value.as_str(), Some("bell" | "system" | "off")),
        _ => false,
    }
}

fn refused_settings(failure: &settings::Error) -> Response {
    json_response(
        StatusCode::CONFLICT,
        &json!({"error": failure.to_string(), "code": "refused", "detail": ""}),
    )
}

async fn settings_document(hub: &Hub, profile: &Profile, cwd: Option<PathBuf>) -> Response {
    let settings = settings::load(&profile.home);
    let project = match &cwd {
        Some(cwd) => Project::discover(cwd).await.ok().or_else(|| {
            Some(Project {
                cwd: cwd.clone(),
                git_root: None,
            })
        }),
        None => None,
    };
    let roots = project.as_ref().map_or_else(
        || vec![profile.home.join("skills")],
        |project| context::skill_dirs(&profile.home, project, true),
    );
    let skills: Vec<_> = context::skills(&roots).into_iter().map(|skill| {
        json!({"name": skill.name, "description": skill.description, "path": skill.path.to_string_lossy()})
    }).collect();
    let fresh = match fresh_config(
        &profile.home,
        &settings,
        cwd.as_deref().unwrap_or(hub.cwd()),
    ) {
        Ok(fresh) => fresh,
        Err(message) => return unexpected(&message),
    };
    let credentials = match credentials(profile) {
        Ok(rows) => rows,
        Err(message) => return unexpected(&message),
    };
    let connection_credential = match credential(profile, &settings) {
        Ok(value) => value,
        Err(message) => return unexpected(&message),
    };
    let model = fresh.model;
    let current = current_service(profile, &settings);
    let mcp_servers: Vec<Value> = mcp::servers(&settings)
        .into_iter()
        .filter_map(|(name, spec)| {
            let spec = spec.as_object()?;
            let kind = if truthy(spec.get("url")) {
                "url"
            } else {
                "command"
            };
            Some(json!({"name": name, "target": mcp::describe(spec), "kind": kind}))
        })
        .collect();
    let mut values = Map::new();
    for key in SETTINGS {
        values.insert(
            key.to_owned(),
            settings.get(key).cloned().unwrap_or(Value::Null),
        );
    }
    let instructions = profile.home.join("AGENTS.md").is_file().then(|| {
        profile
            .home
            .join("AGENTS.md")
            .to_string_lossy()
            .into_owned()
    });
    let connection_name = connection_name(&settings);
    let provider = settings
        .get("provider")
        .filter(|value| truthy(Some(*value)))
        .cloned()
        .unwrap_or_else(|| json!("openai-responses"));
    let api_base = settings.get("api_base").cloned().unwrap_or(Value::Null);
    let gateway = truthy(settings.get("gateway"));
    let signin = profile
        .signin
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .value();
    json_response(
        StatusCode::OK,
        &json!({
            "credentials": credentials,
            "signin": signin,
            "provider": provider,
            "model": model,
            "current": current,
            "gateway": gateway,
            "api_base": api_base,
            "connection_name": connection_name,
            "connection_credential": connection_credential,
            "values": values,
            "mcp": mcp_servers,
            "skills": skills,
            "instructions": instructions,
            "home": profile.home.to_string_lossy(),
            "version": super::VERSION,
            "paths": {
                "config": settings::path(&profile.home).to_string_lossy(),
                "sessions": sessions::sessions_dir(&profile.home).to_string_lossy(),
            },
        }),
    )
}

const ADVANCED: [&str; 20] = [
    "provider",
    "model",
    "api_base",
    "api_key_env",
    "auth",
    "reasoning_effort",
    "gateway",
    "request_extra",
    "bash_timeout_s",
    "retry_budget_s",
    "shell_environment_policy",
    "request_max_retries",
    "stream_max_retries",
    "unbounded_connection_retries",
    "stream_idle_timeout_ms",
    "compaction",
    "context_window",
    "max_output_tokens",
    "model_options",
    "service_tier",
];

const MODEL_OPTION_KEYS: [&str; 5] = [
    "context_window",
    "max_output_tokens",
    "reasoning_effort",
    "request_extra",
    "service_tier",
];

/// The settings a connection profile carries (`session.CONNECTION_SETTINGS` already holds them).
const GATEWAY_KEYS: [&str; 4] = ["api_base", "api_key_env", "accounts", "anthropic_api_base"];

async fn advanced(Extension(profile): Extension<Arc<Profile>>, uri: Uri) -> Response {
    let _ = query_value(uri.query(), "session");
    let settings = match settings::read(&profile.home) {
        Ok(settings) => settings,
        Err(failure) => return refused_settings(&failure),
    };
    let mut models = Map::new();
    for provider in config::PROVIDERS {
        models.insert(
            provider.name.to_owned(),
            provider
                .default_model
                .map_or(Value::Null, |model| Value::String(model.to_owned())),
        );
    }
    let defaults = json!({
        "models": models,
        "reasoning_effort": config::defaults()
            .get("reasoning_effort")
            .cloned()
            .unwrap_or_else(|| json!("high")),
    });
    let values: Map<String, Value> = settings
        .iter()
        .filter(|(key, _)| ADVANCED.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let providers: Vec<&str> = config::PROVIDERS
        .iter()
        .map(|provider| provider.name)
        .collect();
    json_response(
        StatusCode::OK,
        &json!({"values": values, "defaults": defaults, "providers": providers}),
    )
}

async fn update_advanced(
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let Some(values) = data.get("values").and_then(Value::as_object) else {
        return workbench_error(StatusCode::BAD_REQUEST, "Unknown advanced setting.");
    };
    if values.keys().any(|key| !ADVANCED.contains(&key.as_str())) {
        return workbench_error(StatusCode::BAD_REQUEST, "Unknown advanced setting.");
    }
    if ensure_ascii(&python_json(values)).chars().count() > 100_000 {
        return workbench_error(StatusCode::BAD_REQUEST, "Settings are too large.");
    }
    if let Err(message) = validate_advanced(values) {
        return workbench_error(StatusCode::BAD_REQUEST, &message);
    }
    if let Err(failure) = settings::read(&profile.home) {
        return refused_settings(&failure);
    }
    let mutation = settings::update(&profile.home, |settings| {
        for (key, value) in values {
            if value.is_null() {
                settings.shift_remove(key);
            } else {
                settings.insert(key.clone(), value.clone());
            }
        }
        settings::sync_connection(settings);
        Ok(())
    });
    match mutation {
        Ok(()) => json_response(StatusCode::OK, &json!({"ok": true})),
        Err(failure) => unexpected(&format!("Error: {failure}")),
    }
}

async fn health(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
) -> Response {
    let config_problem = match settings::read(&profile.home) {
        Ok(_) => None,
        Err(failure) => Some(failure.to_string()),
    };
    let ui_bytes = match workbench_state::size(&profile.home) {
        Ok(bytes) => bytes,
        Err(failure) => return unexpected(&format!("Error: {failure}")),
    };
    let terminals = hub.terminals().len();
    json_response(
        StatusCode::OK,
        &json!({
            "version": super::VERSION,
            "pid": std::process::id(),
            "started": profile.started,
            "busy": hub.busy(),
            "build": hub.build(),
            "home": profile.home.to_string_lossy(),
            "git": executable_on_path("git"),
            "disk_free": disk_free(&profile.home),
            "ui_bytes": ui_bytes,
            "terminals": terminals,
            "config_ok": config_problem.is_none(),
            "config_error": config_problem,
        }),
    )
}

async fn model_metadata_page(Extension(profile): Extension<Arc<Profile>>, uri: Uri) -> Response {
    let model = query_value(uri.query(), "model").unwrap_or_default();
    if model.chars().count() > 500 {
        return workbench_error(StatusCode::BAD_REQUEST, "Invalid model ID.");
    }
    json_response(
        StatusCode::OK,
        &json!({"model": model, "metadata": metadata_for(&profile.home, &model)}),
    )
}

async fn endpoint_key(Extension(profile): Extension<Arc<Profile>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let Some(name) = data.get("name").and_then(Value::as_str) else {
        return workbench_error(
            StatusCode::BAD_REQUEST,
            "Use an uppercase environment-variable name, such as CUSTOM_API_KEY.",
        );
    };
    if !environment_name(name) {
        return workbench_error(
            StatusCode::BAD_REQUEST,
            "Use an uppercase environment-variable name, such as CUSTOM_API_KEY.",
        );
    }
    let key = match data.get("key") {
        None | Some(Value::Null) => None,
        Some(Value::String(key))
            if !key.trim().is_empty() && key.trim().chars().count() <= 20_000 =>
        {
            Some(key.trim().to_owned())
        }
        Some(_) => {
            return workbench_error(StatusCode::BAD_REQUEST, "Invalid API key.");
        }
    };
    match auth::Store::new(&profile.home).set_api_key(name, key.as_deref()) {
        Ok(_) => json_response(StatusCode::OK, &json!({"ok": true})),
        Err(failure) => unexpected(&format!("Error: {failure}")),
    }
}

async fn repair_config(Extension(profile): Extension<Arc<Profile>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let confirmed = data
        .get("confirm")
        .is_some_and(|value| value == &Value::Bool(true));
    if !confirmed || settings::read(&profile.home).is_ok() {
        return workbench_error(
            StatusCode::BAD_REQUEST,
            "Only an invalid config can be reset here.",
        );
    }
    let path = settings::path(&profile.home);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let backup = path.with_file_name(format!("config.recovery-{nanos}.json"));
    if let Err(failure) = fs::rename(&path, &backup) {
        return unexpected(&format!("Error: {failure}"));
    }
    if let Err(failure) = settings::save(&profile.home, &Map::new()) {
        return unexpected(&format!("Error: {failure}"));
    }
    json_response(StatusCode::OK, &json!({"backup": backup.to_string_lossy()}))
}

/// `POST /api/login`: a background ChatGPT or Copilot device sign-in, or a saved API key for a
/// built-in service.
async fn login(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let service = data
        .get("service")
        .map(text)
        .unwrap_or_else(|| "None".to_owned());
    if service == "chatgpt" {
        let signin = start_chatgpt_signin(Arc::clone(&profile)).await;
        return json_response(StatusCode::OK, &json!({"signin": signin}));
    }
    if service == "copilot" {
        let signin = start_copilot_signin(Arc::clone(&profile)).await;
        return json_response(StatusCode::OK, &json!({"signin": signin}));
    }
    let Some(spec) = config::SERVICES.iter().find(|spec| spec.id == service) else {
        return error(StatusCode::BAD_REQUEST, "No key was given.", "error");
    };
    let key = data
        .get("key")
        .filter(|value| truthy(Some(value)))
        .map(text)
        .unwrap_or_default();
    let key = key.trim();
    if key.is_empty() {
        return error(StatusCode::BAD_REQUEST, "No key was given.", "error");
    }
    let store = auth::Store::new(&profile.home);
    let others = store.has_login().unwrap_or(false)
        || config::SERVICES
            .iter()
            .any(|service| runtime_auth::api_key(&store, Some(service.api_key_env)).is_some());
    if let Err(failure) = store.set_api_key(spec.api_key_env, Some(key)) {
        return unexpected(&format!("Error: {failure}"));
    }
    let make_default = data.get("default") == Some(&Value::Bool(true));
    if (make_default || !others)
        && let Err(failure) = switch_provider(&profile.home, spec.provider, &service_preset(spec))
    {
        return failure.response();
    }
    let cwd = match location_from_body(&hub, &data) {
        Ok(cwd) => cwd,
        Err(response) => return response,
    };
    settings_document(&hub, &profile, cwd).await
}

/// `POST /api/logout`: remove one saved key, end the ChatGPT sign-in, or sign out the official
/// Copilot runtime and cancel a device flow that is still waiting.
async fn logout(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let service = data
        .get("service")
        .map(text)
        .unwrap_or_else(|| "None".to_owned());
    if service == "copilot" {
        let active = cancel_signin(&profile);
        if !copilot::available() {
            return error(StatusCode::BAD_REQUEST, copilot::INSTALL, "error");
        }
        let home = profile.home.clone();
        let result =
            tokio::task::spawn_blocking(move || copilot::Client::new().with_home(&home).logout())
                .await;
        match result {
            Ok(Ok(_)) => {
                if !active {
                    *profile
                        .signin
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = SignIn::default();
                }
            }
            Ok(Err(failure)) => {
                return error(StatusCode::BAD_REQUEST, &failure.to_string(), "error");
            }
            Err(failure) => return unexpected(&format!("Error: {failure}")),
        }
    } else if service == "chatgpt" {
        let store = auth::Store::new(&profile.home);
        if let Err(failure) = runtime_auth::logout(
            &store,
            &runtime_auth::auth_base(),
            runtime_auth::HTTP_TIMEOUT,
        )
        .await
        {
            return unexpected(&format!("Error: {failure}"));
        }
    } else {
        let Some(spec) = config::SERVICES.iter().find(|spec| spec.id == service) else {
            return error(
                StatusCode::BAD_REQUEST,
                "There is no such credential.",
                "error",
            );
        };
        if let Err(failure) = auth::Store::new(&profile.home).set_api_key(spec.api_key_env, None) {
            return unexpected(&format!("Error: {failure}"));
        }
    }
    let cwd = match location_from_body(&hub, &data) {
        Ok(cwd) => cwd,
        Err(response) => return response,
    };
    settings_document(&hub, &profile, cwd).await
}

/// `POST /api/provider`: make an already-configured service the default for new conversations.
async fn provider(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let service = data
        .get("service")
        .map(text)
        .unwrap_or_else(|| "None".to_owned());
    let switched = if service == "chatgpt" {
        switch_provider(
            &profile.home,
            config::RESPONSES,
            &Map::from_iter([("auth".to_owned(), json!("auto"))]),
        )
    } else if service == "copilot" {
        switch_provider(&profile.home, config::COPILOT, &Map::new())
    } else {
        match config::SERVICES.iter().find(|spec| spec.id == service) {
            Some(spec) => switch_provider(&profile.home, spec.provider, &service_preset(spec)),
            None => {
                return error(
                    StatusCode::BAD_REQUEST,
                    &format!("Unknown service {service:?}."),
                    "error",
                );
            }
        }
    };
    if let Err(failure) = switched {
        return failure.response();
    }
    let cwd = match location_from_body(&hub, &data) {
        Ok(cwd) => cwd,
        Err(response) => return response,
    };
    settings_document(&hub, &profile, cwd).await
}

fn service_preset(service: &config::Service) -> Map<String, Value> {
    let mut preset = Map::new();
    if service.id == "openai" {
        preset.insert("auth".to_owned(), json!("api_key"));
        return preset;
    }
    if service.provider != config::CHAT {
        return preset;
    }
    if let Some(api_base) = service.api_base {
        preset.insert("api_base".to_owned(), json!(api_base));
    }
    preset.insert("api_key_env".to_owned(), json!(service.api_key_env));
    if let Some(model) = service.model {
        preset.insert("model".to_owned(), json!(model));
    }
    preset
}

/// `connections.switch_provider`: reuse a saved connection with the same identity, or save the
/// service as a new profile, then make it active. Settings are written under the shared lock.
fn switch_provider(home: &Path, provider: &str, extra: &Map<String, Value>) -> Result<(), Failure> {
    let _lock = settings::lock(home).map_err(|failure| Failure::internal(failure.to_string()))?;
    let mut data = settings::read(home).map_err(Failure::Refused)?;
    materialize_connections(&mut data)?;
    let mut config = Map::new();
    config.insert("provider".to_owned(), json!(provider));
    for (key, value) in extra {
        if !value.is_null() {
            config.insert(key.clone(), value.clone());
        }
    }
    let identity = connection_identity(&Value::Object(config.clone()))?;
    let current = connection_identity(&Value::Object(connection_config(&data)))?;
    let found = data
        .get("connections")
        .and_then(Value::as_object)
        .and_then(|profiles| {
            profiles.iter().find_map(|(cid, saved)| {
                let saved = saved.get("config")?;
                (connection_identity(saved).ok()? == identity).then(|| cid.clone())
            })
        });
    let cid = match found {
        Some(cid) => cid,
        None => {
            let cid = random_connection_id();
            let label = connection_label(&config)?;
            if let Some(profiles) = data.get_mut("connections").and_then(Value::as_object_mut) {
                profiles.insert(cid.clone(), json!({"name": label, "config": config}));
            }
            cid
        }
    };
    if identity != current {
        for key in settings::PROVIDER_SETTINGS {
            if !extra.contains_key(*key) {
                data.shift_remove(*key);
            }
        }
    }
    activate_connection(&mut data, &cid)?;
    settings::save(home, &data).map_err(|failure| Failure::internal(failure.to_string()))
}

async fn start_chatgpt_signin(profile: Arc<Profile>) -> Value {
    let generation = {
        let mut signin = profile
            .signin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        signin.cancel.take();
        let generation = next_signin_generation();
        *signin = SignIn {
            generation,
            ..SignIn::default()
        };
        generation
    };
    let home = profile.home.clone();
    let shared = Arc::clone(&profile);
    std::thread::spawn(move || {
        let store = auth::Store::new(&home);
        let auth_base = runtime_auth::auth_base();
        let state = Arc::clone(&shared.signin);
        let opened_state = Arc::clone(&state);
        let opened = move |url: &str| {
            let mut signin = opened_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if signin.generation == generation {
                signin.url = Some(url.to_owned());
            }
        };
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())
            .and_then(|runtime| {
                runtime
                    .block_on(runtime_auth::login(
                        &store,
                        &auth_base,
                        runtime_auth::LoginOptions {
                            new_account: false,
                            port: runtime_auth::DEFAULT_PORT,
                            timeout: runtime_auth::LOGIN_TIMEOUT,
                            open_browser: Some(&opened),
                            notify: None,
                        },
                    ))
                    .map_err(|error| error.to_string())
            });
        let mut signin = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if signin.generation != generation {
            return;
        }
        match result {
            Ok(_) => signin.done = Some(true),
            Err(message) => signin.error = Some(message),
        }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let snapshot = profile
            .signin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .value();
        let settled = snapshot["url"].is_string() || snapshot["error"].is_string();
        if settled || tokio::time::Instant::now() >= deadline {
            return snapshot;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Start the official Copilot runtime's device flow in the background. The page polls `/api/settings`
/// for the URL and code; a logout or a newer sign-in cancels the flow and ignores its late result.
async fn start_copilot_signin(profile: Arc<Profile>) -> Value {
    let (generation, cancel) = {
        let mut signin = profile
            .signin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if signin.service.as_deref() == Some("copilot")
            && signin.done != Some(true)
            && signin.error.is_none()
        {
            return signin.value();
        }
        signin.cancel.take();
        let generation = next_signin_generation();
        let cancel = Arc::new(AtomicBool::new(false));
        *signin = SignIn {
            service: Some("copilot".to_owned()),
            done: Some(false),
            cancel: Some(cancel.clone()),
            generation,
            ..SignIn::default()
        };
        (generation, cancel)
    };
    if !copilot::available() {
        let mut signin = profile
            .signin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if signin.generation == generation {
            signin.done = None;
            signin.error = Some(copilot::INSTALL.to_owned());
        }
        return signin.value();
    }
    let home = profile.home.clone();
    let shared = Arc::clone(&profile);
    tokio::task::spawn_blocking(move || {
        let state = Arc::clone(&shared.signin);
        let event_state = Arc::clone(&state);
        let logout_cancel = Arc::clone(&cancel);
        let mut client = copilot::Client::new().with_home(&home);
        let result = client.login(move |event| {
            let Some(login) = event.get("login").and_then(Value::as_object) else {
                return;
            };
            let mut signin = event_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if signin.generation != generation {
                return;
            }
            signin.url = login.get("url").and_then(Value::as_str).map(str::to_owned);
            signin.code = login.get("code").and_then(Value::as_str).map(str::to_owned);
        });
        if logout_cancel.load(Ordering::Relaxed) {
            let _ = client.logout();
        }
        let mut signin = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if signin.generation != generation || logout_cancel.load(Ordering::Relaxed) {
            return;
        }
        match result {
            Ok(status) if truthy(status.get("authenticated")) => signin.done = Some(true),
            Ok(_) => {
                signin.error = Some("GitHub Copilot sign-in was not completed.".to_owned());
            }
            Err(failure) => signin.error = Some(failure.to_string()),
        }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    loop {
        let snapshot = profile
            .signin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .value();
        let settled = snapshot["url"].is_string()
            || snapshot["code"].is_string()
            || snapshot["error"].is_string()
            || snapshot["done"] == Value::Bool(true);
        if settled || tokio::time::Instant::now() >= deadline {
            return snapshot;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `POST /api/workbench/connection-models`: the model list of one saved connection, routed with the
/// same `plan_signs`/API-key/address rules as the native CLI, so a ChatGPT token never goes to a
/// custom address and a service error body is never echoed.
async fn connection_models(
    State(hub): State<Arc<Hub>>,
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let Some(cid) = data.get("id").and_then(Value::as_str) else {
        return Failure::not_found("Connection not found.").response();
    };
    let mut settings = match settings::read(&profile.home) {
        Ok(settings) => settings,
        Err(failure) => return refused_settings(&failure),
    };
    if let Err(failure) = materialize_connections(&mut settings) {
        return failure.response();
    }
    let config = settings
        .get("connections")
        .and_then(Value::as_object)
        .and_then(|profiles| profiles.get(cid))
        .and_then(|profile| profile.get("config"))
        .and_then(Value::as_object)
        .cloned();
    let Some(config) = config else {
        return Failure::not_found("Connection not found.").response();
    };
    let config = match effective_connection_config(&profile.home, hub.cwd(), &settings, &config) {
        Ok(config) => config,
        Err(failure) => return failure.response(),
    };
    let models = match discover_models(&profile.home, &config).await {
        Ok(models) => models,
        Err(failure) => return Failure::from(failure).response(),
    };
    let current = config.get("model").cloned().unwrap_or(Value::Null);
    let mut metadata = Map::new();
    let mut names = Vec::new();
    for model in models {
        metadata.insert(
            model.slug.clone(),
            Value::Object(metadata_for(&profile.home, &model.slug)),
        );
        names.push(model.slug);
    }
    json_response(
        StatusCode::OK,
        &json!({"models": names, "current": current, "metadata": metadata}),
    )
}

fn effective_connection_config(
    home: &Path,
    cwd: &Path,
    settings: &Map<String, Value>,
    connection: &Map<String, Value>,
) -> Result<Map<String, Value>, Failure> {
    let mut overrides = Map::new();
    overrides.insert("provider".to_owned(), json!(provider_name(connection)));
    let mut config = config::effective_with_settings(home, cwd, true, settings, Some(&overrides))
        .map_err(|failure| Failure::internal(failure.to_string()))?;
    for key in settings::CONNECTION_SETTINGS {
        config.shift_remove(*key);
    }
    for key in ["accounts", "model_defaults", "connection_id"] {
        config.shift_remove(key);
    }
    let name = provider_name(connection);
    let spec = provider_by_name(name).ok_or_else(|| Failure::internal(unknown_provider(name)))?;
    config.insert("provider".to_owned(), json!(spec.name));
    config.insert("api_base".to_owned(), json!(spec.api_base));
    config.insert("api_key_env".to_owned(), json!(spec.api_key_env));
    config.insert("auth".to_owned(), json!("auto"));
    config.insert("gateway".to_owned(), Value::Null);
    for (key, value) in connection {
        config.insert(key.clone(), value.clone());
    }
    if let Some(gateway) = connection.get("gateway").and_then(Value::as_object) {
        let model = connection
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty())
            .unwrap_or(config::DEFAULT_MODEL);
        for (key, value) in config::gateway_route(model, gateway) {
            config.insert(key, value);
        }
    }
    Ok(config)
}

pub(crate) async fn discover_models(
    home: &Path,
    config: &Map<String, Value>,
) -> Result<Vec<runtime_auth::Model>, DiscoveryError> {
    let name = config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES);
    if name == config::COPILOT {
        if !copilot::available() {
            return Err(DiscoveryError {
                code: "discovery_unsupported",
                message: copilot::INSTALL.to_owned(),
            });
        }
        let home = home.to_path_buf();
        let listed =
            tokio::task::spawn_blocking(move || copilot::Client::new().with_home(&home).models())
                .await
                .map_err(|failure| DiscoveryError {
                    code: "discovery_unknown",
                    message: format!("Could not load models: {failure}"),
                })?;
        let payload = listed.map_err(copilot_discovery_error)?;
        return Ok(payload
            .get("models")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .filter_map(|model| {
                        Some(runtime_auth::Model {
                            slug: model.get("slug")?.as_str()?.to_owned(),
                            name: model
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default());
    }
    let store = auth::Store::new(home);
    let base = config
        .get("api_base")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if base.is_empty() {
        return Err(DiscoveryError {
            code: "discovery_credentials",
            message: "This provider has no address of its own: set \"api_base\" in config.json."
                .to_owned(),
        });
    }
    if let Some(gateway) = config.get("gateway").and_then(Value::as_object) {
        let base = gateway.get("api_base").map(text).unwrap_or_default();
        let key = runtime_auth::api_key(&store, gateway.get("api_key_env").and_then(Value::as_str));
        return list_models(&base, key.as_deref()).await;
    }
    let official = base.trim_end_matches('/') == runtime_auth::DEFAULT_API_BASE;
    let mode = config.get("auth").and_then(Value::as_str).unwrap_or("auto");
    if name == config::RESPONSES && official && runtime_auth::plan_signs(config, &store) {
        let token = runtime_auth::access_token(
            &store,
            &runtime_auth::auth_base(),
            false,
            runtime_auth::HTTP_TIMEOUT,
        )
        .await
        .map_err(discovery_error)?;
        return runtime_auth::list_models(&base, &token, runtime_auth::MODELS_TIMEOUT)
            .await
            .map_err(discovery_error);
    }
    let key = if mode == "none" {
        None
    } else {
        runtime_auth::api_key(&store, config.get("api_key_env").and_then(Value::as_str))
    };
    if name == config::ANTHROPIC && key.is_none() {
        let environment = config
            .get("api_key_env")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or("ANTHROPIC_API_KEY");
        return Err(DiscoveryError {
            code: "discovery_credentials",
            message: format!(
                "No Anthropic API key: `freehand login anthropic` saves one (or set ${environment})."
            ),
        });
    }
    let can_list = key.is_some() || name == config::CHAT || mode == "none";
    if !can_list {
        return Ok(Vec::new());
    }
    list_models(&base, key.as_deref()).await
}

async fn list_models(
    base: &str,
    key: Option<&str>,
) -> Result<Vec<runtime_auth::Model>, DiscoveryError> {
    match key {
        Some(key) => runtime_auth::list_models(base, key, runtime_auth::MODELS_TIMEOUT)
            .await
            .map_err(discovery_error),
        None => list_models_public(base).await.map_err(discovery_error),
    }
}

/// The same unauthenticated list the native CLI uses for a compatible endpoint with no key.
pub(crate) async fn list_models_public(
    base: &str,
) -> Result<Vec<runtime_auth::Model>, runtime_auth::Error> {
    let url = format!("{}/models", base.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .tls_certs_merge(
            tls::ca_certificates().map_err(|error| runtime_auth::Error::Auth(error.to_string()))?,
        )
        .timeout(runtime_auth::MODELS_TIMEOUT)
        .build()
        .map_err(|_| runtime_auth::Error::Auth("model list failed (request)".to_owned()))?;
    let response = client
        .get(&url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|error| {
            runtime_auth::Error::Auth(if error.is_timeout() {
                "model list failed (timeout)".to_owned()
            } else {
                "model list failed (request)".to_owned()
            })
        })?;
    let status = response.status().as_u16();
    let bytes = response
        .bytes()
        .await
        .map_err(|_| runtime_auth::Error::Auth("model list failed (request)".to_owned()))?;
    if !(200..300).contains(&status) {
        return Err(runtime_auth::Error::Auth(format!(
            "model list failed (HTTP {status})"
        )));
    }
    let data: Value = serde_json::from_slice(&bytes)
        .map_err(|_| runtime_auth::Error::Auth("model list failed (invalid JSON)".to_owned()))?;
    let Some(data) = data.as_object() else {
        return Err(runtime_auth::Error::Auth(
            "model list failed (invalid JSON)".to_owned(),
        ));
    };
    if let Some(Value::Array(models)) = data.get("models") {
        return Ok(models
            .iter()
            .filter_map(|model| {
                let model = model.as_object()?;
                if model
                    .get("visibility")
                    .is_some_and(|visibility| visibility.as_str() != Some("list"))
                {
                    return None;
                }
                let slug = model.get("slug").and_then(Value::as_str)?;
                Some(runtime_auth::Model {
                    slug: slug.to_owned(),
                    name: model
                        .get("display_name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .unwrap_or(slug)
                        .to_owned(),
                })
            })
            .collect());
    }
    Ok(data
        .get("data")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.as_object()?.get("id")?.as_str()?;
                    Some(runtime_auth::Model {
                        slug: id.to_owned(),
                        name: id.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

fn copilot_discovery_error(error: copilot::Error) -> DiscoveryError {
    let (code, message) = match error.status() {
        401 => (
            "discovery_credentials",
            "Credentials are unavailable. Check the key variable or sign in again.".to_owned(),
        ),
        403 => (
            "discovery_forbidden",
            "Access denied (HTTP 403). Check this credential's permissions.".to_owned(),
        ),
        404 | 405 => (
            "discovery_unsupported",
            "Model list endpoint not found or unsupported. Check the address; a model ID can still be entered manually."
                .to_owned(),
        ),
        408 | 504 => (
            "discovery_timeout",
            "Connection check timed out. Try again later.".to_owned(),
        ),
        400 => ("discovery_unsupported", error.to_string()),
        _ => (
            "discovery_unknown",
            "Could not load models. This service may not support model discovery; a model ID can still be entered manually."
                .to_owned(),
        ),
    };
    DiscoveryError { code, message }
}

/// Map a native auth/model error to the legacy discovery code and a message that never echoes a
/// service body or a credential.
pub(crate) fn discovery_error(error: runtime_auth::Error) -> DiscoveryError {
    let (code, message) = match &error {
        runtime_auth::Error::NeedLogin(_) => (
            "discovery_credentials",
            "Credentials are unavailable. Check the key variable or sign in again.".to_owned(),
        ),
        runtime_auth::Error::Io(_) => (
            "discovery_unsupported",
            "Could not load models. This service may not support model discovery; a model ID can \
             still be entered manually."
                .to_owned(),
        ),
        runtime_auth::Error::Storage(_) => (
            "discovery_unknown",
            "Could not load models. This service may not support model discovery; a model ID can \
             still be entered manually."
                .to_owned(),
        ),
        runtime_auth::Error::Auth(message) => match http_status(message) {
            Some(401) => (
                "discovery_unauthorized",
                "Authentication failed (HTTP 401). Check the API key or sign in again.".to_owned(),
            ),
            Some(403) => (
                "discovery_forbidden",
                "Access denied (HTTP 403). Check this credential's permissions.".to_owned(),
            ),
            Some(status @ (404 | 405)) => (
                "discovery_unsupported",
                format!(
                    "Model list endpoint not found or unsupported (HTTP {status}). Check the \
                     address; a model ID can still be entered manually."
                ),
            ),
            Some(408 | 504) => (
                "discovery_timeout",
                "Connection check timed out. Try again later.".to_owned(),
            ),
            Some(status) => (
                "discovery_http",
                format!("The service could not list models (HTTP {status}). Try again later."),
            ),
            None if message.starts_with("SSL_CERT_FILE ") => {
                ("discovery_network", message.to_owned())
            }
            None if message.contains("timeout") => (
                "discovery_timeout",
                "Connection check timed out. Try again later.".to_owned(),
            ),
            None if message.contains("request") => (
                "discovery_network",
                "Could not reach the service. Check the address, network and TLS certificates."
                    .to_owned(),
            ),
            None => (
                "discovery_unknown",
                "Could not load models. This service may not support model discovery; a model ID \
                 can still be entered manually."
                    .to_owned(),
            ),
        },
    };
    DiscoveryError { code, message }
}

fn http_status(message: &str) -> Option<u16> {
    message
        .split_once("(HTTP ")?
        .1
        .split(')')
        .next()?
        .parse()
        .ok()
}

/// `GET /api/workbench/skills`: the person's own `$FREEHAND_HOME/skills/*/SKILL.md` files.
async fn skills_page(Extension(profile): Extension<Arc<Profile>>) -> Response {
    let root = profile.home.join("skills");
    let Ok(entries) = fs::read_dir(&root) else {
        return json_response(StatusCode::OK, &json!({"items": []}));
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("SKILL.md"))
        .collect();
    paths.sort();
    let mut items = Vec::new();
    for path in paths {
        let Some(parent) = path.parent() else {
            continue;
        };
        if path.is_symlink() || parent.is_symlink() || !path.is_file() {
            continue;
        }
        if path
            .metadata()
            .map(|metadata| metadata.len() > 1_000_000)
            .unwrap_or(true)
        {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            return unexpected(&format!("Error: {} cannot be read", path.display()));
        };
        items.push(json!({
            "name": parent.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
            "text": text,
            "path": path.to_string_lossy(),
        }));
    }
    json_response(StatusCode::OK, &json!({"items": items}))
}

/// `POST /api/workbench/skill` (also `/skills`): create, replace, or remove one personal skill.
async fn skill_update(Extension(profile): Extension<Arc<Profile>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let name = data.get("name").and_then(Value::as_str).unwrap_or_default();
    if !skill_name(name) {
        return workbench_error(
            StatusCode::BAD_REQUEST,
            "Use letters, numbers, dots, underscores or dashes for the skill name.",
        );
    }
    let root = profile.home.join("skills");
    if root.exists() && !root.is_dir() {
        return workbench_error(StatusCode::BAD_REQUEST, "Invalid skill folder.");
    }
    let folder = root.join(name);
    let target = folder.join("SKILL.md");
    if target.is_symlink() || folder.is_symlink() {
        return workbench_error(
            StatusCode::BAD_REQUEST,
            "A linked skill cannot be edited here.",
        );
    }
    if truthy(data.get("remove")) {
        if data.get("confirm") != Some(&Value::Bool(true)) {
            return workbench_error(StatusCode::BAD_REQUEST, "Confirm removal.");
        }
        if let Err(failure) = fs::remove_file(&target) {
            return unexpected(&format!("Error: {failure}"));
        }
        return json_response(StatusCode::OK, &json!({"ok": true}));
    }
    let text = match data.get("text").and_then(Value::as_str) {
        Some(text) if !text.is_empty() && text.len() <= 1_000_000 => text,
        _ => {
            return workbench_error(StatusCode::BAD_REQUEST, "Skill text is empty or too large.");
        }
    };
    if target.exists() && data.get("replace") != Some(&Value::Bool(true)) {
        return workbench_error(
            StatusCode::CONFLICT,
            "This skill exists. Confirm replacement.",
        );
    }
    if let Err(failure) = fs::create_dir_all(&folder) {
        return unexpected(&format!("Error: {failure}"));
    }
    let temporary = folder.join(".SKILL.md.tmp");
    if let Err(failure) = fs::write(&temporary, text) {
        return unexpected(&format!("Error: {failure}"));
    }
    if let Err(failure) = fs::rename(&temporary, &target) {
        return unexpected(&format!("Error: {failure}"));
    }
    json_response(StatusCode::OK, &json!({"ok": true}))
}

fn skill_name(name: &str) -> bool {
    (1..=81).contains(&name.chars().count())
        && name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

fn workbench_error(status: StatusCode, message: &str) -> Response {
    error(status, message, "workbench")
}

fn validate_advanced(values: &Map<String, Value>) -> Result<(), String> {
    for (key, value) in values {
        if value.is_null() {
            continue;
        }
        match key.as_str() {
            "compaction" => {
                compaction::validate(Some(value))?;
            }
            "api_base" => {
                validate_endpoint(value)?;
            }
            "gateway" => {
                let Some(gateway) = value.as_object() else {
                    return Err(
                        "Gateway uses api_base, api_key_env, accounts and optional anthropic_api_base."
                            .to_owned(),
                    );
                };
                if gateway
                    .keys()
                    .any(|key| !GATEWAY_KEYS.contains(&key.as_str()))
                {
                    return Err(
                        "Gateway uses api_base, api_key_env, accounts and optional anthropic_api_base."
                            .to_owned(),
                    );
                }
                validate_endpoint(gateway.get("api_base").unwrap_or(&Value::Null))?;
                if let Some(anthropic) = gateway.get("anthropic_api_base") {
                    validate_endpoint(anthropic)?;
                }
                if let Some(accounts) = gateway.get("accounts") {
                    let Some(accounts) = accounts.as_object() else {
                        return Err(
                            "Gateway accounts must map model prefixes to account names.".to_owned()
                        );
                    };
                    if accounts.len() > 100 || accounts.values().any(|account| !account.is_string())
                    {
                        return Err(
                            "Gateway accounts must map model prefixes to account names.".to_owned()
                        );
                    }
                }
                let key_env = gateway
                    .get("api_key_env")
                    .cloned()
                    .unwrap_or_else(|| json!("OPENAI_API_KEY"));
                match key_env {
                    Value::String(text) if environment_name(&text) => {}
                    _ => {
                        return Err(
                            "Choose the environment variable containing the gateway key."
                                .to_owned(),
                        );
                    }
                }
            }
            "provider" => {
                if !config::PROVIDERS
                    .iter()
                    .any(|provider| value.as_str() == Some(provider.name))
                {
                    return Err("Unknown provider.".to_owned());
                }
            }
            "auth" => {
                if !matches!(
                    value.as_str(),
                    Some("auto" | "chatgpt" | "api_key" | "none")
                ) {
                    return Err("Unknown authentication method.".to_owned());
                }
            }
            "api_key_env" => match value.as_str() {
                Some(text) if environment_name(text) => {}
                _ => {
                    return Err(
                        "Choose the environment variable containing the API key.".to_owned()
                    );
                }
            },
            "service_tier" => match value.as_str() {
                Some(text)
                    if !text.is_empty()
                        && text.chars().count() <= 100
                        && !text.chars().any(char::is_whitespace) => {}
                _ => {
                    return Err(
                        "Service tier must be a nonempty name, or null to leave it unspecified."
                            .to_owned(),
                    );
                }
            },
            "context_window" | "max_output_tokens" => {
                let valid = value
                    .as_i64()
                    .is_some_and(|number| (1..=100_000_000).contains(&number));
                if !valid {
                    return Err(format!("Invalid {key} token limit."));
                }
            }
            "model_options" => {
                let Some(options) = value.as_object() else {
                    return Err("Model options must be an object of model IDs.".to_owned());
                };
                if options.len() > 200 {
                    return Err("Model options must be an object of model IDs.".to_owned());
                }
                for (model, entry) in options {
                    let Some(entry) = entry.as_object() else {
                        return Err("Invalid model options.".to_owned());
                    };
                    if model.is_empty()
                        || model.chars().count() > 1000
                        || entry
                            .keys()
                            .any(|key| !MODEL_OPTION_KEYS.contains(&key.as_str()))
                    {
                        return Err("Invalid model options.".to_owned());
                    }
                    validate_advanced(entry)?;
                }
            }
            "request_extra" | "shell_environment_policy" => {
                if !value.is_object() {
                    return Err(format!("{key} must be a JSON object."));
                }
            }
            "bash_timeout_s" | "retry_budget_s" => {
                let valid = !value.is_boolean()
                    && value
                        .as_f64()
                        .is_some_and(|number| (1.0..=86400.0).contains(&number));
                if !valid {
                    return Err(format!("{key} must be 1–86400 seconds."));
                }
            }
            "request_max_retries" | "stream_max_retries" => {
                let valid = value
                    .as_i64()
                    .is_some_and(|number| (0..=100).contains(&number));
                if !valid {
                    return Err(format!("{key} must be 0–100 retries."));
                }
            }
            "stream_idle_timeout_ms" => {
                let valid = value
                    .as_i64()
                    .is_some_and(|number| (1..=86_400_000).contains(&number));
                if !valid {
                    return Err(format!("{key} must be 1–86400000 milliseconds."));
                }
            }
            "unbounded_connection_retries" => {
                if !value.is_boolean() {
                    return Err(format!("{key} must be true or false."));
                }
            }
            _ => match value.as_str() {
                Some(text) if text.chars().count() <= 1000 => {}
                _ => return Err(format!("Invalid {key}.")),
            },
        }
    }
    Ok(())
}

fn validate_endpoint(value: &Value) -> Result<String, String> {
    let Some(raw) = value.as_str() else {
        return Err("An endpoint must be a URL.".to_owned());
    };
    let parsed = reqwest::Url::parse(raw).map_err(|_| "Invalid endpoint URL.".to_owned())?;
    let username = parsed.username();
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !username.is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(
            "Use an http(s) endpoint without credentials, query parameters or fragments."
                .to_owned(),
        );
    }
    let host = parsed.host_str().unwrap_or_default();
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]");
    if parsed.scheme() != "https" && !loopback {
        return Err(
            "Remote endpoints must use HTTPS. HTTP is allowed only on loopback.".to_owned(),
        );
    }
    Ok(raw.trim_end_matches('/').to_owned())
}

fn environment_name(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(chars.next(), Some('_' | 'A'..='Z' | 'a'..='z'))
        && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

fn executable_on_path(name: &str) -> bool {
    env::var_os("PATH").is_some_and(|paths| {
        env::split_paths(&paths).any(|directory| {
            directory.join(name).metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
    })
}

fn disk_free(path: &Path) -> u64 {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return 0;
    };
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::statvfs(path.as_ptr(), &mut stat) };
    if result == 0 {
        (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64)
    } else {
        0
    }
}

static BUNDLED_MODELS: LazyLock<Map<String, Value>> = LazyLock::new(|| {
    let data = serde_json::from_str::<Value>(include_str!("../freehand/model-metadata.json"))
        .expect("bundled model metadata is valid JSON");
    data.get("models")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
});

const METADATA_LIMITS: [&str; 2] = ["context_window", "max_output_tokens"];

fn metadata_for(profile: &Path, model: &str) -> Map<String, Value> {
    let mut metadata = clean_metadata(BUNDLED_MODELS.get(model));
    if metadata.is_empty() {
        metadata = clean_metadata(BUNDLED_MODELS.get(&config::base_model(model)));
    }
    let cache = models_cache(profile);
    if let Some(entry) = cache.get(model) {
        for (key, value) in clean_metadata(Some(entry)) {
            metadata.insert(key, value);
        }
    }
    if let Some(window) = config::context_window(profile, model) {
        metadata.insert("context_window".to_owned(), json!(window));
    }
    clean_metadata(Some(&Value::Object(metadata)))
}

fn clean_metadata(value: Option<&Value>) -> Map<String, Value> {
    let Some(object) = value.and_then(Value::as_object) else {
        return Map::new();
    };
    let mut out = Map::new();
    for key in METADATA_LIMITS {
        if object
            .get(key)
            .and_then(Value::as_i64)
            .is_some_and(|number| (1..=100_000_000).contains(&number))
        {
            out.insert(key.to_owned(), object[key].clone());
        }
    }
    if let Some(Value::Array(modalities)) = object.get("input_modalities")
        && !modalities.is_empty()
        && modalities
            .iter()
            .all(|modality| modality.as_str().is_some_and(|text| !text.is_empty()))
    {
        let unique: BTreeSet<&str> = modalities.iter().filter_map(Value::as_str).collect();
        let sorted: Vec<&str> = unique.into_iter().collect();
        out.insert("input_modalities".to_owned(), json!(sorted));
    }
    if let Some(Value::Bool(reasoning)) = object.get("reasoning") {
        out.insert("reasoning".to_owned(), json!(*reasoning));
    }
    out
}

fn models_cache(profile: &Path) -> Map<String, Value> {
    fs::read(profile.join("models.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .and_then(|data| data.get("models").and_then(Value::as_object).cloned())
        .unwrap_or_default()
}

/// A model-discovery failure another web route can reuse without duplicating the client or the
/// error mapping. `code` is the legacy `discovery_*` wire code.
pub(crate) struct DiscoveryError {
    pub code: &'static str,
    pub message: String,
}

/// A settings/profile failure as the legacy server answers it: a `WorkbenchError` keeps its
/// status and `workbench` code, a settings read is `refused`, and anything unplanned is the
/// service's generic 500 with the detail kept out of the message.
enum Failure {
    Workbench { status: StatusCode, message: String },
    Discovery(DiscoveryError),
    Refused(settings::Error),
    Internal(String),
}

impl From<DiscoveryError> for Failure {
    fn from(error: DiscoveryError) -> Self {
        Failure::Discovery(error)
    }
}

impl Failure {
    fn bad(message: impl Into<String>) -> Self {
        Failure::Workbench {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Failure::Workbench {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }

    fn conflict(message: impl Into<String>) -> Self {
        Failure::Workbench {
            status: StatusCode::CONFLICT,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Failure::Internal(message.into())
    }

    fn response(self) -> Response {
        match self {
            Failure::Workbench { status, message } => error(status, &message, "workbench"),
            Failure::Discovery(DiscoveryError { code, message }) => {
                error(StatusCode::BAD_GATEWAY, &message, code)
            }
            Failure::Refused(failure) => refused_settings(&failure),
            Failure::Internal(message) => unexpected(&message),
        }
    }
}

async fn connections_page(Extension(profile): Extension<Arc<Profile>>) -> Response {
    let mut data = match settings::read(&profile.home) {
        Ok(data) => data,
        Err(failure) => return refused_settings(&failure),
    };
    if let Err(failure) = materialize_connections(&mut data) {
        return failure.response();
    }
    match connections_overview(&profile, &data) {
        Ok(overview) => json_response(StatusCode::OK, &overview),
        Err(failure) => failure.response(),
    }
}

async fn connection_update(
    Extension(profile): Extension<Arc<Profile>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    match mutate_connection(&profile, &data) {
        Ok(result) => json_response(StatusCode::OK, &result),
        Err(failure) => failure.response(),
    }
}

/// `connections.materialize`: the in-memory migration the settings panel reads through. It never
/// writes; only a mutation saves the result.
fn materialize_connections(settings: &mut Map<String, Value>) -> Result<(), Failure> {
    let active = settings
        .get("active_connection")
        .and_then(Value::as_str)
        .filter(|cid| !cid.is_empty())
        .map(str::to_owned);
    let config = connection_config(settings);
    let chosen = {
        let profiles_value = settings
            .entry("connections")
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(profiles) = profiles_value.as_object_mut() else {
            return Err(Failure::bad("Invalid connection profiles."));
        };
        if profiles.len() > 100 {
            return Err(Failure::bad("Invalid connection profiles."));
        }
        for profile in profiles.values() {
            let Some(profile) = profile.as_object() else {
                return Err(Failure::bad(
                    "Each saved connection needs an ID, a name and a configuration object.",
                ));
            };
            if !profile.get("name").is_some_and(Value::is_string)
                || !profile.get("config").is_some_and(Value::is_object)
            {
                return Err(Failure::bad(
                    "Each saved connection needs an ID, a name and a configuration object.",
                ));
            }
        }
        if active
            .as_ref()
            .is_some_and(|cid| profiles.contains_key(cid))
        {
            None
        } else {
            if profiles.len() >= 100 {
                return Err(Failure::bad(
                    "Choose an active connection in config.json before adding another.",
                ));
            }
            let cid = if profiles.contains_key("current") {
                random_connection_id()
            } else {
                "current".to_owned()
            };
            let label = connection_label(&config)?;
            profiles.insert(cid.clone(), json!({"name": label, "config": config}));
            Some(cid)
        }
    };
    if let Some(cid) = chosen {
        settings.insert("active_connection".to_owned(), json!(cid));
    }
    settings::sync_connection(settings);
    Ok(())
}

fn connections_overview(
    profile: &Profile,
    settings: &Map<String, Value>,
) -> Result<Value, Failure> {
    let active = settings
        .get("active_connection")
        .and_then(Value::as_str)
        .unwrap_or("current")
        .to_owned();
    let mut items = Vec::new();
    let profiles = settings
        .get("connections")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (cid, saved) in profiles {
        let config = saved
            .get("config")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let credential = credential(profile, &config).map_err(Failure::internal)?;
        let default_model = provider_name(&config);
        let default_model = provider_by_name(default_model)
            .and_then(|provider| provider.default_model)
            .map_or(Value::Null, |model| json!(model));
        items.push(json!({
            "id": cid,
            "name": saved.get("name").cloned().unwrap_or(Value::Null),
            "config": config,
            "credential": credential,
            "default_model": default_model,
        }));
    }
    Ok(json!({
        "active": active,
        "items": items,
        "presets": connection_presets(),
    }))
}

fn connection_presets() -> Vec<Value> {
    let mut presets = vec![
        json!({"id": "custom", "name": "Custom compatible service",
               "config": {"provider": config::CHAT, "auth": "api_key"}}),
        json!({"id": "copilot", "name": "GitHub Copilot",
               "config": {"provider": config::COPILOT, "auth": "auto"}}),
        json!({"id": "chatgpt", "name": "ChatGPT sign-in",
               "config": {"provider": config::RESPONSES, "auth": "chatgpt"}}),
        json!({"id": "ollama", "name": "Ollama (local)",
               "config": {"provider": config::CHAT, "api_base": "http://localhost:11434/v1",
                          "auth": "none"}}),
        json!({"id": "lmstudio", "name": "LM Studio (local)",
               "config": {"provider": config::CHAT, "api_base": "http://localhost:1234/v1",
                          "auth": "none"}}),
    ];
    for service in config::SERVICES {
        let mut config = Map::new();
        config.insert("provider".to_owned(), json!(service.provider));
        config.insert("api_key_env".to_owned(), json!(service.api_key_env));
        if let Some(api_base) = service.api_base {
            config.insert("api_base".to_owned(), json!(api_base));
        }
        if let Some(model) = service.model {
            config.insert("model".to_owned(), json!(model));
        }
        config.insert("auth".to_owned(), json!("api_key"));
        presets.push(json!({"id": service.id, "name": service.label, "config": config}));
    }
    presets
}

fn mutate_connection(profile: &Profile, request: &Map<String, Value>) -> Result<Value, Failure> {
    let operation = request
        .get("operation")
        .map(text)
        .unwrap_or_else(|| "save".to_owned());
    if !matches!(operation.as_str(), "save" | "activate" | "delete") {
        return Err(Failure::bad("Unknown connection operation."));
    }
    for flag in ["default", "remove_key", "confirm"] {
        if let Some(value) = request.get(flag)
            && !value.is_boolean()
        {
            return Err(Failure::bad(format!("{flag} must be true or false.")));
        }
    }
    let cid = match request.get("id") {
        None | Some(Value::Null) => None,
        Some(Value::String(cid)) if connection_id_valid(cid) => Some(cid.clone()),
        Some(_) => return Err(Failure::bad("Invalid connection ID.")),
    };
    let default = request.get("default") == Some(&Value::Bool(true));
    let remove_key = request.get("remove_key") == Some(&Value::Bool(true));
    let mut config = None;
    let mut name = String::new();
    let mut key = None;
    if operation == "save" {
        let raw = request
            .get("config")
            .filter(|value| value.is_object())
            .cloned()
            .ok_or_else(|| Failure::bad("Unknown connection setting."))?;
        let validated = validate_connection(&raw)?;
        name = match request.get("name").and_then(Value::as_str) {
            Some(name) if (1..=80).contains(&name.trim().chars().count()) => name.trim().to_owned(),
            _ => return Err(Failure::bad("Name the connection (1–80 characters).")),
        };
        key = match request.get("key") {
            None | Some(Value::Null) => None,
            Some(Value::String(key)) if (1..=20_000).contains(&key.trim().chars().count()) => {
                Some(key.trim().to_owned())
            }
            Some(_) => return Err(Failure::bad("Invalid API key.")),
        };
        if (key.is_some() || remove_key)
            && validated.get("provider").and_then(Value::as_str) == Some(config::COPILOT)
        {
            return Err(Failure::bad(
                "Use GitHub Copilot sign-in instead of saving an API key.",
            ));
        }
        if key.is_some() && remove_key {
            return Err(Failure::bad("Choose either replacing or removing the key."));
        }
        config = Some(validated);
    }

    let _lock =
        settings::lock(&profile.home).map_err(|failure| Failure::internal(failure.to_string()))?;
    let mut data = settings::read(&profile.home).map_err(Failure::Refused)?;
    materialize_connections(&mut data)?;
    let active = data
        .get("active_connection")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if let Some(cid) = &cid {
        let exists = data
            .get("connections")
            .and_then(Value::as_object)
            .is_some_and(|profiles| profiles.contains_key(cid));
        if !exists {
            return Err(Failure::not_found("Connection not found."));
        }
    }
    let mut check_required = false;
    let cid = match operation.as_str() {
        "save" => {
            let config = config.expect("save validation filled the config");
            let using_default = cid.as_deref() == Some(active.as_str()) || default;
            if using_default && !has_default_model(&config) {
                return Err(Failure::bad(
                    "Choose a default model before using this connection for new conversations.",
                ));
            }
            if cid.is_none()
                && data
                    .get("connections")
                    .and_then(Value::as_object)
                    .is_some_and(|profiles| profiles.len() >= 100)
            {
                return Err(Failure::bad("At most 100 connections may be saved."));
            }
            let cid = cid.unwrap_or_else(random_connection_id);
            let mut config = config;
            if config.get("api_key_env").is_none()
                && !truthy(config.get("gateway"))
                && cid != "current"
                && config.get("provider").and_then(Value::as_str) != Some(config::COPILOT)
            {
                config.insert(
                    "api_key_env".to_owned(),
                    json!(format!(
                        "FREEHAND_CONNECTION_{}_API_KEY",
                        cid.to_uppercase()
                    )),
                );
            }
            let previous = data
                .get("connections")
                .and_then(Value::as_object)
                .and_then(|profiles| profiles.get(&cid))
                .and_then(|profile| profile.get("config"))
                .cloned();
            check_required = previous.is_none()
                || match previous {
                    Some(previous) => {
                        connection_identity(&previous)?
                            != connection_identity(&Value::Object(config.clone()))?
                    }
                    None => true,
                }
                || key.is_some()
                || remove_key;
            if key.is_some() || remove_key {
                let environment = config
                    .get("gateway")
                    .and_then(Value::as_object)
                    .and_then(|gateway| gateway.get("api_key_env"))
                    .filter(|value| truthy(Some(*value)))
                    .or_else(|| {
                        config
                            .get("api_key_env")
                            .filter(|value| truthy(Some(*value)))
                    })
                    .map(text)
                    .or_else(|| {
                        provider_by_name(
                            config
                                .get("provider")
                                .and_then(Value::as_str)
                                .unwrap_or(config::RESPONSES),
                        )
                        .map(|p| p.api_key_env.to_owned())
                    })
                    .ok_or_else(|| Failure::internal("unknown provider"))?;
                auth::Store::new(&profile.home)
                    .set_api_key(&environment, key.as_deref())
                    .map_err(|failure| Failure::internal(failure.to_string()))?;
            }
            if cid == active {
                for setting in settings::CONNECTION_SETTINGS {
                    data.shift_remove(*setting);
                }
                for (key, value) in &config {
                    data.insert(key.clone(), value.clone());
                }
            }
            if let Some(profiles) = data.get_mut("connections").and_then(Value::as_object_mut) {
                profiles.insert(cid.clone(), json!({"name": name, "config": config}));
            }
            if default {
                activate_connection(&mut data, &cid)?;
            }
            cid
        }
        "activate" => {
            let cid = cid.ok_or_else(|| Failure::bad("Choose a connection."))?;
            let config = data
                .get("connections")
                .and_then(Value::as_object)
                .and_then(|profiles| profiles.get(&cid))
                .and_then(|profile| profile.get("config"))
                .and_then(Value::as_object)
                .cloned()
                .ok_or_else(|| Failure::not_found("Connection not found."))?;
            if !has_default_model(&config) {
                return Err(Failure::bad(
                    "Choose a default model before using this connection for new conversations.",
                ));
            }
            activate_connection(&mut data, &cid)?;
            cid
        }
        _ => {
            let Some(cid) = cid else {
                return Err(Failure::conflict(
                    "Choose another default connection before deleting this one.",
                ));
            };
            if cid == active {
                return Err(Failure::conflict(
                    "Choose another default connection before deleting this one.",
                ));
            }
            if request.get("confirm") != Some(&Value::Bool(true)) {
                return Err(Failure::bad("Confirm connection removal."));
            }
            if let Some(profiles) = data.get_mut("connections").and_then(Value::as_object_mut) {
                profiles.shift_remove(&cid);
            }
            cid
        }
    };
    if let Err(failure) = settings::save(&profile.home, &data) {
        return Err(Failure::Workbench {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: format!(
                "Could not save the connection. A submitted credential change may already be saved; \
                check disk permissions and try again. ({failure})"
            ),
        });
    }
    Ok(json!({"id": cid, "ok": true, "check_required": check_required}))
}

fn validate_connection(raw: &Value) -> Result<Map<String, Value>, Failure> {
    let Some(config) = raw.as_object() else {
        return Err(Failure::bad("Unknown connection setting."));
    };
    if config
        .keys()
        .any(|key| !settings::CONNECTION_SETTINGS.contains(&key.as_str()))
    {
        return Err(Failure::bad("Unknown connection setting."));
    }
    if ensure_ascii(&python_json(config)).chars().count() > 100_000 {
        return Err(Failure::bad("Connection is too large."));
    }
    validate_advanced(config).map_err(Failure::bad)?;
    let mut config: Map<String, Value> = config
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let provider = config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES)
        .to_owned();
    config
        .entry("provider".to_owned())
        .or_insert_with(|| json!(provider));
    if config.get("auth").and_then(Value::as_str) == Some("none") && provider == config::ANTHROPIC {
        return Err(Failure::bad(
            "Anthropic Messages currently requires an API key; use an API-key connection.",
        ));
    }
    if provider == config::COPILOT {
        let api_base = config
            .get("api_base")
            .and_then(Value::as_str)
            .unwrap_or("https://api.githubcopilot.com")
            .trim_end_matches('/');
        if !matches!(
            config.get("auth").and_then(Value::as_str),
            None | Some("auto")
        ) || truthy(config.get("gateway"))
            || truthy(config.get("request_extra"))
            || truthy(config.get("max_output_tokens"))
            || api_base != "https://api.githubcopilot.com"
        {
            return Err(Failure::bad(
                "Copilot uses the official SDK sign-in, not a custom API.",
            ));
        }
    }
    if config.get("auth").and_then(Value::as_str) == Some("chatgpt") {
        let api_base = config
            .get("api_base")
            .and_then(Value::as_str)
            .unwrap_or("https://api.openai.com/v1")
            .trim_end_matches('/');
        if provider != config::RESPONSES
            || truthy(config.get("gateway"))
            || api_base != "https://api.openai.com/v1"
        {
            return Err(Failure::bad(
                "ChatGPT sign-in requires the official OpenAI Responses endpoint.",
            ));
        }
    }
    if let Some(api_base) = config.get("api_base").cloned() {
        let endpoint = validate_endpoint(&api_base).map_err(Failure::bad)?;
        config.insert("api_base".to_owned(), json!(endpoint));
    }
    Ok(config)
}

fn activate_connection(data: &mut Map<String, Value>, cid: &str) -> Result<(), Failure> {
    let config = data
        .get("connections")
        .and_then(Value::as_object)
        .and_then(|profiles| profiles.get(cid))
        .and_then(|profile| profile.get("config"))
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| Failure::not_found("Connection not found."))?;
    settings::sync_connection(data);
    for setting in settings::CONNECTION_SETTINGS {
        data.shift_remove(*setting);
    }
    for (key, value) in config {
        data.insert(key, value);
    }
    data.entry("provider".to_owned())
        .or_insert_with(|| json!(config::RESPONSES));
    data.insert("active_connection".to_owned(), json!(cid));
    Ok(())
}

fn has_default_model(config: &Map<String, Value>) -> bool {
    if config.get("model").is_some_and(|value| truthy(Some(value))) {
        return true;
    }
    provider_by_name(provider_name(config)).is_some_and(|provider| provider.default_model.is_some())
}

fn provider_name(config: &Map<String, Value>) -> &str {
    config
        .get("provider")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(config::RESPONSES)
}

fn connection_config(settings: &Map<String, Value>) -> Map<String, Value> {
    let mut config = Map::new();
    for key in settings::CONNECTION_SETTINGS {
        if let Some(value) = settings.get(*key) {
            config.insert((*key).to_owned(), value.clone());
        }
    }
    config
}

fn connection_label(config: &Map<String, Value>) -> Result<String, Failure> {
    let provider = provider_name(config);
    if provider == config::COPILOT {
        return Ok("GitHub Copilot".to_owned());
    }
    if truthy(config.get("gateway")) {
        return Ok("Gateway".to_owned());
    }
    for service in config::SERVICES {
        if service.provider == provider
            && connection_base(config, provider)?
                == connection_base_from(provider, service.api_base)?
            && service.api_key_env
                == config
                    .get("api_key_env")
                    .and_then(Value::as_str)
                    .filter(|env| !env.is_empty())
                    .unwrap_or_else(|| provider_by_name(provider).map_or("", |p| p.api_key_env))
        {
            return Ok(service.label.to_owned());
        }
    }
    Ok("Current connection".to_owned())
}

fn connection_base(config: &Map<String, Value>, provider: &str) -> Result<String, Failure> {
    let value = config
        .get("api_base")
        .filter(|value| truthy(Some(*value)))
        .map(text)
        .unwrap_or_else(|| {
            provider_by_name(provider)
                .map_or("", |p| p.api_base)
                .to_owned()
        });
    Ok(value.trim_end_matches('/').to_owned())
}

fn connection_base_from(provider: &str, api_base: Option<&str>) -> Result<String, Failure> {
    let value = api_base.map(str::to_owned).unwrap_or_else(|| {
        provider_by_name(provider)
            .map_or("", |p| p.api_base)
            .to_owned()
    });
    Ok(value.trim_end_matches('/').to_owned())
}

fn connection_identity(config: &Value) -> Result<Value, Failure> {
    let Some(config) = config.as_object() else {
        return Err(Failure::internal("connection config is not an object"));
    };
    let provider = provider_name(config);
    let known =
        provider_by_name(provider).ok_or_else(|| Failure::internal(unknown_provider(provider)))?;
    let base = config
        .get("api_base")
        .map(|value| text_or_empty(Some(value)))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| known.api_base.to_owned());
    let base = base.trim_end_matches('/').to_owned();
    let environment = config
        .get("api_key_env")
        .map(|value| text_or_empty(Some(value)))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| known.api_key_env.to_owned());
    let mut mode = config
        .get("auth")
        .map(|value| text_or_empty(Some(value)))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "auto".to_owned());
    if mode == "auto"
        && (provider != config::RESPONSES || base != known.api_base.trim_end_matches('/'))
    {
        mode = "api_key".to_owned();
    }
    Ok(json!([
        provider,
        base,
        environment,
        mode,
        config.get("gateway").cloned().unwrap_or(Value::Null),
    ]))
}

fn connection_id_valid(cid: &str) -> bool {
    (1..=80).contains(&cid.chars().count())
        && cid
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

fn random_connection_id() -> String {
    let mut bytes = [0_u8; 6];
    if let Ok(mut file) = fs::File::open("/dev/urandom") {
        use std::io::Read;
        if file.read_exact(&mut bytes).is_ok() {
            return bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    format!("{:012x}", nanos & 0xFFFF_FFFF_FFFF)
}

async fn saved_workbench(Extension(profile): Extension<Arc<Profile>>) -> Response {
    match workbench_state::read(&profile.home) {
        Ok(state) => json_response(StatusCode::OK, &state),
        Err(failure) => unexpected(&format!("Error: {failure}")),
    }
}

async fn save_workbench(Extension(profile): Extension<Arc<Profile>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let mut fields = match read_json(&parts.headers, body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let changes = fields.shift_remove("changes").unwrap_or(Value::Null);
    if changes
        .as_object()
        .is_none_or(|changes| changes.len() > 100)
    {
        return error(
            StatusCode::BAD_REQUEST,
            "Invalid UI state patch.",
            "workbench",
        );
    }
    let client = fields
        .shift_remove("client")
        .unwrap_or_else(|| Value::String(String::new()));
    let seq = fields.get("seq").map_or(Some(0), Value::as_i64);
    let (Value::String(client), Some(seq)) = (client, seq) else {
        return error(
            StatusCode::BAD_REQUEST,
            "Invalid draft revision.",
            "workbench",
        );
    };
    match tokio::task::spawn_blocking(move || {
        workbench_state::patch(&profile.home, &changes, &client, seq)
    })
    .await
    {
        Ok(Ok(())) => json_response(StatusCode::OK, &json!({"ok": true})),
        Ok(Err(workbench_state::Error::InvalidArgument(message))) => {
            error(StatusCode::BAD_REQUEST, message, "workbench")
        }
        Ok(Err(failure)) => unexpected(&format!("Error: {failure}")),
        Err(failure) => unexpected(&format!("Error: {failure}")),
    }
}

async fn workbench_bootstrap(Extension(profile): Extension<Arc<Profile>>) -> Response {
    let state = match workbench_state::read(&profile.home) {
        Ok(state) => state,
        Err(failure) => return unexpected(&format!("Error: {failure}")),
    };
    // The saved drafts go into a script, so "<" must not open a tag and ensure_ascii keeps the
    // document's encoding out of the answer, exactly as `server.get` writes it.
    let values = escape_for_script(&ensure_ascii(&python_json(&state)));
    let body = format!("window.freehandSavedState={values};");
    reply(
        StatusCode::OK,
        body.into_bytes(),
        "text/javascript; charset=utf-8",
    )
}

async fn session_export(
    Extension(profile): Extension<Arc<Profile>>,
    UrlPath(id): UrlPath<String>,
    uri: Uri,
) -> Response {
    let dir = match session_dir(&profile, &id) {
        Ok(dir) => dir,
        Err(response) => return response,
    };
    let markdown = query_value(uri.query(), "format").as_deref() == Some("md");
    let rendered = if markdown {
        history::export_markdown(&dir)
    } else {
        html_export::export_html(&dir)
    };
    let body = match rendered {
        Ok(body) => body,
        Err(failure) => return unexpected(&format!("Error: {failure}")),
    };
    let title = match sessions::load(&dir) {
        Ok(session) if !session.title.is_empty() => session.title,
        Ok(_) => id.clone(),
        Err(failure) => return unexpected(&format!("Error: {failure}")),
    };
    let (plain, wide) = export_names(&title, &id, markdown);
    attachment(body.into_bytes(), markdown, &plain, &wide)
}

fn location(hub: &Hub, query: Option<&str>) -> Result<Option<PathBuf>, Response> {
    if query_value(query, "no_project").as_deref() == Some("1") {
        return Ok(None);
    }
    let raw = query_value(query, "cwd").unwrap_or_default();
    folder(hub, &raw).map(Some)
}

/// `Hub.location` for a JSON body: `no_project`, an explicit `project: null`, or `cwd`.
fn location_from_body(hub: &Hub, data: &Map<String, Value>) -> Result<Option<PathBuf>, Response> {
    if data.get("no_project").is_some_and(|value| match value {
        Value::Bool(flag) => *flag,
        Value::String(text) => text == "1",
        Value::Number(number) => number.as_i64() == Some(1),
        _ => false,
    }) {
        return Ok(None);
    }
    if data.get("project").is_some_and(Value::is_null) {
        return Ok(None);
    }
    folder_from_value(hub, data.get("cwd")).map(Some)
}

fn folder_from_value(hub: &Hub, raw: Option<&Value>) -> Result<PathBuf, Response> {
    let raw = match raw {
        Some(value) if truthy(Some(value)) => text(value),
        _ => String::new(),
    };
    folder(hub, &raw)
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

/// `Path.expanduser` for the two spellings a browser sends; another user's `~name` stays as typed.
fn expand_user(raw: &str) -> PathBuf {
    let Some(home) = env::home_dir() else {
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

fn listed_limit(query: Option<&str>) -> usize {
    query_value(query, "projects")
        .filter(|value| !value.is_empty() && value.chars().all(|ch| ch.is_ascii_digit()))
        .map(|value| value.parse::<usize>().unwrap_or(usize::MAX))
        .unwrap_or(MAX_LISTED)
}

fn every_set(query: Option<&str>) -> HashSet<String> {
    query_value(query, "all")
        .unwrap_or_default()
        .split('\n')
        .filter(|project| !project.is_empty())
        .map(str::to_owned)
        .collect()
}

fn session_dir(profile: &Profile, id: &str) -> Result<PathBuf, Response> {
    if id.contains('/') || id == "." || id == ".." {
        return Err(error(StatusCode::NOT_FOUND, "No such session.", "error"));
    }
    let dir = sessions::sessions_dir(&profile.home).join(id);
    if !dir.join("session.json").is_file() {
        return Err(error(StatusCode::NOT_FOUND, "No such session.", "error"));
    }
    Ok(dir)
}

/// A session as `Hub.row` lists it; a server without live controllers has nothing busy.
fn session_row(session: &sessions::Session) -> Value {
    let project = match session.project_path() {
        Some(folder) if !folder.is_empty() => Path::new(folder)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        _ => "No project".to_owned(),
    };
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
        "project": project,
        "branch": branch,
        "calls": session.turns,
        "busy": false,
        "pinned": session.pinned(),
        "archived": session.archived(),
    })
}

fn sort_rows_pinned_first(rows: &mut [Value]) {
    rows.sort_by_key(|row| !row.get("pinned").and_then(Value::as_bool).unwrap_or(false));
}

/// `Hub.projects`: every folder an interactive session was started in, plus folders added by hand,
/// pinned sessions first and each part newest first.
fn project_list(
    cwd: Option<&Path>,
    limit: usize,
    every: &HashSet<String>,
    found: &[sessions::Session],
    settings: &Map<String, Value>,
) -> Vec<Value> {
    let saved = settings
        .get("web_projects")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let added: Vec<String> = saved
        .get("added")
        .and_then(Value::as_array)
        .map(|added| {
            added
                .iter()
                .rev()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut hidden: HashSet<String> = saved
        .get("hidden")
        .and_then(Value::as_array)
        .map(|hidden| {
            hidden
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if let Some(cwd) = cwd {
        hidden.remove(&cwd.to_string_lossy().into_owned());
    }

    let mut rows: Vec<(String, Vec<&sessions::Session>)> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    let mut archived: HashMap<String, usize> = HashMap::new();
    for session in found {
        let Some(folder) = session.project_path().filter(|folder| !folder.is_empty()) else {
            continue;
        };
        if !session.interactive() {
            continue;
        }
        let slot = *positions.entry(folder.to_owned()).or_insert_with(|| {
            rows.push((folder.to_owned(), Vec::new()));
            rows.len() - 1
        });
        if session.archived() {
            *archived.entry(folder.to_owned()).or_insert(0) += 1;
        } else {
            rows[slot].1.push(session);
        }
    }
    for (_, listed) in &mut rows {
        listed.sort_by_key(|session| !session.pinned());
    }

    let mut candidates: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(cwd) = cwd {
        candidates.push(cwd.to_string_lossy().into_owned());
    }
    candidates.extend(added);
    let fresh: Vec<String> = candidates
        .into_iter()
        .filter(|folder| seen.insert(folder.clone()))
        .filter(|folder| !positions.contains_key(folder) && Path::new(folder).is_dir())
        .collect();
    let mut shown: Vec<String> = rows.iter().map(|(folder, _)| folder.clone()).collect();
    shown.extend(fresh);
    shown.retain(|folder| !hidden.contains(folder));
    let names: Vec<String> = shown
        .iter()
        .map(|folder| {
            Path::new(folder)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| folder.clone())
        })
        .collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for name in &names {
        *counts.entry(name.as_str()).or_insert(0) += 1;
    }
    let mut out = Vec::new();
    for (folder, name) in shown.iter().zip(names.iter()).take(limit.max(1)) {
        let parent = Path::new(folder)
            .parent()
            .and_then(Path::file_name)
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default();
        let shown_name =
            if counts.get(name.as_str()).copied().unwrap_or(0) > 1 && !parent.is_empty() {
                format!("{parent}/{name}")
            } else {
                name.clone()
            };
        let listed = rows
            .iter()
            .find(|(row_folder, _)| row_folder == folder)
            .map(|(_, listed)| {
                listed
                    .iter()
                    .map(|session| session_row(session))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let sessions = if every.contains(folder) {
            listed.clone()
        } else {
            listed[..listed.len().min(MAX_LISTED)].to_vec()
        };
        out.push(json!({
            "path": folder,
            "name": shown_name,
            "missing": !Path::new(folder).is_dir(),
            "sessions": sessions,
            "count": listed.len(),
            "archived": archived.get(folder).copied().unwrap_or(0),
        }));
    }
    out
}

/// The fresh session config's model, effort, and picker identity (`session.new_config` and
/// `ui.models_scope`), limited to what these read-only routes report.
struct Fresh {
    model: Value,
    effort: Value,
    scope: String,
}

fn fresh_config(home: &Path, settings: &Map<String, Value>, cwd: &Path) -> Result<Fresh, String> {
    let mut config = config::effective_with_settings(home, cwd, true, settings, None)
        .map_err(|error| format!("ValueError: {error}"))?;
    let scope = models_scope(&config);
    Ok(Fresh {
        model: config.shift_remove("model").unwrap_or(Value::Null),
        effort: config
            .shift_remove("reasoning_effort")
            .unwrap_or(Value::Null),
        scope,
    })
}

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

fn provider_by_name(name: &str) -> Option<&'static config::Provider> {
    config::PROVIDERS
        .iter()
        .find(|provider| provider.name == name)
}

fn unknown_provider(name: &str) -> String {
    format!(
        "ValueError: {}",
        config::Error::UnknownProvider(format!("{name:?}"))
    )
}

fn connection_name(settings: &Map<String, Value>) -> Value {
    let Some(connection) = settings.get("active_connection").and_then(Value::as_str) else {
        return Value::Null;
    };
    settings
        .get("connections")
        .and_then(Value::as_object)
        .and_then(|connections| connections.get(connection))
        .and_then(Value::as_object)
        .and_then(|profile| profile.get("name"))
        .cloned()
        .unwrap_or(Value::Null)
}

/// Where the Copilot credential comes from, without reading a token. `ready` needs both the
/// official runtime and a runtime-managed sign-in (or one of its supported environment tokens).
struct CopilotAccess {
    available: bool,
    ready: bool,
    source: &'static str,
    detail: String,
}

fn copilot_access(profile: &Profile) -> CopilotAccess {
    let available = copilot::available();
    let ready = copilot::ready_at(&profile.home);
    let status = copilot::cached_status_at(&profile.home);
    let signed_in = truthy(status.get("authenticated"));
    let token = ["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"]
        .into_iter()
        .find(|name| {
            env::var(name)
                .map(|value| !value.is_empty())
                .unwrap_or(false)
        });
    let (source, detail) = if !ready {
        ("", String::new())
    } else if signed_in {
        (
            "sign-in",
            status
                .get("login")
                .map(|value| text_or_empty(Some(value)))
                .unwrap_or_default(),
        )
    } else {
        (
            "environment",
            token.unwrap_or("COPILOT_GITHUB_TOKEN").to_owned(),
        )
    };
    CopilotAccess {
        available,
        ready,
        source,
        detail,
    }
}

fn credentials(profile: &Profile) -> Result<Vec<Value>, String> {
    let store = auth::Store::new(&profile.home);
    let auth_file = store
        .load()
        .map_err(|failure| format!("Error: {failure}"))?;
    let account = auth_file
        .active_account()
        .map_err(|failure| format!("Error: {failure}"))?;
    let signed_in = account
        .and_then(|account| account.get("refresh_token"))
        .is_some_and(|token| truthy(Some(token)));
    let detail = if signed_in {
        account
            .and_then(|account| account.get("email").or_else(|| account.get("plan")))
            .map(|value| text_or_empty(Some(value)))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mut rows = vec![json!({
        "id": "chatgpt",
        "label": "ChatGPT",
        "present": signed_in,
        "source": if signed_in { "sign-in" } else { "" },
        "detail": detail,
        "primary": true,
        "name": "ChatGPT",
    })];
    let access = copilot_access(profile);
    rows.push(json!({
        "id": "copilot",
        "name": "GitHub Copilot",
        "label": "GitHub Copilot",
        "present": access.ready,
        "source": access.source,
        "detail": access.detail,
        "provider": "copilot",
        "primary": true,
        "runtime": access.available,
        "ready": access.ready,
    }));
    let saved = store.api_keys().unwrap_or_default();
    for service in config::SERVICES {
        let in_environment = env::var(service.api_key_env)
            .map(|value| !value.is_empty())
            .unwrap_or(false);
        let source = if in_environment {
            "environment"
        } else if saved
            .get(service.api_key_env)
            .is_some_and(|value| !value.is_empty())
        {
            "saved"
        } else {
            ""
        };
        rows.push(json!({
            "id": service.id,
            "label": service.label,
            "name": service.label,
            "present": !source.is_empty(),
            "source": source,
            "detail": service.api_key_env,
            "provider": service.provider,
            "primary": matches!(service.id, "openai" | "anthropic"),
        }));
    }
    Ok(rows)
}

fn current_service(profile: &Profile, settings: &Map<String, Value>) -> Option<String> {
    if truthy(settings.get("gateway")) {
        return None;
    }
    let name = string_or(settings.get("provider"), "openai-responses");
    let own = provider_by_name(&name)?
        .api_base
        .trim_end_matches('/')
        .to_owned();
    let base = match settings
        .get("api_base")
        .filter(|value| truthy(Some(*value)))
    {
        Some(value) => text(value),
        None => own.clone(),
    };
    let base = base.trim_end_matches('/').to_owned();
    if name == "copilot" {
        return Some("copilot".to_owned());
    }
    if name == "openai-responses" {
        return if base != own {
            None
        } else if plan_signs(profile, settings) {
            Some("chatgpt".to_owned())
        } else {
            Some("openai".to_owned())
        };
    }
    config::SERVICES.iter().find_map(|service| {
        let service_base = service.api_base.unwrap_or(&own).trim_end_matches('/');
        (service.provider == name && service_base == base).then(|| service.id.to_owned())
    })
}

/// `connections.credential`: where a config's key comes from, never the key itself.
fn credential(profile: &Profile, settings: &Map<String, Value>) -> Result<Value, String> {
    let name = string_or(settings.get("provider"), "openai-responses");
    let provider = provider_by_name(&name).ok_or_else(|| unknown_provider(&name))?;
    if name == "copilot" {
        let access = copilot_access(profile);
        return Ok(json!({
            "source": access.source,
            "variable": "COPILOT_GITHUB_TOKEN",
            "ready": access.ready,
            "saved": false,
            "runtime": access.available,
        }));
    }
    let mode = string_or(settings.get("auth"), "auto");
    let env = settings
        .get("gateway")
        .and_then(Value::as_object)
        .and_then(|gateway| gateway.get("api_key_env"))
        .filter(|value| truthy(Some(*value)))
        .or_else(|| {
            settings
                .get("api_key_env")
                .filter(|value| truthy(Some(*value)))
        })
        .map(text)
        .unwrap_or_else(|| provider.api_key_env.to_owned());
    let mut source = String::new();
    if mode == "none" {
        source.push_str("none");
    } else if plan_signs(profile, settings) {
        if has_login(profile) {
            source.push_str("sign-in");
        }
    } else if env::var(&env)
        .map(|value| !value.is_empty())
        .unwrap_or(false)
    {
        source.push_str("environment");
    } else if saved_key(profile, &env) {
        source.push_str("saved");
    }
    let saved = saved_key(profile, &env);
    Ok(json!({
        "source": source,
        "variable": env,
        "ready": !source.is_empty(),
        "saved": saved,
    }))
}

fn settings_ready(profile: &Profile, settings: &Map<String, Value>) -> Result<bool, String> {
    if truthy(settings.get("gateway")) {
        return Ok(true);
    }
    if truthy(settings.get("active_connection")) {
        let credential = credential(profile, settings)?;
        return Ok(credential
            .get("ready")
            .and_then(Value::as_bool)
            .unwrap_or(false));
    }
    credentials_ready(profile, settings)
}

/// `credentials_problem(...) is None`: whether a new session would have something to sign with.
fn credentials_ready(profile: &Profile, config: &Map<String, Value>) -> Result<bool, String> {
    let name = string_or(config.get("provider"), "openai-responses");
    let provider = provider_by_name(&name).ok_or_else(|| unknown_provider(&name))?;
    if name == "copilot" {
        return Ok(copilot::ready_at(&profile.home));
    }
    let mode = string_or(config.get("auth"), "auto");
    let env = match config
        .get("api_key_env")
        .filter(|value| truthy(Some(*value)))
    {
        Some(value) => text(value),
        None => provider.api_key_env.to_owned(),
    };
    if mode == "none" || name == "openai-chat" {
        return Ok(true);
    }
    let base = match config.get("api_base").filter(|value| truthy(Some(*value))) {
        Some(value) => text(value),
        None => provider.api_base.to_owned(),
    };
    if base.trim_end_matches('/') != provider.api_base.trim_end_matches('/') {
        return Ok(true);
    }
    if name == "openai-responses"
        && matches!(mode.as_str(), "auto" | "chatgpt")
        && has_login(profile)
    {
        return Ok(true);
    }
    if matches!(mode.as_str(), "auto" | "api_key") && key_present(profile, &env) {
        return Ok(true);
    }
    Ok(false)
}

/// `plan_signs`: only OpenAI's own address gets the ChatGPT sign-in, shared with the runtime so
/// model discovery and the settings panel cannot disagree (or leak the token to a custom address).
fn plan_signs(profile: &Profile, config: &Map<String, Value>) -> bool {
    runtime_auth::plan_signs(config, &auth::Store::new(&profile.home))
}

fn has_login(profile: &Profile) -> bool {
    auth::Store::new(&profile.home).has_login().unwrap_or(false)
}

fn saved_key(profile: &Profile, env: &str) -> bool {
    auth::Store::new(&profile.home)
        .api_keys()
        .unwrap_or_default()
        .get(env)
        .is_some_and(|value| !value.is_empty())
}

fn key_present(profile: &Profile, env: &str) -> bool {
    env::var(env)
        .map(|value| !value.is_empty())
        .unwrap_or(false)
        || saved_key(profile, env)
}

/// The attachment names `server.get` builds from a session title.
fn export_names(title: &str, id: &str, markdown: bool) -> (String, String) {
    let extension = if markdown { "md" } else { "html" };
    let cleaned: String = title
        .chars()
        .filter(|ch| !matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .filter(|ch| (*ch as u32) >= 0x20)
        .collect();
    let mut dashed = String::with_capacity(cleaned.len());
    let mut in_run = false;
    for ch in cleaned.chars() {
        if ch.is_whitespace() || ch == '.' {
            if !in_run {
                dashed.push('-');
                in_run = true;
            }
        } else {
            dashed.push(ch);
            in_run = false;
        }
    }
    let title: String = dashed
        .trim_matches(|ch| ch == '-' || ch == '_')
        .chars()
        .take(80)
        .collect();
    let plain: String = title
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(*ch, '_' | '-'))
        .collect();
    let plain = plain.trim_matches(|ch| ch == '-' || ch == '_').to_owned();
    let plain = if plain.is_empty() {
        id.to_owned()
    } else {
        plain
    };
    let named = if title.is_empty() { id } else { title.as_str() };
    let wide: String = format!("freehand-{named}.{extension}")
        .chars()
        .map(percent_encode)
        .collect();
    (plain, wide)
}

fn percent_encode(ch: char) -> String {
    if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-' | '~') {
        return ch.to_string();
    }
    let mut out = String::new();
    let mut buffer = [0_u8; 4];
    for byte in ch.encode_utf8(&mut buffer).bytes() {
        out.push_str(&format!("%{byte:02X}"));
    }
    out
}

fn attachment(body: Vec<u8>, markdown: bool, plain: &str, wide: &str) -> Response {
    let content_type = if markdown {
        "text/markdown; charset=utf-8"
    } else {
        "text/html; charset=utf-8"
    };
    let extension = if markdown { "md" } else { "html" };
    let disposition =
        format!("attachment; filename=\"freehand-{plain}.{extension}\"; filename*=UTF-8''{wide}");
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, content_type)
        .header(CONTENT_LENGTH, body.len().to_string())
        .header(CONTENT_DISPOSITION, disposition)
        .header(CONTENT_SECURITY_POLICY, "sandbox")
        .body(Body::from(body))
        .expect("export headers are valid")
}

fn unexpected(detail: &str) -> Response {
    let detail: String = detail.chars().take(2000).collect();
    json_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({"error": SERVER_ERROR, "detail": detail, "code": "error"}),
    )
}

fn python_json(payload: &impl Serialize) -> String {
    let mut serializer = serde_json::Serializer::with_formatter(Vec::new(), PythonFormatter);
    payload
        .serialize(&mut serializer)
        .expect("a JSON payload from storage is serializable");
    String::from_utf8(serializer.into_inner()).expect("JSON is UTF-8")
}

/// `json.dumps(..., ensure_ascii=True)`: non-ASCII characters become `\uXXXX` escapes.
fn ensure_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii() {
            out.push(ch);
            continue;
        }
        let code = ch as u32;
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

fn escape_for_script(json: &str) -> String {
    json.replace('<', "\\u003c")
}

/// Object keys in sorted order for `json.dumps(..., sort_keys=True)`.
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

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

/// Python's `str(value)` for the scalar shapes settings and journals hold.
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
