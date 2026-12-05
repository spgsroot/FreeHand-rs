//! The interactive terminal's retained screen: conversation lines above, the input below.
//!
//! The native interactive frontend used to write straight to stdout, which left the terminal owning
//! the scrollback and made wheel/drag impossible to route back into the app. This module owns that
//! small screen instead: it remembers what was printed, draws a viewport, and gives the input loop a
//! place to scroll and select. Headless runs never install it, so their stdout/JSON paths are untouched.

use std::fmt;
use std::io::{self, Write};
use std::process::{Command as Process, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::Engine as _;
use termwiz::cell::unicode_column_width;

use crate::tui::input::{InputEditor, MouseAction};

static SCREEN: Mutex<Option<Screen>> = Mutex::new(None);
const FRAME_INTERVAL: Duration = Duration::from_millis(33);

pub struct Session;

struct Screen {
    lines: Vec<String>,
    offset: usize,
    width: usize,
    height: usize,
    input: Vec<String>,
    input_row: usize,
    input_column: usize,
    last_total: usize,
    last_log_height: usize,
    last_start: usize,
    last_pad: usize,
    selection: Option<((usize, usize), (usize, usize))>,
    last_press: Option<(Instant, usize, usize)>,
    last_draw: Instant,
}

impl Screen {
    fn new(width: usize, height: usize) -> Self {
        Self {
            lines: vec![String::new()],
            offset: 0,
            width,
            height,
            input: Vec::new(),
            input_row: 0,
            input_column: 0,
            last_total: 0,
            last_log_height: height.saturating_sub(1).max(1),
            last_start: 0,
            last_pad: 0,
            selection: None,
            last_press: None,
            last_draw: Instant::now(),
        }
    }

    fn push_text(&mut self, text: &str) {
        let text = text.replace('\r', "");
        let mut parts = text.split('\n');
        if let Some(first) = parts.next() {
            if self.lines.is_empty() {
                self.lines.push(String::new());
            }
            if let Some(last) = self.lines.last_mut() {
                last.push_str(first);
            }
        }
        for part in parts {
            self.lines.push(part.to_owned());
        }
    }

    fn push_line(&mut self, text: impl AsRef<str>) {
        self.push_text(text.as_ref());
        self.push_text("\n");
    }

    fn clear(&mut self) {
        self.lines = vec![String::new()];
        self.offset = 0;
        self.selection = None;
    }

    fn count_rows(&self) -> usize {
        self.all_rows(self.width.max(1)).len()
    }

    fn all_rows(&self, width: usize) -> Vec<Row> {
        let count = if self.lines.last().is_some_and(String::is_empty) {
            self.lines.len().saturating_sub(1)
        } else {
            self.lines.len()
        };
        let mut rows = Vec::new();
        for line in &self.lines[..count] {
            rows.extend(wrap_line(line, width.max(1)));
        }
        rows
    }

    fn scroll(&mut self, delta: isize) {
        let total = self.count_rows();
        let page = self.last_log_height.max(1);
        let max = total.saturating_sub(page);
        let next = self.offset as isize + delta;
        self.offset = next.clamp(0, max as isize) as usize;
    }

    fn highlight_selection(&self, row: &Row, total: usize) -> String {
        let Some(((first_row, first_col), (last_row, last_col))) = self.selection else {
            return row.raw.clone();
        };
        let (first, last) = if (first_row, first_col) <= (last_row, last_col) {
            ((first_row, first_col), (last_row, last_col))
        } else {
            ((last_row, last_col), (first_row, first_col))
        };
        if total < first.0 || total > last.0 {
            return row.raw.clone();
        }
        let start = if total == first.0 { first.1 } else { 0 };
        let end = if total == last.0 {
            last.1
        } else {
            row.plain.chars().count()
        };
        if start >= end {
            return row.raw.clone();
        }
        let (start, end) = cells_bounds(&row.plain, start, end);
        if start >= end {
            return row.raw.clone();
        }
        highlight_chars(&row.raw, start, end)
    }

    fn mouse(&mut self, action: MouseAction) {
        self.mouse_at(action, Instant::now());
    }

    fn mouse_at(&mut self, action: MouseAction, now: Instant) {
        match action {
            MouseAction::ScrollUp => self.scroll(3),
            MouseAction::ScrollDown => self.scroll(-3),
            MouseAction::Release => {
                if let Some(((start_row, start_col), (end_row, end_col))) = self.selection.take() {
                    let text = self.selected_text((start_row, start_col), (end_row, end_col));
                    if !text.is_empty() {
                        match copy_to_clipboard(&text) {
                            Ok(()) => self
                                .push_line(format!("Copied {} characters", text.chars().count())),
                            Err(error) => self.push_line(format!("Could not copy: {error}")),
                        }
                    }
                }
            }
            MouseAction::Left { x, y } => {
                let x = usize::from(x);
                let mut y = usize::from(y);
                if self.selection.is_some() {
                    let total = self.count_rows();
                    let max = total.saturating_sub(self.last_log_height);
                    if y == 0 && self.offset < max {
                        self.offset += 1;
                        self.refresh_view();
                    } else if y + 1 >= self.last_log_height && self.offset > 0 {
                        self.offset -= 1;
                        self.refresh_view();
                    }
                    y = y.min(self.last_log_height.saturating_sub(1));
                }
                if y >= self.last_log_height || y < self.last_pad {
                    return;
                }
                if self.offset > 0 && y + 1 == self.last_log_height {
                    return;
                }
                let row = self.last_start + y.saturating_sub(self.last_pad);
                let at = (row, x);
                if self.selection.is_some() {
                    if let Some((_, end)) = &mut self.selection {
                        *end = at;
                    }
                    return;
                }
                let double = self.last_press.is_some_and(|(last, last_row, last_col)| {
                    now.duration_since(last) <= Duration::from_millis(400)
                        && last_row == row
                        && last_col == x
                });
                if double {
                    if let Some((start, end)) = word_bounds(
                        self.all_rows(self.width.max(1))
                            .get(row)
                            .map_or("", |line| line.plain.as_str()),
                        x,
                    ) {
                        self.selection = Some(((row, start), (row, end)));
                    } else {
                        self.selection = Some((at, at));
                    }
                } else {
                    self.selection = Some((at, at));
                }
                self.last_press = Some((now, row, x));
            }
        }
    }

    fn refresh_view(&mut self) {
        let _ = self.view(self.width.max(1), self.last_log_height.max(1));
    }

    fn selected_text(&self, start: (usize, usize), end: (usize, usize)) -> String {
        let rows = self.all_rows(self.width.max(1));
        if rows.is_empty() {
            return String::new();
        }
        let (first, last) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let mut out = Vec::new();
        let last_row = last.0.min(rows.len().saturating_sub(1));
        for (index, row) in rows.iter().enumerate().take(last_row + 1).skip(first.0) {
            let row = &row.plain;
            let from = if index == first.0 { first.1 } else { 0 };
            let to = if index == last.0 { last.1 } else { usize::MAX };
            let (from, to) = cells_bounds(row, from, to);
            let text: String = row
                .chars()
                .skip(from)
                .take(to.saturating_sub(from))
                .collect();
            out.push(text.trim_end().to_owned());
        }
        out.join("\n")
    }

    fn view(&mut self, width: usize, height: usize) -> Vec<Row> {
        let rows = self.all_rows(width.max(1));
        let total = rows.len();
        if self.offset > 0 && total > self.last_total {
            self.offset += total - self.last_total;
        }
        self.last_total = total;
        let page = height.max(1);
        let max = total.saturating_sub(page);
        self.offset = self.offset.min(max);
        let end = total.saturating_sub(self.offset);
        let start = end.saturating_sub(page);
        let shown = rows[start..end].to_vec();
        let pad = page.saturating_sub(shown.len());
        self.last_start = start;
        self.last_pad = pad;
        self.last_log_height = page;
        let mut view = vec![Row::default(); pad];
        view.extend(shown);
        if self.offset > 0
            && let Some(last) = view.last_mut()
        {
            *last = Row {
                raw: format!(
                    "\x1b[2m↓ {} newer lines · wheel down or PgDn\x1b[0m",
                    self.offset
                ),
                plain: String::new(),
            };
        }
        view
    }

    fn cache_input(&mut self, editor: &InputEditor) {
        let (width, _) = terminal_size();
        self.width = width;
        let rendered = editor.render(width);
        self.input = rendered.lines;
        self.input_row = rendered.cursor_row;
        self.input_column = rendered.cursor_column;
    }

    fn draw(&mut self, editor: &InputEditor) {
        self.cache_input(editor);
        self.draw_now(true);
    }

    fn draw_now(&mut self, prompt: bool) {
        let (width, height) = terminal_size();
        self.width = width;
        self.height = height;
        let input_count = self.input.len().min(height.saturating_sub(1));
        let log_height = height.saturating_sub(input_count).max(1);
        let view = self.view(width, log_height);
        let mut frame = String::from("\x1b[?25l");
        for (index, row) in view.iter().enumerate() {
            let total = index
                .checked_sub(self.last_pad)
                .map(|offset| self.last_start + offset);
            let raw = match total {
                Some(total) => self.highlight_selection(row, total),
                None => row.raw.clone(),
            };
            frame.push_str(&format!("\x1b[{};1H{}\x1b[0m\x1b[K", index + 1, raw));
        }
        for index in view.len()..log_height {
            frame.push_str(&format!("\x1b[{};1H\x1b[K", index + 1));
        }
        let start = if input_count == 0 || self.input_row < input_count {
            0
        } else {
            (self.input_row + 1).saturating_sub(input_count)
        }
        .min(self.input.len());
        for (index, line) in self.input[start..].iter().take(input_count).enumerate() {
            frame.push_str(&format!("\x1b[{};1H{}\x1b[K", log_height + index + 1, line));
        }
        let cursor = self.input_row.saturating_sub(start);
        let row = (log_height + cursor + 1).min(height);
        let column = self.input_column + 1;
        frame.push_str(&format!("\x1b[{};{}H\x1b[?25h", row.max(1), column.max(1)));
        if prompt {
            frame.push_str("\x1b7");
        }
        let mut out = io::stdout();
        let _ = out.write_all(frame.as_bytes());
        let _ = out.flush();
        self.last_draw = Instant::now();
    }
}

#[derive(Clone, Default)]
struct Row {
    raw: String,
    plain: String,
}

fn wrap_line(raw: &str, width: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut current = String::new();
    let mut plain = String::new();
    let mut active = String::new();
    let mut used = 0usize;
    let chars: Vec<char> = raw.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\x1b' {
            let start = index;
            index += 1;
            if index < chars.len() && chars[index] == '[' {
                index += 1;
                while index < chars.len() && !(('\x40'..='\x7e').contains(&chars[index])) {
                    index += 1;
                }
                if index < chars.len() {
                    index += 1;
                }
                let sequence: String = chars[start..index].iter().collect();
                current.push_str(&sequence);
                if sequence.ends_with('m') {
                    if sequence == "\x1b[0m" || sequence == "\x1b[m" {
                        active.clear();
                    } else {
                        active.push_str(&sequence);
                    }
                }
                continue;
            }
            current.push('\x1b');
            continue;
        }
        let ch = chars[index];
        index += 1;
        let mut encoded = [0u8; 4];
        let cell = unicode_column_width(ch.encode_utf8(&mut encoded), None);
        if used + cell > width && used > 0 {
            rows.push(Row {
                raw: std::mem::take(&mut current),
                plain: std::mem::take(&mut plain),
            });
            current = active.clone();
            used = 0;
        }
        current.push(ch);
        plain.push(ch);
        used += cell;
    }
    rows.push(Row {
        raw: current,
        plain,
    });
    rows
}

