//! Which native `freehand` executable the shell starts.
//!
//! A shipped app uses its bundled binary. A source checkout uses the native workspace build under
//! `target/`. There is deliberately no `.venv` or PATH/Python fallback: the desktop shell and its
//! daemon are always the same native program. `FREEHAND_BIN` wins outright, even when it is wrong:
//! the start failure then names the path the person chose instead of silently running another build.

use std::env;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Resolution {
    pub env_bin: Option<PathBuf>,
    pub dev: bool,
    pub dev_root: PathBuf,
    pub resources: Option<PathBuf>,
    pub state_cli: Option<PathBuf>,
}

impl Resolution {
    pub fn resolve(&self) -> Option<PathBuf> {
        if let Some(bin) = self
            .env_bin
            .as_ref()
            .filter(|path| !path.as_os_str().is_empty())
        {
            return Some(bin.clone());
        }
        if self.dev {
            let root = &self.dev_root;
            for profile in ["debug", "release"] {
                let built = root.join("target").join(profile).join("freehand");
                if executable(&built) {
                    return Some(built);
                }
            }
        }
        if let Some(resources) = &self.resources {
            let bundled = resources.join("freehand/freehand");
            if executable(&bundled) {
                return Some(bundled);
            }
        }
        if let Some(chosen) = self.state_cli.as_ref().filter(|path| executable(path)) {
            return Some(chosen.clone());
        }
        None
    }
}

fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

pub fn home() -> PathBuf {
    env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn executable_file(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "#!/bin/sh\n").unwrap();
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }

    fn resolution(root: &Path) -> Resolution {
        Resolution {
            env_bin: None,
            dev: true,
            dev_root: root.to_path_buf(),
            resources: Some(root.join("resources")),
            state_cli: None,
        }
    }

    #[test]
    fn development_checkout_wins_then_bundle_then_remembered() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let debug = root.join("target/debug/freehand");
        let release = root.join("target/release/freehand");
        let bundled = root.join("resources/freehand/freehand");
        let chosen = root.join("chosen/freehand");
        for path in [&debug, &release, &bundled, &chosen] {
            executable_file(path);
        }
        let mut settings = resolution(root);
        assert_eq!(settings.resolve(), Some(debug));

        settings.env_bin = Some(PathBuf::from("/explicit/freehand"));
        assert_eq!(
            settings.resolve(),
            Some(PathBuf::from("/explicit/freehand"))
        );
        settings.env_bin = None;
        fs::remove_file(root.join("target/debug/freehand")).unwrap();
        assert_eq!(settings.resolve(), Some(release));

        settings.dev = false;
        assert_eq!(settings.resolve(), Some(bundled));
        fs::remove_file(root.join("resources/freehand/freehand")).unwrap();
        settings.state_cli = Some(chosen.clone());
        assert_eq!(settings.resolve(), Some(chosen));
    }

    #[test]
    fn missing_and_non_executable_candidates_are_skipped() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let plain = root.join("target/debug/freehand");
        fs::create_dir_all(plain.parent().unwrap()).unwrap();
        fs::write(&plain, "not executable").unwrap();
        let settings = resolution(root);
        assert_eq!(settings.resolve(), None);
    }

    #[test]
    fn no_python_or_path_fallback_is_used() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        executable_file(&root.join(".venv/bin/freehand"));
        executable_file(&root.join("installed/freehand"));
        let settings = resolution(root);
        assert_eq!(settings.resolve(), None);
    }
}
