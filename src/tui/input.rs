//! The terminal input surface: a multiline message box with saved history, completion candidates
//! and the key meanings the original prompt_toolkit interface taught.
//!
//! The editor is a state machine with no terminal in it: [`InputEditor::handle_key`] returns one
//! [`InputEvent`] and the caller draws [`InputEditor::render`] wherever its screen wants the
//! prompt. [`run_terminal`] is the standalone frontend for a real tty (the probe binary and tests
//! use it); the runtime owns the event loop and calls the editor directly.
//!
//! Reused: `termwiz`'s input parser, which already decodes CSI-u, xterm modifyOtherKeys, alt-key
//! prefixes and bracketed paste from a real PTY. Its line editor is single-line and has no visible
//! completion menu or draft after cancel, so the editing state stays here. Port of
//! `InputArea`, `InputBuffer`, `ProjectHistory` and the key bindings in `freehand/tui.py` and
//! `freehand/inputs.py`.

use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::Local;
use termwiz::cell::unicode_column_width;
use termwiz::input::{
    InputEvent as TermInputEvent, InputParser, KeyCode as TermKeyCode, KeyEvent as TermKeyEvent,
    Modifiers as TermModifiers, MouseButtons as TermMouseButtons, MouseEvent as TermMouseEvent,
};

/// What an empty input starts with: the same mark as the original terminal screen.
pub const PROMPT: &str = "› ";
/// Two Esc presses closer than this clear the input (or ask for a rewind).
pub const ESC_WINDOW: Duration = Duration::from_secs(1);
/// Two Ctrl-C presses on an empty input closer than this quit.
pub const CTRL_C_WINDOW: Duration = Duration::from_millis(1500);
/// A second Ctrl-D while the model works is accepted only after this pause.
pub const CTRL_D_WINDOW: Duration = Duration::from_secs(3);

const CONTINUATION: &str = "  ";
const POLL_MS: i32 = 40;
const BACKGROUND_TIMEOUT: Duration = Duration::from_millis(200);

/// Bytes read by the bounded background probe that were not its answer: typeahead must reach the
/// editor rather than be swallowed by `/theme auto`.
static PENDING_INPUT: Mutex<VecDeque<u8>> = Mutex::new(VecDeque::new());

fn push_pending(bytes: &[u8]) {
    if let Ok(mut pending) = PENDING_INPUT.lock() {
        pending.extend(bytes);
    }
}

fn take_pending() -> Option<Vec<u8>> {
    PENDING_INPUT
        .lock()
        .ok()
        .and_then(|mut pending| (!pending.is_empty()).then(|| pending.drain(..).collect()))
}

/// Ask the terminal for its background on a real tty, bounded by [`BACKGROUND_TIMEOUT`]. `None`
/// means the terminal did not answer or the platform has no probe; the caller keeps its palette.
pub fn probe_background() -> Option<&'static str> {
    #[cfg(unix)]
    {
        unix::probe_background()
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// An inline arrow-key list: ↑/↓ or j/k move, Enter picks, Esc cancels. The picker saves and restores
/// the cursor and leaves no rows behind, so it can open under a command's output without owning the
/// conversation.
pub fn choose(title: &str, rows: &[(String, String)]) -> io::Result<Option<usize>> {
    if rows.is_empty() {
        return Ok(None);
    }
    #[cfg(unix)]
    {
        unix::choose(title, rows)
    }
    #[cfg(not(unix))]
    {
        let _ = (title, rows);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the terminal picker needs a unix terminal",
        ))
    }
}

/// Key modifiers, in the form the editor consumes. Deliberately independent of the terminal crate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        shift: false,
        control: false,
        alt: false,
    };
    pub const SHIFT: Self = Self {
        shift: true,
        control: false,
        alt: false,
    };
    pub const CONTROL: Self = Self {
        shift: false,
        control: true,
        alt: false,
    };
    pub const ALT: Self = Self {
        shift: false,
        control: false,
        alt: true,
    };

    pub const fn new(shift: bool, control: bool, alt: bool) -> Self {
        Self {
            shift,
            control,
            alt,
        }
    }
}

/// The mouse events the retained screen consumes; the line editor ignores them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Left { x: u16, y: u16 },
    Release,
    ScrollUp,
    ScrollDown,
}

/// One decoded key. `Paste` carries the whole bracketed paste so it is inserted at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyCode {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Delete,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Mouse(MouseAction),
    Paste(String),
    Resize { cols: u16, rows: u16 },
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyPress {
    pub code: KeyCode,
    pub modifiers: Modifiers,
}

impl KeyPress {
    pub fn new(code: KeyCode, modifiers: Modifiers) -> Self {
        Self { code, modifiers }
    }
}

/// What the caller has to act on. Everything else the editor keeps to itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputEvent {
    None,
    /// Enter: the message, exactly as typed. The buffer stays; the caller decides what comes next.
    Submit(String),
    /// Ctrl-C or Esc while the model works: stop the turn, keep the draft.
    Interrupt,
    /// Ctrl-C or Esc Esc on a typed message: cleared, not lost (it is now the newest history entry).
    Cancel,
    /// Esc Esc on an empty input: the original asked for the previous-message picker.
    Rewind,
    /// Ctrl-C twice on an empty input, Ctrl-D on an empty input, or end of input.
    Exit,
}

/// A completion candidate. `submit` means Enter on this candidate sends the message as well as
/// inserting it; the caller knows whether a command still needs an argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub insert: String,
    pub label: String,
    pub description: String,
    pub submit: bool,
}

impl Completion {
    pub fn new(insert: impl Into<String>) -> Self {
        let insert = insert.into();
        Self {
            label: insert.clone(),
            insert,
            description: String::new(),
            submit: false,
        }
    }

    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn submit(mut self, submit: bool) -> Self {
        self.submit = submit;
        self
    }
}

/// Where candidates come from. The caller owns the commands, files and their ranking; the editor
/// only asks about the text before the cursor and inserts what comes back.
pub trait Completer {
    fn completions(&self, text_before_cursor: &str) -> Vec<Completion>;
}

/// Saved messages, newest first. The on-disk format is projector history's: a comment line naming
/// the folder, then `+` lines, read back with this folder's messages first.
pub struct InputHistory {
    entries: Vec<String>,
    path: Option<PathBuf>,
    cwd: Option<String>,
}

impl InputHistory {
    pub fn in_memory() -> Self {
        Self {
            entries: Vec::new(),
            path: None,
            cwd: None,
        }
    }

    /// Load the shared history file. A missing file is empty history; an unreadable one is an error
    /// rather than a silent reset that the next append would follow.
    pub fn load(path: impl AsRef<Path>, cwd: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let cwd = cwd.as_ref().to_string_lossy().into_owned();
        let mut history = Self {
            entries: Vec::new(),
            path: Some(path.clone()),
            cwd: Some(cwd.clone()),
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(history),
            Err(error) => return Err(error),
        };
        history.entries = parse_history(&String::from_utf8_lossy(&bytes), &cwd);
        Ok(history)
    }

