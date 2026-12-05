//! The terminal session commands and their slash-completion menu.
//!
//! The legacy interface kept this dispatch in `Interactive.command`. This module owns the command
//! table, aliases, help and the supported session commands; the prompt loop in `main.rs` calls
//! [`dispatch`] once per submitted line and performs the three actions that change the session
//! (`/new`, `/fork`, `/resume`). Commands that the native turn loop cannot honestly support yet
//! say so instead of pretending, and an unknown `/command` goes back into the input as it did.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::time::Duration;

// The interactive screen owns command output; headless callers never install it and get stdout.
macro_rules! println {
    () => {
        crate::tui::screen::say(format_args!(""))
    };
    ($($arg:tt)*) => {
        crate::tui::screen::say(format_args!($($arg)*))
    };
}

macro_rules! eprintln {
    ($($arg:tt)*) => {
        crate::tui::screen::warn(format_args!($($arg)*))
    };
}

use crate::mcp::http::Http;
use crate::mcp::persistent::PersistentClient;
use crate::mcp::{self, Client};
use crate::runtime::auth;
use crate::runtime::config;
use crate::runtime::providers::copilot;
use crate::storage::auth::Store;
use crate::storage::history::Entry;
use crate::storage::snapshots::Snapshots;
use crate::storage::{
    context, history, html_export, model_switch, project::Project, session_lock, session_start,
    sessions, settings, transcript,
};
use crate::tui::input::{Completer, Completion};
use crate::tui::render;
use serde_json::{Map, Value, json};

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const THINKING: [&str; 3] = ["titles", "full", "off"];
const THEMES: [&str; 3] = ["auto", "dark", "light"];

/// One `/command` in the menu and in `/help`.
pub struct Command {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub about: &'static str,
    pub argument: Option<&'static str>,
    pub submit: bool,
}

pub const COMMANDS: &[Command] = &[
    Command {
        name: "/help",
        aliases: &[],
        about: "commands and keys",
        argument: None,
        submit: true,
    },
    Command {
        name: "/quit",
        aliases: &["/exit"],
        about: "leave (Ctrl-D also works)",
        argument: None,
        submit: true,
    },
    Command {
        name: "/new",
        aliases: &["/clear"],
        about: "start a new session in this directory",
        argument: None,
        submit: true,
    },
    Command {
        name: "/fork",
        aliases: &["/branch"],
        about: "copy this conversation into a new session and go on there",
        argument: None,
        submit: true,
    },
    Command {
        name: "/resume",
        aliases: &[],
        about: "switch to an earlier session (/resume ID; without ID lists them)",
        argument: Some("ID"),
        submit: true,
    },
    Command {
        name: "/rename",
        aliases: &[],
        about: "give this session a title",
        argument: Some("TITLE"),
        submit: false,
    },
    Command {
        name: "/status",
        aliases: &[],
        about: "model, credentials, context and this session's state",
        argument: None,
        submit: true,
    },
    Command {
        name: "/usage",
        aliases: &[],
        about: "this session's model calls and tokens",
        argument: None,
        submit: true,
    },
    Command {
        name: "/export",
        aliases: &[],
        about: "save as a web page (or Markdown: /export notes.md)",
        argument: Some("PATH"),
        submit: false,
    },
    Command {
        name: "/skills",
        aliases: &[],
        about: "the skills a new session here is told about",
        argument: None,
        submit: true,
    },
    Command {
        name: "/model",
        aliases: &[],
        about: "show or switch the model (/model NAME)",
        argument: Some("NAME"),
        submit: true,
    },
    Command {
        name: "/effort",
        aliases: &[],
        about: "show or set reasoning effort: low, medium, high, xhigh or max",
        argument: Some("LEVEL"),
        submit: true,
    },
    Command {
        name: "/context",
        aliases: &[],
        about: "open the model's editable transcript in $EDITOR",
        argument: None,
        submit: true,
    },
    Command {
        name: "/copy",
        aliases: &[],
        about: "copy the model's last reply (/copy N, /copy code)",
        argument: Some("N|code"),
        submit: true,
    },
    Command {
        name: "/mcp",
        aliases: &[],
        about: "your MCP servers and their tools",
        argument: Some("NAME"),
        submit: true,
    },
    Command {
        name: "/thinking",
        aliases: &[],
        about: "reasoning summaries: titles, full or off",
        argument: Some("MODE"),
        submit: true,
    },
    Command {
        name: "/theme",
        aliases: &[],
        about: "dark or light colours, or auto (the terminal's)",
        argument: Some("THEME"),
        submit: true,
    },
    Command {
        name: "/vim",
        aliases: &[],
        about: "vim keys in the input, or back to the usual ones",
        argument: Some("on|off"),
        submit: true,
    },
    Command {
        name: "/mouse",
        aliases: &[],
        about: "turn mouse capture off or back on",
        argument: Some("on|off"),
        submit: true,
    },
    Command {
        name: "/login",
        aliases: &[],
        about: "sign in with ChatGPT, or save an API key (/login SERVICE)",
        argument: Some("SERVICE"),
        submit: true,
    },
    Command {
        name: "/logout",
        aliases: &[],
        about: "remove the ChatGPT sign-in or a saved API key",
        argument: Some("SERVICE"),
        submit: true,
    },
    Command {
        name: "/diff",
        aliases: &[],
        about: "file changes since your last message (/diff all, /diff PATH)",
        argument: Some("PATH"),
        submit: true,
    },
    Command {
        name: "/undo",
        aliases: &[],
        about: "put the files back as they were before your last message",
        argument: Some("confirm"),
        submit: true,
    },
    Command {
        name: "/rewind",
        aliases: &[],
        about: "go back to before one of your messages (/rewind N [code|both])",
        argument: Some("N"),
        submit: true,
    },
];

