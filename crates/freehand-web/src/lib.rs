#[cfg(target_arch = "wasm32")]
pub mod app_boot_wasm;
#[cfg(target_arch = "wasm32")]
pub mod app_commands_wasm;
#[cfg(target_arch = "wasm32")]
pub mod app_dialogs_wasm;
pub mod app_events_wasm;
#[cfg(target_arch = "wasm32")]
pub mod app_shell_wasm;
#[cfg(target_arch = "wasm32")]
pub mod app_sidebar_wasm;
#[cfg(target_arch = "wasm32")]
pub mod app_start_wasm;
pub mod app_ui;
#[cfg(target_arch = "wasm32")]
pub mod app_ui_wasm;
#[cfg(any(test, target_arch = "wasm32"))]
pub mod changes;
#[cfg(target_arch = "wasm32")]
pub mod changes_wasm;
pub mod composer;
pub mod composer_commands;
pub mod conversation;
pub mod dispatch;
#[cfg(any(test, target_arch = "wasm32"))]
pub mod i18n;
#[cfg(target_arch = "wasm32")]
pub mod i18n_wasm;
pub mod markdown;
#[cfg(target_arch = "wasm32")]
pub mod markdown_wasm;
pub mod model_controls;
#[cfg(target_arch = "wasm32")]
pub mod model_controls_wasm;
pub mod model_picker;
#[cfg(target_arch = "wasm32")]
pub mod model_picker_wasm;
#[cfg(any(test, target_arch = "wasm32"))]
pub mod motion;
pub mod navigation;
pub mod notifications;
#[cfg(target_arch = "wasm32")]
pub mod notifications_wasm;
#[cfg(target_arch = "wasm32")]
pub mod page_wasm;
pub mod panels;
#[cfg(target_arch = "wasm32")]
pub mod panels_wasm;
#[cfg(any(test, target_arch = "wasm32"))]
pub mod pen;
#[cfg(target_arch = "wasm32")]
pub mod pen_wasm;
pub mod presentation;
#[cfg(target_arch = "wasm32")]
pub mod presentation_wasm;
#[cfg(any(test, target_arch = "wasm32"))]
pub mod preview;
#[cfg(target_arch = "wasm32")]
pub mod preview_wasm;
#[cfg(target_arch = "wasm32")]
pub mod session_controller_wasm;
pub mod session_flow;
#[cfg(target_arch = "wasm32")]
pub mod session_stream_wasm;
#[cfg(target_arch = "wasm32")]
pub mod settings_controller_wasm;
#[cfg(target_arch = "wasm32")]
pub mod settings_wasm;
pub mod sidebar;
#[cfg(target_arch = "wasm32")]
pub mod sidebar_wasm;
#[cfg(target_arch = "wasm32")]
pub mod splash;
#[cfg(target_arch = "wasm32")]
pub mod state_wasm;
#[cfg(any(test, target_arch = "wasm32"))]
pub mod suggestions;
#[cfg(target_arch = "wasm32")]
pub mod suggestions_wasm;
pub mod terminal;
#[cfg(any(test, target_arch = "wasm32"))]
pub mod terminal_dom;
#[cfg(target_arch = "wasm32")]
pub mod terminal_wasm;
#[cfg(target_arch = "wasm32")]
pub mod transcript_wasm;
pub mod ui_state;
#[cfg(target_arch = "wasm32")]
pub mod welcome;
#[cfg(target_arch = "wasm32")]
mod workbench_dom;
pub mod workbench_files;
#[cfg(target_arch = "wasm32")]
mod workbench_pages_wasm;
#[cfg(target_arch = "wasm32")]
pub mod workbench_panels_wasm;
pub mod workbench_settings;
#[cfg(target_arch = "wasm32")]
pub mod workbench_settings_wasm;
#[cfg(target_arch = "wasm32")]
pub mod workbench_shell_wasm;
pub mod workbench_terminal;
#[cfg(target_arch = "wasm32")]
pub mod workbench_terminal_wasm;
#[cfg(target_arch = "wasm32")]
pub mod workbench_wasm;

mod file_icons;
#[cfg(any(test, target_arch = "wasm32"))]
mod i18n_data;
mod markdown_data;
mod markdown_math;

/// The packaged module's version, so the page can tell a loaded build from a stale one.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}
