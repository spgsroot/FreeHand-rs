//! The native CLI package and install contract: a versioned archive, its SHA-256 manifest, checksum verification
//! before extraction, and a same-directory rename that leaves a working binary on every failed install.
#![cfg(unix)]

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::json;
use sha2::{Digest, Sha256};

#[path = "support/static_server.rs"]
mod static_server;

use static_server::{Route, StaticServer};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const TARGET: &str = "fixture-target";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn sh(script: &str, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new("sh");
    command
        .arg(repo().join(script))
        .args(args)
        .current_dir(repo());
    for name in [
        "FREEHAND_VERSION",
        "FREEHAND_TARGET",
        "FREEHAND_BIN_DIR",
        "FREEHAND_ARCHIVE",
        "FREEHAND_CHECKSUMS",
        "FREEHAND_BASE_URL",
        "FREEHAND_HOME",
    ] {
        command.env_remove(name);
    }
    for (name, value) in envs {
        command.env(name, value);
    }
    command.output().expect("run the release script")
}

fn fake_binary(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join(format!("fake-{}.sh", body.len()));
    fs::write(&path, format!("#!/bin/sh\nprintf '%s\\n' '{body}'\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn package(binary: &Path, out: &Path) {
    let output = sh(
        "scripts/package-cli.sh",
        &[
            "--target",
            TARGET,
            "--binary",
            binary.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
        &[],
    );
    assert!(
        output.status.success(),
        "package failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn archive(out: &Path) -> PathBuf {
    out.join(format!("freehand-{VERSION}-{TARGET}.tar.gz"))
}

fn manifest(out: &Path) -> PathBuf {
    out.join("SHA256SUMS-cli.txt")
}

fn sha256(path: &Path) -> String {
    format!("{:x}", Sha256::digest(fs::read(path).unwrap()))
}

fn set_manifest_hash(path: &Path, hash: &str) {
    let name = fs::read_to_string(path)
        .unwrap()
        .split_whitespace()
        .next_back()
        .unwrap()
        .to_owned();
    fs::write(path, format!("{hash}  {name}\n")).unwrap();
}

fn install(bin: &Path, profile: &Path, out: &Path, use_env: bool) -> Output {
    let bin = bin.to_str().unwrap();
    let archive = archive(out);
    let manifest = manifest(out);
    let mut envs = vec![
        ("FREEHAND_ARCHIVE", archive.to_str().unwrap()),
        ("FREEHAND_CHECKSUMS", manifest.to_str().unwrap()),
        ("FREEHAND_TARGET", TARGET),
        ("FREEHAND_HOME", profile.to_str().unwrap()),
    ];
    if use_env {
        envs.push(("FREEHAND_BIN_DIR", bin));
        sh("install.sh", &[], &envs)
    } else {
        sh("install.sh", &["--bin-dir", bin], &envs)
    }
}

fn tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, found: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, found);
            } else {
                found.push((
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(&path).unwrap(),
                ));
            }
        }
    }
    let mut found = Vec::new();
    walk(root, root, &mut found);
    found.sort();
    found
}

fn host_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        (os, arch) => panic!("unsupported test platform: {os}/{arch}"),
    }
}

