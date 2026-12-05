//! Snapshot storage checks: disposable folders and synthetic profiles only, never the real
//! repository or a model API. Git runs as a subprocess exactly as the module does.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use freehand::storage::snapshots::{Error, MAX_FILE_BYTES, Snapshots};
use serde_json::{Value, json};

struct Fixture {
    #[allow(dead_code)]
    root: tempfile::TempDir,
    home: PathBuf,
    work: PathBuf,
    session: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let work = root.path().join("work");
        let session = root.path().join("sessions").join("s1");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&session).unwrap();
        Self {
            root,
            home,
            work,
            session,
        }
    }

    fn snapshots(&self) -> Snapshots {
        Snapshots::new(&self.home, &self.session, &self.work)
    }
}

fn put(path: &Path, contents: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn git(cwd: &Path, args: &[&str]) -> String {
    // Background maintenance can remove a transient lock between byte comparisons.
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
        ])
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn repository(path: &Path, git_dir: Option<&Path>) {
    fs::create_dir_all(path).unwrap();
    match git_dir {
        Some(git_dir) => {
            git(
                path,
                &[
                    "init",
                    "-q",
                    &format!("--separate-git-dir={}", git_dir.display()),
                ],
            );
        }
        None => {
            git(path, &["init", "-q"]);
        }
    }
    put(&path.join("tracked.txt"), "original\n");
    git(path, &["add", "tracked.txt"]);
    git(path, &["commit", "-qm", "initial"]);
}

fn advance(path: &Path) {
    put(&path.join("tracked.txt"), "local commit\n");
    git(path, &["add", "tracked.txt"]);
    git(path, &["commit", "-qm", "local-only commit"]);
    put(&path.join("tracked.txt"), "uncommitted edit\n");
    put(&path.join("draft.txt"), "untracked draft\n");
}

fn finish(snaps: &Snapshots, commit: &str) {
    let to = snaps.diff(commit, None, 0, "").unwrap().to;
    snaps.finish(commit, &to).unwrap();
}

