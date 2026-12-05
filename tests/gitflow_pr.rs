//! The optional GitHub CLI lookup behind `summary`: a fake `gh` answers, so no network is used.
//! This test binary holds a single test because it changes PATH.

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
async fn a_signed_in_gh_names_the_pull_request_and_the_cache_is_forgettable()
-> Result<(), Box<dyn StdError>> {
    let git = find_git();
    let root = tempfile::tempdir()?;
    let repo = root.path().join("repository");
    fs::create_dir(&repo)?;
    let repo = repo.canonicalize()?;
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
    real_git(&git, &repo, &["switch", "-q", "-c", "feature"]);
    real_git(
        &git,
        &repo,
        &["remote", "add", "origin", "https://github.com/me/proj.git"],
    );
    real_git(
        &git,
        &repo,
        &["update-ref", "refs/remotes/origin/feature", "HEAD"],
    );
    real_git(&git, &repo, &["config", "branch.feature.remote", "origin"]);
    real_git(
        &git,
        &repo,
        &["config", "branch.feature.merge", "refs/heads/feature"],
    );

    let shim = root.path().join("bin");
    fs::create_dir(&shim)?;
    let log = root.path().join("gh.log");
    let answer = root.path().join("gh.json");
    fs::write(
        &answer,
        r#"{"number":7,"url":"https://github.com/me/proj/pull/7","state":"OPEN","title":"Fixture"}"#,
    )?;
    let fake_gh = shim.join("gh");
    fs::write(
        &fake_gh,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$FIXTURE_LOG\"\ncat \"$FIXTURE_ANSWER\"\n",
    )?;
    fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755))?;
    let mut directories = vec![shim];
    directories.extend(std::env::split_paths(
        &std::env::var_os("PATH").expect("PATH"),
    ));
    let path = std::env::join_paths(directories)?;

    // SAFETY: this integration-test binary runs exactly one test, so no other thread reads the
    // environment while these values change.
    unsafe {
        std::env::set_var("PATH", path);
        std::env::set_var("FIXTURE_LOG", &log);
        std::env::set_var("FIXTURE_ANSWER", &answer);
    }

    let summary = gitflow::summary(&repo, true).await?;
    let summary = summary.repository.expect("a repository summary");
    assert!(summary.gh);
    let pr = summary.pr.as_ref().expect("the pull request");
    assert_eq!(pr["number"], 7);
    assert_eq!(pr["state"], "OPEN");
    assert_eq!(pr["url"], "https://github.com/me/proj/pull/7");
    assert_eq!(summary.quick.label, "View PR");
    assert_eq!(summary.quick.action, Some("view-pr"));
    let calls: Vec<String> = fs::read_to_string(&log)?
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        calls,
        ["pr view feature --json number,url,state,title"],
        "the cached lookup is one fixed argv"
    );

    // Inside the minute's cache the answer is reused; `pr: false` never asks.
    gitflow::summary(&repo, true).await?;
    gitflow::summary(&repo, false).await?;
    assert_eq!(fs::read_to_string(&log)?.lines().count(), 1);

    fs::write(
        &answer,
        r#"{"number":7,"url":"https://github.com/me/proj/pull/7","state":"CLOSED","title":"Fixture"}"#,
    )?;
    gitflow::summary(&repo, true).await?;
    assert_eq!(fs::read_to_string(&log)?.lines().count(), 1);

    gitflow::forget_pull_request(&repo, "feature");
    let summary = gitflow::summary(&repo, true).await?;
    let summary = summary.repository.expect("a repository summary");
    assert_eq!(
        summary.pr.as_ref().expect("the pull request")["state"],
        "CLOSED"
    );
    assert_eq!(summary.quick.action, Some("pr"));
    assert_eq!(fs::read_to_string(&log)?.lines().count(), 2);
    Ok(())
}
