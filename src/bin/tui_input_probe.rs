//! A visible terminal probe for the native input surface: no model, no provider, just the editor.
//!
//! `cargo run --bin tui_input_probe -- --history /tmp/freehand-history` starts the editor on the
//! current terminal. The PTY fixtures run the same binary with `--events` and compare its JSON
//! events and screen output. Completion candidates are read from a JSON file; nothing is invented
//! when the file is absent.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

use clap::Parser;
use freehand::tui::input::{
    Completer, Completion, InputEditor, InputEvent, InputHistory, run_terminal_with,
};
use serde::Deserialize;
use serde_json::json;

#[derive(Parser)]
#[command(
    name = "tui_input_probe",
    about = "Drive the native terminal input without a backend"
)]
struct Args {
    /// Append one JSON event per line to this file instead of stderr.
    #[arg(long)]
    events: Option<PathBuf>,
    /// Read and append the shared history file here.
    #[arg(long)]
    history: Option<PathBuf>,
    /// Folder whose messages are preferred in history; defaults to the current directory.
    #[arg(long)]
    cwd: Option<PathBuf>,
    /// Text already in the input when the editor starts.
    #[arg(long)]
    draft: Option<String>,
    /// JSON array of `{insert, label, description, submit}` completion candidates.
    #[arg(long)]
    completions: Option<PathBuf>,
    /// Start in the state where the model is working: Ctrl-C and Esc interrupt, Ctrl-D asks first.
    #[arg(long)]
    busy: bool,
    #[arg(long, default_value = "› ")]
    prompt: String,
}

#[derive(Deserialize)]
struct Candidate {
    insert: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    submit: bool,
}

struct FixtureCompleter {
    items: Vec<Completion>,
}

impl Completer for FixtureCompleter {
    fn completions(&self, text_before_cursor: &str) -> Vec<Completion> {
        let token = text_before_cursor
            .split_whitespace()
            .next_back()
            .unwrap_or_default();
        if !(token.starts_with('/') || token.starts_with('@')) {
            return Vec::new();
        }
        self.items
            .iter()
            .filter(|candidate| candidate.insert.starts_with(token))
            .cloned()
            .collect()
    }
}

enum Sink {
    File(File),
    Stderr,
}

impl Sink {
    fn record(&mut self, event: &InputEvent) {
        let value = match event {
            InputEvent::Submit(text) => json!({"event": "submit", "text": text}),
            InputEvent::Interrupt => json!({"event": "interrupt"}),
            InputEvent::Cancel => json!({"event": "cancel"}),
            InputEvent::Rewind => json!({"event": "rewind"}),
            InputEvent::Exit => json!({"event": "exit"}),
            InputEvent::None => return,
        };
        let line = value.to_string();
        match self {
            Sink::File(file) => {
                let _ = writeln!(file, "{line}");
                let _ = file.flush();
            }
            Sink::Stderr => {
                let _ = writeln!(io::stderr(), "{line}");
            }
        }
    }
}

fn main() {
    let args = Args::parse();
    if let Err(error) = run(args) {
        eprintln!("tui_input_probe: {error}");
        std::process::exit(1);
    }
}

fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let cwd = match args.cwd {
        Some(cwd) => cwd,
        None => std::env::current_dir()?,
    };
    let history = match &args.history {
        Some(path) => InputHistory::load(path, &cwd)?,
        None => InputHistory::in_memory(),
    };
    let mut editor = InputEditor::new(history);
    editor.set_prompt(args.prompt);
    editor.set_busy(args.busy);
    if let Some(draft) = args.draft {
        editor.set_draft(&draft);
    }
    if let Some(path) = &args.completions {
        let bytes = std::fs::read(path)?;
        let candidates: Vec<Candidate> = serde_json::from_slice(&bytes)?;
        let items = candidates
            .into_iter()
            .map(|candidate| Completion {
                label: candidate.label.unwrap_or_else(|| candidate.insert.clone()),
                insert: candidate.insert,
                description: candidate.description,
                submit: candidate.submit,
            })
            .collect();
        editor.set_completer(FixtureCompleter { items });
    }

    let mut sink = match &args.events {
        Some(path) => Sink::File(OpenOptions::new().create(true).append(true).open(path)?),
        None => Sink::Stderr,
    };

    loop {
        let event = run_terminal_with(&mut editor, &mut |event| sink.record(event))?;
        sink.record(&event);
        if let Some(error) = editor.take_storage_error() {
            return Err(error.into());
        }
        match event {
            InputEvent::Submit(_) => editor.set_draft(""),
            InputEvent::Exit | InputEvent::Rewind => break,
            _ => {}
        }
    }
    Ok(())
}