fn write_fixture_binary(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nprintf '%s\\n' '{body}'\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn write_manifest(dir: &Path, archive: &Path) -> PathBuf {
    let name = archive.file_name().unwrap().to_string_lossy();
    let manifest = dir.join("SHA256SUMS-cli.txt");
    fs::write(&manifest, format!("{}  {name}\n", sha256(archive))).unwrap();
    manifest
}

fn tar_files(
    dir: &Path,
    version: &str,
    target: &str,
    stage: &Path,
    members: &[&str],
) -> (PathBuf, PathBuf) {
    let archive = dir.join(format!("freehand-{version}-{target}.tar.gz"));
    let status = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(stage)
        .args(members)
        .status()
        .unwrap();
    assert!(status.success(), "tar failed");
    let manifest = write_manifest(dir, &archive);
    (archive, manifest)
}

fn make_archive(
    dir: &Path,
    version: &str,
    target: &str,
    populate: impl FnOnce(&Path),
) -> (PathBuf, PathBuf) {
    fs::create_dir_all(dir).unwrap();
    let stage = dir.join("stage");
    fs::create_dir_all(&stage).unwrap();
    populate(&stage);
    let root = format!("freehand-{version}-{target}");
    tar_files(dir, version, target, &stage, &[&root])
}

fn fixture_archive(dir: &Path, version: &str, target: &str, body: &str) -> (PathBuf, PathBuf) {
    make_archive(dir, version, target, |stage| {
        let root = stage.join(format!("freehand-{version}-{target}"));
        fs::create_dir_all(&root).unwrap();
        write_fixture_binary(&root.join("freehand"), body);
        fs::copy(repo().join("LICENSE"), root.join("LICENSE")).unwrap();
    })
}

fn install_local(
    bin: &Path,
    profile: &Path,
    archive: &Path,
    checksums: &Path,
    target: &str,
) -> Output {
    sh(
        "install.sh",
        &[
            "--archive",
            archive.to_str().unwrap(),
            "--checksums",
            checksums.to_str().unwrap(),
            "--target",
            target,
            "--bin-dir",
            bin.to_str().unwrap(),
        ],
        &[("FREEHAND_HOME", profile.to_str().unwrap())],
    )
}

fn install_fixture(bin: &Path, profile: &Path, work: &Path) {
    let (archive, checksums) = fixture_archive(&work.join("good"), VERSION, TARGET, "fixture-good");
    let output = install_local(bin, profile, &archive, &checksums, TARGET);
    assert!(
        output.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn copied_cli(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let target = dir.join("freehand");
    fs::copy(env!("CARGO_BIN_EXE_freehand"), &target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    target
}

fn run_update(cli: &Path, home: &Path, envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(cli);
    command.arg("update").env("FREEHAND_HOME", home);
    for name in [
        "FREEHAND_VERSION",
        "FREEHAND_TARGET",
        "FREEHAND_BIN_DIR",
        "FREEHAND_ARCHIVE",
        "FREEHAND_CHECKSUMS",
        "FREEHAND_BASE_URL",
        "FREEHAND_UPDATE_API",
    ] {
        command.env_remove(name);
    }
    for (name, value) in envs {
        command.env(name, value);
    }
    command.output().expect("run freehand update")
}

#[test]
fn package_writes_a_versioned_archive_and_checksum_manifest() {
    let work = tempfile::tempdir().unwrap();
    let source = fake_binary(work.path(), "fixture-one");
    let out = work.path().join("dist");
    package(&source, &out);

    let archive = archive(&out);
    assert!(archive.is_file());
    let manifest = fs::read_to_string(manifest(&out)).unwrap();
    assert_eq!(
        manifest,
        format!("{}  freehand-{VERSION}-{TARGET}.tar.gz\n", sha256(&archive))
    );

    let listing = Command::new("tar")
        .args(["-tzf", archive.to_str().unwrap()])
        .output()
        .unwrap();
    let listing = String::from_utf8(listing.stdout).unwrap();
    assert!(listing.contains(&format!("freehand-{VERSION}-{TARGET}/freehand")));
    assert!(listing.contains(&format!("freehand-{VERSION}-{TARGET}/LICENSE")));
}

#[test]
fn installer_verifies_the_archive_and_atomically_replaces_the_binary() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(profile.join("sessions/legacy")).unwrap();
    fs::write(profile.join("config.json"), b"{\"model\":\"fixture\"}\n").unwrap();
    fs::write(profile.join("sessions/legacy/transcript.json"), b"{}\n").unwrap();
    let before = tree(&profile);

    let first = work.path().join("first");
    package(&fake_binary(work.path(), "fixture-one"), &first);
    let output = install(&bin, &profile, &first, false);
    assert!(
        output.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(bin.join("freehand")).unwrap(),
        "#!/bin/sh\nprintf '%s\\n' 'fixture-one'\n"
    );

    let second = work.path().join("second");
    package(&fake_binary(work.path(), "fixture-two"), &second);
    let output = install(&bin, &profile, &second, true);
    assert!(
        output.status.success(),
        "update failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(bin.join("freehand")).unwrap(),
        "#!/bin/sh\nprintf '%s\\n' 'fixture-two'\n"
    );
    let leftovers: Vec<_> = fs::read_dir(&bin)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".freehand.")
        })
        .collect();
    assert!(leftovers.is_empty());
    assert_eq!(
        tree(&profile),
        before,
        "the installer touched FREEHAND_HOME"
    );
}