    /// Newest first: this folder's messages, then the rest.
    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Remember a sent message and append it to the file. Blank text and a repeat of the newest
    /// entry are not stored, as the original did.
    pub fn record(&mut self, text: &str) -> io::Result<()> {
        if text.trim().is_empty() || self.entries.first().map(String::as_str) == Some(text) {
            return Ok(());
        }
        if let Some(path) = &self.path {
            let mut file = OpenOptions::new().create(true).append(true).open(path)?;
            let cwd = self.cwd.as_deref().unwrap_or("");
            let stamp = Local::now().format("%Y-%m-%d %H:%M:%S%.6f");
            writeln!(file, "\n# {stamp} · {cwd}")?;
            for line in text.split('\n') {
                writeln!(file, "+{line}")?;
            }
        }
        self.entries.insert(0, text.to_owned());
        Ok(())
    }
}

impl Default for InputHistory {
    fn default() -> Self {
        Self::in_memory()
    }
}

fn parse_history(text: &str, cwd: &str) -> Vec<String> {
    let mut here = Vec::new();
    let mut elsewhere = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut folder = String::new();

    fn flush(
        lines: &mut Vec<String>,
        folder: &str,
        cwd: &str,
        here: &mut Vec<String>,
        elsewhere: &mut Vec<String>,
    ) {
        if lines.is_empty() {
            return;
        }
        let entry = lines.join("\n");
        if folder == cwd {
            here.push(entry);
        } else {
            elsewhere.push(entry);
        }
        lines.clear();
    }

    for line in text.split_terminator('\n') {
        if let Some(rest) = line.strip_prefix('+') {
            lines.push(rest.to_owned());
            continue;
        }
        flush(&mut lines, &folder, cwd, &mut here, &mut elsewhere);
        folder = line
            .strip_prefix("# ")
            .and_then(|rest| rest.rsplit_once(" · "))
            .map(|(_, where_)| where_.trim().to_owned())
            .unwrap_or_default();
    }
    flush(&mut lines, &folder, cwd, &mut here, &mut elsewhere);

    here.reverse();
    elsewhere.reverse();
    here.extend(elsewhere);
    here
}

struct SearchState {
    query: String,
    index: Option<usize>,
    draft: String,
}

/// The editor state. It owns no terminal and performs no I/O beyond appending to the history file.
pub struct InputEditor {
    text: Vec<char>,
    cursor: usize,
    prompt: String,
    history: InputHistory,
    history_pos: Option<usize>,
    history_draft: Option<String>,
    completer: Option<Box<dyn Completer>>,
    menu: Vec<Completion>,
    menu_at: usize,
    menu_closed: bool,
    search: Option<SearchState>,
    busy: bool,
    vim: bool,
    vim_normal: bool,
    mouse: bool,
    last_ctrl_c: Option<Instant>,
    last_esc: Option<Instant>,
    last_ctrl_d: Option<Instant>,
    status: Option<String>,
    status_until: Option<Instant>,
    storage_error: Option<String>,
}

impl InputEditor {
    pub fn new(history: InputHistory) -> Self {
        Self {
            text: Vec::new(),
            cursor: 0,
            prompt: PROMPT.to_owned(),
            history,
            history_pos: None,
            history_draft: None,
            completer: None,
            menu: Vec::new(),
            menu_at: 0,
            menu_closed: false,
            search: None,
            busy: false,
            vim: false,
            vim_normal: false,
            mouse: true,
            last_ctrl_c: None,
            last_esc: None,
            last_ctrl_d: None,
            status: None,
            status_until: None,
            storage_error: None,
        }
    }

    pub fn with_completer(mut self, completer: impl Completer + 'static) -> Self {
        self.completer = Some(Box::new(completer));
        self
    }

    pub fn set_completer(&mut self, completer: impl Completer + 'static) {
        self.completer = Some(Box::new(completer));
        self.refresh_menu();
    }

    pub fn set_prompt(&mut self, prompt: impl Into<String>) {
        self.prompt = prompt.into();
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn vim(&self) -> bool {
        self.vim
    }

    /// Turn vi keys on or off. Turning them on starts in insert mode, as `/vim` does in the legacy
    /// interface; turning them off returns every key to its usual meaning.
    pub fn set_vim(&mut self, on: bool) {
        self.vim = on;
        self.vim_normal = false;
    }

    pub fn vim_normal(&self) -> bool {
        self.vim && self.vim_normal
    }

    /// Whether terminal mouse reporting is captured for the next input read.
    pub fn mouse(&self) -> bool {
        self.mouse
    }

    pub fn set_mouse(&mut self, on: bool) {
        self.mouse = on;
    }

    /// Whether the model is working. Ctrl-C and Esc interrupt it instead of clearing the draft, and
    /// Ctrl-D asks before it quits.
    pub fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
        if !busy {
            self.last_ctrl_d = None;
        }
    }

    pub fn text(&self) -> String {
        self.text.iter().collect()
    }

