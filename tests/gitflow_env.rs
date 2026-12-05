//! The Git argv and environment the port hands to Git: fsmonitor and interactive credentials off,
//! inherited `GIT_*` variables dropped, literal pathspecs on. A shim `git` logs what it received
//! and runs the real one, and this test binary holds a single test because it changes PATH.

use std::error::Error as StdError;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use freehand::storage::gitflow;

fn find_git() -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH");
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join("git");
        if candidate
            .metadata()
            .is_ok_and(|metadata| metadata.is_file())
        {
            return candidate;
        }
    }
    panic!("git is not on PATH");
}

fn real_git(git: &Path, dir: &Path, args: &[&str]) {
    let output = Command::new(git)
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn git_runs_with_the_guarded_argv_and_environment() -> Result<(), Box<dyn StdError>> {
    let git = find_git();
    let root = tempfile::tempdir()?;
    let repo = root.path().join("repository");
    fs::create_dir(&repo)?;
    real_git(&git, &repo, &["init", "-q", "--template=", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Fixture"),
        ("user.email", "fixture@example.invalid"),
        ("commit.gpgsign", "false"),
    ] {
        real_git(&git, &repo, &["config", key, value]);
    }
    fs::write(repo.join("a.txt"), "a\n")?;
    real_git(&git, &repo, &["add", "--all"]);
    real_git(&git, &repo, &["commit", "-q", "-m", "initial"]);

    let shim = root.path().join("bin");
    fs::create_dir(&shim)?;
    let log = root.path().join("argv.log");
    let fake_git = shim.join("git");
    fs::write(
        &fake_git,
        "#!/bin/sh\n\
         { printf 'argv'; for arg in \"$@\"; do printf ' [%s]' \"$arg\"; done; \
           printf '\\nGIT_DIR=%s GIT_TERMINAL_PROMPT=%s GIT_LITERAL_PATHSPECS=%s\\n' \
           \"${GIT_DIR-<unset>}\" \"${GIT_TERMINAL_PROMPT-<unset>}\" \
           \"${GIT_LITERAL_PATHSPECS-<unset>}\"; } >> \"$FIXTURE_LOG\"\n\
         exec \"$FIXTURE_GIT\" \"$@\"\n",
    )?;
    fs::set_permissions(&fake_git, fs::Permissions::from_mode(0o755))?;
    let mut directories = vec![shim];
    directories.extend(std::env::split_paths(
        &std::env::var_os("PATH").expect("PATH"),
    ));
    let path = std::env::join_paths(directories)?;

    // SAFETY: this integration-test binary runs exactly one test, so no other thread reads the
    // environment while these values change.
    unsafe {
        std::env::set_var("PATH", path);
        std::env::set_var("GIT_DIR", root.path().join("wrong-git-dir"));
        std::env::set_var("GIT_WORK_TREE", root.path().join("wrong-work-tree"));
        std::env::set_var("GIT_TERMINAL_PROMPT", "1");
        std::env::set_var("GIT_LITERAL_PATHSPECS", "0");
        std::env::set_var("FIXTURE_LOG", &log);
        std::env::set_var("FIXTURE_GIT", &git);
    }

    let status = gitflow::git_status(&repo).await?;
    assert_eq!(status.branch, "main");

    let log = fs::read_to_string(&log)?;
    assert!(
        log.contains(
            "[-c] [core.fsmonitor=false] [-c] [credential.interactive=false] \
             [rev-parse] [--show-toplevel]"
        ),
        "{log}"
    );
    let guarded = "GIT_DIR=<unset> GIT_TERMINAL_PROMPT=0 GIT_LITERAL_PATHSPECS=1";
    let lines: Vec<&str> = log
        .lines()
        .filter(|line| line.starts_with("GIT_DIR="))
        .collect();
    assert!(lines.len() > 1);
    assert!(lines.iter().all(|line| *line == guarded), "{log}");
    Ok(())
}
