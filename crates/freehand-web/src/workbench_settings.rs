//! Workbench Settings policy: shortcuts, Skills, connection validation, and confirmations.
//!
//! The markup and the routes stay with the page; this module gives the same answers the JavaScript
//! drawers gave (`about`, import names, key-variable and ChatGPT endpoint rules, row status,
//! replacement and deletion confirmations, typed cleanup names).

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SKILL_MAX_BYTES: usize = 1_000_000;
pub const SKILL_NAME_MAX: usize = 81;
pub const CONNECTIONS_MAX: usize = 100;
pub const KEY_VARIABLE_MAX: usize = 101;

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn valid_shortcut(
    id: &str,
    key: &str,
    combo: &str,
    bindings: &serde_json::Map<String, Value>,
) -> bool {
    key.encode_utf16().count() == 1
        && (combo.starts_with("Mod+") || combo.starts_with("Alt+"))
        && !matches!(
            combo,
            "Mod+Q"
                | "Mod+W"
                | "Mod+R"
                | "Mod+L"
                | "Mod+T"
                | "Mod+C"
                | "Mod+V"
                | "Mod+X"
                | "Mod+Z"
                | "Mod+A"
        )
        && !bindings
            .iter()
            .any(|(name, binding)| name != id && binding.as_str() == Some(combo))
}

/// One personal skill from `GET /api/workbench/skills`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub path: String,
}

/// The one sentence under a skill's name, from its front matter.
pub fn about(text: &str) -> String {
    for line in text.lines() {
        let Some(rest) = line.trim_end().strip_prefix("description:") else {
            continue;
        };
        let mut value = rest.trim();
        if let Some(stripped) = value.strip_prefix(['"', '\'']) {
            value = stripped;
        }
        if let Some(stripped) = value.strip_suffix(['"', '\'']) {
            value = stripped;
        }
        return value.trim().to_owned();
    }
    String::new()
}

/// The editor's name when a SKILL.md is imported: its front-matter name only when a description is
/// present, else the file name without `.md` and a leading `SKILL`.
pub fn import_name(filename: &str, text: &str) -> String {
    if !about(text).is_empty()
        && let Some(named) = front_matter_name(text)
        && !named.is_empty()
    {
        return named;
    }
    let stem = filename
        .strip_suffix(".md")
        .or_else(|| filename.strip_suffix(".MD"))
        .unwrap_or(filename);
    let stem = if stem.len() >= 5 && stem[..5].eq_ignore_ascii_case("SKILL") {
        &stem[5..]
    } else {
        stem
    };
    stem.to_owned()
}

fn front_matter_name(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        line.trim_end()
            .strip_prefix("name:")
            .map(|rest| rest.trim().to_owned())
    })
}

/// The route's folder-name rule: 1..=81 characters, starting alphanumeric, then letters, digits,
/// dots, underscores or dashes.
pub fn valid_skill_name(name: &str) -> bool {
    let count = name.chars().count();
    (1..=SKILL_NAME_MAX).contains(&count)
        && name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

/// The skill body's size rule.
pub fn skill_text_ok(text: &str) -> bool {
    !text.is_empty() && text.len() <= SKILL_MAX_BYTES
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillError {
    MissingName,
    InvalidName,
    EmptyText,
    TooLarge,
    ReplaceNeedsConfirmation,
}

impl SkillError {
    pub fn message(self) -> &'static str {
        match self {
            SkillError::MissingName => "Give the skill a name.",
            SkillError::InvalidName => {
                "Use letters, numbers, dots, underscores or dashes for the skill name."
            }
            SkillError::EmptyText | SkillError::TooLarge => "Skill text is empty or too large.",
            SkillError::ReplaceNeedsConfirmation => "This skill exists. Confirm replacement.",
        }
    }
}

/// Validate an editor submit before the route is called.
pub fn validate_skill(
    name: &str,
    text: &str,
    exists: bool,
    editing: bool,
) -> Result<(), SkillError> {
    if name.is_empty() {
        return Err(SkillError::MissingName);
    }
    if !valid_skill_name(name) {
        return Err(SkillError::InvalidName);
    }
    if text.is_empty() {
        return Err(SkillError::EmptyText);
    }
    if text.len() > SKILL_MAX_BYTES {
        return Err(SkillError::TooLarge);
    }
    if exists && !editing {
        return Err(SkillError::ReplaceNeedsConfirmation);
    }
    Ok(())
}

/// A saved connection's identity and credential source, as the drawer reads it.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ConnectionProfile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub config: ConnectionConfig,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub credential: Credential,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ConnectionConfig {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_base: String,
    #[serde(default)]
    pub api_key_env: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Credential {
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub source: String,
}

/// The three facts a connection row shows: the model, the credential state and whether it is missing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConnectionStatus {
    pub model: String,
    pub state: String,
    pub missing: bool,
}