/// What the prompt loop has to do after a command.
pub enum Outcome {
    Continue,
    Quit,
    NewSession,
    ForkSession,
    Resume(PathBuf),
    Login {
        service: String,
        key_env: Option<String>,
        make_default: bool,
    },
    Logout {
        service: String,
        key_env: Option<String>,
    },
    Vim(bool),
    Mouse(bool),
    /// Put this text back into the input (an unknown command was not sent to the model).
    Draft(String),
}

/// Handle one submitted line. `config` is the session's effective config map, which `/model` and
/// `/effort` change for this run; the other commands only read the profile and the session.
pub async fn dispatch(
    home: &Path,
    cwd: &Path,
    dir: &Path,
    config: &mut Map<String, Value>,
    text: &str,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let trimmed = text.trim();
    let (cmd, arg) = match trimmed.split_once(char::is_whitespace) {
        Some((cmd, arg)) => (cmd, arg.trim()),
        None => (trimmed, ""),
    };
    let writing = matches!(cmd, "/context" | "/undo")
        || !arg.is_empty() && matches!(cmd, "/rename" | "/model" | "/effort" | "/rewind");
    let _lock = if writing {
        match session_lock::acquire(&dir.join(".state")) {
            Ok(lock) => Some(lock),
            Err(error @ session_lock::Error::Busy) => {
                eprintln!("{error}");
                return Ok(Outcome::Continue);
            }
            Err(error) => return Err(error.into()),
        }
    } else {
        None
    };
    match cmd {
        "/quit" | "/exit" => Ok(Outcome::Quit),
        "/help" => {
            println!("{}", help());
            Ok(Outcome::Continue)
        }
        "/new" | "/clear" => Ok(Outcome::NewSession),
        "/fork" | "/branch" => Ok(Outcome::ForkSession),
        "/resume" => resume(home, cwd, arg),
        "/rename" => {
            if arg.is_empty() {
                println!("Usage: /rename <title>");
            } else {
                crate::title::rename(dir, arg)?;
                println!("Renamed: {arg}");
            }
            Ok(Outcome::Continue)
        }
        "/status" => {
            status(home, cwd, dir, config);
            Ok(Outcome::Continue)
        }
        "/usage" => {
            usage(dir);
            Ok(Outcome::Continue)
        }
        "/export" => {
            export(cwd, dir, arg);
            Ok(Outcome::Continue)
        }
        "/skills" => {
            skills(home, cwd, config).await;
            Ok(Outcome::Continue)
        }
        "/model" => {
            model(home, dir, config, arg, _lock.as_ref());
            Ok(Outcome::Continue)
        }
        "/effort" => {
            effort(home, dir, config, arg);
            Ok(Outcome::Continue)
        }
        "/context" => {
            edit_context(dir);
            Ok(Outcome::Continue)
        }
        "/copy" => {
            copy(dir, arg);
            Ok(Outcome::Continue)
        }
        "/mcp" => {
            mcp(home, arg);
            Ok(Outcome::Continue)
        }
        "/thinking" => {
            thinking(home, arg);
            Ok(Outcome::Continue)
        }
        "/theme" => {
            theme(home, arg);
            Ok(Outcome::Continue)
        }
        "/vim" => vim(home, arg),
        "/mouse" => mouse(home, arg),
        "/login" => login(arg),
        "/logout" => logout(arg),
        "/diff" => {
            diff(home, dir, config, arg);
            Ok(Outcome::Continue)
        }
        "/undo" => {
            undo(home, dir, config, arg);
            Ok(Outcome::Continue)
        }
        "/rewind" => rewind(home, dir, config, arg),
        other => {
            println!("No command {other}. /help lists them; a space first sends it to the model.");
            Ok(Outcome::Draft(other.to_owned()))
        }
    }
}

/// The `/` menu: matching commands before the first space, with their descriptions.
pub struct SlashCompleter;

impl Completer for SlashCompleter {
    fn completions(&self, text_before_cursor: &str) -> Vec<Completion> {
        if !text_before_cursor.starts_with('/') || text_before_cursor.contains(char::is_whitespace)
        {
            return Vec::new();
        }
        COMMANDS
            .iter()
            .filter(|command| command.name.starts_with(text_before_cursor))
            .map(|command| {
                Completion::new(command.name)
                    .label(command.name)
                    .description(command.about)
                    .submit(command.submit)
            })
            .collect()
    }
}

pub fn help() -> String {
    let mut text = String::from("Commands\n");
    for command in COMMANDS {
        match &command.aliases {
            aliases if !aliases.is_empty() => text.push_str(&format!(
                "  {} ({})  {}\n",
                command.name,
                aliases.join(", "),
                command.about
            )),
            _ => text.push_str(&format!("  {}  {}\n", command.name, command.about)),
        }
    }
    text.push_str("Keys\n");
    text.push_str(
        "  Enter send · Alt+Enter new line · ↑↓ history · Ctrl-R search history · Tab completes a \
         command\n  Ctrl-C clear the input or stop the model · Ctrl-D exit · Esc Esc rewind or clear\n",
    );
    text.push_str(
        "  Vim mode: Esc for normal mode, i/a/A to type again, h/l/x/0/$ to edit; /vim turns it off.\n",
    );
    text
}