    /// Cursor position in characters, not bytes.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn history(&self) -> &InputHistory {
        &self.history
    }

    pub fn menu(&self) -> &[Completion] {
        &self.menu
    }

    pub fn menu_index(&self) -> usize {
        self.menu_at
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn take_storage_error(&mut self) -> Option<String> {
        self.storage_error.take()
    }

    /// Put text in the input as a new draft, cursor at its end. This is the prefill a picker or a
    /// returned message leaves for the next read.
    pub fn set_draft(&mut self, text: &str) {
        self.search = None;
        self.history_pos = None;
        self.history_draft = None;
        self.vim_normal = false;
        self.text = text.chars().collect();
        self.cursor = self.text.len();
        self.after_edit();
    }

    /// Put text before what is being typed, separated by a blank line when there is typing. The
    /// original used this to return queued messages after a stopped turn.
    pub fn prepend_draft(&mut self, text: &str) {
        let typed = self.text();
        let joined = if typed.trim().is_empty() {
            text.to_owned()
        } else {
            format!("{text}\n\n{typed}")
        };
        let cursor = text.chars().count();
        self.text = joined.chars().collect();
        self.cursor = cursor;
        self.search = None;
        self.history_pos = None;
        self.history_draft = None;
        self.after_edit();
    }

    pub fn handle_key(&mut self, key: KeyPress) -> InputEvent {
        self.handle_key_at(key, Instant::now())
    }

    /// The deterministic form used by tests and by an event loop with its own clock.
    pub fn handle_key_at(&mut self, key: KeyPress, now: Instant) -> InputEvent {
        self.expire_status(now);
        if self.search.is_some() {
            return self.key_in_search(key, now);
        }
        if self.vim {
            if self.vim_normal {
                return self.vim_key(key, now);
            }
            if matches!(key.code, KeyCode::Esc) {
                self.menu_closed = true;
                self.menu.clear();
                self.vim_normal = true;
                self.last_esc = None;
                return InputEvent::None;
            }
        }

        let code = key.code.clone();
        let modifiers = key.modifiers;
        match code {
            KeyCode::Unknown | KeyCode::Resize { .. } => return InputEvent::None,
            KeyCode::Paste(text) => {
                let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                self.insert_text(&normalized);
                return InputEvent::None;
            }
            KeyCode::Char(c) if modifiers.control => return self.control(c, now),
            KeyCode::Char(c) if modifiers.alt => {
                self.alt(c);
                return InputEvent::None;
            }
            KeyCode::Char(c) => {
                self.insert_char(c);
                return InputEvent::None;
            }
            _ => {}
        }

        match code {
            KeyCode::Enter if modifiers.shift || modifiers.alt || modifiers.control => {
                self.insert_newline();
                InputEvent::None
            }
            KeyCode::Enter => {
                if self.menu_open() {
                    let submit = self.menu[self.menu_at].submit;
                    self.accept_menu();
                    if submit {
                        return self.submit();
                    }
                    return InputEvent::None;
                }
                if self.cursor > 0 && self.text[self.cursor - 1] == '\\' {
                    self.text.remove(self.cursor - 1);
                    self.cursor -= 1;
                    self.insert_newline();
                    return InputEvent::None;
                }
                self.submit()
            }
            KeyCode::Tab => {
                if self.menu_open() {
                    self.accept_menu();
                }
                InputEvent::None
            }
            KeyCode::Backspace => {
                self.backspace();
                InputEvent::None
            }
            KeyCode::Delete => {
                self.delete_forward();
                InputEvent::None
            }
            KeyCode::Esc => self.escape(now),
            KeyCode::Up => self.up(now),
            KeyCode::Down => self.down(),
            KeyCode::Left if modifiers.control || modifiers.alt => {
                self.cursor = self.previous_word();
                InputEvent::None
            }
            KeyCode::Right if modifiers.control || modifiers.alt => {
                self.cursor = self.next_word();
                InputEvent::None
            }
            KeyCode::Left => {
                self.move_left();
                InputEvent::None
            }
            KeyCode::Right => {
                self.move_right();
                InputEvent::None
            }
            KeyCode::Home => {
                self.cursor = self.line_start();
                InputEvent::None
            }
            KeyCode::End => {
                self.cursor = self.line_end();
                InputEvent::None
            }
            KeyCode::PageUp | KeyCode::PageDown | KeyCode::Insert => InputEvent::None,
            _ => InputEvent::None,
        }
    }

    /// The vi normal-mode keys. Esc here keeps its usual meaning: the first press offers the
    /// rewind/clear hint, the second acts, and a working model is interrupted at once.
    fn vim_key(&mut self, key: KeyPress, now: Instant) -> InputEvent {
        let code = key.code.clone();
        if let KeyCode::Char(c) = code
            && key.modifiers.control
        {
            return self.control(c, now);
        }
        match code {
            KeyCode::Esc => self.escape(now),
            KeyCode::Enter => {
                if self.menu_open() {
                    let submit = self.menu[self.menu_at].submit;
                    self.accept_menu();
                    if submit {
                        return self.submit();
                    }
                    return InputEvent::None;
                }
                self.submit()
            }
            KeyCode::Up => {
                if self.line_count() > 1 {
                    self.move_vertical(-1);
                }
                InputEvent::None
            }
            KeyCode::Down => {
                if self.line_count() > 1 {
                    self.move_vertical(1);
                }
                InputEvent::None
            }
            KeyCode::Left => {
                self.move_left();
                InputEvent::None
            }
            KeyCode::Right => {
                self.move_right();
                InputEvent::None
            }
            KeyCode::Home => {
                self.cursor = self.line_start();
                InputEvent::None
            }
            KeyCode::End => {
                self.cursor = self.line_end();
                InputEvent::None
            }
            KeyCode::Backspace => {
                self.move_left();
                InputEvent::None
            }
            KeyCode::Delete => {
                self.delete_forward();
                InputEvent::None
            }
            KeyCode::Paste(text) => {
                self.insert_text(&text.replace("\r\n", "\n").replace('\r', "\n"));
                InputEvent::None
            }
            KeyCode::Char('i') => {
                self.vim_normal = false;
                InputEvent::None
            }
            KeyCode::Char('a') => {
                if self.cursor < self.text.len() && self.text[self.cursor] != '\n' {
                    self.cursor += 1;
                }
                self.vim_normal = false;
                InputEvent::None
            }
            KeyCode::Char('I') => {
                self.cursor = self.line_start();
                self.vim_normal = false;
                InputEvent::None
            }
            KeyCode::Char('A') => {
                self.cursor = self.line_end();
                self.vim_normal = false;
                InputEvent::None
            }
            KeyCode::Char('o') => {
                self.cursor = self.line_end();
                self.insert_char('\n');
                self.vim_normal = false;
                InputEvent::None
            }
            KeyCode::Char('O') => {
                let start = self.line_start();
                self.insert_char('\n');
                self.cursor = start;
                self.vim_normal = false;
                InputEvent::None
            }
            KeyCode::Char('h') => {
                self.move_left();
                InputEvent::None
            }
            KeyCode::Char('l') => {
                self.move_right();
                InputEvent::None
            }
            KeyCode::Char('j') => {
                if self.line_count() > 1 {
                    self.move_vertical(1);
                }
                InputEvent::None
            }
            KeyCode::Char('k') => {
                if self.line_count() > 1 {
                    self.move_vertical(-1);
                }
                InputEvent::None
            }
            KeyCode::Char('0') => {
                self.cursor = self.line_start();
                InputEvent::None
            }
            KeyCode::Char('$') => {
                self.cursor = self.line_end();
                InputEvent::None
            }
            KeyCode::Char('^') => {
                self.cursor = self.line_start();
                while self.cursor < self.text.len()
                    && self.text[self.cursor].is_whitespace()
                    && self.text[self.cursor] != '\n'
                {
                    self.cursor += 1;
                }
                InputEvent::None
            }
            KeyCode::Char('w') => {
                self.cursor = self.next_word();
                InputEvent::None
            }
            KeyCode::Char('b') => {
                self.cursor = self.previous_word();
                InputEvent::None
            }
            KeyCode::Char('x') => {
                self.delete_forward();
                InputEvent::None
            }
            KeyCode::Char('X') => {
                self.backspace();
                InputEvent::None
            }
            KeyCode::Char('s') => {
                self.delete_forward();
                self.vim_normal = false;
                InputEvent::None
            }
            KeyCode::Char('D') => {
                let end = self.line_end();
                self.text.drain(self.cursor..end);
                self.after_edit();
                InputEvent::None
            }
            KeyCode::Char('C') => {
                let end = self.line_end();
                self.text.drain(self.cursor..end);
                self.after_edit();
                self.vim_normal = false;
                InputEvent::None
            }
            KeyCode::Char(_) if key.modifiers.alt => InputEvent::None,
            KeyCode::Tab
            | KeyCode::Char(_)
            | KeyCode::Mouse(_)
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Insert
            | KeyCode::Unknown
            | KeyCode::Resize { .. } => InputEvent::None,
        }
    }

    /// Draw the input as plain rows and the cursor cell inside them. The caller owns the screen;
    /// this only says what belongs in the input region at this width.
    pub fn render(&self, width: usize) -> RenderedInput {
        let width = width.max(4);
        let prompt_width = column_width(&self.prompt);
        let continuation_width = column_width(CONTINUATION);
        let avail_first = width.saturating_sub(prompt_width).max(1);
        let avail_rest = width.saturating_sub(continuation_width).max(1);

        let mut rows: Vec<String> = Vec::new();
        let mut row = String::new();
        let mut row_width = 0;
        let mut avail = avail_first;
        let mut prefix_width = prompt_width;
        let mut cursor_cell: Option<(usize, usize)> = None;

        for (index, ch) in self.text.iter().copied().enumerate() {
            if ch == '\n' {
                if index == self.cursor {
                    cursor_cell = Some((rows.len(), prefix_width + row_width));
                }
                rows.push(std::mem::take(&mut row));
                row_width = 0;
                avail = avail_rest;
                prefix_width = continuation_width;
                continue;
            }
            let cell = char_width(ch);
            if row_width + cell > avail && row_width > 0 {
                if index == self.cursor {
                    cursor_cell = Some((rows.len(), prefix_width + row_width));
                }
                rows.push(std::mem::take(&mut row));
                row_width = 0;
                avail = avail_rest;
                prefix_width = continuation_width;
            }
            if index == self.cursor && cursor_cell.is_none() {
                cursor_cell = Some((rows.len(), prefix_width + row_width));
            }
            row.push(ch);
            row_width += cell;
        }
        if self.cursor == self.text.len() {
            cursor_cell = Some((rows.len(), prefix_width + row_width));
        }
        rows.push(row);

        let mut lines = Vec::with_capacity(rows.len());
        for (index, row) in rows.into_iter().enumerate() {
            let prefix = if index == 0 {
                &self.prompt
            } else {
                CONTINUATION
            };
            lines.push(format!("{prefix}{row}"));
        }

        if let Some(search) = &self.search {
            lines.push(fit(&format!(" bck-i-search: {}_", search.query), width));
        }
        for (index, candidate) in self.menu.iter().enumerate() {
            let marker = if index == self.menu_at { "›" } else { " " };
            let description = if candidate.description.is_empty() {
                String::new()
            } else {
                format!("  {}", candidate.description)
            };
            lines.push(fit(
                &format!(" {marker} {}{description}", candidate.label),
                width,
            ));
        }
        if let Some(status) = &self.status {
            lines.push(fit(&format!(" {status}"), width));
        }

        let (cursor_row, cursor_column) = cursor_cell.unwrap_or((0, prompt_width));
        RenderedInput {
            lines,
            cursor_row,
            cursor_column: cursor_column.min(width.saturating_sub(1)),
        }
    }

    fn insert_char(&mut self, ch: char) {
        self.text.insert(self.cursor, ch);
        self.cursor += 1;
        self.after_edit();
    }

    fn insert_text(&mut self, text: &str) {
        let count = text.chars().count();
        self.text.splice(self.cursor..self.cursor, text.chars());
        self.cursor += count;
        self.after_edit();
    }

    fn insert_newline(&mut self) {
        self.insert_char('\n');
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.text.remove(self.cursor - 1);
        self.cursor -= 1;
        self.after_edit();
    }

    fn delete_forward(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        self.text.remove(self.cursor);
        self.after_edit();
    }

    fn after_edit(&mut self) {
        self.history_pos = None;
        self.history_draft = None;
        self.menu_closed = false;
        self.refresh_menu();
    }

    fn refresh_menu(&mut self) {
        self.menu_at = 0;
        if self.menu_closed {
            self.menu.clear();
            return;
        }
        let before: String = self.text[..self.cursor].iter().collect();
        self.menu = self
            .completer
            .as_ref()
            .map(|completer| completer.completions(&before))
            .unwrap_or_default();
    }

    fn menu_open(&self) -> bool {
        !self.menu_closed && !self.menu.is_empty()
    }

    fn accept_menu(&mut self) {
        let Some(candidate) = self.menu.get(self.menu_at).cloned() else {
            return;
        };
        let before: String = self.text[..self.cursor].iter().collect();
        let token = if candidate.insert.starts_with('/') {
            before.chars().count()
        } else {
            before
                .chars()
                .rev()
                .take_while(|c| !c.is_whitespace())
                .count()
        };
        let start = self.cursor.saturating_sub(token);
        self.text.drain(start..self.cursor);
        self.cursor = start;
        self.insert_text(&candidate.insert);
        self.menu_closed = !candidate.insert.ends_with('/');
        self.refresh_menu();
    }

    fn submit(&mut self) -> InputEvent {
        let text = self.text();
        if !text.trim().is_empty()
            && let Err(error) = self.history.record(&text)
        {
            self.storage_error = Some(error.to_string());
        }
        InputEvent::Submit(text)
    }

    fn escape(&mut self, now: Instant) -> InputEvent {
        if self.menu_open() {
            self.menu_closed = true;
            self.menu.clear();
            return InputEvent::None;
        }
        if self.busy {
            return InputEvent::Interrupt;
        }
        if let Some(last) = self.last_esc.take()
            && now.duration_since(last) <= ESC_WINDOW
        {
            if self.text.is_empty() {
                return InputEvent::Rewind;
            }
            self.clear_cancelled(now);
            return InputEvent::Cancel;
        }
        self.last_esc = Some(now);
        let message = if self.text.is_empty() {
            "Esc again to rewind"
        } else {
            "Esc again to clear the input"
        };
        self.set_status(message, now, ESC_WINDOW);
        InputEvent::None
    }

    fn ctrl_c(&mut self, now: Instant) -> InputEvent {
        if self.busy {
            return InputEvent::Interrupt;
        }
        if !self.text.is_empty() {
            self.clear_cancelled(now);
            return InputEvent::Cancel;
        }
        if let Some(last) = self.last_ctrl_c.take()
            && now.duration_since(last) <= CTRL_C_WINDOW
        {
            return InputEvent::Exit;
        }
        self.last_ctrl_c = Some(now);
        self.set_status("Press Ctrl-C again to quit", now, CTRL_C_WINDOW);
        InputEvent::None
    }

    fn ctrl_d(&mut self, now: Instant) -> InputEvent {
        if !self.text.is_empty() {
            self.delete_forward();
            return InputEvent::None;
        }
        if self.busy {
            let recent = self
                .last_ctrl_d
                .is_some_and(|last| now.duration_since(last) <= CTRL_D_WINDOW);
            if recent {
                return InputEvent::Exit;
            }
            self.last_ctrl_d = Some(now);
            self.set_status(
                "The model is working: Esc stops the turn; Ctrl-D again stops it and quits",
                now,
                CTRL_D_WINDOW,
            );
            return InputEvent::None;
        }
        InputEvent::Exit
    }

    fn clear_cancelled(&mut self, now: Instant) {
        let text = self.text();
        if !text.trim().is_empty()
            && let Err(error) = self.history.record(&text)
        {
            self.storage_error = Some(error.to_string());
        }
        self.text.clear();
        self.cursor = 0;
        self.history_pos = None;
        self.history_draft = None;
        self.menu_closed = true;
        self.refresh_menu();
        self.set_status("Cleared · ↑ brings it back", now, Duration::from_secs(2));
    }

    fn control(&mut self, c: char, now: Instant) -> InputEvent {
        match c.to_ascii_lowercase() {
            'c' => self.ctrl_c(now),
            'd' => self.ctrl_d(now),
            'j' => {
                self.insert_newline();
                InputEvent::None
            }
            'r' => {
                self.start_search();
                InputEvent::None
            }
            'a' => {
                self.cursor = self.line_start();
                InputEvent::None
            }
            'e' => {
                self.cursor = self.line_end();
                InputEvent::None
            }
            'b' => {
                self.move_left();
                InputEvent::None
            }
            'f' => {
                self.move_right();
                InputEvent::None
            }
            'k' => {
                let end = self.line_end();
                self.text.drain(self.cursor..end);
                self.after_edit();
                InputEvent::None
            }
            'u' => {
                let start = self.line_start();
                self.text.drain(start..self.cursor);
                self.cursor = start;
                self.after_edit();
                InputEvent::None
            }
            'w' => {
                let start = self.previous_word();
                self.text.drain(start..self.cursor);
                self.cursor = start;
                self.after_edit();
                InputEvent::None
            }
            'p' => self.up(now),
            'n' => self.down(),
            _ => InputEvent::None,
        }
    }

    fn alt(&mut self, c: char) {
        match c.to_ascii_lowercase() {
            'b' => self.cursor = self.previous_word(),
            'f' => self.cursor = self.next_word(),
            _ => {}
        }
    }

    fn up(&mut self, now: Instant) -> InputEvent {
        if self.menu_open() {
            self.menu_at = (self.menu_at + self.menu.len() - 1) % self.menu.len();
            return InputEvent::None;
        }
        if self.line_of_cursor() > 0 {
            self.move_vertical(-1);
            return InputEvent::None;
        }
        self.history_previous(now)
    }

    fn down(&mut self) -> InputEvent {
        if self.menu_open() {
            self.menu_at = (self.menu_at + 1) % self.menu.len();
            return InputEvent::None;
        }
        let lines = self.line_count();
        if self.line_of_cursor() + 1 < lines {
            self.move_vertical(1);
            return InputEvent::None;
        }
        self.history_next();
        InputEvent::None
    }

    fn history_previous(&mut self, now: Instant) -> InputEvent {
        let entries = self.history.entries();
        if entries.is_empty() {
            self.set_status("No earlier messages", now, Duration::from_secs(1));
            return InputEvent::None;
        }
        let next = match self.history_pos {
            Some(index) => index + 1,
            None => {
                self.history_draft = Some(self.text());
                0
            }
        };
        if next >= entries.len() {
            return InputEvent::None;
        }
        self.history_pos = Some(next);
        let text = entries[next].clone();
        self.replace_text(&text);
        InputEvent::None
    }

    fn history_next(&mut self) {
        let Some(index) = self.history_pos else {
            return;
        };
        if index == 0 {
            self.history_pos = None;
            let draft = self.history_draft.take().unwrap_or_default();
            self.replace_text(&draft);
            return;
        }
        if let Some(text) = self.history.entries().get(index - 1).cloned() {
            self.history_pos = Some(index - 1);
            self.replace_text(&text);
        }
    }

    fn replace_text(&mut self, text: &str) {
        self.text = text.chars().collect();
        self.cursor = self.text.len();
        self.menu_closed = false;
        self.refresh_menu();
    }

    fn start_search(&mut self) {
        if self.search.is_some() {
            self.search_older();
            return;
        }
        self.history_pos = None;
        self.history_draft = None;
        self.search = Some(SearchState {
            query: String::new(),
            index: None,
            draft: self.text(),
        });
        self.search_first();
    }

    fn key_in_search(&mut self, key: KeyPress, now: Instant) -> InputEvent {
        let code = key.code.clone();
        match code {
            KeyCode::Char(c) if !key.modifiers.control && !key.modifiers.alt => {
                if let Some(search) = self.search.as_mut() {
                    search.query.push(c);
                }
                self.search_first();
                InputEvent::None
            }
            KeyCode::Paste(text) => {
                if let Some(search) = self.search.as_mut() {
                    search.query.push_str(&text.replace(['\r', '\n'], " "));
                }
                self.search_first();
                InputEvent::None
            }
            KeyCode::Backspace => {
                if let Some(search) = self.search.as_mut() {
                    search.query.pop();
                }
                self.search_first();
                InputEvent::None
            }
            KeyCode::Up => {
                self.search_older();
                InputEvent::None
            }
            KeyCode::Down => {
                self.search_newer();
                InputEvent::None
            }
            KeyCode::Char('r') if key.modifiers.control => {
                self.search_older();
                InputEvent::None
            }
            KeyCode::Char('c') if key.modifiers.control => {
                self.cancel_search();
                InputEvent::None
            }
            KeyCode::Enter => {
                self.accept_search();
                InputEvent::None
            }
            KeyCode::Esc => {
                self.cancel_search();
                InputEvent::None
            }
            _ => {
                self.expire_status(now);
                InputEvent::None
            }
        }
    }

    fn search_first(&mut self) {
        let Some(search) = self.search.as_ref() else {
            return;
        };
        let query = search.query.clone();
        let found = self
            .history
            .entries()
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.contains(&query))
            .map(|(index, entry)| (index, entry.clone()));
        if let Some((index, text)) = found {
            if let Some(search) = self.search.as_mut() {
                search.index = Some(index);
            }
            self.replace_text(&text);
            self.cursor = self.text.len();
        }
    }

    fn search_older(&mut self) {
        let Some(search) = self.search.as_ref() else {
            return;
        };
        let query = search.query.clone();
        let from = search.index.map_or(0, |index| index + 1);
        let found = self
            .history
            .entries()
            .iter()
            .enumerate()
            .skip(from)
            .find(|(_, entry)| entry.contains(&query))
            .map(|(index, entry)| (index, entry.clone()));
        if let Some((index, text)) = found {
            if let Some(search) = self.search.as_mut() {
                search.index = Some(index);
            }
            self.replace_text(&text);
            self.cursor = self.text.len();
        }
    }

    fn search_newer(&mut self) {
        let Some(search) = self.search.as_ref() else {
            return;
        };
        let query = search.query.clone();
        let before = search.index.unwrap_or(0);
        let found = self
            .history
            .entries()
            .iter()
            .enumerate()
            .take(before)
            .rev()
            .find(|(_, entry)| entry.contains(&query))
            .map(|(index, entry)| (index, entry.clone()));
        if let Some((index, text)) = found {
            if let Some(search) = self.search.as_mut() {
                search.index = Some(index);
            }
            self.replace_text(&text);
            self.cursor = self.text.len();
        }
    }

    fn accept_search(&mut self) {
        if let Some(search) = self.search.take() {
            let picked = self.text();
            // Replaced, not lost: the draft was on its way to the history anyway.
            if !search.draft.trim().is_empty()
                && search.draft != picked
                && let Err(error) = self.history.record(&search.draft)
            {
                self.storage_error = Some(error.to_string());
            }
        }
        self.history_pos = None;
        self.history_draft = None;
        self.menu_closed = false;
        self.refresh_menu();
    }

    fn cancel_search(&mut self) {
        let draft = self.search.take().map(|search| search.draft);
        if let Some(draft) = draft {
            self.replace_text(&draft);
            self.cursor = self.text.len();
        }
        self.history_pos = None;
        self.history_draft = None;
    }

    fn line_of_cursor(&self) -> usize {
        self.text[..self.cursor]
            .iter()
            .filter(|&&c| c == '\n')
            .count()
    }

    fn line_count(&self) -> usize {
        self.text.iter().filter(|&&c| c == '\n').count() + 1
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor]
            .iter()
            .rposition(|&c| c == '\n')
            .map_or(0, |index| index + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .iter()
            .position(|&c| c == '\n')
            .map_or(self.text.len(), |index| self.cursor + index)
    }

    fn move_vertical(&mut self, delta: isize) {
        let line = self.line_of_cursor() as isize + delta;
        if line < 0 || line as usize >= self.line_count() {
            return;
        }
        let line = line as usize;
        let column = self.cursor - self.line_start();
        let mut start = 0;
        for _ in 0..line {
            if let Some(index) = self.text[start..].iter().position(|&c| c == '\n') {
                start += index + 1;
            } else {
                return;
            }
        }
        let end = self.text[start..]
            .iter()
            .position(|&c| c == '\n')
            .map_or(self.text.len(), |index| start + index);
        self.cursor = (start + column).min(end);
    }

    fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    fn move_right(&mut self) {
        if self.cursor < self.text.len() {
            self.cursor += 1;
        }
    }

    fn previous_word(&self) -> usize {
        let mut index = self.cursor;
        while index > 0 && self.text[index - 1].is_whitespace() {
            index -= 1;
        }
        while index > 0 && !self.text[index - 1].is_whitespace() {
            index -= 1;
        }
        index
    }

    fn next_word(&self) -> usize {
        let mut index = self.cursor;
        while index < self.text.len() && !self.text[index].is_whitespace() {
            index += 1;
        }
        while index < self.text.len() && self.text[index].is_whitespace() {
            index += 1;
        }
        index
    }

    fn set_status(&mut self, text: &str, now: Instant, ttl: Duration) {
        self.status = Some(text.to_owned());
        self.status_until = Some(now + ttl);
    }

    fn expire_status(&mut self, now: Instant) {
        if self.status_until.is_some_and(|until| now >= until) {
            self.status = None;
            self.status_until = None;
        }
    }
}

