//! The browser terminal's screen model, ported from `src/freehand/web/terminal.js`.
//!
//! This is the DOM-free half of the page's terminal: cells, colours, the escape and OSC state machine, resizing,
//! scrollback, the alternate screen, device answers, keyboard translation and the bracketed-paste flag. `render()`
//! stays with the page until the browser crate replaces it; [`Screen::runs`] and [`style_of`] give that renderer the
//! same styled rows the JavaScript model produces.
//!
//! Cells are `Copy` values with a packed attribute, and the read accessors borrow the grid, so a write or a frame
//! never clones a screen. A cell whose `ch` is `'\0'` is the second column of a wide character and contributes no
//! glyph.

// Unicode 17.0 matches the page's JavaScript runtime baseline; the supplementary-key test pins the tables.
use unicode_properties::general_category::{GeneralCategoryGroup, UnicodeGeneralCategory};

/// How many lines of history the main screen keeps, as in the page's `scrollbackMax`.
pub const SCROLLBACK_MAX: usize = 3000;

const OSC_MAX_UNITS: usize = 4000;

const BASE16: [&str; 16] = [
    "#1e1e1e", "#cd3131", "#0dbc79", "#e5e510", "#2472c8", "#bc3fbc", "#11a8cd", "#e5e5e5",
    "#666666", "#f14c4c", "#23d18b", "#f5f543", "#3b8eea", "#d670d6", "#29b8db", "#ffffff",
];

const BOLD: u8 = 1;
const DIM: u8 = 2;
const ITALIC: u8 = 4;
const UNDERLINE: u8 = 8;
const INVERSED: u8 = 16;

/// A terminal colour: the default, one of the 256 palette entries, or 24-bit RGB.
///
/// The packed form keeps a cell small; [`Color::css`] produces the strings the page's styles use.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Hash)]
pub struct Color(u32);

impl Color {
    pub const DEFAULT: Color = Color(0);

    pub const fn indexed(index: u8) -> Color {
        Color(index as u32 + 1)
    }

    /// Bit 24 marks true colour, above every palette value (1 through 256).
    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color(0x0100_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32)
    }

    pub const fn is_default(self) -> bool {
        self.0 == 0
    }

    pub const fn index(self) -> Option<u8> {
        if self.0 >= 1 && self.0 <= 256 {
            Some((self.0 - 1) as u8)
        } else {
            None
        }
    }

    pub const fn rgb_value(self) -> Option<(u8, u8, u8)> {
        if self.0 >= 0x0100_0000 {
            Some(((self.0 >> 16) as u8, (self.0 >> 8) as u8, self.0 as u8))
        } else {
            None
        }
    }

    /// The CSS colour the page would have stored for this entry, or `None` for the default colour.
    pub fn css(self) -> Option<String> {
        if self.0 == 0 {
            return None;
        }
        if let Some(index) = self.index() {
            return Some(if index < 16 {
                BASE16[index as usize].to_owned()
            } else if index < 232 {
                const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                let i = index - 16;
                format!(
                    "rgb({},{},{})",
                    LEVELS[(i / 36) as usize],
                    LEVELS[((i / 6) % 6) as usize],
                    LEVELS[(i % 6) as usize]
                )
            } else {
                let grey = 8 + (index - 232) as u16 * 10;
                format!("rgb({grey},{grey},{grey})")
            });
        }
        let (r, g, b) = self.rgb_value().expect("colour above the palette is RGB");
        Some(format!("rgb({r},{g},{b})"))
    }
}

/// Per-cell look: foreground, background and the five SGR flags.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Attr {
    pub fg: Color,
    pub bg: Color,
    flags: u8,
}

impl Attr {
    pub const PLAIN: Attr = Attr {
        fg: Color::DEFAULT,
        bg: Color::DEFAULT,
        flags: 0,
    };

    pub const fn bold(self) -> bool {
        self.flags & BOLD != 0
    }

    pub const fn dim(self) -> bool {
        self.flags & DIM != 0
    }

    pub const fn italic(self) -> bool {
        self.flags & ITALIC != 0
    }

    pub const fn underline(self) -> bool {
        self.flags & UNDERLINE != 0
    }

    pub const fn inverse(self) -> bool {
        self.flags & INVERSED != 0
    }
}

/// One grid cell. `'\0'` in `ch` is the second column of the wide character before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub attr: Attr,
}

impl Cell {
    fn blank(attr: Attr) -> Cell {
        Cell { ch: ' ', attr }
    }
}

/// One run of identically styled text, as [`Screen::runs`] reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: String,
    pub cursor: bool,
}

/// The cursor as the screen has it after the last write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub x: usize,
    pub y: usize,
    pub visible: bool,
    /// The next printable character starts a new line; the cursor still sits on the last column.
    pub pending_wrap: bool,
}

/// Terminal modes the page tracks for its own input and rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modes {
    /// Application cursor keys (`CSI ? 1 h`): arrows are sent as `ESC O A` instead of `ESC [ A`.
    pub app_cursor: bool,
    /// `CSI ? 2004 h`: pastes are wrapped in `ESC [ 200 ~` and `ESC [ 201 ~`.
    pub bracketed_paste: bool,
}

/// A key event with just the fields [`key_input`] reads, matching the page's `KeyboardEvent` use.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyEvent<'a> {
    /// `KeyboardEvent.key`, for example `"a"`, `"Enter"` or `"ArrowUp"`.
    pub key: &'a str,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
    pub shift: bool,
    pub composing: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Text,
    Esc,
    Csi,
    Osc,
    OscEsc,
    Charset,
}

#[derive(Clone, Copy, Debug, Default)]
struct Saved {
    x: usize,
    y: usize,
    attr: Attr,
}

/// The screen model: visible grid, scrollback, alternate screen, cursor, modes and parser state.
pub struct Screen {
    rows: usize,
    cols: usize,
    main: Vec<Vec<Cell>>,
    alt: Option<Vec<Vec<Cell>>>,
    on_alt: bool,
    scrollback: Vec<Vec<Cell>>,
    x: usize,
    y: usize,
    pending_wrap: bool,
    top: usize,
    bottom: usize,
    attr: Attr,
    saved: Saved,
    cursor_visible: bool,
    app_cursor: bool,
    bracketed_paste: bool,
    state: State,
    params: String,
    osc: String,
    osc_units: usize,
    title: String,
    version: u64,
}

