//! Offline checks for the workbench Git port: status and summary parsing, safe argv and error
//! semantics, commit, and linked-worktree creation and merge. Every repository is disposable;
//! nothing pushes or reaches the network.

use std::error::Error as StdError;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use freehand::storage::gitflow::{self, QuickAction, RepositorySummary, Summary};
use serde_json::{Map, json};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn repository() -> Result<(tempfile::TempDir, PathBuf), Box<dyn StdError>> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("repository");
    fs::create_dir(&path)?;
    let path = path.canonicalize()?;
    git(&path, &["init", "-q", "--template=", "-b", "main"]);
    git(&path, &["config", "user.name", "Fixture"]);
    git(&path, &["config", "user.email", "fixture@example.invalid"]);
    git(&path, &["config", "commit.gpgsign", "false"]);
    git(&path, &["config", "core.hooksPath", ".no-hooks"]);
    Ok((root, path))
}

fn commit(dir: &Path, message: &str) {
    git(dir, &["add", "--all"]);
    git(dir, &["commit", "-q", "-m", message]);
}

fn home() -> Result<(tempfile::TempDir, PathBuf), Box<dyn StdError>> {
    let root = tempfile::tempdir()?;
    let path = root.path().canonicalize()?;
    Ok((root, path))
}

#[tokio::test]
async fn status_reports_renames_untracked_files_and_worktrees() -> Result<(), Box<dyn StdError>> {
    let (_root, repo) = repository()?;
    fs::write(repo.join("a.txt"), "one\n")?;
    fs::write(repo.join("b.txt"), "two\n")?;
    commit(&repo, "initial");
    git(&repo, &["mv", "a.txt", "renamed.txt"]);
    fs::write(repo.join("b.txt"), "changed\n")?;
    fs::write(repo.join("new file.txt"), "new\n")?;

    let status = gitflow::git_status(&repo).await?;

    assert_eq!(status.root, repo.to_string_lossy());
    assert_eq!(status.branch, "main");
    assert_eq!(status.branches, ["main"]);
    let rename = status
        .files
        .iter()
        .find(|file| file.path == "renamed.txt")
        .expect("the renamed file");
    assert_eq!((rename.index, rename.worktree), ('R', ' '));
    assert_eq!(rename.from.as_deref(), Some("a.txt"));
    let changed = status
        .files
        .iter()
        .find(|file| file.path == "b.txt")
        .expect("the changed file");
    assert_eq!((changed.index, changed.worktree), (' ', 'M'));
    let untracked = status
        .files
        .iter()
        .find(|file| file.path == "new file.txt")
        .expect("the untracked file");
    assert_eq!((untracked.index, untracked.worktree), ('?', '?'));
    assert!(
        status
            .log
            .lines()
            .next()
            .is_some_and(|line| line.contains('\t'))
    );
    assert_eq!(status.worktrees.len(), 1);
    assert_eq!(
        status.worktrees[0]["worktree"].as_str(),
        repo.to_string_lossy().as_ref()
    );
    assert_eq!(status.worktrees[0]["branch"], "refs/heads/main");
    assert!(status.remotes.is_empty());
    assert!(status.stashes.is_empty());

    let summary = gitflow::summary(&repo, false).await?;
    let summary = summary.repository.expect("a repository summary");
    assert!(summary.changed.contains(&"renamed.txt".to_owned()));
    assert_eq!(summary.changes, status.files.len());
    Ok(())
}