fn model(
    home: &Path,
    dir: &Path,
    config: &mut Map<String, Value>,
    arg: &str,
    lock: Option<&session_lock::SessionLock>,
) {
    let current = config
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if arg.is_empty() {
        println!("Model: {current}");
        println!("Switch with /model NAME.");
        return;
    }
    let Some(lock) = lock else {
        eprintln!("Not switched: the session lock is not held.");
        return;
    };
    match model_switch::switch_model(home, dir, arg, lock) {
        Ok(_) => {
            if let Ok(next) = config::load_config(dir) {
                *config = next;
            }
            if let Err(error) = settings::set(home, "model", json!(arg)) {
                eprintln!("Not saved as a default: {error}");
            }
            println!("Model: {arg}");
        }
        Err(error) => println!("{error}"),
    }
}

fn effort(home: &Path, dir: &Path, config: &mut Map<String, Value>, arg: &str) {
    let current = config
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if arg.is_empty() {
        println!("Reasoning effort: {current}");
        println!("Set it with /effort LEVEL ({}).", EFFORTS.join(", "));
        return;
    }
    if !EFFORTS.contains(&arg) {
        println!("effort must be one of {}", EFFORTS.join(", "));
        return;
    }
    config.insert("reasoning_effort".to_owned(), json!(arg));
    save_session_key(dir, "reasoning_effort", &json!(arg));
    if let Err(error) = settings::set(home, "reasoning_effort", json!(arg)) {
        eprintln!("Not saved as a default: {error}");
    }
    println!("Reasoning effort: {arg}");
}

fn login(arg: &str) -> Result<Outcome, Box<dyn std::error::Error>> {
    if arg.is_empty() {
        println!(
            "Sign in with /login chatgpt or /login copilot, or save a key: /login openai, /login anthropic, \
             or another service from `freehand login --help`. Add --default to make it the provider \
             of new sessions."
        );
        return Ok(Outcome::Continue);
    }
    let mut service = "chatgpt".to_owned();
    let mut key_env = None;
    let mut make_default = false;
    let mut parts = arg.split_whitespace();
    while let Some(part) = parts.next() {
        match part {
            "--default" => make_default = true,
            "--key-env" => key_env = parts.next().map(str::to_owned),
            other if !other.starts_with('-') && service == "chatgpt" => {
                service = other.to_owned();
            }
            _ => {}
        }
    }
    Ok(Outcome::Login {
        service,
        key_env,
        make_default,
    })
}

fn logout(arg: &str) -> Result<Outcome, Box<dyn std::error::Error>> {
    let mut service = "chatgpt".to_owned();
    let mut key_env = None;
    let mut parts = arg.split_whitespace();
    while let Some(part) = parts.next() {
        match part {
            "--key-env" => key_env = parts.next().map(str::to_owned),
            other if !other.starts_with('-') && service == "chatgpt" => {
                service = other.to_owned();
            }
            _ => {}
        }
    }
    Ok(Outcome::Logout { service, key_env })
}

/// Open the session's provider transcript in the person's editor and say whether it changed; the
/// next message reads it, as the legacy `/context` did.
fn edit_context(dir: &Path) {
    let path = dir.join("transcript.json");
    let before = fs::read(&path).ok();
    let editor = std::env::var("VISUAL")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            std::env::var("EDITOR")
                .ok()
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| "vi".to_owned());
    let mut parts = shell_words(&editor);
    let program = if parts.is_empty() {
        "vi".to_owned()
    } else {
        parts.remove(0)
    };
    match Process::new(program).args(parts).arg(&path).status() {
        Ok(_) if fs::read(&path).ok() == before => println!("The context is unchanged."),
        Ok(_) => println!(
            "Your edits are sent with the next message (an invalid edit is reported and ignored)."
        ),
        Err(error) => println!("The context editor failed: {error}"),
    }
}

