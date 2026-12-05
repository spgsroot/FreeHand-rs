//! The page's only native surface. Ported from `desktop/preload.js`, but the functions live in
//! Rust: this script only marshals arguments and the main-frame hash listener. No agent, session or
//! window logic runs in JavaScript.

pub const SCRIPT: &str = r##"
(() => {
  const invoke = window.__TAURI_INTERNALS__.invoke;
  const listeners = [];
  const dropCallbacks = new Set();
  let shiftHeld = false;
  const noteShift = (event) => { if (event.key === "Shift") shiftHeld = event.type === "keydown"; };
  addEventListener("keydown", noteShift, true);
  addEventListener("keyup", noteShift, true);
  addEventListener("blur", () => { shiftHeld = false; });
  const bridge = {
    platform: __PLATFORM__,
    pickFolder: () => invoke("pick_folder"),
    lastFolder: () => invoke("last_folder"),
    rememberFolder: (folder) => invoke("remember_folder", { folder: folder === null ? null : String(folder) }),
    setShortcuts: (keys) => invoke("set_shortcuts", { keys }),
    saveAs: (name) => invoke("save_as", { name: String(name) }),
    restartService: () => invoke("restart_service"),
    saveUIState: (changes) => invoke("save_ui_state", { changes }),
    ackUIState: (changes) => invoke("ack_ui_state", { changes }),
    attention: () => invoke("attention"),
    focus: () => invoke("focus"),
    checkUpdates: () => invoke("check_updates"),
    pathFor: (file) => String(file?.path || ""),
    dropFile: (path, read) => invoke("drop_file", { path: String(path || ""), read: Boolean(read) }),
    openPreview: (url) => invoke("open_preview", { url: String(url || "") }),
    onDrop: (callback) => { dropCallbacks.add(callback); return () => dropCallbacks.delete(callback); },
    notify: (title, body, id, look) => invoke("notify", { title: String(title || ""), body: String(body || ""),
      id: String(id || ""), look: { ok: Boolean(look?.ok), dark: Boolean(look?.dark),
        lang: String(look?.lang || "") } }).catch(() => {}),
    onCommand: (listener) => { if (typeof listener === "function") listeners.push(listener); },
  };
  Object.defineProperty(window, "freehandDesktop", { value: bridge, configurable: false });
  Object.defineProperty(window, "__freehandEmit", {
    value: (name, value) => {
      for (const listener of listeners) {
        try { listener(name, value); } catch (error) { /* the page's own handler failed */ }
      }
    },
    configurable: false,
  });
  addEventListener("hashchange", () => {
    invoke("remember_session", { hash: location.hash }).catch(() => {});
  });
  if (window.top === window) {
    try {
      const handler = window.__TAURI_INTERNALS__.transformCallback((event) => {
        const paths = event?.payload?.paths;
        if (!Array.isArray(paths)) return;
        for (const callback of dropCallbacks) {
          try { callback(paths, shiftHeld); } catch (error) { /* the page's drop adapter failed */ }
        }
      });
      invoke("plugin:event|listen", { event: "tauri://drag-drop", target: { kind: "Any" }, handler })
        .catch(() => {});
    } catch (error) { /* events are optional on platforms without native drops */ }
  }
  if (__PLATFORM__ === "darwin") {
    // Tauri's drag regions are an attribute; the page's Electron CSS cannot move the window.
    addEventListener("DOMContentLoaded", () => {
      for (const selector of [".drag", "#head", "#drawer > header"]) {
        for (const element of document.querySelectorAll(selector)) {
          element.setAttribute("data-tauri-drag-region", "deep");
        }
      }
    });
  }
})();
"##;

pub fn script() -> String {
    SCRIPT.replace("__PLATFORM__", &platform())
}

fn platform() -> String {
    let name = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    serde_json::to_string(name).expect("a platform name is valid JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bridge_exposes_the_page_s_surface_without_business_logic() {
        let script = script();
        for name in [
            "pickFolder",
            "lastFolder",
            "rememberFolder",
            "setShortcuts",
            "saveAs",
            "restartService",
            "saveUIState",
            "ackUIState",
            "attention",
            "focus",
            "checkUpdates",
            "notify",
            "pathFor",
            "dropFile",
            "openPreview",
            "onDrop",
            "onCommand",
        ] {
            assert!(script.contains(name), "{name}");
        }
        assert!(script.contains("__freehandEmit"));
        assert!(script.contains("tauri://drag-drop"));
        assert!(script.contains("plugin:event|listen"));
        assert!(!script.contains("fetch("));
    }
}
