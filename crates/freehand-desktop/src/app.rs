//! The Tauri shell: startup recovery, the single window, the supervisor that keeps the background
//! server alive, and the smoke report used to prove a build on a native runner.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tauri::ipc::CapabilityBuilder;
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};
use tauri_plugin_notification::NotificationExt;
use url::Url;

use crate::state::{Bounds, State as SavedState};
use crate::updates::Updates;
use crate::{bridge, cli, menu, origin, service, update_host};

pub struct Paths {
    pub recovery: PathBuf,
    pub home: PathBuf,
    pub freehand_home: PathBuf,
}

#[derive(Clone)]
pub struct Current {
    pub address: service::Address,
    pub stale: bool,
}

pub struct AppState {
    pub paths: Paths,
    saved: Mutex<SavedState>,
    current: Mutex<Option<Current>>,
    restart: RestartGate,
    pub unseen: AtomicUsize,
    zoom: Mutex<f64>,
    bin: Mutex<Option<PathBuf>>,
    pub smoke: bool,
    pub smoke_dir: Option<PathBuf>,
    pub updates: Arc<Updates>,
    smoke_done: Arc<AtomicBool>,
    // Paths authorized by the last native drop; drop_file reads only these.
    dropped: Mutex<Vec<PathBuf>>,
    // saveUIState, ackUIState and a restart's replay share one file; serialize them.
    recovery_lock: Arc<Mutex<()>>,
}

impl AppState {
    pub fn trusted(&self, label: &str, page: Result<Url, String>) -> bool {
        let allowed = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(|current| current.address.origin.clone());
        crate::trust::trusted(label, page, allowed.as_ref())
    }

    pub fn current(&self) -> Option<Current> {
        self.current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn set_current(&self, address: service::Address, stale: bool) {
        *self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Current { address, stale });
    }

    pub fn origin(&self) -> Option<origin::Origin> {
        self.current().map(|current| current.address.origin)
    }

    pub fn authorize_drops(&self, paths: Vec<PathBuf>) {
        *self
            .dropped
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = paths;
    }

    pub fn dropped(&self, path: &Path) -> bool {
        self.dropped
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .any(|authorized| authorized == path)
    }

    pub fn selected_folder(&self) -> Option<PathBuf> {
        self.lock_saved().selected_folder()
    }

    pub fn last_folder(&self) -> PathBuf {
        self.lock_saved().last_folder(&self.paths.home)
    }

    pub fn remember_folder(&self, folder: Option<&Path>) -> std::io::Result<()> {
        self.lock_saved().remember_folder(folder)
    }

    pub fn session(&self) -> String {
        self.lock_saved().session()
    }

    pub fn remember_session(&self, hash: &str) -> std::io::Result<()> {
        self.lock_saved().remember_session(hash)
    }

    pub fn remember_shortcuts(&self, keys: &Map<String, Value>) -> Result<(), String> {
        self.lock_saved()
            .remember_shortcuts(keys)
            .map_err(|error| error.to_string())
    }

    pub fn remember_bounds(&self, bounds: &Bounds) -> std::io::Result<()> {
        self.lock_saved().remember_bounds(bounds)
    }

    pub fn bounds(&self) -> Option<Bounds> {
        self.lock_saved().bounds()
    }