/// Split `$VISUAL`/`$EDITOR` as a shell would: quoted arguments with spaces stay one argument and
/// backslashes escape the next character. No expansion, which is what the legacy `shlex.split` did.
fn shell_words(raw: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped {
            word.push(ch);
            escaped = false;
            continue;
        }
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => word.push(ch),
            None => match ch {
                '\\' => escaped = true,
                '\'' | '"' => quote = Some(ch),
                ch if ch.is_whitespace() => {
                    if !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                }
                ch => word.push(ch),
            },
        }
    }
    if escaped {
        word.push('\\');
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn copy(dir: &Path, arg: &str) {
    let mut what = arg.split_whitespace();
    let kind = what.next().unwrap_or_default();
    let code = kind == "code";
    let block = if code {
        what.next().map(str::to_owned)
    } else {
        None
    };
    let nth = if code { "1" } else { kind };
    if !nth.is_empty() && !nth.chars().all(|character| character.is_ascii_digit()) {
        println!("Use /copy, /copy N (the Nth reply from the end) or /copy code.");
        return;
    }
    let n: usize = nth.parse().unwrap_or(1);
    let replies = replies(dir);
    if replies.is_empty() {
        println!("No reply to copy yet.");
        return;
    }
    if n == 0 || n > replies.len() {
        println!(
            "There {} {} {} to copy from.",
            if replies.len() == 1 { "is" } else { "are" },
            replies.len(),
            if replies.len() == 1 {
                "reply"
            } else {
                "replies"
            }
        );
        return;
    }
    let mut which = if n == 1 {
        "last reply".to_owned()
    } else {
        format!("reply {n} from the end")
    };
    let mut text = replies[replies.len() - n].clone();
    if code {
        let blocks = code_blocks(&text);
        if blocks.is_empty() {
            println!("No code block in the model's {which}.");
            return;
        }
        let pick = if blocks.len() > 1 && block.is_none() {
            let rows: Vec<_> = blocks
                .iter()
                .map(|block| {
                    (
                        block.lines().next().unwrap_or_default().to_owned(),
                        format!("{} lines", block.lines().count()),
                    )
                })
                .collect();
            match crate::tui::input::choose("Copy which code block?", &rows) {
                Ok(Some(pick)) => pick,
                Ok(None) => return,
                Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                    print_blocks(&blocks);
                    return;
                }
                Err(error) => {
                    println!("Could not open the code block picker: {error}");
                    return;
                }
            }
        } else {
            let pick = block.as_deref().unwrap_or("1");
            if !pick.chars().all(|character| character.is_ascii_digit()) {
                println!("Use /copy code NUMBER.");
                return;
            }
            let pick: usize = pick.parse().unwrap_or(1);
            if pick == 0 || pick > blocks.len() {
                println!("There is no code block {pick} in the model's {which}.");
                return;
            }
            pick - 1
        };
        text = blocks[pick].clone();
        which = format!("code block from the {which}");
    }
    match crate::tui::screen::copy_to_clipboard(&text) {
        Ok(()) => println!(
            "Copied the model's {which} ({} characters).",
            text.chars().count()
        ),
        Err(error) => println!("Could not copy: {error}"),
    }
}

/// The non-tty fallback for a multi-block reply: no arrow picker is available, so name the rows.
fn print_blocks(blocks: &[String]) {
    println!("Copy which code block?");
    for (index, block) in blocks.iter().enumerate() {
        let first = block.lines().next().unwrap_or_default();
        println!(
            "  {}. {} ({} lines)",
            index + 1,
            first,
            block.lines().count()
        );
    }
    println!("Use /copy code NUMBER.");
}

/// What the model said, oldest first: the provider transcript for a native session, the journal
/// for a session written by the Python interface.
fn replies(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    if dir.join("log").join("journal.jsonl").is_file() {
        for entry in history::timeline(dir) {
            match entry {
                Entry::Assistant { text, .. } | Entry::Finish { summary: text, .. }
                    if !text.trim().is_empty() =>
                {
                    found.push(text);
                }
                _ => {}
            }
        }
        return found;
    }
    let items = fs::read(dir.join("transcript.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value.get("items").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    for item in items {
        if item.get("role").and_then(Value::as_str) == Some("assistant") {
            let text = item_text(&item);
            if !text.trim().is_empty() {
                found.push(text);
            }
        }
    }
    found
}

fn code_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let fence = line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~");
        match &mut current {
            None if fence => current = Some(String::new()),
            Some(block) if fence => {
                blocks.push(block.trim_end().to_owned());
                current = None;
            }
            Some(block) => {
                block.push_str(line);
                block.push('\n');
            }
            None => {}
        }
    }
    blocks
}

fn mcp(home: &Path, arg: &str) {
    let known = mcp::servers(&settings::load(home));
    if known.is_empty() {
        println!(
            "No MCP servers. Add one from a shell: `freehand mcp add NAME -- COMMAND [ARGS...]` or \
             `freehand mcp add NAME --url URL`."
        );
        return;
    }
    let names = known.keys().cloned().collect::<Vec<_>>();
    if arg.is_empty() {
        for (name, spec) in &known {
            let description = spec.as_object().map(mcp::describe).unwrap_or_default();
            println!("{name}  {description}");
        }
        println!("Ask one for its tools with /mcp NAME.");
        return;
    }
    let Some(spec) = known.get(arg).and_then(Value::as_object) else {
        println!(
            "No MCP server is called {arg:?}; there are: {}.",
            names.join(", ")
        );
        return;
    };
    let timeout = Duration::from_secs(30);
    let tools = if spec
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(|url| !url.is_empty())
    {
        Http::new(spec, timeout)
            .and_then(|http| Client::connect(http, timeout))
            .and_then(|mut client| client.tools())
            .map_err(|error| error.to_string())
    } else if spec
        .get("persistent")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        PersistentClient::connect(arg, spec, timeout)
            .and_then(|client| client.tools())
            .map_err(|error| error.to_string())
    } else {
        Client::spawn(spec, timeout)
            .and_then(|mut client| client.tools())
            .map_err(|error| error.to_string())
    };
    match tools {
        Ok(tools) => {
            println!(
                "{arg} · {} · {} tool{}",
                mcp::describe(spec),
                tools.len(),
                if tools.len() == 1 { "" } else { "s" }
            );
            for tool in tools {
                let name = tool.get("name").and_then(Value::as_str).unwrap_or("?");
                let description = tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .lines()
                    .next()
                    .unwrap_or_default();
                if description.is_empty() {
                    println!("  {name}");
                } else {
                    println!("  {name}  {description}");
                }
            }
        }
        Err(error) => println!("{arg}: {error}"),
    }
}

