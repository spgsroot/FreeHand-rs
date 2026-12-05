//! The browser composer's slash commands and its suggestion menu, ported from the composer section of
//! `src/freehand/web/app.js`.
//!
//! The table and the menu's text rules are pure; [`crate::composer`] owns the popup markup, the file request and its
//! cancellation, and runs an [`Effect`] through the page callbacks its transport was built with.

/// What one local command does. The page's callbacks perform it; the decision to run it is here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    New,
    Model,
    Effort,
    Diff,
    Undo,
    Rewind,
    Context,
    Rename,
    Export,
    Copy,
    Pin,
    Archive,
    Mcp,
    Skills,
    Login,
    Settings,
    Help,
}

/// One command typing `/` offers; nothing of it is sent to the model.
#[derive(Clone, Copy, Debug)]
pub struct Command {
    pub name: &'static str,
    pub detail: &'static str,
    pub effect: Effect,
}

/// The page's own commands, in the order its menu showed them.
pub const COMMANDS: [Command; 17] = [
    Command {
        name: "/new",
        detail: "start a new session in this folder",
        effect: Effect::New,
    },
    Command {
        name: "/model",
        detail: "switch the model",
        effect: Effect::Model,
    },
    Command {
        name: "/effort",
        detail: "reasoning effort",
        effect: Effect::Effort,
    },
    Command {
        name: "/diff",
        detail: "what the files changed since your last message",
        effect: Effect::Diff,
    },
    Command {
        name: "/undo",
        detail: "put the files back as they were before your last message",
        effect: Effect::Undo,
    },
    Command {
        name: "/rewind",
        detail: "go back to before one of your messages",
        effect: Effect::Rewind,
    },
    Command {
        name: "/context",
        detail: "look inside the model's context",
        effect: Effect::Context,
    },
    Command {
        name: "/rename",
        detail: "give this session a title",
        effect: Effect::Rename,
    },
    Command {
        name: "/export",
        detail: "save this session as a web page",
        effect: Effect::Export,
    },
    Command {
        name: "/copy",
        detail: "copy the model's last reply",
        effect: Effect::Copy,
    },
    Command {
        name: "/pin",
        detail: "pin this session to the top of its project, or unpin it",
        effect: Effect::Pin,
    },
    Command {
        name: "/archive",
        detail: "archive this session (search still finds it)",
        effect: Effect::Archive,
    },
    Command {
        name: "/mcp",
        detail: "MCP servers",
        effect: Effect::Mcp,
    },
    Command {
        name: "/skills",
        detail: "the skills a session here is told about",
        effect: Effect::Skills,
    },
    Command {
        name: "/login",
        detail: "sign in, or add an API key",
        effect: Effect::Login,
    },
    Command {
        name: "/settings",
        detail: "theme, notifications and the rest",
        effect: Effect::Settings,
    },
    Command {
        name: "/help",
        detail: "keys and commands",
        effect: Effect::Help,
    },
];

/// A command the running service advertises; typing it sends the line to the model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerCommand {
    pub name: String,
    pub description: String,
}

/// What accepting a menu item does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Effect(Effect),
    /// A service command: the word stays in the input and the line is sent.
    Message,
    /// A file path mentioned after `@`.
    File,
}

/// One suggestion in the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub key: String,
    pub detail: String,
    pub kind: ItemKind,
}

/// The local names, without their details, for the line router.
pub fn names() -> Vec<String> {
    COMMANDS
        .iter()
        .map(|command| command.name.to_owned())
        .collect()
}

pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| command.name == name)
}

/// The popup's items for a word that starts with `/`: local commands first, then the service's.
pub fn command_items(word: &str, server: &[ServerCommand]) -> Vec<Item> {
    let word = word.to_ascii_lowercase();
    let mut items: Vec<Item> = COMMANDS
        .iter()
        .filter(|command| command.name.starts_with(&word))
        .map(|command| Item {
            key: command.name.to_owned(),
            detail: command.detail.to_owned(),
            kind: ItemKind::Effect(command.effect),
        })
        .collect();
    items.extend(
        server
            .iter()
            .filter(|command| format!("/{}", command.name).starts_with(&word))
            .map(|command| Item {
                key: format!("/{}", command.name),
                detail: command.description.clone(),
                kind: ItemKind::Message,
            }),
    );
    items
}

/// The popup's items for a file mention.
pub fn file_items(files: &[String]) -> Vec<Item> {
    files
        .iter()
        .map(|path| Item {
            key: path.clone(),
            detail: String::new(),
            kind: ItemKind::File,
        })
        .collect()
}

/// What the page said when a slash word was not a command.
pub fn unknown_notice(name: &str, near: &str) -> String {
    let near = if near.is_empty() {
        String::new()
    } else {
        format!(" ({near}?)")
    };
    format!(
        "{name} is not a command here{near}. Type / to see them; \
         start with a space to send it to the model as it is."
    )
}

