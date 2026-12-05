//! Session creation and the person's first input, as `freehand/session.py`'s `create` and the first
//! turn of the terminal and browser interfaces do them.
//!
//! A session directory holds `session.json`, `config.json`, `prompt.md`, and, once the person has
//! sent something, the provider-native `transcript.json` and the `messages.json` record the
//! interfaces rewind by. The directory is the only place this module writes, apart from the
//! workspace a No project session is given under `<home>/workspaces/<id>`; the selected folder is
//! read, never written.
//!
//! [`create`] captures the same id, creation time, trust decision and session record as
//! `session.create`, using [`config::effective`] for the config. A worktree keeps the main
//! project's folder as its project identity while its cwd stays the worktree, so trust and the
//! sidebar follow the project rather than the branch folder.
//!
//! [`append_first_input`] persists one input as a provider-native transcript item. The context
//! block from [`context::render`] is put in front of the message only while the transcript is
//! empty, so a retry or a later message never repeats the environment and instructions.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::ser::{PrettyFormatter, Serializer};
use serde_json::{Map, Value, json};

use super::project::Project;
use super::sessions::{self, SessionMeta, Worktree as SessionWorktree};
use super::{context, settings, transcript};
use crate::runtime::config;
use crate::runtime::providers;

/// Appended to the system prompt in web and desktop sessions only; the terminal keeps prompt.md as
/// it is (`session.DISPLAY_NOTE`).
pub const DISPLAY_NOTE: &str = concat!(
    "\n## Displaying images\n\n",
    "In the web and desktop interfaces, show a local image in your reply with ",
    "`![description](path/to/image.png)`.\n",
    "Paths can be absolute or relative to the working directory. Images must be in the working directory, ",
    "session directory,\n",
    "or system temporary directory. Adding an image to your transcript lets you inspect it; it does not ",
    "display it in your\n",
    "reply.\n",
);

/// Appended to the system prompt in interactive sessions only (`session.INTERACTIVE_NOTE`).
pub const INTERACTIVE_NOTE: &str = concat!(
    "\nThis is an interactive session with a person. A reply without a tool call ends your turn and is ",
    "shown to them; their next message continues the session.\n",
);

/// `create`'s arguments, as `session.create` takes them: a chosen folder or No project, the
/// interface kind, overrides, and an optional worktree whose project owns the trust decision.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// `None` is an explicit No project: the session works in `<home>/workspaces/<id>`.
    pub cwd: Option<PathBuf>,
    pub interactive: bool,
    pub overrides: Option<Map<String, Value>>,
    /// The selected folder's sessions are listed under it. Forced off for No project.
    pub project: bool,
    pub worktree: Option<Worktree>,
    /// The browser and desktop interfaces append [`DISPLAY_NOTE`].
    pub web: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            cwd: None,
            interactive: false,
            overrides: None,
            project: true,
            worktree: None,
            web: false,
        }
    }
}

impl Options {
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: Some(cwd.into()),
            ..Self::default()
        }
    }
}

/// The main project behind a new linked worktree. `project` is the trust and listing identity;
/// `cwd` in [`Options`] is the worktree itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Worktree {
    pub project: PathBuf,
    pub branch: String,
    pub base: String,
}

impl Worktree {
    pub fn new(project: impl Into<PathBuf>) -> Self {
        Self {
            project: project.into(),
            branch: String::new(),
            base: String::new(),
        }
    }
}

/// A created session, with the record and config written to its directory.
#[derive(Clone, Debug)]
pub struct Started {
    pub dir: PathBuf,
    pub meta: SessionMeta,
    pub cwd: PathBuf,
    pub config: Map<String, Value>,
}

/// Responses-style input parts (`input_text` and `input_image`), the neutral form both interfaces
/// build. [`append_first_input`] turns them into the configured provider's transcript item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Input {
    pub parts: Vec<Value>,
}

impl Input {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            parts: vec![json!({"type": "input_text", "text": text.into()})],
        }
    }

    pub fn with_images(text: impl Into<String>, images: impl IntoIterator<Item = Value>) -> Self {
        let mut input = Self::text(text);
        input.parts.extend(images);
        input
    }

    /// The person's words, without images or the context block.
    pub fn plain_text(&self) -> String {
        self.parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("input_text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect()
    }
}