#[test]
fn bad_checksum_fails_before_the_binary_is_replaced() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    let out = work.path().join("dist");
    package(&fake_binary(work.path(), "fixture-good"), &out);
    assert!(install(&bin, &profile, &out, false).status.success());

    set_manifest_hash(&manifest(&out), &"0".repeat(64));
    let output = install(&bin, &profile, &out, false);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("checksum mismatch"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(bin.join("freehand")).unwrap(),
        "#!/bin/sh\nprintf '%s\\n' 'fixture-good'\n"
    );
    assert!(
        !fs::read_dir(&bin)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with(".freehand."))
    );
}

#[test]
fn corrupt_archive_with_a_valid_checksum_fails_before_the_binary_is_replaced() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    let out = work.path().join("dist");
    package(&fake_binary(work.path(), "fixture-good"), &out);
    assert!(install(&bin, &profile, &out, false).status.success());

    fs::write(archive(&out), b"not a gzip archive").unwrap();
    set_manifest_hash(&manifest(&out), &sha256(&archive(&out)));
    let output = install(&bin, &profile, &out, false);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not a readable tar archive"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(bin.join("freehand")).unwrap(),
        "#!/bin/sh\nprintf '%s\\n' 'fixture-good'\n"
    );
}

#[test]
fn installer_selects_the_matching_archive_from_a_base_url() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    let out = work.path().join("dist");
    package(&fake_binary(work.path(), "fixture-url"), &out);

    let output = sh(
        "install.sh",
        &[
            "--base-url",
            &format!("file://{}", out.display()),
            "--target",
            TARGET,
            "--bin-dir",
            bin.to_str().unwrap(),
        ],
        &[("FREEHAND_HOME", profile.to_str().unwrap())],
    );
    assert!(
        output.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(bin.join("freehand")).unwrap(),
        "#!/bin/sh\nprintf '%s\\n' 'fixture-url'\n"
    );
}

#[test]
fn missing_release_manifest_points_to_source_installation_without_replacing_the_binary() {
    let work = tempfile::tempdir().unwrap();
    let installed = work.path().join("freehand");
    fs::write(&installed, "existing installation").unwrap();
    let output = sh(
        "install.sh",
        &[
            "--base-url",
            &format!("file://{}/missing-release", work.path().display()),
            "--target",
            TARGET,
            "--bin-dir",
            work.path().to_str().unwrap(),
        ],
        &[],
    );
    assert!(!output.status.success());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("https://github.com/spgsroot/FreeHand-rs#install"),
        "{message}"
    );
    let contents = fs::read_to_string(installed).unwrap();
    assert_eq!(contents, "existing installation");
}

#[test]
fn local_archive_without_a_checksum_file_is_refused() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    let out = work.path().join("dist");
    package(&fake_binary(work.path(), "fixture-good"), &out);

    let output = sh(
        "install.sh",
        &[
            "--archive",
            archive(&out).to_str().unwrap(),
            "--target",
            TARGET,
            "--bin-dir",
            bin.to_str().unwrap(),
        ],
        &[("FREEHAND_HOME", profile.to_str().unwrap())],
    );
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("needs FREEHAND_CHECKSUMS"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!bin.join("freehand").exists());
}

