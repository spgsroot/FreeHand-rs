//! The terminal renderer's two visible settings: the palette a reply and a tool line use, and how
//! much of the model's reasoning summary the conversation shows.
//!
//! The native interface has no alternate screen or full Markdown renderer yet, so this is the one
//! place colour and `show_thinking` reach the person. Dark and light are the legacy palettes'
//! accents; `auto` asks the terminal for its background with a bounded OSC 11 probe.

use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::Value;

use crate::storage::{settings, transcript};
use crate::tui::input;

/// Unknown, dark or light. `/theme auto` refreshes it; a terminal that does not answer leaves it.
static AUTO_THEME: AtomicU8 = AtomicU8::new(0);

pub struct Palette {
    pub accent: &'static str,
    pub dim: &'static str,
    pub reset: &'static str,
}

const DARK: Palette = Palette {
    accent: "\x1b[38;5;141m",
    dim: "\x1b[2;38;5;141m",
    reset: "\x1b[0m",
};
const LIGHT: Palette = Palette {
    accent: "\x1b[38;5;33m",
    dim: "\x1b[2;38;5;33m",
    reset: "\x1b[0m",
};

/// Keep the palette in use when `/theme auto` switches from an explicit choice: a terminal that
/// does not answer the fresh query must not take the working screen away.
pub fn remember_theme(name: &str) {
    match name {
        "dark" => AUTO_THEME.store(1, Ordering::Relaxed),
        "light" => AUTO_THEME.store(2, Ordering::Relaxed),
        _ => {}
    }
}

/// Ask the terminal for its background when the theme is `auto`. A failed or unsupported probe
/// keeps the last answer, so an explicit `/theme auto` never makes a working screen flicker.
pub fn refresh_auto(home: &Path) {
    let theme = settings::load(home)
        .get("theme")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_owned();
    if theme != "auto" {
        return;
    }
    if let Some(name) = input::probe_background() {
        AUTO_THEME.store(if name == "light" { 2 } else { 1 }, Ordering::Relaxed);
    }
}

pub fn palette(home: &Path) -> Palette {
    match settings::load(home).get("theme").and_then(Value::as_str) {
        Some("light") => LIGHT,
        Some("dark") => DARK,
        _ => match AUTO_THEME.load(Ordering::Relaxed) {
            1 => DARK,
            2 => LIGHT,
            _ => fallback_palette(),
        },
    }
}

/// Terminals that do not answer OSC 11 sometimes publish `COLORFGBG`; without either, dark is the
/// legacy fallback and stays readable on most terminals.
fn fallback_palette() -> Palette {
    let background = std::env::var("COLORFGBG")
        .ok()
        .and_then(|value| value.rsplit(';').next()?.trim().parse::<u8>().ok());
    match background {
        Some(7 | 15) => LIGHT,
        _ => DARK,
    }
}

pub fn thinking_mode(home: &Path) -> String {
    settings::load(home)
        .get("show_thinking")
        .and_then(Value::as_str)
        .unwrap_or("titles")
        .to_owned()
}

pub fn reply(text: &str, palette: &Palette) -> String {
    format!("{}{text}{}", palette.accent, palette.reset)
}

pub fn tool(line: &str, palette: &Palette) -> String {
    format!("{}·{} {line}", palette.accent, palette.reset)
}

/// The reasoning summaries of `items`, one line each under titles and whole summaries under full.
pub fn reasoning(items: &[Value], mode: &str, palette: &Palette) -> Vec<String> {
    if mode == "off" {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for item in items {
        let text = match item.get("type").and_then(Value::as_str) {
            Some("reasoning") => item
                .get("summary")
                .and_then(Value::as_array)
                .map(|summary| {
                    summary
                        .iter()
                        .filter_map(|part| part.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default(),
            Some("thinking") => item
                .get("thinking")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            _ => String::new(),
        };
        if text.trim().is_empty() {
            continue;
        }
        if mode == "titles" {
            lines.push(format!(
                "{}thinking:{} {}",
                palette.dim,
                palette.reset,
                text.lines().next().unwrap_or_default()
            ));
        } else {
            for line in text.lines() {
                lines.push(format!("{}thinking:{} {line}", palette.dim, palette.reset));
            }
        }
    }
    lines
}

/// The transcript items a turn appended, so a resumed conversation is not replayed as new.
pub fn transcript_items(dir: &Path) -> Vec<Value> {
    transcript::read_edit(dir)
        .ok()
        .flatten()
        .map(|transcript| transcript.items.into_iter().map(Value::Object).collect())
        .unwrap_or_default()
}