fn contents(path: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for item in fs::read_dir(dir).unwrap() {
            let item = item.unwrap();
            let kind = item.file_type().unwrap();
            if kind.is_dir() {
                walk(base, &item.path(), out);
            } else if kind.is_file() {
                out.insert(
                    item.path().strip_prefix(base).unwrap().to_path_buf(),
                    fs::read(item.path()).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(path, path, &mut out);
    out
}

fn objects_in(git_dir: &Path) -> usize {
    fn walk(dir: &Path, count: &mut usize) {
        for item in fs::read_dir(dir).unwrap().flatten() {
            let kind = item.file_type().unwrap();
            if kind.is_dir() {
                walk(&item.path(), count);
            } else if kind.is_file()
                && item
                    .path()
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|name| name.to_string_lossy().len() == 2)
            {
                *count += 1;
            }
        }
    }
    let mut count = 0;
    walk(&git_dir.join("objects"), &mut count);
    count
}

fn git_error(error: Error) -> String {
    match error {
        Error::Git(message) => message,
        other => panic!("expected a Git error, got {other}"),
    }
}

#[test]
fn undo_restores_modified_deleted_and_removes_added_files() {
    let fixture = Fixture::new();
    put(&fixture.work.join("a.txt"), "a1");
    put(&fixture.work.join("b.txt"), "b1");
    let snaps = fixture.snapshots();
    let commit = snaps.checkpoint("edit things").unwrap().unwrap();

    put(&fixture.work.join("a.txt"), "a2");
    fs::remove_file(fixture.work.join("b.txt")).unwrap();
    put(&fixture.work.join("new/deep/c.txt"), "c");
    let mut changes = snaps.changes_since(&commit).unwrap();
    changes.sort();
    assert_eq!(
        changes,
        vec![
            ("A".to_owned(), "new/deep/c.txt".to_owned()),
            ("D".to_owned(), "b.txt".to_owned()),
            ("M".to_owned(), "a.txt".to_owned()),
        ]
    );

    let (entry, done) = snaps.undo(false).unwrap().unwrap();
    assert_eq!(entry.label, "edit things");
    assert_eq!(done.len(), 3);
    assert_eq!(text(&fixture.work.join("a.txt")), "a1");
    assert_eq!(text(&fixture.work.join("b.txt")), "b1");
    assert!(!fixture.work.join("new").exists());
    assert!(snaps.entries().is_empty());
}

#[test]
fn a_diff_names_a_file_with_chinese_in_its_name_as_it_is() {
    let fixture = Fixture::new();
    let snaps = fixture.snapshots();
    let commit = snaps.checkpoint("write docs").unwrap().unwrap();
    put(&fixture.work.join("docs").join("说明.md"), "这个文件\n");

    let diff = snaps.diff(&commit, None, 400_000, "").unwrap();
    assert_eq!(
        diff.files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        ["docs/说明.md"]
    );
    assert!(diff.patch.contains("b/docs/说明.md"));
    assert!(!diff.patch.contains("\\350"));

    let narrowed = snaps.diff(&commit, None, 0, "docs").unwrap();
    assert_eq!(narrowed.files.len(), 1);
    assert!(narrowed.patch.is_empty() && !narrowed.cut);

    let cut = snaps.diff(&commit, None, 5, "").unwrap();
    assert!(cut.cut);
    assert_eq!(cut.patch.chars().count(), 5);
}

#[test]
fn snapshots_never_touch_the_projects_own_repository() {
    let fixture = Fixture::new();
    git(&fixture.work, &["init", "-q"]);
    put(&fixture.work.join(".gitignore"), "build/\n");
    put(&fixture.work.join("a.txt"), "a1");
    git(&fixture.work, &["add", "-A"]);
    git(
        &fixture.work,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init",
        ],
    );
    put(&fixture.work.join("staged.txt"), "s");
    git(&fixture.work, &["add", "staged.txt"]);
    let head = git(&fixture.work, &["rev-parse", "HEAD"]);
    let status = git(&fixture.work, &["status", "--porcelain"]);

    let snaps = fixture.snapshots();
    snaps.checkpoint("turn 1").unwrap();
    put(&fixture.work.join("build/out.bin"), "ignored output");
    put(&fixture.work.join("a.txt"), "a2");
    snaps.undo(false).unwrap();

    assert_eq!(text(&fixture.work.join("a.txt")), "a1");
    // Ignored files are not snapshotted and not undone.
    assert_eq!(text(&fixture.work.join("build/out.bin")), "ignored output");
    assert_eq!(git(&fixture.work, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&fixture.work, &["status", "--porcelain"]), status);
}

#[test]
fn two_undos_go_back_two_turns() {
    let fixture = Fixture::new();
    let snaps = fixture.snapshots();
    put(&fixture.work.join("f.txt"), "v1");
    snaps.checkpoint("one").unwrap();
    put(&fixture.work.join("f.txt"), "v2");
    snaps.checkpoint("two").unwrap();
    put(&fixture.work.join("f.txt"), "v3");
    snaps.undo(false).unwrap();
    assert_eq!(text(&fixture.work.join("f.txt")), "v2");
    snaps.undo(false).unwrap();
    assert_eq!(text(&fixture.work.join("f.txt")), "v1");
    assert!(snaps.undo(false).unwrap().is_none());
}

#[test]
fn undo_is_off_in_the_home_directory() {
    let fixture = Fixture::new();
    let home = std::env::home_dir().expect("a home directory");
    let snaps = Snapshots::new(&fixture.home, &fixture.session, &home);
    assert!(
        snaps
            .disabled()
            .unwrap()
            .contains("undo is off when working directly in")
    );
    assert!(snaps.checkpoint("x").unwrap().is_none());
}

#[test]
fn large_files_and_what_can_be_made_again_are_left_out_and_stay_out() {
    let fixture = Fixture::new();
    put(&fixture.work.join("node_modules/x/index.js"), "module");
    put(
        &fixture.work.join("data [1].bin"),
        vec![b'x'; (MAX_FILE_BYTES + 1) as usize],
    );
    put(&fixture.work.join("code.py"), "print(1)");
    let snaps = fixture.snapshots();
    let commit = snaps.checkpoint("first").unwrap().unwrap();
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(&snaps.git_dir)
        .args(["ls-tree", "-r", "--name-only", &commit])
        .output()
        .unwrap();
    assert!(output.status.success());
    let tracked: Vec<&str> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .split_whitespace()
        .collect();
    assert_eq!(tracked, ["code.py"]);
    assert_eq!(snaps.left_out(), 1);

    // Shrunk: still not a "new" file to undo.
    put(&fixture.work.join("data [1].bin"), "small now");
    put(&fixture.work.join("code.py"), "print(2)");
    assert_eq!(
        snaps.changes_since(&commit).unwrap(),
        vec![("M".to_owned(), "code.py".to_owned())]
    );
    snaps.undo(false).unwrap();
    assert_eq!(text(&fixture.work.join("data [1].bin")), "small now");
    assert_eq!(text(&fixture.work.join("code.py")), "print(1)");
}

#[test]
fn sessions_in_one_folder_share_one_store_and_a_repository_lends_its_objects() {
    let fixture = Fixture::new();
    git(&fixture.work, &["init", "-q"]);
    for k in 0..20 {
        put(
            &fixture.work.join(format!("f{k}.py")),
            format!("print({k})\n").repeat(50),
        );
    }
    git(&fixture.work, &["add", "-A"]);
    git(
        &fixture.work,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init",
        ],
    );
    let project_objects = objects_in(&fixture.work.join(".git"));
    put(&fixture.work.join("f0.py"), "changed\n");
    let status = git(&fixture.work, &["status", "--porcelain"]);

    let second = fixture.root.path().join("sessions/s2");
    fs::create_dir_all(&second).unwrap();
    let a = fixture.snapshots();
    let b = Snapshots::new(&fixture.home, &second, &fixture.work);
    assert_eq!(a.git_dir, b.git_dir);
    assert!(!fixture.session.join("snapshots.git").exists());

    assert!(a.checkpoint("first").unwrap().is_some());
    let alternates = fs::read_to_string(a.git_dir.join("objects/info/alternates")).unwrap();
    assert_eq!(
        alternates.trim(),
        fs::canonicalize(fixture.work.join(".git/objects"))
            .unwrap()
            .to_string_lossy()
    );
    let stored = objects_in(&a.git_dir);
    assert!(stored <= 4, "the changed file, a tree, a commit: {stored}");
    assert!(b.checkpoint("second session").unwrap().is_some());
    assert!(objects_in(&a.git_dir) <= stored + 1);
    assert_eq!(objects_in(&fixture.work.join(".git")), project_objects);

    put(&fixture.work.join("f1.py"), "broken\n");
    b.undo(false).unwrap();
    assert_eq!(git(&fixture.work, &["status", "--porcelain"]), status);
    assert_eq!(text(&fixture.work.join("f1.py")), "print(1)\n".repeat(50));
    assert_eq!(text(&fixture.work.join("f0.py")), "changed\n");
    assert_eq!(
        a.entries()
            .iter()
            .map(|entry| entry.label.as_str())
            .collect::<Vec<_>>(),
        ["first"]
    );
}