/// What [`InputEditor::render`] says to draw.
pub struct RenderedInput {
    pub lines: Vec<String>,
    pub cursor_row: usize,
    pub cursor_column: usize,
}

fn fits(text: &str, width: usize) -> bool {
    column_width(text) <= width
}

fn fit(text: &str, width: usize) -> String {
    if fits(text, width) {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let cell = char_width(ch);
        if used + cell > width.saturating_sub(1) {
            break;
        }
        out.push(ch);
        used += cell;
    }
    out.push('…');
    out
}

fn column_width(text: &str) -> usize {
    unicode_column_width(text, None)
}

fn char_width(c: char) -> usize {
    let mut buffer = [0u8; 4];
    unicode_column_width(c.encode_utf8(&mut buffer), None)
}

/// Run the input on the process's terminal until it submits, exits or asks for a rewind.
///
/// `on_event` receives the events the editor keeps to itself (`Cancel`, `Interrupt`) so a host can
/// stop a running turn without the frontend treating them as the end of a message. On a platform
/// this module cannot put in raw mode, the call returns `ErrorKind::Unsupported`.
pub fn run_terminal(editor: &mut InputEditor) -> io::Result<InputEvent> {
    let mut ignored = |_: &InputEvent| {};
    run_terminal_with(editor, &mut ignored)
}