fn cell_width(ch: char) -> usize {
    let mut encoded = [0u8; 4];
    unicode_column_width(ch.encode_utf8(&mut encoded), None)
}

/// The character range whose cells overlap `start..end`. A wide character is taken when any of
/// its cells is selected; combining marks follow the character they modify.
fn cells_bounds(text: &str, start: usize, end: usize) -> (usize, usize) {
    if start >= end {
        return (0, 0);
    }
    let mut cell = 0usize;
    let mut first = None;
    let mut last = 0usize;
    for (index, ch) in text.chars().enumerate() {
        let width = cell_width(ch);
        let take = if width == 0 {
            last == index
        } else {
            cell < end && cell + width > start
        };
        if take {
            first.get_or_insert(index);
            last = index + 1;
        }
        cell += width;
    }
    (first.unwrap_or(0), last)
}

fn word_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || ch == '_'
        || matches!(ch, '.' | '/' | '~' | ':' | '@' | '%' | '+' | '=' | '-')
}

/// The cell range of the word under `column`, using the legacy `[\w./~:@%+=-]+` word definition.
fn word_bounds(text: &str, column: usize) -> Option<(usize, usize)> {
    let mut cell = 0usize;
    let mut run: Option<(usize, usize)> = None;
    for ch in text.chars() {
        let width = cell_width(ch);
        if word_char(ch) || (width == 0 && run.is_some()) {
            let start = run.map_or(cell, |(start, _)| start);
            run = Some((start, cell + width));
        } else if let Some((start, end)) = run.take()
            && start <= column
            && column < end
        {
            return Some((start, end));
        }
        cell += width;
    }
    run.filter(|(start, end)| *start <= column && column < *end)
}