#[tokio::test]
async fn summary_counts_changes_and_offers_a_local_commit() -> Result<(), Box<dyn StdError>> {
    let (_root, repo) = repository()?;
    fs::write(repo.join("a.txt"), "one\n")?;
    commit(&repo, "initial");

    let clean = gitflow::summary(&repo, false).await?;
    assert!(clean.repo);
    let clean = clean.repository.expect("a repository summary");
    assert_eq!(clean.root, repo.to_string_lossy());
    assert_eq!(clean.branch, "main");
    assert_eq!(clean.default, "main");
    assert_eq!(clean.changes, 0);
    assert!(!clean.worktree);
    assert_eq!(clean.main, repo.to_string_lossy());
    assert_eq!(clean.quick.label, "Commit");
    assert_eq!(clean.quick.action, None);
    assert_eq!(
        clean.quick.hint,
        Some("Nothing to commit, and no remote to push to.")
    );

    fs::write(repo.join("a.txt"), "two\n")?;
    fs::write(repo.join("b.txt"), "new\n")?;
    let dirty = gitflow::summary(&repo, false).await?;
    let dirty = dirty.repository.expect("a repository summary");
    assert_eq!(dirty.changes, 2);
    assert_eq!(dirty.changed, ["a.txt", "b.txt"]);
    assert_eq!(dirty.quick.label, "Commit");
    assert_eq!(dirty.quick.action, Some("commit"));
    Ok(())
}

#[tokio::test]
async fn summary_caps_the_changed_list_but_not_the_count() -> Result<(), Box<dyn StdError>> {
    let (_root, repo) = repository()?;
    for index in 0..25 {
        fs::write(repo.join(format!("file-{index:02}.txt")), "before\n")?;
    }
    commit(&repo, "initial");
    for index in 0..25 {
        fs::write(repo.join(format!("file-{index:02}.txt")), "after\n")?;
    }

    let summary = gitflow::summary(&repo, false).await?;
    let summary = summary.repository.expect("a repository summary");
    assert_eq!(summary.changes, 25);
    assert_eq!(summary.changed.len(), 20);
    Ok(())
}

