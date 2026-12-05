//! The words the changes drawer, undo and rewind share, and the checkpoint rule the page accepts.

/// The page's `since`: the sentence a change list is counted from.
pub fn since(label: Option<&str>) -> String {
    match label.filter(|label| !label.is_empty()) {
        Some(label) => {
            let short: String = if label.chars().count() > 60 {
                format!("{}…", label.chars().take(59).collect::<String>())
            } else {
                label.to_owned()
            };
            format!("since “{short}”")
        }
        None => "since your last message".to_owned(),
    }
}

/// "1 file", "2 files".
pub fn plural(n: i64, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Context sizes as the page shows them: 950, 1.2K, 3M.
pub fn tokens(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 100_000 {
        format!("{}K", (n as f64 / 1000.0).round() as i64)
    } else if n >= 1000 {
        format!("{:.1}K", n as f64 / 1000.0)
    } else {
        n.max(0).to_string()
    }
}

/// The first letter in capitals, as a drawer title starts.
pub fn cap(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// A checkpoint the server accepts, so a preview cannot be asked for an arbitrary revision.
pub fn checkpoint(commit: &str) -> bool {
    (7..=64).contains(&commit.len())
        && commit
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// A change list's status word.
pub fn status_name(status: &str) -> &'static str {
    match status {
        "A" => "Added",
        "M" => "Changed",
        "D" => "Removed",
        _ => "",
    }
}

/// The context strip's colour and name for one item kind.
pub fn context_kind(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "user" => ("You", "#3a78ff"),
        "assistant" => ("The model", "#7a4dff"),
        "reasoning" => ("Thinking", "#d43dd0"),
        "call" => ("Commands", "#ff4d8d"),
        "result" => ("Output", "#ff8a2a"),
        "note" => ("Notes", "#9aa0a8"),
        _ => return None,
    })
}

/// The sentence above the context strip.
pub fn context_lede(items: usize, used: i64, window: Option<i64>) -> String {
    let of = match window {
        Some(window) => format!(" of {}. ", tokens(window)),
        None => ". ".to_owned(),
    };
    format!(
        "{}, about {} tokens{}This is the transcript the model reads on every step and edits itself: when \
         something is no longer needed, it cuts it out. Nothing here changes it.",
        plural(items as i64, "item"),
        tokens(used),
        of
    )
}

/// What the rewind dialog says under its file list.
pub fn rewind_status(off: Option<&str>, partial: bool, files: usize, legacy: bool) -> String {
    if let Some(off) = off.filter(|off| !off.is_empty()) {
        return off.to_owned();
    }
    if partial {
        return "Some file changes may not be listed. Files are checked again when you confirm."
            .to_owned();
    }
    if files == 0 {
        return "No file changes to revert.".to_owned();
    }
    if legacy {
        return "Files are checked again when you confirm.".to_owned();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_words_follow_the_pages_plural_and_since() {
        assert_eq!(plural(1, "file"), "1 file");
        assert_eq!(plural(3, "file"), "3 files");
        assert_eq!(since(None), "since your last message");
        assert_eq!(since(Some("add note")), "since “add note”");
        let long = "x".repeat(70);
        let text = since(Some(&long));
        assert!(text.ends_with("…”"));
        assert_eq!(text.chars().filter(|c| *c == 'x').count(), 59);
        assert_eq!(cap("changes since"), "Changes since");
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(1200), "1.2K");
        assert_eq!(tokens(100_000), "100K");
        assert_eq!(tokens(3_000_000), "3.0M");
    }

    #[test]
    fn only_relative_checkpoint_names_are_accepted() {
        assert!(checkpoint("abcdef1"));
        assert!(!checkpoint("abcdef"));
        assert!(!checkpoint("ABCDEF1"));
        assert!(!checkpoint("HEAD~1"));
        assert_eq!(status_name("A"), "Added");
        assert_eq!(status_name("D"), "Removed");
        assert_eq!(status_name("?"), "");
        assert_eq!(context_kind("call"), Some(("Commands", "#ff4d8d")));
        assert_eq!(context_kind("unknown"), None);
        assert_eq!(
            rewind_status(None, false, 0, false),
            "No file changes to revert."
        );
        assert!(rewind_status(None, true, 2, false).contains("may not be listed"));
        assert_eq!(
            rewind_status(Some("undo is off"), false, 2, false),
            "undo is off"
        );
    }

    #[test]
    fn the_context_lede_counts_items_and_window() {
        assert_eq!(
            context_lede(2, 1500, Some(8000)),
            "2 items, about 1.5K tokens of 8.0K. This is the transcript the model reads on every step and \
             edits itself: when something is no longer needed, it cuts it out. Nothing here changes it."
        );
    }
}