    pub fn bin(&self) -> Option<PathBuf> {
        self.bin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn set_bin(&self, bin: PathBuf) {
        *self
            .bin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(bin);
    }

    fn lock_saved(&self) -> std::sync::MutexGuard<'_, SavedState> {
        self.saved
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn recovery_lock(&self) -> Arc<Mutex<()>> {
        Arc::clone(&self.recovery_lock)
    }

    pub fn lock_recovery(&self) -> std::sync::MutexGuard<'_, ()> {
        self.recovery_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn zoom(&self) -> f64 {
        *self
            .zoom
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn set_zoom(&self, value: f64) {
        *self
            .zoom
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
    }
}

struct RestartState {
    running: bool,
    generation: u64,
    result: Option<Result<(), String>>,
    waiting: usize,
}

pub struct RestartGate {
    state: Mutex<RestartState>,
    finished: Condvar,
}

impl RestartGate {
    fn new() -> Self {
        Self {
            state: Mutex::new(RestartState {
                running: false,
                generation: 0,
                result: None,
                waiting: 0,
            }),
            finished: Condvar::new(),
        }
    }

    pub fn busy(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .running
    }

    #[cfg(test)]
    fn waiting(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .waiting
    }

    /// Concurrent callers join the restart already in flight instead of interrupting a running turn.
    fn run(&self, work: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.running {
            let generation = state.generation;
            state.waiting += 1;
            while state.running && state.generation == generation {
                state = self
                    .finished
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            state.waiting -= 1;
            return state.result.clone().unwrap_or(Ok(()));
        }
        state.running = true;
        state.generation += 1;
        drop(state);
        let result = work();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.running = false;
        state.result = Some(result.clone());
        self.finished.notify_all();
        result
    }
}

pub fn run() -> tauri::Result<()> {
    let smoke = env::var("FREEHAND_DESKTOP_SMOKE").as_deref() == Ok("1");
    let smoke_dir = smoke.then(|| {
        let dir = env::temp_dir().join(format!("freehand-desktop-smoke-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    });

    let mut builder = tauri::Builder::default();
    if !smoke {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }));
    }
    builder = builder.plugin(tauri_plugin_dialog::init());
    builder = builder.plugin(tauri_plugin_notification::init());
    builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    let setup_dir = smoke_dir.clone();
    let app = builder
        .invoke_handler(tauri::generate_handler![
            crate::commands::pick_folder,
            crate::commands::last_folder,
            crate::commands::remember_folder,
            crate::commands::focus,
            crate::commands::attention,
            crate::commands::save_as,
            crate::commands::restart_service,
            crate::commands::save_ui_state,
            crate::commands::ack_ui_state,
            crate::commands::set_shortcuts,
            crate::commands::remember_session,
            crate::commands::check_updates,
            crate::commands::notify,
            crate::commands::drop_file,
            crate::commands::open_preview,
        ])
        .on_menu_event(menu::on_event)
        .on_window_event(window_event)
        .setup(move |app| {
            setup(app, smoke, setup_dir.clone())?;
            Ok(())
        })
        .build(tauri::generate_context!())?;
    app.run(|handle, event| {
        if let tauri::RunEvent::ExitRequested { .. } = event
            && let Some(window) = handle.get_webview_window("main")
        {
            save_webview_bounds(handle, &window);
        }
    });
    if let Some(dir) = smoke_dir {
        let _ = fs::remove_dir_all(dir);
    }
    Ok(())
}

fn setup(
    app: &mut tauri::App,
    smoke: bool,
    smoke_dir: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let data = match &smoke_dir {
        Some(dir) => {
            fs::create_dir_all(dir)?;
            dir.clone()
        }
        None => app.path().app_data_dir()?,
    };
    fs::create_dir_all(&data)?;
    let home = cli::home();
    let freehand_home = env::var_os("FREEHAND_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".freehand"));
    let saved = SavedState::load(data.join("state.json"));
    let keys = saved.shortcuts();
    let paths = Paths {
        recovery: data.join("draft-recovery.json"),
        home,
        freehand_home,
    };
    let updates = Arc::new(Updates::new(update_host::config(app.handle())));
    app.manage(AppState {
        paths,
        saved: Mutex::new(saved),
        current: Mutex::new(None),
        restart: RestartGate::new(),
        unseen: AtomicUsize::new(0),
        zoom: Mutex::new(1.0),
        bin: Mutex::new(None),
        smoke,
        smoke_dir,
        updates,
        smoke_done: Arc::new(AtomicBool::new(false)),
        dropped: Mutex::new(Vec::new()),
        recovery_lock: Arc::new(Mutex::new(())),
    });
    menu::install(app.handle(), &keys)?;
    register_notification_actions(app.handle());
    let handle = app.handle().clone();
    thread::spawn(move || launch(handle, smoke));
    Ok(())
}

fn register_notification_actions(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.notification().on_action(move |action| {
        if action.action_id() != "tap" && action.action_id() != "default" {
            return;
        }
        if let Some(window) = handle.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
        let session = action
            .notification()
            .and_then(|notification| notification.extra().get("session"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !session.is_empty() {
            tell(&handle, "session", Some(json!(session)));
        }
    });
}

/// The page is served from a loopback port chosen at runtime, so its remote capability is added
/// for exactly that origin instead of a static `127.0.0.1:*` pattern that would also grant local
/// development previews their own IPC channel.
fn grant_main_origin(app: &AppHandle, port: u16) -> tauri::Result<()> {
    let mut capability = CapabilityBuilder::new(format!("main-remote-{port}"))
        .remote(format!("http://127.0.0.1:{port}/*"))
        .local(false)
        .window("main");
    for permission in [
        "core:window:allow-start-dragging",
        "core:window:allow-internal-toggle-maximize",
        "allow-pick-folder",
        "allow-last-folder",
        "allow-remember-folder",
        "allow-focus",
        "allow-attention",
        "allow-save-as",
        "allow-restart-service",
        "allow-save-ui-state",
        "allow-ack-ui-state",
        "allow-set-shortcuts",
        "allow-remember-session",
        "allow-check-updates",
        "allow-notify",
        "allow-drop-file",
        "allow-open-preview",
        "core:event:allow-listen",
    ] {
        capability = capability.permission(permission);
    }
    app.add_capability(capability)
}

fn resolution(app: &AppHandle, state: &AppState) -> cli::Resolution {
    cli::Resolution {
        env_bin: env::var_os("FREEHAND_BIN")
            .filter(|bin| !bin.is_empty())
            .map(PathBuf::from),
        dev: tauri::is_dev(),
        dev_root: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_default(),
        resources: app.path().resource_dir().ok(),
        state_cli: state.lock_saved().cli(),
    }
}

fn launch(app: AppHandle, smoke: bool) {
    loop {
        let state = app.state::<AppState>();
        let bin = resolution(&app, &state).resolve();
        let error = match bin {
            Some(bin) => {
                let cwd = state.last_folder();
                match service::start_server(&bin, &cwd, Duration::from_secs(45)) {
                    Ok(started) => {
                        state.set_bin(bin);
                        state.set_current(started.address.clone(), started.stale);
                        let recovery = state.paths.recovery.clone();
                        let replay = {
                            let _guard = state.lock_recovery();
                            service::replay_recovery(&started.address, &recovery)
                        };
                        let ready = replay.and_then(|()| {
                            grant_main_origin(
                                &app,
                                started.address.url.port().unwrap_or_default(),
                            )
                            .map_err(|error| error.to_string())
                        });
                        match ready {
                            Ok(()) => {
                                let url = started.address.page(&state.session());
                                let handle = app.clone();
                                let data = state.smoke_dir.clone();
                                if app
                                    .run_on_main_thread(move || {
                                        if let Err(error) = build_window(&handle, url, data) {
                                            fatal(
                                                &handle,
                                                &format!("The window could not be opened: {error}"),
                                            );
                                        }
                                    })
                                    .is_err()
                                {
                                    eprintln!(
                                        "The main thread stopped before the window could be created."
                                    );
                                    return;
                                }
                                if !smoke {
                                    keep_server(app.clone());
                                    if !tauri::is_dev() {
                                        schedule_update_check(app.clone());
                                    }
                                }
                                return;
                            }
                            Err(error) => error,
                        }
                    }
                    Err(error) => error,
                }
            }
            None => {
                "The bundled CLI is missing. Reinstall Freehand, or choose an existing CLI for development."
                    .to_owned()
            }
        };
        if smoke {
            smoke_fail(&app, &error);
            return;
        }
        match recovery_dialog(&app, &error) {
            Recovery::Retry => continue,
            Recovery::Choose => {
                if let Some(chosen) = choose_cli(&app) {
                    let state = app.state::<AppState>();
                    let mut saved = state.lock_saved();
                    let _ = saved.remember("cli", json!(chosen.to_string_lossy()));
                }
            }
            Recovery::OpenData => {
                let folder = app.state::<AppState>().paths.freehand_home.clone();
                let _ = fs::create_dir_all(&folder);
                open_path(&folder);
            }
            Recovery::Help => installation_help(&app),
            Recovery::Quit => {
                app.exit(0);
                return;
            }
        }
    }
}

fn schedule_update_check(app: AppHandle) {
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(15));
        let _ = tauri::async_runtime::block_on(app.state::<AppState>().updates.check_updates());
    });
}

fn keep_server(app: AppHandle) {
    thread::spawn(move || {
        let mut misses = 0_u8;
        loop {
            thread::sleep(Duration::from_secs(60));
            if app.get_webview_window("main").is_none() {
                continue;
            }
            let state = app.state::<AppState>();
            let Some(current) = state.current() else {
                continue;
            };
            if state.restart.busy() {
                continue;
            }
            let ping = service::ping(&current.address);
            misses = if ping.is_some() {
                0
            } else {
                misses.saturating_add(1)
            };
            let replace = current.stale && ping == Some(service::Ping::Idle);
            if replace || misses >= 2 {
                misses = 0;
                let _ = restart(&app, false);
            }
        }
    });
}

fn build_window(app: &AppHandle, url: Url, smoke_dir: Option<PathBuf>) -> tauri::Result<()> {
    if let Some(existing) = app.get_webview_window("main") {
        let _ = existing.show();
        return Ok(());
    }
    let state = app.state::<AppState>();
    let bounds = state.bounds();
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
        .title("Freehand")
        .inner_size(
            bounds.and_then(|b| b.width).map_or(1280.0, f64::from),
            bounds.and_then(|b| b.height).map_or(860.0, f64::from),
        )
        .min_inner_size(420.0, 480.0)
        .visible(false)
        .background_color(tauri::window::Color(255, 255, 255, 255))
        .initialization_script(bridge::script())
        .on_navigation(navigation_handler(app))
        .on_new_window(|target, _features| {
            if origin::external_target(&target) {
                open_external(&target);
            }
            NewWindowResponse::Deny
        });
    if let Some(bounds) = bounds
        && let (Some(x), Some(y)) = (bounds.x, bounds.y)
    {
        builder = builder.position(f64::from(x), f64::from(y));
    }
    #[cfg(target_os = "macos")]
    {
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true);
    }
    if let Some(dir) = smoke_dir {
        let _ = fs::create_dir_all(&dir);
        builder = builder.data_directory(dir.join("webview"));
    }
    let shown = Arc::new(AtomicBool::new(false));
    let smoke = state.smoke;
    let loaded = Arc::clone(&shown);
    let update_app = app.clone();
    builder = builder.on_page_load(move |window, payload| {
        if payload.event() != PageLoadEvent::Finished {
            return;
        }
        update_app.state::<AppState>().authorize_drops(Vec::new());
        if smoke {
            run_smoke(window);
        } else if !loaded.swap(true, Ordering::Relaxed) {
            let _ = window.show();
            if update_app
                .try_state::<AppState>()
                .and_then(|state| state.current())
                .is_some_and(|current| current.stale)
            {
                show_service_update(&update_app);
            }
        }
    });
    let window = builder.build()?;
    if !smoke {
        let fallback = app.clone();
        let shown = Arc::clone(&shown);
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(8));
            if !shown.swap(true, Ordering::Relaxed)
                && let Some(window) = fallback.get_webview_window("main")
            {
                let _ = window.show();
            }
        });
    }
    if smoke {
        let handle = app.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(20));
            let done = handle.state::<AppState>().smoke_done.clone();
            if !done.swap(true, Ordering::Relaxed) {
                println!("{}", json!({"error": "the page did not finish loading"}));
                let _ = std::io::Write::flush(&mut std::io::stdout());
                handle.exit(1);
            }
        });
    }
    drop(window);
    Ok(())
}