/// The rows of the "Keys and commands" dialog. `modifier` is `⌘` or `Ctrl`; `new_key` is `⌘N` or `⇧⌘O`.
pub fn help_rows(
    modifier: &str,
    new_key: &str,
    desktop: bool,
    server: &[ServerCommand],
) -> Vec<(String, String)> {
    let mut rows = vec![
        ("Enter".to_owned(), "send; while working, steer".to_owned()),
        (
            format!("{modifier}Enter"),
            "queue until the current turn finishes".to_owned(),
        ),
        ("Shift+Enter".to_owned(), "a new line".to_owned()),
        ("↑ ↓".to_owned(), "what you sent before".to_owned()),
        (
            "Esc".to_owned(),
            "stop the model; close a menu or panel".to_owned(),
        ),
        (new_key.to_owned(), "new session".to_owned()),
        (
            format!("{modifier}K"),
            "sessions, projects and actions".to_owned(),
        ),
        (
            format!("{modifier}B"),
            "show or hide the sidebar".to_owned(),
        ),
        (format!("{modifier},"), "settings".to_owned()),
        (format!("{modifier}/"), "this list".to_owned()),
        ("F2".to_owned(), "rename this session".to_owned()),
    ];
    if desktop {
        rows.push((
            format!("{modifier}F"),
            "find in this conversation".to_owned(),
        ));
    }
    rows.extend([
        ("@".to_owned(), "mention a file".to_owned()),
        (
            "!command".to_owned(),
            "run in your own shell and share it".to_owned(),
        ),
        ("!!command".to_owned(), "run without sharing".to_owned()),
    ]);
    rows.extend(
        COMMANDS
            .iter()
            .map(|command| (command.name.to_owned(), command.detail.to_owned())),
    );
    rows.extend(server.iter().map(|command| {
        (
            format!("/{}", command.name),
            format!("{} (sent to the model)", command.description),
        )
    }));
    rows
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn composer_command_rows() -> wasm_bindgen::JsValue {
    use wasm_bindgen::JsValue;
    let rows = js_sys::Array::new();
    for command in COMMANDS {
        let row = js_sys::Array::new();
        row.push(&JsValue::from_str(command.name));
        row.push(&JsValue::from_str(command.detail));
        rows.push(&row);
    }
    rows.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Vec<ServerCommand> {
        vec![
            ServerCommand {
                name: "helpme".to_owned(),
                description: "from the service".to_owned(),
            },
            ServerCommand {
                name: "diff".to_owned(),
                description: "also from the service".to_owned(),
            },
        ]
    }

    #[test]
    fn the_command_word_filters_local_commands_before_service_ones() {
        let all = command_items("/", &server());
        assert_eq!(all[0].key, "/new");
        assert!(all.iter().any(|item| item.key == "/diff"));
        assert!(all.iter().any(|item| item.key == "/helpme"));
        let help = command_items("/h", &server());
        assert_eq!(
            help.iter()
                .map(|item| item.key.as_str())
                .collect::<Vec<_>>(),
            ["/help", "/helpme"]
        );
        assert_eq!(help[0].kind, ItemKind::Effect(Effect::Help));
        assert_eq!(help[1].kind, ItemKind::Message);
        assert!(
            command_items("/zz", &server()).is_empty(),
            "a word nothing starts with offers nothing"
        );
    }

    #[test]
    fn a_file_item_carries_no_command_behaviour() {
        let items = file_items(&["src/main.rs".to_owned()]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].key, "src/main.rs");
        assert_eq!(items[0].kind, ItemKind::File);
    }

    #[test]
    fn an_unknown_word_names_the_nearest_command_once() {
        assert_eq!(
            unknown_notice("/dif", "/diff"),
            "/dif is not a command here (/diff?). Type / to see them; \
             start with a space to send it to the model as it is."
        );
        assert!(
            unknown_notice("/zz", "").starts_with("/zz is not a command here. Type /"),
            "no near match leaves the parentheses out"
        );
    }

    #[test]
    fn help_rows_keep_the_page_order_and_add_service_commands_last() {
        let rows = help_rows("⌘", "⌘N", false, &server());
        assert_eq!(
            rows[0],
            ("Enter".to_owned(), "send; while working, steer".to_owned())
        );
        assert!(rows.iter().any(|(key, _)| key == "⌘Enter"));
        assert!(
            !rows.iter().any(|(key, _)| key == "⌘F"),
            "no find on a browser"
        );
        assert!(rows.iter().any(|(key, _)| key == "/help"));
        assert_eq!(rows[rows.len() - 2].0, "/helpme");
        assert_eq!(rows[rows.len() - 1].0, "/diff");
        assert!(rows[rows.len() - 1].1.ends_with("(sent to the model)"));
        let desktop = help_rows("Ctrl", "CtrlN", true, &server());
        assert!(desktop.iter().any(|(key, _)| key == "CtrlF"));
    }
}
