//! Privileged commands exposed to the loopback page. Each one checks the caller before doing any
//! work; Tauri's capability independently restricts them to the remote origin pattern.

use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{Map, Value, json};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;
use url::Url;

use crate::app::{self, AppState};
use crate::{menu, origin, recovery, shortcuts, update_host};

const PREVIEW_WINDOW: &str = "preview";

fn trusted(state: &AppState, window: &WebviewWindow) -> Result<(), String> {
    let page = window.url().map_err(|error| error.to_string());
    if state.trusted(window.label(), page) {
        Ok(())
    } else {
        Err("Untrusted window".to_owned())
    }
}

#[tauri::command]
pub async fn pick_folder(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    trusted(&state, &window)?;
    let picked = app
        .dialog()
        .file()
        .blocking_pick_folder()
        .and_then(|file| file.into_path().ok());
    if let Some(folder) = picked {
        let _ = state.remember_folder(Some(&folder));
        Ok(Some(folder.to_string_lossy().into_owned()))
    } else {
        Ok(None)
    }
}

#[tauri::command]
pub fn last_folder(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    trusted(&state, &window)?;
    Ok(state
        .selected_folder()
        .map(|folder| folder.to_string_lossy().into_owned()))
}

#[tauri::command]
pub fn remember_folder(
    window: WebviewWindow,
    state: State<'_, AppState>,
    folder: Option<String>,
) -> Result<(), String> {
    trusted(&state, &window)?;
    // The page sends a path after a picker or project switch; a stale one is not worth an error.
    let _ = state.remember_folder(folder.as_deref().map(Path::new));
    Ok(())
}

#[tauri::command]
pub fn focus(window: WebviewWindow, state: State<'_, AppState>) -> Result<(), String> {
    trusted(&state, &window)?;
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    Ok(())
}

#[tauri::command]
pub fn attention(window: WebviewWindow, state: State<'_, AppState>) -> Result<(), String> {
    trusted(&state, &window)?;
    if window.is_focused().unwrap_or(false) {
        return Ok(());
    }
    let count = state
        .unseen
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        + 1;
    #[cfg(target_os = "macos")]
    {
        let _ = window.set_badge_count(Some(count as i64));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = count;
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
    Ok(())
}

#[tauri::command]
pub async fn save_as(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    name: String,
) -> Result<Option<String>, String> {
    trusted(&state, &window)?;
    let name = Path::new(&name)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "artifact".to_owned());
    let picked = app
        .dialog()
        .file()
        .set_file_name(name)
        .blocking_save_file()
        .and_then(|file| file.into_path().ok());
    Ok(picked.map(|path| path.to_string_lossy().into_owned()))
}

#[tauri::command]
pub async fn restart_service(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), String> {
    trusted(&state, &window)?;
    let app = window.app_handle().clone();
    app::restart(&app, true)
}

#[tauri::command]
pub async fn save_ui_state(
    window: WebviewWindow,
    state: State<'_, AppState>,
    changes: Map<String, Value>,
) -> Result<(), String> {
    trusted(&state, &window)?;
    let lock = state.recovery_lock();
    let path = state.paths.recovery.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        recovery::save(&path, &changes)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn ack_ui_state(
    window: WebviewWindow,
    state: State<'_, AppState>,
    changes: Map<String, Value>,
) -> Result<(), String> {
    trusted(&state, &window)?;
    let lock = state.recovery_lock();
    let path = state.paths.recovery.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        recovery::ack(&path, &changes)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn remember_session(
    window: WebviewWindow,
    state: State<'_, AppState>,
    hash: String,
) -> Result<(), String> {
    trusted(&state, &window)?;
    if hash.is_empty() || hash.starts_with('#') {
        let _ = state.remember_session(&hash);
    }
    Ok(())
}

#[tauri::command]
pub async fn check_updates(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    trusted(&state, &window)?;
    if tauri::is_dev() {
        return Ok(update_host::message(
            "Updates are available in installed releases, not development builds.",
        ));
    }
    Ok(update_host::message(state.updates.check_updates().await))
}

fn drop_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "txt" | "md" | "markdown" | "json" | "js" | "ts" | "tsx" | "jsx" | "css" | "html"
        | "xml" | "yaml" | "yml" | "toml" | "rs" | "py" | "sh" | "sql" => "text/plain",
        _ => "",
    }
}

fn drop_readable(read: bool, size: u64) -> bool {
    read && size <= 4_000_000
}