/// The main window only ever holds the service's own origin. A loopback page belongs in the
/// separate preview view, never in this frame-agnostic navigation callback.
fn main_navigation_allowed(allowed: Option<&origin::Origin>, target: &Url) -> bool {
    allowed.is_some_and(|allowed| allowed.matches(target))
}

fn navigation_handler(app: &AppHandle) -> impl Fn(&Url) -> bool + Send + 'static {
    let app = app.clone();
    move |target| {
        let allowed = app.state::<AppState>().origin();
        if main_navigation_allowed(allowed.as_ref(), target) {
            return true;
        }
        if origin::external_target(target) {
            open_external(target);
        }
        false
    }
}

/// The preview window may move between loopback development pages, but it has no IPC capability
/// and can never be the service address.
pub(crate) fn preview_navigation(app: &AppHandle) -> impl Fn(&Url) -> bool + Send + 'static {
    let app = app.clone();
    move |target| {
        let service = app.state::<AppState>().origin();
        if origin::preview_target_for(target, service.as_ref()) {
            return true;
        }
        if origin::external_target(target) {
            open_external(target);
        }
        false
    }
}

fn window_event(window: &tauri::Window, event: &WindowEvent) {
    if window.label() != "main" {
        return; // the preview window owns no app state
    }
    let app = window.app_handle();
    match event {
        WindowEvent::CloseRequested { .. } => save_bounds(app, window),
        WindowEvent::Focused(true) => {
            if let Some(state) = app.try_state::<AppState>() {
                state.unseen.store(0, Ordering::Relaxed);
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_badge_count(None);
                let _ = window.request_user_attention(None);
            }
        }
        WindowEvent::DragDrop(tauri::DragDropEvent::Enter { .. }) => {
            if let Some(state) = app.try_state::<AppState>() {
                state.authorize_drops(Vec::new());
            }
        }
        WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) => {
            if let Some(state) = app.try_state::<AppState>() {
                state.authorize_drops(paths.clone());
            }
        }
        WindowEvent::Destroyed => app.exit(0),
        _ => {}
    }
}

