//! What a line typed into the composer means: a message, a shell command, or a page command.
//!
//! The page's `send()` used to decide this in JavaScript. The decision is pure and lives here; the
//! page still performs the chosen command, because those actions open dialogs and change page state.

use serde::Serialize;

/// The page's `!command` / `!!command` shell line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shell {
    pub command: String,
    pub share: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Send the text to the model.
    Message,
    /// Run it in the person's shell.
    Shell(Shell),
    /// A page or server command, named by its leading slash.
    Command,
    /// A slash word the page does not know; it says so instead of sending.
    Unknown { near: String },
}

impl Route {
    pub fn kind(&self) -> &'static str {
        match self {
            Route::Message => "message",
            Route::Shell(_) => "shell",
            Route::Command => "command",
            Route::Unknown { .. } => "unknown",
        }
    }
}

/// Classify one composer line. `local` are the page's own slash commands; `server` are commands the
/// running service advertises, which are sent to the model rather than handled by the page.
pub fn classify(text: &str, local: &[String], server: &[String]) -> Route {
    let trimmed = text.trim_start();
    if let Some(rest) = trimmed.strip_prefix("!!") {
        return Route::Shell(Shell {
            command: rest.trim().to_owned(),
            share: false,
        });
    }
    if let Some(rest) = trimmed.strip_prefix('!') {
        return Route::Shell(Shell {
            command: rest.trim().to_owned(),
            share: true,
        });
    }
    if !text.starts_with('/') {
        return Route::Message;
    }
    let name = text.split_whitespace().next().unwrap_or("");
    if local.iter().any(|command| command == name) {
        return Route::Command;
    }
    let lowered = name.to_lowercase();
    if server.iter().any(|command| command == &lowered) || name[1..].contains('/') || name == "/" {
        return Route::Message;
    }
    let near = local
        .iter()
        .chain(server)
        .find(|command| {
            command
                .chars()
                .skip(1)
                .take(2)
                .eq(name.chars().skip(1).take(2))
        })
        .cloned()
        .unwrap_or_default();
    Route::Unknown { near }
}

/// The JSON shape the page reads: `kind`, `command`, `share`, `near`.
#[derive(Serialize)]
pub struct Decision {
    pub kind: &'static str,
    pub command: String,
    pub share: bool,
    pub near: String,
}

pub fn decision(text: &str, local: &[String], server: &[String]) -> Decision {
    match classify(text, local, server) {
        Route::Message => Decision {
            kind: "message",
            command: String::new(),
            share: false,
            near: String::new(),
        },
        Route::Shell(shell) => Decision {
            kind: "shell",
            command: shell.command,
            share: shell.share,
            near: String::new(),
        },
        Route::Command => Decision {
            kind: "command",
            command: String::new(),
            share: false,
            near: String::new(),
        },
        Route::Unknown { near } => Decision {
            kind: "unknown",
            command: String::new(),
            share: false,
            near,
        },
    }
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn dispatch_classify(text: &str, local_json: &str, server_json: &str) -> String {
    let local: Vec<String> = serde_json::from_str(local_json).unwrap_or_default();
    let server: Vec<String> = serde_json::from_str(server_json).unwrap_or_default();
    serde_json::to_string(&decision(text, &local, &server))
        .unwrap_or_else(|_| "{\"kind\":\"message\"}".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands() -> Vec<String> {
        ["/diff", "/help", "/new", "/model"]
            .map(str::to_owned)
            .to_vec()
    }

    #[test]
    fn shell_lines_keep_the_page_share_rule() {
        assert_eq!(
            classify("!ls -la", &commands(), &[]),
            Route::Shell(Shell {
                command: "ls -la".to_owned(),
                share: true
            })
        );
        assert_eq!(
            classify("  !!pwd  ", &commands(), &[]),
            Route::Shell(Shell {
                command: "pwd".to_owned(),
                share: false
            })
        );
        assert_eq!(
            classify("!", &commands(), &[]),
            Route::Shell(Shell {
                command: String::new(),
                share: true
            })
        );
    }

    #[test]
    fn slash_words_are_page_commands_served_commands_or_messages() {
        assert_eq!(classify("  /diff HEAD~1", &commands(), &[]), Route::Message);
        assert_eq!(classify("/diff HEAD~1", &commands(), &[]), Route::Command);
        assert_eq!(
            classify(
                "/servercommand now",
                &commands(),
                &["/servercommand".to_owned()]
            ),
            Route::Message
        );
        assert_eq!(
            classify("/dif", &commands(), &[]),
            Route::Unknown {
                near: "/diff".to_owned()
            }
        );
        assert_eq!(classify("hello /diff", &commands(), &[]), Route::Message);
        assert_eq!(classify("/path/to/file", &commands(), &[]), Route::Message);
        assert_eq!(classify("/", &commands(), &[]), Route::Message);
    }

    #[test]
    fn a_leading_space_keeps_a_slash_line_for_the_model() {
        assert_eq!(classify(" /diff", &commands(), &[]), Route::Message);
    }
}