#[tokio::test]
async fn a_folder_outside_a_repository_is_not_one() -> Result<(), Box<dyn StdError>> {
    let root = tempfile::tempdir()?;
    let summary = gitflow::summary(root.path(), false).await?;
    assert!(!summary.repo);
    assert_eq!(serde_json::to_value(&summary)?, json!({"repo": false}));
    let quick = gitflow::quick_action(&summary);
    assert_eq!(quick.label, "Commit");
    assert_eq!(quick.action, None);
    assert_eq!(quick.hint, Some("This folder is not a Git repository."));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn state(
    branch: &str,
    changes: usize,
    remote: &str,
    ahead: u64,
    behind: u64,
    default: &str,
    upstream: &str,
    pr_state: Option<&str>,
) -> Summary {
    let pr = pr_state.map(|state| {
        let mut pr = Map::new();
        pr.insert("state".to_owned(), json!(state));
        pr
    });
    Summary {
        repo: true,
        repository: Some(RepositorySummary {
            root: "/repo".to_owned(),
            branch: branch.to_owned(),
            changes,
            upstream: upstream.to_owned(),
            changed: Vec::new(),
            ahead,
            behind,
            remote: remote.to_owned(),
            default: default.to_owned(),
            web: None,
            worktree: false,
            main: "/repo".to_owned(),
            gh: false,
            branches: Vec::new(),
            pr,
            quick: QuickAction::default(),
        }),
    }
}

#[test]
fn the_quick_action_follows_the_branch() {
    let cases = [
        (state("", 1, "origin", 0, 0, "main", "origin/x", None), None),
        (
            state("feature", 2, "", 0, 0, "main", "origin/x", None),
            Some("commit"),
        ),
        (
            state("feature", 2, "origin", 0, 1, "main", "origin/x", None),
            Some("commit"),
        ),
        (
            state("main", 2, "origin", 0, 0, "main", "origin/main", None),
            Some("commit-push"),
        ),
        (
            state("feature", 2, "origin", 0, 0, "main", "origin/x", None),
            Some("commit-push-pr"),
        ),
        (
            state(
                "feature",
                2,
                "origin",
                0,
                0,
                "main",
                "origin/x",
                Some("OPEN"),
            ),
            Some("commit-push"),
        ),
        (
            state("feature", 0, "origin", 0, 3, "main", "origin/x", None),
            Some("pull"),
        ),
        (
            state("feature", 0, "origin", 1, 3, "main", "origin/x", None),
            None,
        ),
        (
            state("main", 0, "origin", 1, 0, "main", "origin/main", None),
            Some("push"),
        ),
        (
            state("feature", 0, "origin", 1, 0, "main", "origin/x", None),
            Some("push-pr"),
        ),
        (
            state(
                "feature",
                0,
                "origin",
                0,
                0,
                "main",
                "origin/x",
                Some("open"),
            ),
            Some("view-pr"),
        ),
        (
            state("feature", 0, "origin", 0, 0, "main", "origin/x", None),
            Some("pr"),
        ),
        (
            state("main", 0, "origin", 0, 0, "main", "origin/main", None),
            None,
        ),
    ];
    for (summary, expected) in cases {
        let found = gitflow::quick_action(&summary);
        assert_eq!(found.action, expected, "{summary:?}");
        assert!(!found.label.is_empty());
        assert!(expected.is_some() || found.hint.is_some());
    }
}

#[test]
fn web_addresses_of_remotes() {
    let cases = [
        (
            "git@github.com:me/proj.git",
            Some("https://github.com/me/proj"),
        ),
        (
            "https://github.com/me/proj.git",
            Some("https://github.com/me/proj"),
        ),
        (
            "ssh://git@gitlab.example.com:22/team/proj.git",
            Some("https://gitlab.example.com/team/proj"),
        ),
        ("git@github.com:me/proj", Some("https://github.com/me/proj")),
        (
            "https://github.com/me/proj/",
            Some("https://github.com/me/proj"),
        ),
        ("user@host:path/sub", Some("https://host/path/sub")),
        ("/some/local/path", None),
        ("http://github.com/me/proj", None),
        ("ssh://host:notaport/team/proj", None),
        ("", None),
    ];
    for (remote, expected) in cases {
        assert_eq!(
            gitflow::web_url(remote),
            expected.map(str::to_owned),
            "{remote}"
        );
    }
}

#[test]
fn branch_names_are_trimmed_and_guarded() {
    assert_eq!(gitflow::branch_name("  fh/task  ").unwrap(), "fh/task");
    assert_eq!(gitflow::branch_name(&"x".repeat(200)).unwrap().len(), 200);
    let empty = gitflow::branch_name("   ").unwrap_err();
    assert_eq!((empty.status(), empty.message()), (400, "Name the branch."));
    let option = gitflow::branch_name("-x").unwrap_err();
    assert_eq!(
        (option.status(), option.message()),
        (400, "Invalid branch name.")
    );
    let long = gitflow::branch_name(&"x".repeat(201)).unwrap_err();
    assert_eq!(
        (long.status(), long.message()),
        (400, "Invalid branch name.")
    );
}

#[tokio::test]
async fn commit_all_requires_a_message_and_commits_everything() -> Result<(), Box<dyn StdError>> {
    let (_root, repo) = repository()?;
    fs::write(repo.join("a.txt"), "one\n")?;

    let empty = gitflow::commit_all(&repo, "  ").await.unwrap_err();
    assert_eq!(
        (empty.status(), empty.message()),
        (400, "Write a commit message.")
    );

    gitflow::commit_all(&repo, "first commit").await?;
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%s"]).trim(),
        "first commit"
    );
    assert!(gitflow::git_status(&repo).await?.files.is_empty());

    let nothing = gitflow::commit_all(&repo, "nothing new").await.unwrap_err();
    assert_eq!(nothing.status(), 409);
    assert!(!nothing.message().is_empty());

    let long = "x".repeat(10_050);
    fs::write(repo.join("b.txt"), "two\n")?;
    gitflow::commit_all(&repo, &long).await?;
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%s"])
            .trim()
            .chars()
            .count(),
        10_000
    );
    Ok(())
}

