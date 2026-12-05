//! The page's shortcut overrides, validated exactly as `desktop/main.js` does before a menu is
//! rebuilt. Accelerators use Tauri's `CmdOrCtrl` spelling; the page sends `Mod`.

use serde_json::{Map, Value};

pub const KEYS: [&str; 10] = [
    "new", "switcher", "settings", "sidebar", "files", "git", "terminal", "tasks", "health",
    "panel",
];

const CONFLICTS: [&str; 10] = [
    "Mod+Q", "Mod+W", "Mod+R", "Mod+L", "Mod+T", "Mod+C", "Mod+V", "Mod+X", "Mod+Z", "Mod+A",
];

/// Tauri menu accelerator for a page shortcut.
pub fn accelerator(value: &str) -> String {
    value.replacen("Mod", "CmdOrCtrl", 1)
}

pub fn validate(keys: &Map<String, Value>) -> Result<(), String> {
    let mut values = Vec::with_capacity(keys.len());
    for (key, value) in keys {
        let Some(value) = value.as_str() else {
            return Err("Invalid or conflicting shortcut".to_owned());
        };
        if !KEYS.contains(&key.as_str()) || !valid_accelerator(value) || CONFLICTS.contains(&value)
        {
            return Err("Invalid or conflicting shortcut".to_owned());
        }
        values.push(value);
    }
    values.sort_unstable();
    if values.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("Invalid or conflicting shortcut".to_owned());
    }
    Ok(())
}

/// `[Mod+][Alt+][Shift+]<key>`; the page's regex also requires a `+`, so a plain letter is invalid.
fn valid_accelerator(value: &str) -> bool {
    let parts: Vec<&str> = value.split('+').collect();
    if parts.len() < 2 {
        return false;
    }
    let key = parts[parts.len() - 1];
    let mut characters = key.chars();
    let Some(character) = characters.next() else {
        return false;
    };
    if characters.next().is_some()
        || !(character.is_ascii_uppercase()
            || character.is_ascii_digit()
            || matches!(character, ',' | '.' | '/' | ';' | '`' | '=' | '-'))
    {
        return false;
    }
    let mut index = 0;
    for modifier in ["Mod", "Alt", "Shift"] {
        if parts.get(index).is_some_and(|part| *part == modifier) {
            index += 1;
        }
    }
    index == parts.len() - 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn keys(pairs: &[(&str, &str)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), json!(value)))
            .collect()
    }

    #[test]
    fn allows_the_page_s_shortcut_alphabet() {
        assert_eq!(accelerator("Mod+Alt+B"), "CmdOrCtrl+Alt+B");
        validate(&keys(&[
            ("new", "Mod+N"),
            ("panel", "Mod+Alt+B"),
            ("files", "Alt+1"),
        ]))
        .unwrap();
        validate(&keys(&[("new", "Mod+Alt+Shift+X"), ("settings", "Mod+,")])).unwrap();
    }

    #[test]
    fn rejects_conflicts_duplicates_unknown_keys_and_bad_order() {
        for pairs in [
            vec![("panel", "Mod+Q")],
            vec![("new", "Mod+N"), ("switcher", "Mod+N")],
            vec![("unknown", "Mod+N")],
            vec![("new", "Mod+n")],
            vec![("new", "N")],
            vec![("new", "Mod+Shift+Alt+X")],
            vec![("new", "Ctrl+N")],
            vec![("new", "Mod+NN")],
        ] {
            assert!(validate(&keys(&pairs)).is_err(), "{pairs:?}");
        }
    }
}