fn thinking(home: &Path, arg: &str) {
    let current = settings::load(home)
        .get("show_thinking")
        .and_then(Value::as_str)
        .unwrap_or("titles")
        .to_owned();
    if arg.is_empty() {
        println!("Reasoning summaries: {current}");
        println!("Use /thinking titles, /thinking full or /thinking off.");
        return;
    }
    if !THINKING.contains(&arg) {
        println!("use one of: {}", THINKING.join(", "));
        return;
    }
    if let Err(error) = settings::set(home, "show_thinking", json!(arg)) {
        eprintln!("Not saved as a default: {error}");
    }
    println!("Reasoning summaries: {arg} (the full text is always kept in the transcript)");
}

fn theme(home: &Path, arg: &str) {
    let current = settings::load(home)
        .get("theme")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_owned();
    if arg.is_empty() {
        println!("Theme: {current}");
        println!("Use /theme auto, /theme dark or /theme light.");
        return;
    }
    if !THEMES.contains(&arg) {
        println!("/theme takes one of: {}", THEMES.join(", "));
        return;
    }
    if arg == "auto" {
        render::remember_theme(&current);
    }
    if let Err(error) = settings::set(home, "theme", json!(arg)) {
        eprintln!("Not saved as a default: {error}");
    }
    if arg == "auto" {
        render::refresh_auto(home);
    }
    println!("Theme: {arg}");
}

fn vim(home: &Path, arg: &str) -> Result<Outcome, Box<dyn std::error::Error>> {
    let current = settings::load(home)
        .get("editor_mode")
        .and_then(Value::as_str)
        .is_some_and(|mode| mode == "vim");
    let on = match arg {
        "on" => true,
        "off" => false,
        "" => !current,
        _ => {
            println!("Use /vim, /vim on or /vim off.");
            return Ok(Outcome::Continue);
        }
    };
    if let Err(error) = settings::set(home, "editor_mode", json!(if on { "vim" } else { "emacs" }))
    {
        eprintln!("Not saved as a default: {error}");
    }
    println!(
        "{}",
        if on {
            "Vim keys in the input: Esc for normal mode (Esc there stops the model), i to type again. \
             /vim turns them off."
        } else {
            "The usual keys in the input again."
        }
    );
    Ok(Outcome::Vim(on))
}

fn mouse(home: &Path, arg: &str) -> Result<Outcome, Box<dyn std::error::Error>> {
    let current = settings::load(home)
        .get("mouse")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let on = match arg {
        "on" => true,
        "off" => false,
        "" => !current,
        _ => {
            println!("Use /mouse, /mouse on or /mouse off.");
            return Ok(Outcome::Continue);
        }
    };
    if let Err(error) = settings::set(home, "mouse", json!(on)) {
        eprintln!("Not saved as a default: {error}");
    }
    println!(
        "{}",
        if on {
            "Mouse on: the wheel scrolls the conversation and a drag copies (Option-drag selects as the \
             terminal does). /mouse turns it off."
        } else {
            "Mouse off: select and copy as the terminal does; PgUp and PgDn scroll. /mouse turns it on."
        }
    );
    Ok(Outcome::Mouse(on))
}

/// The checkpoint label: the first line of the person's message, at most 80 characters.
pub fn label(text: &str) -> String {
    text.lines().next().unwrap_or("").chars().take(80).collect()
}

/// The numbered message list Esc Esc and `/rewind` show.
pub fn rewind_list(dir: &Path) -> String {
    let records = session_start::messages(dir);
    if records.is_empty() {
        return "Nothing to rewind yet.".to_owned();
    }
    let mut text = String::from("Rewind\n");
    for (index, record) in records.iter().enumerate() {
        let message = record.get("text").and_then(Value::as_str).unwrap_or("");
        text.push_str(&format!("  {}. {}\n", index + 1, first_line(message)));
    }
    text.push_str("Type /rewind N (conversation), /rewind N code or /rewind N both.");
    text
}

fn snapshots(home: &Path, dir: &Path, config: &Map<String, Value>) -> Snapshots {
    let workdir = config
        .get("workdir")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.to_path_buf());
    Snapshots::new(home, dir, &workdir)
}

fn diff(home: &Path, dir: &Path, config: &Map<String, Value>, arg: &str) {
    let snapshots = snapshots(home, dir, config);
    if let Some(reason) = snapshots.disabled() {
        println!("{reason}");
        return;
    }
    let entries = snapshots.entries();
    let Some(last) = entries.last() else {
        println!("Nothing to compare with yet: the files are recorded when you send a message.");
        return;
    };
    let every = arg == "all" || arg.starts_with("all ");
    let path = if every {
        arg.strip_prefix("all").unwrap_or_default().trim()
    } else {
        arg
    };
    let base = if every { &entries[0] } else { last };
    let since = format!(
        "since {}“{}”",
        if every {
            "your first message "
        } else {
            "your last message "
        },
        base.label
    );
    match snapshots.diff(&base.commit, None, 400_000, path) {
        Ok(diff) if diff.files.is_empty() => println!("No file changes {since}."),
        Ok(diff) => {
            println!(
                "{} file{} changed {since}:",
                diff.files.len(),
                if diff.files.len() == 1 { "" } else { "s" }
            );
            for file in &diff.files {
                println!(
                    "  {} {} +{} -{}",
                    file.status, file.path, file.added, file.deleted
                );
            }
            if !diff.patch.is_empty() {
                println!();
                let mut lines = diff.patch.lines();
                for line in lines.by_ref().take(400) {
                    println!("{line}");
                }
                if diff.cut || lines.next().is_some() {
                    println!("… the diff is longer; /diff PATH narrows it.");
                }
            }
        }
        Err(error) => println!("Could not compare the files: {error}"),
    }
}

