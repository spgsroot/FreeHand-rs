use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use base64::Engine;
use native_release::{
    CHECKSUMS, CLI_CHECKSUMS, CLI_TARGETS, Channel, MANIFEST, MergeOptions, PublishOptions,
    RELEASES, merge, publish, settings,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const VERSION: &str = "0.2.0";

struct Input {
    _temp: TempDir,
    root: PathBuf,
    public_key: Option<String>,
}

fn signed(keypair: &minisign::KeyPair, version: &str, bytes: &[u8]) -> String {
    let trusted = format!("timestamp:0\tfile:artifact\tversion:{version}");
    let signature = minisign::sign(
        Some(&keypair.pk),
        &keypair.sk,
        std::io::Cursor::new(bytes),
        Some(&trusted),
        Some("native release fixture"),
    )
    .unwrap();
    base64::engine::general_purpose::STANDARD.encode(signature.to_string())
}

fn fixture(mac_signed: bool, updater: bool, signed_version: &str) -> Input {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("input");
    fs::create_dir_all(&root).unwrap();
    let installers = [
        format!("Freehand-{VERSION}-arm64.dmg"),
        format!("Freehand-{VERSION}.dmg"),
        format!("Freehand-{VERSION}.AppImage"),
        format!("freehand-desktop_{VERSION}_amd64.deb"),
        format!("freehand-desktop-{VERSION}.x86_64.rpm"),
    ];
    for name in installers {
        fs::write(root.join(name), format!("installer {VERSION}")).unwrap();
    }
    let mut public_key = None;
    if updater {
        let keypair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        public_key = Some(
            base64::engine::general_purpose::STANDARD
                .encode(keypair.pk.to_box().unwrap().into_string()),
        );
        let updaters = if mac_signed {
            vec![
                format!("Freehand-{VERSION}-arm64.app.tar.gz"),
                format!("Freehand-{VERSION}.app.tar.gz"),
                format!("Freehand-{VERSION}.AppImage"),
            ]
        } else {
            vec![format!("Freehand-{VERSION}.AppImage")]
        };
        for name in updaters {
            let bytes = format!("updater {name}").into_bytes();
            fs::write(root.join(&name), &bytes).unwrap();
            fs::write(
                root.join(format!("{name}.sig")),
                signed(&keypair, signed_version, &bytes),
            )
            .unwrap();
        }
    }
    Input {
        _temp: temp,
        root,
        public_key,
    }
}

fn cli_fixture(dir: &Path, version: &str) -> Vec<String> {
    fs::create_dir_all(dir).unwrap();
    let mut lines = Vec::new();
    for target in CLI_TARGETS {
        let name = format!("freehand-{version}-{target}.tar.gz");
        let bytes = format!("cli {name}").into_bytes();
        fs::write(dir.join(&name), &bytes).unwrap();
        lines.push(format!("{:x}  {name}", Sha256::digest(&bytes)));
    }
    fs::write(dir.join(CLI_CHECKSUMS), lines.join("\n") + "\n").unwrap();
    CLI_TARGETS
        .iter()
        .map(|target| format!("freehand-{version}-{target}.tar.gz"))
        .chain(std::iter::once(CLI_CHECKSUMS.to_owned()))
        .collect()
}

fn copy_cli(input: &Path, output: &Path) {
    for entry in fs::read_dir(input).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, output.join(path.file_name().unwrap())).unwrap();
    }
}

fn release_dir(input: &Input, mac_signed: bool, channel: Channel) -> PathBuf {
    let output = input._temp.path().join("output");
    merge(MergeOptions {
        input: &input.root,
        output: &output,
        version: VERSION,
        channel,
        mac_signed,
        public_key: input.public_key.as_deref(),
    })
    .unwrap();
    output
}

fn read_manifest(directory: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(directory.join(MANIFEST)).unwrap()).unwrap()
}