#[test]
fn a_session_from_before_the_shared_store_keeps_its_own() {
    let fixture = Fixture::new();
    let own = fixture.session.join("snapshots.git");
    fs::create_dir_all(&own).unwrap();
    git(
        fixture.root.path(),
        &[&format!("--git-dir={}", own.display()), "init", "-q"],
    );
    put(&fixture.work.join("a.txt"), "a1");
    let snaps = fixture.snapshots();
    assert_eq!(snaps.git_dir, own);
    snaps.checkpoint("old style").unwrap();
    put(&fixture.work.join("a.txt"), "a2");
    snaps.undo(false).unwrap();
    assert_eq!(text(&fixture.work.join("a.txt")), "a1");
}

#[test]
fn unknown_checkpoint_fields_survive_a_rewrite() {
    let fixture = Fixture::new();
    put(
        &fixture.session.join("snapshots.json"),
        r#"[{"commit":"old","label":"old","time":1.5,"owner":"s1","custom":{"a":1}}]"#,
    );
    put(&fixture.work.join("a.txt"), "a1");
    let snaps = fixture.snapshots();
    snaps.checkpoint("new").unwrap();
    let value: Value =
        serde_json::from_slice(&fs::read(fixture.session.join("snapshots.json")).unwrap()).unwrap();
    let entries = value.as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["custom"]["a"], 1);
    assert_eq!(entries[1]["label"], "new");
}

