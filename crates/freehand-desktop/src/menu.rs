//! The application menu, ported from `desktop/main.js`. Menu clicks only ask the page to do what
//! its own keys already do; folder selection stays in Rust.

use serde_json::{Map, Value, json};
use tauri::menu::{AboutMetadata, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Manager};

use crate::app;
use crate::shortcuts;
use crate::update_host;

pub fn install(app: &AppHandle, keys: &Map<String, Value>) -> tauri::Result<()> {
    app.set_menu(build(app, keys)?)?;
    Ok(())
}

fn accelerator(keys: &Map<String, Value>, name: &str, fallback: &str) -> String {
    shortcuts::accelerator(keys.get(name).and_then(Value::as_str).unwrap_or(fallback))
}

pub fn build(app: &AppHandle, keys: &Map<String, Value>) -> tauri::Result<Menu<tauri::Wry>> {
    let mac = cfg!(target_os = "macos");
    let settings = MenuItem::with_id(
        app,
        "app-settings",
        "Settings…",
        true,
        Some(accelerator(keys, "settings", "Mod+,")),
    )?;
    let find = MenuItem::with_id(app, "edit-find", "Find…", true, Some("CmdOrCtrl+F"))?;
    let find_next = MenuItem::with_id(
        app,
        "edit-find-next",
        "Find Next",
        true,
        Some("CmdOrCtrl+G"),
    )?;
    let find_previous = MenuItem::with_id(
        app,
        "edit-find-prev",
        "Find Previous",
        true,
        Some("CmdOrCtrl+Shift+G"),
    )?;
    let reload = MenuItem::with_id(app, "view-reload", "Reload", true, Some("CmdOrCtrl+R"))?;
    let sidebar = MenuItem::with_id(
        app,
        "view-sidebar",
        "Toggle Sidebar",
        true,
        Some(accelerator(keys, "sidebar", "Mod+B")),
    )?;
    let zoom_reset = MenuItem::with_id(
        app,
        "view-zoom-reset",
        "Actual Size",
        true,
        Some("CmdOrCtrl+0"),
    )?;
    let zoom_in = MenuItem::with_id(app, "view-zoom-in", "Zoom In", true, Some("CmdOrCtrl+="))?;
    let zoom_out = MenuItem::with_id(app, "view-zoom-out", "Zoom Out", true, Some("CmdOrCtrl+-"))?;
    let health = MenuItem::with_id(
        app,
        "help-health",
        "Service Health & Recovery",
        true,
        None::<&str>,
    )?;
    let updates = MenuItem::with_id(
        app,
        "help-updates",
        "Check for Updates…",
        true,
        None::<&str>,
    )?;
    let separator = || PredefinedMenuItem::separator(app);

    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &separator()?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
            &separator()?,
            &find,
            &find_next,
            &find_previous,
        ],
    )?;
    let new = MenuItem::with_id(
        app,
        "file-new",
        "New Session",
        true,
        Some(accelerator(keys, "new", "Mod+N")),
    )?;
    let open_folder = MenuItem::with_id(
        app,
        "file-open-folder",
        "Open Folder…",
        true,
        Some("CmdOrCtrl+O"),
    )?;
    let switcher = MenuItem::with_id(
        app,
        "file-switcher",
        "Go Anywhere…",
        true,
        Some(accelerator(keys, "switcher", "Mod+K")),
    )?;
    let quit = PredefinedMenuItem::quit(app, None)?;
    let file = if mac {
        Submenu::with_items(app, "File", true, &[&new, &open_folder, &switcher])?
    } else {
        Submenu::with_items(
            app,
            "File",
            true,
            &[
                &new,
                &open_folder,
                &switcher,
                &separator()?,
                &settings,
                &separator()?,
                &quit,
            ],
        )?
    };

    let mut view_items: Vec<Box<dyn tauri::menu::IsMenuItem<tauri::Wry>>> = Vec::new();
    for (key, label, fallback) in [
        ("files", "Files", "Alt+1"),
        ("git", "Git", "Alt+2"),
        ("terminal", "Terminal", "Alt+3"),
        ("tasks", "Inbox", "Alt+4"),
        ("health", "Service Health", "Alt+5"),
    ] {
        view_items.push(Box::new(MenuItem::with_id(
            app,
            format!("view-{key}"),
            label,
            true,
            Some(accelerator(keys, key, fallback)),
        )?));
    }
    view_items.push(Box::new(separator()?));
    view_items.push(Box::new(sidebar));
    view_items.push(Box::new(separator()?));
    view_items.push(Box::new(reload));
    #[cfg(debug_assertions)]
    {
        view_items.push(Box::new(MenuItem::with_id(
            app,
            "view-devtools",
            "Toggle Developer Tools",
            true,
            Some("CmdOrCtrl+Alt+I"),
        )?));
    }
    view_items.push(Box::new(separator()?));
    view_items.push(Box::new(zoom_reset));
    view_items.push(Box::new(zoom_in));
    view_items.push(Box::new(zoom_out));
    view_items.push(Box::new(separator()?));
    view_items.push(Box::new(PredefinedMenuItem::fullscreen(app, None)?));
    let view_refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> =
        view_items.iter().map(|item| item.as_ref()).collect();
    let view = Submenu::with_items(app, "View", true, &view_refs)?;

    let window = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, None)?,
            &separator()?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;
    let help = Submenu::with_items(app, "Help", true, &[&health, &updates])?;

    let mut roots: Vec<Box<dyn tauri::menu::IsMenuItem<tauri::Wry>>> = Vec::new();
    if mac {
        let about = PredefinedMenuItem::about(
            app,
            Some("About Freehand"),
            Some(AboutMetadata {
                name: Some("Freehand".to_owned()),
                version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                comments: Some("A window around the local Freehand service.".to_owned()),
                ..Default::default()
            }),
        )?;
        roots.push(Box::new(Submenu::with_items(
            app,
            "Freehand",
            true,
            &[
                &about,
                &separator()?,
                &settings,
                &separator()?,
                &PredefinedMenuItem::hide(app, None)?,
                &PredefinedMenuItem::hide_others(app, None)?,
                &PredefinedMenuItem::show_all(app, None)?,
                &separator()?,
                &PredefinedMenuItem::quit(app, None)?,
            ],
        )?));
    }
    roots.push(Box::new(file));
    roots.push(Box::new(edit));
    roots.push(Box::new(view));
    roots.push(Box::new(window));
    roots.push(Box::new(help));
    let refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> =
        roots.iter().map(|item| item.as_ref()).collect();
    Menu::with_items(app, &refs)
}