fn gh(directory: &Path, releases: Value, refs: Value) -> PathBuf {
    let script = directory.join("gh");
    fs::write(
        &script,
        format!(
            concat!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{calls}'\n",
                "case \"$*\" in\n",
                "  *--slurp*) cat '{releases}' ;;\n",
                "  *matching-refs*) cat '{refs}' ;;\n",
                "  *\"/git/tags/\"*) cat '{tag}' ;;\n",
                "  *\"release create\"*) printf 'draft created' ;;\n",
                "  *) printf '{{}}' ;;\nesac\n",
            ),
            calls = directory.join("calls").display(),
            releases = directory.join("releases.json").display(),
            refs = directory.join("refs.json").display(),
            tag = directory.join("tag.json").display(),
        ),
    )
    .unwrap();
    let mut permissions = fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&script, permissions).unwrap();
    fs::write(directory.join("releases.json"), releases.to_string()).unwrap();
    fs::write(directory.join("refs.json"), refs.to_string()).unwrap();
    fs::write(directory.join("tag.json"), "{}").unwrap();
    script
}

#[test]
fn merge_builds_the_exact_matrix_manifest_and_checksums() {
    let input = fixture(true, true, VERSION);
    let output = release_dir(&input, true, Channel::Preview);
    let names: Vec<_> = fs::read_dir(&output)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.contains(&MANIFEST.to_string()));
    assert!(names.contains(&CHECKSUMS.to_string()));
    let manifest = read_manifest(&output);
    assert_eq!(manifest["version"], VERSION);
    assert_eq!(manifest["freehandUpdateChannel"], "preview");
    assert_eq!(manifest["freehandMacSigned"], true);
    for (key, name) in [
        ("darwin-aarch64-app", "Freehand-0.2.0-arm64.app.tar.gz"),
        ("darwin-x86_64-app", "Freehand-0.2.0.app.tar.gz"),
        ("linux-x86_64-appimage", "Freehand-0.2.0.AppImage"),
    ] {
        assert_eq!(
            manifest["platforms"][key]["url"],
            format!("{RELEASES}/v{VERSION}/{name}")
        );
        assert_eq!(
            manifest["platforms"][key]["signature"],
            fs::read_to_string(output.join(format!("{name}.sig")))
                .unwrap()
                .trim()
        );
    }
    let checksums = fs::read_to_string(output.join(CHECKSUMS)).unwrap();
    assert_eq!(checksums.lines().count(), names.len() - 1);
    assert!(checksums.lines().any(|line| line.ends_with("latest.json")));
}

#[test]
fn merge_rejects_a_bad_signature_missing_asset_and_extra_asset() {
    let bad = fixture(true, true, "9.9.9");
    let output = bad._temp.path().join("bad");
    let result = merge(MergeOptions {
        input: &bad.root,
        output: &output,
        version: VERSION,
        channel: Channel::Preview,
        mac_signed: true,
        public_key: bad.public_key.as_deref(),
    });
    assert!(result.is_err());
    assert!(!output.exists());

    let good = fixture(true, true, VERSION);
    fs::remove_file(good.root.join(format!("Freehand-{VERSION}.dmg"))).unwrap();
    let result = merge(MergeOptions {
        input: &good.root,
        output: &good._temp.path().join("missing"),
        version: VERSION,
        channel: Channel::Preview,
        mac_signed: true,
        public_key: good.public_key.as_deref(),
    });
    assert!(result.is_err());

    let extra = fixture(false, false, VERSION);
    fs::write(extra.root.join("unexpected.txt"), "x").unwrap();
    let result = merge(MergeOptions {
        input: &extra.root,
        output: &extra._temp.path().join("extra"),
        version: VERSION,
        channel: Channel::Preview,
        mac_signed: false,
        public_key: extra.public_key.as_deref(),
    });
    assert!(result.is_err());
}

#[test]
fn stable_requires_signed_stable_semver_and_unsigned_previews_stay_manual() {
    assert!(settings(VERSION, Channel::Stable, false).is_err());
    assert!(settings("0.2.0-beta.1", Channel::Stable, true).is_err());
    assert!(settings(VERSION, Channel::Stable, true).is_ok());
    assert!(settings("0.2.0-beta.1", Channel::Preview, false).is_ok());

    let unsigned = fixture(false, false, VERSION);
    let output = release_dir(&unsigned, false, Channel::Preview);
    assert!(!output.join(MANIFEST).exists());
}

