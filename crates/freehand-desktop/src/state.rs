//! `state.json` between starts: the selected folder, window bounds, last session hash, chosen CLI
//! and shortcut overrides. Unknown fields survive a rewrite, as they do in `desktop/main.js`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

#[derive(Debug)]
pub struct State {
    path: PathBuf,
    value: Map<String, Value>,
}

impl State {
    pub fn load(path: PathBuf) -> Self {
        let value = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| match value {
                Value::Object(map) => Some(map),
                _ => None,
            })
            .unwrap_or_default();
        Self { path, value }
    }

    fn write(&self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut encoded = serde_json::to_vec(&Value::Object(self.value.clone()))?;
        encoded.push(b'\n');
        fs::write(&self.path, encoded)
    }

    /// Change one field and persist it. Unknown fields are kept.
    pub fn remember(&mut self, key: &str, value: Value) -> io::Result<()> {
        self.value.insert(key.to_owned(), value);
        self.write()
    }

    pub fn cli(&self) -> Option<PathBuf> {
        self.value
            .get("cli")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    }

    pub fn session(&self) -> String {
        self.value
            .get("session")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }

    /// `None` means "no saved choice"; `Some(None)` means the person chose **No project**.
    pub fn folder(&self) -> Option<Option<PathBuf>> {
        match self.value.get("folder") {
            Some(Value::Null) => Some(None),
            Some(Value::String(path)) => Some(Some(PathBuf::from(path))),
            _ => None,
        }
    }

    pub fn selected_folder(&self) -> Option<PathBuf> {
        self.folder().flatten().filter(|path| path.is_dir())
    }

    /// The server is started here: the selected project, or the home directory for **No project**.
    pub fn last_folder(&self, home: &Path) -> PathBuf {
        self.selected_folder().unwrap_or_else(|| home.to_path_buf())
    }

    /// `null` means **No project**; a path is stored only while it is still a directory.
    pub fn remember_folder(&mut self, folder: Option<&Path>) -> io::Result<()> {
        let value = match folder {
            None => Value::Null,
            Some(path) if path.is_dir() => Value::String(path.to_string_lossy().into_owned()),
            Some(_) => return Ok(()),
        };
        self.remember("folder", value)
    }

    pub fn remember_session(&mut self, hash: &str) -> io::Result<()> {
        self.remember("session", Value::String(hash.to_owned()))
    }

    pub fn shortcuts(&self) -> Map<String, Value> {
        self.value
            .get("shortcuts")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    pub fn remember_shortcuts(&mut self, shortcuts: &Map<String, Value>) -> io::Result<()> {
        self.remember("shortcuts", Value::Object(shortcuts.clone()))
    }

    pub fn bounds(&self) -> Option<Bounds> {
        let bounds = self.value.get("bounds")?.as_object()?;
        Some(Bounds {
            x: bounds.get("x").and_then(Value::as_i64).map(|x| x as i32),
            y: bounds.get("y").and_then(Value::as_i64).map(|y| y as i32),
            width: bounds
                .get("width")
                .and_then(Value::as_u64)
                .map(|w| w as u32),
            height: bounds
                .get("height")
                .and_then(Value::as_u64)
                .map(|h| h as u32),
        })
    }

    pub fn remember_bounds(&mut self, bounds: &Bounds) -> io::Result<()> {
        let mut map = Map::new();
        if let Some(x) = bounds.x {
            map.insert("x".to_owned(), Value::from(x));
        }
        if let Some(y) = bounds.y {
            map.insert("y".to_owned(), Value::from(y));
        }
        if let Some(width) = bounds.width {
            map.insert("width".to_owned(), Value::from(width));
        }
        if let Some(height) = bounds.height {
            map.insert("height".to_owned(), Value::from(height));
        }
        self.remember("bounds", Value::Object(map))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state() -> (tempfile::TempDir, State) {
        let dir = tempfile::tempdir().unwrap();
        let state = State::load(dir.path().join("state.json"));
        (dir, state)
    }

    #[test]
    fn null_and_invalid_folders_keep_their_meaning() {
        let (dir, mut state) = state();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        state.remember_folder(Some(&project)).unwrap();
        assert_eq!(state.selected_folder(), Some(project.clone()));
        state
            .remember_folder(Some(&dir.path().join("gone")))
            .unwrap();
        assert_eq!(state.selected_folder(), Some(project));
        state.remember_folder(None).unwrap();
        assert_eq!(state.selected_folder(), None);
        assert_eq!(state.folder(), Some(None));
        assert_eq!(state.last_folder(dir.path()), dir.path());
    }

    #[test]
    fn unknown_fields_bounds_and_shortcuts_round_trip() {
        let (dir, mut state) = state();
        state.remember("foreign", json!({"kept": true})).unwrap();
        state
            .remember_bounds(&Bounds {
                x: Some(12),
                y: Some(-4),
                width: Some(1280),
                height: Some(860),
            })
            .unwrap();
        let mut shortcuts = Map::new();
        shortcuts.insert("new".to_owned(), json!("Mod+N"));
        state.remember_shortcuts(&shortcuts).unwrap();
        state.remember_session("#session/s1").unwrap();

        let loaded = State::load(dir.path().join("state.json"));
        assert_eq!(loaded.value.get("foreign"), Some(&json!({"kept": true})));
        assert_eq!(
            loaded.bounds(),
            Some(Bounds {
                x: Some(12),
                y: Some(-4),
                width: Some(1280),
                height: Some(860)
            })
        );
        assert_eq!(loaded.shortcuts().get("new"), Some(&json!("Mod+N")));
        assert_eq!(loaded.session(), "#session/s1");
    }

    #[test]
    fn a_broken_file_is_an_empty_first_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, "not json").unwrap();
        let state = State::load(path);
        assert_eq!(state.folder(), None);
        assert_eq!(state.session(), "");
    }
}
