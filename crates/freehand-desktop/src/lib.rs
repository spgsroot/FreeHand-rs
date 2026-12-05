//! The native desktop shell: a window around `freehand web --background --json`.
//!
//! The shell has no agent logic. It resolves a CLI, asks it for the background server's address,
//! loads that page, and keeps the server alive. The page reaches the shell only through a small
//! command bridge; every command checks that its caller is the main window on the exact loopback
//! origin the CLI returned.

pub mod cli;
pub mod commands;
pub mod menu;
pub mod origin;
pub mod recovery;
pub mod service;
pub mod shortcuts;
pub mod state;
mod update_host;
pub mod updates;

mod app;
mod bridge;
mod trust;

pub use app::run;