impl ConnectionProfile {
    pub fn status(&self, chinese: bool) -> ConnectionStatus {
        let signs = self.config.auth == "chatgpt" || self.config.provider == "copilot";
        let model = if self.config.model.is_empty() {
            if self.default_model.is_empty() {
                if chinese {
                    "服务默认".to_owned()
                } else {
                    "Service default".to_owned()
                }
            } else {
                self.default_model.clone()
            }
        } else {
            self.config.model.clone()
        };
        let source = match self.credential.source.as_str() {
            "environment" => Some(if chinese {
                "密钥来自环境变量"
            } else {
                "Key from environment"
            }),
            "saved" => Some(if chinese {
                "密钥已保存"
            } else {
                "Key saved"
            }),
            "sign-in" => Some(if chinese { "已登录" } else { "Signed in" }),
            "none" => Some(if chinese {
                "无需密钥"
            } else {
                "No key needed"
            }),
            _ => None,
        };
        let state = match source {
            Some(words) => words.to_owned(),
            None if signs => {
                if chinese {
                    "请在下方登录".to_owned()
                } else {
                    "Sign in below".to_owned()
                }
            }
            None => {
                if chinese {
                    "需要密钥".to_owned()
                } else {
                    "Needs a key".to_owned()
                }
            }
        };
        ConnectionStatus {
            model,
            state,
            missing: source.is_none(),
        }
    }
}

/// The key-variable name the page accepts when a new key is supplied.
pub fn valid_key_variable(name: &str) -> bool {
    (1..=KEY_VARIABLE_MAX).contains(&name.len())
        && name
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_uppercase() || *byte == b'_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}

/// ChatGPT sign-in is only for the official Responses endpoint.
pub fn chatgpt_endpoint_ok(provider: &str, gateway: bool, api_base: &str) -> bool {
    provider == "openai-responses"
        && !gateway
        && (api_base.is_empty() || api_base.trim_end_matches('/') == "https://api.openai.com/v1")
}

/// A connection name is unique; a duplicate gets the page's ` 2`, ` 3` suffix.
pub fn unique_name<'a>(taken: impl IntoIterator<Item = &'a str>, proposed: &str) -> String {
    let taken: std::collections::BTreeSet<&str> = taken.into_iter().collect();
    if !taken.contains(proposed) {
        return proposed.to_owned();
    }
    for index in 2.. {
        let candidate = format!("{proposed} {index}");
        if !taken.contains(candidate.as_str()) {
            return candidate;
        }
    }
    unreachable!("the suffix loop has no upper bound")
}

/// A text control that must hold one JSON object, such as `gateway`, `request_extra` or the shell
/// environment policy.
pub fn json_object(text: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(text).ok()?;
    value.as_object()?;
    Some(value)
}

/// The settings drawer's destructive confirmations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SettingsConfirmation {
    pub title: String,
    pub detail: String,
    pub action: String,
    pub danger: bool,
}

fn words(chinese: bool, en: &'static str, zh: &'static str) -> String {
    if chinese { zh } else { en }.to_owned()
}

pub fn confirm_delete_connection(name: &str, chinese: bool) -> SettingsConfirmation {
    SettingsConfirmation {
        title: words(chinese, "Delete connection?", "删除连接？"),
        detail: words(
            chinese,
            "Only this saved connection is removed. Existing conversations and saved keys are kept.",
            "仅删除此连接配置；已有会话和已保存的密钥会保留。",
        ),
        action: words(chinese, "Delete connection", "删除连接"),
        danger: true,
    }
    .named(name)
}