/// Like [`run_terminal`], but hands `Cancel` and `Interrupt` to `on_event` while the input stays
/// open, so the host can stop a running turn without ending the message. Returns only `Submit`,
/// `Exit`, `Rewind` or an I/O error.
pub fn run_terminal_with(
    editor: &mut InputEditor,
    on_event: &mut dyn FnMut(&InputEvent),
) -> io::Result<InputEvent> {
    #[cfg(unix)]
    {
        unix::run(editor, on_event)
    }
    #[cfg(not(unix))]
    {
        let _ = (editor, on_event);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the terminal input frontend needs a unix terminal",
        ))
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::io::AsRawFd;
    use termwiz::escape::csi::{CSI, DecPrivateMode, DecPrivateModeCode, Mode};

    struct RawMode {
        saved: libc::termios,
        mouse: bool,
    }

    impl RawMode {
        fn enter(mouse: bool) -> io::Result<Self> {
            let fd = io::stdin().as_raw_fd();
            let mut current = unsafe { std::mem::zeroed::<libc::termios>() };
            if unsafe { libc::tcgetattr(fd, &mut current) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let saved = current;
            unsafe { libc::cfmakeraw(&mut current) };
            current.c_cc[libc::VMIN] = 1;
            current.c_cc[libc::VTIME] = 0;
            if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &current) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let guard = Self { saved, mouse };
            let mut out = io::stdout();
            let mut modes = String::from("\x1b[?2004h");
            if mouse {
                modes.push_str(&mouse_capture(true));
            }
            if let Err(error) = out.write_all(modes.as_bytes()).and_then(|()| out.flush()) {
                drop(guard);
                return Err(error);
            }
            Ok(guard)
        }
    }

    impl Drop for RawMode {
        fn drop(&mut self) {
            let mut out = io::stdout();
            let mut modes = String::new();
            if self.mouse {
                modes.push_str(&mouse_capture(false));
            }
            modes.push_str("\x1b[?2004l");
            let _ = out.write_all(modes.as_bytes());
            let _ = out.flush();
            unsafe {
                libc::tcsetattr(io::stdin().as_raw_fd(), libc::TCSANOW, &self.saved);
            }
        }
    }

    fn mouse_capture(on: bool) -> String {
        let mut modes = String::new();
        for mode in [
            DecPrivateModeCode::MouseTracking,
            DecPrivateModeCode::ButtonEventMouse,
            DecPrivateModeCode::SGRMouse,
        ] {
            let mode = DecPrivateMode::Code(mode);
            let csi = CSI::Mode(if on {
                Mode::SetDecPrivateMode(mode)
            } else {
                Mode::ResetDecPrivateMode(mode)
            });
            modes.push_str(&csi.to_string());
        }
        modes
    }

    struct Cbreak {
        saved: libc::termios,
    }

    impl Cbreak {
        fn enter() -> io::Result<Self> {
            let fd = io::stdin().as_raw_fd();
            let mut current = unsafe { std::mem::zeroed::<libc::termios>() };
            if unsafe { libc::tcgetattr(fd, &mut current) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let saved = current;
            current.c_lflag &= !(libc::ICANON | libc::ECHO);
            current.c_cc[libc::VMIN] = 0;
            current.c_cc[libc::VTIME] = 0;
            if unsafe { libc::tcsetattr(fd, libc::TCSADRAIN, &current) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { saved })
        }
    }

    impl Drop for Cbreak {
        fn drop(&mut self) {
            unsafe {
                libc::tcsetattr(io::stdin().as_raw_fd(), libc::TCSADRAIN, &self.saved);
            }
        }
    }

    pub(super) fn probe_background() -> Option<&'static str> {
        let in_fd = io::stdin().as_raw_fd();
        let out_fd = io::stdout().as_raw_fd();
        if unsafe { libc::isatty(in_fd) } != 1 || unsafe { libc::isatty(out_fd) } != 1 {
            return None;
        }
        let _mode = Cbreak::enter().ok()?;
        let mut out = io::stdout();
        out.write_all(b"\x1b]11;?\x1b\\").ok()?;
        out.flush().ok()?;

        let deadline = Instant::now() + BACKGROUND_TIMEOUT;
        let mut reply = Vec::new();
        loop {
            if let Some((end, theme)) = background_reply(&reply) {
                push_pending(&reply[end..]);
                return theme;
            }
            // A complete but undecodable reply is not a reason to keep the probe waiting.
            if reply.starts_with(b"\x1b]11;")
                && (reply.contains(&0x07) || reply.windows(2).any(|window| window == [0x1b, b'\\']))
            {
                push_pending(&reply);
                return None;
            }
            if reply.first().is_some_and(|byte| *byte != b'\x1b') {
                push_pending(&reply);
                return None;
            }
            if Instant::now() >= deadline {
                break;
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(25) as i32;
            if !wait_readable(in_fd, wait) {
                continue;
            }
            let mut bytes = [0u8; 128];
            let count = unsafe { libc::read(in_fd, bytes.as_mut_ptr().cast(), bytes.len()) };
            if count > 0 {
                reply.extend_from_slice(&bytes[..count as usize]);
            } else if count == 0 {
                break;
            } else {
                match io::Error::last_os_error().kind() {
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => continue,
                    _ => break,
                }
            }
        }
        push_pending(&reply);
        None
    }

    fn wait_readable(fd: std::os::unix::io::RawFd, timeout_ms: i32) -> bool {
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let ready = unsafe { libc::poll(&mut poll, 1, timeout_ms) };
            if ready < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return false;
            }
            return ready > 0;
        }
    }

    /// A complete OSC 11 reply gives its end and the background. `None` means "still partial";
    /// `Some((_, None))` is a complete but undecodable reply.
    fn background_reply(buffer: &[u8]) -> Option<(usize, Option<&'static str>)> {
        const PREFIX: &[u8] = b"\x1b]11;";
        if !buffer.starts_with(PREFIX) {
            return None;
        }
        let rest = &buffer[PREFIX.len()..];
        let (body_end, end) = if let Some(bell) = rest.iter().position(|byte| *byte == 0x07) {
            (bell, PREFIX.len() + bell + 1)
        } else {
            let st = rest.windows(2).position(|window| window == [0x1b, b'\\'])?;
            (st, PREFIX.len() + st + 2)
        };
        Some((end, decode_background(&rest[..body_end])))
    }

    fn decode_background(body: &[u8]) -> Option<&'static str> {
        let body = body.strip_prefix(b"rgb:")?;
        let mut parts = body.split(|byte| *byte == b'/');
        let mut channels = [0.0f64; 3];
        for channel in &mut channels {
            let part = parts.next()?;
            let text = std::str::from_utf8(part).ok()?;
            let value = u16::from_str_radix(text, 16).ok()? as f64;
            let max = (16u32.pow(text.len() as u32) - 1) as f64;
            *channel = value / max;
        }
        if parts.next().is_some() {
            return None;
        }
        let luminance = 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2];
        Some(if luminance > 0.5 { "light" } else { "dark" })
    }

    pub(super) fn choose(title: &str, rows: &[(String, String)]) -> io::Result<Option<usize>> {
        let in_fd = io::stdin().as_raw_fd();
        let out_fd = io::stdout().as_raw_fd();
        if unsafe { libc::isatty(in_fd) } != 1 || unsafe { libc::isatty(out_fd) } != 1 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the terminal picker needs a tty",
            ));
        }
        let _raw = RawMode::enter(false)?;
        let mut out = io::stdout();
        out.write_all(b"\x1b7")?;
        let mut selected = 0usize;
        let mut parser = InputParser::new();
        let mut pending: VecDeque<KeyPress> = VecDeque::new();
        let mut bytes = [0u8; 256];
        loop {
            draw_choices(&mut out, title, rows, selected)?;
            if pending.is_empty() {
                if let Some(rest) = take_pending() {
                    parser.parse(&rest, |event| collect(event, &mut pending), true);
                } else if poll_input()? {
                    match read_input(&mut bytes) {
                        Ok(0) => break,
                        Ok(count) => parser.parse(
                            &bytes[..count],
                            |event| collect(event, &mut pending),
                            true,
                        ),
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(error),
                    }
                } else {
                    parser.parse(&[], |event| collect(event, &mut pending), false);
                }
                if pending.is_empty() {
                    continue;
                }
            }
            while let Some(key) = pending.pop_front() {
                match key.code {
                    KeyCode::Up => selected = selected.saturating_sub(1),
                    KeyCode::Down => selected = (selected + 1).min(rows.len().saturating_sub(1)),
                    KeyCode::Char('k') if key.modifiers.control => {
                        selected = selected.saturating_sub(1)
                    }
                    KeyCode::Char('j') if key.modifiers.control => {
                        selected = (selected + 1).min(rows.len().saturating_sub(1))
                    }
                    KeyCode::Char('k') if rows.len() > 1 && !key.modifiers.control => {
                        selected = selected.saturating_sub(1)
                    }
                    KeyCode::Char('j') if rows.len() > 1 && !key.modifiers.control => {
                        selected = (selected + 1).min(rows.len().saturating_sub(1))
                    }
                    KeyCode::Enter => {
                        out.write_all(b"\x1b8\x1b[J")?;
                        out.flush()?;
                        return Ok(Some(selected));
                    }
                    KeyCode::Esc => {
                        out.write_all(b"\x1b8\x1b[J")?;
                        out.flush()?;
                        return Ok(None);
                    }
                    KeyCode::Char('c') | KeyCode::Char('d') if key.modifiers.control => {
                        out.write_all(b"\x1b8\x1b[J")?;
                        out.flush()?;
                        return Ok(None);
                    }
                    KeyCode::Resize { .. } => {}
                    _ => {}
                }
            }
        }
        out.write_all(b"\x1b8\x1b[J")?;
        out.flush()?;
        Ok(None)
    }

    fn draw_choices(
        out: &mut impl Write,
        title: &str,
        rows: &[(String, String)],
        selected: usize,
    ) -> io::Result<()> {
        let width = terminal_width();
        out.write_all(b"\x1b8\x1b[J")?;
        writeln!(out, "{}", fit(title, width))?;
        for (index, (label, detail)) in rows.iter().enumerate() {
            let marker = if index == selected { "›" } else { " " };
            let line = if detail.is_empty() {
                format!(" {marker} {label}")
            } else {
                format!(" {marker} {label}  {detail}")
            };
            writeln!(out, "{}", fit(&line, width))?;
        }
        writeln!(out, " ↑↓ move · enter select · esc cancel")?;
        out.flush()
    }

    pub(super) fn run(
        editor: &mut InputEditor,
        on_event: &mut dyn FnMut(&InputEvent),
    ) -> io::Result<InputEvent> {
        let full_screen = crate::tui::screen::active();
        let _raw = RawMode::enter(editor.mouse())?;
        let mut out = io::stdout();
        if full_screen {
            crate::tui::screen::begin_input(editor);
        } else {
            out.write_all(b"\x1b7")?;
            draw(&mut out, editor)?;
        }

        let mut parser = InputParser::new();
        let mut pending: VecDeque<KeyPress> = VecDeque::new();
        let mut bytes = [0u8; 512];

        loop {
            if pending.is_empty() {
                if let Some(bytes) = take_pending() {
                    parser.parse(&bytes, |event| collect(event, &mut pending), true);
                } else {
                    match poll_input()? {
                        true => match read_input(&mut bytes) {
                            Ok(0) => {
                                return if full_screen {
                                    Ok(InputEvent::Exit)
                                } else {
                                    finish(&mut out, editor, InputEvent::Exit)
                                };
                            }
                            Ok(count) => {
                                parser.parse(
                                    &bytes[..count],
                                    |event| collect(event, &mut pending),
                                    true,
                                );
                            }
                            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                            Err(error) => return Err(error),
                        },
                        false => {
                            // No more bytes are coming right now: let a lone Esc resolve.
                            parser.parse(&[], |event| collect(event, &mut pending), false);
                        }
                    }
                }
                if pending.is_empty() {
                    continue;
                }
            }

            while let Some(key) = pending.pop_front() {
                if full_screen {
                    match key.code {
                        KeyCode::PageUp => {
                            crate::tui::screen::scroll_page(true);
                            crate::tui::screen::draw(editor);
                            continue;
                        }
                        KeyCode::PageDown => {
                            crate::tui::screen::scroll_page(false);
                            crate::tui::screen::draw(editor);
                            continue;
                        }
                        KeyCode::End if crate::tui::screen::scrolled() => {
                            crate::tui::screen::bottom();
                            crate::tui::screen::draw(editor);
                            continue;
                        }
                        KeyCode::Mouse(action) => {
                            crate::tui::screen::mouse(action);
                            crate::tui::screen::draw(editor);
                            continue;
                        }
                        KeyCode::Resize { .. } => {
                            crate::tui::screen::draw(editor);
                            continue;
                        }
                        _ => {}
                    }
                } else if let KeyCode::Resize { .. } = &key.code {
                    draw(&mut out, editor)?;
                    continue;
                }
                let event = editor.handle_key(key);
                match event {
                    InputEvent::None => {
                        if full_screen {
                            crate::tui::screen::draw(editor);
                        } else {
                            draw(&mut out, editor)?;
                        }
                    }
                    InputEvent::Cancel | InputEvent::Interrupt => {
                        on_event(&event);
                        if full_screen {
                            crate::tui::screen::draw(editor);
                        } else {
                            draw(&mut out, editor)?;
                        }
                    }
                    InputEvent::Submit(_) | InputEvent::Exit | InputEvent::Rewind => {
                        return if full_screen {
                            Ok(event)
                        } else {
                            finish(&mut out, editor, event)
                        };
                    }
                }
            }
        }
    }

    fn collect(event: TermInputEvent, pending: &mut VecDeque<KeyPress>) {
        match event {
            TermInputEvent::Key(key) => pending.push_back(key_from_term(key)),
            TermInputEvent::Mouse(event) => {
                if let Some(action) = mouse_action(event) {
                    pending.push_back(KeyPress::new(KeyCode::Mouse(action), Modifiers::NONE));
                }
            }
            TermInputEvent::Paste(text) => {
                pending.push_back(KeyPress::new(KeyCode::Paste(text), Modifiers::NONE))
            }
            TermInputEvent::Resized { cols, rows } => pending.push_back(KeyPress::new(
                KeyCode::Resize {
                    cols: u16::try_from(cols).unwrap_or(u16::MAX),
                    rows: u16::try_from(rows).unwrap_or(u16::MAX),
                },
                Modifiers::NONE,
            )),
            _ => {}
        }
    }

    fn mouse_action(event: TermMouseEvent) -> Option<MouseAction> {
        let x = event.x.saturating_sub(1);
        let y = event.y.saturating_sub(1);
        if event.mouse_buttons.contains(TermMouseButtons::VERT_WHEEL) {
            return Some(
                if event
                    .mouse_buttons
                    .contains(TermMouseButtons::WHEEL_POSITIVE)
                {
                    MouseAction::ScrollUp
                } else {
                    MouseAction::ScrollDown
                },
            );
        }
        if event.mouse_buttons.contains(TermMouseButtons::LEFT) {
            return Some(MouseAction::Left { x, y });
        }
        if event.mouse_buttons.is_empty() {
            return Some(MouseAction::Release);
        }
        None
    }

    fn key_from_term(key: TermKeyEvent) -> KeyPress {
        let code = match key.key {
            // CSI-u and modifyOtherKeys report Enter as its code point; the keymap keeps the
            // modifiers, and the editor needs the key itself.
            TermKeyCode::Char('\r' | '\n') | TermKeyCode::Enter => KeyCode::Enter,
            TermKeyCode::Char(c) => KeyCode::Char(c),
            TermKeyCode::Tab => KeyCode::Tab,
            TermKeyCode::Backspace => KeyCode::Backspace,
            TermKeyCode::Delete => KeyCode::Delete,
            TermKeyCode::Escape => KeyCode::Esc,
            TermKeyCode::UpArrow | TermKeyCode::ApplicationUpArrow => KeyCode::Up,
            TermKeyCode::DownArrow | TermKeyCode::ApplicationDownArrow => KeyCode::Down,
            TermKeyCode::LeftArrow | TermKeyCode::ApplicationLeftArrow => KeyCode::Left,
            TermKeyCode::RightArrow | TermKeyCode::ApplicationRightArrow => KeyCode::Right,
            TermKeyCode::Home => KeyCode::Home,
            TermKeyCode::End => KeyCode::End,
            TermKeyCode::PageUp => KeyCode::PageUp,
            TermKeyCode::PageDown => KeyCode::PageDown,
            TermKeyCode::Insert => KeyCode::Insert,
            _ => KeyCode::Unknown,
        };
        KeyPress::new(code, modifiers(key.modifiers))
    }

    fn modifiers(modifiers: TermModifiers) -> Modifiers {
        Modifiers::new(
            modifiers.contains(TermModifiers::SHIFT),
            modifiers.contains(TermModifiers::CTRL),
            modifiers.contains(TermModifiers::ALT),
        )
    }

    fn terminal_width() -> usize {
        let mut size = unsafe { std::mem::zeroed::<libc::winsize>() };
        let fd = io::stdout().as_raw_fd();
        let ok = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut size) } == 0;
        if ok && size.ws_col > 0 {
            usize::from(size.ws_col)
        } else {
            80
        }
    }

    fn poll_input() -> io::Result<bool> {
        let mut poll = libc::pollfd {
            fd: io::stdin().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let ready = unsafe { libc::poll(&mut poll, 1, POLL_MS) };
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            return Ok(ready > 0);
        }
    }

    fn read_input(buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let count = unsafe {
                libc::read(
                    io::stdin().as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            if count >= 0 {
                return Ok(count as usize);
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    fn draw(out: &mut impl Write, editor: &InputEditor) -> io::Result<()> {
        let width = terminal_width();
        let rendered = editor.render(width);
        out.write_all(b"\x1b8\x1b[J")?;
        for (index, line) in rendered.lines.iter().enumerate() {
            if index > 0 {
                out.write_all(b"\r\n")?;
            }
            out.write_all(line.as_bytes())?;
        }
        let up = rendered.lines.len().saturating_sub(1 + rendered.cursor_row);
        if up > 0 {
            write!(out, "\x1b[{up}A")?;
        }
        out.write_all(b"\r")?;
        if rendered.cursor_column > 0 {
            write!(out, "\x1b[{}C", rendered.cursor_column)?;
        }
        out.flush()
    }

    fn finish(
        out: &mut impl Write,
        editor: &InputEditor,
        event: InputEvent,
    ) -> io::Result<InputEvent> {
        let width = terminal_width();
        let rendered = editor.render(width);
        out.write_all(b"\x1b8\x1b[J")?;
        for (index, line) in rendered.lines.iter().enumerate() {
            if index > 0 {
                out.write_all(b"\r\n")?;
            }
            out.write_all(line.as_bytes())?;
        }
        out.write_all(b"\r\n")?;
        out.flush()?;
        Ok(event)
    }
}