fn highlight_chars(raw: &str, start: usize, end: usize) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::new();
    let mut visible = 0usize;
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\x1b' {
            let begin = index;
            index += 1;
            if index < chars.len() && chars[index] == '[' {
                index += 1;
                while index < chars.len() && !(('\x40'..='\x7e').contains(&chars[index])) {
                    index += 1;
                }
                if index < chars.len() {
                    index += 1;
                }
            }
            out.extend(&chars[begin..index]);
            continue;
        }
        if visible == start {
            out.push_str("\x1b[7m");
        }
        if visible == end {
            out.push_str("\x1b[27m");
        }
        out.push(chars[index]);
        index += 1;
        visible += 1;
    }
    if end >= visible {
        out.push_str("\x1b[27m");
    }
    out
}

pub fn enter() -> io::Result<Session> {
    let (width, height) = terminal_size();
    let mut guard = lock();
    if guard.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the interactive screen is already active",
        ));
    }
    *guard = Some(Screen::new(width, height));
    let mut out = io::stdout();
    out.write_all(b"\x1b[?1049h\x1b[2J\x1b[H")?;
    out.flush()?;
    Ok(Session)
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut guard = lock();
        let screen = guard.take();
        let mut out = io::stdout();
        let _ = out.write_all(b"\x1b[0m\x1b[?25h\x1b[?1049l");
        if let Some(screen) = screen {
            for line in screen.lines.iter().filter(|line| !line.is_empty()) {
                let _ = out.write_all(line.as_bytes());
                let _ = out.write_all(b"\x1b[0m\n");
            }
        }
        let _ = out.flush();
    }
}