pub fn confirm_remove_skill(name: &str, chinese: bool) -> SettingsConfirmation {
    SettingsConfirmation {
        title: words(chinese, "Remove skill?", "移除技能？"),
        detail: name.to_owned(),
        action: words(chinese, "Remove", "移除"),
        danger: true,
    }
}

pub fn confirm_replace_skill(chinese: bool) -> SettingsConfirmation {
    SettingsConfirmation {
        title: words(chinese, "Replace skill?", "替换技能？"),
        detail: words(
            chinese,
            "New conversations can discover these instructions.",
            "新会话可以发现这些指令。",
        ),
        action: words(chinese, "Replace", "替换"),
        danger: true,
    }
}

pub fn confirm_discard_changes(chinese: bool) -> SettingsConfirmation {
    SettingsConfirmation {
        title: words(chinese, "Discard unsaved changes?", "放弃未保存的修改？"),
        detail: words(
            chinese,
            "The saved connection will not change.",
            "不会修改已保存的连接。",
        ),
        action: words(chinese, "Discard changes", "放弃修改"),
        danger: false,
    }
}

impl SettingsConfirmation {
    fn named(mut self, name: &str) -> Self {
        if !name.is_empty() {
            self.detail = format!("{name} · {}", self.detail);
        }
        self
    }
}

/// Typed confirmations where the route expects the workspace or session name back.
pub fn cleanup_name_matches(id: &str, typed: &str) -> bool {
    !id.is_empty() && typed == id
}

/// One section of the page's Settings window, in the order its navigation shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsSection {
    pub key: &'static str,
    pub label: &'static str,
    pub group: Option<&'static str>,
    pub title: &'static str,
    pub detail: &'static str,
}

pub const SETTINGS_SECTIONS: [SettingsSection; 11] = [
    SettingsSection {
        key: "defaults",
        label: "General",
        group: None,
        title: "General",
        detail: "How conversations behave, and when Freehand asks for your attention.",
    },
    SettingsSection {
        key: "appearance",
        label: "Appearance",
        group: None,
        title: "Appearance",
        detail: "Theme, type and spacing. The theme follows you to every window.",
    },
    SettingsSection {
        key: "shortcuts",
        label: "Shortcuts",
        group: None,
        title: "Shortcuts",
        detail: "Keys for what you do most. Choose one and press the new keys.",
    },
    SettingsSection {
        key: "account",
        label: "Models",
        group: None,
        title: "Models",
        detail: "The model new conversations use, and how Freehand reaches it. Open conversations keep theirs.",
    },
    SettingsSection {
        key: "context",
        label: "Context",
        group: None,
        title: "Context",
        detail: "What happens when a long conversation outgrows the model's context window.",
    },
    SettingsSection {
        key: "mcp",
        label: "MCP servers",
        group: Some("Tools"),
        title: "MCP servers",
        detail: "Tools from MCP servers. The model reaches them from bash with freehand mcp.",
    },
    SettingsSection {
        key: "skills",
        label: "Skills",
        group: None,
        title: "Skills",
        detail: "Instructions you keep for particular kinds of task, read by the model when one matches.",
    },
    SettingsSection {
        key: "usage",
        label: "Usage",
        group: Some("Data"),
        title: "Usage",
        detail: "What your conversations cost, estimated from the tokens they used.",
    },
    SettingsSection {
        key: "workspaces",
        label: "Workspaces",
        group: None,
        title: "Workspaces",
        detail: "Folders Freehand made so a conversation could work apart from your checkout.",
    },
    SettingsSection {
        key: "trash",
        label: "Trash",
        group: None,
        title: "Trash",
        detail: "Deleted conversations, with their history, until you delete them for good.",
    },
    SettingsSection {
        key: "about",
        label: "About",
        group: Some("Freehand"),
        title: "About",
        detail: "",
    },
];

pub fn settings_section(key: &str) -> Option<&'static SettingsSection> {
    SETTINGS_SECTIONS.iter().find(|section| section.key == key)
}

/// The pages the workbench draws, in the one settings window rather than in a second one of their own.
pub const SETTINGS_WORKBENCH: [(&str, &str); 6] = [
    ("context", "compaction"),
    ("appearance", "appearance"),
    ("shortcuts", "shortcuts"),
    ("usage", "usage"),
    ("workspaces", "workspaces"),
    ("trash", "trash"),
];

