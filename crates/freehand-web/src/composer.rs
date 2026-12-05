//! The browser composer: drafts, attached input, the suggestion menu, slash commands, send/queue/stop and the queue
//! cards, ported from the composer section of `src/freehand/web/app.js`.
//!
//! The DOM-free half keeps the rules the page applies to text, keys, attachments and drafts; the command table and
//! the menu's text rules live in [`crate::composer_commands`]. [`Composer`] binds that model to the `#composer` and
//! `#popup` markup in `index.html`; the host provides the conversation state, the session id and the HTTP transport,
//! so this module never opens a connection or starts a model turn by itself. Every request keeps the page's wire
//! shape: `POST /api/sessions/<id>/message` with `{mode, text, images}`, `.../interrupt` with `{}`,
//! `.../unqueue` with `{text, queue_id}` and `.../shell` with `{command, share}`.
//!
//! The transport is a plain JavaScript object with these properties:
//!
//! - `post(path, body) -> Promise<object>` (required): the page's `api()`; rejects with an `Error` for a failed
//!   request.
//! - `ensureSession() -> Promise<string|null>` (optional): creates or opens a conversation when none is set.
//! - `toast(text)` (optional): the page's toast; a waiting attachment is announced there.
//! - `pathFor(file) -> string` (optional): the desktop bridge's local path for a dropped file.
//! - `now() -> number` (optional): milliseconds for the double-click guard around Stop.
//!
//! State is whatever the page's conversation state carries for the composer: `busy`, `stopping`, `steer`,
//! `elsewhere`, `message_modes`, `queued` and `queued_messages`. SSE events are passed to [`Composer::apply_event`],
//! which only touches the parts the composer owns.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// The largest text file the composer reads into a message, as in the page's `TEXT_MAX`.
pub const TEXT_MAX: usize = 200_000;

/// The largest image, in bytes, the composer keeps for a message; the page's `4e6`.
pub const IMAGE_MAX: u64 = 4_000_000;

/// The most images one message takes; the page's "Eight images at most".
pub const IMAGES_MAX: usize = 8;

/// The most drafts the page keeps in local storage.
pub const DRAFT_KEYS_MAX: usize = 40;

/// The most sent messages the page keeps besides the session's own.
pub const SENT_MAX: usize = 100;

/// What the person asked the model to do with the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Steer,
    Queue,
}

impl Mode {
    pub fn parse(value: Option<&str>) -> Mode {
        match value {
            Some("queue") => Mode::Queue,
            _ => Mode::Steer,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Mode::Steer => "steer",
            Mode::Queue => "queue",
        }
    }
}

/// One image attached to the message: the base64 payload the request carries and the data URL the page draws.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Image {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    pub data: String,
    #[serde(default)]
    pub url: String,
}

/// One file attached to the message: local desktop references carry a path, browser text carries its contents.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AttachedFile {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// What is typed and attached for one conversation.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Draft {
    pub text: String,
    pub images: Vec<Image>,
    pub files: Vec<AttachedFile>,
}

/// The draft key the page uses: the session's id, or `new:` followed by the folder of a conversation not started yet.
pub fn draft_key(session: Option<&str>, cwd: Option<&str>) -> String {
    match session {
        Some(id) => id.to_owned(),
        None => format!("new:{}", cwd.unwrap_or("")),
    }
}

/// Drafts, their images and their local files, keyed the way the page keeps them.
#[derive(Debug, Default)]
pub struct DraftStore {
    pub texts: BTreeMap<String, String>,
    pub images: BTreeMap<String, Vec<Image>>,
    pub files: BTreeMap<String, Vec<AttachedFile>>,
    /// Keys whose text this tab changed, so saving leaves another tab's drafts alone.
    pub touched: BTreeSet<String>,
}

impl DraftStore {
    /// Writes the current input into the store; an empty input leaves no draft behind.
    pub fn keep(&mut self, key: &str, draft: &Draft, pending_image: bool, pending_file: bool) {
        let stored = self.texts.get(key).map(String::as_str).unwrap_or("");
        if stored != draft.text {
            self.touched.insert(key.to_owned());
        }
        if draft.text.is_empty() {
            self.texts.remove(key);
        } else {
            self.texts.insert(key.to_owned(), draft.text.clone());
        }
        if draft.images.is_empty() && !pending_image {
            self.images.remove(key);
        } else {
            self.images.insert(key.to_owned(), draft.images.clone());
        }
        if draft.files.is_empty() && !pending_file {
            self.files.remove(key);
        } else {
            self.files.insert(key.to_owned(), draft.files.clone());
        }
    }

    pub fn bring(&self, key: &str) -> Draft {
        Draft {
            text: self.texts.get(key).cloned().unwrap_or_default(),
            images: self.images.get(key).cloned().unwrap_or_default(),
            files: self.files.get(key).cloned().unwrap_or_default(),
        }
    }

    /// The page's `hasDraft()`: a title with only spaces is no draft.
    pub fn has(&self, key: &str) -> bool {
        self.texts
            .get(key)
            .is_some_and(|text| !text.trim().is_empty())
            || self.images.get(key).is_some_and(|list| !list.is_empty())
            || self.files.get(key).is_some_and(|list| !list.is_empty())
    }

    pub fn remove(&mut self, key: &str) {
        self.texts.remove(key);
        self.images.remove(key);
        self.files.remove(key);
        self.touched.insert(key.to_owned());
    }

    /// A message taken back while another conversation is open goes into that conversation's draft.
    pub fn merge_text(&mut self, key: &str, text: &str) {
        let existing = self.texts.get(key).cloned().unwrap_or_default();
        let merged = if existing.is_empty() {
            text.to_owned()
        } else {
            format!("{text}\n\n{existing}")
        };
        self.texts.insert(key.to_owned(), merged);
        self.touched.insert(key.to_owned());
    }

    pub fn extend(&mut self, key: &str, files: &[AttachedFile], images: &[Image]) {
        self.files
            .entry(key.to_owned())
            .or_default()
            .extend_from_slice(files);
        self.images
            .entry(key.to_owned())
            .or_default()
            .extend_from_slice(images);
    }

    pub fn put(&mut self, key: &str, draft: &Draft) {
        if draft.text.is_empty() {
            self.texts.remove(key);
        } else {
            self.texts.insert(key.to_owned(), draft.text.clone());
        }
        self.images.insert(key.to_owned(), draft.images.clone());
        self.files.insert(key.to_owned(), draft.files.clone());
        self.touched.insert(key.to_owned());
    }
}

/// The page's ↑/↓ history: this session's messages first, then this browser's from other sessions.
#[derive(Debug)]
pub struct Backlog {
    pub at: i64,
    pub list: Vec<String>,
    pub draft: String,
}

impl Default for Backlog {
    fn default() -> Backlog {
        Backlog {
            at: -1,
            list: Vec::new(),
            draft: String::new(),
        }
    }
}

impl Backlog {
    /// Returns the recalled text, or `None` when the key should move the caret as usual.
    pub fn step(
        &mut self,
        older: bool,
        value: &str,
        selection_start: usize,
        selection_end: usize,
        sent: &[String],
        sent_elsewhere: &[String],
    ) -> Option<String> {
        let before = slice_utf16(value, 0, selection_start);
        let after = slice_utf16(value, selection_end, utf16_len(value));
        if older && self.at < 0 && !before.is_empty() {
            return None;
        }
        if older {
            if before.contains('\n') {
                return None;
            }
        } else if self.at < 0 || after.contains('\n') {
            return None;
        }
        if self.at < 0 {
            let mut seen = BTreeSet::new();
            self.list.clear();
            for text in sent.iter().rev().chain(sent_elsewhere.iter().rev()) {
                if seen.insert(text.clone()) {
                    self.list.push(text.clone());
                }
            }
            self.draft = value.to_owned();
        }
        let next = self.at + if older { 1 } else { -1 };
        if next >= self.list.len() as i64 {
            return None;
        }
        self.at = next;
        Some(if next < 0 {
            self.draft.clone()
        } else {
            self.list[next as usize].clone()
        })
    }
}

/// What the conversation state says around the composer.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct UiState {
    #[serde(skip)]
    pub present: bool,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub stopping: bool,
    #[serde(default)]
    pub steer: bool,
    #[serde(default)]
    pub elsewhere: bool,
    #[serde(default)]
    pub message_modes: Option<Vec<String>>,
    #[serde(default)]
    pub queued: Option<Vec<String>>,
    #[serde(default)]
    pub queued_messages: Option<Vec<Waiting>>,
}

impl UiState {
    /// The page requires an explicit `queue` in the service's modes; an older service blocked the send instead of
    /// silently turning it into a steer.
    pub fn queue_supported(&self) -> bool {
        self.message_modes
            .as_ref()
            .is_some_and(|modes| modes.iter().any(|mode| mode == "queue"))
    }

    pub fn has_authoritative_queue(&self) -> bool {
        self.queued_messages.is_some()
    }
}

/// One message waiting below the composer; newer services give it an id and its images.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Waiting {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub images: Vec<WaitingImage>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct WaitingImage {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub picture: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub data: Option<String>,
    #[serde(default)]
    pub size: u64,
}

/// What a chosen file is to the composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Text,
    Other,
}

/// The HTTP body of a message, in the page's key order.
#[derive(Serialize)]
struct MessageBody<'a> {
    mode: &'a str,
    text: &'a str,
    images: Vec<ImagePayload<'a>>,
}

#[derive(Serialize)]
struct ImagePayload<'a> {
    name: &'a str,
    data: &'a str,
}

/// The exact JSON body `send()` posts: `{mode, text, images: [{name, data}]}`.
pub fn message_json(mode: Mode, text: &str, files: &[AttachedFile], images: &[Image]) -> String {
    let text = with_files(text.trim(), files);
    let body = MessageBody {
        mode: mode.as_str(),
        text: &text,
        images: images
            .iter()
            .map(|image| ImagePayload {
                name: &image.name,
                data: &image.data,
            })
            .collect(),
    };
    serde_json::to_string(&body).expect("a message body is serializable")
}

/// The page's model-facing text: local paths, or text contents fenced under their file name.
pub fn with_files(text: &str, files: &[AttachedFile]) -> String {
    let mut blocks = Vec::with_capacity(files.len() + 1);
    if !text.is_empty() {
        blocks.push(text.to_owned());
    }
    for file in files {
        if let Some(path) = &file.path {
            blocks.push(quote_path(path));
            continue;
        }
        let content = file.text.as_deref().unwrap_or("");
        let longest = longest_backticks(content).max(2);
        let fence = "`".repeat(longest + 1);
        let language = language_of(&file.name).unwrap_or("").to_ascii_lowercase();
        blocks.push(format!(
            "{}:\n{fence}{language}\n{}\n{fence}",
            file.name,
            content.strip_suffix('\n').unwrap_or(content)
        ));
    }
    blocks.join("\n\n")
}

fn longest_backticks(text: &str) -> usize {
    let mut longest = 0;
    let mut run = 0;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    longest
}

/// The page's `quotePath()`: a path with whitespace goes as a JSON string, so it survives the message parser.
pub fn quote_path(path: &str) -> String {
    if path.chars().any(char::is_whitespace) {
        serde_json::to_string(path).expect("a path is serializable")
    } else {
        path.to_owned()
    }
}

/// The page's `fileSize()`: bytes, kilobytes or megabytes with one decimal.
pub fn format_size(size: u64) -> String {
    if size < 1000 {
        format!("{size} B")
    } else if size < 1_000_000 {
        format!("{:.1} KB", size as f64 / 1000.0)
    } else {
        format!("{:.1} MB", size as f64 / 1_000_000.0)
    }
}

/// The page's `isText()`: text media types, text extensions and the bare names a project keeps as text.
pub fn is_text(name: &str, mime: &str) -> bool {
    let mime = mime.to_ascii_lowercase();
    if mime.starts_with("text/") || text_mime(&mime) || textish(name) {
        return true;
    }
    matches!(
        name.to_ascii_lowercase().as_str(),
        "makefile" | "dockerfile" | "license" | "readme" | "gemfile" | "procfile"
    )
}

/// The page's `/^image\/(png|jpeg|gif|webp)$/`.
pub fn is_image(mime: &str) -> bool {
    matches!(
        mime.to_ascii_lowercase().as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

pub fn kind(name: &str, mime: &str) -> Kind {
    if is_image(mime) {
        Kind::Image
    } else if !mime.to_ascii_lowercase().starts_with("image/") && is_text(name, mime) {
        Kind::Text
    } else {
        Kind::Other
    }
}

/// The page's attachment limit, if the file is read rather than referenced by path.
pub fn attachment_limit(kind: Kind) -> Option<u64> {
    match kind {
        Kind::Image => Some(IMAGE_MAX),
        Kind::Text => Some(TEXT_MAX as u64),
        Kind::Other => None,
    }
}

/// The error the page puts on a reading chip, before any read starts.
pub fn attachment_error(
    kind: Kind,
    size: u64,
    images: usize,
    pending_images: usize,
) -> Option<String> {
    match kind {
        Kind::Other => Some("Requires a local file path".to_owned()),
        Kind::Image => {
            if size > IMAGE_MAX {
                return Some(format!("Too large · limit {}", format_size(IMAGE_MAX)));
            }
            if images + pending_images > IMAGES_MAX {
                return Some("Eight images at most".to_owned());
            }
            None
        }
        Kind::Text => {
            if size > TEXT_MAX as u64 {
                return Some(format!(
                    "Too large · limit {}",
                    format_size(TEXT_MAX as u64)
                ));
            }
            None
        }
    }
}

/// Shift+Enter inside a list: the marker continues, or an empty item ends the list.
pub fn continue_list(text: &str, at: usize) -> Option<(String, usize)> {
    let at = byte_at(text, at);
    let start = text[..at].rfind('\n').map(|index| index + 1).unwrap_or(0);
    let end = text[at..]
        .find('\n')
        .map(|index| at + index)
        .unwrap_or(text.len());
    let line = &text[start..end];
    let indent_len = line
        .char_indices()
        .find(|(_, ch)| !ch.is_whitespace())
        .map(|(index, _)| index)
        .unwrap_or(line.len());
    let rest = &line[indent_len..];
    let (marker, marker_len, spaces) = list_marker(rest)?;
    let indent = &line[..indent_len];
    if at < start + indent_len + marker_len {
        return None;
    }
    let content = &line[indent_len + marker_len..];
    if content.trim().is_empty() {
        let new = format!(
            "{}{}",
            &text[..start],
            &text[start + indent_len + marker_len..]
        );
        let caret = utf16_len(&text[..start]);
        return Some((new, caret));
    }
    let insert = format!("\n{indent}{marker}{}", " ".repeat(spaces));
    let mut out = String::with_capacity(text.len() + insert.len());
    out.push_str(&text[..at]);
    out.push_str(&insert);
    out.push_str(&text[at..]);
    let caret = at + utf16_len(&insert);
    Some((out, caret))
}

/// Parses the marker after the indentation and returns the next marker plus the marker's byte length.
fn list_marker(rest: &str) -> Option<(String, usize, usize)> {
    let bytes = rest.as_bytes();
    let mut index = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() && index < 3 {
        index += 1;
    }
    if index > 0 && index < bytes.len() && matches!(bytes[index], b'.' | b')') {
        let punctuation = bytes[index] as char;
        let number: u32 = rest[..index].parse().ok()?;
        index += 1;
        let spaces = spaces_len(&rest[index..])?;
        let marker = format!("{}{punctuation}", number + 1);
        return Some((marker, index + spaces, spaces));
    }
    let first = rest.chars().next()?;
    if matches!(first, '-' | '*' | '•') {
        let spaces = spaces_len(&rest[first.len_utf8()..])?;
        return Some((first.to_string(), first.len_utf8() + spaces, spaces));
    }
    None
}

fn spaces_len(text: &str) -> Option<usize> {
    let spaces = text.chars().take_while(|ch| *ch == ' ').count();
    if spaces == 0 { None } else { Some(spaces) }
}

/// The page's `splitMessageFiles()`: local file references written into a message become cards again.
pub fn split_message_files(text: &str) -> (String, Vec<AttachedFile>) {
    let mut chunks = split_blank_chunks(text);
    let mut files = Vec::new();
    let mut fence: Option<String> = None;
    for index in (0..chunks.len()).step_by(2) {
        let block = chunks[index].clone();
        let in_code = fence.is_some();
        update_fence(&block, &mut fence);
        if in_code
            || fence.is_some()
            || block
                .lines()
                .any(|line| line.starts_with("    ") || line.starts_with('\t'))
        {
            continue;
        }
        let source = block.trim();
        let Some(tokens) = path_tokens(source) else {
            continue;
        };
        let parsed: Option<Vec<AttachedFile>> =
            tokens.iter().map(|token| message_file(token)).collect();
        let Some(parsed) = parsed else {
            continue;
        };
        files.extend(parsed);
        chunks[index].clear();
        if index > 0 {
            chunks[index - 1].clear();
        } else if index + 1 < chunks.len() {
            chunks[index + 1].clear();
        }
    }
    if files.is_empty() {
        return (text.to_owned(), files);
    }
    (chunks.concat().trim().to_owned(), files)
}

fn split_blank_chunks(text: &str) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut rest = 0;
    while let Some((start, end)) = blank_separator(text, rest) {
        chunks.push(text[rest..start].to_owned());
        chunks.push(text[start..end].to_owned());
        rest = end;
    }
    chunks.push(text[rest..].to_owned());
    chunks
}

/// The page's `/\r?\n[ \t]*\r?\n/`: one blank line, with its optional carriage returns and spaces.
fn blank_separator(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut at = from;
    while at < bytes.len() {
        if bytes[at] == b'\n' {
            let mut index = at + 1;
            while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
                index += 1;
            }
            if index < bytes.len() && bytes[index] == b'\n' {
                return Some((at, index + 1));
            }
            if index + 1 < bytes.len() && bytes[index] == b'\r' && bytes[index + 1] == b'\n' {
                return Some((at, index + 2));
            }
        }
        if bytes[at] == b'\r' && at + 1 < bytes.len() && bytes[at + 1] == b'\n' {
            let mut index = at + 2;
            while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
                index += 1;
            }
            if index < bytes.len() && bytes[index] == b'\n' {
                return Some((at, index + 1));
            }
            if index + 1 < bytes.len() && bytes[index] == b'\r' && bytes[index + 1] == b'\n' {
                return Some((at, index + 2));
            }
        }
        at += 1;
    }
    None
}