#[test]
fn installer_rejects_an_archive_with_an_unexpected_member() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    install_fixture(&bin, &profile, work.path());

    let (archive, checksums) = make_archive(
        work.path().join("bad").as_path(),
        VERSION,
        TARGET,
        |stage| {
            let root = stage.join(format!("freehand-{VERSION}-{TARGET}"));
            fs::create_dir_all(&root).unwrap();
            write_fixture_binary(&root.join("freehand"), "fixture-evil");
            fs::write(root.join("evil"), b"unexpected").unwrap();
            fs::copy(repo().join("LICENSE"), root.join("LICENSE")).unwrap();
        },
    );
    let output = install_local(&bin, &profile, &archive, &checksums, TARGET);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unexpected archive member"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(bin.join("freehand")).unwrap(),
        "#!/bin/sh\nprintf '%s\\n' 'fixture-good'\n"
    );
}

#[test]
fn installer_rejects_duplicate_freehand_members() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    install_fixture(&bin, &profile, work.path());

    let dir = work.path().join("bad");
    fs::create_dir_all(&dir).unwrap();
    let stage = dir.join("stage");
    let root = stage.join(format!("freehand-{VERSION}-{TARGET}"));
    fs::create_dir_all(&root).unwrap();
    write_fixture_binary(&root.join("freehand"), "fixture-evil");
    let member = format!("freehand-{VERSION}-{TARGET}/freehand");
    let (archive, checksums) = tar_files(&dir, VERSION, TARGET, &stage, &[&member, &member]);
    let output = install_local(&bin, &profile, &archive, &checksums, TARGET);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("duplicate members"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(bin.join("freehand")).unwrap(),
        "#!/bin/sh\nprintf '%s\\n' 'fixture-good'\n"
    );
}

#[test]
fn installer_rejects_a_symlink_freehand_member() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    install_fixture(&bin, &profile, work.path());

    let (archive, checksums) = make_archive(
        work.path().join("bad").as_path(),
        VERSION,
        TARGET,
        |stage| {
            let root = stage.join(format!("freehand-{VERSION}-{TARGET}"));
            fs::create_dir_all(&root).unwrap();
            std::os::unix::fs::symlink("/bin/sh", root.join("freehand")).unwrap();
            fs::copy(repo().join("LICENSE"), root.join("LICENSE")).unwrap();
        },
    );
    let output = install_local(&bin, &profile, &archive, &checksums, TARGET);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not a regular file"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(bin.join("freehand")).unwrap(),
        "#!/bin/sh\nprintf '%s\\n' 'fixture-good'\n"
    );
}

#[test]
fn installer_refuses_a_directory_destination() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    fs::create_dir_all(bin.join("freehand")).unwrap();
    let (archive, checksums) =
        fixture_archive(&work.path().join("good"), VERSION, TARGET, "fixture-good");
    let output = install_local(&bin, &profile, &archive, &checksums, TARGET);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("is a directory"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(bin.join("freehand").is_dir());
    assert!(
        !fs::read_dir(&bin)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with(".freehand."))
    );
}

#[test]
fn installer_replaces_a_destination_symlink_without_following_it() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    fs::create_dir_all(&bin).unwrap();
    let victim = work.path().join("victim");
    fs::write(&victim, b"do not overwrite\n").unwrap();
    std::os::unix::fs::symlink(&victim, bin.join("freehand")).unwrap();

    let (archive, checksums) =
        fixture_archive(&work.path().join("good"), VERSION, TARGET, "fixture-good");
    let output = install_local(&bin, &profile, &archive, &checksums, TARGET);
    assert!(
        output.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(&victim).unwrap(), b"do not overwrite\n");
    assert!(
        fs::symlink_metadata(bin.join("freehand"))
            .unwrap()
            .file_type()
            .is_file()
    );
    assert_eq!(
        fs::read_to_string(bin.join("freehand")).unwrap(),
        "#!/bin/sh\nprintf '%s\\n' 'fixture-good'\n"
    );
}

#[test]
fn installer_rejects_an_unsafe_archive_name() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    let (archive, _) = fixture_archive(&work.path().join("good"), VERSION, TARGET, "fixture-good");
    let renamed = work.path().join("not-freehand.tar.gz");
    fs::copy(&archive, &renamed).unwrap();
    let checksums = write_manifest(work.path(), &renamed);
    let output = install_local(&bin, &profile, &renamed, &checksums, TARGET);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unexpected archive name"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!bin.join("freehand").exists());
}

