//! The page's line to the Rust terminal screen and renderer.
//!
//! [`crate::terminal`] stays DOM-free and [`crate::terminal_dom`] draws its runs; this module only
//! lets the classic page scripts replace their JavaScript model with those two. The handle keeps
//! the page's `respond` callback for device answers, and `terminalKeyInput` turns a real
//! `KeyboardEvent` into the same bytes the page's own translator produced.

use wasm_bindgen::prelude::*;
use web_sys::{Element, KeyboardEvent};

use crate::terminal::{self, KeyEvent, Screen};

/// The page's `new FreehandTerminal.Screen(rows, cols, respond)`.
#[wasm_bindgen]
pub struct TerminalScreen {
    screen: Screen,
    respond: Option<js_sys::Function>,
}

#[wasm_bindgen]
impl TerminalScreen {
    #[wasm_bindgen(constructor)]
    pub fn new(rows: usize, cols: usize, respond: Option<js_sys::Function>) -> TerminalScreen {
        TerminalScreen {
            screen: Screen::new(rows, cols),
            respond,
        }
    }

    pub fn reset(&mut self) {
        self.screen.reset();
    }

    pub fn write(&mut self, chunk: &str) {
        let respond = self.respond.as_ref();
        self.screen.write(chunk, |answer| {
            if let Some(function) = respond {
                let _ = function.call1(&JsValue::NULL, &JsValue::from_str(answer));
            }
        });
    }

    pub fn resize(&mut self, rows: usize, cols: usize) {
        self.screen.resize(rows, cols);
    }

    #[wasm_bindgen(getter)]
    pub fn rows(&self) -> usize {
        self.screen.rows()
    }

    #[wasm_bindgen(getter)]
    pub fn cols(&self) -> usize {
        self.screen.cols()
    }

    #[wasm_bindgen(getter, js_name = appCursor)]
    pub fn app_cursor(&self) -> bool {
        self.screen.modes().app_cursor
    }

    #[wasm_bindgen(getter, js_name = bracketedPaste)]
    pub fn bracketed_paste(&self) -> bool {
        self.screen.modes().bracketed_paste
    }

    pub fn title(&self) -> String {
        self.screen.title().to_owned()
    }

    pub fn text(&self, with_scrollback: bool) -> String {
        self.screen.text(with_scrollback)
    }
}

/// The page's `render(screen, node)`.
#[wasm_bindgen(js_name = terminalRender)]
pub fn render(screen: &TerminalScreen, node: &Element) -> Result<(), JsValue> {
    crate::terminal_dom::render(&screen.screen, node)
}

/// The page's `keyInput(event, screen)`; the screen reduces to its application-cursor mode.
#[wasm_bindgen(js_name = terminalKeyInput)]
pub fn key_input(event: &KeyboardEvent, app_cursor: bool) -> String {
    let key = event.key();
    terminal::key_input_with(
        &KeyEvent {
            key: &key,
            ctrl: event.ctrl_key(),
            alt: event.alt_key(),
            meta: event.meta_key(),
            shift: event.shift_key(),
            composing: event.is_composing(),
        },
        app_cursor,
    )
}