#[tokio::test]
async fn commands_time_out_and_report_the_error_text() -> Result<(), Box<dyn StdError>> {
    let root = tempfile::tempdir()?;
    let dir = root.path();

    let stderr = gitflow::run(
        dir,
        &["sh", "-c", "printf out; printf err >&2; exit 3"],
        Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert_eq!((stderr.status(), stderr.message()), (409, "err"));

    let stdout = gitflow::run(
        dir,
        &["sh", "-c", "printf out; exit 3"],
        Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert_eq!(stdout.message(), "out");

    let silent = gitflow::run(dir, &["sh", "-c", "exit 3"], Duration::from_secs(5))
        .await
        .unwrap_err();
    assert_eq!(silent.message(), "The operation failed.");

    let missing = gitflow::run(dir, &["freehand-no-such-program"], Duration::from_secs(1))
        .await
        .unwrap_err();
    assert_eq!(
        (missing.status(), missing.message()),
        (
            409,
            "Could not start freehand-no-such-program. Is it installed?"
        )
    );

    let long = gitflow::run(
        dir,
        &["sh", "-c", "printf '%05000d' 0 >&2; exit 1"],
        Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert_eq!(long.message().chars().count(), 4_000);

    let output = gitflow::run(
        dir,
        &["sh", "-c", "yes x | head -c 1500000"],
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(output.chars().count(), 1_000_000);

    let sentinel = dir.join("late");
    let script = format!("sleep 1; touch '{}'", sentinel.display());
    let timeout_error = gitflow::run(dir, &["sh", "-c", &script], Duration::from_millis(100))
        .await
        .unwrap_err();
    assert_eq!(
        timeout_error.message(),
        "The operation timed out. Check the terminal before trying it again."
    );
    tokio::time::sleep(Duration::from_millis(1_300)).await;
    assert!(!sentinel.exists(), "the timed-out command still ran");
    Ok(())
}

#[tokio::test]
async fn a_new_worktree_gets_its_own_branch_and_base() -> Result<(), Box<dyn StdError>> {
    let (_root, repo) = repository()?;
    fs::write(repo.join("a.txt"), "main\n")?;
    commit(&repo, "initial");
    git(&repo, &["switch", "-q", "-c", "base"]);
    fs::write(repo.join("a.txt"), "base\n")?;
    commit(&repo, "base change");
    git(&repo, &["switch", "-q", "main"]);
    let (_home_root, home) = home()?;

    let work = gitflow::new_worktree(&home, &repo, "fh/task", "base").await?;
    assert!(work.starts_with(&home));
    assert_eq!(fs::read_to_string(work.join("a.txt"))?, "base\n");
    assert_eq!(git(&work, &["branch", "--show-current"]).trim(), "fh/task");
    assert_eq!(gitflow::main_worktree(&work).await, repo);
    assert_eq!(
        work.parent().unwrap().parent().unwrap(),
        home.join("worktrees")
    );
    let name = work.file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("fh-task-"), "{name}");
    assert_eq!(name.len(), "fh-task-".len() + 6);

    let summary = gitflow::summary(&work, false).await?;
    let summary = summary.repository.expect("a repository summary");
    assert!(summary.worktree);
    assert_eq!(summary.branch, "fh/task");
    assert_eq!(summary.main, repo.to_string_lossy());

    let existing = gitflow::new_worktree(&home, &repo, "fh/task", "")
        .await
        .unwrap_err();
    assert_eq!(existing.status(), 409);
    assert!(existing.message().contains("already exists"));
    let option = gitflow::new_worktree(&home, &repo, "-bad", "")
        .await
        .unwrap_err();
    assert_eq!(
        (option.status(), option.message()),
        (400, "Invalid branch name.")
    );
    let base_option = gitflow::new_worktree(&home, &repo, "fh/other", "-bad")
        .await
        .unwrap_err();
    assert_eq!(
        (base_option.status(), base_option.message()),
        (400, "Invalid base branch.")
    );
    let missing_base = gitflow::new_worktree(&home, &repo, "fh/other", "missing")
        .await
        .unwrap_err();
    assert_eq!(missing_base.status(), 409);
    Ok(())
}

#[tokio::test]
async fn merge_back_refuses_dirty_work_and_merges_committed_work() -> Result<(), Box<dyn StdError>>
{
    let (_root, repo) = repository()?;
    fs::write(repo.join("a.txt"), "main\n")?;
    commit(&repo, "initial");
    let (_home_root, home) = home()?;
    let work = gitflow::new_worktree(&home, &repo, "fh/merge", "").await?;

    let not_linked = gitflow::merge_back(&repo).await.unwrap_err();
    assert_eq!(
        (not_linked.status(), not_linked.message()),
        (400, "This conversation is not in a linked worktree.")
    );

    fs::write(work.join("a.txt"), "worktree\n")?;
    let dirty_worktree = gitflow::merge_back(&work).await.unwrap_err();
    assert_eq!(dirty_worktree.status(), 409);
    assert!(dirty_worktree.message().starts_with("Commit the worktree"));

    commit(&work, "worktree change");
    fs::write(repo.join("a.txt"), "dirty main\n")?;
    let dirty_main = gitflow::merge_back(&work).await.unwrap_err();
    assert_eq!(dirty_main.status(), 409);
    assert!(dirty_main.message().contains("The main folder"));
    assert!(dirty_main.message().contains("uncommitted changes"));
    git(&repo, &["restore", "a.txt"]);

    fs::write(repo.join("untracked.txt"), "untracked\n")?;
    let merged = gitflow::merge_back(&work).await?;
    assert_eq!(merged.into, "main");
    assert_eq!(merged.main, repo.to_string_lossy());
    assert_eq!(merged.branch, "fh/merge");
    assert_eq!(fs::read_to_string(repo.join("a.txt"))?, "worktree\n");
    assert!(
        git(&repo, &["status", "--porcelain=v1", "--untracked-files=no"])
            .trim()
            .is_empty()
    );
    assert!(!merged.output.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_conflicting_merge_is_aborted_and_leaves_the_main_folder_alone()
-> Result<(), Box<dyn StdError>> {
    let (_root, repo) = repository()?;
    fs::write(repo.join("a.txt"), "base\n")?;
    commit(&repo, "initial");
    let (_home_root, home) = home()?;
    let work = gitflow::new_worktree(&home, &repo, "fh/conflict", "").await?;

    fs::write(work.join("a.txt"), "worktree\n")?;
    commit(&work, "worktree change");
    fs::write(repo.join("a.txt"), "main\n")?;
    commit(&repo, "main change");

    let conflict = gitflow::merge_back(&work).await.unwrap_err();
    assert_eq!(conflict.status(), 409);
    assert!(conflict.message().contains("conflicts, so it was undone"));
    assert!(conflict.message().contains("nothing changed in"));
    assert_eq!(fs::read_to_string(repo.join("a.txt"))?, "main\n");
    assert!(
        git(&repo, &["status", "--porcelain=v1", "--untracked-files=no"])
            .trim()
            .is_empty()
    );
    assert!(!repo.join(".git").join("MERGE_HEAD").exists());
    Ok(())
}

#[tokio::test]
async fn upstream_counts_and_the_default_branch_are_local() -> Result<(), Box<dyn StdError>> {
    let (_root, repo) = repository()?;
    fs::write(repo.join("a.txt"), "one\n")?;
    commit(&repo, "one");
    let first = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
    fs::write(repo.join("a.txt"), "two\n")?;
    commit(&repo, "two");
    git(&repo, &["switch", "-q", "-c", "side", &first]);
    fs::write(repo.join("side.txt"), "side\n")?;
    commit(&repo, "side");
    git(&repo, &["switch", "-q", "main"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/repo.git",
        ],
    );
    git(&repo, &["update-ref", "refs/remotes/origin/main", "side"]);
    git(&repo, &["config", "branch.main.remote", "origin"]);
    git(&repo, &["config", "branch.main.merge", "refs/heads/main"]);

    let status = gitflow::git_status(&repo).await?;
    assert_eq!(status.upstream, "origin/main");
    assert_eq!((status.ahead, status.behind), (1, 1));

    assert_eq!(gitflow::default_branch(&repo, "origin").await, "main");
    git(
        &repo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/side",
        ],
    );
    assert_eq!(gitflow::default_branch(&repo, "origin").await, "side");

    let summary = gitflow::summary(&repo, false).await?;
    let summary = summary.repository.expect("a repository summary");
    assert_eq!(summary.upstream, "origin/main");
    assert_eq!(summary.remote, "origin");
    assert_eq!((summary.ahead, summary.behind), (1, 1));
    assert_eq!(summary.default, "side");
    assert_eq!(summary.web.as_deref(), Some("https://example.invalid/repo"));
    assert_eq!(summary.quick.label, "Sync");
    assert_eq!(summary.quick.action, None);
    Ok(())
}
