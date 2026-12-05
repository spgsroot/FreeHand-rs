//! The terminal interface's input surface: editing, history, completion and the key meanings a
//! person learns once. The runtime and the screen around it belong to the caller; this module
//! only turns keystrokes into text and the handful of events the prompt can raise.

pub mod commands;
pub mod input;
pub mod render;
pub mod screen;

pub use input::{
    Completer, Completion, InputEditor, InputEvent, InputHistory, KeyCode, KeyPress, Modifiers,
    RenderedInput, run_terminal, run_terminal_with,
};