#[test]
fn preview_lists_owned_files_without_changing_anything_and_restore_to_rewinds() {
    let fixture = Fixture::new();
    let snaps = fixture.snapshots();
    let first = snaps.checkpoint("First").unwrap().unwrap();
    put(&fixture.work.join("first.txt"), "first\n");
    finish(&snaps, &first);
    let second = snaps.checkpoint("Second").unwrap().unwrap();
    put(&fixture.work.join("second.txt"), "second\n");
    finish(&snaps, &second);

    let paths = |commit: &str| -> HashSet<String> {
        snaps
            .preview_restore_to(commit)
            .unwrap()
            .into_iter()
            .map(|file| file.path)
            .collect()
    };
    assert_eq!(
        paths(&first),
        HashSet::from(["first.txt".to_owned(), "second.txt".to_owned()])
    );
    assert_eq!(paths(&second), HashSet::from(["second.txt".to_owned()]));
    assert_eq!(snaps.entries().len(), 2);

    let done = snaps.restore_to(&first, true).unwrap();
    assert_eq!(done.len(), 2);
    assert!(!fixture.work.join("first.txt").exists());
    assert!(!fixture.work.join("second.txt").exists());
    assert!(snaps.entries().is_empty());
}

#[test]
fn restore_to_the_latest_checkpoint_keeps_the_earlier_one() {
    let fixture = Fixture::new();
    let snaps = fixture.snapshots();
    let first = snaps.checkpoint("First").unwrap().unwrap();
    put(&fixture.work.join("first.txt"), "first\n");
    finish(&snaps, &first);
    let second = snaps.checkpoint("Second").unwrap().unwrap();
    put(&fixture.work.join("second.txt"), "second\n");
    finish(&snaps, &second);

    let done = snaps.restore_to(&second, true).unwrap();
    assert_eq!(done, vec![("A".to_owned(), "second.txt".to_owned())]);
    assert!(fixture.work.join("first.txt").exists());
    assert!(!fixture.work.join("second.txt").exists());
    assert_eq!(
        snaps
            .entries()
            .iter()
            .map(|entry| entry.commit.as_str())
            .collect::<Vec<_>>(),
        [first.as_str()]
    );
}

#[test]
fn restore_paths_puts_back_only_the_named_files_and_keeps_the_checkpoint() {
    let fixture = Fixture::new();
    put(&fixture.work.join("a.txt"), "a1");
    put(&fixture.work.join("b.txt"), "b1");
    let snaps = fixture.snapshots();
    let commit = snaps.checkpoint("edit both").unwrap().unwrap();
    put(&fixture.work.join("a.txt"), "a2");
    put(&fixture.work.join("b.txt"), "b2");

    let done = snaps.restore_paths(&commit, &["a.txt".to_owned()]).unwrap();
    assert_eq!(done, vec![("M".to_owned(), "a.txt".to_owned())]);
    assert_eq!(text(&fixture.work.join("a.txt")), "a1");
    assert_eq!(text(&fixture.work.join("b.txt")), "b2");
    assert_eq!(snaps.entries().len(), 1);
}

#[test]
fn a_checkpoint_without_an_end_cannot_be_undone_with_the_turn_guard() {
    let fixture = Fixture::new();
    put(&fixture.work.join("a.txt"), "a1");
    let snaps = fixture.snapshots();
    snaps.checkpoint("open turn").unwrap();
    put(&fixture.work.join("a.txt"), "a2");

    let message = git_error(snaps.undo(true).unwrap_err());
    assert!(message.contains("no recorded turn end"), "{message}");
    assert_eq!(text(&fixture.work.join("a.txt")), "a2");
    assert_eq!(snaps.entries().len(), 1);

    snaps.undo(false).unwrap();
    assert_eq!(text(&fixture.work.join("a.txt")), "a1");
    assert!(snaps.entries().is_empty());
}

#[test]
fn a_file_changed_after_the_turn_is_refused_before_anything_is_restored() {
    let fixture = Fixture::new();
    put(&fixture.work.join("a.txt"), "a1");
    let snaps = fixture.snapshots();
    let commit = snaps.checkpoint("turn").unwrap().unwrap();
    put(&fixture.work.join("a.txt"), "turn edit");
    finish(&snaps, &commit);
    put(&fixture.work.join("a.txt"), "my later edit");
    let entries = snaps.entries();

    let message = git_error(snaps.undo(true).unwrap_err());
    assert!(
        message.contains("changed after this session's turn"),
        "{message}"
    );
    assert!(message.contains("Nothing was restored"), "{message}");
    assert_eq!(text(&fixture.work.join("a.txt")), "my later edit");
    assert_eq!(snaps.entries(), entries);
}