fn undo(home: &Path, dir: &Path, config: &Map<String, Value>, arg: &str) {
    let snapshots = snapshots(home, dir, config);
    if let Some(reason) = snapshots.disabled() {
        println!("{reason}");
        return;
    }
    let entries = snapshots.entries();
    let Some(last) = entries.last().cloned() else {
        println!("Nothing to undo in this session.");
        return;
    };
    let changes = snapshots.changes_since(&last.commit).unwrap_or_default();
    if changes.is_empty() {
        let _ = snapshots.save(&entries[..entries.len() - 1]);
        println!(
            "No file changes since before “{}”. /undo again to go further back.",
            last.label
        );
        return;
    }
    if arg != "confirm" {
        println!(
            "Restore the files to how they were before “{}”:",
            last.label
        );
        for (status, path) in changes.iter().take(30) {
            println!("  {status} {path}");
        }
        if changes.len() > 30 {
            println!("  … {} more", changes.len() - 30);
        }
        println!("Run /undo confirm to restore these files.");
        return;
    }
    match snapshots.undo(last.end.is_some()) {
        Ok(Some((entry, done))) => println!(
            "Undone: {} file{} restored (before “{}”).",
            done.len(),
            if done.len() == 1 { "" } else { "s" },
            entry.label
        ),
        Ok(None) => println!("Nothing to undo in this session."),
        Err(error) => println!("The files could not be restored: {error}"),
    }
}

fn rewind(
    home: &Path,
    dir: &Path,
    config: &Map<String, Value>,
    arg: &str,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let records = session_start::messages(dir);
    if records.is_empty() {
        println!("Nothing to rewind yet.");
        return Ok(Outcome::Continue);
    }
    let mut parts = arg.split_whitespace();
    let Some(nth) = parts.next() else {
        println!("{}", rewind_list(dir));
        return Ok(Outcome::Continue);
    };
    let Ok(n) = nth.parse::<usize>() else {
        println!("Use /rewind, /rewind N, /rewind N code or /rewind N both.");
        return Ok(Outcome::Continue);
    };
    if n == 0 || n > records.len() {
        println!("There is no message {n} to rewind to.");
        return Ok(Outcome::Continue);
    }
    let what = parts.next().unwrap_or("conversation");
    if !matches!(what, "conversation" | "code" | "both") {
        println!("Use /rewind N (conversation), /rewind N code or /rewind N both.");
        return Ok(Outcome::Continue);
    }
    let record = &records[n - 1];
    let text = record
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let commit = record
        .get("commit")
        .and_then(Value::as_str)
        .filter(|commit| !commit.is_empty());
    let snapshots = snapshots(home, dir, config);
    let changes = commit
        .and_then(|commit| snapshots.changes_since(commit).ok())
        .unwrap_or_default();
    if matches!(what, "code" | "both") {
        if let Some(reason) = snapshots.disabled() {
            println!("{reason}");
            if what == "code" {
                return Ok(Outcome::Continue);
            }
        } else if changes.is_empty() {
            println!("The files have not changed since this message.");
            if what == "code" {
                return Ok(Outcome::Continue);
            }
        } else if let Some(commit) = commit {
            let require_end = snapshots
                .entries()
                .iter()
                .find(|entry| entry.commit == commit)
                .is_some_and(|entry| entry.end.is_some());
            match snapshots.restore_to(commit, require_end) {
                Ok(done) => println!(
                    "Rewound {} file{}.",
                    done.len(),
                    if done.len() == 1 { "" } else { "s" }
                ),
                Err(error) => {
                    println!("The files could not be restored: {error}");
                    if what == "code" {
                        return Ok(Outcome::Continue);
                    }
                }
            }
        }
    }
    if matches!(what, "conversation" | "both") {
        let cut = record.get("items").and_then(Value::as_u64).unwrap_or(0) as usize;
        let items = transcript::read_edit(dir)?
            .map(|transcript| transcript.items)
            .unwrap_or_default();
        let kept: Vec<_> = items.into_iter().take(cut).collect();
        transcript::save(dir, &kept, true)?;
        session_start::save_messages(dir, &records[..n - 1])?;
        history::JournalWriter::open(dir)?.record(json!({"kind": "rewind", "users": n - 1}))?;
        println!("Rewound to before “{}”.", first_line(&text));
        return Ok(Outcome::Draft(text));
    }
    Ok(Outcome::Continue)
}

fn first_line(text: &str) -> String {
    text.trim().lines().next().unwrap_or("").to_owned()
}

/// Write only the changed key into the session's config, keeping every other field.
fn save_session_key(dir: &Path, key: &str, value: &Value) {
    let path = dir.join("config.json");
    let mut config = match fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(config)) => config,
            _ => Map::new(),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(error) => {
            eprintln!("Session config not saved: {error}");
            return;
        }
    };
    config.insert(key.to_owned(), value.clone());
    let mut bytes = match serde_json::to_vec_pretty(&Value::Object(config)) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("Session config not saved: {error}");
            return;
        }
    };
    bytes.push(b'\n');
    if let Err(error) = fs::write(&path, bytes) {
        eprintln!("Session config not saved: {error}");
    }
}