#[test]
fn installer_rejects_an_unsafe_manifest_asset_before_downloading_it() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let profile = work.path().join("profile");
    let mut routes = HashMap::new();
    routes.insert(
        "/SHA256SUMS-cli.txt".to_owned(),
        Route::ok(
            "text/plain",
            format!(
                "{}  freehand-../../escape-{TARGET}.tar.gz\n",
                "f".repeat(64)
            ),
        ),
    );
    let server = StaticServer::start(routes);
    let output = sh(
        "install.sh",
        &[
            "--base-url",
            server.url(),
            "--target",
            TARGET,
            "--bin-dir",
            bin.to_str().unwrap(),
        ],
        &[("FREEHAND_HOME", profile.to_str().unwrap())],
    );
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unsafe archive name"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(server.requests(), vec!["/SHA256SUMS-cli.txt"]);
    assert!(!bin.join("freehand").exists());
}

#[test]
fn update_uses_the_embedded_installer_against_a_local_release_fixture() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let home = work.path().join("home");
    let cli = copied_cli(&bin);
    let target = host_target();
    let version = "9.9.9";
    let (archive, manifest) = fixture_archive(
        &work.path().join("release"),
        version,
        target,
        "fixture-updated",
    );
    let asset = archive.file_name().unwrap().to_str().unwrap().to_owned();
    let api = json!([
        {"tag_name": "v9.9.9", "draft": false},
        {"tag_name": "v99.0.0", "draft": true},
        {"tag_name": "v0.1.0", "draft": false},
    ])
    .to_string();
    let mut routes = HashMap::new();
    routes.insert(
        "/releases?per_page=100".to_owned(),
        Route::ok("application/json", api),
    );
    routes.insert(
        "/download/SHA256SUMS-cli.txt".to_owned(),
        Route::ok("text/plain", fs::read(&manifest).unwrap()),
    );
    routes.insert(
        format!("/download/{asset}"),
        Route::ok("application/gzip", fs::read(&archive).unwrap()),
    );
    let server = StaticServer::start(routes);
    let output = run_update(
        &cli,
        &home,
        &[
            (
                "FREEHAND_UPDATE_API",
                &format!("{}/releases?per_page=100", server.url()),
            ),
            ("FREEHAND_BASE_URL", &format!("{}/download", server.url())),
        ],
    );
    assert!(
        output.status.success(),
        "update failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Freehand 0.1.2 -> 9.9.9"), "{stdout}");
    assert_eq!(
        fs::read_to_string(bin.join("freehand")).unwrap(),
        "#!/bin/sh\nprintf '%s\\n' 'fixture-updated'\n"
    );
}

#[test]
fn update_reports_up_to_date_without_reinstalling() {
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("bin");
    let home = work.path().join("home");
    let cli = copied_cli(&bin);
    let before = fs::read(&cli).unwrap();
    let api = json!([
        {"tag_name": "v0.1.2", "draft": false},
        {"tag_name": "v0.1.0", "draft": false},
        {"tag_name": "v9.9.9", "draft": true},
    ])
    .to_string();
    let mut routes = HashMap::new();
    routes.insert(
        "/releases?per_page=100".to_owned(),
        Route::ok("application/json", api),
    );
    let server = StaticServer::start(routes);
    let output = run_update(
        &cli,
        &home,
        &[(
            "FREEHAND_UPDATE_API",
            &format!("{}/releases?per_page=100", server.url()),
        )],
    );
    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("is up to date"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(fs::read(&cli).unwrap(), before);
}

#[test]
fn update_refuses_a_cargo_source_checkout_before_contacting_the_network() {
    let work = tempfile::tempdir().unwrap();
    let home = work.path().join("home");
    let output = run_update(
        Path::new(env!("CARGO_BIN_EXE_freehand")),
        &home,
        &[("FREEHAND_UPDATE_API", "http://127.0.0.1:9/releases")],
    );
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("source checkout"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