impl Screen {
    pub fn new(rows: usize, cols: usize) -> Screen {
        let mut screen = Screen {
            // The page's resizer enforces 2x10, but its constructor does not; one cell is enough to stay addressable.
            rows: rows.max(1),
            cols: cols.max(1),
            main: Vec::new(),
            alt: None,
            on_alt: false,
            scrollback: Vec::new(),
            x: 0,
            y: 0,
            pending_wrap: false,
            top: 0,
            bottom: 0,
            attr: Attr::PLAIN,
            saved: Saved::default(),
            cursor_visible: true,
            app_cursor: false,
            bracketed_paste: false,
            state: State::Text,
            params: String::new(),
            osc: String::new(),
            osc_units: 0,
            title: String::new(),
            version: 0,
        };
        screen.reset();
        screen
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    /// The visible grid: the alternate screen while a full-screen program is active, otherwise the main screen.
    pub fn lines(&self) -> &[Vec<Cell>] {
        self.screen_lines()
    }

    /// Lines that scrolled off the main screen, oldest first.
    pub fn scrollback(&self) -> &[Vec<Cell>] {
        &self.scrollback
    }

    pub fn cursor(&self) -> Cursor {
        Cursor {
            x: self.x,
            y: self.y,
            visible: self.cursor_visible,
            pending_wrap: self.pending_wrap,
        }
    }

    pub fn modes(&self) -> Modes {
        Modes {
            app_cursor: self.app_cursor,
            bracketed_paste: self.bracketed_paste,
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn on_alt(&self) -> bool {
        self.on_alt
    }

    /// Bumped by every write, resize and reset; the renderer caches lines by it.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Feed one chunk of terminal output. Device answers the program asked for go to `respond`.
    pub fn write(&mut self, chunk: &str, mut respond: impl FnMut(&str)) {
        for ch in chunk.chars() {
            self.step(ch, &mut respond);
        }
        self.version += 1;
    }

    pub fn reset(&mut self) {
        self.attr = Attr::PLAIN;
        self.main = self.blank_grid();
        self.alt = None;
        self.on_alt = false;
        self.scrollback.clear();
        self.x = 0;
        self.y = 0;
        self.pending_wrap = false;
        self.top = 0;
        self.bottom = self.rows - 1;
        self.saved = Saved::default();
        self.cursor_visible = true;
        self.app_cursor = false;
        self.bracketed_paste = false;
        self.state = State::Text;
        self.params.clear();
        self.osc.clear();
        self.osc_units = 0;
        self.title.clear();
        self.version += 1;
    }

    pub fn resize(&mut self, rows: usize, cols: usize) {
        let rows = rows.max(2);
        let cols = cols.max(10);
        if rows == self.rows && cols == self.cols {
            return;
        }
        self.cols = cols;
        for line in &mut self.main {
            fit_line(line, cols);
        }
        for line in &mut self.scrollback {
            fit_line(line, cols);
        }
        if let Some(alt) = self.alt.as_mut() {
            for line in alt {
                fit_line(line, cols);
            }
        }
        let active_main = !self.on_alt;
        fit_rows(
            &mut self.main,
            &mut self.scrollback,
            &mut self.y,
            active_main,
            true,
            rows,
            cols,
        );
        if let Some(alt) = self.alt.as_mut() {
            fit_rows(
                alt,
                &mut self.scrollback,
                &mut self.y,
                self.on_alt,
                false,
                rows,
                cols,
            );
        }
        self.rows = rows;
        self.top = 0;
        self.bottom = rows - 1;
        self.x = self.x.min(cols - 1);
        self.y = self.y.min(rows - 1);
        self.pending_wrap = false;
        self.version += 1;
    }

    /// The visible text, one line per row, with trailing whitespace and newlines removed.
    /// Scrollback is included only while the main screen is showing.
    pub fn text(&self, with_scrollback: bool) -> String {
        let include_scrollback = with_scrollback && !self.on_alt;
        let skip = if include_scrollback {
            0
        } else {
            self.scrollback.len()
        };
        let mut out = String::new();
        let lines = self
            .scrollback
            .iter()
            .chain(self.screen_lines().iter())
            .skip(skip);
        for (index, line) in lines.enumerate() {
            if index > 0 {
                out.push('\n');
            }
            let start = out.len();
            for cell in line {
                if cell.ch != '\0' {
                    out.push(cell.ch);
                }
            }
            let mut cut = out.len();
            for (offset, ch) in out[start..].char_indices().rev() {
                if !js_space(ch) {
                    break;
                }
                cut = start + offset;
            }
            out.truncate(cut);
        }
        while out.ends_with('\n') {
            out.pop();
        }
        out
    }

    /// The styled rows the renderer draws: runs of one look, with the cursor's cell marked.
    pub fn runs(&self, with_scrollback: bool) -> Vec<Vec<Run>> {
        let include_scrollback = with_scrollback && !self.on_alt;
        let skip = if include_scrollback {
            0
        } else {
            self.scrollback.len()
        };
        let offset = if include_scrollback {
            self.scrollback.len()
        } else {
            0
        };
        let lines = self
            .scrollback
            .iter()
            .chain(self.screen_lines().iter())
            .skip(skip);
        lines
            .enumerate()
            .map(|(row, line)| {
                let mut runs: Vec<Run> = Vec::new();
                for (col, cell) in line.iter().enumerate() {
                    if cell.ch == '\0' {
                        continue;
                    }
                    let cursor = self.cursor_visible
                        && row as i64 - offset as i64 == self.y as i64
                        && col == self.x;
                    let style = style_of(&cell.attr, cursor);
                    if let Some(last) = runs.last_mut()
                        && last.style == style
                        && !cursor
                        && !last.cursor
                    {
                        last.text.push(cell.ch);
                        continue;
                    }
                    runs.push(Run {
                        text: cell.ch.to_string(),
                        style,
                        cursor,
                    });
                }
                runs
            })
            .collect()
    }

    fn screen_lines(&self) -> &[Vec<Cell>] {
        match &self.alt {
            Some(alt) if self.on_alt => alt,
            _ => &self.main,
        }
    }

    fn active_lines_mut(&mut self) -> &mut Vec<Vec<Cell>> {
        if self.on_alt {
            self.alt.as_mut().expect("alternate screen is active")
        } else {
            &mut self.main
        }
    }

    fn blank_grid(&self) -> Vec<Vec<Cell>> {
        let row = vec![Cell::blank(Attr::PLAIN); self.cols];
        vec![row; self.rows]
    }

    fn bg_row(&self) -> Vec<Cell> {
        vec![Cell::blank(self.bg_only()); self.cols]
    }

    fn bg_only(&self) -> Attr {
        if self.attr.bg.is_default() {
            Attr::PLAIN
        } else {
            Attr {
                bg: self.attr.bg,
                ..Attr::PLAIN
            }
        }
    }

    fn save(&self) -> Saved {
        Saved {
            x: self.x,
            y: self.y,
            attr: self.attr,
        }
    }

    fn restore(&mut self) {
        self.x = self.saved.x;
        self.y = self.saved.y;
        self.attr = self.saved.attr;
    }

    fn newline(&mut self) {
        if self.y == self.bottom {
            self.scroll_up(1, self.top, self.bottom);
        } else if self.y < self.rows - 1 {
            self.y += 1;
        }
    }

    fn scroll_up(&mut self, count: usize, top: usize, bottom: usize) {
        let height = bottom - top + 1;
        let moves = count.min(height);
        for _ in 0..moves {
            let gone = self.active_lines_mut().remove(top);
            if !self.on_alt && top == 0 {
                self.scrollback.push(gone);
                if self.scrollback.len() > SCROLLBACK_MAX {
                    self.scrollback.remove(0);
                }
            }
            let blank = self.bg_row();
            self.active_lines_mut().insert(bottom, blank);
        }
        // Once the region has scrolled through, every further step pushes one blank row into the scrollback.
        let extra = count - moves;
        if extra > 0 && !self.on_alt && top == 0 {
            for _ in 0..extra.min(SCROLLBACK_MAX) {
                let blank = self.bg_row();
                self.scrollback.push(blank);
                if self.scrollback.len() > SCROLLBACK_MAX {
                    self.scrollback.remove(0);
                }
            }
        }
    }

    fn scroll_down(&mut self, count: usize, top: usize, bottom: usize) {
        // Past the region's height the blank region repeats; the extra steps cannot change the screen.
        for _ in 0..count.min(bottom - top + 1) {
            self.active_lines_mut().remove(bottom);
            let blank = self.bg_row();
            self.active_lines_mut().insert(top, blank);
        }
    }

    fn clear_cells(&mut self, row: usize, from: usize, to: usize) {
        let attr = self.bg_only();
        let line = &mut self.active_lines_mut()[row];
        for cell in &mut line[from..to] {
            *cell = Cell::blank(attr);
        }
    }

    fn put(&mut self, ch: char) {
        let width = if wide(ch) { 2 } else { 1 };
        if self.pending_wrap || self.x + width > self.cols {
            self.x = 0;
            self.newline();
            self.pending_wrap = false;
        }
        let attr = self.attr;
        let cols = self.cols;
        let x = self.x;
        let y = self.y;
        let line = &mut self.active_lines_mut()[y];
        line[x] = Cell { ch, attr };
        if width == 2 && x + 1 < cols {
            line[x + 1] = Cell { ch: '\0', attr };
        }
        self.x = x + width;
        if self.x >= cols {
            self.x = cols - 1;
            self.pending_wrap = true;
        }
    }

    fn step(&mut self, ch: char, respond: &mut dyn FnMut(&str)) {
        match self.state {
            State::Esc => {
                self.escape(ch);
                return;
            }
            State::Csi => {
                let parameter = ch.is_ascii_digit()
                    || matches!(ch, ';' | '?' | '>' | '=' | '!' | ':' | '<')
                    || (' '..='/').contains(&ch);
                if parameter {
                    self.params.push(ch);
                    return;
                }
                self.state = State::Text;
                let raw = std::mem::take(&mut self.params);
                self.csi(ch, &raw, respond);
                return;
            }
            State::Osc => {
                match ch {
                    '\x07' => {
                        self.end_osc();
                        return;
                    }
                    '\x1b' => {
                        self.state = State::OscEsc;
                        return;
                    }
                    _ => {}
                }
                if self.osc_units < OSC_MAX_UNITS {
                    self.osc.push(ch);
                    self.osc_units += ch.len_utf16();
                }
                return;
            }
            State::OscEsc => {
                self.end_osc();
                if ch != '\\' {
                    self.step(ch, respond);
                }
                return;
            }
            State::Charset => {
                self.state = State::Text;
                return;
            }
            State::Text => {}
        }
        match ch {
            '\x1b' => self.state = State::Esc,
            '\r' => {
                self.x = 0;
                self.pending_wrap = false;
            }
            '\n' | '\x0b' | '\x0c' => {
                self.pending_wrap = false;
                self.newline();
            }
            '\x08' => {
                if self.x > 0 {
                    self.x -= 1;
                }
                self.pending_wrap = false;
            }
            '\t' => {
                self.x = self.x / 8 * 8 + 8;
                self.x = self.x.min(self.cols - 1);
            }
            '\x07' | '\x00' | '\x0e' | '\x0f' => {}
            _ => {
                if ch >= ' ' && ch != '\x7f' {
                    self.put(ch);
                }
            }
        }
    }

    fn end_osc(&mut self) {
        let title = {
            let (code, rest) = self.osc.split_once(';').unwrap_or((&self.osc, ""));
            matches!(code, "0" | "2").then(|| rest.to_owned())
        };
        if let Some(title) = title {
            self.title = title;
        }
        self.osc.clear();
        self.osc_units = 0;
        self.state = State::Text;
    }

    fn escape(&mut self, ch: char) {
        self.state = State::Text;
        match ch {
            '[' => {
                self.state = State::Csi;
                self.params.clear();
            }
            ']' => {
                self.state = State::Osc;
                self.osc.clear();
                self.osc_units = 0;
            }
            '(' | ')' | '*' | '+' => self.state = State::Charset,
            '7' => self.saved = self.save(),
            '8' => {
                self.restore();
                self.pending_wrap = false;
            }
            'D' => self.newline(),
            'E' => {
                self.x = 0;
                self.newline();
            }
            'M' => {
                if self.y == self.top {
                    self.scroll_down(1, self.top, self.bottom);
                } else if self.y > 0 {
                    self.y -= 1;
                }
            }
            'c' => self.reset(),
            _ => {}
        }
    }

    fn csi(&mut self, final_byte: char, raw: &str, respond: &mut dyn FnMut(&str)) {
        let plain = match raw.chars().next() {
            Some('?' | '>' | '=' | '!') => &raw[1..],
            _ => raw,
        };
        let args: Vec<Option<i64>> = plain.split(';').map(parse_param).collect();
        let private = raw.starts_with('?');
        let row = self.y;
        self.pending_wrap = false;
        match final_byte {
            'A' => {
                let base = if self.y < self.top { 0 } else { self.top };
                self.y = base.max(self.y.saturating_sub(count(param(&args, 0, 1))));
            }
            'B' | 'e' => {
                let base = if self.y > self.bottom {
                    self.rows - 1
                } else {
                    self.bottom
                };
                self.y = base.min(self.y.saturating_add(count(param(&args, 0, 1))));
            }
            'C' | 'a' => {
                self.x = (self.cols - 1).min(self.x.saturating_add(count(param(&args, 0, 1))));
            }
            'D' => {
                self.x = self.x.saturating_sub(count(param(&args, 0, 1)));
            }
            'E' => {
                self.x = 0;
                self.y = (self.rows - 1).min(self.y.saturating_add(count(param(&args, 0, 1))));
            }
            'F' => {
                self.x = 0;
                self.y = self.y.saturating_sub(count(param(&args, 0, 1)));
            }
            'G' | '`' => {
                self.x = (count(param(&args, 0, 1)) - 1).min(self.cols - 1);
            }
            'd' => {
                self.y = (count(param(&args, 0, 1)) - 1).min(self.rows - 1);
            }
            'H' | 'f' => {
                self.y = (count(param(&args, 0, 1)) - 1).min(self.rows - 1);
                self.x = (count(param(&args, 1, 1)) - 1).min(self.cols - 1);
            }
            'J' => {
                let mode = args.first().copied().flatten().unwrap_or(0);
                match mode {
                    0 => {
                        self.clear_cells(row, self.x, self.cols);
                        for row in self.y + 1..self.rows {
                            self.clear_cells(row, 0, self.cols);
                        }
                    }
                    1 => {
                        self.clear_cells(row, 0, self.x + 1);
                        for row in 0..self.y {
                            self.clear_cells(row, 0, self.cols);
                        }
                    }
                    2 | 3 => {
                        for row in 0..self.rows {
                            self.clear_cells(row, 0, self.cols);
                        }
                        if mode == 3 {
                            self.scrollback.clear();
                        }
                    }
                    _ => {}
                }
            }
            'K' => match args.first().copied().flatten().unwrap_or(0) {
                0 => self.clear_cells(row, self.x, self.cols),
                1 => self.clear_cells(row, 0, self.x + 1),
                _ => self.clear_cells(row, 0, self.cols),
            },
            'L' => {
                if self.y >= self.top && self.y <= self.bottom {
                    self.scroll_down(count(param(&args, 0, 1)), self.y, self.bottom);
                }
            }
            'M' => {
                if self.y >= self.top && self.y <= self.bottom {
                    self.scroll_up(count(param(&args, 0, 1)), self.y, self.bottom);
                }
            }
            'P' => {
                let x = self.x;
                let cols = self.cols;
                let amount = count(param(&args, 0, 1)).min(cols - x);
                let blank = Cell::blank(self.bg_only());
                let line = &mut self.active_lines_mut()[row];
                line.drain(x..x + amount);
                line.resize(cols, blank);
            }
            '@' => {
                let x = self.x;
                let cols = self.cols;
                let amount = count(param(&args, 0, 1)).min(cols - x);
                let blank = Cell::blank(self.bg_only());
                let line = &mut self.active_lines_mut()[row];
                for _ in 0..amount {
                    line.insert(x, blank);
                }
                line.truncate(cols);
            }
            'X' => {
                let to = self
                    .x
                    .saturating_add(count(param(&args, 0, 1)))
                    .min(self.cols);
                self.clear_cells(row, self.x, to);
            }
            'S' => self.scroll_up(count(param(&args, 0, 1)), self.top, self.bottom),
            'T' => self.scroll_down(count(param(&args, 0, 1)), self.top, self.bottom),
            'r' => {
                let top = param(&args, 0, 1) - 1;
                let bottom = match args.get(1).copied().flatten() {
                    Some(value) if value > 0 => value,
                    _ => self.rows as i64,
                } - 1;
                if top < bottom && bottom < self.rows as i64 {
                    self.top = top as usize;
                    self.bottom = bottom as usize;
                    self.x = 0;
                    self.y = 0;
                }
            }
            's' => self.saved = self.save(),
            'u' => self.restore(),
            'm' => {
                if raw.is_empty() {
                    self.sgr(&[Some(0)]);
                } else {
                    self.sgr(&args);
                }
            }
            'n' => match args.first().copied().flatten() {
                Some(6) => {
                    let answer = format!("\x1b[{};{}R", self.y + 1, self.x + 1);
                    respond(&answer);
                }
                Some(5) => respond("\x1b[0n"),
                _ => {}
            },
            'c' => {
                if !raw.starts_with('>') {
                    respond("\x1b[?1;2c");
                }
            }
            'h' | 'l' if private => self.set_mode(&args, final_byte == 'h'),
            _ => {}
        }
    }

    fn set_mode(&mut self, args: &[Option<i64>], on: bool) {
        for mode in args.iter().flatten() {
            match mode {
                25 => self.cursor_visible = on,
                1 => self.app_cursor = on,
                2004 => self.bracketed_paste = on,
                1049 | 1047 | 47 => {
                    if on && self.alt.is_none() {
                        if *mode == 1049 {
                            self.saved = self.save();
                        }
                        self.alt = Some(self.blank_grid());
                        self.on_alt = true;
                        self.top = 0;
                        self.bottom = self.rows - 1;
                    } else if !on && self.alt.is_some() {
                        self.alt = None;
                        self.on_alt = false;
                        self.top = 0;
                        self.bottom = self.rows - 1;
                        if *mode == 1049 {
                            self.restore();
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn sgr(&mut self, args: &[Option<i64>]) {
        let mut attr = self.attr;
        let mut i = 0;
        while i < args.len() {
            let value = args[i].unwrap_or(0);
            match value {
                0 => attr = Attr::PLAIN,
                1 => attr.flags |= BOLD,
                2 => attr.flags |= DIM,
                3 => attr.flags |= ITALIC,
                4 => attr.flags |= UNDERLINE,
                7 => attr.flags |= INVERSED,
                22 => attr.flags &= !(BOLD | DIM),
                23 => attr.flags &= !ITALIC,
                24 => attr.flags &= !UNDERLINE,
                27 => attr.flags &= !INVERSED,
                30..=37 => attr.fg = Color::indexed((value - 30) as u8),
                90..=97 => attr.fg = Color::indexed((value - 90 + 8) as u8),
                39 => attr.fg = Color::DEFAULT,
                40..=47 => attr.bg = Color::indexed((value - 40) as u8),
                100..=107 => attr.bg = Color::indexed((value - 100 + 8) as u8),
                49 => attr.bg = Color::DEFAULT,
                38 | 48 => {
                    let target = if value == 38 {
                        &mut attr.fg
                    } else {
                        &mut attr.bg
                    };
                    match args.get(i + 1).copied().flatten() {
                        Some(5) => {
                            if let Some(index) = args.get(i + 2).copied().flatten() {
                                *target = Color::indexed(index as u8);
                                i += 2;
                            }
                        }
                        Some(2) => {
                            let r = args.get(i + 2).copied().flatten().map_or(0, |c| c as u8);
                            let g = args.get(i + 3).copied().flatten().map_or(0, |c| c as u8);
                            let b = args.get(i + 4).copied().flatten().map_or(0, |c| c as u8);
                            *target = Color::rgb(r, g, b);
                            i += 4;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            i += 1;
        }
        self.attr = attr;
    }
}

/// Translate a key event the way the page's terminal does, including the application cursor prefix.
/// A missing screen means the page had none, which is the same as `app_cursor == false`.
pub fn key_input(event: &KeyEvent<'_>, screen: Option<&Screen>) -> String {
    key_input_with(event, screen.is_some_and(|screen| screen.app_cursor))
}

/// [`key_input`] for a caller that only knows the application-cursor flag, such as the WebAssembly
/// seam, where the screen stays behind its exported handle.
pub fn key_input_with(event: &KeyEvent<'_>, app_cursor: bool) -> String {
    if event.meta || event.composing {
        return String::new();
    }
    let app = app_cursor;
    let mut value = if let Some(letter) = arrow_key(event.key) {
        let prefix = if app { "\x1bO" } else { "\x1b[" };
        format!("{prefix}{letter}")
    } else if let Some(sent) = named_key(event.key, event.shift) {
        sent.to_owned()
    } else if event.key.encode_utf16().count() == 1 || one_letter(event.key) {
        event.key.to_owned()
    } else {
        String::new()
    };
    if event.ctrl && !event.alt {
        if event.key.len() == 1 && event.key.as_bytes()[0].is_ascii_alphabetic() {
            let byte = event.key.as_bytes()[0].to_ascii_uppercase();
            value = char::from(byte - 64).to_string();
        } else {
            match event.key {
                " " | "@" => value = "\0".to_owned(),
                "[" => value = "\x1b".to_owned(),
                "\\" => value = "\x1c".to_owned(),
                "]" => value = "\x1d".to_owned(),
                "/" | "_" => value = "\x1f".to_owned(),
                _ => {}
            }
        }
    }
    if event.alt && !value.is_empty() && !event.ctrl {
        value.insert(0, '\x1b');
    }
    value
}

fn arrow_key(key: &str) -> Option<char> {
    Some(match key {
        "ArrowUp" => 'A',
        "ArrowDown" => 'B',
        "ArrowRight" => 'C',
        "ArrowLeft" => 'D',
        "Home" => 'H',
        "End" => 'F',
        _ => return None,
    })
}

fn named_key(key: &str, shift: bool) -> Option<&'static str> {
    Some(match key {
        "Enter" => "\r",
        "Backspace" => "\x7f",
        "Tab" => {
            if shift {
                "\x1b[Z"
            } else {
                "\t"
            }
        }
        "Escape" => "\x1b",
        "Delete" => "\x1b[3~",
        "PageUp" => "\x1b[5~",
        "PageDown" => "\x1b[6~",
        "Insert" => "\x1b[2~",
        "F1" => "\x1bOP",
        "F2" => "\x1bOQ",
        "F3" => "\x1bOR",
        "F4" => "\x1bOS",
        "F5" => "\x1b[15~",
        "F6" => "\x1b[17~",
        "F7" => "\x1b[18~",
        "F8" => "\x1b[19~",
        "F9" => "\x1b[20~",
        "F10" => "\x1b[21~",
        "F11" => "\x1b[23~",
        "F12" => "\x1b[24~",
        _ => return None,
    })
}

/// The page's `\p{L}` check for a single code point, from general categories rather than Rust's wider
/// `Alphabetic` property (which also admits some marks, numbers and symbols).
fn one_letter(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some(ch), None) if ch.general_category_group() == GeneralCategoryGroup::Letter
    )
}

/// The CSS declarations for a cell's look, moved onto the cursor when `cursor` is set.
pub fn style_of(attr: &Attr, cursor: bool) -> String {
    let mut fg = attr.fg.css();
    let mut bg = attr.bg.css();
    if attr.inverse() != cursor {
        let plain_fg = fg.take();
        fg = Some(bg.take().unwrap_or_else(|| "var(--term-bg)".to_owned()));
        bg = Some(plain_fg.unwrap_or_else(|| "var(--term-fg)".to_owned()));
    }
    let mut style = String::new();
    if let Some(fg) = fg {
        style.push_str("color:");
        style.push_str(&fg);
    }
    if let Some(bg) = bg {
        if !style.is_empty() {
            style.push(';');
        }
        style.push_str("background:");
        style.push_str(&bg);
    }
    if attr.bold() {
        push_style_part(&mut style, "font-weight:700");
    }
    if attr.dim() {
        push_style_part(&mut style, "opacity:.65");
    }
    if attr.italic() {
        push_style_part(&mut style, "font-style:italic");
    }
    if attr.underline() {
        push_style_part(&mut style, "text-decoration:underline");
    }
    style
}

/// The characters that take two columns: CJK, Hangul, fullwidth forms and most emoji.
pub fn wide(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x115f
            | 0x2329..=0x232a
            | 0x2e80..=0x303e
            | 0x3040..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe30..=0xfe4f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
            | 0x1f300..=0x1f64f
            | 0x1f900..=0x1f9ff
            | 0x20000..=0x3fffd
    )
}

fn fit_line(line: &mut Vec<Cell>, cols: usize) {
    line.truncate(cols);
    line.resize(cols, Cell::blank(Attr::PLAIN));
}

/// The page's resize adjustment: keep the cursor's line in sight, moving rows to and from the scrollback.
fn fit_rows(
    lines: &mut Vec<Vec<Cell>>,
    scrollback: &mut Vec<Vec<Cell>>,
    y: &mut usize,
    active: bool,
    is_main: bool,
    rows: usize,
    cols: usize,
) {
    while lines.len() > rows {
        if active && *y > 0 {
            let gone = lines.remove(0);
            if is_main {
                scrollback.push(gone);
            }
            *y -= 1;
        } else {
            lines.pop();
        }
    }
    while lines.len() < rows {
        if is_main
            && active
            && let Some(line) = scrollback.pop()
        {
            lines.insert(0, line);
            *y += 1;
            continue;
        }
        lines.push(vec![Cell::blank(Attr::PLAIN); cols]);
    }
}

fn push_style_part(style: &mut String, part: &str) {
    if !style.is_empty() {
        style.push(';');
    }
    style.push_str(part);
}

fn count(value: i64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn param(args: &[Option<i64>], index: usize, default: i64) -> i64 {
    match args.get(index).copied().flatten() {
        Some(value) if value > 0 => value,
        _ => default,
    }
}

/// `parseInt(part, 10)`: leading whitespace and sign are allowed, and parsing stops at the first non-digit.
fn parse_param(part: &str) -> Option<i64> {
    let part = part.trim_start();
    let bytes = part.as_bytes();
    let (negative, digits) = match bytes {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, bytes),
    };
    let mut value: i64 = 0;
    let mut any = false;
    for byte in digits {
        if !byte.is_ascii_digit() {
            break;
        }
        any = true;
        value = value
            .saturating_mul(10)
            .saturating_add(i64::from(byte - b'0'));
    }
    any.then_some(if negative { -value } else { value })
}

/// The page trims with JavaScript's `\s`, which differs from Rust's `char::is_whitespace` at NEL and BOM.
fn js_space(ch: char) -> bool {
    matches!(
        ch,
        '\u{09}'..='\u{0d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // FNV-1a 64, the checksum shared with the Node audits below.
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x100_0000_01b3;

    fn feed_code(hash: &mut u64, code: u32) {
        for shift in (0..32).step_by(8) {
            *hash ^= u64::from((code >> shift) & 0xff);
            *hash = hash.wrapping_mul(FNV_PRIME);
        }
    }

    fn feed_text(hash: &mut u64, text: &str) {
        for byte in text.bytes() {
            *hash ^= u64::from(byte);
            *hash = hash.wrapping_mul(FNV_PRIME);
        }
    }

    fn feed(rows: usize, cols: usize, data: &str) -> Screen {
        let mut screen = Screen::new(rows, cols);
        screen.write(data, |_| {});
        screen
    }

    fn screen(data: &str) -> Screen {
        feed(4, 20, data)
    }

    fn trimmed(screen: &Screen) -> Vec<String> {
        screen
            .lines()
            .iter()
            .map(|line| {
                line.iter()
                    .filter(|cell| cell.ch != '\0')
                    .map(|cell| cell.ch)
                    .collect::<String>()
                    .trim_end_matches(js_space)
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn cells_stay_one_small_copy_value() {
        assert!(std::mem::size_of::<Cell>() <= 16);
    }

    #[test]
    fn the_cursor_moves_erases_and_overwrites_like_a_shell_expects() {
        assert_eq!(
            screen("hello\r\nworld\x1b[1;3HX\x1b[2;1H\x1b[K").text(false),
            "heXlo"
        );
        assert_eq!(screen("abc\x1b[2D\x1b[1P").text(false), "ac");
        assert_eq!(screen("abc\x1b[1G\x1b[2@").text(false), "  abc");
    }

    #[test]
    fn colours_come_out_as_the_css_the_page_expects() {
        let s = screen("\x1b[1;31mR\x1b[0m\x1b[38;5;208mO\x1b[38;2;1;2;3mT\x1b[7mI");
        let cells = &s.lines()[0][..4];
        assert_eq!(cells[0].ch, 'R');
        assert_eq!(cells[0].attr.fg, Color::indexed(1));
        assert_eq!(cells[0].attr.fg.css().as_deref(), Some("#cd3131"));
        assert!(cells[0].attr.bold());
        assert!(!cells[0].attr.inverse());
        assert_eq!(cells[1].attr.fg.css().as_deref(), Some("rgb(255,135,0)"));
        assert_eq!(cells[2].attr.fg.css().as_deref(), Some("rgb(1,2,3)"));
        assert!(cells[3].attr.inverse());
        assert_eq!(cells[3].attr.fg.css().as_deref(), Some("rgb(1,2,3)"));
        assert_eq!(
            style_of(&cells[3].attr, false),
            "color:var(--term-bg);background:rgb(1,2,3)"
        );
        assert_eq!(
            style_of(&cells[0].attr, false),
            "color:#cd3131;font-weight:700"
        );
    }

    #[test]
    fn the_cursor_swaps_colours_and_flags_add_up_in_order() {
        let s = screen("\x1b[1;2;3;4mX");
        assert_eq!(
            style_of(&s.lines()[0][0].attr, false),
            "font-weight:700;opacity:.65;font-style:italic;text-decoration:underline"
        );
        assert_eq!(
            style_of(&s.lines()[0][1].attr, true),
            "color:var(--term-bg);background:var(--term-fg)"
        );
    }

    #[test]
    fn wide_characters_take_two_cells_and_lines_wrap_at_the_edge() {
        let s = feed(4, 5, "中文ab");
        assert_eq!(s.text(false), "中文a\nb");
        assert_eq!((s.cursor().x, s.cursor().y), (1, 1));
    }

    #[test]
    fn full_screen_programs_get_the_alternate_screen_and_cursor_back() {
        let mut s = screen("shell");
        s.write("\x1b[?1049h\x1b[2Jvim", |_| {});
        assert!(s.on_alt());
        // Entering the alternate screen keeps the column; the program moves the cursor itself.
        assert_eq!(s.text(true), "     vim");
        s.write("\x1b[?1049l", |_| {});
        assert!(!s.on_alt());
        assert_eq!(s.text(true), "shell");
        assert_eq!(s.cursor().x, 5);
    }

    #[test]
    fn a_scroll_region_scrolls_only_its_own_lines() {
        let s = screen("top\r\n1\r\n2\r\nbottom\x1b[2;3r\x1b[3;1H\n");
        assert_eq!(trimmed(&s), vec!["top", "2", "", "bottom"]);
    }

    #[test]
    fn shrinking_keeps_the_cursor_line_and_the_scrollback() {
        let data = (0..8)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\r\n");
        let mut s = Screen::new(4, 20);
        s.write(&data, |_| {});
        assert_eq!(s.scrollback().len(), 4);
        s.resize(2, 20);
        assert_eq!(trimmed(&s), vec!["line6", "line7"]);
        assert_eq!(s.scrollback().len(), 6);
        let all = (0..8)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(s.text(true), all);
    }

    #[test]
    fn scrollback_keeps_the_last_three_thousand_lines() {
        let mut s = Screen::new(2, 10);
        for _ in 0..3100 {
            s.write("\n", |_| {});
        }
        assert_eq!(s.scrollback().len(), SCROLLBACK_MAX);
    }

    #[test]
    fn a_huge_scroll_count_still_moves_blank_rows_into_the_scrollback() {
        let mut s = Screen::new(2, 10);
        s.write("a\r\nb", |_| {});
        s.write("\x1b[3100S", |_| {});
        assert_eq!(s.scrollback().len(), SCROLLBACK_MAX);
        assert_eq!(s.text(true), "");
    }

    #[test]
    fn the_shell_gets_its_cursor_and_device_answers() {
        let mut s = Screen::new(10, 3);
        let mut got = Vec::new();
        s.write("ab\x1b[6n\x1b[c", |answer| got.push(answer.to_owned()));
        assert_eq!(got, vec!["\x1b[1;3R", "\x1b[?1;2c"]);
        got.clear();
        s.write("\x1b[>c\x1b[5n", |answer| got.push(answer.to_owned()));
        assert_eq!(got, vec!["\x1b[0n"]);
    }

    #[test]
    fn osc_titles_are_kept_for_codes_zero_and_two() {
        let mut s = screen("");
        s.write("\x1b]0;first\x07", |_| {});
        assert_eq!(s.title(), "first");
        s.write("\x1b]2;two;parts\x1b\\", |_| {});
        assert_eq!(s.title(), "two;parts");
        s.write("\x1b]1;ignored\x07", |_| {});
        assert_eq!(s.title(), "two;parts");
        s.write("\x1b]0;cut\x1bX", |_| {});
        assert_eq!(s.title(), "cut");
        assert_eq!(s.text(false), "X");
    }

    #[test]
    fn private_modes_track_the_cursor_and_bracketed_paste() {
        let mut s = screen("");
        s.write("\x1b[?25l\x1b[?2004h", |_| {});
        assert!(!s.cursor().visible);
        assert!(s.modes().bracketed_paste);
        s.write("\x1b[?25h\x1b[?2004l", |_| {});
        assert!(s.cursor().visible);
        assert!(!s.modes().bracketed_paste);
    }

    #[test]
    fn a_reset_escape_clears_the_screen_modes_and_title() {
        let mut s = Screen::new(2, 10);
        s.write(
            "\x1b]0;t\x07\x1b[?1h\x1b[?2004h\x1b[?25la\r\nb\r\nc",
            |_| {},
        );
        assert!(!s.scrollback().is_empty());
        let before = s.version();
        s.write("\x1bc", |_| {});
        assert_eq!(s.title(), "");
        assert_eq!(s.modes(), Modes::default());
        assert!(s.cursor().visible);
        assert_eq!(s.text(true), "");
        assert_eq!((s.cursor().x, s.cursor().y), (0, 0));
        assert!(s.scrollback().is_empty());
        assert!(s.version() > before);
    }

    #[test]
    fn erasing_keeps_the_background_colour() {
        let mut s = Screen::new(2, 10);
        s.write("\x1b[44mX\x1b[K", |_| {});
        for cell in &s.lines()[0][1..] {
            assert_eq!(cell.ch, ' ');
            assert_eq!(cell.attr.bg, Color::indexed(4));
            assert_eq!(cell.attr.fg, Color::DEFAULT);
        }
        assert_eq!(s.lines()[1][0].attr.fg, Color::DEFAULT);
    }

    #[test]
    fn runs_mark_the_cursor_and_fold_wide_cells() {
        let s = feed(2, 6, "a中");
        let rows = s.runs(false);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0].text, "a中");
        assert_eq!(rows[0][0].style, "");
        assert!(!rows[0][0].cursor);
        assert_eq!(rows[0][1].text, " ");
        assert!(rows[0][1].cursor);
        assert_eq!(
            rows[0][1].style,
            "color:var(--term-bg);background:var(--term-fg)"
        );
        assert_eq!(rows[0][2].text, "  ");
        assert_eq!(rows[0][2].style, "");
    }

    #[test]
    fn keys_translate_like_the_terminal_sends_them() {
        let mut s = Screen::new(3, 10);
        let key = |key: &'static str| KeyEvent {
            key,
            ..KeyEvent::default()
        };
        assert_eq!(key_input(&key("ArrowUp"), Some(&s)), "\x1b[A");
        s.write("\x1b[?1h", |_| {});
        assert_eq!(key_input(&key("ArrowUp"), Some(&s)), "\x1bOA");
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: "c",
                    ctrl: true,
                    ..Default::default()
                },
                Some(&s)
            ),
            "\x03"
        );
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: "b",
                    alt: true,
                    ..Default::default()
                },
                Some(&s)
            ),
            "\x1bb"
        );
        assert_eq!(key_input(&key("F5"), Some(&s)), "\x1b[15~");
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: "Tab",
                    shift: true,
                    ..Default::default()
                },
                Some(&s)
            ),
            "\x1b[Z"
        );
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: "a",
                    ctrl: true,
                    alt: true,
                    ..Default::default()
                },
                Some(&s)
            ),
            "a"
        );
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: "a",
                    meta: true,
                    ..Default::default()
                },
                Some(&s)
            ),
            ""
        );
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: "a",
                    composing: true,
                    ..Default::default()
                },
                Some(&s)
            ),
            ""
        );
    }

    #[test]
    fn key_input_follows_the_pages_character_rule() {
        let key = |key: &'static str| KeyEvent {
            key,
            ..KeyEvent::default()
        };
        assert_eq!(key_input(&key("😀"), None), "");
        assert_eq!(key_input(&key("𐐀"), None), "𐐀");
        assert_eq!(key_input(&key("ж"), None), "ж");
        assert_eq!(key_input(&key("Enter"), None), "\r");
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: " ",
                    ctrl: true,
                    ..Default::default()
                },
                None
            ),
            "\0"
        );
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: "[",
                    ctrl: true,
                    ..Default::default()
                },
                None
            ),
            "\x1b"
        );
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: "/",
                    ctrl: true,
                    ..Default::default()
                },
                None
            ),
            "\x1f"
        );
    }

    // Node 24.19.0 (Unicode 17.0) against src/freehand/web/terminal.js: FNV-1a 64 over the UTF-32LE bytes of
    // every valid scalar for which wide() is true, plus the page's 12 accepted ranges and their edges.
    #[test]
    fn wide_matches_the_page_over_every_unicode_scalar() {
        const RANGES: &[(u32, u32)] = &[
            (0x1100, 0x115f),
            (0x2329, 0x232a),
            (0x2e80, 0x303e),
            (0x3040, 0xa4cf),
            (0xac00, 0xd7a3),
            (0xf900, 0xfaff),
            (0xfe30, 0xfe4f),
            (0xff00, 0xff60),
            (0xffe0, 0xffe6),
            (0x1f300, 0x1f64f),
            (0x1f900, 0x1f9ff),
            (0x20000, 0x3fffd),
        ];
        let mut count = 0u64;
        let mut hash = FNV_OFFSET;
        for code in 0..=0x10FFFF {
            if let Some(ch) = char::from_u32(code)
                && wide(ch)
            {
                count += 1;
                feed_code(&mut hash, code);
            }
        }
        assert_eq!(count, 174_379);
        assert_eq!(hash, 0x2a3a_5613_d70a_e9b7);
        for &(start, end) in RANGES {
            assert!(wide(char::from_u32(start).unwrap()), "start U+{start:04X}");
            assert!(wide(char::from_u32(end).unwrap()), "end U+{end:04X}");
            assert!(
                !wide(char::from_u32(start - 1).unwrap()),
                "before U+{start:04X}"
            );
            assert!(!wide(char::from_u32(end + 1).unwrap()), "after U+{end:04X}");
        }
        assert!(!wide('\0'));
        assert!(!wide(char::MAX));
    }

    // Node 24.19.0: each n fed to a real Screen as CSI 38;5;n m and read back from the cell's fg; FNV-1a 64
    // over "n:css\n" for every palette entry.
    #[test]
    fn indexed_css_matches_the_palette_the_screen_observes() {
        let mut count = 0u64;
        let mut hash = FNV_OFFSET;
        for n in 0u16..=255 {
            let css = Color::indexed(n as u8)
                .css()
                .expect("every indexed colour has CSS");
            count += 1;
            feed_text(&mut hash, &format!("{n}:{css}\n"));
        }
        assert_eq!(count, 256);
        assert_eq!(hash, 0x06f3_232a_e8c1_8075);
        let expected: [(u8, &str); 13] = [
            (0, "#1e1e1e"),
            (1, "#cd3131"),
            (7, "#e5e5e5"),
            (8, "#666666"),
            (15, "#ffffff"),
            (16, "rgb(0,0,0)"),
            (17, "rgb(0,0,95)"),
            (21, "rgb(0,0,255)"),
            (51, "rgb(0,255,255)"),
            (231, "rgb(255,255,255)"),
            (232, "rgb(8,8,8)"),
            (233, "rgb(18,18,18)"),
            (255, "rgb(238,238,238)"),
        ];
        for (n, css) in expected {
            assert_eq!(Color::indexed(n).css().as_deref(), Some(css), "index {n}");
        }
    }

    // Node 24.19.0 (Unicode 17.0): keyInput({key: ch}, null) is non-empty exactly for lone supplementary
    // code points in General_Category Letter; FNV-1a 64 over those code points.
    #[test]
    fn supplementary_key_input_matches_the_pages_letter_category() {
        assert_eq!(unicode_properties::UNICODE_VERSION, (17, 0, 0));
        let mut count = 0u64;
        let mut hash = FNV_OFFSET;
        for code in 0x10000..=0x10FFFF {
            let ch = char::from_u32(code).expect("supplementary scalars are valid");
            let mut buf = [0u8; 4];
            let text: &str = ch.encode_utf8(&mut buf);
            let sent = key_input(
                &KeyEvent {
                    key: text,
                    ..KeyEvent::default()
                },
                None,
            );
            if !sent.is_empty() {
                assert_eq!(sent, text, "U+{code:04X}");
                count += 1;
                feed_code(&mut hash, code);
            }
        }
        assert_eq!(count, 96_691);
        assert_eq!(hash, 0x3020_9f14_f569_ae93);
        let mut number_buf = [0u8; 4];
        let number: &str = char::from_u32(0x10140)
            .unwrap()
            .encode_utf8(&mut number_buf);
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: number,
                    ..KeyEvent::default()
                },
                None
            ),
            ""
        );
        let mut letter_buf = [0u8; 4];
        let letter: &str = char::from_u32(0x10400)
            .unwrap()
            .encode_utf8(&mut letter_buf);
        assert_eq!(
            key_input(
                &KeyEvent {
                    key: letter,
                    ..KeyEvent::default()
                },
                None
            ),
            letter
        );
    }

    #[test]
    fn a_space_inside_csi_stays_a_parameter() {
        let mut s = Screen::new(2, 10);
        s.write("\x1b[ ?1h", |_| {});
        assert!(!s.modes().app_cursor);
        assert_eq!(s.text(false), "");
        s.write("X", |_| {});
        assert_eq!(s.text(false), "X");
    }
}
