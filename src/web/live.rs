//! Live sessions and browser event streams for `freehand web`.
//!
//! A [`Live`] owns the sessions this process drives. A session is loaded from its folder, and a
//! turn appends the person's input through [`session_start::append_first_input`], then runs
//! [`responses_turn::run_turn`] and reports its events, and its journal, as the browser's events.
//! One turn runs at a time per session; a second message is refused while it works.
//!
//! Routes: `POST /api/trust`, `POST /api/sessions`, `GET /api/sessions/<id>`,
//! `GET /api/sessions/<id>/events` (server-sent events), `POST /api/sessions/<id>/message`,
//! `POST /api/sessions/<id>/unqueue`, `POST /api/sessions/<id>/interrupt`,
//! `GET /api/sessions/<id>/images/<name>` and `GET /api/sessions/<id>/queued-images/<name>`.
//! They mount beside the other routes and inherit the same Host, Origin and token guard.

mod routes;

use std::collections::{HashMap, VecDeque};
use std::env;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{Extension, Path as UrlPath, Request, State};
use axum::http::header::{CACHE_CONTROL, CONNECTION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use http_body::Frame;
use serde_json::{Map, Value, json};

use super::Hub;
use super::http::{error, json as json_response, query_value, read_json};
use super::rewind::{self, Store};
use crate::runtime::Cancel;
use crate::runtime::auth as runtime_auth;
use crate::runtime::config;
use crate::runtime::providers::copilot;
use crate::runtime::providers::responses_ws::{self, SteerHandle, Steering};
use crate::runtime::responses_turn::{self, Event, Outcome};
use crate::runtime::user_hooks::{TurnStatus, UserHooks};
use crate::storage::auth;
use crate::storage::gitflow;
use crate::storage::history::{self, Entry};
use crate::storage::project::Project;
use crate::storage::{session_lock, session_start, sessions, transcript};

/// Events kept for an SSE reconnect (`Controller.buffer`).
const BUFFER: usize = 500;
/// A comment line this often keeps an idle stream open through proxies and sleeps.
const PING: Duration = Duration::from_secs(15);
/// Characters of a command's output sent to the interface (`control.OUTPUT_MAX`).
const OUTPUT_MAX: usize = 20_000;
const IMAGES_MAX: usize = 8;
const IMAGE_MAX: usize = 4_000_000;
const IMAGES: &str = "images";
const QUEUED_IMAGES: &str = ".state/queue/images";

const SERVER_ERROR: &str = "Something went wrong in Freehand's local service. Try again; if it happens again, \
Service health in Settings has diagnostics to copy.";

/// The sessions this process drives, and the profile they are saved in.
struct Live {
    home: PathBuf,
    cwd: PathBuf,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    running: AtomicUsize,
}

impl Live {
    fn session(&self, id: &str) -> Result<Arc<Session>, Response> {
        if id.contains('/') || id == "." || id == ".." {
            return Err(not_found());
        }
        if let Some(session) = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(id)
        {
            return Ok(Arc::clone(session));
        }
        let dir = sessions::sessions_dir(&self.home).join(id);
        if !dir.join("session.json").is_file() {
            return Err(not_found());
        }
        let loaded = sessions::load(&dir).map_err(|failure| unexpected(&failure.to_string()))?;
        let cwd = loaded
            .cwd()
            .filter(|cwd| !cwd.is_empty())
            .map_or_else(|| self.cwd.clone(), PathBuf::from);
        let mut map = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(Arc::clone(map.entry(id.to_owned()).or_insert_with(|| {
            Arc::new(Session::new(&self.home, dir, cwd))
        })))
    }

    fn register(&self, id: String, dir: PathBuf, cwd: PathBuf) -> Arc<Session> {
        let session = Arc::new(Session::new(&self.home, dir, cwd));
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, Arc::clone(&session));
        session
    }

    fn start_running(&self, hub: &Hub) {
        if self.running.fetch_add(1, Ordering::AcqRel) == 0 {
            hub.set_busy(true);
        }
    }

    fn stop_running(&self, hub: &Hub) {
        if self.running.fetch_sub(1, Ordering::AcqRel) == 1 {
            hub.set_busy(false);
        }
    }

    /// `Workbench.idle_folder`: no conversation, here or in another Freehand process, may be
    /// writing the files this session is about to restore.
    fn folder_busy(&self, session: &Session) -> Option<&'static str> {
        let cwd = resolved(session.store.workdir());
        let running: Vec<Arc<Session>> = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        for other in running {
            if resolved(other.store.workdir()) != cwd {
                continue;
            }
            if other.lock().busy {
                return Some("This waits until the model is done.");
            }
        }
        if let Ok(records) = sessions::all_sessions(&self.home) {
            for record in records {
                let Some(path) = record.cwd() else {
                    continue;
                };
                if resolved(Path::new(path)) != cwd {
                    continue;
                }
                if session_lock::held_by_another(&record.dir.join(".state")).unwrap_or(false) {
                    return Some("A session is working in this folder.");
                }
            }
        }
        None
    }
}

/// One session this process may run a turn for.
struct Session {
    home: PathBuf,
    dir: PathBuf,
    cwd: PathBuf,
    /// The session's checkpoints and messages, created once so a Git failure keeps undo disabled.
    store: Store,
    hooks: UserHooks,
    start_hook: Mutex<Option<std::thread::JoinHandle<()>>>,
    live: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    seq: u64,
    buffer: VecDeque<Value>,
    listeners: HashMap<u64, tokio::sync::mpsc::UnboundedSender<Value>>,
    next_listener: u64,
    busy: bool,
    stopping: bool,
    since: Option<f64>,
    /// What the working turn is at now, for Activity; only the derived label/first command line.
    doing: Option<Value>,
    /// Bash tool starts in this process, added to the persisted count when a turn reports.
    bash_calls: u64,
    cancel: Option<Cancel>,
    queue: Vec<Queued>,
    /// The live steering channel of the running turn, if that turn can take one.
    steer: Option<SteerHandle>,
    lock: Option<session_lock::SessionLock>,
    shell: Option<routes::ShellRun>,
    pending_shared: Vec<String>,
    pending: Map<String, Value>,
    suggestion_turn: Option<String>,
    suggestion: Option<routes::SuggestionRun>,
    title_tried: bool,
    title_manual: bool,
}

/// A message held for after the running turn (`Controller.waiting` and `deferred`).
#[derive(Clone, Debug)]
struct Queued {
    id: String,
    text: String,
    mode: String,
    images: Vec<QueuedImage>,
    /// Handed to the running response: it cannot be taken back until the call ends without accepting it.
    steering: bool,
}

#[derive(Clone, Debug)]
struct QueuedImage {
    name: String,
    picture: String,
}

enum StartError {
    Busy,
    Elsewhere,
    Io(io::Error),
}

