pub mod auth;
pub mod context;
pub mod gitflow;
pub mod history;
pub mod html_export;
pub mod model_switch;
pub mod project;
pub mod session_lock;
pub mod session_start;
pub mod sessions;
pub mod settings;
pub mod snapshots;
pub mod transcript;
pub mod workbench_state;

use std::env;
use std::fs::{DirBuilder, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub fn home() -> io::Result<PathBuf> {
    if let Some(path) = env::var_os("FREEHAND_HOME").filter(|path| !path.is_empty()) {
        return Ok(path.into());
    }
    let path =
        env::home_dir().ok_or_else(|| io::Error::other("could not find the home directory"))?;
    let path = if path.as_os_str().is_empty() {
        Path::new("/")
    } else {
        &path
    };
    Ok(path.join(".freehand"))
}

/// Publish credentials or daemon discovery data without exposing bytes or a partial record.
pub fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "private file needs a parent")
    })?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary
        .as_file()
        .set_permissions(Permissions::from_mode(0o600))?;
    temporary.write_all(contents)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::write_private;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn private_file_replaces_the_old_record_without_rewriting_it_in_place() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("profile/auth.json");
        write_private(&path, b"{\"active\":null}\n")?;
        let old = path.with_file_name("old");
        fs::hard_link(&path, &old)?;

        write_private(&path, b"{\"active\":\"offline-fixture\"}\n")?;

        assert_eq!(fs::read(old)?, b"{\"active\":null}\n");
        assert_eq!(fs::read(&path)?, b"{\"active\":\"offline-fixture\"}\n");
        assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o600);
        assert_eq!(
            path.parent().unwrap().metadata()?.permissions().mode() & 0o777,
            0o700
        );
        Ok(())
    }
}