#[test]
fn an_overlapping_session_makes_authorship_ambiguous() {
    let fixture = Fixture::new();
    put(&fixture.work.join("a.txt"), "before\n");
    let second = fixture.root.path().join("sessions/s2");
    fs::create_dir_all(&second).unwrap();
    let a = fixture.snapshots();
    let b = Snapshots::new(&fixture.home, &second, &fixture.work);

    a.checkpoint("a").unwrap();
    let b_commit = b.checkpoint("b").unwrap().unwrap();
    finish(&b, &b_commit);
    let a_commit = a.entries()[0].commit.clone();
    finish(&a, &a_commit);
    put(
        &second.join("config.json"),
        serde_json::to_vec(&json!({"workdir": fixture.work.to_str().unwrap()})).unwrap(),
    );

    let before = contents(&fixture.work);
    let entries = a.entries();
    let message = git_error(a.undo(true).unwrap_err());
    assert!(message.contains("Another session overlapped"), "{message}");
    assert_eq!(contents(&fixture.work), before);
    assert_eq!(a.entries(), entries);
}

fn assert_nested_repository_blocks(operation: &str) {
    let fixture = Fixture::new();
    put(&fixture.work.join("a.txt"), "before\n");
    let inner = fixture.work.join("inner");
    repository(&inner, None);
    let snaps = fixture.snapshots();
    let commit = snaps.checkpoint("change both").unwrap().unwrap();
    put(&fixture.work.join("a.txt"), "changed\n");
    advance(&inner);
    finish(&snaps, &commit);
    let before = contents(&fixture.work);
    let entries = snaps.entries();

    let error = match operation {
        "restore" => snaps.restore(&commit).unwrap_err(),
        "restore_paths" => snaps
            .restore_paths(&commit, &["a.txt".to_owned(), "inner".to_owned()])
            .unwrap_err(),
        "restore_to" => snaps.restore_to(&commit, false).unwrap_err(),
        "preview_restore_to" => snaps.preview_restore_to(&commit).unwrap_err(),
        other => panic!("unknown operation {other}"),
    };
    let message = git_error(error);
    assert!(
        message.contains("nested Git repository at inner"),
        "{message}"
    );
    assert!(message.contains("No files were changed; checkpoints were kept"));
    assert_eq!(contents(&fixture.work), before);
    assert_eq!(snaps.entries(), entries);
}

#[test]
fn every_restore_entry_point_protects_the_repository() {
    for operation in [
        "restore",
        "restore_paths",
        "restore_to",
        "preview_restore_to",
    ] {
        assert_nested_repository_blocks(operation);
    }
}

#[test]
fn ordinary_file_restore_does_not_block_an_unaffected_repository() {
    let fixture = Fixture::new();
    put(&fixture.work.join("a.txt"), "before\n");
    let inner = fixture.work.join("inner");
    repository(&inner, None);
    let snaps = fixture.snapshots();
    let commit = snaps.checkpoint("change ordinary files").unwrap().unwrap();
    put(&fixture.work.join("a.txt"), "changed\n");
    finish(&snaps, &commit);
    let inner_before = contents(&inner);

    assert_eq!(
        snaps.undo(true).unwrap().unwrap().1,
        vec![("M".to_owned(), "a.txt".to_owned())]
    );
    assert_eq!(text(&fixture.work.join("a.txt")), "before\n");
    assert_eq!(contents(&inner), inner_before);
}

fn assert_git_file_blocks(kind: &str) {
    let fixture = Fixture::new();
    let inner = fixture.work.join("inner");
    let storage = fixture.root.path().join("git-storage");
    match kind {
        "gitfile" => repository(&inner, Some(&storage)),
        "worktree" => {
            repository(&storage, None);
            git(
                &storage,
                &[
                    "worktree",
                    "add",
                    "-qb",
                    "inner-work",
                    inner.to_str().unwrap(),
                ],
            );
        }
        "submodule" => {
            repository(&storage, None);
            git(&fixture.work, &["init", "-q"]);
            git(
                &fixture.work,
                &[
                    "-c",
                    "protocol.file.allow=always",
                    "submodule",
                    "add",
                    "-q",
                    storage.to_str().unwrap(),
                    "inner",
                ],
            );
        }
        other => panic!("unknown repository kind {other}"),
    }
    assert!(inner.join(".git").is_file());
    let snaps = fixture.snapshots();
    let commit = snaps.checkpoint("edit inner").unwrap().unwrap();
    advance(&inner);
    finish(&snaps, &commit);
    let inner_before = contents(&inner);
    let storage_before = contents(&storage);
    let entries = snaps.entries();

    let message = git_error(snaps.undo(true).unwrap_err());
    assert!(
        message.contains("nested Git repository at inner"),
        "{message}"
    );
    assert_eq!(contents(&inner), inner_before);
    assert_eq!(contents(&storage), storage_before);
    assert_eq!(snaps.entries(), entries);
}