#[test]
fn publish_verifies_the_four_cli_archives_before_creating_a_draft() {
    let input = fixture(true, true, VERSION);
    let output = release_dir(&input, true, Channel::Preview);
    let cli = input._temp.path().join("cli");
    let names = cli_fixture(&cli, VERSION);
    copy_cli(&cli, &output);
    let script = gh(
        input._temp.path(),
        Value::Array(vec![]),
        Value::Array(vec![]),
    );
    publish(PublishOptions {
        directory: &output,
        version: VERSION,
        channel: Channel::Preview,
        mac_signed: true,
        commit: &"a".repeat(40),
        repo: "microsoft/FreeHand",
        gh: script.to_str().unwrap(),
        public_key: input.public_key.as_deref(),
        cli: true,
    })
    .unwrap();
    let calls = fs::read_to_string(input._temp.path().join("calls")).unwrap();
    assert!(calls.contains("release create"));
    for name in names {
        assert!(calls.contains(&name), "{name}");
    }

    let bad = fixture(true, true, VERSION);
    let bad_output = release_dir(&bad, true, Channel::Preview);
    let bad_cli = bad._temp.path().join("cli");
    cli_fixture(&bad_cli, VERSION);
    let first = bad_cli.join(format!("freehand-{VERSION}-{}.tar.gz", CLI_TARGETS[0]));
    fs::write(&first, b"tampered").unwrap();
    copy_cli(&bad_cli, &bad_output);
    let script = gh(bad._temp.path(), Value::Array(vec![]), Value::Array(vec![]));
    assert!(
        publish(PublishOptions {
            directory: &bad_output,
            version: VERSION,
            channel: Channel::Preview,
            mac_signed: true,
            commit: &"a".repeat(40),
            repo: "microsoft/FreeHand",
            gh: script.to_str().unwrap(),
            public_key: bad.public_key.as_deref(),
            cli: true,
        })
        .is_err()
    );
    assert!(!bad._temp.path().join("calls").exists());
}

#[test]
fn publish_creates_exactly_one_preview_draft_for_the_commit() {
    let input = fixture(true, true, VERSION);
    let output = release_dir(&input, true, Channel::Preview);
    let script = gh(
        input._temp.path(),
        Value::Array(vec![]),
        Value::Array(vec![]),
    );
    publish(PublishOptions {
        directory: &output,
        version: VERSION,
        channel: Channel::Preview,
        mac_signed: true,
        commit: &"a".repeat(40),
        repo: "microsoft/FreeHand",
        gh: script.to_str().unwrap(),
        public_key: input.public_key.as_deref(),
        cli: false,
    })
    .unwrap();
    let calls = fs::read_to_string(input._temp.path().join("calls")).unwrap();
    assert!(calls.contains("--draft"));
    assert!(calls.contains("--prerelease"));
    assert!(calls.contains(&"a".repeat(40)));
    assert!(!calls.contains("--clobber"));
}

#[test]
fn publish_stable_matches_an_annotated_tag_and_omits_prerelease() {
    let input = fixture(true, true, VERSION);
    let output = release_dir(&input, true, Channel::Stable);
    let script = gh(
        input._temp.path(),
        Value::Array(vec![]),
        serde_json::json!([{"ref": "refs/tags/v0.2.0", "object": {"type": "tag", "sha": "c".repeat(40)}}]),
    );
    fs::write(
        input._temp.path().join("tag.json"),
        serde_json::json!({"object": {"type": "commit", "sha": "a".repeat(40)}}).to_string(),
    )
    .unwrap();
    publish(PublishOptions {
        directory: &output,
        version: VERSION,
        channel: Channel::Stable,
        mac_signed: true,
        commit: &"a".repeat(40),
        repo: "microsoft/FreeHand",
        gh: script.to_str().unwrap(),
        public_key: input.public_key.as_deref(),
        cli: false,
    })
    .unwrap();
    let calls = fs::read_to_string(input._temp.path().join("calls")).unwrap();
    assert!(calls.contains("release create"));
    assert!(!calls.contains("--prerelease"));
    assert!(calls.contains("git/tags/"));
}

#[test]
fn unsigned_preview_publishes_the_installers_without_a_manifest() {
    let input = fixture(false, false, VERSION);
    let output = release_dir(&input, false, Channel::Preview);
    assert!(!output.join(MANIFEST).exists());
    let script = gh(
        input._temp.path(),
        Value::Array(vec![]),
        Value::Array(vec![]),
    );
    publish(PublishOptions {
        directory: &output,
        version: VERSION,
        channel: Channel::Preview,
        mac_signed: false,
        commit: &"a".repeat(40),
        repo: "microsoft/FreeHand",
        gh: script.to_str().unwrap(),
        public_key: None,
        cli: false,
    })
    .unwrap();
    let calls = fs::read_to_string(input._temp.path().join("calls")).unwrap();
    assert!(calls.contains("--prerelease"));
    assert!(calls.contains("ad-hoc signed"));
}