fn save_bounds(app: &AppHandle, window: &tauri::Window) {
    if window.is_fullscreen().unwrap_or(false) {
        return;
    }
    let (Ok(position), Ok(size)) = (window.outer_position(), window.outer_size()) else {
        return;
    };
    remember_bounds(app, position.x, position.y, size.width, size.height);
}

fn save_webview_bounds(app: &AppHandle, window: &WebviewWindow) {
    if window.is_fullscreen().unwrap_or(false) {
        return;
    }
    let (Ok(position), Ok(size)) = (window.outer_position(), window.outer_size()) else {
        return;
    };
    remember_bounds(app, position.x, position.y, size.width, size.height);
}

fn remember_bounds(app: &AppHandle, x: i32, y: i32, width: u32, height: u32) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let _ = state.remember_bounds(&Bounds {
        x: Some(x),
        y: Some(y),
        width: Some(width),
        height: Some(height),
    });
}

/// A turn ended out of sight: the Dock badge counts, or the taskbar asks for attention.
pub fn tell(app: &AppHandle, name: &str, value: Option<Value>) {
    if let Some(window) = app.get_webview_window("main") {
        let name = serde_json::to_string(name).expect("a command name is valid JSON");
        let value = value
            .map(|value| value.to_string())
            .unwrap_or_else(|| "undefined".to_owned());
        let _ = window.eval(format!(
            "window.__freehandEmit && window.__freehandEmit({name}, {value});"
        ));
    }
}