/// The provider whose native item is appended to the transcript. `copilot` keeps Chat
/// Completions items, as `providers.Copilot` subclasses `Chat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Responses,
    Chat,
    Anthropic,
}

impl Provider {
    pub fn from_name(name: &str) -> Result<Self> {
        match name {
            config::RESPONSES => Ok(Self::Responses),
            config::CHAT | config::COPILOT => Ok(Self::Chat),
            config::ANTHROPIC => Ok(Self::Anthropic),
            other => Err(Error::Provider(other.to_owned())),
        }
    }

    pub fn from_config(config: &Map<String, Value>) -> Result<Self> {
        Self::from_name(
            config
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or(config::RESPONSES),
        )
    }

    /// A provider-native user message from Responses-style parts, as `Provider.user` builds one.
    pub fn user(self, parts: &[Value]) -> transcript::Item {
        match self {
            Self::Responses => {
                let mut item = Map::new();
                item.insert("type".to_owned(), json!("message"));
                item.insert("role".to_owned(), json!("user"));
                item.insert("content".to_owned(), Value::Array(parts.to_vec()));
                item
            }
            Self::Chat => providers::chat::user(parts),
            Self::Anthropic => anthropic_user(parts),
        }
    }
}

/// A transcript item saved with the input.
#[derive(Debug)]
pub struct Appended {
    pub item: transcript::Item,
    /// The context block was put in front of the message.
    pub context: bool,
    pub fingerprint: transcript::Fingerprint,
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Sessions(sessions::Error),
    Config(config::Error),
    Provider(String),
    Missing(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(error) => error.fmt(formatter),
            Error::Sessions(error) => error.fmt(formatter),
            Error::Config(error) => error.fmt(formatter),
            Error::Provider(name) => write!(formatter, "unknown provider {name}"),
            Error::Missing(what) => write!(formatter, "session.json is missing {what}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            Error::Sessions(error) => Some(error),
            Error::Config(error) => Some(error),
            Error::Provider(_) | Error::Missing(_) => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<sessions::Error> for Error {
    fn from(error: sessions::Error) -> Self {
        Self::Sessions(error)
    }
}

impl From<config::Error> for Error {
    fn from(error: config::Error) -> Self {
        Self::Config(error)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The system prompt `create` writes: the bundled `prompt.md` plus the interface's exact legacy
/// note layers.
pub fn prompt(interactive: bool, web: bool) -> String {
    let mut prompt = crate::runtime::prompt::SYSTEM_PROMPT.to_owned();
    if web {
        prompt.push_str(DISPLAY_NOTE);
    }
    if interactive {
        prompt.push_str(INTERACTIVE_NOTE);
    }
    prompt
}

/// Create `<home>/sessions/<id>` with `session.json`, `config.json` and `prompt.md`, and for No
/// project the workspace it works in. Nothing is written to the selected folder.
pub async fn create(home: &Path, options: Options) -> Result<Started> {
    let id = session_id();
    let mut project = options.project && options.cwd.is_some();
    let cwd = match options.cwd {
        Some(cwd) => cwd,
        None => {
            project = false;
            workspace(home, &id)?
        }
    };

    let mut config =
        config::effective(home, &cwd, options.interactive, options.overrides.as_ref())?;
    if project {
        let trusted_in = options
            .worktree
            .as_ref()
            .map_or(cwd.as_path(), |worktree| worktree.project.as_path());
        // Decided once, as Python's setdefault does: an override this slice cannot see wins.
        if !config.contains_key("project_instructions") {
            let trusted = trust(home, trusted_in).await;
            config.insert("project_instructions".to_owned(), Value::Bool(trusted));
        }
    } else {
        config.insert("workdir".to_owned(), Value::String(path_text(&cwd)));
        config.insert("project_instructions".to_owned(), Value::Bool(false));
    }

    let project_path = if project {
        options.worktree.as_ref().map_or_else(
            || Some(path_text(&cwd)),
            |worktree| Some(path_text(&worktree.project)),
        )
    } else {
        None
    };
    let mut meta = SessionMeta::new(id, path_text(&cwd), project_path, options.interactive);
    if project && let Some(worktree) = &options.worktree {
        meta.worktree = Some(SessionWorktree {
            branch: Some(worktree.branch.clone()),
            base: Some(worktree.base.clone()),
            extra: Map::new(),
        });
    }

    let dir = sessions::create(home, &meta)?;
    fs::write(
        dir.join("prompt.md"),
        prompt(options.interactive, options.web),
    )?;
    write_json(&dir.join("config.json"), &config)?;
    Ok(Started {
        dir,
        meta,
        cwd,
        config,
    })
}

/// Append one input to the transcript as the configured provider's native item. While the
/// transcript is empty the context block is rendered once in front of the person's words; later
/// messages go in as they are. Interactive sessions also get the `messages.json` record the
/// interfaces rewind by, and a headless session's `task.md` keeps the legacy file the first run
/// reads.
pub async fn append_first_input(home: &Path, dir: &Path, input: &Input) -> Result<Appended> {
    let session = sessions::load(dir)?;
    let cwd = session.meta.cwd.as_deref().ok_or(Error::Missing("cwd"))?;
    let config = config::load_config(dir)?;
    let provider = Provider::from_config(&config)?;
    let existing = transcript::read_edit(dir)?
        .map(|transcript| transcript.items)
        .unwrap_or_default();
    let fresh = existing.is_empty();

    let mut parts = input.parts.clone();
    let mut task = None;
    let context = if fresh {
        let project = discover_project(Path::new(cwd)).await;
        let include_project =
            !matches!(config.get("project_instructions"), Some(Value::Bool(false)));
        let rendered = context::render_with_trust(
            home,
            &project,
            &settings::load(home),
            include_project,
            include_project,
        )?;
        if session.interactive() {
            prepend_context(&mut parts, &rendered);
        } else {
            // The headless run reads the whole task.md, its final newline included, as its first item.
            let written = format!("{rendered}{}\n", input.plain_text().trim());
            parts = vec![json!({"type": "input_text", "text": written.clone()})];
            parts.extend(
                input
                    .parts
                    .iter()
                    .filter(|part| part.get("type").and_then(Value::as_str) != Some("input_text"))
                    .cloned(),
            );
            task = Some(written);
        }
        Some(rendered)
    } else {
        None
    };
    let item = provider.user(&parts);
    let mut items = existing;
    let at = items.len();
    items.push(item.clone());

    // The rewind record and the headless task file go first: a crash before the transcript is
    // saved leaves the input out of the conversation, so a retry can still write it once.
    if session.interactive() {
        append_message(dir, at, &input.plain_text())?;
    } else if let Some(task) = task {
        fs::write(dir.join("task.md"), task)?;
    }
    let fingerprint = transcript::save(dir, &items, true)?;
    Ok(Appended {
        item,
        context: context.is_some(),
        fingerprint,
    })
}

fn session_id() -> String {
    let now = chrono::Local::now();
    format!("{}-{}", now.format("%Y%m%d-%H%M%S"), random_suffix())
}

/// Six lowercase hex characters, as Python's `uuid4().hex[:6]`.
fn random_suffix() -> String {
    let mut bytes = [0_u8; 3];
    if let Ok(mut file) = fs::File::open("/dev/urandom") {
        use std::io::Read as _;
        if file.read_exact(&mut bytes).is_ok() {
            return bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        }
    }
    // A profile on a system without /dev/urandom still gets a distinct name from the clock.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    format!("{:06x}", nanos & 0xff_ffff)
}

fn workspace(home: &Path, id: &str) -> Result<PathBuf> {
    let path = home.join("workspaces").join(id);
    fs::create_dir_all(&path)?;
    Ok(fs::canonicalize(path)?)
}

/// Trust of the repository or folder Python's `session.trust` asks about. A folder Git cannot
/// inspect (missing, or no repository) falls back to its own path, as `project_key` resolves it.
async fn trust(home: &Path, root: &Path) -> bool {
    discover_project(root).await.trust(home) == Some(true)
}

async fn discover_project(cwd: &Path) -> Project {
    match Project::discover(cwd).await {
        Ok(project) => project,
        Err(_) => Project {
            cwd: std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf()),
            git_root: None,
        },
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Put the context block before the first text part, or add one when the input is only images.
fn prepend_context(parts: &mut Vec<Value>, context: &str) {
    for part in parts.iter_mut() {
        let Some(object) = part.as_object_mut() else {
            continue;
        };
        if object.get("type").and_then(Value::as_str) != Some("input_text") {
            continue;
        }
        let text = object
            .remove("text")
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        object.insert("text".to_owned(), Value::String(format!("{context}{text}")));
        return;
    }
    parts.insert(0, json!({"type": "input_text", "text": context}));
}

/// `messages.json`: what a rewind and an undo go back to. Existing records, including fields this
/// module does not know, are kept.
fn append_message(dir: &Path, at: usize, text: &str) -> Result<()> {
    let path = dir.join("messages.json");
    let mut records = match fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Array(records)) => records,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "messages.json must hold a JSON array",
                )
                .into());
            }
            Err(_) => Vec::new(),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64());
    let text: String = text.chars().take(4000).collect();
    // A retry after a crash between this record and the transcript save reuses the record: the
    // transcript still has `at` items, so the person's message would otherwise be listed twice.
    let recorded = records
        .last()
        .and_then(Value::as_object)
        .is_some_and(|last| {
            last.get("items").and_then(Value::as_u64) == Some(at as u64)
                && last.get("text").and_then(Value::as_str) == Some(text.as_str())
        });
    if recorded {
        return Ok(());
    }
    records.push(json!({
        "items": at,
        "commit": Value::Null,
        "text": text,
        "time": time,
    }));
    write_json(&path, &Value::Array(records))
}

/// `messages.json` as a rewind reads it: a missing or malformed file is empty, as Python's
/// `Controller.messages` has it. Unknown fields in each record are kept by callers that write it back.
pub fn messages(dir: &Path) -> Vec<Value> {
    match fs::read(dir.join("messages.json")) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Array(records)) => records,
            _ => Vec::new(),
        },
        Err(_) => Vec::new(),
    }
}