fn status(home: &Path, cwd: &Path, dir: &Path, config: &Map<String, Value>) {
    let meta = read_meta(dir);
    let id = session_id(dir);
    let model = config
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("(unset)");
    let provider = config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES);
    let effort = config
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .unwrap_or("(unset)");
    let calls = integer(&meta, "model_calls");
    let context = meta
        .get("last_context_tokens")
        .and_then(Value::as_u64)
        .map_or_else(
            || "no request yet".to_owned(),
            |tokens| format!("{tokens} tokens"),
        );
    println!("Session {id}");
    println!("cwd: {}", cwd.display());
    println!("model: {model} · provider {provider} · effort {effort}");
    println!(
        "context: {context} · {calls} model call{} · in {} · out {}",
        if calls == 1 { "" } else { "s" },
        integer(&meta, "input_tokens"),
        integer(&meta, "output_tokens")
    );
    println!("credentials: {}", credential_source(home, config));
}

fn usage(dir: &Path) {
    let meta = read_meta(dir);
    let calls = integer(&meta, "model_calls");
    let input = integer(&meta, "input_tokens");
    let cached = integer(&meta, "cached_tokens");
    let output = integer(&meta, "output_tokens");
    let mut line = format!(
        "This session: {calls} model call{} · in {input}",
        if calls == 1 { "" } else { "s" }
    );
    if let Some(percent) = cached.saturating_mul(100).checked_div(input) {
        line.push_str(&format!(" ({}% cached)", percent.min(100)));
    }
    line.push_str(&format!(" · out {output}"));
    if meta
        .get("cost_known")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && let Some(cost) = meta.get("cost_usd").and_then(Value::as_f64)
    {
        line.push_str(&format!(" · ${cost:.2}"));
    }
    println!("{line}");
}

fn credential_source(home: &Path, config: &Map<String, Value>) -> String {
    let provider = config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES);
    let mode = config.get("auth").and_then(Value::as_str).unwrap_or("auto");
    let store = Store::new(home);
    if provider == config::COPILOT {
        return if mode == "none" {
            "none".to_owned()
        } else {
            copilot_status(copilot::available(), copilot::ready_at(home))
        };
    }
    if provider == config::RESPONSES && auth::plan_signs(config, &store) {
        return "ChatGPT plan sign-in".to_owned();
    }
    let env = config
        .get("api_key_env")
        .and_then(Value::as_str)
        .filter(|env| !env.is_empty())
        .or_else(|| {
            config::PROVIDERS
                .iter()
                .find(|spec| spec.name == provider)
                .map(|spec| spec.api_key_env)
        })
        .unwrap_or_default();
    if !env.is_empty() {
        if std::env::var(env)
            .ok()
            .is_some_and(|value| !value.is_empty())
        {
            return format!("environment {env}");
        }
        if store
            .api_keys()
            .unwrap_or_default()
            .get(env)
            .is_some_and(|value| !value.is_empty())
        {
            return format!("saved {env}");
        }
    }
    if mode == "none" {
        return "none".to_owned();
    }
    if provider == config::RESPONSES && store.has_login().unwrap_or(false) {
        return "ChatGPT sign-in saved (not used with this endpoint)".to_owned();
    }
    "none".to_owned()
}

fn copilot_status(available: bool, ready: bool) -> String {
    if !available {
        "GitHub Copilot runtime not installed".to_owned()
    } else if ready {
        "GitHub Copilot ready".to_owned()
    } else {
        "GitHub Copilot not signed in".to_owned()
    }
}

fn export(cwd: &Path, dir: &Path, arg: &str) {
    let id = session_id(dir);
    let target = if arg.is_empty() {
        cwd.join(format!("freehand-{id}.html"))
    } else {
        let raw = arg.strip_prefix("~/").map_or_else(
            || PathBuf::from(arg),
            |rest| {
                std::env::var_os("HOME")
                    .map_or_else(|| PathBuf::from(arg), |home| PathBuf::from(home).join(rest))
            },
        );
        if raw.is_absolute() {
            raw
        } else {
            cwd.join(raw)
        }
    };
    let markdown = target.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
    });
    let rendered = if markdown {
        history::export_markdown(dir)
    } else {
        html_export::export_html(dir)
    };
    match rendered {
        Ok(text) => match fs::write(&target, text) {
            Ok(()) => println!("Saved {}", target.display()),
            Err(error) => println!("Export failed: {error}"),
        },
        Err(error) => println!("Export failed: {error}"),
    }
}

fn item_text(item: &Value) -> String {
    match item.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect(),
        _ => String::new(),
    }
}

async fn skills(home: &Path, cwd: &Path, config: &Map<String, Value>) {
    let project = match Project::discover(cwd).await {
        Ok(project) => project,
        Err(_) => Project {
            cwd: std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf()),
            git_root: None,
        },
    };
    let include = config.get("project_instructions") != Some(&Value::Bool(false));
    let dirs = context::skill_dirs(home, &project, include);
    let found = context::skills(&dirs);
    if found.is_empty() {
        println!("No skills. A skill is a directory with a SKILL.md in:");
        for dir in dirs {
            println!("  {}", dir.display());
        }
        return;
    }
    for skill in found {
        println!("{}  {}", skill.name, skill.description);
    }
}