pub fn active() -> bool {
    lock().is_some()
}

pub fn say(args: fmt::Arguments) {
    let mut guard = lock();
    if let Some(screen) = guard.as_mut() {
        screen.push_line(format!("{args}"));
        screen.draw_now(false);
    } else {
        println!("{args}");
    }
}

pub fn warn(args: fmt::Arguments) {
    let mut guard = lock();
    if let Some(screen) = guard.as_mut() {
        screen.push_line(format!("! {args}"));
        screen.draw_now(false);
    } else {
        eprintln!("{args}");
    }
}

pub fn append(text: &str) {
    let mut guard = lock();
    if let Some(screen) = guard.as_mut() {
        screen.push_text(text);
        if text.contains('\n') || screen.last_draw.elapsed() >= FRAME_INTERVAL {
            screen.draw_now(false);
        }
    } else {
        print!("{text}");
        let _ = io::stdout().flush();
    }
}

pub fn redraw() {
    if let Some(screen) = lock().as_mut() {
        screen.draw_now(false);
    }
}

pub fn draw(editor: &InputEditor) {
    if let Some(screen) = lock().as_mut() {
        screen.cache_input(editor);
        screen.draw_now(false);
    }
}

/// The one frame per input session that marks the prompt as ready; tests and hosts wait for it.
pub fn begin_input(editor: &InputEditor) {
    if let Some(screen) = lock().as_mut() {
        screen.draw(editor);
    }
}