/// Replace `messages.json` with a rewind's kept records, using the same one-space indentation,
/// raw Unicode and trailing newline as Python's `save_messages`.
pub fn save_messages(dir: &Path, records: &[Value]) -> Result<()> {
    write_json(&dir.join("messages.json"), &records)
}

/// Point the newest message record at the snapshot taken before it, after a turn appended the
/// record with a `null` commit. A missing or malformed list is left alone.
pub fn set_last_commit(dir: &Path, commit: &str) -> Result<()> {
    let mut records = messages(dir);
    let Some(Value::Object(last)) = records.last_mut() else {
        return Ok(());
    };
    last.insert("commit".to_owned(), Value::String(commit.to_owned()));
    write_json(&dir.join("messages.json"), &Value::Array(records))
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut bytes = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut bytes, PrettyFormatter::with_indent(b" "));
    value
        .serialize(&mut serializer)
        .map_err(|error| Error::Io(io::Error::new(io::ErrorKind::InvalidData, error)))?;
    bytes.push(b'\n');
    fs::write(path, bytes)?;
    Ok(())
}

fn anthropic_user(parts: &[Value]) -> transcript::Item {
    let mut content = Vec::with_capacity(parts.len());
    for part in parts {
        let kind = part.get("type").and_then(Value::as_str).unwrap_or_default();
        if kind == "input_image"
            && let Some((media, data)) = data_url(
                part.get("image_url")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
        {
            content.push(json!({
                "type": "image",
                "source": {"type": "base64", "media_type": media, "data": data},
            }));
            continue;
        }
        content.push(json!({
            "type": "text",
            "text": part.get("text").and_then(Value::as_str).unwrap_or_default(),
        }));
    }
    let mut item = Map::new();
    item.insert("role".to_owned(), json!("user"));
    item.insert("content".to_owned(), Value::Array(content));
    item
}

fn data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    rest.split_once(";base64,")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn put(path: &Path, value: &Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn record(dir: &Path) -> Value {
        serde_json::from_slice(&fs::read(dir.join("session.json")).unwrap()).unwrap()
    }

    fn session_config(dir: &Path) -> Map<String, Value> {
        serde_json::from_slice(&fs::read(dir.join("config.json")).unwrap()).unwrap()
    }

    fn transcript_items(dir: &Path) -> Vec<Value> {
        let value: Value =
            serde_json::from_slice(&fs::read(dir.join("transcript.json")).unwrap()).unwrap();
        value["items"].as_array().unwrap().clone()
    }

    fn text_of(item: &Value) -> String {
        item["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect()
    }

    #[test]
    fn the_prompt_layers_are_the_legacy_notes_in_order() {
        let bundled = include_str!("../freehand/prompt.md");
        assert_eq!(prompt(false, false), bundled);
        assert_eq!(prompt(true, false), format!("{bundled}{INTERACTIVE_NOTE}"));
        assert_eq!(prompt(false, true), format!("{bundled}{DISPLAY_NOTE}"));
        assert_eq!(
            prompt(true, true),
            format!("{bundled}{DISPLAY_NOTE}{INTERACTIVE_NOTE}")
        );
        assert_eq!(
            DISPLAY_NOTE,
            "\n## Displaying images\n\nIn the web and desktop interfaces, show a local image in your reply with \
             `![description](path/to/image.png)`.\nPaths can be absolute or relative to the working directory. \
             Images must be in the working directory, session directory,\nor system temporary directory. Adding \
             an image to your transcript lets you inspect it; it does not display it in your\nreply.\n"
        );
        assert_eq!(
            INTERACTIVE_NOTE,
            "\nThis is an interactive session with a person. A reply without a tool call ends your turn and is \
             shown to them; their next message continues the session.\n"
        );
    }

    #[tokio::test]
    async fn creates_a_compatible_session_record_and_prompt() {
        let home = home();
        let folder = tempfile::tempdir().unwrap();
        let options = Options {
            interactive: true,
            web: true,
            ..Options::new(folder.path())
        };
        let started = create(home.path(), options).await.unwrap();
        assert_eq!(
            started.dir,
            sessions::sessions_dir(home.path()).join(started.meta.id.as_deref().unwrap())
        );
        assert_eq!(
            fs::read_to_string(started.dir.join("prompt.md")).unwrap(),
            prompt(true, true)
        );
        let raw = record(&started.dir);
        assert_eq!(raw["cwd"], folder.path().to_string_lossy().as_ref());
        assert_eq!(raw["project"], folder.path().to_string_lossy().as_ref());
        assert_eq!(raw["interactive"], true);
        let created = raw["created"].as_str().unwrap();
        let parsed = chrono::DateTime::parse_from_str(created, "%Y-%m-%dT%H:%M:%S%z").unwrap();
        assert_eq!(
            parsed.offset().local_minus_utc(),
            chrono::Local::now().offset().local_minus_utc()
        );
        let id = raw["id"].as_str().unwrap();
        assert_eq!(id.len(), 22);
        assert_eq!(id.as_bytes()[8], b'-');
        assert_eq!(id.as_bytes()[15], b'-');
        assert!(id[16..].bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(
            !folder
                .path()
                .read_dir()
                .unwrap()
                .any(|entry| entry.unwrap().file_name() == "prompt.md")
        );
        assert_eq!(
            session_config(&started.dir)["workdir"],
            folder.path().to_string_lossy().as_ref()
        );
    }

    #[tokio::test]
    async fn trust_comes_from_the_worktree_project_not_its_cwd() {
        let home = home();
        let project = tempfile::tempdir().unwrap();
        let worktree = tempfile::tempdir().unwrap();
        let project_path = fs::canonicalize(project.path()).unwrap();
        Project {
            cwd: project_path.clone(),
            git_root: None,
        }
        .set_trust(home.path(), true)
        .unwrap();
        let options = Options {
            interactive: true,
            worktree: Some(Worktree {
                project: project_path.clone(),
                branch: "fh/task".to_owned(),
                base: "main".to_owned(),
            }),
            ..Options::new(worktree.path())
        };
        let started = create(home.path(), options).await.unwrap();
        let raw = record(&started.dir);
        assert_eq!(raw["project"], project_path.to_string_lossy().as_ref());
        assert_eq!(raw["cwd"], worktree.path().to_string_lossy().as_ref());
        assert_eq!(raw["worktree"]["branch"], "fh/task");
        assert_eq!(raw["worktree"]["base"], "main");
        let config = session_config(&started.dir);
        assert_eq!(
            config["workdir"],
            worktree.path().to_string_lossy().as_ref()
        );
        assert_eq!(config["project_instructions"], true);

        fs::write(worktree.path().join("AGENTS.md"), "Worktree rules.\n").unwrap();
        let appended = append_first_input(home.path(), &started.dir, &Input::text("make a file"))
            .await
            .unwrap();
        assert!(appended.context);
        let items = transcript_items(&started.dir);
        let text = text_of(&items[0]);
        assert!(text.contains("<project_instructions path="), "{text}");
        assert!(text.contains("Worktree rules."), "{text}");
        assert!(text.ends_with("make a file"), "{text}");
    }

    #[tokio::test]
    async fn an_untrusted_folder_is_recorded_as_untrusted() {
        let home = home();
        let folder = tempfile::tempdir().unwrap();
        let started = create(home.path(), Options::new(folder.path()))
            .await
            .unwrap();
        assert_eq!(session_config(&started.dir)["project_instructions"], false);
    }

    #[tokio::test]
    async fn no_project_lives_in_a_managed_workspace_and_ignores_workdir_overrides() {
        let home = home();
        let mut overrides = Map::new();
        overrides.insert("workdir".to_owned(), json!("/"));
        overrides.insert("project_instructions".to_owned(), json!(true));
        let options = Options {
            cwd: None,
            interactive: true,
            overrides: Some(overrides),
            ..Options::default()
        };
        let first = create(home.path(), options.clone()).await.unwrap();
        let second = create(home.path(), options).await.unwrap();
        assert_ne!(first.cwd, second.cwd);
        assert_eq!(
            first.cwd,
            fs::canonicalize(
                home.path()
                    .join("workspaces")
                    .join(first.meta.id.as_deref().unwrap())
            )
            .unwrap()
        );
        assert!(first.cwd.is_dir());
        assert_eq!(record(&first.dir)["project"], Value::Null);
        let config = session_config(&first.dir);
        assert_eq!(config["workdir"], first.cwd.to_string_lossy().as_ref());
        assert_eq!(config["project_instructions"], false);
        assert!(!first.cwd.join("transcript.json").exists());
        assert!(!first.cwd.join("config.json").exists());
    }

    #[tokio::test]
    async fn the_first_input_renders_context_once_and_records_the_person() {
        let home = home();
        let folder = tempfile::tempdir().unwrap();
        let started = create(
            home.path(),
            Options {
                interactive: true,
                ..Options::new(folder.path())
            },
        )
        .await
        .unwrap();

        let first = append_first_input(home.path(), &started.dir, &Input::text("make a file"))
            .await
            .unwrap();
        assert!(first.context);
        let items = transcript_items(&started.dir);
        assert_eq!(items.len(), 1);
        let text = text_of(&items[0]);
        assert!(text.starts_with("<context>\n<environment>"), "{text}");
        assert!(text.ends_with("make a file"), "{text}");
        assert_eq!(text.matches("</context>").count(), 1);

        let second = append_first_input(home.path(), &started.dir, &Input::text("again"))
            .await
            .unwrap();
        assert!(!second.context);
        let items = transcript_items(&started.dir);
        assert_eq!(items.len(), 2);
        assert_eq!(text_of(&items[1]), "again");

        let messages: Value =
            serde_json::from_slice(&fs::read(started.dir.join("messages.json")).unwrap()).unwrap();
        assert_eq!(messages[0]["text"], "make a file");
        assert_eq!(messages[0]["items"], 0);
        assert!(messages[0]["time"].as_f64().unwrap() > 1.0e9);
        assert_eq!(messages[1]["text"], "again");
        assert_eq!(messages[1]["items"], 1);
    }

    #[tokio::test]
    async fn a_headless_first_input_writes_the_task_file_the_run_reads() {
        let home = home();
        let folder = tempfile::tempdir().unwrap();
        let started = create(home.path(), Options::new(folder.path()))
            .await
            .unwrap();
        append_first_input(home.path(), &started.dir, &Input::text("  fix the test  "))
            .await
            .unwrap();
        let task = fs::read_to_string(started.dir.join("task.md")).unwrap();
        assert!(task.starts_with("<context>\n<environment>"));
        assert!(task.ends_with("fix the test\n"));
        let items = transcript_items(&started.dir);
        assert_eq!(text_of(&items[0]), task);
        assert!(!started.dir.join("messages.json").exists());
    }

    #[tokio::test]
    async fn a_retry_after_the_rewind_record_is_saved_reuses_it() {
        let home = home();
        let folder = tempfile::tempdir().unwrap();
        let started = create(
            home.path(),
            Options {
                interactive: true,
                ..Options::new(folder.path())
            },
        )
        .await
        .unwrap();
        put(
            &started.dir.join("messages.json"),
            &json!([{"items": 0, "commit": null, "text": "hello", "time": 1.0}]),
        );
        append_first_input(home.path(), &started.dir, &Input::text("hello"))
            .await
            .unwrap();
        let messages: Value =
            serde_json::from_slice(&fs::read(started.dir.join("messages.json")).unwrap()).unwrap();
        assert_eq!(messages.as_array().unwrap().len(), 1);
        assert_eq!(transcript_items(&started.dir).len(), 1);
    }

    #[tokio::test]
    async fn appending_an_input_keeps_unknown_session_record_fields() {
        let home = home();
        let folder = tempfile::tempdir().unwrap();
        let started = create(home.path(), Options::new(folder.path()))
            .await
            .unwrap();
        let path = started.dir.join("session.json");
        let mut raw = record(&started.dir);
        raw["unknown"] = json!({"kept": true});
        put(&path, &raw);
        append_first_input(home.path(), &started.dir, &Input::text("hello"))
            .await
            .unwrap();
        assert_eq!(record(&started.dir)["unknown"], json!({"kept": true}));
    }

    #[test]
    fn provider_user_items_match_the_legacy_shapes() {
        let parts = vec![
            json!({"type": "input_text", "text": "look"}),
            json!({"type": "input_image", "image_url": "data:image/png;base64,AAA"}),
        ];
        assert_eq!(
            Value::Object(Provider::Responses.user(&parts)),
            json!({"type": "message", "role": "user", "content": parts})
        );
        let chat = Value::Object(Provider::Chat.user(&parts));
        assert_eq!(chat["role"], "user");
        assert_eq!(chat["content"][0]["type"], "text");
        assert_eq!(chat["content"][1]["type"], "image_url");
        let anthropic = Value::Object(Provider::Anthropic.user(&parts));
        assert_eq!(
            anthropic["content"][1],
            json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAA"}})
        );
        assert!(Provider::from_name("nope").is_err());
        let text = json!({"type": "input_text", "text": "plain"});
        assert_eq!(Provider::Chat.user(&[text])["content"], "plain");
    }

    #[test]
    fn input_helpers_keep_the_persons_words() {
        let input = Input::with_images(
            "hello",
            [json!({"type": "input_image", "image_url": "data:image/png;base64,AAA"})],
        );
        assert_eq!(input.plain_text(), "hello");
        assert_eq!(input.parts.len(), 2);
    }

    #[tokio::test]
    async fn a_no_project_workspace_stays_untrusted_even_when_its_own_folder_is_trusted() {
        let home = home();
        let started = create(
            home.path(),
            Options {
                cwd: None,
                interactive: true,
                ..Options::default()
            },
        )
        .await
        .unwrap();
        let workspace = fs::canonicalize(&started.cwd).unwrap();
        fs::write(workspace.join("AGENTS.md"), "Workspace rules.\n").unwrap();
        Project {
            cwd: workspace.clone(),
            git_root: None,
        }
        .set_trust(home.path(), true)
        .unwrap();

        assert_eq!(
            session_config(&started.dir)["workdir"],
            workspace.to_string_lossy().as_ref()
        );
        assert_eq!(session_config(&started.dir)["project_instructions"], false);
        append_first_input(home.path(), &started.dir, &Input::text("scratch"))
            .await
            .unwrap();
        let items = transcript_items(&started.dir);
        let text = text_of(&items[0]);
        assert!(!text.contains("<project_instructions"), "{text}");
        assert!(!text.contains("Workspace rules."), "{text}");
    }
}