#[tauri::command]
pub fn drop_file(
    window: WebviewWindow,
    state: State<'_, AppState>,
    path: String,
    read: bool,
) -> Result<Value, String> {
    trusted(&state, &window)?;
    let path = PathBuf::from(path);
    if !state.dropped(&path) {
        return Err("Not a dropped file".to_owned());
    }
    let metadata = fs::metadata(&path).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("Not a file".to_owned());
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("dropped file")
        .to_owned();
    let mime = drop_type(&path);
    // The page decides text vs. path from the name and MIME; read every reasonably sized drop so
    // extensions outside drop_type still carry their contents.
    let data = if drop_readable(read, metadata.len()) {
        Some(
            base64::engine::general_purpose::STANDARD
                .encode(fs::read(&path).map_err(|error| error.to_string())?),
        )
    } else {
        None
    };
    Ok(json!({
        "name": name,
        "size": metadata.len(),
        "type": mime,
        "data": data,
    }))
}

#[tauri::command]
pub fn open_preview(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    url: String,
) -> Result<(), String> {
    trusted(&state, &window)?;
    let target = Url::parse(&url).map_err(|_| "That is not a web address.".to_owned())?;
    if !origin::preview_target_for(&target, state.origin().as_ref()) {
        return Err(
            "Use a different local development port, not Freehand's own service.".to_owned(),
        );
    }
    if let Some(existing) = app.get_webview_window(PREVIEW_WINDOW) {
        existing
            .navigate(target)
            .map_err(|error| error.to_string())?;
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(());
    }
    let preview = WebviewWindowBuilder::new(&app, PREVIEW_WINDOW, WebviewUrl::External(target))
        .title("Freehand preview")
        .inner_size(900.0, 700.0)
        .min_inner_size(420.0, 320.0)
        .visible(false)
        .on_navigation(app::preview_navigation(&app))
        .on_new_window(|target, _features| {
            if origin::external_target(&target) {
                app::open_external(&target);
            }
            NewWindowResponse::Deny
        })
        .build()
        .map_err(|error| error.to_string())?;
    preview.show().map_err(|error| error.to_string())?;
    preview.set_focus().map_err(|error| error.to_string())
}

#[tauri::command]
pub fn notify(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    title: String,
    body: String,
    id: String,
    look: Option<Value>,
) -> Result<(), String> {
    trusted(&state, &window)?;
    let _ = look;
    if window.is_focused().unwrap_or(false) {
        return Ok(());
    }
    let (title, body, id) = notification_text(title, body, id);
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .extra("session", id)
        .show()
        .map_err(|error| error.to_string())
}

fn notification_text(title: String, body: String, id: String) -> (String, String, String) {
    let title = if title.is_empty() {
        "Freehand".to_owned()
    } else {
        title.chars().take(200).collect()
    };
    (
        title,
        body.chars().take(500).collect(),
        id.chars().take(200).collect(),
    )
}

#[tauri::command]
pub fn set_shortcuts(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    keys: Map<String, Value>,
) -> Result<(), String> {
    trusted(&state, &window)?;
    shortcuts::validate(&keys)?;
    state.remember_shortcuts(&keys)?;
    menu::install(&app, &keys).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::notification_text;

    #[test]
    fn notification_text_is_bounded_by_characters() {
        let (title, body, id) =
            notification_text("é".repeat(300), "b".repeat(700), "s".repeat(300));
        assert_eq!(title.chars().count(), 200);
        assert_eq!(body.chars().count(), 500);
        assert_eq!(id.chars().count(), 200);
    }

    #[test]
    fn an_empty_notification_title_names_the_app() {
        let (title, body, id) =
            notification_text(String::new(), "done".to_owned(), "abc".to_owned());
        assert_eq!(
            (title.as_str(), body.as_str(), id.as_str()),
            ("Freehand", "done", "abc")
        );
    }
}

#[cfg(test)]
mod drop_tests {
    use super::{drop_readable, drop_type};
    use std::path::Path;

    #[test]
    fn dropped_files_get_only_known_content_types() {
        assert_eq!(drop_type(Path::new("shot.PNG")), "image/png");
        assert_eq!(drop_type(Path::new("notes.md")), "text/plain");
        assert_eq!(drop_type(Path::new("report.pdf")), "");
        assert_eq!(drop_type(Path::new("no-extension")), "");
    }

    #[test]
    fn drops_read_contents_only_when_asked_and_small_enough() {
        assert!(drop_readable(true, 4_000_000));
        assert!(!drop_readable(true, 4_000_001));
        assert!(!drop_readable(false, 10));
    }
}