impl Session {
    fn new(home: &Path, dir: PathBuf, cwd: PathBuf) -> Self {
        let store = Store::new(home, &dir, &cwd);
        let suggestion_turn = routes::load_suggestion_turn(&dir);
        let bash_calls = sessions::load(&dir)
            .ok()
            .and_then(|session| session.state.get("bash_calls").and_then(Value::as_u64))
            .unwrap_or(0);
        let hooks = UserHooks::new(home, &dir, store.workdir());
        let mut start = hooks.clone();
        let start_hook = std::thread::spawn(move || start.on_session_start());
        Self {
            home: home.to_path_buf(),
            dir,
            cwd,
            store,
            hooks,
            start_hook: Mutex::new(Some(start_hook)),
            live: Mutex::new(Inner {
                suggestion_turn,
                bash_calls,
                ..Inner::default()
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Number an event and hand it to the buffer and every stream. A stream whose reader is gone is
    /// dropped here, so the ring buffer is the only state a disconnected listener leaves.
    fn emit(&self, event: Value) {
        let mut inner = self.lock();
        update_doing(&mut inner, &event);
        emit_locked(&mut inner, event);
    }

    fn replay_after(inner: &Inner, after: u64) -> Option<Vec<Value>> {
        if after > inner.seq {
            return None;
        }
        if after == inner.seq {
            return Some(Vec::new());
        }
        if inner
            .buffer
            .front()
            .and_then(|event| event.get("seq"))
            .and_then(Value::as_u64)
            .is_none_or(|first| first > after + 1)
        {
            return None;
        }
        Some(
            inner
                .buffer
                .iter()
                .filter(|event| {
                    event
                        .get("seq")
                        .and_then(Value::as_u64)
                        .is_some_and(|seq| seq > after)
                })
                .cloned()
                .collect(),
        )
    }

    fn state(&self) -> Value {
        let (busy, stopping, since, queue, steer, owns) = {
            let inner = self.lock();
            (
                inner.busy,
                inner.stopping,
                inner.since,
                inner.queue.clone(),
                inner.steer.is_some() && !inner.queue.iter().any(|entry| !entry.images.is_empty()),
                inner.lock.is_some(),
            )
        };
        let elsewhere = !busy
            && !owns
            && session_lock::held_by_another(&self.dir.join(".state")).unwrap_or(false);
        self.state_of(busy, stopping, since, &queue, elsewhere, steer)
    }

    fn state_of(
        &self,
        busy: bool,
        stopping: bool,
        since: Option<f64>,
        queue: &[Queued],
        elsewhere: bool,
        steer: bool,
    ) -> Value {
        let (suggestion_turn, pending) = {
            let inner = self.lock();
            (inner.suggestion_turn.clone(), inner.pending.clone())
        };
        let config = config::load_config(&self.dir).unwrap_or_default();
        let session = sessions::load(&self.dir).ok();
        let items = transcript::read_edit(&self.dir)
            .ok()
            .flatten()
            .map_or(0, |transcript| transcript.items.len());
        let title = session
            .as_ref()
            .map(|session| session.title.clone())
            .unwrap_or_default();
        let project = session
            .as_ref()
            .and_then(|session| session.project_path().map(str::to_owned));
        let pinned = session.as_ref().is_some_and(sessions::Session::pinned);
        let archived = session.as_ref().is_some_and(sessions::Session::archived);
        let model_calls = session.as_ref().map_or(0, |session| session.turns);
        json!({
            "id": self.dir.file_name().map(|name| name.to_string_lossy().into_owned()),
            "title": title,
            "cwd": self.cwd.to_string_lossy(),
            "busy": busy,
            "project": project,
            "stopping": stopping,
            "retry": null,
            "transport_notice": null,
            "elsewhere": elsewhere,
            "pinned": pinned,
            "archived": archived,
            "model": config.get("model").cloned().unwrap_or(Value::Null),
            "reasoning_effort": config.get("reasoning_effort").cloned().unwrap_or(Value::Null),
            "compaction": config.get("compaction").cloned().unwrap_or(Value::Null),
            "progress_updates": truthy(config.get("progress_updates")),
            "next_question": truthy(config.get("next_question")),
            "suggestion_turn": suggestion_turn,
            "provider": config
                .get("provider")
                .filter(|value| truthy(Some(*value)))
                .cloned()
                .unwrap_or_else(|| json!(config::RESPONSES)),
            "models_scope": "",
            "account": "",
            "context_tokens": session
                .as_ref()
                .and_then(|session| session.state.get("last_context_tokens"))
                .cloned()
                .unwrap_or_else(|| json!(0)),
            "context_window": config.get("context_window").cloned().unwrap_or(Value::Null),
            "context_share": "",
            "cost": "",
            "model_calls": session
                .as_ref()
                .and_then(|session| session.state.get("model_calls"))
                .and_then(Value::as_u64)
                .unwrap_or(model_calls.max(0) as u64),
            "since": since,
            "steer": steer,
            "doing": if busy { self.lock().doing.clone() } else { None },
            "commands": self.lock().bash_calls,
            "items": items,
            "undo_off": self.store.disabled(),
            "queued": queue.iter().map(|entry| entry.text.clone()).collect::<Vec<_>>(),
            "queued_messages": queued_messages(queue),
            "pending": pending,
        })
    }

    /// Claim the session for one turn and take the process lock before any input is read or
    /// appended. The guard lives with the session until the turn, or the queued sequence, ends.
    fn start_turn(&self) -> Result<Cancel, StartError> {
        let mut inner = self.lock();
        if inner.busy {
            return Err(StartError::Busy);
        }
        let lock = match session_lock::acquire(&self.dir.join(".state")) {
            Ok(lock) => lock,
            Err(session_lock::Error::Busy) => return Err(StartError::Elsewhere),
            Err(session_lock::Error::Io { source, .. }) => return Err(StartError::Io(source)),
        };
        let cancel = Cancel::new();
        inner.busy = true;
        inner.stopping = false;
        inner.since = Some(now());
        inner.cancel = Some(cancel.clone());
        inner.steer = None;
        for entry in &mut inner.queue {
            entry.steering = false;
        }
        inner.lock = Some(lock);
        Ok(cancel)
    }

    fn finish_turn(&self) {
        let mut inner = self.lock();
        inner.busy = false;
        inner.stopping = false;
        inner.since = None;
        inner.cancel = None;
        inner.steer = None;
        for entry in &mut inner.queue {
            entry.steering = false;
        }
        inner.lock = None;
    }
}

/// Mount the live routes for the profile `FREEHAND_HOME` names; a profile that cannot be found
/// mounts nothing rather than inventing a second one.
pub fn router(hub: &Hub) -> Router<Arc<Hub>> {
    let Ok(home) = crate::storage::home() else {
        return Router::new();
    };
    let live = Arc::new(Live {
        home,
        cwd: hub.cwd().to_path_buf(),
        sessions: Mutex::new(HashMap::new()),
        running: AtomicUsize::new(0),
    });
    Router::new()
        .route("/api/trust", post(trust))
        .route("/api/sessions", post(create))
        .route("/api/sessions/{id}", get(session_state))
        .route("/api/sessions/{id}/events", get(events))
        .route("/api/sessions/{id}/message", post(message))
        .route("/api/sessions/{id}/unqueue", post(unqueue))
        .route("/api/sessions/{id}/interrupt", post(interrupt))
        .route("/api/sessions/{id}/images/{name}", get(session_image))
        .route("/api/sessions/{id}/queued-images/{name}", get(queued_image))
        .route("/api/sessions/{id}/changes", get(changes))
        .route("/api/sessions/{id}/rewind-preview", get(rewind_preview))
        .route("/api/sessions/{id}/revert-files", post(revert_files))
        .route("/api/sessions/{id}/undo", post(undo))
        .route("/api/sessions/{id}/rewind", post(rewind))
        .route("/api/sessions/{id}/context", get(routes::context))
        .route("/api/sessions/{id}/title", post(routes::title))
        .route("/api/sessions/{id}/flag", post(routes::flag))
        .route("/api/sessions/{id}/delete", post(routes::delete))
        .route("/api/sessions/{id}/branch", post(routes::branch))
        .route("/api/sessions/{id}/config", post(routes::config))
        .route("/api/sessions/{id}/suggestion", post(routes::suggestion))
        .route("/api/sessions/{id}/shell", post(routes::shell))
        .route("/api/workbench/tasks", get(routes::tasks))
        .route("/api/workbench/usage", get(routes::usage))
        .route("/api/workbench/workspaces", get(routes::workspaces))
        .route("/api/workbench/trash", get(routes::trash))
        .route("/api/workbench/restore", post(routes::restore))
        .route("/api/workbench/purge", post(routes::purge))
        .route("/api/workbench/cleanup", post(routes::cleanup))
        .layer(Extension(live))
}

async fn trust(Extension(live): Extension<Arc<Live>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let cwd = match folder(&live, data.get("cwd").and_then(Value::as_str)) {
        Ok(cwd) => cwd,
        Err(response) => return response,
    };
    let trusted = truthy(data.get("trusted"));
    let project = discover(&cwd).await;
    match project.set_trust(&live.home, trusted) {
        Ok(()) => json_response(StatusCode::OK, &json!({"ok": true})),
        Err(failure) => unexpected(&failure.to_string()),
    }
}

async fn create(Extension(live): Extension<Arc<Live>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let cwd = match location(&live, &data) {
        Ok(cwd) => cwd,
        Err(response) => return response,
    };
    if let Some(cwd) = &cwd {
        let project = discover(cwd).await;
        if project.trust(&live.home).is_none() {
            return json_response(
                StatusCode::CONFLICT,
                &json!({
                    "error": "Do you trust the files in this folder?",
                    "code": "needs_trust",
                    "project": project.key().to_string_lossy(),
                }),
            );
        }
    }
    let (cwd, worktree) = if let Some(raw) = data.get("worktree").filter(|raw| truthy(Some(raw))) {
        let (Some(project), Some(fields)) = (cwd, raw.as_object()) else {
            return error(StatusCode::BAD_REQUEST, "Invalid worktree.", "error");
        };
        let branch = fields
            .get("branch")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let base = text_of(fields.get("base").filter(|value| truthy(Some(value))), "");
        let target = match gitflow::new_worktree(&live.home, &project, branch, &base).await {
            Ok(target) => target,
            Err(failure) => {
                let status = StatusCode::from_u16(failure.status())
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                return error(status, failure.message(), "workbench");
            }
        };
        let worktree = session_start::Worktree {
            project,
            branch: branch.to_owned(),
            base,
        };
        (Some(target), Some(worktree))
    } else {
        (cwd, None)
    };
    let options = session_start::Options {
        cwd,
        interactive: true,
        overrides: None,
        project: true,
        worktree,
        web: true,
    };
    let started = match session_start::create(&live.home, options).await {
        Ok(started) => started,
        Err(failure) => return unexpected(&failure.to_string()),
    };
    let Some(id) = started
        .dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
    else {
        return unexpected("the session has no directory name");
    };
    live.register(id.clone(), started.dir, started.cwd);
    json_response(StatusCode::OK, &json!({"id": id}))
}

async fn session_state(
    Extension(live): Extension<Arc<Live>>,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    let history = tokio::task::spawn_blocking({
        let dir = session.dir.clone();
        move || history_events(&dir)
    })
    .await
    .ok()
    .unwrap_or_default();
    json_response(
        StatusCode::OK,
        &json!({"state": session.state(), "history": history}),
    )
}

async fn message(
    State(hub): State<Arc<Hub>>,
    Extension(live): Extension<Arc<Live>>,
    UrlPath(id): UrlPath<String>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    if !session.lock().busy {
        routes::drain_pending_shared(&session);
    }
    let mode = data
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("steer")
        .to_owned();
    if mode != "steer" && mode != "queue" {
        return refused("Message mode must be steer or queue.");
    }
    let mut attachments = match attachments(&data) {
        Ok(attachments) => attachments,
        Err(response) => return response,
    };
    let stored = match stored_attachments(&session.dir, &data) {
        Ok(stored) => stored,
        Err(response) => return response,
    };
    attachments.extend(stored);
    attachments.truncate(IMAGES_MAX);
    let text = data
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let text = if text.is_empty() && !attachments.is_empty() {
        "(see the image)".to_owned()
    } else {
        text
    };
    if text.is_empty() && attachments.is_empty() {
        return refused("The message is empty.");
    }

    // A steer goes live only when the running call can take it and no image is waiting ahead of it;
    // every other message waits for its own turn, with its mode and queue id intact.
    let queued = {
        let mut inner = session.lock();
        if inner.busy {
            let images = match store_queued_images(&session.dir, &attachments) {
                Ok(images) => images,
                Err(failure) => return unexpected(&failure.to_string()),
            };
            let id = new_queue_id();
            if mode == "steer"
                && images.is_empty()
                && !inner.queue.iter().any(|entry| !entry.images.is_empty())
                && let Some(handle) = inner.steer.clone()
            {
                inner.queue.push(Queued {
                    id: id.clone(),
                    text: text.clone(),
                    mode: mode.clone(),
                    images,
                    steering: true,
                });
                // The provider can accept only after this lock is released, so the entry is already queued.
                if !handle.steer_tagged(Some(id), text.clone())
                    && let Some(entry) = inner.queue.last_mut()
                {
                    entry.steering = false;
                }
            } else {
                inner.queue.push(Queued {
                    id,
                    text: text.clone(),
                    mode: mode.clone(),
                    images,
                    steering: false,
                });
            }
            let queue = inner.queue.clone();
            let (stopping, since) = (inner.stopping, inner.since);
            let steer =
                inner.steer.is_some() && !inner.queue.iter().any(|entry| !entry.images.is_empty());
            Some((stopping, since, queue, steer))
        } else {
            None
        }
    };
    if let Some((stopping, since, queue, steer)) = queued {
        let state = session.state_of(true, stopping, since, &queue, false, steer);
        session.emit(json!({"type": "queue_changed", "state": state}));
        return json_response(StatusCode::OK, &json!({"result": "queued"}));
    }

    let cancel = match session.start_turn() {
        Ok(cancel) => cancel,
        Err(StartError::Busy) => return busy(),
        Err(StartError::Elsewhere) => return elsewhere(),
        Err(StartError::Io(failure)) => return unexpected(&failure.to_string()),
    };
    routes::invalidate_suggestion(&session);
    live.start_running(&hub);
    let config = match config::load_config(&session.dir) {
        Ok(config) => config,
        Err(failure) => {
            session.finish_turn();
            live.stop_running(&hub);
            return unexpected(&failure.to_string());
        }
    };
    let provider = config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES);
    if !matches!(
        provider,
        config::RESPONSES | config::CHAT | config::ANTHROPIC | config::COPILOT
    ) {
        session.finish_turn();
        live.stop_running(&hub);
        return refused("This provider is not available in the native web service yet.");
    }
    let steering = new_steering(&config);
    if let Some(steering) = &steering {
        session.lock().steer = Some(steering.handle());
    }
    let api_key = match resolve_key(&live.home, &config) {
        Ok(api_key) => api_key,
        Err(problem) => {
            session.finish_turn();
            live.stop_running(&hub);
            return refused(&problem);
        }
    };
    let pictures = match store_images(&session.dir.join(IMAGES), &attachments) {
        Ok(pictures) => pictures,
        Err(failure) => {
            session.finish_turn();
            live.stop_running(&hub);
            return unexpected(&failure.to_string());
        }
    };
    let label = rewind::label(&text);
    let job = Arc::clone(&session);
    let commit = match tokio::task::spawn_blocking(move || job.store.checkpoint(&label)).await {
        Ok(Ok(commit)) => commit,
        Ok(Err(failure)) => {
            session.finish_turn();
            live.stop_running(&hub);
            return unexpected(&failure.to_string());
        }
        Err(failure) => {
            session.finish_turn();
            live.stop_running(&hub);
            return unexpected(&failure.to_string());
        }
    };
    let input = input_from(&text, &attachments);
    if let Err(failure) = session_start::append_first_input(&live.home, &session.dir, &input).await
    {
        session.finish_turn();
        live.stop_running(&hub);
        return unexpected(&failure.to_string());
    }
    if let Some(commit) = &commit {
        let _ = session_start::set_last_commit(&session.dir, commit);
    }
    let asked = asked_questions(&session.dir);
    let start_turn = model_calls(&session.dir);
    journal(
        &session.dir,
        json!({"ts": now(), "kind": "user", "text": text, "images": attachments.len()}),
    );
    session.emit(json!({
        "type": "user",
        "text": text,
        "images": attachments.len(),
        "pictures": pictures,
        "n": asked,
    }));
    tokio::spawn(drive_turns(
        Arc::clone(&session),
        Arc::clone(&live),
        Arc::clone(&hub),
        config,
        api_key,
        start_turn,
        commit,
        cancel,
        steering,
    ));
    json_response(StatusCode::OK, &json!({"result": "started"}))
}

async fn interrupt(
    Extension(live): Extension<Arc<Live>>,
    UrlPath(id): UrlPath<String>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    if let Err(response) = read_json(&parts.headers, body).await {
        return *response;
    }
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    if routes::stop_shell(&session) {
        return json_response(StatusCode::OK, &json!({"ok": true}));
    }
    let first = {
        let mut inner = session.lock();
        if !inner.busy {
            return json_response(StatusCode::OK, &json!({"ok": true}));
        }
        let first = !inner.stopping;
        inner.stopping = true;
        if let Some(cancel) = &inner.cancel {
            cancel.cancel();
        }
        first
    };
    if first {
        session.emit(json!({"type": "stopping"}));
    }
    json_response(StatusCode::OK, &json!({"ok": true}))
}

async fn unqueue(
    Extension(live): Extension<Arc<Live>>,
    UrlPath(id): UrlPath<String>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    let text = data
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let queue_id = data
        .get("queue_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let removed = {
        let mut inner = session.lock();
        let index = if queue_id.is_empty() {
            inner.queue.iter().rposition(|entry| entry.text == text)
        } else {
            inner.queue.iter().position(|entry| entry.id == queue_id)
        };
        let Some(index) = index else {
            return refused("The model has read it already.");
        };
        if inner.queue[index].steering {
            return refused("The model has read it already.");
        }
        inner.queue.remove(index)
    };
    let state = session.state();
    session.emit(json!({
        "type": "unqueued",
        "text": removed.text,
        "queue_id": removed.id,
        "state": state,
    }));
    json_response(StatusCode::OK, &json!({"state": state}))
}

async fn session_image(
    Extension(live): Extension<Arc<Live>>,
    UrlPath((id, name)): UrlPath<(String, String)>,
) -> Response {
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    image_response(&session.dir, IMAGES, &name)
}

async fn queued_image(
    Extension(live): Extension<Arc<Live>>,
    UrlPath((id, name)): UrlPath<(String, String)>,
) -> Response {
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    image_response(&session.dir, QUEUED_IMAGES, &name)
}

async fn changes(
    Extension(live): Extension<Arc<Live>>,
    UrlPath(id): UrlPath<String>,
    uri: Uri,
) -> Response {
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    let commit = query_value(uri.query(), "commit");
    let to = query_value(uri.query(), "to");
    if [commit.as_deref(), to.as_deref()]
        .into_iter()
        .flatten()
        .any(|checkpoint| !is_checkpoint(checkpoint))
    {
        return error(
            StatusCode::BAD_REQUEST,
            "That is not a checkpoint.",
            "error",
        );
    }
    let job = Arc::clone(&session);
    match tokio::task::spawn_blocking(move || job.store.changes(commit.as_deref(), to.as_deref()))
        .await
    {
        Ok(Ok(value)) => json_response(StatusCode::OK, &value),
        Ok(Err(failure)) => rewind_error(failure),
        Err(failure) => unexpected(&failure.to_string()),
    }
}

async fn rewind_preview(
    Extension(live): Extension<Arc<Live>>,
    UrlPath(id): UrlPath<String>,
    uri: Uri,
) -> Response {
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    if session.lock().busy {
        return waiting();
    }
    if live.folder_busy(&session).is_some() {
        return json_response(
            StatusCode::OK,
            &json!({
                "files": [],
                "off": "Another conversation is working in this folder. Only the conversation will be undone.",
            }),
        );
    }
    let n = query_value(uri.query(), "n")
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(-1);
    let job = Arc::clone(&session);
    match tokio::task::spawn_blocking(move || job.store.preview(n)).await {
        Ok(Ok(value)) => json_response(StatusCode::OK, &value),
        Ok(Err(failure)) => rewind_error(failure),
        Err(failure) => unexpected(&failure.to_string()),
    }
}

async fn undo(
    Extension(live): Extension<Arc<Live>>,
    UrlPath(id): UrlPath<String>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    if let Err(response) = read_json(&parts.headers, body).await {
        return *response;
    }
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    if session.lock().busy {
        return waiting();
    }
    if let Some(message) = live.folder_busy(&session) {
        return refused(message);
    }
    routes::invalidate_suggestion(&session);
    let result = {
        let _held = match hold_session(&session) {
            Ok(held) => held,
            Err(response) => return response,
        };
        let job = Arc::clone(&session);
        tokio::task::spawn_blocking(move || job.store.undo()).await
    };
    let mut value = match result {
        Ok(Ok(value)) => value,
        Ok(Err(failure)) => return rewind_error(failure),
        Err(failure) => return unexpected(&failure.to_string()),
    };
    if let Some(object) = value.as_object_mut() {
        object.insert("state".to_owned(), session.state());
    }
    json_response(StatusCode::OK, &value)
}

async fn revert_files(
    Extension(live): Extension<Arc<Live>>,
    UrlPath(id): UrlPath<String>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let Some(items) = data.get("paths").and_then(Value::as_array) else {
        return error(
            StatusCode::BAD_REQUEST,
            "Choose the files to put back.",
            "error",
        );
    };
    let paths: Vec<String> = items
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    if paths.is_empty()
        || paths.len() != items.len()
        || !paths.iter().all(|path| rewind::is_relative_path(path))
    {
        return error(
            StatusCode::BAD_REQUEST,
            "Choose the files to put back.",
            "error",
        );
    }
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    if session.lock().busy {
        return waiting();
    }
    if let Some(message) = live.folder_busy(&session) {
        return refused(message);
    }
    routes::invalidate_suggestion(&session);
    let result = {
        let _held = match hold_session(&session) {
            Ok(held) => held,
            Err(response) => return response,
        };
        let job = Arc::clone(&session);
        tokio::task::spawn_blocking(move || job.store.revert(&paths)).await
    };
    match result {
        Ok(Ok(value)) => json_response(StatusCode::OK, &value),
        Ok(Err(failure)) => rewind_error(failure),
        Err(failure) => unexpected(&failure.to_string()),
    }
}

async fn rewind(
    Extension(live): Extension<Arc<Live>>,
    UrlPath(id): UrlPath<String>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let data = match read_json(&parts.headers, body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let n = integer(data.get("n"));
    let what = data
        .get("what")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    if session.lock().busy {
        return waiting();
    }
    routes::invalidate_suggestion(&session);
    let code = matches!(what.as_str(), "code" | "both");
    if code && live.folder_busy(&session).is_some() {
        return json_response(
            StatusCode::CONFLICT,
            &json!({
                "error": "Another conversation is working in this folder. Uncheck \u{2018}Revert file \
                          changes\u{2019} to undo the conversation only, or stop that conversation first.",
                "code": "folder_busy",
            }),
        );
    }
    let (result, pictures) = {
        let _held = match hold_session(&session) {
            Ok(held) => held,
            Err(response) => return response,
        };
        let pictures = if what != "code" {
            let dir = session.dir.clone();
            let history = tokio::task::spawn_blocking(move || history_events(&dir))
                .await
                .unwrap_or_default();
            history
                .iter()
                .find(|event| {
                    event.get("type").and_then(Value::as_str) == Some("user")
                        && event.get("n").and_then(Value::as_i64) == Some(n)
                })
                .and_then(|event| event.get("pictures"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let job = Arc::clone(&session);
        let result = tokio::task::spawn_blocking(move || job.store.rewind(n, &what)).await;
        (result, pictures)
    };
    let mut value = match result {
        Ok(Ok(value)) => value,
        Ok(Err(failure)) => return rewind_error(failure),
        Err(failure) => return unexpected(&failure.to_string()),
    };
    let conversation = value
        .get("conversation")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let dir = session.dir.clone();
    let history = tokio::task::spawn_blocking(move || history_events(&dir))
        .await
        .unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "pictures".to_owned(),
            if conversation {
                Value::Array(pictures)
            } else {
                json!([])
            },
        );
        object.insert("history".to_owned(), Value::Array(history));
        object.insert("state".to_owned(), session.state());
    }
    json_response(StatusCode::OK, &value)
}

fn image_response(dir: &Path, folder: &str, name: &str) -> Response {
    match read_picture(dir, folder, name) {
        Ok((bytes, mime)) => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, mime)
            .header(CACHE_CONTROL, "private, max-age=86400")
            .body(Body::from(bytes))
            .expect("image headers are valid"),
        Err(ImageError::NotFound) => error(StatusCode::NOT_FOUND, "No such image.", "error"),
        Err(ImageError::TooLarge) => error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "This image is too large.",
            "error",
        ),
    }
}

async fn events(
    State(hub): State<Arc<Hub>>,
    Extension(live): Extension<Arc<Live>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let session = match live.session(&id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    let after = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .or_else(|| query_value(uri.query(), "after"))
        .and_then(|value| value.trim().parse::<u64>().ok());
    let (listener, receiver, hello_seq, missed) = {
        let mut inner = session.lock();
        let missed = after.and_then(|after| Session::replay_after(&inner, after));
        inner.next_listener += 1;
        let listener = inner.next_listener;
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        inner.listeners.insert(listener, sender);
        (listener, receiver, inner.seq, missed)
    };
    let state = session.state();
    let hello = json!({
        "type": "hello",
        "state": state,
        "resumed": missed.is_some(),
        "seq": hello_seq,
    });
    let (body_sender, body) = tokio::sync::mpsc::unbounded_channel::<Bytes>();
    tokio::spawn(stream_events(
        Arc::clone(&session),
        Arc::clone(&hub),
        listener,
        receiver,
        body_sender,
        hello,
        missed,
    ));
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(CACHE_CONTROL, "no-store")
        .header(CONNECTION, "close")
        .body(Body::new(EventBody { receiver: body }))
        .expect("event stream headers are valid")
}

async fn stream_events(
    session: Arc<Session>,
    hub: Arc<Hub>,
    listener: u64,
    mut receiver: tokio::sync::mpsc::UnboundedReceiver<Value>,
    sender: tokio::sync::mpsc::UnboundedSender<Bytes>,
    hello: Value,
    missed: Option<Vec<Value>>,
) {
    let mut pending: VecDeque<Value> = std::iter::once(hello)
        .chain(missed.unwrap_or_default())
        .collect();
    while let Some(event) = pending.pop_front() {
        if sender.send(frame(&event)).is_err() {
            session.lock().listeners.remove(&listener);
            return;
        }
    }
    let mut ticker = tokio::time::interval(PING);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;
    hub.touch();
    loop {
        tokio::select! {
            event = receiver.recv() => match event {
                Some(event) => {
                    if sender.send(frame(&event)).is_err() {
                        break;
                    }
                }
                None => break,
            },
            _ = ticker.tick() => {
                if sender.send(Bytes::from_static(b": ping\n\n")).is_err() {
                    break;
                }
                hub.touch();
            }
        }
    }
    session.lock().listeners.remove(&listener);
    hub.touch();
}

/// The same derived Activity line as `control.doing`: a step label, or a command's first line.
/// Only those capped strings leave the event; the rest of the tool arguments stay in the session.
fn update_doing(inner: &mut Inner, event: &Value) {
    let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
    let label = inner
        .doing
        .as_ref()
        .and_then(|doing| doing.get("label"))
        .cloned();
    let with_label = |mut value: Value| {
        if let Some(label) = label.clone()
            && !label.is_null()
        {
            value["label"] = label;
        }
        value
    };
    match kind {
        "model_call" | "reasoning" | "tool_end" | "retry_end" => {
            if kind == "reasoning"
                && inner
                    .doing
                    .as_ref()
                    .and_then(|doing| doing.get("kind"))
                    .and_then(Value::as_str)
                    == Some("thinking")
            {
                return;
            }
            inner.doing = Some(with_label(json!({"kind": "thinking"})));
        }
        "text" => {
            if inner
                .doing
                .as_ref()
                .and_then(|doing| doing.get("kind"))
                .and_then(Value::as_str)
                != Some("writing")
            {
                inner.doing = Some(with_label(json!({"kind": "writing"})));
            }
        }
        "tool_start" => {
            let name = event.get("name").and_then(Value::as_str).unwrap_or("");
            let args = event.get("args").and_then(Value::as_object);
            let description = args
                .and_then(|args| args.get("description"))
                .and_then(Value::as_str)
                .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|text| !text.is_empty())
                .map(|text| text.chars().take(120).collect::<String>());
            let line = description.clone().or_else(|| {
                args.and_then(|args| args.get("command"))
                    .and_then(Value::as_str)
                    .and_then(|command| {
                        command.lines().map(str::trim).find(|line| !line.is_empty())
                    })
                    .map(|line| line.chars().take(160).collect::<String>())
            });
            let mut value = if name == "bash" {
                json!({"kind": "command", "text": line.unwrap_or_default()})
            } else {
                json!({"kind": "tool", "text": name})
            };
            if let Some(description) = description {
                value["label"] = Value::String(description);
            }
            inner.doing = Some(value);
            if name == "bash" {
                inner.bash_calls += 1;
            }
        }
        "retry" => inner.doing = Some(with_label(json!({"kind": "retrying"}))),
        "compaction_start" => inner.doing = Some(with_label(json!({"kind": "compacting"}))),
        "turn_end" | "idle" | "interrupt" => inner.doing = None,
        _ => {}
    }
}

fn emit_locked(inner: &mut Inner, mut event: Value) {
    inner.seq += 1;
    if let Some(object) = event.as_object_mut() {
        object.insert("seq".to_owned(), json!(inner.seq));
    }
    inner.buffer.push_back(event.clone());
    if inner.buffer.len() > BUFFER {
        inner.buffer.pop_front();
    }
    inner
        .listeners
        .retain(|_, sender| sender.send(event.clone()).is_ok());
}

fn frame(event: &Value) -> Bytes {
    let id = event
        .get("seq")
        .and_then(Value::as_u64)
        .map(|seq| format!("id: {seq}\n"))
        .unwrap_or_default();
    let data = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
    Bytes::from(format!("{id}data: {data}\n\n"))
}

/// A body that ends when its writer is done or its reader goes away.
struct EventBody {
    receiver: tokio::sync::mpsc::UnboundedReceiver<Bytes>,
}

impl HttpBody for EventBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        match this.receiver.poll_recv(cx) {
            Poll::Ready(Some(bytes)) => Poll::Ready(Some(Ok(Frame::data(bytes)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn drive_turns(
    session: Arc<Session>,
    live: Arc<Live>,
    hub: Arc<Hub>,
    config: Map<String, Value>,
    api_key: Option<String>,
    mut start_turn: u64,
    mut commit: Option<String>,
    mut cancel: Cancel,
    mut steering: Option<Steering>,
) {
    let auth_base = runtime_auth::auth_base();
    let start_hook = session
        .start_hook
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(start_hook) = start_hook {
        let _ = tokio::task::spawn_blocking(move || start_hook.join()).await;
    }
    loop {
        let started = Instant::now();
        let observer_session = Arc::clone(&session);
        let active_steering = steering.take().or_else(|| new_steering(&config));
        if let Some(active) = &active_steering {
            session.lock().steer = Some(active.handle());
        }
        let result = responses_turn::run_turn(
            responses_turn::Turn {
                session: &session.dir,
                config: &config,
                start_turn,
                api_key: api_key.as_deref(),
                home: &live.home,
                auth_base: &auth_base,
                steering: active_steering,
                hooks: Some(session.hooks.clone()),
            },
            &cancel,
            move |event| {
                observe(&observer_session, event);
                Ok(())
            },
        )
        .await;
        {
            let mut inner = session.lock();
            inner.steer = None;
            for entry in &mut inner.queue {
                entry.steering = false;
            }
        }
        let elapsed = started.elapsed().as_secs_f64();
        let (status, summary, journal_kind) = classify(result, api_key.as_deref());
        routes::record_turn(&session, status, &summary);
        if matches!(status, "replied" | "done") {
            routes::maybe_auto_title(&session);
        }
        match journal_kind {
            JournalKind::Interrupted => {
                journal(&session.dir, json!({"ts": now(), "kind": "interrupt"}));
            }
            JournalKind::Error => {
                journal(
                    &session.dir,
                    json!({"ts": now(), "kind": "turn_end", "status": status, "summary": summary}),
                );
            }
            JournalKind::None => {}
        }
        report_changes(&session, commit.take()).await;
        if status == "replied" {
            session.emit(json!({
                "type": "turn_end",
                "status": status,
                "summary": summary,
                "elapsed_s": elapsed,
            }));
            post_turn(&session, TurnStatus::Replied, elapsed).await;
            let next = {
                let mut inner = session.lock();
                if inner.stopping || inner.queue.is_empty() {
                    None
                } else {
                    Some(inner.queue.remove(0))
                }
            };
            let Some(entry) = next else {
                finish_idle(&session);
                break;
            };
            match prepare_queued(&session, &live.home, &entry).await {
                Ok((next_cancel, next_start_turn, next_commit)) => {
                    cancel = next_cancel;
                    start_turn = next_start_turn;
                    commit = next_commit;
                    continue;
                }
                Err(PrepareError::Stopped) => {
                    session.lock().queue.insert(0, entry);
                    routes::record_turn(&session, "interrupted", "");
                    finish_interrupted(&session);
                    break;
                }
                Err(PrepareError::Failed(failure)) => {
                    session.lock().queue.insert(0, entry);
                    routes::record_turn(&session, "error", &failure);
                    session.emit(json!({
                        "type": "turn_end",
                        "status": "error",
                        "summary": failure,
                    }));
                    finish_failed(&session);
                    break;
                }
            }
        } else if status == "interrupted" {
            post_turn(&session, TurnStatus::Interrupted, elapsed).await;
            finish_interrupted(&session);
            break;
        } else {
            session.emit(json!({
                "type": "turn_end",
                "status": status,
                "summary": summary,
                "elapsed_s": elapsed,
            }));
            post_turn(&session, TurnStatus::Error, elapsed).await;
            finish_failed(&session);
            break;
        }
    }
    live.stop_running(&hub);
}

async fn post_turn(session: &Session, status: TurnStatus, elapsed: f64) {
    let mut hooks = session.hooks.clone();
    let _ = tokio::task::spawn_blocking(move || hooks.post_turn(status, elapsed)).await;
}

enum JournalKind {
    Interrupted,
    Error,
    None,
}

fn classify(
    result: Result<responses_turn::Report, responses_turn::Error>,
    api_key: Option<&str>,
) -> (&'static str, String, JournalKind) {
    match result {
        Ok(report) => match report.outcome {
            Outcome::Done { .. } => ("replied", String::new(), JournalKind::None),
            Outcome::Refused { message, .. } => ("stopped_refusal", message, JournalKind::None),
            Outcome::Cancelled => ("interrupted", String::new(), JournalKind::Interrupted),
            Outcome::StoppedMaxTurns { limit } => (
                "stopped_max_turns",
                format!("max_turns={limit} reached"),
                JournalKind::None,
            ),
        },
        Err(failure) => {
            let mut summary = failure.to_string();
            if let Some(key) = api_key.filter(|key| !key.is_empty()) {
                summary = summary.replace(key, "[redacted]");
            }
            (failure.status(), summary, JournalKind::Error)
        }
    }
}

enum PrepareError {
    Stopped,
    Failed(String),
}

async fn prepare_queued(
    session: &Arc<Session>,
    home: &Path,
    entry: &Queued,
) -> Result<(Cancel, u64, Option<String>), PrepareError> {
    if session.lock().stopping {
        return Err(PrepareError::Stopped);
    }
    routes::drain_pending_shared(session);
    let mut attachments = Vec::new();
    for image in &entry.images {
        let (bytes, mime) = read_picture(&session.dir, QUEUED_IMAGES, &image.picture)
            .map_err(|_| PrepareError::Failed("A queued image is no longer there.".to_owned()))?;
        attachments.push(Attachment {
            name: image.name.clone(),
            bytes,
            mime,
        });
    }
    let pictures = store_images(&session.dir.join(IMAGES), &attachments)
        .map_err(|failure| PrepareError::Failed(failure.to_string()))?;
    let label = rewind::label(&entry.text);
    let job = Arc::clone(session);
    let commit = match tokio::task::spawn_blocking(move || job.store.checkpoint(&label)).await {
        Ok(Ok(commit)) => commit,
        Ok(Err(failure)) => return Err(PrepareError::Failed(failure.to_string())),
        Err(failure) => return Err(PrepareError::Failed(failure.to_string())),
    };
    let input = input_from(&entry.text, &attachments);
    let cancel = {
        let mut inner = session.lock();
        if inner.stopping {
            return Err(PrepareError::Stopped);
        }
        let cancel = Cancel::new();
        inner.cancel = Some(cancel.clone());
        cancel
    };
    if let Err(failure) = session_start::append_first_input(home, &session.dir, &input).await {
        return Err(PrepareError::Failed(failure.to_string()));
    }
    if let Some(commit) = &commit {
        let _ = session_start::set_last_commit(&session.dir, commit);
    }
    let asked = asked_questions(&session.dir);
    let start_turn = model_calls(&session.dir);
    journal(
        &session.dir,
        json!({"ts": now(), "kind": "user", "text": entry.text, "images": attachments.len()}),
    );
    session.emit(json!({
        "type": "user",
        "text": entry.text,
        "images": attachments.len(),
        "pictures": pictures,
        "queue_id": entry.id,
        "n": asked,
    }));
    Ok((cancel, start_turn, commit))
}

/// Record a finished turn's end boundary and show which files it changed, as `report_changes`
/// does: an empty diff makes no event, but the boundary still makes undo and rewind safe.
async fn report_changes(session: &Arc<Session>, commit: Option<String>) {
    let Some(commit) = commit else {
        return;
    };
    let job = Arc::clone(session);
    let for_job = commit.clone();
    let result = tokio::task::spawn_blocking(move || job.store.finish(&for_job)).await;
    let Ok(Ok(diff)) = result else {
        return;
    };
    if diff.files.is_empty() {
        return;
    }
    let files = serde_json::to_value(diff.files.iter().take(200).collect::<Vec<_>>())
        .unwrap_or_else(|_| Value::Array(Vec::new()));
    journal(
        &session.dir,
        json!({"kind": "changes", "files": files.clone(), "commit": commit.clone(), "to": diff.to.clone()}),
    );
    session.emit(json!({"type": "changes", "files": files, "commit": commit, "to": diff.to}));
}

fn finish_idle(session: &Session) {
    routes::drain_pending_shared(session);
    let problem = routes::apply_pending(session);
    let state = session.state_of(false, false, None, &[], false, false);
    let mut inner = session.lock();
    inner.steer = None;
    for entry in &mut inner.queue {
        entry.steering = false;
    }
    let queue = std::mem::take(&mut inner.queue);
    if !queue.is_empty() {
        let texts: Vec<String> = queue.iter().map(|entry| entry.text.clone()).collect();
        emit_locked(
            &mut inner,
            json!({
                "type": "returned",
                "texts": texts,
                "images": returned_images(&session.dir, &queue, true),
            }),
        );
    }
    inner.busy = false;
    inner.stopping = false;
    inner.since = None;
    inner.cancel = None;
    inner.lock = None;
    emit_idle(&mut inner, state, problem);
}

fn finish_interrupted(session: &Session) {
    routes::drain_pending_shared(session);
    let problem = routes::apply_pending(session);
    let state = session.state_of(false, false, None, &[], false, false);
    let mut inner = session.lock();
    inner.steer = None;
    for entry in &mut inner.queue {
        entry.steering = false;
    }
    let queue = std::mem::take(&mut inner.queue);
    let texts: Vec<String> = queue.iter().map(|entry| entry.text.clone()).collect();
    let images = returned_images(&session.dir, &queue, false);
    inner.busy = false;
    inner.stopping = false;
    inner.since = None;
    inner.cancel = None;
    inner.lock = None;
    emit_locked(
        &mut inner,
        json!({
            "type": "turn_end",
            "status": "interrupted",
            "summary": "",
            "not_sent": texts,
            "give_back": texts,
            "returned_images": images,
            "kept": false,
            "state": state,
        }),
    );
    emit_idle(&mut inner, state, problem);
}

fn finish_failed(session: &Session) {
    routes::drain_pending_shared(session);
    let problem = routes::apply_pending(session);
    let state = session.state_of(false, false, None, &[], false, false);
    let mut inner = session.lock();
    inner.steer = None;
    for entry in &mut inner.queue {
        entry.steering = false;
    }
    let queue = std::mem::take(&mut inner.queue);
    if !queue.is_empty() {
        let texts: Vec<String> = queue.iter().map(|entry| entry.text.clone()).collect();
        emit_locked(
            &mut inner,
            json!({
                "type": "returned",
                "texts": texts,
                "images": returned_images(&session.dir, &queue, true),
            }),
        );
    }
    inner.busy = false;
    inner.stopping = false;
    inner.since = None;
    inner.cancel = None;
    inner.lock = None;
    emit_idle(&mut inner, state, problem);
}

fn emit_idle(inner: &mut Inner, state: Value, problem: Option<String>) {
    let mut event = json!({"type": "idle", "state": state});
    if let Some(problem) = problem {
        event["problem"] = json!(problem);
    }
    emit_locked(inner, event);
}

fn returned_images(dir: &Path, queue: &[Queued], keep_names: bool) -> Vec<Value> {
    let mut images = Vec::new();
    for entry in queue {
        for image in &entry.images {
            let Ok((bytes, mime)) = read_picture(dir, QUEUED_IMAGES, &image.picture) else {
                continue;
            };
            let data = BASE64.encode(&bytes);
            images.push(json!({
                "name": if keep_names { image.name.clone() } else { "image".to_owned() },
                "data": data,
                "url": format!("data:{mime};base64,{data}"),
            }));
        }
    }
    images
}

fn observe(session: &Session, event: Event) {
    match event {
        Event::ModelCall { turn } => {
            journal(
                &session.dir,
                json!({"ts": now(), "turn": turn, "kind": "model_call"}),
            );
            session.emit(json!({"type": "model_call", "turn": turn}));
        }
        Event::Usage { .. } | Event::TranscriptSaved { .. } => {}
        Event::Auth { .. } => {}
        Event::Steered { texts, ids } => delivered(session, &texts, &ids),
        Event::TransportFallback { detail } => transport_fallback(session, &detail),
        Event::Compaction { turn, event } => {
            if let Some((kind, mut fields)) = event.fields() {
                fields["kind"] = json!(kind);
                fields["turn"] = json!(turn);
                journal(&session.dir, fields);
                if let Some(note) = event.note() {
                    session.emit(
                        json!({"type": "compaction", "note": note, "state": session.state()}),
                    );
                } else {
                    session.emit(json!({"type": "compaction_start"}));
                }
            }
        }
        retry @ Event::Retry { .. } => {
            let mut fields = retry.retry_fields().expect("retry fields");
            fields["type"] = json!("retry");
            session.emit(fields);
        }
        Event::Reply { turn, text } => {
            journal(
                &session.dir,
                json!({"ts": now(), "turn": turn, "kind": "assistant", "text": text}),
            );
            session.emit(json!({"type": "assistant", "text": text}));
        }
        Event::ToolCall {
            turn,
            call: _,
            name,
            arguments,
        } => {
            let name = name.unwrap_or_else(|| "None".to_owned());
            journal(
                &session.dir,
                json!({
                    "ts": now(),
                    "turn": turn,
                    "kind": "tool_call",
                    "tool": name,
                    "args": arguments.to_string(),
                }),
            );
            session.emit(json!({"type": "tool_start", "name": name, "args": arguments}));
        }
        Event::ToolResult {
            turn,
            call: _,
            name,
            output,
        } => {
            let name = name.unwrap_or_else(|| "None".to_owned());
            let (entry, ok, status) = match &output {
                responses_turn::ToolOutput::Bash(run) => (
                    json!({"kind": "tool_result", "turn": turn, "tool": name, "output": run.output_path,
                        "exit_code": run.exit_code, "killed": run.killed, "duration_s": run.duration_s, "chars": run.chars}),
                    run.exit_code == 0 && !run.killed,
                    bash_status(Some(i64::from(run.exit_code)), run.killed, run.duration_s),
                ),
                responses_turn::ToolOutput::Text(text) => (
                    json!({"kind": "tool_result", "turn": turn, "tool": name, "native": true, "output": text}),
                    name != "bash",
                    String::new(),
                ),
            };
            journal(&session.dir, entry);
            session.emit(json!({"type": "tool_end", "name": name, "output": clip(output.text()), "ok": ok, "status": status}));
        }
        Event::Refusal { category } => {
            journal(
                &session.dir,
                json!({"ts": now(), "kind": "refusal", "details": {"category": category}}),
            );
        }
    }
}

/// The state a browser is shown now, including whether the running turn can take a text steer.
fn live_state(session: &Session) -> Value {
    let (busy, stopping, since, queue, steer) = {
        let inner = session.lock();
        (
            inner.busy,
            inner.stopping,
            inner.since,
            inner.queue.clone(),
            inner.steer.is_some() && !inner.queue.iter().any(|entry| !entry.images.is_empty()),
        )
    };
    session.state_of(busy, stopping, since, &queue, false, steer)
}

/// A running response accepted steered texts: take each in-flight entry out of the queue and show it where
/// the model saw it. An untagged settle (a caller that did not come through the live queue) touches no entry.
fn delivered(session: &Session, texts: &[String], ids: &[Option<String>]) {
    let mut removed = Vec::new();
    {
        let mut inner = session.lock();
        for (index, text) in texts.iter().enumerate() {
            let id = ids.get(index).cloned().flatten();
            let found = match &id {
                Some(id) => inner
                    .queue
                    .iter()
                    .position(|entry| entry.steering && entry.id == *id),
                None => inner
                    .queue
                    .iter()
                    .position(|entry| entry.steering && entry.text == *text),
            };
            if let Some(found) = found {
                let entry = inner.queue.remove(found);
                removed.push((entry.id, entry.text));
            }
        }
    }
    if removed.is_empty() {
        return;
    }
    let state = live_state(session);
    let asked = asked_questions(&session.dir);
    for (id, text) in &removed {
        journal(
            &session.dir,
            json!({"ts": now(), "kind": "user", "text": text, "queued": true, "steered": true}),
        );
        session.emit(json!({
            "type": "user",
            "text": text,
            "queued": true,
            "steered": true,
            "queue_id": id,
            "images": 0,
            "pictures": [],
            "n": asked,
        }));
    }
    session.emit(json!({"type": "queue_changed", "state": state}));
}

/// The WebSocket attempt fell back to HTTP: nothing can be steered now, so every in-flight entry waits for
/// its own turn and the page is told why.
fn transport_fallback(session: &Session, detail: &str) {
    let (busy, stopping, since, queue) = {
        let mut inner = session.lock();
        inner.steer = None;
        for entry in &mut inner.queue {
            entry.steering = false;
        }
        (inner.busy, inner.stopping, inner.since, inner.queue.clone())
    };
    session.emit(json!({
        "type": "transport_fallback",
        "message": "Falling back from WebSockets to HTTPS transport.",
        "detail": detail,
    }));
    if busy {
        let state = session.state_of(busy, stopping, since, &queue, false, false);
        session.emit(json!({"type": "queue_changed", "state": state}));
    }
}

pub(crate) fn journal(dir: &Path, mut event: Value) {
    let log = dir.join("log");
    if DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&log)
        .is_err()
    {
        return;
    }
    let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(log.join("journal.jsonl"))
    else {
        return;
    };
    if let Some(object) = event.as_object_mut() {
        object.entry("ts").or_insert_with(|| json!(now()));
    }
    if let Ok(line) = serde_json::to_string(&event) {
        let _ = writeln!(file, "{line}");
    }
}

fn asked_questions(dir: &Path) -> u64 {
    history::timeline(dir)
        .iter()
        .filter(|entry| matches!(entry, Entry::User { queued: false, .. }))
        .count() as u64
}

fn model_calls(dir: &Path) -> u64 {
    history::journal(dir)
        .filter(|event| event.get("kind").and_then(Value::as_str) == Some("model_call"))
        .count() as u64
}

/// The session's history in the events the page replays (`control.history`).
/// The stored pictures of each journal user event, keyed by when it was sent. A rewind keeps
/// its images in the folder, so the message's timestamp, not the shown count, names them.
fn user_pictures(dir: &Path) -> HashMap<u64, Vec<String>> {
    let mut stored = stored_image_names(dir).into_iter();
    let mut pictures = HashMap::new();
    for event in history::journal(dir) {
        if event.get("kind").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let count = event.get("images").and_then(Value::as_u64).unwrap_or(0) as usize;
        if count == 0 {
            continue;
        }
        let names: Vec<String> = (0..count).filter_map(|_| stored.next()).collect();
        if let Some(ts) = event.get("ts").and_then(Value::as_f64) {
            pictures.insert(ts.to_bits(), names);
        }
    }
    pictures
}

fn history_events(dir: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    let mut asked = 0_u64;
    let pictures = user_pictures(dir);
    for entry in history::timeline(dir) {
        match entry {
            Entry::User {
                text,
                queued,
                images,
                ts,
            } => {
                let mut event = json!({
                    "type": "user",
                    "text": text,
                    "queued": queued,
                    "images": images,
                    "at": ts,
                    "pictures": ts
                        .map(f64::to_bits)
                        .and_then(|ts| pictures.get(&ts).cloned())
                        .unwrap_or_default(),
                });
                if !queued {
                    event["n"] = json!(asked);
                    asked += 1;
                }
                out.push(event);
            }
            Entry::Shared { text } => out.push(json!({"type": "shared", "text": clip(&text)})),
            Entry::Assistant { text, ts, .. } => {
                out.push(json!({"type": "assistant", "text": text, "at": ts}))
            }
            Entry::Reasoning { text, ts } => {
                out.push(json!({"type": "thought", "text": text, "at": ts}))
            }
            Entry::Finish { summary, ts, .. } => {
                out.push(json!({"type": "finish", "summary": summary, "at": ts}))
            }
            Entry::TurnEnd {
                status,
                summary,
                ts,
            } => out.push(json!({
                "type": "turn_end",
                "status": status,
                "summary": summary,
                "at": ts,
            })),
            Entry::Refusal { .. } => out.push(json!({
                "type": "turn_end",
                "status": "stopped_refusal",
                "summary": "",
            })),
            Entry::Interrupt { ts } => {
                let after_assistant = out
                    .last()
                    .and_then(|last| last.get("type"))
                    .and_then(Value::as_str)
                    == Some("assistant");
                if after_assistant && let Some(last) = out.last_mut() {
                    last["cut"] = json!(true);
                }
                out.push(json!({"type": "interrupt", "at": ts}));
            }
            Entry::Changes { files, commit, to } => {
                out.push(json!({"type": "changes", "files": files, "commit": commit, "to": to}))
            }
            Entry::Tool(tool) => out.push(tool_event(&tool)),
            Entry::Compaction {
                failed,
                tokens_before,
                estimated_tokens_after,
                error,
                ..
            } => {
                let note = if failed {
                    format!(
                        "Context compaction skipped: {}",
                        text_of(error.as_ref(), "summary failed")
                    )
                } else {
                    let before = tokens_before.unwrap_or(0);
                    let after = estimated_tokens_after.unwrap_or(0);
                    format!(
                        "Context compacted: {before} → ~{after} tokens; original transcript archived"
                    )
                };
                out.push(json!({"type": "compaction", "note": note}));
            }
            Entry::Edit(_) | Entry::Step { .. } => {}
        }
    }
    out
}

fn tool_event(tool: &history::Tool) -> Value {
    let args = match tool.args.get("_truncated").and_then(Value::as_str) {
        Some(text) => json!({"command": text}),
        None => serde_json::from_str(&tool.args.to_json_string()).unwrap_or_else(|_| json!({})),
    };
    let result = tool.result.as_ref();
    let mut event = json!({
        "type": "tool",
        "name": tool.tool,
        "args": args,
        "done": result.is_some(),
        "ok": true,
        "status": "",
        "at": result.and_then(|result| result.get("ts")).cloned().unwrap_or(Value::Null),
    });
    let Some(result) = result else {
        event["ok"] = json!(false);
        event["status"] = json!(if tool.stopped == Some(true) {
            "stopped"
        } else {
            "no result"
        });
        return event;
    };
    if truthy(result.get("native")) {
        event["output"] = json!(clip(&output_text(result)));
        if tool.tool == "bash" {
            event["ok"] = json!(false);
        }
    } else if tool.tool == "bash" {
        let killed = truthy(result.get("killed"));
        let code = result.get("exit_code").and_then(Value::as_i64);
        let ok = code == Some(0) && !killed;
        let status = bash_status(code, killed, number_of(result.get("duration_s")));
        event["ok"] = json!(ok);
        event["status"] = json!(status);
        event["output"] = json!(clip(&output_text(result)));
    }
    event
}

fn bash_status(code: Option<i64>, killed: bool, duration: f64) -> String {
    match (killed, code) {
        (true, _) => format!("killed after {duration:.1}s"),
        (false, Some(0)) => format!("{duration:.1}s"),
        (false, Some(code)) => format!("exit {code} · {duration:.1}s"),
        (false, None) => format!("exit None · {duration:.1}s"),
    }
}

/// Older native journal results kept inline text instead of the full capture's path.
fn output_text(result: &Map<String, Value>) -> String {
    let Some(raw) = result.get("output").and_then(Value::as_str) else {
        return String::new();
    };
    if truthy(result.get("native")) {
        return raw.to_owned();
    }
    let Ok(bytes) = fs::read(raw) else {
        return raw.to_owned();
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    text.split_once('\n')
        .map_or_else(|| text.clone(), |(_, rest)| rest.to_owned())
}

fn location(live: &Live, data: &Map<String, Value>) -> Result<Option<PathBuf>, Response> {
    if truthy(data.get("no_project")) || data.get("project").is_some_and(Value::is_null) {
        return Ok(None);
    }
    folder(live, data.get("cwd").and_then(Value::as_str)).map(Some)
}

/// A folder the person chose: the server's own when no path is given, as `Hub.folder` reads it.
fn folder(live: &Live, raw: Option<&str>) -> Result<PathBuf, Response> {
    let path = match raw.filter(|raw| !raw.is_empty()) {
        Some(raw) => expand_user(raw),
        None => live.cwd.clone(),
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

async fn discover(cwd: &Path) -> Project {
    match Project::discover(cwd).await {
        Ok(project) => project,
        Err(_) => Project {
            cwd: std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf()),
            git_root: None,
        },
    }
}

/// The key the configured provider signs with: a saved or environment API key, when it needs one.
fn resolve_key(home: &Path, config: &Map<String, Value>) -> Result<Option<String>, String> {
    let provider = config
        .get("provider")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(config::RESPONSES);
    if provider == config::COPILOT {
        if !copilot::available() {
            return Err(copilot::INSTALL.to_owned());
        }
        if !copilot::ready() {
            return Err(
                "Not signed in with GitHub Copilot. Run `freehand login copilot`.".to_owned(),
            );
        }
        return Ok(None);
    }
    let mode = config
        .get("auth")
        .and_then(Value::as_str)
        .filter(|mode| !mode.is_empty())
        .unwrap_or("auto");
    let catalog = config::PROVIDERS
        .iter()
        .find(|catalog| catalog.name == provider);
    if mode == "none" {
        return Ok(None);
    }
    let env_name = config
        .get("api_key_env")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .or_else(|| catalog.map(|catalog| catalog.api_key_env))
        .unwrap_or("");
    if !env_name.is_empty() {
        if let Ok(key) = env::var(env_name)
            && !key.is_empty()
        {
            return Ok(Some(key));
        }
        if let Ok(key) = auth::Store::new(home).api_keys()
            && let Some(key) = key.get(env_name)
            && !key.is_empty()
        {
            return Ok(Some(key.clone()));
        }
    }
    if provider == config::CHAT {
        return Ok(None);
    }
    let own_base = catalog.map(|catalog| catalog.api_base).unwrap_or_default();
    let base = config
        .get("api_base")
        .and_then(Value::as_str)
        .filter(|base| !base.is_empty())
        .unwrap_or(own_base);
    if base.trim_end_matches('/') != own_base.trim_end_matches('/') {
        return Ok(None);
    }
    if provider == config::ANTHROPIC {
        return Err(format!(
            "No Anthropic API key. Save one with `freehand login anthropic`, or set {env_name}.\n\
             (Claude subscriptions cannot be used; Claude models need an API key.)"
        ));
    }
    let store = auth::Store::new(home);
    if runtime_auth::plan_signs(config, &store)
        && (mode != "chatgpt" || store.has_login().unwrap_or(false))
    {
        return Ok(None);
    }
    if mode == "chatgpt" {
        return Err("Not signed in with ChatGPT. Run `freehand login`.".to_owned());
    }
    Err(format!(
        "No OpenAI API key. Save one with `freehand login openai`, or set {env_name}."
    ))
}

struct Attachment {
    name: String,
    bytes: Vec<u8>,
    mime: &'static str,
}

fn attachments(data: &Map<String, Value>) -> Result<Vec<Attachment>, Response> {
    let mut found = Vec::new();
    let images = data
        .get("images")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for image in images.iter().take(IMAGES_MAX) {
        let raw = image.get("data").and_then(Value::as_str).unwrap_or("");
        let bytes = BASE64.decode(raw).map_err(|_| {
            error(
                StatusCode::BAD_REQUEST,
                "An image could not be read.",
                "error",
            )
        })?;
        if bytes.len() > IMAGE_MAX {
            return Err(error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "An image is larger than 4 MB.",
                "error",
            ));
        }
        let Some(mime) = picture_mime(&bytes) else {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "An image could not be read.",
                "error",
            ));
        };
        let name = image
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or("image")
            .to_owned();
        found.push(Attachment { name, bytes, mime });
    }
    Ok(found)
}

/// Images kept with the session, by name, sent again by a retry or an edited message.
fn stored_attachments(dir: &Path, data: &Map<String, Value>) -> Result<Vec<Attachment>, Response> {
    let mut found = Vec::new();
    let names = data
        .get("pictures")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for name in names.iter().take(IMAGES_MAX) {
        let name = name.as_str().unwrap_or_default();
        match read_picture(dir, IMAGES, name) {
            Ok((bytes, mime)) => found.push(Attachment {
                name: name.to_owned(),
                bytes,
                mime,
            }),
            Err(ImageError::NotFound) => {
                return Err(error(
                    StatusCode::NOT_FOUND,
                    "An image of that message is no longer there.",
                    "error",
                ));
            }
            Err(ImageError::TooLarge) => {
                return Err(error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "This image is too large.",
                    "error",
                ));
            }
        }
    }
    Ok(found)
}

fn input_from(text: &str, attachments: &[Attachment]) -> session_start::Input {
    session_start::Input {
        parts: std::iter::once(json!({"type": "input_text", "text": text}))
            .chain(attachments.iter().map(|attachment| {
                json!({
                    "type": "input_image",
                    "image_url": format!(
                        "data:{};base64,{}",
                        attachment.mime,
                        BASE64.encode(&attachment.bytes)
                    ),
                })
            }))
            .collect(),
    }
}

fn store_queued_images(dir: &Path, attachments: &[Attachment]) -> io::Result<Vec<QueuedImage>> {
    let folder = dir.join(QUEUED_IMAGES);
    let mut images = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        let picture = store_image(&folder, &attachment.bytes)?;
        images.push(QueuedImage {
            name: attachment.name.clone(),
            picture,
        });
    }
    Ok(images)
}

fn store_images(folder: &Path, attachments: &[Attachment]) -> io::Result<Vec<String>> {
    let mut pictures = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        pictures.push(store_image(folder, &attachment.bytes)?);
    }
    Ok(pictures)
}

/// Store one image under the next numbered name, as `export.store_image` does.
fn store_image(folder: &Path, bytes: &[u8]) -> io::Result<String> {
    let mime = picture_mime(bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unsupported image type"))?;
    let extension = match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        _ => "webp",
    };
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let mut number = fs::read_dir(folder)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            entry
                .path()
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<u64>().ok())
        })
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    loop {
        if number > 9999 {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "no numbered image name is left",
            ));
        }
        let name = format!("{number:04}.{extension}");
        let path = folder.join(&name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(name);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
            Err(error) => return Err(error),
        }
    }
}

