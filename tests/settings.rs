use std::fs::{self, OpenOptions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use freehand::storage::settings::{self, Error};
use freehand::storage::write_private;
use serde_json::{Value, json};

const CONFIG_JSON: &[u8] = include_bytes!("fixtures/legacy_profile/home/config.json");
const CONFIG_LOCK: &[u8] = include_bytes!("fixtures/legacy_profile/home/config.lock");

fn mode(path: impl AsRef<Path>) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Copy the synthetic legacy settings into a temporary profile; never open the real one.
fn fixture_profile() -> Result<(tempfile::TempDir, PathBuf), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("profile");
    write_private(&settings::path(&home), CONFIG_JSON)?;
    write_private(&home.join("config.lock"), CONFIG_LOCK)?;
    Ok((root, home))
}

#[test]
fn reads_the_legacy_profile_and_preserves_unknown_fields() -> Result<(), Box<dyn std::error::Error>>
{
    let (_root, home) = fixture_profile()?;
    let data = settings::read(&home)?;
    assert_eq!(data["active_connection"], "fixture-connection");
    assert_eq!(settings::provider(&data), Some("openai-responses"));
    assert_eq!(data["model"], "fixture-model");
    assert_eq!(data["projects"]["/fixture/project"], "trusted");
    assert_eq!(
        data["legacy_unknown_setting"],
        json!({"kept": true, "numbers": [1, 2, 3]})
    );
    assert_eq!(data["future_flag"], "unrecognized-by-0.1.2");
    assert_eq!(settings::load(&home), data);
    Ok(())
}

#[test]
fn saving_keeps_unknown_values_and_replaces_the_file_atomically()
-> Result<(), Box<dyn std::error::Error>> {
    let (root, home) = fixture_profile()?;
    let path = settings::path(&home);
    let before = fs::read(&path)?;
    let old = root.path().join("old-config.json");
    fs::hard_link(&path, &old)?;

    settings::set(&home, "reasoning_effort", json!("low"))?;

    assert_eq!(fs::read(&old)?, before);
    assert_ne!(fs::metadata(&path)?.ino(), fs::metadata(&old)?.ino());
    let data = settings::read(&home)?;
    assert_eq!(data["reasoning_effort"], "low");
    assert_eq!(data["theme"], "dark");
    assert_eq!(
        data["legacy_unknown_setting"],
        json!({"kept": true, "numbers": [1, 2, 3]})
    );
    assert_eq!(data["future_flag"], "unrecognized-by-0.1.2");
    assert_eq!(
        data["connections"]["fixture-connection"]["config"],
        json!({
            "provider": "openai-responses",
            "model": "fixture-model",
            "api_base": "http://127.0.0.1:18080",
            "reasoning_effort": "low",
        })
    );
    assert_eq!(data["connections"]["current"]["config"], json!({}));

    let mut names: Vec<String> = fs::read_dir(&home)?
        .map(|entry| {
            entry
                .unwrap()
                .file_name()
                .into_string()
                .expect("UTF-8 name")
        })
        .collect();
    names.sort();
    assert_eq!(names, vec!["config.json", "config.lock"]);
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&home), 0o700);
    Ok(())
}

#[test]
fn missing_settings_are_defaults_and_corrupt_settings_fail_closed()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("profile");
    assert!(settings::read(&home)?.is_empty());
    assert!(!home.exists());
    assert!(settings::load(&home).is_empty());

    write_private(&settings::path(&home), br#"{"model": "fixture","#)?;
    let before = fs::read(settings::path(&home))?;
    let error = settings::read(&home).unwrap_err();
    assert!(matches!(error, Error::Json { .. }));
    assert!(error.to_string().contains("is not valid JSON"));
    assert!(error.to_string().contains("Fix it"));
    assert!(settings::set(&home, "theme", json!("light")).is_err());
    assert_eq!(fs::read(settings::path(&home))?, before);
    assert!(settings::load(&home).is_empty());

    write_private(&settings::path(&home), b"[\"model\"]")?;
    let error = settings::read(&home).unwrap_err();
    match &error {
        Error::Shape { kind, .. } => assert_eq!(*kind, "list"),
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(error.to_string().contains("must hold a JSON object"));
    assert!(error.to_string().contains("not list"));

    write_private(&settings::path(&home), &[b'{', 0xff, b'}'])?;
    assert!(matches!(
        settings::read(&home).unwrap_err(),
        Error::Encoding { .. }
    ));

    fs::remove_file(settings::path(&home))?;
    fs::create_dir(settings::path(&home))?;
    assert!(matches!(
        settings::read(&home).unwrap_err(),
        Error::Io { .. }
    ));
    Ok(())
}

#[test]
fn lock_excludes_independent_descriptors_until_dropped() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, home) = fixture_profile()?;
    let held = settings::lock(&home)?;
    assert!(settings::try_lock(&home)?.is_none());

    let other = OpenOptions::new()
        .append(true)
        .open(home.join("config.lock"))?;
    assert!(other.try_lock().is_err());

    drop(held);
    let free = settings::try_lock(&home)?.expect("free after release");
    drop(free);
    assert!(other.try_lock().is_ok());
    Ok(())
}