/// Refresh the cached input without claiming the prompt is waiting; called after submit while the
/// turn's output is still arriving.
pub fn cache_input(editor: &InputEditor) {
    if let Some(screen) = lock().as_mut() {
        screen.cache_input(editor);
    }
}

pub fn scrolled() -> bool {
    lock().as_ref().is_some_and(|screen| screen.offset > 0)
}

pub fn bottom() {
    if let Some(screen) = lock().as_mut() {
        screen.offset = 0;
        screen.draw_now(false);
    }
}

pub fn scroll_page(up: bool) {
    if let Some(screen) = lock().as_mut() {
        let page = screen.last_log_height.saturating_sub(1).max(1) as isize;
        screen.scroll(if up { page } else { -page });
        screen.draw_now(false);
    }
}

pub fn mouse(action: MouseAction) {
    if let Some(screen) = lock().as_mut() {
        screen.mouse(action);
    }
}

pub fn clear() {
    if let Some(screen) = lock().as_mut() {
        screen.clear();
        screen.draw_now(false);
    }
}

pub fn copy_to_clipboard(text: &str) -> io::Result<()> {
    if std::env::var_os("SSH_CONNECTION").is_none_or(|value| value.is_empty()) {
        for command in [
            vec!["pbcopy"],
            vec!["wl-copy"],
            vec!["xclip", "-selection", "clipboard"],
        ] {
            let mut child = match Process::new(command[0])
                .args(&command[1..])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => child,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(text.as_bytes())?;
            }
            if child.wait()?.success() {
                return Ok(());
            }
            break;
        }
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = io::stdout().lock();
    write!(out, "\x1b]52;c;{encoded}\x07")?;
    out.flush()
}

fn lock() -> MutexGuard<'static, Option<Screen>> {
    SCREEN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn terminal_size() -> (usize, usize) {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let mut size = unsafe { std::mem::zeroed::<libc::winsize>() };
        let ok = unsafe { libc::ioctl(io::stdout().as_raw_fd(), libc::TIOCGWINSZ, &mut size) } == 0;
        if ok && size.ws_col > 0 && size.ws_row > 0 {
            return (usize::from(size.ws_col), usize::from(size.ws_row));
        }
    }
    (80, 24)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_and_combining_cells_map_to_characters() {
        let text = "a界e\u{301}b";
        assert_eq!(cells_bounds(text, 1, 5), (1, 5));
        assert_eq!(cells_bounds(text, 1, 3), (1, 2));
        assert_eq!(cells_bounds(text, 3, 5), (2, 5));

        let mut screen = Screen::new(80, 5);
        screen.lines = vec![text.to_owned()];
        assert_eq!(screen.selected_text((0, 1), (0, 5)), "界e\u{301}b");
    }

    #[test]
    fn a_double_click_selects_the_word_under_the_cell() {
        assert_eq!(word_bounds("Some reply text", 7), Some((5, 10)));

        let mut screen = Screen::new(80, 5);
        screen.lines = vec!["Some reply text".to_owned()];
        let now = Instant::now();
        screen.mouse_at(MouseAction::Left { x: 7, y: 0 }, now);
        screen.mouse_at(MouseAction::Release, now);
        screen.mouse_at(
            MouseAction::Left { x: 7, y: 0 },
            now + Duration::from_millis(100),
        );
        assert_eq!(screen.selection, Some(((0, 5), (0, 10))));
    }

    #[test]
    fn dragging_at_a_viewport_edge_scrolls() {
        let mut screen = Screen::new(20, 5);
        screen.lines = (0..20).map(|line| format!("line {line}")).collect();
        screen.view(20, 5);
        screen.selection = Some(((0, 0), (0, 0)));
        screen.mouse_at(MouseAction::Left { x: 0, y: 0 }, Instant::now());
        assert_eq!(screen.offset, 1);

        screen.offset = 5;
        screen.selection = Some(((0, 0), (0, 0)));
        screen.mouse_at(MouseAction::Left { x: 0, y: 4 }, Instant::now());
        assert_eq!(screen.offset, 4);
    }
}