pub fn on_event(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        "app-settings" => app::tell(app, "settings", None),
        "file-new" => app::tell(app, "new", None),
        "file-open-folder" => {
            let handle = app.clone();
            app::choose_folder(app, move |folder| {
                if let Some(folder) = folder {
                    app::tell(&handle, "folder", Some(json!(folder)));
                }
            });
        }
        "file-switcher" => app::tell(app, "find", None),
        "edit-find" => app::tell(app, "findtext", None),
        "edit-find-next" => app::tell(app, "findnext", None),
        "edit-find-prev" => app::tell(app, "findprev", None),
        "view-reload" => {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.reload();
            }
        }
        #[cfg(debug_assertions)]
        "view-devtools" => {
            if let Some(window) = app.get_webview_window("main") {
                window.open_devtools();
            }
        }
        "view-sidebar" => app::tell(app, "sidebar", None),
        "view-zoom-reset" => app::set_zoom(app, 1.0),
        "view-zoom-in" => app::change_zoom(app, 0.1),
        "view-zoom-out" => app::change_zoom(app, -0.1),
        "help-health" => app::tell(app, "workbench", Some(json!("health"))),
        "help-updates" => {
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let message = if tauri::is_dev() {
                    "Updates are available in installed releases, not development builds."
                        .to_owned()
                } else {
                    handle
                        .state::<crate::app::AppState>()
                        .updates
                        .check_updates()
                        .await
                };
                update_host::show_message(&handle, message);
            });
        }
        id if id.starts_with("view-") => app::tell(app, "workbench", Some(json!(&id[5..]))),
        _ => {}
    }
}