#[test]
fn locking_keeps_the_lock_file_inode_and_bytes() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, home) = fixture_profile()?;
    let lock = home.join("config.lock");
    write_private(&lock, b"fixture lock bytes")?;
    let before = fs::metadata(&lock)?;
    let bytes = fs::read(&lock)?;

    settings::set(&home, "theme", json!("light"))?;

    let after = fs::metadata(&lock)?;
    assert_eq!(after.ino(), before.ino());
    assert_eq!(fs::read(&lock)?, bytes);
    assert_eq!(mode(&lock), 0o600);
    Ok(())
}

#[test]
fn update_holds_the_lock_while_mutating() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, home) = fixture_profile()?;
    settings::update(&home, |data| {
        let other = OpenOptions::new()
            .append(true)
            .open(home.join("config.lock"))
            .expect("open config.lock");
        assert!(other.try_lock().is_err());
        data.insert("future_key".into(), json!({"kept": true}));
        Ok(())
    })?;

    let data = settings::read(&home)?;
    assert_eq!(data["future_key"], json!({"kept": true}));
    assert_eq!(data["theme"], "dark");
    Ok(())
}

#[test]
fn concurrent_writers_serialize_read_modify_write() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, home) = fixture_profile()?;
    let writers = 8;
    let failure = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..writers)
            .map(|_| {
                let home = home.clone();
                scope.spawn(move || {
                    settings::update(&home, |data| {
                        let count = data.get("counter").and_then(Value::as_u64).unwrap_or(0);
                        data.insert("counter".into(), json!(count + 1));
                        Ok(())
                    })
                })
            })
            .collect();
        let mut failure = None;
        for handle in handles {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => failure = failure.or(Some(error)),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        failure
    });
    if let Some(error) = failure {
        return Err(error.into());
    }

    let data = settings::read(&home)?;
    assert_eq!(data["counter"], json!(writers));
    assert_eq!(data["theme"], "dark");
    assert_eq!(data["future_flag"], "unrecognized-by-0.1.2");
    Ok(())
}

#[test]
fn invalid_compaction_configuration_is_not_overwritten() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, home) = fixture_profile()?;
    settings::set(&home, "compaction", json!({"threshold": "never"}))?;
    let before = fs::read(settings::path(&home))?;

    assert!(matches!(
        settings::read(&home),
        Err(Error::Validation { .. })
    ));
    assert!(matches!(
        settings::set(&home, "theme", json!("light")),
        Err(Error::Validation { .. })
    ));
    assert_eq!(fs::read(settings::path(&home))?, before);
    Ok(())
}

#[test]
fn a_new_settings_file_keeps_utf8_and_pythons_one_space_indent()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("profile");
    settings::set(&home, "theme", json!("тёмная"))?;

    let bytes = fs::read(settings::path(&home))?;
    let text = std::str::from_utf8(&bytes)?;
    assert_eq!(text, "{\n \"theme\": \"тёмная\"\n}\n");
    assert_eq!(mode(&home), 0o700);
    assert_eq!(mode(settings::path(&home)), 0o600);
    assert_eq!(settings::read(&home)?["theme"], "тёмная");
    Ok(())
}

#[test]
fn gateway_and_provider_accessors_follow_the_python_types() {
    let object = |value: Value| value.as_object().cloned().expect("JSON object");

    assert!(settings::gateway(&object(json!({}))).is_none());
    assert!(settings::gateway(&object(json!({"gateway": "x"}))).is_none());
    assert!(settings::gateway(&object(json!({"gateway": {}}))).is_none());
    assert!(settings::gateway(&object(json!({"gateway": {"api_base": ""}}))).is_none());
    assert!(settings::gateway(&object(json!({"gateway": {"api_base": null}}))).is_none());
    let gateway = object(json!({
        "gateway": {"api_base": "http://127.0.0.1:4000/v1", "api_key_env": "GW_KEY"},
    }));
    assert_eq!(
        settings::gateway(&gateway).expect("gateway")["api_key_env"],
        "GW_KEY"
    );
    // Python tests api_base for truthiness, so a non-string base still selects the gateway.
    assert!(settings::gateway(&object(json!({"gateway": {"api_base": 5}}))).is_some());

    assert_eq!(settings::provider(&object(json!({}))), None);
    assert_eq!(settings::provider(&object(json!({"provider": ""}))), None);
    assert_eq!(settings::provider(&object(json!({"provider": 3}))), None);
    assert_eq!(
        settings::provider(&object(json!({"provider": "openai-chat"}))),
        Some("openai-chat")
    );
}