pub fn settings_workbench(key: &str) -> Option<&'static str> {
    SETTINGS_WORKBENCH
        .iter()
        .find(|(tab, _)| *tab == key)
        .map(|(_, page)| *page)
}

/// Where Settings opens: the old page names, the first-run Models page, and an unknown name's General.
pub fn settings_page(
    tab: Option<&str>,
    adding: Option<&str>,
    overview_ready: bool,
) -> (String, Option<String>) {
    let mut tab = tab.unwrap_or("");
    let mut adding = adding.map(str::to_owned);
    if tab == "connections" {
        tab = "account";
        adding = Some("advanced".to_owned());
    }
    let tab = match tab {
        "health" => "about",
        "" if overview_ready => "defaults",
        "" => "account",
        other => other,
    };
    let tab = if settings_section(tab).is_some() {
        tab
    } else {
        "defaults"
    };
    (tab.to_owned(), adding)
}

/// One of the two conversations-wide choices General draws, with the words the page gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommunicationSection {
    pub key: &'static str,
    pub title: &'static str,
    pub default_on: bool,
    pub saved: &'static str,
    pub apply: &'static str,
    pub detail: &'static str,
    pub restart: &'static str,
    pub question: &'static str,
    pub enable: &'static str,
    pub warning: &'static str,
}

pub const COMMUNICATION_SECTIONS: [CommunicationSection; 2] = [
    CommunicationSection {
        key: "progress_updates",
        title: "Progress updates",
        default_on: true,
        saved: "Progress updates saved",
        apply: "Apply progress updates to",
        detail: "Brief updates before tools, at key findings and when work goes quiet. On by default.",
        restart: "Restart the local service to use progress updates. Reloading the window only refreshes the interface.",
        question: "",
        enable: "",
        warning: "",
    },
    CommunicationSection {
        key: "next_question",
        title: "Next question",
        default_on: false,
        saved: "Next-question suggestions saved",
        apply: "Apply next-question suggestions to",
        detail: "A suggested next message after a reply. Tab or → accepts; nothing is sent automatically. Off by default.",
        restart: "Restart the local service to use next-question suggestions. Reloading the window only refreshes the interface.",
        question: "Enable next-question suggestions?",
        enable: "Enable suggestions",
        warning: "This may increase your costs. Each suggestion sends recent conversation text to this conversation's \
model in a separate request, not included in its cost counter. Cancelling cannot undo tokens already billed. \
Suggestions never send themselves.",
    },
];

pub fn communication(key: &str) -> Option<&'static CommunicationSection> {
    COMMUNICATION_SECTIONS
        .iter()
        .find(|section| section.key == key)
}

/// A choice affects the open conversation when there is one, else new conversations.
pub fn scope_for(has_session: bool) -> &'static str {
    if has_session { "current" } else { "defaults" }
}

pub fn scope_labels() -> [(&'static str, &'static str); 2] {
    [
        ("current", "This conversation and new ones"),
        ("defaults", "New conversations"),
    ]
}

/// `POST /api/mcp` receives an address for an http(s) target and a command line otherwise.
pub fn mcp_request_body(name: &str, target: &str, pairs: &str) -> Value {
    let value = target.trim();
    let mut body = serde_json::Map::new();
    body.insert("name".to_owned(), Value::String(name.to_owned()));
    body.insert("pairs_line".to_owned(), Value::String(pairs.to_owned()));
    let key = if value.starts_with("http://") || value.starts_with("https://") {
        "url"
    } else {
        "command_line"
    };
    body.insert(key.to_owned(), Value::String(value.to_owned()));
    Value::Object(body)
}