pub fn choose_folder(app: &AppHandle, done: impl FnOnce(Option<String>) + Send + 'static) {
    let handle = app.clone();
    app.dialog().file().pick_folder(move |picked| {
        let folder = picked
            .and_then(|file| file.into_path().ok())
            .map(|path| path.to_string_lossy().into_owned());
        if let Some(folder) = folder.as_deref()
            && let Some(state) = handle.try_state::<AppState>()
        {
            let _ = state.remember_folder(Some(Path::new(folder)));
        }
        done(folder);
    });
}

pub fn set_zoom(app: &AppHandle, value: f64) {
    let value = value.clamp(0.5, 3.0);
    if let Some(state) = app.try_state::<AppState>() {
        state.set_zoom(value);
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_zoom(value);
    }
}

pub fn change_zoom(app: &AppHandle, delta: f64) {
    let current = app
        .try_state::<AppState>()
        .map(|state| state.zoom())
        .unwrap_or(1.0);
    set_zoom(app, current + delta);
}

/// Replace a stale or unresponsive background server. `stop` says goodbye to the old one first;
/// the supervisor passes `false` so the CLI can keep a server whose turn started after the check.
pub fn restart(app: &AppHandle, stop: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    state.restart.run(|| restart_inner(app, stop))
}

fn restart_inner(app: &AppHandle, stop: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let bin = state
        .bin()
        .or_else(|| resolution(app, &state).resolve())
        .ok_or_else(|| {
            "The bundled CLI is missing. Reinstall Freehand, or choose an existing CLI for development."
                .to_owned()
        })?;
    let window = app.get_webview_window("main");
    let hash = window
        .as_ref()
        .and_then(|window| window.url().ok())
        .map(|url| service::hash_of(&url))
        .unwrap_or_else(|| state.session());
    if let Some(window) = window.as_ref() {
        suspend(window);
    }
    let result = (|| {
        let old = state.current().map(|current| current.address);
        if stop && let Some(address) = old.as_ref() {
            service::shutdown(address)?;
            thread::sleep(Duration::from_millis(750));
        }
        let started = service::start_server(&bin, &state.last_folder(), Duration::from_secs(45))?;
        grant_main_origin(app, started.address.url.port().unwrap_or_default())
            .map_err(|error| error.to_string())?;
        let same = old
            .as_ref()
            .is_some_and(|address| address.url == started.address.url);
        if started.stale && same {
            state.set_current(started.address, true);
            show_service_update(app);
            return Ok(());
        }
        state.set_current(started.address.clone(), started.stale);
        {
            let _guard = state.lock_recovery();
            service::replay_recovery(&started.address, &state.paths.recovery)?;
        }
        if let Some(window) = window.as_ref() {
            window
                .navigate(started.address.page(&hash))
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    })();
    if let Some(window) = window.as_ref() {
        let _ = window.eval("document.body.inert = false; window.__freehandFlush = null;");
    }
    result
}

fn suspend(window: &WebviewWindow) {
    let script = r#"
        window.__freehandFlush = "pending";
        try {
          keepDraft(); saveDrafts();
          document.body.inert = true;
          notice("Reconnecting to the local service…");
        } catch (error) { /* the page is not fully drawn yet */ }
        const flush = window.freehandStorage && window.freehandStorage.flush
          ? window.freehandStorage.flush() : Promise.resolve(true);
        Promise.resolve(flush).then(() => { window.__freehandFlush = "done"; })
          .catch(() => { window.__freehandFlush = "done"; });
    "#;
    let _ = wait_for_flush(window, script);
}

/// Save page drafts before the local service stops for an update.
pub fn flush_drafts(app: &AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "No window to save".to_owned())?;
    let script = r#"
        window.__freehandFlush = "pending";
        try { keepDraft(); saveDrafts(); } catch (error) { /* the page is not fully drawn yet */ }
        const flush = window.freehandStorage && window.freehandStorage.flush
          ? window.freehandStorage.flush() : Promise.resolve(true);
        Promise.resolve(flush).then(() => { window.__freehandFlush = "done"; })
          .catch(() => { window.__freehandFlush = "done"; });
    "#;
    if wait_for_flush(&window, script) {
        Ok(())
    } else {
        Err("The page did not finish saving its drafts.".to_owned())
    }
}