fn update_fence(block: &str, fence: &mut Option<String>) {
    for line in block.lines() {
        let indent = line.chars().take_while(|ch| *ch == ' ').count();
        let line = &line[indent.min(3).min(line.len())..];
        let run = line
            .chars()
            .take_while(|ch| matches!(ch, '`' | '~'))
            .count();
        if run < 3 {
            continue;
        }
        let rest = &line[run..];
        match fence {
            None => *fence = Some(line[..run].to_owned()),
            Some(open) => {
                if open.starts_with(line.chars().next().unwrap_or('`'))
                    && run >= open.len()
                    && rest.trim().is_empty()
                {
                    *fence = None;
                }
            }
        }
    }
}

fn path_tokens(source: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < source.len() {
        let rest = &source[at..];
        let first = rest.chars().next()?;
        let token;
        if first == '"' {
            let mut end = 1;
            let mut escaped = false;
            for (index, ch) in rest.char_indices().skip(1) {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    end = index + 1;
                    break;
                }
            }
            if end == 1 {
                return None;
            }
            token = &rest[..end];
            at += end;
        } else {
            let end = rest
                .char_indices()
                .find(|(_, ch)| ch.is_whitespace() || *ch == '"')
                .map(|(index, _)| index)
                .unwrap_or(rest.len());
            if end == 0 {
                return None;
            }
            token = &rest[..end];
            at += end;
        }
        tokens.push(token.to_owned());
        let spaces = source[at..]
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map(|(index, _)| index)
            .unwrap_or(source.len() - at);
        if spaces == 0 && at < source.len() {
            return None;
        }
        at += spaces;
    }
    Some(tokens)
}

fn message_file(token: &str) -> Option<AttachedFile> {
    let path = if token.starts_with('"') {
        serde_json::from_str::<String>(token).ok()?
    } else {
        if token.chars().any(|ch| {
            ch.is_whitespace() || matches!(ch, '"' | '\'' | '`' | '|' | '<' | '>' | ';' | '$')
        }) {
            return None;
        }
        token.to_owned()
    };
    if path.chars().any(|ch| ch.is_control() || ch == '\u{7f}') {
        return None;
    }
    let bytes = path.as_bytes();
    let absolute = path.starts_with('/') && !path.starts_with("//");
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    if !(absolute || drive || path.starts_with("\\\\")) {
        return None;
    }
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())?;
    file_extension(name)?;
    Some(AttachedFile {
        name: name.to_owned(),
        path: Some(path),
        ..AttachedFile::default()
    })
}

/// The page's `\.(\w+)$` for a fenced block's language tag: word characters, underscores included, no length cap.
fn language_of(name: &str) -> Option<&str> {
    let (_, extension) = name.rsplit_once('.')?;
    if !extension.is_empty()
        && extension
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        Some(extension)
    } else {
        None
    }
}

/// The page's `\.([a-z0-9]{1,10})$/i` on a local file card.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn display_extension(name: &str) -> Option<&str> {
    let extension = file_extension(name)?;
    (extension.len() <= 10).then_some(extension)
}

fn file_extension(name: &str) -> Option<&str> {
    let (_, extension) = name.rsplit_once('.')?;
    if !extension.is_empty()
        && extension.len() <= 12
        && extension.chars().all(|ch| ch.is_ascii_alphanumeric())
    {
        Some(extension)
    } else {
        None
    }
}

fn textish(name: &str) -> bool {
    const EXTENSIONS: &[&str] = &[
        "txt",
        "md",
        "markdown",
        "rst",
        "log",
        "csv",
        "tsv",
        "json",
        "jsonl",
        "yaml",
        "yml",
        "toml",
        "ini",
        "cfg",
        "conf",
        "env",
        "xml",
        "html",
        "htm",
        "css",
        "scss",
        "less",
        "js",
        "mjs",
        "cjs",
        "jsx",
        "ts",
        "tsx",
        "py",
        "rb",
        "go",
        "rs",
        "java",
        "kt",
        "kts",
        "swift",
        "c",
        "h",
        "cc",
        "cpp",
        "hpp",
        "cs",
        "m",
        "mm",
        "php",
        "pl",
        "lua",
        "r",
        "sql",
        "sh",
        "bash",
        "zsh",
        "fish",
        "ps1",
        "bat",
        "vue",
        "svelte",
        "tex",
        "bib",
        "diff",
        "patch",
        "proto",
        "graphql",
        "gradle",
        "make",
        "mk",
        "cmake",
        "dockerfile",
        "gitignore",
        "lock",
    ];
    let lower = name.to_ascii_lowercase();
    EXTENSIONS
        .iter()
        .any(|extension| lower.ends_with(&format!(".{extension}")))
}

fn text_mime(mime: &str) -> bool {
    let Some(rest) = mime.strip_prefix("application/") else {
        return false;
    };
    let subtype = rest.split(';').next().unwrap_or("");
    const SIMPLE: [&str; 6] = ["json", "xml", "yaml", "toml", "javascript", "typescript"];
    const SECOND: [&str; 4] = ["yaml", "toml", "javascript", "typescript"];
    if SIMPLE.contains(&subtype) {
        return true;
    }
    if let Some(suffix) = subtype.strip_prefix("x-")
        && (SECOND.contains(&suffix) || matches!(suffix, "sh" | "sql"))
    {
        return true;
    }
    if matches!(subtype, "sh" | "sql") {
        return true;
    }
    if let Some((prefix, suffix)) = subtype.rsplit_once('+')
        && !prefix.is_empty()
        && prefix
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'))
        && matches!(suffix, "json" | "xml")
    {
        return true;
    }
    false
}

/// Inserts quoted paths at the caret, as the page does for a desktop drop.
pub fn insert_paths(
    text: &str,
    selection_start: usize,
    selection_end: usize,
    paths: &[String],
) -> (String, usize) {
    let at = byte_at(text, selection_start);
    let end = byte_at(text, selection_end);
    let before = &text[..at];
    let after = &text[end..];
    let joined = paths
        .iter()
        .map(|path| quote_path(path))
        .collect::<Vec<_>>()
        .join(" ");
    let pad = if !before.is_empty()
        && !before
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_whitespace())
    {
        " "
    } else {
        ""
    };
    let head = format!("{before}{pad}{joined}");
    let tail = if after.starts_with(' ') { "" } else { " " };
    (format!("{head}{tail}{after}"), utf16_len(&head) + 1)
}

/// A draft's images as the waiting card needs them.
pub fn waiting_images(images: &[Image]) -> Vec<WaitingImage> {
    images
        .iter()
        .map(|image| WaitingImage {
            name: image.name.clone(),
            picture: None,
            url: Some(image.url.clone()),
            data: Some(image.data.clone()),
            size: image.size,
        })
        .collect()
}

/// The `data:` URL the page rebuilds for a stored image.
pub fn data_url(image: &Image) -> String {
    if image.url.starts_with("data:") {
        return image.url.clone();
    }
    let mime = if image.name.to_ascii_lowercase().ends_with(".png") {
        "png"
    } else {
        "jpeg"
    };
    format!("data:image/{mime};base64,{}", image.data)
}

/// The selection indexes the browser reports are UTF-16 code units, not bytes.
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

fn byte_at(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        if units >= utf16 {
            return index;
        }
        units += ch.len_utf16();
    }
    text.len()
}

fn slice_utf16(text: &str, start: usize, end: usize) -> String {
    let start = byte_at(text, start);
    let end = byte_at(text, end);
    text[start.min(end)..end].to_owned()
}

/// The page's thousands separator for attachment titles.
#[cfg(target_arch = "wasm32")]
fn grouped(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(target_arch = "wasm32")]
pub use browser::Composer;

