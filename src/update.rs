//! `freehand update`: find the newest published native release and hand this installation to the copy of
//! `install.sh` compiled into the binary. The installer script is never downloaded or run from a release.
//!
//! Release selection follows the desktop updater's published-version rules: a draft never counts, the tag must be
//! exactly `v` plus canonical SemVer, build metadata is ignored, and only a strictly newer version is installed.
//! The destination is the directory that holds the running executable; a Cargo target directory is a source
//! checkout, not an installation, and is refused before any network access.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::fs::Permissions;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use semver::Version;
use serde::Deserialize;

const API: &str = "https://api.github.com/repos/spgsroot/FreeHand-rs/releases?per_page=100";
const INSTALLER: &str = include_str!("../install.sh");
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const USER_AGENT: &str = concat!("Freehand/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    draft: bool,
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let destination = destination()?;
    let Some(latest) = latest_release(&current)? else {
        println!("Freehand {current} is up to date.");
        return Ok(());
    };
    println!(
        "Freehand {current} -> {latest}: updating {}.",
        destination.display()
    );
    install(&destination, &latest.to_string())
}

/// The running executable's directory, but only for a real native install. `current_exe` follows a symlink, so
/// replacing its parent keeps the binary the shell actually runs.
fn destination() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let executable = env::current_exe()?;
    let executable = fs::canonicalize(&executable).unwrap_or(executable);
    if executable.file_name() != Some(OsStr::new("freehand")) {
        return Err(format!(
            "update only replaces an installed freehand binary, not {}",
            executable.display()
        )
        .into());
    }
    if is_source_checkout(&executable) {
        return Err(format!(
            "Freehand {} runs from a source checkout at {}; update it with git pull.",
            env!("CARGO_PKG_VERSION"),
            executable.display()
        )
        .into());
    }
    let directory = executable
        .parent()
        .ok_or_else(|| "the freehand executable has no parent directory".to_string())?
        .to_owned();
    if directory.join("freehand").is_dir() {
        return Err(format!(
            "{} is a directory; remove it before updating",
            directory.join("freehand").display()
        )
        .into());
    }
    Ok(directory)
}

fn is_source_checkout(executable: &Path) -> bool {
    let Some(build_dir) = executable.parent() else {
        return false;
    };
    let Some(name) = build_dir.file_name() else {
        return false;
    };
    if name != "debug" && name != "release" {
        return false;
    }
    let Some(parent) = build_dir.parent() else {
        return false;
    };
    if parent.file_name() == Some(OsStr::new("target")) {
        return true;
    }
    parent.parent().and_then(Path::file_name) == Some(OsStr::new("target"))
}

fn latest_release(current: &Version) -> Result<Option<Version>, Box<dyn std::error::Error>> {
    let api = env::var("FREEHAND_UPDATE_API").unwrap_or_else(|_| API.to_owned());
    let client = reqwest::blocking::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .build()?;
    let response = client
        .get(api)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .send()?;
    if !response.status().is_success() {
        return Err(format!("release discovery failed (HTTP {})", response.status()).into());
    }
    let releases: Vec<Release> = response.json()?;
    Ok(newest(&releases, current))
}

fn newest(releases: &[Release], current: &Version) -> Option<Version> {
    releases
        .iter()
        .filter_map(published_version)
        .filter(|version| version > current)
        .max()
}

fn published_version(release: &Release) -> Option<Version> {
    if release.draft {
        return None;
    }
    let raw = release.tag_name.strip_prefix('v')?;
    let version = Version::parse(raw).ok()?;
    (version.to_string() == raw && version.build.is_empty()).then_some(version)
}

fn install(destination: &Path, version: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut installer = tempfile::Builder::new()
        .prefix("freehand-update-")
        .suffix(".sh")
        .tempfile()?;
    installer.write_all(INSTALLER.as_bytes())?;
    installer
        .as_file()
        .set_permissions(Permissions::from_mode(0o700))?;
    installer.as_file().sync_all()?;
    let status = Command::new("sh")
        .arg(installer.path())
        .env("FREEHAND_VERSION", version)
        .env("FREEHAND_BIN_DIR", destination)
        // A release update never uses a local staged archive or another target.
        .env_remove("FREEHAND_ARCHIVE")
        .env_remove("FREEHAND_CHECKSUMS")
        .env_remove("FREEHAND_TARGET")
        .status()?;
    if !status.success() {
        return Err(format!("installer exited with status {status}").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Release, is_source_checkout, newest};
    use semver::Version;
    use std::path::Path;

    fn release(tag: &str, draft: bool) -> Release {
        Release {
            tag_name: tag.to_owned(),
            draft,
        }
    }

    #[test]
    fn newest_skips_drafts_malformed_tags_and_versions_that_are_not_newer() {
        let releases = [
            release("v9.9.9", true),
            release("v0.9.0", false),
            release("v0.10.0", false),
            release("v0.10.0+build", false),
            release("v0.11", false),
            release("other-tag", false),
        ];
        assert_eq!(
            newest(&releases, &Version::parse("0.9.5").unwrap()),
            Some(Version::parse("0.10.0").unwrap())
        );
        assert_eq!(newest(&releases, &Version::parse("0.10.0").unwrap()), None);
    }

    #[test]
    fn cargo_target_directories_are_source_checkouts() {
        assert!(is_source_checkout(Path::new("/repo/target/debug/freehand")));
        assert!(is_source_checkout(Path::new(
            "/repo/target/aarch64-apple-darwin/release/freehand"
        )));
        assert!(!is_source_checkout(Path::new(
            "/home/me/.local/bin/freehand"
        )));
        assert!(!is_source_checkout(Path::new("/repo/target/freehand")));
    }
}