fn wait_for_flush(window: &WebviewWindow, script: &str) -> bool {
    if window.eval(script).is_err() {
        return false;
    }
    let deadline = Instant::now() + Duration::from_secs(16);
    while Instant::now() < deadline {
        let (sender, receiver) = std::sync::mpsc::channel();
        if window
            .eval_with_callback("window.__freehandFlush === 'done'", move |value| {
                let _ = sender.send(value);
            })
            .is_err()
        {
            return false;
        }
        if receiver
            .recv_timeout(Duration::from_secs(2))
            .ok()
            .as_deref()
            == Some("true")
        {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

fn show_service_update(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.eval(
            "notice(document.documentElement.lang === 'zh-CN' ? \
             '应用已更新，本地服务将在当前任务结束后自动切换到新版。' : \
             'The app was updated. The local service will switch to the new version when running tasks finish.');",
        );
    }
}

fn run_smoke(window: WebviewWindow) {
    let app = window.app_handle().clone();
    let finished = app.state::<AppState>().smoke_done.clone();
    let setup = r#"
        window.__freehandSmoke = { done: false, lastFolder: null, ipcError: null };
        try {
          if (window.freehandDesktop && window.freehandDesktop.lastFolder) {
            window.freehandDesktop.lastFolder()
              .then((value) => {
                window.__freehandSmoke.lastFolder = value;
                window.__freehandSmoke.done = true;
              })
              .catch((error) => {
                window.__freehandSmoke.ipcError = String(error);
                window.__freehandSmoke.done = true;
              });
          } else {
            window.__freehandSmoke.ipcError = "missing bridge";
            window.__freehandSmoke.done = true;
          }
        } catch (error) {
          window.__freehandSmoke.ipcError = String(error);
          window.__freehandSmoke.done = true;
        }
    "#;
    if window.eval(setup).is_err() {
        smoke_report(
            &app,
            json!({ "error": "the smoke script could not run" }),
            false,
            &finished,
        );
        return;
    }
    thread::spawn(move || {
        let started = Instant::now();
        loop {
            let (sender, receiver) = std::sync::mpsc::channel();
            let report = r#"
                ({title: document.title, page: Boolean(document.getElementById('app')),
                  bridge: typeof window.freehandDesktop?.pickFolder,
                  about: document.getElementById('about')?.textContent,
                  headerButtons: document.querySelectorAll('.head-tools > button').length,
                  workspaceOverview: Boolean(document.querySelector('.workspace-menu.icon')),
                  ready: typeof view !== 'undefined' && Boolean(view.overview),
                  signedIn: !location.search.includes('token='),
                  ipc: window.__freehandSmoke || null})
            "#;
            if window
                .eval_with_callback(report, move |value| {
                    let _ = sender.send(value);
                })
                .is_err()
            {
                smoke_report(
                    &app,
                    json!({ "error": "the page stopped answering" }),
                    false,
                    &finished,
                );
                return;
            }
            let raw = receiver
                .recv_timeout(Duration::from_secs(3))
                .unwrap_or_default();
            let value = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
            let ipc = value.get("ipc").cloned().unwrap_or(Value::Null);
            let ok = value.get("page").and_then(Value::as_bool) == Some(true)
                && value.get("ready").and_then(Value::as_bool) == Some(true)
                && value.get("bridge").and_then(Value::as_str) == Some("function")
                && ipc.get("done").and_then(Value::as_bool) == Some(true)
                && ipc.get("ipcError").is_none_or(Value::is_null);
            if ok || started.elapsed() >= Duration::from_secs(10) {
                smoke_report(&app, value, ok, &finished);
                return;
            }
            thread::sleep(Duration::from_millis(200));
        }
    });
}

fn smoke_report(app: &AppHandle, report: Value, ok: bool, finished: &AtomicBool) {
    if finished.swap(true, Ordering::Relaxed) {
        return;
    }
    println!(
        "{}",
        serde_json::to_string(&report).unwrap_or_else(|_| "{}".to_owned())
    );
    let _ = std::io::Write::flush(&mut std::io::stdout());
    app.exit(if ok { 0 } else { 1 });
}

fn smoke_fail(app: &AppHandle, error: &str) {
    println!("{}", json!({ "error": error }));
    let _ = std::io::Write::flush(&mut std::io::stdout());
    app.exit(1);
}

enum Recovery {
    Retry,
    Choose,
    OpenData,
    Help,
    Quit,
}

fn recovery_dialog(app: &AppHandle, error: &str) -> Recovery {
    let result = app
        .dialog()
        .message(format!(
            "The local service could not start\n\n{error}\n\nConversations and credentials were not removed."
        ))
        .title("Freehand recovery")
        .kind(MessageDialogKind::Error)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            "Retry".to_owned(),
            "Choose CLI…".to_owned(),
            "More…".to_owned(),
        ))
        .blocking_show_with_result();
    let retry = matches!(&result, MessageDialogResult::Yes)
        || matches!(&result, MessageDialogResult::Custom(label) if label == "Retry");
    let choose = matches!(&result, MessageDialogResult::No)
        || matches!(&result, MessageDialogResult::Custom(label) if label == "Choose CLI…");
    if retry {
        return Recovery::Retry;
    }
    if choose {
        return Recovery::Choose;
    }
    if matches!(&result, MessageDialogResult::Cancel) {
        return Recovery::Quit;
    }
    let more = app
        .dialog()
        .message("The service is not running. Sessions and credentials are still on disk.")
        .title("Freehand recovery")
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            "Open data folder".to_owned(),
            "Installation help".to_owned(),
            "Quit".to_owned(),
        ))
        .blocking_show_with_result();
    match &more {
        MessageDialogResult::Yes => Recovery::OpenData,
        MessageDialogResult::No => Recovery::Help,
        _ => Recovery::Quit,
    }
}

