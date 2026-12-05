// App commands are NOT allowed to remote pages unless they appear in the app manifest and a
// remote capability grants them. Keep this list equal to `invoke_handler` and `capabilities/main.json`.
fn main() {
    let channel = std::env::var("FREEHAND_UPDATE_CHANNEL").unwrap_or_else(|_| "preview".to_owned());
    println!("cargo:rustc-env=FREEHAND_UPDATE_CHANNEL={channel}");
    println!("cargo:rerun-if-env-changed=FREEHAND_UPDATE_CHANNEL");
    let mac_signed = std::env::var("FREEHAND_MAC_SIGNED").unwrap_or_else(|_| "false".to_owned());
    println!("cargo:rustc-env=FREEHAND_MAC_SIGNED={mac_signed}");
    println!("cargo:rerun-if-env-changed=FREEHAND_MAC_SIGNED");
    let updater_pubkey = std::env::var("FREEHAND_UPDATER_PUBKEY").unwrap_or_default();
    println!("cargo:rustc-env=FREEHAND_UPDATER_PUBKEY={updater_pubkey}");
    println!("cargo:rerun-if-env-changed=FREEHAND_UPDATER_PUBKEY");
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "pick_folder",
            "last_folder",
            "remember_folder",
            "focus",
            "attention",
            "save_as",
            "restart_service",
            "save_ui_state",
            "ack_ui_state",
            "set_shortcuts",
            "remember_session",
            "check_updates",
            "notify",
            "drop_file",
            "open_preview",
        ]),
    ))
    .expect("failed to run tauri-build");
}