/// The MIME of an image the browser may send and read back.
fn picture_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn is_picture_name(name: &str) -> bool {
    let Some((stem, extension)) = name.split_once('.') else {
        return false;
    };
    stem.len() == 4
        && stem.bytes().all(|byte| byte.is_ascii_digit())
        && matches!(extension, "png" | "jpg" | "gif" | "webp")
}

fn picture_mime_for(name: &str) -> Option<&'static str> {
    let extension = name.rsplit_once('.')?.1;
    match extension {
        "png" => Some("image/png"),
        "jpg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

enum ImageError {
    NotFound,
    TooLarge,
}

/// Read a stored image by its allowed name, inside the session's own folder.
fn read_picture(
    dir: &Path,
    folder: &str,
    name: &str,
) -> Result<(Vec<u8>, &'static str), ImageError> {
    if !is_picture_name(name) {
        return Err(ImageError::NotFound);
    }
    let base = dir.join(folder);
    let path = base.join(name);
    let canonical = fs::canonicalize(&path).map_err(|_| ImageError::NotFound)?;
    let base = fs::canonicalize(&base).map_err(|_| ImageError::NotFound)?;
    if !canonical.starts_with(&base) {
        return Err(ImageError::NotFound);
    }
    let metadata = fs::metadata(&canonical).map_err(|_| ImageError::NotFound)?;
    if !metadata.is_file() {
        return Err(ImageError::NotFound);
    }
    if metadata.len() > IMAGE_MAX as u64 {
        return Err(ImageError::TooLarge);
    }
    let bytes = fs::read(&canonical).map_err(|_| ImageError::NotFound)?;
    let mime = picture_mime_for(name).ok_or(ImageError::NotFound)?;
    Ok((bytes, mime))
}

/// The saved images in send order, as `export.stored_images` reads them.
fn stored_image_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir.join(IMAGES))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
                .filter(|name| is_picture_name(name))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn queued_messages(queue: &[Queued]) -> Vec<Value> {
    queue
        .iter()
        .map(|entry| {
            json!({
                "id": entry.id,
                "text": entry.text,
                "mode": entry.mode,
                "images": entry.images.iter().map(|image| {
                    json!({"name": image.name, "picture": image.picture})
                }).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// The live steering channel a browser turn can offer: Responses only, with the same rule as the runtime.
fn new_steering(config: &Map<String, Value>) -> Option<Steering> {
    let provider = config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES);
    (provider == config::RESPONSES && responses_ws::steerable(config, true, false))
        .then(Steering::new)
}

fn new_queue_id() -> String {
    let mut bytes = [0_u8; 16];
    if let Ok(mut file) = fs::File::open("/dev/urandom")
        && file.read_exact(&mut bytes).is_ok()
    {
        return bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:016x}{count:016x}")
}

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "No such session.", "error")
}

fn busy() -> Response {
    json_response(
        StatusCode::CONFLICT,
        &json!({
            "error": "This conversation is already working. Wait for it to finish before sending another message.",
            "code": "busy",
        }),
    )
}

fn elsewhere() -> Response {
    json_response(
        StatusCode::CONFLICT,
        &json!({
            "error": "The model is working on this session in another Freehand window or terminal. \
        Your message stays in the input: send it once that turn is done.",
            "code": "refused",
            "detail": "",
        }),
    )
}

/// A restore waits only for this conversation's own turn; a folder shared with a running turn is
/// checked separately by the caller.
fn waiting() -> Response {
    refused("This waits until the model is done.")
}

fn rewind_error(error: rewind::Error) -> Response {
    match error {
        rewind::Error::Refused(message) => refused(&message),
        rewind::Error::Failed(detail) => unexpected(&detail),
    }
}

/// Take the session's process lock for a restore, so another Freehand process cannot append a
/// turn or restore the same transcript meanwhile. The caller drops it before answering.
fn hold_session(session: &Session) -> Result<session_lock::SessionLock, Response> {
    match session_lock::acquire(&session.dir.join(".state")) {
        Ok(held) => Ok(held),
        Err(session_lock::Error::Busy) => Err(refused(
            "The model is working on this session in another Freehand window or terminal. Try again \
             once that turn is done.",
        )),
        Err(session_lock::Error::Io { source, .. }) => Err(unexpected(&source.to_string())),
    }
}

fn is_checkpoint(text: &str) -> bool {
    (7..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn integer(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|number| number as i64))
            .unwrap_or(-1),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(-1),
        _ => -1,
    }
}

fn resolved(path: &Path) -> PathBuf {
    fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn refused(message: &str) -> Response {
    json_response(
        StatusCode::CONFLICT,
        &json!({"error": message, "code": "refused", "detail": ""}),
    )
}

fn unexpected(detail: &str) -> Response {
    json_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({"error": SERVER_ERROR, "detail": detail.chars().take(2000).collect::<String>(), "code": "error"}),
    )
}

fn clip(text: &str) -> String {
    let length = text.chars().count();
    if length <= OUTPUT_MAX {
        return text.to_owned();
    }
    let half = OUTPUT_MAX / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(length - half).collect();
    format!("{head}\n… {} characters …\n{tail}", length - OUTPUT_MAX)
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

fn number_of(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        _ => 0.0,
    }
}

fn text_of(value: Option<&Value>, missing: &str) -> String {
    match value {
        None => missing.to_owned(),
        Some(Value::Null) => "None".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => if *flag { "True" } else { "False" }.to_owned(),
        Some(Value::Number(number)) => number.to_string(),
        Some(other) => other.to_string(),
    }
}

#[cfg(test)]
mod activity_tests {
    use super::*;

    #[test]
    fn activity_doing_keeps_a_private_step_label_and_command_line() {
        let mut inner = Inner::default();
        update_doing(
            &mut inner,
            &json!({"type": "tool_start", "name": "bash", "args": {
                "description": "  run   the  tests  ",
                "command": "printf 'secret'\nsecond line"
            }}),
        );
        let doing = inner.doing.clone().expect("a doing line");
        assert_eq!(doing["kind"], "command");
        assert_eq!(doing["text"], "run the tests");
        assert_eq!(doing["label"], "run the tests");
        assert!(!doing.to_string().contains("second line"));
        assert_eq!(inner.bash_calls, 1);

        update_doing(&mut inner, &json!({"type": "text"}));
        assert_eq!(inner.doing.as_ref().unwrap()["kind"], "writing");
        assert_eq!(inner.doing.as_ref().unwrap()["label"], "run the tests");
        update_doing(&mut inner, &json!({"type": "reasoning"}));
        assert_eq!(inner.doing.as_ref().unwrap()["kind"], "thinking");
        update_doing(&mut inner, &json!({"type": "model_call"}));
        assert_eq!(inner.doing.as_ref().unwrap()["kind"], "thinking");
        assert_eq!(inner.doing.as_ref().unwrap()["label"], "run the tests");

        update_doing(
            &mut inner,
            &json!({"type": "tool_start", "name": "read_file", "args": {"path": "/private"}}),
        );
        let doing = inner.doing.clone().unwrap();
        assert_eq!(doing["kind"], "tool");
        assert_eq!(doing["text"], "read_file");
        assert!(doing.get("path").is_none());
        assert_eq!(inner.bash_calls, 1);

        update_doing(&mut inner, &json!({"type": "retry"}));
        assert_eq!(inner.doing.as_ref().unwrap()["kind"], "retrying");
        update_doing(&mut inner, &json!({"type": "compaction_start"}));
        assert_eq!(inner.doing.as_ref().unwrap()["kind"], "compacting");
        update_doing(&mut inner, &json!({"type": "turn_end"}));
        assert!(inner.doing.is_none());
    }

    #[test]
    fn activity_tool_lines_stay_under_the_old_caps() {
        let mut inner = Inner::default();
        let description = "d".repeat(200);
        let command = format!("{}\nrest", "c".repeat(300));
        update_doing(
            &mut inner,
            &json!({"type": "tool_start", "name": "bash", "args": {
                "description": description, "command": command
            }}),
        );
        let doing = inner.doing.clone().unwrap();
        assert_eq!(doing["label"].as_str().unwrap().chars().count(), 120);
        assert_eq!(doing["text"].as_str().unwrap().chars().count(), 120);
        assert!(!doing.to_string().contains("rest"));

        let mut inner = Inner::default();
        update_doing(
            &mut inner,
            &json!({"type": "tool_start", "name": "bash", "args": {
                "command": format!("{}\nrest", "c".repeat(300))
            }}),
        );
        let doing = inner.doing.unwrap();
        assert_eq!(doing["text"].as_str().unwrap().chars().count(), 160);
        assert!(!doing.to_string().contains("rest"));
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

    fn picture(tag: &[u8]) -> Vec<u8> {
        [PNG, tag].concat()
    }

    #[test]
    fn a_removed_attachment_never_lets_a_new_one_replace_the_others() {
        let root = tempfile::tempdir().unwrap();
        let first = store_image(root.path(), &picture(b"first")).unwrap();
        let second = store_image(root.path(), &picture(b"second")).unwrap();
        let third = store_image(root.path(), &picture(b"third")).unwrap();
        fs::remove_file(root.path().join(&second)).unwrap();
        let newest = store_image(root.path(), &picture(b"newest")).unwrap();

        assert_eq!(first, "0001.png");
        assert_eq!(third, "0003.png");
        assert_eq!(newest, "0004.png");
        assert_eq!(
            fs::read(root.path().join(&first)).unwrap(),
            picture(b"first")
        );
        assert_eq!(
            fs::read(root.path().join(&third)).unwrap(),
            picture(b"third")
        );
    }

    #[test]
    fn numbering_continues_from_the_highest_saved_image() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("0007.jpg"), b"saved jpeg").unwrap();
        fs::write(folder.path().join("notes.txt"), b"ignore me").unwrap();
        let image = store_image(folder.path(), PNG).unwrap();
        assert_eq!(image, "0008.png");
        assert_eq!(
            fs::read(folder.path().join("0007.jpg")).unwrap(),
            b"saved jpeg"
        );
    }
}