fn choose_cli(app: &AppHandle) -> Option<PathBuf> {
    app.dialog()
        .file()
        .set_title("Choose the freehand executable")
        .blocking_pick_file()
        .and_then(|file| file.into_path().ok())
}

fn installation_help(app: &AppHandle) {
    app.dialog()
        .message(
            "Released builds include the native CLI. For a source checkout, build it with:\n\n\
             cargo build --bin freehand\n\n\
             The desktop shell then uses target/debug/freehand. Set FREEHAND_BIN to a native \
             build when it lives elsewhere.",
        )
        .title("Development installation")
        .blocking_show();
}

fn fatal(app: &AppHandle, message: &str) {
    if app.state::<AppState>().smoke {
        smoke_fail(app, message);
        return;
    }
    let handle = app.clone();
    let message = message.to_owned();
    thread::spawn(move || {
        handle
            .dialog()
            .message(message)
            .title("Freehand")
            .kind(MessageDialogKind::Error)
            .blocking_show();
        handle.exit(1);
    });
}

pub(crate) fn open_external(url: &Url) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener)
        .arg(url.as_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn open_path(path: &Path) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_main_frame_never_navigates_to_a_loopback_preview() {
        let service =
            origin::Origin::parse(&"http://127.0.0.1:8123/?token=t".parse().unwrap()).unwrap();
        assert!(main_navigation_allowed(
            Some(&service),
            &"http://127.0.0.1:8123/#session/s1".parse().unwrap()
        ));
        for blocked in [
            "http://127.0.0.1:3000/",
            "https://localhost:8443/",
            "https://example.com/",
            "file:///tmp/page.html",
        ] {
            assert!(
                !main_navigation_allowed(Some(&service), &blocked.parse().unwrap()),
                "{blocked}"
            );
        }
    }

    #[test]
    fn concurrent_restarts_share_one_flight() {
        let gate = Arc::new(RestartGate::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let (started_sender, started_receiver) = std::sync::mpsc::channel();
        let (release_sender, release_receiver) = std::sync::mpsc::channel();
        let first = {
            let gate = Arc::clone(&gate);
            let calls = Arc::clone(&calls);
            thread::spawn(move || {
                gate.run(|| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    started_sender.send(()).unwrap();
                    release_receiver.recv().unwrap();
                    Ok(())
                })
            })
        };
        started_receiver.recv().unwrap();
        let second = {
            let gate = Arc::clone(&gate);
            let calls = Arc::clone(&calls);
            thread::spawn(move || {
                gate.run(|| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            })
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while gate.waiting() == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(gate.waiting(), 1, "the second caller waits on the first");
        release_sender.send(()).unwrap();
        first.join().unwrap().unwrap();
        second.join().unwrap().unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "a concurrent caller must join the first restart"
        );
        gate.run(|| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "a fresh restart still runs"
        );
    }
}