fn resume(home: &Path, cwd: &Path, arg: &str) -> Result<Outcome, Box<dyn std::error::Error>> {
    let found = sessions::for_cwd(home, cwd, true)?;
    if arg.is_empty() {
        if found.is_empty() {
            println!("No earlier session in this directory.");
        } else {
            for session in &found {
                println!(
                    "{}  {}",
                    session.id,
                    if session.title.is_empty() {
                        "(no title)"
                    } else {
                        &session.title
                    }
                );
            }
            println!("Resume with /resume <id>.");
        }
        return Ok(Outcome::Continue);
    }
    let matches: Vec<&sessions::Session> = found
        .iter()
        .filter(|session| session.id.starts_with(arg))
        .collect();
    match matches.as_slice() {
        [session] => Ok(Outcome::Resume(session.dir.clone())),
        [] => {
            println!("No earlier session matches {arg:?} in this directory.");
            Ok(Outcome::Continue)
        }
        _ => {
            println!("{arg:?} is ambiguous in this directory.");
            Ok(Outcome::Continue)
        }
    }
}

fn read_meta(dir: &Path) -> Map<String, Value> {
    fs::read(dir.join(".state").join("meta.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn integer(map: &Map<String, Value>, key: &str) -> u64 {
    map.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn session_id(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::input::{InputEditor, InputEvent, InputHistory, KeyCode, KeyPress, Modifiers};

    #[test]
    fn the_menu_filters_and_enter_runs_a_command_without_arguments() {
        let mut editor = InputEditor::new(InputHistory::in_memory());
        editor.set_completer(SlashCompleter);
        for character in "/sta".chars() {
            assert_eq!(
                editor.handle_key(KeyPress::new(KeyCode::Char(character), Modifiers::NONE)),
                InputEvent::None
            );
        }
        assert_eq!(editor.menu().len(), 1);
        assert_eq!(editor.menu()[0].insert, "/status");
        assert!(editor.menu()[0].submit);
        assert_eq!(
            editor.handle_key(KeyPress::new(KeyCode::Tab, Modifiers::NONE)),
            InputEvent::None
        );
        assert_eq!(editor.text(), "/status");
        assert_eq!(
            editor.handle_key(KeyPress::new(KeyCode::Enter, Modifiers::NONE)),
            InputEvent::Submit("/status".to_owned())
        );
    }

    #[test]
    fn the_slash_menu_stops_at_the_first_argument() {
        let completer = SlashCompleter;
        let statuses = completer.completions("/st");
        assert!(
            statuses
                .iter()
                .any(|completion| completion.insert == "/status" && completion.submit)
        );
        assert!(completer.completions("/status ").is_empty());
        assert!(completer.completions("hello").is_empty());
    }

    #[test]
    fn aliases_and_arguments_come_from_the_command_table() {
        assert!(
            COMMANDS
                .iter()
                .any(|command| command.name == "/quit" && command.aliases.contains(&"/exit"))
        );
        assert!(
            COMMANDS
                .iter()
                .any(|command| command.name == "/fork" && command.aliases.contains(&"/branch"))
        );
        assert!(
            COMMANDS
                .iter()
                .any(|command| command.name == "/model" && command.argument == Some("NAME"))
        );
    }

    #[test]
    fn credentials_follow_the_plan_signs_origin_gate() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("auth.json"),
            json!({
                "active": "fixture-user",
                "accounts": {"fixture-user": {
                    "refresh_token": "fixture-refresh-not-a-credential",
                    "plan_usage": true
                }}
            })
            .to_string(),
        )
        .unwrap();
        let official = json!({
            "provider": "openai-responses",
            "api_base": "https://api.openai.com/v1"
        });
        assert_eq!(
            credential_source(home.path(), official.as_object().unwrap()),
            "ChatGPT plan sign-in"
        );
        let gateway = json!({
            "provider": "openai-responses",
            "api_base": "https://gateway.example/v1"
        });
        assert_eq!(
            credential_source(home.path(), gateway.as_object().unwrap()),
            "ChatGPT sign-in saved (not used with this endpoint)"
        );

        fs::write(
            home.path().join("auth.json"),
            json!({"api_keys": {"OPENAI_API_KEY": "fixture-key-not-a-credential"}}).to_string(),
        )
        .unwrap();
        assert_eq!(
            credential_source(home.path(), gateway.as_object().unwrap()),
            "saved OPENAI_API_KEY"
        );
        assert!(
            !credential_source(home.path(), gateway.as_object().unwrap()).contains("fixture-key")
        );
    }

    #[test]
    fn copilot_status_is_readiness_not_credential_bytes() {
        assert_eq!(
            copilot_status(false, false),
            "GitHub Copilot runtime not installed"
        );
        assert_eq!(copilot_status(true, false), "GitHub Copilot not signed in");
        assert_eq!(copilot_status(true, true), "GitHub Copilot ready");
    }

    #[test]
    fn the_editor_command_is_split_like_a_shell() {
        assert_eq!(
            shell_words(r#""/tmp/my editor" --wait 'one two' three\ four"#),
            vec!["/tmp/my editor", "--wait", "one two", "three four"]
        );
    }

    #[test]
    fn help_names_the_supported_commands_and_keys() {
        let help = help();
        assert!(help.contains("/status"));
        assert!(help.contains("/model"));
        assert!(help.contains("/vim"));
        assert!(help.contains("/mouse"));
        assert!(help.contains("Ctrl-R"));
        assert!(help.contains("/diff"));
    }
}
