//! The page's line to the Rust Chinese table and DOM walker.
//!
//! The classic page calls `freehandLanguage("zh")`; the native loader assigns the exported name to
//! that global and calls `installI18n` once. Everything else stays in [`crate::i18n`].

use wasm_bindgen::prelude::*;

/// `window.freehandLanguage`: set `"zh"` or `"en"` and translate the chrome already on the page.
#[wasm_bindgen(js_name = freehandLanguage)]
pub fn freehand_language(value: &str) {
    crate::i18n::set_language(value);
}

/// Install the mutation observer without changing the language (for a loader that translates later).
#[wasm_bindgen(js_name = installI18n)]
pub fn install_i18n() {
    crate::i18n::install();
}