#[cfg(target_arch = "wasm32")]
mod browser {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, BTreeSet};
    use std::rc::{Rc, Weak};

    use js_sys::{Array, Date, Function, Object, Promise, Reflect};
    use serde::Deserialize;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::{JsFuture, spawn_local};
    use web_sys::{
        Blob, ClipboardEvent, Document, DragEvent, Element, Event, File, FileList, FileReader,
        HtmlButtonElement, HtmlInputElement, HtmlTextAreaElement, KeyboardEvent, MouseEvent, Node,
        Storage, Window,
    };

    use super::*;
    use crate::app_shell_wasm::request_json;
    use crate::composer_commands::{self, Effect, Item, ItemKind, ServerCommand};
    use crate::dispatch::{self, Route};

    const DOCUMENT_IDS: [&str; 10] = [
        "composer", "input", "send", "attach", "file", "thumbs", "outbox", "hint", "notice",
        "popup",
    ];

    /// The open popup and the file request it may be waiting for.
    #[derive(Default)]
    struct Menu {
        items: Vec<Item>,
        at: usize,
        pending: bool,
        generation: u64,
        /// Where a file mention's `@` starts, in UTF-16 units.
        start: usize,
    }

    /// One read in flight; it stays on the thumbs as a chip until it lands or is removed.
    struct Read {
        id: u64,
        key: String,
        name: String,
        image: bool,
        error: Option<String>,
        cancelled: bool,
    }

    /// A send that passed every guard, with what it took out of the input.
    struct SendStart {
        text: String,
        images: Vec<Image>,
        files: Vec<AttachedFile>,
        body: String,
        session: Option<String>,
    }

    struct Inner {
        document: Document,
        window: Window,
        transport: JsValue,
        storage: Option<Storage>,
        input: HtmlTextAreaElement,
        send: HtmlButtonElement,
        attach: Element,
        file: HtmlInputElement,
        thumbs: Element,
        outbox: Element,
        hint: Element,
        notice: Element,
        composer: Element,
        popup: Element,
        menu: Menu,
        state: UiState,
        state_epoch: u64,
        session: Option<String>,
        cwd: Option<String>,
        epoch: u64,
        view: Draft,
        store: DraftStore,
        reads: Vec<Read>,
        waiting: Vec<Waiting>,
        waiting_nodes: BTreeMap<String, Element>,
        sending: bool,
        sent_at: f64,
        sent: Vec<String>,
        sent_elsewhere: Vec<String>,
        backlog: Backlog,
        setting_input: Rc<Cell<bool>>,
        modifier: String,
        next_read: u64,
        save_generation: u64,
        weak_self: Weak<RefCell<Inner>>,
        closures: Vec<Closure<dyn FnMut(Event)>>,
        /// The one native desktop drop subscription, kept alive for the page's lifetime.
        desktop_drop: Option<Closure<dyn FnMut(JsValue, JsValue)>>,
    }

    /// The composer, bound to the page's `#composer` markup and the host's transport.
    #[wasm_bindgen]
    pub struct Composer {
        inner: Rc<RefCell<Inner>>,
    }

    #[wasm_bindgen]
    impl Composer {
        /// Binds the markup already in the document. `transport` is the object described in the module docs.
        #[wasm_bindgen(constructor)]
        pub fn new(transport: JsValue) -> Result<Composer, JsValue> {
            let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
            let document = window
                .document()
                .ok_or_else(|| JsValue::from_str("no document"))?;
            let mut elements = BTreeMap::new();
            for id in DOCUMENT_IDS {
                let element = document
                    .get_element_by_id(id)
                    .ok_or_else(|| JsValue::from_str(&format!("missing #{id}")))?;
                elements.insert(id, element);
            }
            let input = elements
                .remove("input")
                .unwrap()
                .dyn_into::<HtmlTextAreaElement>()
                .map_err(|_| JsValue::from_str("#input is not a textarea"))?;
            let file = elements
                .remove("file")
                .unwrap()
                .dyn_into::<HtmlInputElement>()
                .map_err(|_| JsValue::from_str("#file is not an input"))?;
            let send = elements
                .remove("send")
                .unwrap()
                .dyn_into::<HtmlButtonElement>()
                .map_err(|_| JsValue::from_str("#send is not a button"))?;
            let storage = window.local_storage().ok().flatten();
            let (store, sent_elsewhere) = load_storage(storage.as_ref());
            let modifier = if window
                .navigator()
                .user_agent()
                .unwrap_or_default()
                .contains("Mac")
            {
                "⌘".to_owned()
            } else {
                "Ctrl".to_owned()
            };
            let inner = Rc::new(RefCell::new(Inner {
                document,
                window,
                transport,
                storage,
                input,
                send,
                attach: elements.remove("attach").unwrap(),
                file,
                thumbs: elements.remove("thumbs").unwrap(),
                outbox: elements.remove("outbox").unwrap(),
                hint: elements.remove("hint").unwrap(),
                notice: elements.remove("notice").unwrap(),
                composer: elements.remove("composer").unwrap(),
                popup: elements.remove("popup").unwrap(),
                menu: Menu::default(),
                state: UiState::default(),
                state_epoch: 0,
                session: None,
                cwd: None,
                epoch: 0,
                view: Draft::default(),
                store,
                reads: Vec::new(),
                waiting: Vec::new(),
                waiting_nodes: BTreeMap::new(),
                sending: false,
                sent_at: 0.0,
                sent: Vec::new(),
                sent_elsewhere,
                backlog: Backlog::default(),
                setting_input: Rc::new(Cell::new(false)),
                modifier,
                next_read: 0,
                save_generation: 0,
                weak_self: Weak::new(),
                closures: Vec::new(),
                desktop_drop: None,
            }));
            inner.borrow_mut().weak_self = Rc::downgrade(&inner);
            let composer = Composer {
                inner: Rc::clone(&inner),
            };
            listen(&inner)?;
            listen_desktop(&inner)?;
            inner.borrow().hint()?;
            Ok(composer)
        }

        /// The conversation whose draft the composer shows; switching keeps each conversation's text and attachments.
        pub fn set_session(
            &self,
            session: Option<String>,
            cwd: Option<String>,
        ) -> Result<(), JsValue> {
            let mut inner = self.inner.borrow_mut();
            let before = inner.key();
            let after = draft_key(session.as_deref(), cwd.as_deref());
            if before != after {
                inner.keep_draft()?;
                inner.save_drafts();
                inner.session = session;
                inner.cwd = cwd;
                inner.epoch += 1;
                inner.bring_draft()?;
            } else {
                inner.session = session;
                inner.cwd = cwd;
            }
            Ok(())
        }

        /// Switches the conversation while keeping the input: the current draft moves to the new key
        /// instead of the old key being restored (the page's `openSession(id, carry = true)`).
        pub fn carry_session(
            &self,
            session: Option<String>,
            cwd: Option<String>,
        ) -> Result<(), JsValue> {
            let mut inner = self.inner.borrow_mut();
            let before = inner.key();
            let after = draft_key(session.as_deref(), cwd.as_deref());
            if before == after {
                inner.session = session;
                inner.cwd = cwd;
                return Ok(());
            }
            inner.keep_draft()?;
            inner.store.remove(&before);
            inner.session = session;
            inner.cwd = cwd;
            inner.epoch += 1;
            inner.keep_draft()?;
            inner.save_drafts();
            Ok(())
        }

        pub fn session(&self) -> Option<String> {
            self.inner.borrow().session.clone()
        }

        pub fn draft_key(&self) -> String {
            self.inner.borrow().key()
        }

        /// The page's conversation state; `null` is a page before a session, and clears the queue cards.
        pub fn set_state(&self, state: JsValue) -> Result<(), JsValue> {
            let parsed = parse_state(state)?;
            let mut inner = self.inner.borrow_mut();
            inner.state = parsed;
            inner.state_epoch += 1;
            inner.sync_waiting()?;
            inner.draw_send_button();
            inner.hint()
        }

        /// One SSE event, for the parts the composer owns: queue changes, delivered and returned messages.
        pub fn apply_event(&self, event: JsValue) -> Result<(), JsValue> {
            let parsed: WireEvent = serde_json::from_str(
                &js_sys::JSON::stringify(&event)?
                    .as_string()
                    .ok_or_else(|| JsValue::from_str("event is not an object"))?,
            )
            .unwrap_or_default();
            let mut inner = self.inner.borrow_mut();
            inner.apply_event(parsed)
        }

        /// Sends the input as the page does: `steer` now, or `queue` for its own turn after this one.
        pub async fn send(&self, mode: &str) -> Result<(), JsValue> {
            send_inner(Rc::clone(&self.inner), Mode::parse(Some(mode))).await
        }

        /// Asks the running turn to stop; the composer shows "Stopping…" until the state says otherwise.
        pub async fn stop(&self) -> Result<(), JsValue> {
            stop_inner(Rc::clone(&self.inner)).await
        }

        /// Starts reading the chosen files into the input; files a browser cannot open stay as failed chips.
        pub fn attach_files(&self, files: JsValue, as_paths: bool) -> Result<(), JsValue> {
            start_attach(Rc::clone(&self.inner), files, as_paths);
            Ok(())
        }

        pub fn set_sent(&self, sent: Vec<String>) {
            self.inner.borrow_mut().sent = sent;
        }

        pub fn value(&self) -> String {
            self.inner.borrow().view.text.clone()
        }

        pub fn pending_attachments(&self) -> usize {
            self.inner.borrow().pending_for_current()
        }

        pub fn failed_attachments(&self) -> usize {
            self.inner.borrow().failed_for_current()
        }

        /// Input writes and attachment changes land in the draft of the conversation that is open now.
        pub fn keep_draft(&self) -> Result<(), JsValue> {
            self.inner.borrow_mut().keep_draft()
        }

        pub fn bring_draft(&self) -> Result<(), JsValue> {
            self.inner.borrow_mut().bring_draft()
        }

        pub fn save_drafts(&self) {
            self.inner.borrow_mut().save_drafts();
        }

        /// Puts text and images back into the input, as a rewind or a failed send does.
        pub fn restore(&self, text: String, images: JsValue) -> Result<(), JsValue> {
            let images: Vec<WireImage> = if images.is_null() || images.is_undefined() {
                Vec::new()
            } else {
                js_sys::JSON::stringify(&images)?
                    .as_string()
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or_default()
            };
            let mut inner = self.inner.borrow_mut();
            if !text.is_empty() {
                inner.restore_user_message(&text)?;
            }
            for image in images {
                let mut added = Image {
                    name: image.name,
                    data: image.data,
                    ..Image::default()
                };
                added.url = image
                    .url
                    .filter(|url| !url.is_empty())
                    .unwrap_or_else(|| data_url(&added));
                inner.view.images.push(added);
            }
            if !text.is_empty() || !inner.view.images.is_empty() {
                inner.draw_thumbs()?;
            }
            Ok(())
        }

        /// Whether the draft has images, files or a read still in flight.
        pub fn has_attachments(&self) -> bool {
            let inner = self.inner.borrow();
            !inner.view.images.is_empty()
                || !inner.view.files.is_empty()
                || inner.pending_for_current() > 0
        }

        /// Whether the store holds a draft for `key`, including the open input.
        /// The current draft for the workbench's draft export: text, images and files as attached so far.
        pub fn draft_json(&self) -> Result<String, JsValue> {
            let inner = self.inner.borrow();
            let draft = inner.target_draft(&inner.key());
            serde_json::to_string(&draft)
                .map_err(|error| JsValue::from_str(&format!("draft export: {error}")))
        }

        pub fn has_draft(&self, key: &str) -> bool {
            let inner = self.inner.borrow();
            inner.store.has(key) || (key == inner.key() && !inner.view.text.is_empty())
        }

        /// Puts text into the input through the editing command, so Undo takes it back.
        pub fn set_input(&self, text: String, caret: Option<u32>) -> Result<(), JsValue> {
            let caret = caret
                .map(|caret| caret as usize)
                .unwrap_or_else(|| utf16_len(&text));
            let mut inner = self.inner.borrow_mut();
            inner.set_input(&text, caret)?;
            inner.grow()
        }

        /// The number of items the suggestion popup is showing.
        pub fn popup_items(&self) -> usize {
            self.inner.borrow().menu.items.len()
        }

        /// Whether a file mention is waiting for the server.
        pub fn file_pending(&self) -> bool {
            self.inner.borrow().menu.pending
        }

        pub fn hide_popup(&self) {
            self.inner.borrow_mut().hide_popup();
        }

        /// Routes one composer line: a message is left to `send()`, a shell line and a slash word are taken here.
        pub fn run_line(&self) -> Result<bool, JsValue> {
            let text = self.inner.borrow().input.value();
            let server = self.inner.borrow().server_commands();
            let server_names: Vec<String> = server
                .iter()
                .map(|command| format!("/{}", command.name).to_lowercase())
                .collect();
            let local = composer_commands::names();
            match dispatch::classify(&text, &local, &server_names) {
                Route::Message => Ok(false),
                Route::Shell(shell) => {
                    spawn_local(run_shell_inner(Rc::clone(&self.inner), text, shell));
                    Ok(true)
                }
                Route::Command => {
                    let name = text.split_whitespace().next().unwrap_or("");
                    if let Some(command) = composer_commands::find(name) {
                        run_effect(Rc::clone(&self.inner), command.effect)?;
                    }
                    let mut inner = self.inner.borrow_mut();
                    inner.set_input("", 0)?;
                    inner.grow()?;
                    Ok(true)
                }
                Route::Unknown { near } => {
                    let name = text.split_whitespace().next().unwrap_or("");
                    self.inner
                        .borrow_mut()
                        .notice(&composer_commands::unknown_notice(name, &near))?;
                    Ok(true)
                }
            }
        }

        /// Runs a local command by its name, for the quick switcher; returns whether it was one.
        pub fn run_command(&self, text: String) -> Result<bool, JsValue> {
            let name = text.split_whitespace().next().unwrap_or("");
            let Some(command) = composer_commands::find(name) else {
                return Ok(false);
            };
            run_effect(Rc::clone(&self.inner), command.effect)?;
            Ok(true)
        }

        /// Opens the "Keys and commands" dialog from the same rows the page showed.
        pub fn help(&self) -> Result<(), JsValue> {
            help(Rc::clone(&self.inner))
        }

        pub fn copy_last(&self) -> Result<(), JsValue> {
            copy_last(Rc::clone(&self.inner))
        }

        /// Reads images kept with the session back into the input, as a rewind does.
        pub async fn attach_stored(&self, names: JsValue) -> Result<(), JsValue> {
            let inner = Rc::clone(&self.inner);
            let session = self.inner.borrow().session.clone();
            let Some(session) = session else {
                return Ok(());
            };
            let names = if Array::is_array(&names) {
                Array::from(&names)
                    .iter()
                    .filter_map(|value| value.as_string())
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
            let mut images = Vec::new();
            for name in names {
                let path = format!("/api/sessions/{session}/images/{name}");
                let Ok(response) = JsFuture::from(window.fetch_with_str(&path)).await else {
                    continue;
                };
                let response: web_sys::Response = response.unchecked_into();
                if !response.ok() {
                    continue;
                }
                let Ok(blob) = response.blob() else {
                    continue;
                };
                let Ok(blob) = JsFuture::from(blob).await else {
                    continue;
                };
                let blob: Blob = blob.unchecked_into();
                let Ok(url) = read_blob(&blob).await else {
                    continue;
                };
                let data = url
                    .split_once(',')
                    .map(|(_, data)| data.to_owned())
                    .unwrap_or_default();
                images.push(Image {
                    name,
                    size: blob.size() as u64,
                    data,
                    url,
                });
            }
            if !images.is_empty() {
                let mut state = inner.borrow_mut();
                state.view.images.extend(images);
                state.draw_thumbs()?;
            }
            Ok(())
        }
    }

    /// The event shape `apply_event()` reads; unrelated fields are ignored.
    #[derive(Debug, Default, Deserialize)]
    struct WireEvent {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default)]
        state: Option<UiState>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        queued: bool,
        #[serde(default)]
        queue_id: Option<String>,
        #[serde(default)]
        texts: Vec<String>,
        #[serde(default)]
        images: Vec<WireImage>,
    }

    #[derive(Debug, Default, Deserialize)]
    struct WireImage {
        #[serde(default)]
        name: String,
        #[serde(default)]
        data: String,
        #[serde(default)]
        url: Option<String>,
    }

    fn parse_state(state: JsValue) -> Result<UiState, JsValue> {
        if state.is_null() || state.is_undefined() {
            return Ok(UiState::default());
        }
        let text = js_sys::JSON::stringify(&state)?
            .as_string()
            .ok_or_else(|| JsValue::from_str("state is not an object"))?;
        let mut parsed: UiState = serde_json::from_str(&text).unwrap_or_default();
        parsed.present = true;
        Ok(parsed)
    }

    fn load_storage(storage: Option<&Storage>) -> (DraftStore, Vec<String>) {
        let mut store = DraftStore::default();
        let Some(storage) = storage else {
            return (store, Vec::new());
        };
        let read = |key: &str| storage.get_item(key).ok().flatten();
        if let Some(text) = read("freehand.drafts") {
            store.texts = serde_json::from_str(&text).unwrap_or_default();
        }
        if let Some(text) = read("freehand.draftImages") {
            store.images = serde_json::from_str(&text).unwrap_or_default();
            for images in store.images.values_mut() {
                for image in images {
                    image.url = data_url(image);
                }
            }
        }
        if let Some(text) = read("freehand.draftFiles") {
            store.files = serde_json::from_str(&text).unwrap_or_default();
        }
        let sent = read("freehand.sent")
            .and_then(|text| serde_json::from_str::<Vec<serde_json::Value>>(&text).ok())
            .map(|all| {
                all.into_iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        (store, sent)
    }

    impl Inner {
        fn key(&self) -> String {
            draft_key(self.session.as_deref(), self.cwd.as_deref())
        }

        fn pending_for_current(&self) -> usize {
            let key = self.key();
            self.reads
                .iter()
                .filter(|read| read.key == key && !read.cancelled && read.error.is_none())
                .count()
        }

        fn failed_for_current(&self) -> usize {
            let key = self.key();
            self.reads
                .iter()
                .filter(|read| read.key == key && !read.cancelled && read.error.is_some())
                .count()
        }

        fn pending_images(&self, key: &str) -> usize {
            self.reads
                .iter()
                .filter(|read| {
                    read.key == key && read.image && !read.cancelled && read.error.is_none()
                })
                .count()
        }

        fn target_draft(&self, key: &str) -> Draft {
            if key == self.key() {
                self.view.clone()
            } else {
                self.store.bring(key)
            }
        }

        fn write_target(&mut self, key: &str, draft: Draft) {
            if key == self.key() {
                self.view = draft;
            } else {
                self.store.put(key, &draft);
            }
        }

        fn remember_sent(&mut self, text: &str) {
            let mut all: Vec<String> = self
                .sent_elsewhere
                .iter()
                .filter(|old| old.as_str() != text)
                .cloned()
                .collect();
            all.push(text.to_owned());
            if all.len() > SENT_MAX {
                all.drain(..all.len() - SENT_MAX);
            }
            self.sent_elsewhere = all;
            if let Some(storage) = &self.storage {
                let _ = storage.set_item(
                    "freehand.sent",
                    &serde_json::to_string(&self.sent_elsewhere).unwrap_or_default(),
                );
            }
        }

        fn toast(&self, text: &str) {
            if let Some(function) = transport_fn(&self.transport, "toast") {
                let _ = function.call1(&self.transport, &JsValue::from_str(text));
            }
        }

        fn now(&self) -> f64 {
            transport_fn(&self.transport, "now")
                .and_then(|function| function.call0(&self.transport).ok())
                .and_then(|value| value.as_f64())
                .unwrap_or_else(Date::now)
        }

        fn keep_draft(&mut self) -> Result<(), JsValue> {
            let key = self.key();
            let pending_image = self.reads.iter().any(|read| {
                read.key == key && read.image && !read.cancelled && read.error.is_none()
            });
            let pending_file = self.reads.iter().any(|read| {
                read.key == key && !read.image && !read.cancelled && read.error.is_none()
            });
            self.store
                .keep(&key, &self.view, pending_image, pending_file);
            self.schedule_save();
            Ok(())
        }

        fn bring_draft(&mut self) -> Result<(), JsValue> {
            self.backlog.at = -1;
            self.view = self.store.bring(&self.key());
            self.input.set_value(&self.view.text);
            self.draw_thumbs()?;
            self.grow()
        }

        fn set_input(&mut self, text: &str, caret: usize) -> Result<(), JsValue> {
            self.view.text = text.to_owned();
            self.setting_input.set(true);
            self.input.focus().ok();
            self.input
                .set_selection_range(0, utf16_len(&self.input.value()) as u32)
                .ok();
            let done = if text.is_empty() {
                self.exec_command("delete", "")
            } else {
                self.exec_command("insertText", text)
            };
            if !done {
                self.input.set_value(text);
            }
            self.setting_input.set(false);
            self.input
                .set_selection_range(caret as u32, caret as u32)
                .ok();
            Ok(())
        }

        /// `document.execCommand`, so a recalled message or a list marker stays one undo step.
        fn exec_command(&self, command: &str, value: &str) -> bool {
            Reflect::get(&self.document, &JsValue::from_str("execCommand"))
                .ok()
                .and_then(|function| function.dyn_into::<Function>().ok())
                .and_then(|function| {
                    function
                        .call3(
                            &self.document,
                            &JsValue::from_str(command),
                            &JsValue::from_bool(false),
                            &JsValue::from_str(value),
                        )
                        .ok()
                })
                .and_then(|result| result.as_bool())
                .unwrap_or(false)
        }

        fn grow(&mut self) -> Result<(), JsValue> {
            self.input.style().set_property("height", "auto")?;
            let inner_height = self
                .window
                .inner_height()
                .ok()
                .and_then(|height| height.as_f64())
                .unwrap_or(800.0);
            let limit = (inner_height * 0.4) as i32;
            let height = self.input.scroll_height().min(limit);
            self.input
                .style()
                .set_property("height", &format!("{height}px"))?;
            self.composer
                .class_list()
                .toggle_with_force("shell", self.view.text.starts_with('!'))?;
            self.draw_send_button();
            self.keep_draft()
        }

        fn typed(&self) -> bool {
            !self.view.text.trim().is_empty()
                || !self.view.images.is_empty()
                || !self.view.files.is_empty()
                || self.pending_for_current() > 0
        }

        fn draw_send_button(&self) {
            let busy = self.state.busy;
            let stopping = busy && self.state.stopping;
            let typed = self.typed();
            let stop = busy && !typed;
            let send = &self.send;
            let classes = send.class_list();
            let pending = self.pending_for_current() > 0;
            send.set_disabled((stop && stopping) || pending);
            let _ = classes.toggle_with_force("stopping", stop && stopping);
            let _ = classes.toggle_with_force("empty", !busy && !typed);
            let was_stop = classes.contains("stop");
            if was_stop != stop || send.first_child().is_none() {
                let _ = classes.toggle_with_force("stop", stop);
                if let Ok(icon) = icon(&self.document, if stop { "stop" } else { "send" }) {
                    let children = Array::new();
                    children.push(&icon);
                    send.replace_children_with_node(&children);
                }
            }
            let title = if stop {
                if stopping {
                    "Stopping…"
                } else {
                    "Stop (Esc)"
                }
            } else if busy {
                "Steer (Enter)"
            } else if self.state.elsewhere {
                "The model works on this session elsewhere; send once it is done"
            } else {
                "Send (Enter)"
            };
            send.set_title(title);
            send.set_attribute(
                "aria-label",
                if stop {
                    if stopping { "Stopping…" } else { "Stop" }
                } else {
                    "Send"
                },
            )
            .ok();
        }

        fn hint(&self) -> Result<(), JsValue> {
            let busy = self.state.busy;
            let stopping = busy && self.state.stopping;
            let modifier = &self.modifier;
            let text = if stopping {
                "Stopping…".to_owned()
            } else if busy && self.state.steer {
                format!("Enter steers · {modifier}Enter queues · Esc stops")
            } else if busy {
                format!("Enter sends for the next step · {modifier}Enter queues · Esc stops")
            } else if self.state.elsewhere {
                "Working in another Freehand window or terminal: followed here as it goes"
                    .to_owned()
            } else {
                format!("Enter sends · {modifier}Enter queues · Shift+Enter new line")
            };
            let span = self.document.create_element("span")?;
            span.set_text_content(Some(&text));
            self.hint.replace_children_with_node_1(&span);
            Ok(())
        }

        fn draw_stopping(&mut self) -> Result<(), JsValue> {
            self.draw_send_button();
            self.hint()
        }

        fn notice(&mut self, text: &str) -> Result<(), JsValue> {
            self.notice.replace_children_with_node(&Array::new());
            if text.is_empty() {
                self.notice.set_attribute("hidden", "")?;
                return Ok(());
            }
            self.notice.remove_attribute("hidden")?;
            let span = self.document.create_element("span")?;
            span.set_text_content(Some(text));
            self.notice.append_child(&span)?;
            let close = self.document.create_element("button")?;
            close.set_class_name("icon close");
            close.set_attribute("type", "button")?;
            close.set_attribute("aria-label", "Dismiss")?;
            close.set_text_content(Some("✕"));
            self.notice.append_child(&close)?;
            Ok(())
        }

        fn draw_thumbs(&mut self) -> Result<(), JsValue> {
            self.draw_send_button();
            self.keep_draft()?;
            let key = self.key();
            let reads: Vec<(u64, String, bool, Option<String>)> = self
                .reads
                .iter()
                .filter(|read| read.key == key && !read.cancelled)
                .map(|read| (read.id, read.name.clone(), read.image, read.error.clone()))
                .collect();
            self.thumbs.replace_children_with_node(&Array::new());
            let hidden =
                self.view.images.is_empty() && self.view.files.is_empty() && reads.is_empty();
            if hidden {
                self.thumbs.set_attribute("hidden", "")?;
            } else {
                self.thumbs.remove_attribute("hidden")?;
            }
            for (index, file) in self.view.files.clone().iter().enumerate() {
                let node = self.file_chip(file, index)?;
                self.thumbs.append_child(&node)?;
            }
            for (index, image) in self.view.images.clone().iter().enumerate() {
                let node = self.image_chip(image, index)?;
                self.thumbs.append_child(&node)?;
            }
            for (id, name, image, error) in reads {
                let node = self.read_chip(id, &name, image, error.as_deref())?;
                self.thumbs.append_child(&node)?;
            }
            Ok(())
        }

        fn file_chip(&self, file: &AttachedFile, index: usize) -> Result<Element, JsValue> {
            if let Some(path) = &file.path {
                return self.local_file_card(file, path, index);
            }
            let chip = el(&self.document, "span")?;
            chip.set_class_name("file");
            let text = file.text.as_deref().unwrap_or("");
            chip.set_attribute(
                "title",
                &format!(
                    "{} · {} characters, sent with the message",
                    file.name,
                    grouped(utf16_len(text))
                ),
            )?;
            let kind = el(&self.document, "span")?;
            kind.set_class_name("attachment-type");
            file_icon(&kind, &file.name);
            let name = el(&self.document, "span")?;
            name.set_text_content(Some(&file.name));
            let sub = el(&self.document, "small")?;
            sub.set_class_name("sub");
            let size = if file.size > 0 {
                format_size(file.size)
            } else {
                format!("{} chars", utf16_len(text))
            };
            sub.set_text_content(Some(&format!("Contents · {size}")));
            let remove = el(&self.document, "button")?;
            remove.set_text_content(Some("×"));
            remove.set_attribute("type", "button")?;
            remove.set_attribute("aria-label", &format!("Remove {}", file.name))?;
            remove.set_attribute("data-remove-file", &index.to_string())?;
            chip.append_child(&kind)?;
            chip.append_child(&name)?;
            chip.append_child(&sub)?;
            chip.append_child(&remove)?;
            Ok(chip)
        }

        fn local_file_card(
            &self,
            file: &AttachedFile,
            path: &str,
            index: usize,
        ) -> Result<Element, JsValue> {
            let card = el(&self.document, "figure")?;
            card.set_class_name("file-card");
            card.set_attribute("title", path)?;
            let preview = el(&self.document, "img")?;
            preview.set_class_name("file-card-preview");
            preview.set_attribute("alt", "")?;
            preview.set_attribute("hidden", "")?;
            let caption = el(&self.document, "figcaption")?;
            caption.set_class_name("file-card-caption");
            let kind = el(&self.document, "span")?;
            kind.set_class_name("file-card-type");
            file_icon(&kind, &file.name);
            let info = el(&self.document, "div")?;
            info.set_class_name("file-card-info");
            let name = el(&self.document, "span")?;
            name.set_class_name("file-card-name file-name");
            name.set_text_content(Some(&file.name));
            let meta = el(&self.document, "small")?;
            meta.set_class_name("file-card-meta");
            let extension = display_extension(&file.name)
                .map(|value| value.to_ascii_uppercase())
                .unwrap_or_default();
            let mut details = Vec::new();
            if !extension.is_empty() {
                details.push(extension);
            }
            if file.size > 0 {
                details.push(format_size(file.size));
            }
            let suffix = if details.is_empty() {
                String::new()
            } else {
                format!(" · {}", details.join(" · "))
            };
            meta.append_child(
                &self
                    .document
                    .create_text_node(&format!("Local file{suffix}")),
            )?;
            info.append_child(&name)?;
            info.append_child(&meta)?;
            let remove = el(&self.document, "button")?;
            remove.set_class_name("icon file-card-remove");
            remove.set_attribute("type", "button")?;
            remove.set_attribute("title", "Remove")?;
            remove.set_attribute("aria-label", &format!("Remove {}", file.name))?;
            remove.set_attribute("data-remove-file", &index.to_string())?;
            let close = icon(&self.document, "close")?;
            remove.append_child(close.as_ref())?;
            caption.append_child(&kind)?;
            caption.append_child(&info)?;
            caption.append_child(&remove)?;
            card.append_child(&preview)?;
            card.append_child(&caption)?;
            Ok(card)
        }

        fn image_chip(&self, image: &Image, index: usize) -> Result<Element, JsValue> {
            let figure = el(&self.document, "figure")?;
            figure.set_class_name("image-thumb");
            let preview = el(&self.document, "button")?;
            preview.set_class_name("image-preview");
            preview.set_attribute("type", "button")?;
            let size = if image.size > 0 {
                format!(" · {}", format_size(image.size))
            } else {
                String::new()
            };
            preview.set_attribute("title", &format!("{}{size}", image.name))?;
            preview.set_attribute("aria-haspopup", "dialog")?;
            let img = el(&self.document, "img")?;
            img.set_attribute("src", &data_url(image))?;
            img.set_attribute("alt", &image.name)?;
            preview.append_child(&img)?;
            let remove = el(&self.document, "button")?;
            remove.set_class_name("icon image-remove");
            remove.set_attribute("type", "button")?;
            remove.set_attribute("title", "Remove")?;
            remove.set_attribute("aria-label", &format!("Remove the image {}", image.name))?;
            remove.set_attribute("data-remove-image", &index.to_string())?;
            let close = icon(&self.document, "close")?;
            remove.append_child(close.as_ref())?;
            figure.append_child(&preview)?;
            figure.append_child(&remove)?;
            Ok(figure)
        }

        fn read_chip(
            &self,
            id: u64,
            name: &str,
            _image: bool,
            error: Option<&str>,
        ) -> Result<Element, JsValue> {
            let chip = el(&self.document, "span")?;
            chip.set_class_name(if error.is_some() {
                "file bad"
            } else {
                "file reading"
            });
            let label = el(&self.document, "span")?;
            label.set_text_content(Some(name));
            let sub = el(&self.document, "small")?;
            sub.set_text_content(Some(error.unwrap_or("Reading contents…")));
            let remove = el(&self.document, "button")?;
            remove.set_text_content(Some("×"));
            remove.set_attribute("type", "button")?;
            remove.set_attribute("aria-label", &format!("Remove {name}"))?;
            remove.set_attribute("data-remove-read", &id.to_string())?;
            chip.append_child(&label)?;
            chip.append_child(&sub)?;
            chip.append_child(&remove)?;
            Ok(chip)
        }

        fn sync_waiting(&mut self) -> Result<(), JsValue> {
            let entries: Vec<Waiting> = if !self.state.present {
                Vec::new()
            } else if let Some(messages) = &self.state.queued_messages {
                messages.clone()
            } else if let Some(texts) = &self.state.queued {
                texts
                    .iter()
                    .map(|text| Waiting {
                        text: text.clone(),
                        ..Waiting::default()
                    })
                    .collect()
            } else {
                return Ok(());
            };
            self.waiting = entries;
            self.render_waiting()
        }

        /// Draws the cards from `self.waiting`; state refreshes and a queued receipt both land here.
        fn render_waiting(&mut self) -> Result<(), JsValue> {
            let mut used = BTreeSet::new();
            let mut occurrences = BTreeMap::<String, usize>::new();
            for (index, entry) in self.waiting.clone().iter().enumerate() {
                let key = waiting_key(entry, &mut occurrences);
                used.insert(key.clone());
                if !self.waiting_nodes.contains_key(&key) {
                    let node = self.waiting_node(entry, &key, index)?;
                    self.waiting_nodes.insert(key.clone(), node);
                }
                let node = self.waiting_nodes.get(&key).unwrap().clone();
                let current = self.outbox.child_nodes().item(index as u32);
                if current.as_ref() != Some(node.as_ref()) {
                    self.outbox.insert_before(node.as_ref(), current.as_ref())?;
                }
            }
            let stale: Vec<String> = self
                .waiting_nodes
                .keys()
                .filter(|key| !used.contains(*key))
                .cloned()
                .collect();
            for key in stale {
                if let Some(node) = self.waiting_nodes.remove(&key) {
                    node.remove();
                }
            }
            if self.waiting.is_empty() {
                self.outbox.set_attribute("hidden", "")?;
            } else {
                self.outbox.remove_attribute("hidden")?;
            }
            Ok(())
        }

        fn waiting_node(
            &self,
            entry: &Waiting,
            key: &str,
            _index: usize,
        ) -> Result<Element, JsValue> {
            let node = self.document.create_element("div")?;
            node.set_class_name("note queued");
            node.set_attribute("data-text", &entry.text)?;
            node.set_attribute("data-mode", &entry.mode)?;
            if let Some(id) = &entry.id {
                node.set_attribute("data-id", id)?;
            }
            let how = if entry.mode == "queue" {
                "Queued for after this turn"
            } else {
                "Waiting to be sent"
            };
            let (message_text, message_files) = split_message_files(&entry.text);
            let mut preview = message_text.split('\n').next().unwrap_or("").to_owned();
            if preview.is_empty() {
                let names: Vec<String> = message_files
                    .iter()
                    .map(|file| file.name.clone())
                    .chain(entry.images.iter().map(|image| image.name.clone()))
                    .collect();
                preview = if names.is_empty() {
                    "Attached files".to_owned()
                } else {
                    names.join(", ")
                };
            }
            let details = self.document.create_element("details")?;
            details.set_attribute("data-how", how)?;
            details.set_attribute("data-preview", &preview)?;
            let summary = self.document.create_element("summary")?;
            let label = el(&self.document, "span")?;
            label.set_class_name("queue-preview");
            label.set_text_content(Some(&preview));
            summary.append_child(&label)?;
            summary.set_attribute("aria-label", &format!("{how}: {preview}"))?;
            details.append_child(&summary)?;
            let body = el(&self.document, "div")?;
            body.set_class_name("queue-body");
            body.set_text_content(Some(&message_text));
            if !message_files.is_empty() {
                let files = self.sent_files(&message_files, false)?;
                body.append_child(files.as_ref())?;
            }
            if !entry.images.is_empty() {
                let pics = el(&self.document, "div")?;
                pics.set_class_name("pics");
                for image in &entry.images {
                    let img = el(&self.document, "img")?;
                    let src = image.url.clone().or_else(|| {
                        image.picture.as_ref().and_then(|picture| {
                            self.session.as_ref().map(|session| {
                                format!("/api/sessions/{session}/queued-images/{picture}")
                            })
                        })
                    });
                    if let Some(src) = src {
                        img.set_attribute("src", &src)?;
                    }
                    img.set_attribute("alt", &image.name)?;
                    pics.append_child(&img)?;
                }
                body.append_child(&pics)?;
            }
            details.append_child(&body)?;
            let back = el(&self.document, "button")?;
            back.set_class_name("link");
            back.set_attribute("type", "button")?;
            back.set_attribute("title", "Back into the input, before the model reads it")?;
            back.set_text_content(Some("take back"));
            back.set_attribute("data-take-back", key)?;
            node.append_child(&details)?;
            node.append_child(&back)?;
            Ok(node)
        }

        fn sent_files(&self, files: &[AttachedFile], _remove: bool) -> Result<Element, JsValue> {
            let list = el(&self.document, "div")?;
            list.set_class_name("sent-files");
            list.set_attribute("role", "group")?;
            list.set_attribute("aria-label", "Attached files")?;
            for file in files {
                let pill = el(&self.document, "button")?;
                pill.set_class_name("sent-file");
                pill.set_attribute("type", "button")?;
                pill.set_attribute("data-file", file.path.as_deref().unwrap_or(""))?;
                pill.set_attribute("title", file.path.as_deref().unwrap_or(""))?;
                let kind = el(&self.document, "span")?;
                kind.set_class_name("sent-file-type");
                file_icon(&kind, &file.name);
                let name = el(&self.document, "span")?;
                name.set_class_name("sent-file-name file-name");
                name.set_text_content(Some(&file.name));
                pill.append_child(&kind)?;
                pill.append_child(&name)?;
                list.append_child(&pill)?;
            }
            Ok(list)
        }

        fn schedule_save(&mut self) {
            self.save_generation += 1;
            let generation = self.save_generation;
            let weak = self.weak_self.clone();
            let callback = Closure::once_into_js(move || {
                if let Some(inner) = weak.upgrade() {
                    let mut inner = inner.borrow_mut();
                    if inner.save_generation == generation {
                        inner.save_drafts();
                    }
                }
            });
            let _ = self
                .window
                .set_timeout_with_callback_and_timeout_and_arguments_0(
                    callback.unchecked_ref(),
                    300,
                );
        }

        fn save_drafts(&mut self) {
            let Some(storage) = &self.storage else {
                self.store.touched.clear();
                return;
            };
            let mut texts: BTreeMap<String, String> = storage
                .get_item("freehand.drafts")
                .ok()
                .flatten()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
            for key in std::mem::take(&mut self.store.touched) {
                match self.store.texts.get(&key) {
                    Some(text) => {
                        texts.insert(key, text.clone());
                    }
                    None => {
                        texts.remove(&key);
                    }
                }
            }
            while texts.len() > DRAFT_KEYS_MAX {
                let first = texts.keys().next().cloned();
                match first {
                    Some(key) => {
                        texts.remove(&key);
                    }
                    None => break,
                }
            }
            let _ = storage.set_item(
                "freehand.drafts",
                &serde_json::to_string(&texts).unwrap_or_default(),
            );
            let _ = storage.set_item(
                "freehand.draftImages",
                &serde_json::to_string(&self.store.images).unwrap_or_default(),
            );
            let _ = storage.set_item(
                "freehand.draftFiles",
                &serde_json::to_string(&self.store.files).unwrap_or_default(),
            );
        }

        fn apply_event(&mut self, event: WireEvent) -> Result<(), JsValue> {
            match event.kind.as_str() {
                "hello" | "idle" | "queue_changed" => {
                    if let Some(mut state) = event.state {
                        state.present = true;
                        return self.apply_state(state);
                    }
                }
                "user" => {
                    self.remove_waiting(
                        event.text.as_deref(),
                        event.queue_id.as_deref(),
                        event.queued,
                    );
                    self.prune_waiting();
                    if let Some(text) = event.text {
                        self.sent.push(text);
                    }
                }
                "returned" => {
                    if !event.texts.is_empty() {
                        self.restore_user_message(&event.texts.join("\n\n"))?;
                    }
                    for image in event.images {
                        let mut added = Image {
                            name: image.name,
                            data: image.data,
                            ..Image::default()
                        };
                        added.url = image
                            .url
                            .filter(|url| !url.is_empty())
                            .unwrap_or_else(|| data_url(&added));
                        self.view.images.push(added);
                    }
                    self.draw_thumbs()?;
                    for text in &event.texts {
                        self.waiting.retain(|entry| entry.text != *text);
                    }
                    self.prune_waiting();
                    self.notice("Queued messages were not sent; they are back in the input.")?;
                }
                "unqueued" => {
                    if let Some(mut state) = event.state {
                        state.present = true;
                        self.apply_state(state)?;
                    } else {
                        self.remove_waiting(
                            event.text.as_deref(),
                            event.queue_id.as_deref(),
                            false,
                        );
                        self.prune_waiting();
                    }
                }
                "stopping" => {
                    self.state.stopping = self.state.busy;
                    self.draw_stopping()?;
                }
                "turn_end" => {
                    if let Some(mut state) = event.state {
                        state.present = true;
                        self.apply_state(state)?;
                    }
                    let good = matches!(event.status.as_deref(), Some("replied" | "done"));
                    if !self.state.has_authoritative_queue() {
                        let waiting = std::mem::take(&mut self.waiting);
                        self.waiting = waiting
                            .into_iter()
                            .filter(|entry| good && entry.mode == "queue")
                            .collect();
                        self.prune_waiting();
                    }
                }
                _ => {}
            }
            Ok(())
        }

        fn apply_state(&mut self, state: UiState) -> Result<(), JsValue> {
            self.state = state;
            self.state_epoch += 1;
            self.sync_waiting()?;
            self.draw_send_button();
            self.hint()
        }

        fn remove_waiting(&mut self, text: Option<&str>, queue_id: Option<&str>, queued: bool) {
            let index = self.waiting.iter().position(|entry| {
                if let Some(id) = queue_id {
                    entry.id.as_deref() == Some(id)
                } else {
                    entry.text == text.unwrap_or("") && (!queued || entry.mode != "queue")
                }
            });
            let Some(index) = index else {
                return;
            };
            let removed = self.waiting.remove(index);
            if let Some(queued) = &mut self.state.queued
                && let Some(at) = queued.iter().position(|text| *text == removed.text)
            {
                queued.remove(at);
            }
            if let Some(messages) = &mut self.state.queued_messages {
                messages.retain(|entry| entry.id != removed.id);
            }
        }

        /// Drops the cards of messages that are no longer waiting, without adding any back from stale state.
        fn prune_waiting(&mut self) {
            let mut occurrences = BTreeMap::new();
            let keys: BTreeSet<String> = self
                .waiting
                .iter()
                .map(|entry| waiting_key(entry, &mut occurrences))
                .collect();
            let stale: Vec<String> = self
                .waiting_nodes
                .keys()
                .filter(|key| !keys.contains(*key))
                .cloned()
                .collect();
            for key in stale {
                if let Some(node) = self.waiting_nodes.remove(&key) {
                    node.remove();
                }
            }
            if self.waiting.is_empty() {
                self.outbox.set_attribute("hidden", "").ok();
            } else {
                self.outbox.remove_attribute("hidden").ok();
            }
        }

        fn restore_user_message(&mut self, text: &str) -> Result<(), JsValue> {
            let (message_text, message_files) = split_message_files(text);
            if !message_text.is_empty() {
                self.put_in_input(&message_text)?;
            }
            for file in message_files {
                if !self
                    .view
                    .files
                    .iter()
                    .any(|known| known.path.is_some() && known.path == file.path)
                {
                    self.view.files.push(file);
                }
            }
            self.draw_thumbs()
        }

        fn put_in_input(&mut self, text: &str) -> Result<(), JsValue> {
            let typed = self.input.value();
            let combined = if typed.trim().is_empty() {
                text.to_owned()
            } else {
                format!("{text}\n\n{typed}")
            };
            self.set_input(&combined, utf16_len(text))?;
            self.backlog.at = -1;
            self.grow()
        }

        fn begin_send(&mut self, mode: Mode) -> Result<Option<SendStart>, JsValue> {
            if self.sending {
                return Ok(None);
            }
            if self.pending_for_current() > 0 {
                self.toast("Wait for the attached files to finish reading");
                return Ok(None);
            }
            if self.failed_for_current() > 0 {
                self.notice(
                    "Some attachments could not be added. Remove or reattach the failed files before sending.",
                )?;
                return Ok(None);
            }
            let text = self.input.value().trim().to_owned();
            self.view.text = self.input.value();
            if text.is_empty() && self.view.images.is_empty() && self.view.files.is_empty() {
                return Ok(None);
            }
            if !text.is_empty() {
                self.remember_sent(&text);
            }
            self.backlog.at = -1;
            self.notice("")?;
            if mode == Mode::Queue && !self.state.queue_supported() {
                self.notice(
                    "This running service cannot queue a separate turn. Your message has not been sent. \
                     Wait for running tasks to finish, then restart the local service; \
                     reloading the window is not enough.",
                )?;
                return Ok(None);
            }
            let images = self.view.images.clone();
            let files = self.view.files.clone();
            let body = message_json(mode, &text, &files, &images);
            self.sending = true;
            self.sent_at = self.now();
            self.view.text.clear();
            self.view.images.clear();
            self.view.files.clear();
            self.input.set_value("");
            self.draw_thumbs()?;
            self.grow()?;
            Ok(Some(SendStart {
                text,
                images,
                files,
                body,
                session: self.session.clone(),
            }))
        }

        fn adopt_session(&mut self, id: &str) -> Result<(), JsValue> {
            if self.session.as_deref() == Some(id) {
                return Ok(());
            }
            let old = self.key();
            self.store.remove(&old);
            self.session = Some(id.to_owned());
            self.epoch += 1;
            self.keep_draft()
        }

        fn restore_send(&mut self, start: &SendStart) -> Result<(), JsValue> {
            self.view.text = start.text.clone();
            self.view.images = start.images.clone();
            self.view.files = start.files.clone();
            self.input.set_value(&start.text);
            self.draw_thumbs()?;
            self.grow()
        }

        fn finish_send(&mut self) {
            self.sending = false;
        }

        fn server_commands(&self) -> Vec<ServerCommand> {
            let Some(function) = transport_fn(&self.transport, "commands") else {
                return Vec::new();
            };
            let Ok(value) = function.call0(&self.transport) else {
                return Vec::new();
            };
            if !Array::is_array(&value) {
                return Vec::new();
            }
            Array::from(&value)
                .iter()
                .filter_map(|entry| {
                    let name = Reflect::get(&entry, &JsValue::from_str("name"))
                        .ok()?
                        .as_string()?;
                    let description = Reflect::get(&entry, &JsValue::from_str("description"))
                        .ok()
                        .and_then(|description| description.as_string())
                        .unwrap_or_default();
                    Some(ServerCommand { name, description })
                })
                .collect()
        }

        fn workdir(&self) -> Option<String> {
            transport_fn(&self.transport, "workdir")
                .and_then(|function| function.call0(&self.transport).ok())
                .and_then(|value| value.as_string())
                .filter(|value| !value.is_empty())
        }

        fn desktop(&self) -> bool {
            transport_fn(&self.transport, "desktop")
                .and_then(|function| function.call0(&self.transport).ok())
                .is_some_and(|value| value.is_truthy())
        }

        fn menu_show(&mut self, items: Vec<Item>) {
            self.menu.items = items;
            self.menu_draw();
        }

        fn menu_draw(&mut self) {
            self.popup.replace_children_with_node_0();
            let length = self.menu.items.len();
            if length == 0 {
                self.menu.at = 0;
                let _ = self.popup.set_attribute("hidden", "");
                return;
            }
            self.menu.at = self.menu.at.min(length - 1);
            let _ = self.popup.remove_attribute("hidden");
            for (index, item) in self.menu.items.iter().enumerate() {
                let Ok(button) = self.document.create_element("button") else {
                    continue;
                };
                button.set_class_name(if index == self.menu.at { "on" } else { "" });
                let _ = button.set_attribute("type", "button");
                let _ = button.set_attribute("role", "option");
                let _ = button.set_attribute(
                    "aria-selected",
                    if index == self.menu.at {
                        "true"
                    } else {
                        "false"
                    },
                );
                let _ = button.set_attribute("data-index", &index.to_string());
                let key = self.document.create_element("span").ok();
                if let Some(key) = &key {
                    key.set_class_name("k");
                    key.set_text_content(Some(&item.key));
                    let _ = button.append_child(key);
                }
                let detail = self.document.create_element("span").ok();
                if let Some(detail) = &detail {
                    detail.set_class_name("d");
                    detail.set_text_content(Some(&item.detail));
                    let _ = button.append_child(detail);
                }
                let _ = self.popup.append_child(&button);
            }
            if let Ok(Some(on)) = self.popup.query_selector(".on") {
                scroll_into_view(&on);
            }
        }

        fn menu_move(&mut self, older: bool) {
            let length = self.menu.items.len();
            if length == 0 {
                return;
            }
            self.menu.at = if older {
                (self.menu.at + length - 1) % length
            } else {
                (self.menu.at + 1) % length
            };
            self.menu_draw();
        }

        fn hide_popup(&mut self) {
            self.menu.generation += 1;
            self.menu.pending = false;
            self.menu.items.clear();
            self.menu.at = 0;
            let _ = self.popup.set_attribute("hidden", "");
        }
    }

    /// The query of a file mention ending at the caret, and where its `@` starts in UTF-16 units.
    fn mention(before: &str) -> Option<(String, usize)> {
        let at = before.rfind('@')?;
        let after = &before[at + 1..];
        if after.chars().any(|ch| ch.is_whitespace() || ch == '@') {
            return None;
        }
        if at > 0
            && !before[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
        {
            return None;
        }
        Some((after.to_owned(), utf16_len(&before[..at])))
    }

    fn carries_files(event: &DragEvent) -> bool {
        event.data_transfer().is_some_and(|data| {
            let types = data.types();
            types
                .iter()
                .any(|kind| kind.as_string().as_deref() == Some("Files"))
        })
    }

    fn slash_word(before: &str) -> bool {
        before.strip_prefix('/').is_some_and(|rest| {
            rest.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        })
    }

    fn encode(value: &str) -> String {
        String::from(js_sys::encode_uri_component(value))
    }

    fn transport_of(inner: &Rc<RefCell<Inner>>) -> JsValue {
        inner.borrow().transport.clone()
    }

    fn call_bridge(
        inner: &Rc<RefCell<Inner>>,
        name: &str,
        args: &[JsValue],
    ) -> Result<(), JsValue> {
        let transport = transport_of(inner);
        let Some(function) = transport_fn(&transport, name) else {
            return Ok(());
        };
        let list = Array::new();
        for arg in args {
            list.push(arg);
        }
        function.apply(&transport, &list).map(|_| ())
    }

    /// Shows the command menu for the word before the caret, or asks for files after `@`.
    fn suggest(inner: Rc<RefCell<Inner>>) {
        let (before, workdir, key) = {
            let state = inner.borrow();
            let value = state.input.value();
            let caret = selection(&state.input).0;
            let before = slice_utf16(&value, 0, caret);
            let workdir = state.workdir();
            let key = state.key();
            (before, workdir, key)
        };
        if slash_word(&before) {
            let mut state = inner.borrow_mut();
            state.menu.generation += 1;
            state.menu.pending = false;
            let word = before.to_ascii_lowercase();
            let server = state.server_commands();
            let items = composer_commands::command_items(&word, &server);
            state.menu_show(items);
            return;
        }
        if let Some((query, start)) = mention(&before)
            && let Some(workdir) = workdir
        {
            let generation = {
                let mut state = inner.borrow_mut();
                state.menu.generation += 1;
                state.menu.pending = true;
                state.menu.items.clear();
                state.menu.at = 0;
                state.menu_draw();
                state.menu.generation
            };
            let url = format!("/api/files?cwd={}&q={}", encode(&workdir), encode(&query));
            spawn_local(async move {
                let mut files = Vec::new();
                if let Ok(value) = request_json(&url, None).await
                    && let Ok(list) = Reflect::get(&value, &JsValue::from_str("files"))
                    && Array::is_array(&list)
                {
                    files = Array::from(&list)
                        .iter()
                        .filter_map(|file| file.as_string())
                        .collect();
                }
                let mut state = inner.borrow_mut();
                if state.menu.generation != generation {
                    return;
                }
                state.menu.pending = false;
                if state.key() != key {
                    state.hide_popup();
                    return;
                }
                let active = state.document.active_element().is_some_and(|active| {
                    active.is_same_node(Some(state.input.unchecked_ref::<Node>()))
                });
                if !active {
                    state.hide_popup();
                    return;
                }
                let value = state.input.value();
                let caret = selection(&state.input).0;
                if slice_utf16(&value, 0, caret) != before {
                    state.hide_popup();
                    return;
                }
                state.menu.start = start;
                let items = composer_commands::file_items(&files);
                state.menu_show(items);
            });
            return;
        }
        inner.borrow_mut().hide_popup();
    }

    fn pick_menu(inner: Rc<RefCell<Inner>>, index: usize) {
        if let Err(error) = accept_menu(inner, index) {
            web_sys::console::error_1(&error);
        }
    }

    fn accept_menu(inner: Rc<RefCell<Inner>>, index: usize) -> Result<(), JsValue> {
        let (item, value, caret, start) = {
            let state = inner.borrow();
            (
                state.menu.items.get(index).cloned(),
                state.input.value(),
                selection(&state.input).0,
                state.menu.start,
            )
        };
        let Some(item) = item else {
            return Ok(());
        };
        inner.borrow_mut().hide_popup();
        let total = utf16_len(&value);
        match item.kind {
            ItemKind::Effect(effect) => {
                let rest = slice_utf16(&value, caret, total).trim_start().to_owned();
                {
                    let mut state = inner.borrow_mut();
                    state.set_input(&rest, 0)?;
                    state.grow()?;
                }
                run_effect(inner, effect)
            }
            ItemKind::Message => {
                let rest = slice_utf16(&value, caret, total).trim_start().to_owned();
                let text = format!("{} {}", item.key, rest);
                let caret = utf16_len(&item.key) + 1;
                let mut state = inner.borrow_mut();
                state.set_input(&text, caret)?;
                state.grow()
            }
            ItemKind::File => {
                let prefix = slice_utf16(&value, 0, start);
                let suffix = slice_utf16(&value, caret, total);
                let text = format!("{prefix}{} {suffix}", item.key);
                let caret = start + utf16_len(&item.key) + 1;
                let mut state = inner.borrow_mut();
                state.set_input(&text, caret)?;
                state.grow()
            }
        }
    }

    fn run_effect(inner: Rc<RefCell<Inner>>, effect: Effect) -> Result<(), JsValue> {
        match effect {
            Effect::New => call_bridge(&inner, "clearSession", &[]),
            Effect::Model => call_bridge(&inner, "pickModelAndEffort", &[]),
            Effect::Effort => call_bridge(&inner, "pickEffort", &[]),
            Effect::Diff => call_bridge(&inner, "showChanges", &[]),
            Effect::Undo => call_bridge(&inner, "undo", &[]),
            Effect::Rewind => call_bridge(&inner, "pickRewind", &[]),
            Effect::Context => call_bridge(&inner, "showContext", &[]),
            Effect::Rename => {
                if inner.borrow().session.is_none() {
                    inner.borrow().toast("there is no session yet");
                    Ok(())
                } else {
                    call_bridge(&inner, "renameCurrent", &[])
                }
            }
            Effect::Export => {
                if inner.borrow().session.is_none() {
                    inner.borrow().toast("there is no session yet");
                    Ok(())
                } else {
                    call_bridge(&inner, "exportSession", &[])
                }
            }
            Effect::Copy => copy_last(inner),
            Effect::Pin | Effect::Archive => {
                let name = if effect == Effect::Pin {
                    "pinned"
                } else {
                    "archived"
                };
                if inner.borrow().session.is_none() {
                    inner.borrow().toast("there is no session yet");
                    Ok(())
                } else {
                    call_bridge(&inner, "flagCurrent", &[JsValue::from_str(name)])
                }
            }
            Effect::Mcp => call_bridge(&inner, "openSettings", &[JsValue::from_str("mcp")]),
            Effect::Skills => call_bridge(&inner, "openSettings", &[JsValue::from_str("skills")]),
            Effect::Login => call_bridge(&inner, "openSettings", &[JsValue::from_str("account")]),
            Effect::Settings => {
                call_bridge(&inner, "openSettings", &[JsValue::from_str("defaults")])
            }
            Effect::Help => help(inner),
        }
    }

    fn help(inner: Rc<RefCell<Inner>>) -> Result<(), JsValue> {
        let (document, transport, rows) = {
            let state = inner.borrow();
            let desktop = state.desktop();
            let new_key = if desktop {
                format!("{}N", state.modifier)
            } else {
                format!("⇧{}O", state.modifier)
            };
            let rows = composer_commands::help_rows(
                &state.modifier,
                &new_key,
                desktop,
                &state.server_commands(),
            );
            (state.document.clone(), state.transport.clone(), rows)
        };
        let Some(open) = transport_fn(&transport, "openDialog") else {
            return Ok(());
        };
        let build = Closure::<dyn FnMut(JsValue, JsValue)>::new(
            move |box_js: JsValue, done_js: JsValue| {
                let Ok(box_) = box_js.dyn_into::<Element>() else {
                    return;
                };
                let Ok(title) = document.create_element("h2") else {
                    return;
                };
                title.set_text_content(Some("Keys and commands"));
                let _ = box_.append_child(&title);
                let Ok(list) = document.create_element("div") else {
                    return;
                };
                list.set_class_name("list");
                for (key_text, detail) in &rows {
                    let Ok(row) = document.create_element("button") else {
                        continue;
                    };
                    let _ = row.set_attribute("type", "button");
                    if let Ok(key) = document.create_element("span") {
                        key.set_class_name("k");
                        key.set_text_content(Some(key_text));
                        let _ = row.append_child(&key);
                    }
                    if let Ok(node) = document.create_element("span") {
                        node.set_class_name("d");
                        node.set_text_content(Some(detail));
                        let _ = row.append_child(&node);
                    }
                    let _ = list.append_child(&row);
                }
                let _ = box_.append_child(&list);
                let Ok(footer) = document.create_element("div") else {
                    return;
                };
                footer.set_class_name("row");
                let Ok(ok) = document.create_element("button") else {
                    return;
                };
                ok.set_class_name("btn ink");
                let _ = ok.set_attribute("type", "button");
                ok.set_text_content(Some("Close"));
                let Ok(done) = done_js.dyn_into::<Function>() else {
                    return;
                };
                let close = Closure::<dyn FnMut(Event)>::new(move |_| {
                    let _ = done.call1(&JsValue::NULL, &JsValue::NULL);
                });
                let _ =
                    ok.add_event_listener_with_callback("click", close.as_ref().unchecked_ref());
                close.forget();
                let _ = footer.append_child(&ok);
                let _ = box_.append_child(&footer);
            },
        );
        let _ = open.call1(&JsValue::NULL, build.as_ref().unchecked_ref());
        Ok(())
    }

    fn copy_last(inner: Rc<RefCell<Inner>>) -> Result<(), JsValue> {
        let (document, _transport) = {
            let state = inner.borrow();
            (state.document.clone(), state.transport.clone())
        };
        let says = document.query_selector_all(".say:not(.think)")?;
        let count = says.length();
        if count == 0 {
            inner.borrow().toast("nothing to copy yet");
            return Ok(());
        }
        let node = says
            .get(count - 1)
            .ok_or_else(|| JsValue::from_str("the last reply vanished"))?;
        let element: Element = node.dyn_into()?;
        let text = element
            .get_attribute("data-raw")
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| element.text_content().unwrap_or_default());
        call_bridge(
            &inner,
            "copy",
            &[JsValue::from_str(&text), JsValue::from_str("reply copied")],
        )
    }

    fn scroll_into_view(element: &Element) {
        if let Ok(function) = Reflect::get(element, &JsValue::from_str("scrollIntoView"))
            && let Ok(function) = function.dyn_into::<Function>()
        {
            let options = Object::new();
            let _ = Reflect::set(
                &options,
                &JsValue::from_str("block"),
                &JsValue::from_str("nearest"),
            );
            let _ = function.call1(element.as_ref(), &options);
        }
    }

    fn suggestion_accept(inner: &Rc<RefCell<Inner>>) -> bool {
        let transport = transport_of(inner);
        transport_fn(&transport, "acceptSuggestion")
            .and_then(|function| function.call0(&transport).ok())
            .is_some_and(|value| value.is_truthy())
    }

    fn suggestion_cancel(inner: &Rc<RefCell<Inner>>) -> bool {
        let transport = transport_of(inner);
        transport_fn(&transport, "cancelSuggestion")
            .and_then(|function| function.call0(&transport).ok())
            .is_some_and(|value| value.is_truthy())
    }

    async fn run_shell_inner(inner: Rc<RefCell<Inner>>, text: String, shell: dispatch::Shell) {
        if shell.command.is_empty() {
            inner.borrow_mut().notice(
                "Write a command after ! to run it in your shell (!! keeps its output from the model).",
            ).ok();
            return;
        }
        let transport = transport_of(&inner);
        let Some(session) = ensure_session(&transport).await else {
            return;
        };
        let _ = inner.borrow_mut().adopt_session(&session);
        {
            let mut state = inner.borrow_mut();
            let _ = state.set_input("", 0);
            let _ = state.grow();
            if let Ok(Some(welcome)) = state.document.query_selector(".welcome") {
                welcome.remove();
            }
        }
        let result = post_await(
            transport,
            format!("/api/sessions/{session}/shell"),
            serde_json::json!({"command": shell.command, "share": shell.share}),
        )
        .await;
        let mut state = inner.borrow_mut();
        if let Err(error) = result {
            if state.input.value().trim().is_empty() {
                let _ = state.put_in_input(&text);
            }
            let _ = state.notice(&error_text(&error));
        }
    }

    /// Subscribes to the one native desktop drop bridge, when the desktop shell injected it. A plain browser
    /// has no `freehandDesktop`, and its HTML5 drop listeners above own the drop.
    fn listen_desktop(inner: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
        let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
        let desktop = Reflect::get(&window, &JsValue::from_str("freehandDesktop"))?;
        if !desktop.is_object() {
            return Ok(());
        }
        let Some(on_drop) = Reflect::get(&desktop, &JsValue::from_str("onDrop"))
            .ok()
            .and_then(|value| value.dyn_into::<Function>().ok())
        else {
            return Ok(());
        };
        let weak = Rc::downgrade(inner);
        let callback =
            Closure::<dyn FnMut(JsValue, JsValue)>::new(move |paths: JsValue, shift: JsValue| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let paths = strings(paths);
                let shift = shift.as_bool().unwrap_or(false);
                spawn_local(native_drop(inner, paths, shift));
            });
        on_drop.call1(&desktop, callback.as_ref().unchecked_ref())?;
        inner.borrow_mut().desktop_drop = Some(callback);
        Ok(())
    }

    fn strings(value: JsValue) -> Vec<String> {
        if Array::is_array(&value) {
            Array::from(&value)
                .iter()
                .filter_map(|value| value.as_string())
                .collect()
        } else {
            value.as_string().into_iter().collect()
        }
    }

    fn decode_base64(window: &Window, data: &str) -> Option<Vec<u8>> {
        let atob = Reflect::get(window, &JsValue::from_str("atob"))
            .ok()?
            .dyn_into::<Function>()
            .ok()?;
        let binary = atob
            .call1(&JsValue::NULL, &JsValue::from_str(data))
            .ok()?
            .as_string()?;
        Some(binary.chars().map(|ch| ch as u8).collect())
    }

    fn file_from_bytes(bytes: &[u8], name: &str, mime: &str, path: &str) -> Result<File, JsValue> {
        let array = js_sys::Uint8Array::from(bytes);
        let parts = Array::new();
        parts.push(&array);
        let options = web_sys::FilePropertyBag::new();
        options.set_type(mime);
        let file = File::new_with_u8_array_sequence_and_options(parts.as_ref(), name, &options)?;
        Reflect::set(
            file.as_ref(),
            &JsValue::from_str("path"),
            &JsValue::from_str(path),
        )?;
        Ok(file)
    }

    /// One native drop: authorized paths in, their text and images attached, the rest left as paths in the input.
    async fn native_drop(inner: Rc<RefCell<Inner>>, paths: Vec<String>, shift: bool) {
        let Some(window) = web_sys::window() else {
            return;
        };
        let Ok(desktop) = Reflect::get(&window, &JsValue::from_str("freehandDesktop")) else {
            return;
        };
        let Some(drop_file) = Reflect::get(&desktop, &JsValue::from_str("dropFile"))
            .ok()
            .and_then(|value| value.dyn_into::<Function>().ok())
        else {
            return;
        };
        let mut files = Vec::new();
        let mut inserts = Vec::new();
        for path in paths {
            let Ok(value) = drop_file.call2(
                &desktop,
                &JsValue::from_str(&path),
                &JsValue::from_bool(!shift),
            ) else {
                continue;
            };
            let Ok(promise) = value.dyn_into::<Promise>() else {
                continue;
            };
            let Ok(meta) = JsFuture::from(promise).await else {
                continue;
            };
            let name = Reflect::get(&meta, &JsValue::from_str("name"))
                .ok()
                .and_then(|name| name.as_string())
                .unwrap_or_else(|| path.rsplit(['/', '\\']).next().unwrap_or(&path).to_owned());
            let mime = Reflect::get(&meta, &JsValue::from_str("type"))
                .ok()
                .and_then(|mime| mime.as_string())
                .unwrap_or_default();
            let data = Reflect::get(&meta, &JsValue::from_str("data"))
                .ok()
                .and_then(|data| data.as_string())
                .filter(|data| !data.is_empty());
            if shift {
                inserts.push(path);
                continue;
            }
            if let Some(data) = data {
                if let Some(bytes) = decode_base64(&window, &data)
                    && let Ok(file) = file_from_bytes(&bytes, &name, &mime, &path)
                {
                    files.push(file);
                }
            } else if mime.is_empty() {
                inserts.push(path);
            }
        }
        if !files.is_empty() {
            let list = Array::new();
            for file in &files {
                list.push(file);
            }
            start_attach(Rc::clone(&inner), list.into(), false);
        }
        if !inserts.is_empty() {
            let mut state = inner.borrow_mut();
            let (start, end) = selection(&state.input);
            let (text, caret) = insert_paths(&state.input.value(), start, end, &inserts);
            if let Err(error) = state.set_input(&text, caret).and_then(|_| state.grow()) {
                web_sys::console::error_1(&error);
            } else {
                state.toast("Paths inserted only — file contents are not attached");
            }
        }
    }

    fn add_listener(
        inner: &Rc<RefCell<Inner>>,
        target: &web_sys::EventTarget,
        event: &str,
        capture: bool,
        closure: Closure<dyn FnMut(Event)>,
    ) -> Result<(), JsValue> {
        let function: &Function = closure.as_ref().unchecked_ref();
        if capture {
            target.add_event_listener_with_callback_and_bool(event, function, true)?;
        } else {
            target.add_event_listener_with_callback(event, function)?;
        }
        inner.borrow_mut().closures.push(closure);
        Ok(())
    }

    fn listen(inner: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
        let (composer, input, attach, file, send, thumbs, outbox, notice, popup, document, window) = {
            let state = inner.borrow();
            (
                state.composer.clone(),
                state.input.clone(),
                state.attach.clone(),
                state.file.clone(),
                state.send.clone(),
                state.thumbs.clone(),
                state.outbox.clone(),
                state.notice.clone(),
                state.popup.clone(),
                state.document.clone(),
                state.window.clone(),
            )
        };
        let setting_input = inner.borrow().setting_input.clone();
        let weak = Rc::downgrade(inner);

        let submit = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                event.prevent_default();
                if let Some(inner) = weak.upgrade() {
                    spawn_local(async move {
                        let _ = send_inner(inner, Mode::Steer).await;
                    });
                }
            })
        };
        add_listener(inner, composer.as_ref(), "submit", false, submit)?;

        let changed = {
            let weak = weak.clone();
            let setting_input = setting_input.clone();
            Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                if setting_input.get() {
                    return;
                }
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let transport = transport_of(&inner);
                if let Some(editing) = transport_fn(&transport, "editingSuggestion") {
                    let _ = editing.call0(&transport);
                }
                {
                    let mut state = inner.borrow_mut();
                    state.view.text = state.input.value();
                    state.backlog.at = -1;
                    if let Err(error) = state.grow() {
                        web_sys::console::error_1(&error);
                    }
                }
                suggest(inner);
            })
        };
        add_listener(inner, input.as_ref(), "input", false, changed)?;

        let keys = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let Ok(key) = event.clone().dyn_into::<KeyboardEvent>() else {
                    return;
                };
                if key.is_composing() || key.key_code() == 229 {
                    return;
                }
                let name = key.key();
                let (menu, pending) = {
                    let state = inner.borrow();
                    (!state.menu.items.is_empty(), state.menu.pending)
                };
                if menu {
                    match name.as_str() {
                        "ArrowDown" | "ArrowUp"
                            if !key.shift_key()
                                && !key.alt_key()
                                && !key.meta_key()
                                && !key.ctrl_key() =>
                        {
                            event.prevent_default();
                            event.stop_immediate_propagation();
                            inner.borrow_mut().menu_move(name == "ArrowUp");
                            return;
                        }
                        "Tab" => {
                            event.prevent_default();
                            event.stop_immediate_propagation();
                            let at = inner.borrow().menu.at;
                            pick_menu(Rc::clone(&inner), at);
                            return;
                        }
                        "Enter" if !key.shift_key() => {
                            event.prevent_default();
                            event.stop_immediate_propagation();
                            let at = inner.borrow().menu.at;
                            pick_menu(Rc::clone(&inner), at);
                            return;
                        }
                        "Escape" => {
                            event.prevent_default();
                            event.stop_propagation();
                            event.stop_immediate_propagation();
                            inner.borrow_mut().hide_popup();
                            return;
                        }
                        _ => {}
                    }
                }
                if pending && name == "Escape" {
                    event.prevent_default();
                    event.stop_propagation();
                    event.stop_immediate_propagation();
                    inner.borrow_mut().hide_popup();
                    return;
                }
                if !menu
                    && !pending
                    && !key.shift_key()
                    && !key.alt_key()
                    && !key.meta_key()
                    && !key.ctrl_key()
                    && (name == "Tab" || name == "ArrowRight")
                    && suggestion_accept(&inner)
                {
                    event.prevent_default();
                    event.stop_immediate_propagation();
                    return;
                }
                if !menu && !pending && name == "Escape" && suggestion_cancel(&inner) {
                    event.prevent_default();
                    event.stop_propagation();
                    event.stop_immediate_propagation();
                    return;
                }
                let mut state = inner.borrow_mut();
                match name.as_str() {
                    "Escape" => {
                        event.prevent_default();
                        event.stop_propagation();
                        drop(state);
                        if let Some(inner) = weak.upgrade() {
                            spawn_local(async move {
                                let _ = stop_inner(inner).await;
                            });
                        }
                    }
                    "ArrowUp" | "ArrowDown"
                        if !key.shift_key()
                            && !key.alt_key()
                            && !key.meta_key()
                            && !key.ctrl_key() =>
                    {
                        let (start, end) = selection(&state.input);
                        if start != end {
                            return;
                        }
                        let value = state.input.value();
                        let sent = state.sent.clone();
                        let elsewhere = state.sent_elsewhere.clone();
                        let older = name == "ArrowUp";
                        if let Some(text) = state
                            .backlog
                            .step(older, &value, start, end, &sent, &elsewhere)
                        {
                            event.prevent_default();
                            if let Err(error) = state
                                .set_input(&text, utf16_len(&text))
                                .and_then(|_| state.grow())
                            {
                                web_sys::console::error_1(&error);
                            }
                        }
                    }
                    "Enter" if !key.shift_key() => {
                        event.prevent_default();
                        state.view.text = state.input.value();
                        drop(state);
                        let mode = if key.meta_key() || key.ctrl_key() {
                            Mode::Queue
                        } else {
                            Mode::Steer
                        };
                        if let Some(inner) = weak.upgrade() {
                            spawn_local(async move {
                                let _ = send_inner(inner, mode).await;
                            });
                        }
                    }
                    "Enter" if key.shift_key() => {
                        let (start, end) = selection(&state.input);
                        if start != end {
                            return;
                        }
                        if let Some((text, caret)) = continue_list(&state.input.value(), start) {
                            event.prevent_default();
                            if let Err(error) =
                                state.set_input(&text, caret).and_then(|_| state.grow())
                            {
                                web_sys::console::error_1(&error);
                            }
                        }
                    }
                    _ => {}
                }
            })
        };
        add_listener(inner, input.as_ref(), "keydown", false, keys)?;

        let paste = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let Ok(event) = event.dyn_into::<ClipboardEvent>() else {
                    return;
                };
                let Some(data) = event.clipboard_data() else {
                    return;
                };
                let Some(files) = data.files() else {
                    return;
                };
                if files.length() == 0 {
                    return;
                }
                event.prevent_default();
                start_attach(inner, JsValue::from(files), false);
            })
        };
        add_listener(inner, input.as_ref(), "paste", false, paste)?;

        let popup_pick = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let Some(target) = event
                    .target()
                    .and_then(|target| target.dyn_into::<Element>().ok())
                else {
                    return;
                };
                let Ok(Some(button)) = target.closest("button[data-index]") else {
                    return;
                };
                let Some(index) = button
                    .get_attribute("data-index")
                    .and_then(|index| index.parse::<usize>().ok())
                else {
                    return;
                };
                event.prevent_default();
                pick_menu(inner, index);
            })
        };
        add_listener(inner, popup.as_ref(), "mousedown", false, popup_pick)?;

        let blurred = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                let timer_weak = weak.clone();
                let callback = Closure::once_into_js(move || {
                    if let Some(inner) = timer_weak.upgrade() {
                        let still_away = {
                            let state = inner.borrow();
                            !state.document.active_element().is_some_and(|active| {
                                active.is_same_node(Some(state.input.unchecked_ref::<Node>()))
                            })
                        };
                        if still_away {
                            inner.borrow_mut().hide_popup();
                        }
                    }
                });
                if let Some(inner) = weak.upgrade() {
                    let _ = inner
                        .borrow()
                        .window
                        .set_timeout_with_callback_and_timeout_and_arguments_0(
                            callback.unchecked_ref(),
                            150,
                        );
                }
            })
        };
        add_listener(inner, input.as_ref(), "blur", false, blurred)?;

        let drag_depth = Rc::new(Cell::new(0u32));
        let drag_enter = {
            let depth = drag_depth.clone();
            let composer = composer.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Ok(event) = event.dyn_into::<DragEvent>() else {
                    return;
                };
                if !carries_files(&event) {
                    return;
                }
                event.prevent_default();
                depth.set(depth.get() + 1);
                let _ = composer.class_list().add_1("drop");
            })
        };
        add_listener(inner, document.as_ref(), "dragenter", false, drag_enter)?;

        let drag_over = {
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Ok(event) = event.dyn_into::<DragEvent>() else {
                    return;
                };
                if carries_files(&event) {
                    event.prevent_default();
                }
            })
        };
        add_listener(inner, document.as_ref(), "dragover", false, drag_over)?;

        let drag_leave = {
            let depth = drag_depth.clone();
            let composer = composer.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Ok(event) = event.dyn_into::<DragEvent>() else {
                    return;
                };
                if !carries_files(&event) {
                    return;
                }
                depth.set(depth.get().saturating_sub(1));
                if depth.get() == 0 {
                    let _ = composer.class_list().remove_1("drop");
                }
            })
        };
        add_listener(inner, document.as_ref(), "dragleave", false, drag_leave)?;

        let dropped = {
            let weak = weak.clone();
            let depth = drag_depth.clone();
            let composer = composer.clone();
            let input = input.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Ok(event) = event.dyn_into::<DragEvent>() else {
                    return;
                };
                if !carries_files(&event) {
                    return;
                }
                event.prevent_default();
                depth.set(0);
                let _ = composer.class_list().remove_1("drop");
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                if let Some(data) = event.data_transfer() {
                    start_attach(inner, JsValue::from(data.files()), event.shift_key());
                }
                input.focus().ok();
            })
        };
        add_listener(inner, document.as_ref(), "drop", false, dropped)?;

        let pick = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                if let Some(inner) = weak.upgrade() {
                    inner.borrow().file.click();
                }
            })
        };
        add_listener(inner, attach.as_ref(), "click", false, pick)?;

        let chosen = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let files = inner.borrow().file.files();
                if let Some(files) = files {
                    start_attach(Rc::clone(&inner), JsValue::from(files), false);
                }
                inner.borrow().file.set_value("");
            })
        };
        add_listener(inner, file.as_ref(), "change", false, chosen)?;

        let clicked = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let state = inner.borrow();
                if !state.send.class_list().contains("stop") {
                    state.input.focus().ok();
                    return;
                }
                event.prevent_default();
                let detail = event
                    .clone()
                    .dyn_into::<MouseEvent>()
                    .map(|event| event.detail())
                    .unwrap_or(1);
                if detail > 1 || state.now() - state.sent_at < 700.0 {
                    state.input.focus().ok();
                    return;
                }
                drop(state);
                spawn_local(async move {
                    let _ = stop_inner(inner).await;
                });
            })
        };
        add_listener(inner, send.as_ref(), "click", false, clicked)?;

        let thumbs_clicked = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let Some(target) = event
                    .target()
                    .and_then(|target| target.dyn_into::<Element>().ok())
                else {
                    return;
                };
                let mut state = inner.borrow_mut();
                let result = if let Some(index) = closest_attr(&target, "data-remove-file") {
                    index
                        .parse::<usize>()
                        .ok()
                        .filter(|index| *index < state.view.files.len())
                        .map(|index| {
                            state.view.files.remove(index);
                            state.draw_thumbs().map(|_| {
                                state.input.focus().ok();
                            })
                        })
                } else if let Some(index) = closest_attr(&target, "data-remove-image") {
                    index
                        .parse::<usize>()
                        .ok()
                        .filter(|index| *index < state.view.images.len())
                        .map(|index| {
                            state.view.images.remove(index);
                            state.draw_thumbs().map(|_| {
                                state.input.focus().ok();
                            })
                        })
                } else if let Some(id) = closest_attr(&target, "data-remove-read") {
                    id.parse::<u64>().ok().map(|id| {
                        if let Some(index) = state.reads.iter().position(|read| read.id == id) {
                            state.reads[index].cancelled = true;
                            state.reads.remove(index);
                        }
                        state.draw_thumbs()
                    })
                } else {
                    None
                };
                if let Some(Err(error)) = result {
                    web_sys::console::error_1(&error);
                }
            })
        };
        add_listener(inner, thumbs.as_ref(), "click", false, thumbs_clicked)?;

        let outbox_clicked = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let Some(target) = event
                    .target()
                    .and_then(|target| target.dyn_into::<Element>().ok())
                else {
                    return;
                };
                let Some(key) = closest_attr(&target, "data-take-back") else {
                    return;
                };
                let Some(button) = target.closest("[data-take-back]").ok().flatten() else {
                    return;
                };
                spawn_local(take_back_inner(inner, key, button));
            })
        };
        add_listener(inner, outbox.as_ref(), "click", false, outbox_clicked)?;

        let toggled = {
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Some(details) = event
                    .target()
                    .and_then(|target| target.dyn_into::<Element>().ok())
                else {
                    return;
                };
                if details.tag_name() != "DETAILS" {
                    return;
                }
                let (Some(how), Some(preview)) = (
                    details.get_attribute("data-how"),
                    details.get_attribute("data-preview"),
                ) else {
                    return;
                };
                if let Some(summary) = details.query_selector("summary").ok().flatten() {
                    let label = if details.has_attribute("open") {
                        "Collapse queued message".to_owned()
                    } else {
                        format!("{how}: {preview}")
                    };
                    summary.set_attribute("aria-label", &label).ok();
                }
            })
        };
        add_listener(inner, outbox.as_ref(), "toggle", true, toggled)?;

        let dismissed = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let Some(target) = event
                    .target()
                    .and_then(|target| target.dyn_into::<Element>().ok())
                else {
                    return;
                };
                if target.closest(".close").ok().flatten().is_some() {
                    let mut state = inner.borrow_mut();
                    if let Err(error) = state.notice("") {
                        web_sys::console::error_1(&error);
                    }
                }
            })
        };
        add_listener(inner, notice.as_ref(), "click", false, dismissed)?;

        let leaving = {
            let weak = weak.clone();
            Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                if let Some(inner) = weak.upgrade() {
                    inner.borrow_mut().save_drafts();
                }
            })
        };
        add_listener(inner, window.as_ref(), "pagehide", false, leaving)?;
        Ok(())
    }

    fn closest_attr(target: &Element, name: &str) -> Option<String> {
        target
            .closest(&format!("[{name}]"))
            .ok()
            .flatten()
            .and_then(|node| node.get_attribute(name))
    }

    async fn take_back_inner(inner: Rc<RefCell<Inner>>, key: String, button: Element) {
        if let Some(button) = button.dyn_ref::<HtmlButtonElement>() {
            button.set_disabled(true);
        }
        let found = {
            let state = inner.borrow();
            let mut occurrences = BTreeMap::new();
            let entry = state
                .waiting
                .iter()
                .find(|entry| waiting_key(entry, &mut occurrences) == key)
                .cloned();
            entry.and_then(|entry| state.session.clone().map(|session| (entry, session)))
        };
        let Some((entry, session)) = found else {
            if let Some(button) = button.dyn_ref::<HtmlButtonElement>() {
                button.set_disabled(false);
            }
            return;
        };
        let body = match &entry.id {
            Some(id) => serde_json::json!({ "text": entry.text, "queue_id": id }),
            None => serde_json::json!({ "text": entry.text }),
        };
        let transport = inner.borrow().transport.clone();
        let path = format!("/api/sessions/{session}/unqueue");
        let result = post_await(transport, path, body).await;
        let mut state = inner.borrow_mut();
        match result {
            Ok(value) => {
                if state.session.as_deref() == Some(session.as_str()) {
                    let withdrawn = Reflect::get(&value, &JsValue::from_str("state")).ok();
                    if let Some(withdrawn) =
                        withdrawn.filter(|value| !value.is_null() && !value.is_undefined())
                    {
                        if let Ok(parsed) = parse_state(withdrawn) {
                            let _ = state.apply_state(parsed);
                        }
                    } else {
                        state.remove_waiting(Some(&entry.text), entry.id.as_deref(), false);
                        state.prune_waiting();
                    }
                    let _ = state.restore_user_message(&entry.text);
                    let _ = state.draw_thumbs();
                    let _ = state.keep_draft();
                    state.input.focus().ok();
                } else {
                    let (message_text, message_files) = split_message_files(&entry.text);
                    state.store.merge_text(&session, &message_text);
                    state.store.extend(&session, &message_files, &[]);
                    state.save_drafts();
                }
            }
            Err(error) => {
                let _ = state.notice(&error_text(&error));
            }
        }
        if let Some(button) = button.dyn_ref::<HtmlButtonElement>() {
            button.set_disabled(false);
        }
    }

    fn waiting_key(entry: &Waiting, occurrences: &mut BTreeMap<String, usize>) -> String {
        if let Some(id) = &entry.id {
            return format!("id:{id}");
        }
        let seen = occurrences.entry(entry.text.clone()).or_insert(0);
        let key = format!("text:{}:{}", entry.text, *seen);
        *seen += 1;
        key
    }

    fn post(transport: &JsValue, path: &str, body: serde_json::Value) -> Result<JsValue, JsValue> {
        let function = transport_fn(transport, "post")
            .ok_or_else(|| JsValue::from_str("transport.post is required"))?;
        let body = js_sys::JSON::parse(&serde_json::to_string(&body).unwrap_or_default())?;
        function.call2(transport, &JsValue::from_str(path), &body)
    }

    async fn post_await(
        transport: JsValue,
        path: String,
        body: serde_json::Value,
    ) -> Result<JsValue, JsValue> {
        let value = post(&transport, &path, body)?;
        let promise = value
            .dyn_into::<Promise>()
            .map_err(|_| JsValue::from_str("transport.post must return a Promise"))?;
        JsFuture::from(promise).await
    }

    async fn send_inner(inner: Rc<RefCell<Inner>>, mode: Mode) -> Result<(), JsValue> {
        let start = {
            let mut inner = inner.borrow_mut();
            inner.begin_send(mode)?
        };
        let Some(start) = start else {
            return Ok(());
        };
        let mut session = start.session.clone();
        if session.is_none() {
            let transport = inner.borrow().transport.clone();
            let ensured = ensure_session(&transport).await;
            match ensured {
                Some(id) => {
                    let mut state = inner.borrow_mut();
                    state.adopt_session(&id)?;
                    session = Some(id);
                }
                None => {
                    let mut state = inner.borrow_mut();
                    state.finish_send();
                    state.restore_send(&start)?;
                    return Ok(());
                }
            }
        }
        let session = session.expect("a session was ensured");
        let body: serde_json::Value =
            serde_json::from_str(&start.body).expect("the message body is JSON");
        let epoch = inner.borrow().epoch;
        let state_epoch = inner.borrow().state_epoch;
        let transport = inner.borrow().transport.clone();
        let path = format!("/api/sessions/{session}/message");
        let result = post_await(transport, path, body.clone()).await;
        let mut state = inner.borrow_mut();
        state.finish_send();
        match result {
            Ok(value) => {
                if state.session.as_deref() != Some(session.as_str()) || state.epoch != epoch {
                    return Ok(());
                }
                let queued_result = Reflect::get(&value, &JsValue::from_str("result"))
                    .ok()
                    .and_then(|result| result.as_string())
                    .is_some_and(|result| result == "queued");
                if queued_result {
                    if !state.state.has_authoritative_queue() {
                        let body: serde_json::Value =
                            serde_json::from_str(&start.body).expect("the message body is JSON");
                        let text = body
                            .get("text")
                            .and_then(|text| text.as_str())
                            .filter(|text| !text.is_empty())
                            .unwrap_or("(see the image)")
                            .to_owned();
                        state.waiting.push(Waiting {
                            id: None,
                            text,
                            mode: mode.as_str().to_owned(),
                            images: waiting_images(&start.images),
                        });
                        state.render_waiting()?;
                    }
                } else if state.state_epoch == state_epoch {
                    state.state.busy = true;
                    state.state.stopping = false;
                    state.draw_send_button();
                    state.hint()?;
                }
            }
            Err(error) => {
                if state.session.as_deref() == Some(session.as_str()) && state.epoch == epoch {
                    state.restore_send(&start)?;
                } else {
                    state.store.put(
                        &session,
                        &Draft {
                            text: start.text.clone(),
                            images: start.images.clone(),
                            files: start.files.clone(),
                        },
                    );
                    state.save_drafts();
                }
                state.notice(&error_text(&error))?;
            }
        }
        Ok(())
    }

    async fn ensure_session(transport: &JsValue) -> Option<String> {
        let function = transport_fn(transport, "ensureSession")?;
        let value = function.call0(transport).ok()?;
        let promise = value.dyn_into::<Promise>().ok()?;
        let value = JsFuture::from(promise).await.ok()?;
        if value.is_null() || value.is_undefined() {
            None
        } else {
            value.as_string().filter(|id| !id.is_empty())
        }
    }

    async fn stop_inner(inner: Rc<RefCell<Inner>>) -> Result<(), JsValue> {
        let (session, epoch) = {
            let mut state = inner.borrow_mut();
            if !state.state.busy || state.state.stopping {
                return Ok(());
            }
            state.state.stopping = true;
            state.draw_stopping()?;
            (state.session.clone(), state.epoch)
        };
        let Some(session) = session else {
            return Ok(());
        };
        let transport = inner.borrow().transport.clone();
        let result = post_await(
            transport,
            format!("/api/sessions/{session}/interrupt"),
            serde_json::json!({}),
        )
        .await;
        if let Err(error) = result {
            let mut state = inner.borrow_mut();
            if state.epoch == epoch {
                state.state.stopping = false;
                state.draw_stopping()?;
                state.notice(&error_text(&error))?;
            }
        }
        Ok(())
    }

    fn start_attach(inner: Rc<RefCell<Inner>>, files: JsValue, as_paths: bool) {
        let list = file_list(files);
        let mut paths = Vec::new();
        for file in list {
            let name = file.name();
            let size = file.size() as u64;
            let mime = file.type_();
            let path = path_of(&inner.borrow().transport, &file);
            if !path.is_empty() && as_paths {
                paths.push(path);
                continue;
            }
            let kind = super::kind(&name, &mime);
            let key = inner.borrow().key();
            if kind == Kind::Other {
                if !path.is_empty() {
                    let mut state = inner.borrow_mut();
                    let mut draft = state.target_draft(&key);
                    if draft
                        .files
                        .iter()
                        .any(|known| known.path.as_deref() == Some(path.as_str()))
                    {
                        continue;
                    }
                    draft.files.push(AttachedFile {
                        name,
                        size,
                        path: Some(path),
                        text: None,
                    });
                    state.write_target(&key, draft);
                    state.keep_draft().ok();
                    continue;
                }
                let mut state = inner.borrow_mut();
                let id = state.next_read;
                state.next_read += 1;
                state.reads.push(Read {
                    id,
                    key,
                    name: name.clone(),
                    image: false,
                    error: Some("Requires a local file path".to_owned()),
                    cancelled: false,
                });
                state.draw_thumbs().ok();
                state.toast(&format!(
                    "{name}: only images and text files go with a message here. Put it in the project and mention \
                     it with @, or attach it as a local file in the desktop app"
                ));
                continue;
            }
            let mut state = inner.borrow_mut();
            let id = state.next_read;
            state.next_read += 1;
            state.reads.push(Read {
                id,
                key: key.clone(),
                name: if name.is_empty() {
                    "image".to_owned()
                } else {
                    name.clone()
                },
                image: kind == Kind::Image,
                error: None,
                cancelled: false,
            });
            let draft = state.target_draft(&key);
            let images = draft.images.len();
            let pending = state.pending_images(&key);
            let error = attachment_error(kind, size, images, pending);
            if let Some(error) = error {
                if let Some(read) = state.reads.iter_mut().find(|read| read.id == id) {
                    read.error = Some(error);
                }
                state.draw_thumbs().ok();
                continue;
            }
            state.draw_thumbs().ok();
            drop(state);
            let inner = Rc::clone(&inner);
            spawn_local(async move {
                let data = if kind == Kind::Image {
                    read_image(&file).await
                } else {
                    read_text(&file).await
                };
                finish_read(inner, id, kind, data, file.size() as u64, name);
            });
        }
        if !paths.is_empty() {
            let mut state = inner.borrow_mut();
            let (selection_start, selection_end) = selection(&state.input);
            let (text, caret) =
                insert_paths(&state.input.value(), selection_start, selection_end, &paths);
            state.set_input(&text, caret).ok();
            state.grow().ok();
            state.toast("Paths inserted only — file contents are not attached");
        }
        inner.borrow_mut().draw_thumbs().ok();
    }

    fn finish_read(
        inner: Rc<RefCell<Inner>>,
        id: u64,
        kind: Kind,
        data: Result<String, String>,
        size: u64,
        name: String,
    ) {
        let mut state = inner.borrow_mut();
        let Some(index) = state.reads.iter().position(|read| read.id == id) else {
            return;
        };
        if state.reads[index].cancelled {
            return;
        }
        let key = state.reads[index].key.clone();
        match data {
            Ok(data) if kind == Kind::Image => {
                let mut draft = state.target_draft(&key);
                let mut image = Image {
                    name: if name.is_empty() {
                        "image".to_owned()
                    } else {
                        name
                    },
                    size,
                    data,
                    url: String::new(),
                };
                image.url = data_url(&image);
                draft.images.push(image);
                state.write_target(&key, draft);
                state.reads.remove(index);
            }
            Ok(data) => {
                if data.contains('\0') {
                    if let Some(read) = state.reads.get_mut(index) {
                        read.error = Some("Not a text file".to_owned());
                    }
                } else {
                    let mut draft = state.target_draft(&key);
                    draft.files.push(AttachedFile {
                        name,
                        size,
                        path: None,
                        text: Some(data),
                    });
                    state.write_target(&key, draft);
                    state.reads.remove(index);
                }
            }
            Err(error) => {
                if let Some(read) = state.reads.get_mut(index) {
                    read.error = Some(error);
                }
            }
        }
        state.save_drafts();
        if state.key() == key {
            state.draw_thumbs().ok();
        }
    }

    fn path_of(transport: &JsValue, file: &File) -> String {
        transport_fn(transport, "pathFor")
            .and_then(|function| function.call1(transport, file).ok())
            .and_then(|value| value.as_string())
            .unwrap_or_default()
    }

    async fn read_text(file: &File) -> Result<String, String> {
        JsFuture::from(file.text())
            .await
            .map(|value| value.as_string().unwrap_or_default())
            .map_err(|error| error_text(&error))
    }

    async fn read_image(file: &File) -> Result<String, String> {
        let blob: &Blob = file.unchecked_ref();
        read_blob(blob).await
    }

    async fn read_blob(blob: &Blob) -> Result<String, String> {
        let reader = Rc::new(FileReader::new().map_err(|error| error_text(&error))?);
        let promise = Promise::new(&mut {
            let reader = Rc::clone(&reader);
            move |resolve, reject| {
                let reject_failed = reject.clone();
                let loaded = Rc::clone(&reader);
                let done = Closure::once_into_js(move || {
                    let Ok(result) = loaded.result() else {
                        let _ = reject.call1(
                            &JsValue::NULL,
                            &JsValue::from_str("Could not read this image"),
                        );
                        return;
                    };
                    let Some(data) = result.as_string() else {
                        let _ = reject.call1(
                            &JsValue::NULL,
                            &JsValue::from_str("Could not read this image"),
                        );
                        return;
                    };
                    let data = data.split_once(',').map(|(_, data)| data).unwrap_or("");
                    let _ = resolve.call1(&JsValue::NULL, &JsValue::from_str(data));
                });
                let failed = Closure::once_into_js(move || {
                    let _ = reject_failed.call1(
                        &JsValue::NULL,
                        &JsValue::from_str("Could not read this image"),
                    );
                });
                reader.set_onload(Some(done.unchecked_ref()));
                reader.set_onerror(Some(failed.unchecked_ref()));
                let _ = reader.read_as_data_url(blob);
            }
        });
        JsFuture::from(promise)
            .await
            .map(|value| value.as_string().unwrap_or_default())
            .map_err(|error| error_text(&error))
    }

    fn selection(input: &HtmlTextAreaElement) -> (usize, usize) {
        let start = input.selection_start().ok().flatten().unwrap_or(0) as usize;
        let end = input.selection_end().ok().flatten().unwrap_or(0) as usize;
        (start, end)
    }

    fn file_list(files: JsValue) -> Vec<File> {
        if let Ok(list) = files.clone().dyn_into::<FileList>() {
            return (0..list.length())
                .filter_map(|index| list.get(index))
                .collect();
        }
        if Array::is_array(&files) {
            return Array::from(&files)
                .iter()
                .filter_map(|value| value.dyn_into::<File>().ok())
                .collect();
        }
        Vec::new()
    }

    fn transport_fn(transport: &JsValue, name: &str) -> Option<Function> {
        Reflect::get(transport, &JsValue::from_str(name))
            .ok()
            .and_then(|value| value.dyn_into::<Function>().ok())
    }

    fn error_text(value: &JsValue) -> String {
        value
            .as_string()
            .or_else(|| {
                Reflect::get(value, &JsValue::from_str("message"))
                    .ok()
                    .and_then(|message| message.as_string())
            })
            .or_else(|| {
                Reflect::get(value, &JsValue::from_str("error"))
                    .ok()
                    .and_then(|error| error.as_string())
            })
            .unwrap_or_else(|| "The request failed.".to_owned())
    }

    fn el(document: &Document, tag: &str) -> Result<Element, JsValue> {
        document.create_element(tag)
    }

    fn icon(document: &Document, name: &str) -> Result<Element, JsValue> {
        const SEND: &str = "M12 19V5M5 12l7-7 7 7";
        const STOP: &str = "M8.5 8.5h7v7h-7z";
        const CLOSE: &str = "M6 6l12 12M18 6L6 18";
        let path = match name {
            "send" => SEND,
            "stop" => STOP,
            _ => CLOSE,
        };
        let svg = document.create_element_ns(Some("http://www.w3.org/2000/svg"), "svg")?;
        svg.set_attribute("viewBox", "0 0 24 24")?;
        svg.set_attribute("class", "i")?;
        svg.set_attribute("aria-hidden", "true")?;
        let node = document.create_element_ns(Some("http://www.w3.org/2000/svg"), "path")?;
        node.set_attribute("d", path)?;
        svg.append_child(&node)?;
        Ok(svg)
    }

    fn file_icon(span: &Element, name: &str) {
        span.set_inner_html(&crate::markdown::file_icon(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_file(name: &str, text: &str) -> AttachedFile {
        AttachedFile {
            name: name.to_owned(),
            size: text.len() as u64,
            path: None,
            text: Some(text.to_owned()),
        }
    }

    fn path_file(path: &str) -> AttachedFile {
        AttachedFile {
            name: path.rsplit('/').next().unwrap().to_owned(),
            size: 12,
            path: Some(path.to_owned()),
            text: None,
        }
    }

    #[test]
    fn message_body_keeps_the_pages_wire_shape() {
        let images = vec![Image {
            name: "shot.png".to_owned(),
            size: 5,
            data: "aGVsbG8=".to_owned(),
            url: "data:image/png;base64,aGVsbG8=".to_owned(),
        }];
        let body = message_json(
            Mode::Queue,
            " hi ",
            &[text_file("notes.txt", "Notes")],
            &images,
        );
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["mode"], "queue");
        assert_eq!(value["text"], "hi\n\nnotes.txt:\n```txt\nNotes\n```");
        assert_eq!(value["images"][0]["name"], "shot.png");
        assert_eq!(value["images"][0]["data"], "aGVsbG8=");
        assert_eq!(value.as_object().unwrap().len(), 3);
    }

    #[test]
    fn with_files_fences_text_and_quotes_paths_like_the_page() {
        let files = vec![
            text_file("notes.txt", "Notes\n"),
            text_file("long.md", "a ``` b"),
            text_file("archive.tar_bak", "old"),
            path_file("/tmp/a b.txt"),
        ];
        assert_eq!(
            with_files("hello", &files),
            concat!(
                "hello\n\nnotes.txt:\n```txt\nNotes\n```\n\n",
                "long.md:\n````md\na ``` b\n````\n\n",
                "archive.tar_bak:\n```tar_bak\nold\n```\n\n",
                "\"/tmp/a b.txt\""
            )
        );
        assert_eq!(language_of("photo.JPG"), Some("JPG"));
        assert_eq!(display_extension("a.abcdefghij"), Some("abcdefghij"));
        assert_eq!(display_extension("a.abcdefghijk"), None);
        assert_eq!(file_extension("a.abcdefghijk"), Some("abcdefghijk"));
        assert_eq!(quote_path("/tmp/plain.txt"), "/tmp/plain.txt");
        assert_eq!(quote_path("/tmp/a b.txt"), "\"/tmp/a b.txt\"");
    }

    #[test]
    fn attachment_limits_are_the_pages_limits() {
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1000), "1.0 KB");
        assert_eq!(format_size(200_000), "200.0 KB");
        assert_eq!(format_size(4_000_000), "4.0 MB");
        assert!(attachment_error(Kind::Text, TEXT_MAX as u64, 0, 0).is_none());
        assert_eq!(
            attachment_error(Kind::Text, TEXT_MAX as u64 + 1, 0, 0).as_deref(),
            Some("Too large · limit 200.0 KB")
        );
        assert_eq!(
            attachment_error(Kind::Image, IMAGE_MAX + 1, 0, 0).as_deref(),
            Some("Too large · limit 4.0 MB")
        );
        assert!(attachment_error(Kind::Image, IMAGE_MAX, IMAGES_MAX - 1, 1).is_none());
        assert_eq!(
            attachment_error(Kind::Image, 10, IMAGES_MAX, 1).as_deref(),
            Some("Eight images at most")
        );
        assert_eq!(
            attachment_error(Kind::Other, 10, 0, 0).as_deref(),
            Some("Requires a local file path")
        );
    }

    #[test]
    fn text_detection_matches_types_extensions_and_bare_names() {
        assert!(is_text("notes", "text/plain"));
        assert!(is_text("data", "application/ld+json"));
        assert!(is_text("data", "application/vnd.api+xml"));
        assert!(is_text("data", "application/x-yaml"));
        assert!(!is_text("data", "application/x-json"));
        assert!(!is_text("report", "application/pdf"));
        assert!(is_text("NOTES.MD", "application/octet-stream"));
        assert!(is_text("main.M", ""));
        assert!(is_text("main.mm", ""));
        assert!(is_text("Makefile", ""));
        assert!(!is_text(
            "report.docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        ));
        assert_eq!(kind("shot.png", "image/png"), Kind::Image);
        assert_eq!(kind("shot.svg", "image/svg+xml"), Kind::Other);
        assert_eq!(kind("notes.rs", ""), Kind::Text);
    }

    #[test]
    fn shift_enter_continues_and_ends_lists() {
        assert_eq!(
            continue_list("1. one", 6),
            Some(("1. one\n2. ".to_owned(), 10))
        );
        assert_eq!(continue_list("  * a", 5).unwrap().0, "  * a\n  * ");
        assert_eq!(continue_list("• a", 3).unwrap().0, "• a\n• ");
        assert_eq!(
            continue_list("1. one\n2. ", 11),
            Some(("1. one\n".to_owned(), 7))
        );
        assert_eq!(continue_list("plain text", 10), None);
        assert_eq!(continue_list("1. one", 2), None);
    }

    #[test]
    fn backlog_walks_this_sessions_messages_then_older_ones_and_back_to_the_draft() {
        let sent = vec!["first".to_owned(), "second\nmessage".to_owned()];
        let elsewhere = vec!["older".to_owned()];
        let mut backlog = Backlog::default();
        assert_eq!(
            backlog
                .step(true, "unfinished", 0, 0, &sent, &elsewhere)
                .as_deref(),
            Some("second\nmessage")
        );
        assert_eq!(
            backlog
                .step(true, "second\nmessage", 0, 0, &sent, &elsewhere)
                .as_deref(),
            Some("first")
        );
        assert_eq!(
            backlog
                .step(true, "first", 0, 0, &sent, &elsewhere)
                .as_deref(),
            Some("older")
        );
        assert_eq!(backlog.step(true, "older", 0, 0, &sent, &elsewhere), None);
        assert_eq!(
            backlog
                .step(false, "older", 0, 0, &sent, &elsewhere)
                .as_deref(),
            Some("first")
        );
        assert_eq!(
            backlog
                .step(false, "first", 0, 0, &sent, &elsewhere)
                .as_deref(),
            Some("second\nmessage")
        );
        assert_eq!(
            backlog
                .step(false, "second\nmessage", 14, 14, &sent, &elsewhere)
                .as_deref(),
            Some("unfinished")
        );
    }

    #[test]
    fn backlog_leaves_a_caret_that_is_not_at_a_start_alone() {
        let mut backlog = Backlog::default();
        assert_eq!(
            backlog.step(true, "typed", 2, 2, &["old".to_owned()], &[]),
            None
        );
        assert_eq!(
            backlog.step(true, "two\nlines", 9, 9, &["old".to_owned()], &[]),
            None
        );
    }

    #[test]
    fn drafts_are_keyed_by_session_or_new_folder() {
        assert_eq!(draft_key(Some("abc"), Some("/w")), "abc");
        assert_eq!(draft_key(None, Some("/w")), "new:/w");
        assert_eq!(draft_key(None, None), "new:");
        let mut store = DraftStore::default();
        let alpha = Draft {
            text: "alpha".to_owned(),
            ..Draft::default()
        };
        store.keep("new:/a", &alpha, false, false);
        assert!(store.has("new:/a"));
        assert!(!store.has("new:/b"));
        assert_eq!(store.bring("new:/a").text, "alpha");
        let blank = Draft {
            text: "   ".to_owned(),
            ..Draft::default()
        };
        store.keep("new:/b", &blank, false, false);
        assert!(!store.has("new:/b"));
    }

    #[test]
    fn inserted_paths_keep_the_caret_and_the_spacing() {
        let (text, caret) = insert_paths("look ", 5, 5, &["/tmp/a b.txt".to_owned()]);
        assert_eq!(text, "look \"/tmp/a b.txt\" ");
        assert_eq!(caret, utf16_len("look \"/tmp/a b.txt\"") + 1);
        let (text, _) = insert_paths("see", 3, 3, &["/tmp/a.pdf".to_owned()]);
        assert_eq!(text, "see /tmp/a.pdf ");
    }

    #[test]
    fn message_file_references_come_back_out_of_the_text() {
        let text = "Look\n\n/tmp/report.pdf\n\nnotes.txt:\n```txt\nx\n```";
        let (body, files) = split_message_files(text);
        assert_eq!(body, "Look\n\nnotes.txt:\n```txt\nx\n```");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path.as_deref(), Some("/tmp/report.pdf"));
        assert_eq!(files[0].name, "report.pdf");

        let (body, files) = split_message_files("Look\n\n\"/tmp/a b.txt\"");
        assert_eq!(body, "Look");
        assert_eq!(files[0].path.as_deref(), Some("/tmp/a b.txt"));
        assert_eq!(files[0].name, "a b.txt");

        let fenced = "Look\n\n```\n/tmp/report.pdf\n```";
        assert_eq!(fenced, split_message_files(fenced).0);
        assert!(split_message_files("see /tmp/report.pdf too").1.is_empty());
    }

    #[test]
    fn stored_images_get_the_pages_data_url() {
        let mut image = Image {
            name: "shot.png".to_owned(),
            data: "aGVsbG8=".to_owned(),
            ..Image::default()
        };
        assert_eq!(data_url(&image), "data:image/png;base64,aGVsbG8=");
        image.name = "photo.jpg".to_owned();
        assert_eq!(data_url(&image), "data:image/jpeg;base64,aGVsbG8=");
    }
}