/// The diagnostics payload a bug report copies: the service state, with the home folder redacted
/// and the draft-storage error kept when there is one.
pub fn diagnostics_payload(mut data: Value, draft_error: &str, origin: &str) -> Value {
    if let Some(object) = data.as_object_mut() {
        object.insert(
            "home".to_owned(),
            Value::String("[local user directory]".to_owned()),
        );
        object.insert("origin".to_owned(), Value::String(origin.to_owned()));
        object.insert(
            "draft_error".to_owned(),
            if draft_error.is_empty() {
                Value::Null
            } else {
                Value::String(draft_error.to_owned())
            },
        );
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_redact_the_home_and_keep_the_draft_error() {
        let data = serde_json::json!({"home": "/Users/someone", "pid": 7});
        let payload = diagnostics_payload(data, "Draft storage unavailable", "http://127.0.0.1:1");
        assert_eq!(payload["home"], "[local user directory]");
        assert_eq!(payload["draft_error"], "Draft storage unavailable");
        assert_eq!(payload["origin"], "http://127.0.0.1:1");
        assert_eq!(payload["pid"], 7);
        let empty = diagnostics_payload(serde_json::json!({}), "", "http://x");
        assert!(empty["draft_error"].is_null());
    }

    #[test]
    fn shortcut_capture_rejects_reserved_duplicate_and_unmodified_keys() {
        let bindings = serde_json::json!({"files":"Alt+1", "git":"Alt+2"});
        let bindings = bindings.as_object().unwrap();
        assert!(valid_shortcut("files", "1", "Alt+1", bindings));
        assert!(valid_shortcut("files", "m", "Mod+Alt+M", bindings));
        assert!(!valid_shortcut("files", "2", "Alt+2", bindings));
        assert!(!valid_shortcut("files", "a", "Mod+A", bindings));
        assert!(!valid_shortcut("files", "A", "Shift+A", bindings));
        assert!(!valid_shortcut("files", "ArrowUp", "Alt+ArrowUp", bindings));
    }

    #[test]
    fn skill_front_matter_supplies_the_about_line_and_import_name() {
        let text = "---\nname: release-notes\ndescription: \"Write release notes\"\n---\nBody";
        assert_eq!(about(text), "Write release notes");
        assert_eq!(import_name("SKILL.md", text), "release-notes");
        assert_eq!(about("no front matter"), "");
        assert_eq!(import_name("SKILL.md", "body"), "");
        assert_eq!(import_name("notes.md", "body"), "notes");
        assert_eq!(import_name("notes.MD", "body"), "notes");
    }

    #[test]
    fn skill_names_and_text_follow_the_routes_limits() {
        assert!(valid_skill_name("release-notes"));
        assert!(valid_skill_name("a"));
        assert!(!valid_skill_name(""));
        assert!(!valid_skill_name("-release"));
        assert!(!valid_skill_name("release notes"));
        assert!(!valid_skill_name(&"a".repeat(82)));
        assert!(skill_text_ok("x"));
        assert!(!skill_text_ok(""));
        assert!(!skill_text_ok(&"x".repeat(SKILL_MAX_BYTES + 1)));
        assert_eq!(
            validate_skill("", "x", false, false),
            Err(SkillError::MissingName)
        );
        assert_eq!(
            validate_skill("a", "", false, false),
            Err(SkillError::EmptyText)
        );
        assert_eq!(
            validate_skill("a", "x", true, false),
            Err(SkillError::ReplaceNeedsConfirmation)
        );
        assert!(validate_skill("a", "x", true, true).is_ok());
    }

    #[test]
    fn connection_rows_keep_the_page_status_words() {
        let profile: ConnectionProfile = serde_json::from_str(
            r#"{"id":"c1","name":"Work","config":{"provider":"openai-responses","auth":"chatgpt",
                "model":""},"default_model":"gpt-5","credential":{"ready":true,"source":"sign-in"}}"#,
        )
        .unwrap();
        let status = profile.status(false);
        assert_eq!(status.model, "gpt-5");
        assert_eq!(status.state, "Signed in");
        assert!(!status.missing);
        let unsigned: ConnectionProfile = serde_json::from_str(
            r#"{"config":{"provider":"openai-chat","auth":"api_key"},"credential":{}}"#,
        )
        .unwrap();
        assert_eq!(unsigned.status(false).state, "Needs a key");
        assert!(unsigned.status(false).missing);
        assert_eq!(unsigned.status(false).model, "Service default");
        assert_eq!(unsigned.status(true).model, "服务默认");
    }

    #[test]
    fn connection_validation_keeps_key_variables_and_the_chatgpt_endpoint() {
        assert!(valid_key_variable("CUSTOM_API_KEY"));
        assert!(valid_key_variable("_KEY"));
        assert!(!valid_key_variable("lower"));
        assert!(!valid_key_variable("1KEY"));
        assert!(!valid_key_variable("A-B"));
        assert!(chatgpt_endpoint_ok("openai-responses", false, ""));
        assert!(chatgpt_endpoint_ok(
            "openai-responses",
            false,
            "https://api.openai.com/v1/"
        ));
        assert!(!chatgpt_endpoint_ok("openai-chat", false, ""));
        assert!(!chatgpt_endpoint_ok("openai-responses", true, ""));
    }

    #[test]
    fn names_and_json_objects_are_made_safe_before_saving() {
        assert_eq!(unique_name(["Work"], "Work"), "Work 2");
        assert_eq!(unique_name(["Work", "Work 2"], "Work"), "Work 3");
        assert_eq!(unique_name(["Other"], "Work"), "Work");
        assert!(json_object(r#"{"model_options":{"x":1}}"#).is_some());
        assert!(json_object("[]").is_none());
        assert!(json_object("nope").is_none());
    }

    #[test]
    fn confirmations_keep_the_pages_danger_flags_and_typed_names() {
        let delete = confirm_delete_connection("Work", false);
        assert!(delete.danger);
        assert_eq!(delete.title, "Delete connection?");
        assert!(delete.detail.starts_with("Work · "));
        let replace = confirm_replace_skill(true);
        assert_eq!(replace.title, "替换技能？");
        assert!(replace.danger);
        assert!(!confirm_discard_changes(false).danger);
        assert_eq!(confirm_remove_skill("notes", false).detail, "notes");
        assert!(cleanup_name_matches("ws-1", "ws-1"));
        assert!(!cleanup_name_matches("ws-1", "ws-2"));
        assert!(!cleanup_name_matches("", ""));
    }

    #[test]
    fn settings_pages_keep_the_legacy_names_and_workbench_owners() {
        assert_eq!(settings_page(None, None, true).0, "defaults");
        assert_eq!(settings_page(None, None, false).0, "account");
        assert_eq!(settings_page(Some("health"), None, true).0, "about");
        assert_eq!(
            settings_page(Some("connections"), None, true),
            ("account".to_owned(), Some("advanced".to_owned()))
        );
        assert_eq!(
            settings_page(Some("account"), Some("chatgpt"), true),
            ("account".to_owned(), Some("chatgpt".to_owned()))
        );
        assert_eq!(settings_page(Some("nonsense"), None, true).0, "defaults");
        assert_eq!(settings_workbench("context"), Some("compaction"));
        assert_eq!(settings_workbench("trash"), Some("trash"));
        assert_eq!(settings_workbench("mcp"), None);
        let groups: Vec<_> = SETTINGS_SECTIONS
            .iter()
            .filter_map(|section| section.group)
            .collect();
        assert_eq!(groups, ["Tools", "Data", "Freehand"]);
    }

    #[test]
    fn communication_defaults_and_scopes_match_the_page() {
        assert_eq!(scope_for(true), "current");
        assert_eq!(scope_for(false), "defaults");
        assert_eq!(
            scope_labels(),
            [
                ("current", "This conversation and new ones"),
                ("defaults", "New conversations"),
            ]
        );
        assert!(communication("progress_updates").unwrap().default_on);
        let next = communication("next_question").unwrap();
        assert!(!next.default_on);
        assert_eq!(next.enable, "Enable suggestions");
        assert!(next.warning.contains("may increase your costs"));
        assert_eq!(communication("other"), None);
    }

    #[test]
    fn mcp_requests_split_addresses_from_commands() {
        let url = mcp_request_body(" notes ", " https://mcp.example/v1 ", "TOKEN=x");
        assert_eq!(url["name"], " notes ");
        assert_eq!(url["url"], "https://mcp.example/v1");
        assert_eq!(url["pairs_line"], "TOKEN=x");
        assert!(url.get("command_line").is_none());
        let command = mcp_request_body("files", "npx -y mcp", "");
        assert_eq!(command["command_line"], "npx -y mcp");
        assert!(command.get("url").is_none());
    }
}