#[test]
fn git_files_and_linked_worktrees_are_also_protected() {
    for kind in ["gitfile", "worktree", "submodule"] {
        assert_git_file_blocks(kind);
    }
}

#[test]
fn restoring_a_file_does_not_delete_a_directory_containing_a_repository() {
    let fixture = Fixture::new();
    put(&fixture.work.join("container"), "was a file\n");
    let snaps = fixture.snapshots();
    let commit = snaps
        .checkpoint("replace a file with a directory")
        .unwrap()
        .unwrap();
    fs::remove_file(fixture.work.join("container")).unwrap();
    repository(&fixture.work.join("container/deep/inner"), None);
    let before = contents(&fixture.work);

    let message = git_error(
        snaps
            .restore_paths(&commit, &["container".to_owned()])
            .unwrap_err(),
    );
    assert!(
        message.contains("nested Git repository at container/deep/inner"),
        "{message}"
    );
    assert_eq!(contents(&fixture.work), before);
}

#[test]
fn restoring_old_child_paths_does_not_write_into_a_new_repository() {
    let fixture = Fixture::new();
    let inner = fixture.work.join("inner");
    put(&inner.join("old.txt"), "old content\n");
    let snaps = fixture.snapshots();
    let commit = snaps
        .checkpoint("replace a directory with a repository")
        .unwrap()
        .unwrap();
    fs::remove_file(inner.join("old.txt")).unwrap();
    repository(&inner, None);
    let before = contents(&fixture.work);

    let message = git_error(
        snaps
            .restore_paths(&commit, &["inner/old.txt".to_owned()])
            .unwrap_err(),
    );
    assert!(
        message.contains("nested Git repository at inner"),
        "{message}"
    );
    assert_eq!(contents(&fixture.work), before);
}

#[test]
fn repository_marker_uses_the_filesystems_case_rules() {
    let fixture = Fixture::new();
    let inner = fixture.work.join("inner");
    repository(&inner, None);
    fs::rename(inner.join(".git"), inner.join(".GIT")).unwrap();
    if !inner.join(".git").exists() {
        return; // case-sensitive filesystem: .GIT is not a Git repository marker
    }
    let snaps = fixture.snapshots();
    let commit = snaps
        .checkpoint("edit inner with a case-insensitive marker")
        .unwrap()
        .unwrap();
    advance(&inner);
    finish(&snaps, &commit);
    let before = contents(&inner);
    let entries = snaps.entries();

    let message = git_error(snaps.undo(true).unwrap_err());
    assert!(
        message.contains("nested Git repository at inner"),
        "{message}"
    );
    assert_eq!(contents(&inner), before);
    assert_eq!(snaps.entries(), entries);
}

#[test]
fn removing_a_symlink_to_a_repository_leaves_the_repository_alone() {
    let fixture = Fixture::new();
    let outside = fixture.root.path().join("outside");
    repository(&outside, None);
    let snaps = fixture.snapshots();
    snaps.checkpoint("add symlinks").unwrap();
    let link = fixture.work.join("link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    fs::create_dir_all(fixture.work.join("container")).unwrap();
    std::os::unix::fs::symlink(&outside, fixture.work.join("container/link")).unwrap();
    let commit = snaps.entries()[0].commit.clone();
    finish(&snaps, &commit);
    let before = contents(&outside);

    snaps.undo(true).unwrap();
    assert!(!link.exists() && fs::symlink_metadata(&link).is_err());
    assert!(!fixture.work.join("container").exists());
    assert_eq!(contents(&outside), before);
}

#[test]
fn file_modes_are_snapshotted_and_restored() {
    let fixture = Fixture::new();
    let script = fixture.work.join("script.sh");
    put(&script, "#!/bin/sh\n");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let snaps = fixture.snapshots();
    let commit = snaps.checkpoint("add script").unwrap().unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        snaps.changes_since(&commit).unwrap(),
        vec![("M".to_owned(), "script.sh".to_owned())]
    );

    snaps.undo(false).unwrap();
    assert_eq!(
        fs::metadata(&script).unwrap().permissions().mode() & 0o777,
        0o755
    );
}