#[test]
fn publish_refuses_an_existing_release_or_another_commit_tag() {
    let input = fixture(true, true, VERSION);
    let output = release_dir(&input, true, Channel::Preview);
    let script = gh(
        input._temp.path(),
        serde_json::json!([{"tag_name": "v0.2.0", "draft": true}]),
        Value::Array(vec![]),
    );
    let result = publish(PublishOptions {
        directory: &output,
        version: VERSION,
        channel: Channel::Preview,
        mac_signed: true,
        commit: &"a".repeat(40),
        repo: "microsoft/FreeHand",
        gh: script.to_str().unwrap(),
        public_key: input.public_key.as_deref(),
        cli: false,
    });
    assert!(result.is_err());
    let calls = fs::read_to_string(input._temp.path().join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 1);

    let input = fixture(true, true, VERSION);
    let output = release_dir(&input, true, Channel::Preview);
    let script = gh(
        input._temp.path(),
        Value::Array(vec![]),
        serde_json::json!([{"ref": "refs/tags/v0.2.0", "object": {"type": "commit", "sha": "b".repeat(40)}}]),
    );
    assert!(
        publish(PublishOptions {
            directory: &output,
            version: VERSION,
            channel: Channel::Preview,
            mac_signed: true,
            commit: &"a".repeat(40),
            repo: "microsoft/FreeHand",
            gh: script.to_str().unwrap(),
            public_key: input.public_key.as_deref(),
            cli: false,
        })
        .is_err()
    );
}

#[test]
fn publish_rejects_a_tampered_manifest_url_or_signature() {
    let input = fixture(true, true, VERSION);
    let output = release_dir(&input, true, Channel::Preview);
    let script = gh(
        input._temp.path(),
        Value::Array(vec![]),
        Value::Array(vec![]),
    );
    let manifest_path = output.join(MANIFEST);
    let mut manifest = read_manifest(&output);
    manifest["platforms"]["darwin-aarch64-app"]["url"] = "https://example.invalid/a".into();
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    assert!(
        publish(PublishOptions {
            directory: &output,
            version: VERSION,
            channel: Channel::Preview,
            mac_signed: true,
            commit: &"a".repeat(40),
            repo: "microsoft/FreeHand",
            gh: script.to_str().unwrap(),
            public_key: input.public_key.as_deref(),
            cli: false,
        })
        .is_err()
    );

    let mut manifest = read_manifest(&output);
    manifest["platforms"]["darwin-aarch64-app"]["url"] =
        format!("{RELEASES}/v{VERSION}/Freehand-0.2.0-arm64.app.tar.gz").into();
    manifest["freehandUpdateChannel"] = "stable".into();
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    assert!(
        publish(PublishOptions {
            directory: &output,
            version: VERSION,
            channel: Channel::Preview,
            mac_signed: true,
            commit: &"a".repeat(40),
            repo: "microsoft/FreeHand",
            gh: script.to_str().unwrap(),
            public_key: input.public_key.as_deref(),
            cli: false,
        })
        .is_err()
    );
}

#[test]
fn publish_relies_on_manifest_signature_verification_not_just_nonempty_fields() {
    let input = fixture(true, true, VERSION);
    let output = release_dir(&input, true, Channel::Preview);
    let script = gh(
        input._temp.path(),
        Value::Array(vec![]),
        Value::Array(vec![]),
    );
    let manifest_path = output.join(MANIFEST);
    let mut manifest = read_manifest(&output);
    manifest["platforms"]["linux-x86_64-appimage"]["signature"] = "not-a-signature".into();
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    assert!(
        publish(PublishOptions {
            directory: &output,
            version: VERSION,
            channel: Channel::Preview,
            mac_signed: true,
            commit: &"a".repeat(40),
            repo: "microsoft/FreeHand",
            gh: script.to_str().unwrap(),
            public_key: input.public_key.as_deref(),
            cli: false,
        })
        .is_err()
    );
}
