use std::fs::{self, OpenOptions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use freehand::storage::auth::{Error, Store};
use freehand::storage::write_private;
use serde_json::{Value, json};

const AUTH_JSON: &[u8] = include_bytes!("fixtures/legacy_profile/home/auth.json");
const HOST_ID: &[u8] = include_bytes!("fixtures/legacy_profile/home/host_id");

fn mode(path: impl AsRef<Path>) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Copy the synthetic legacy credentials into a temporary profile; never open the real one.
fn fixture_profile() -> Result<(tempfile::TempDir, PathBuf), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let profile = home.path().join("profile");
    write_private(&profile.join("auth.json"), AUTH_JSON)?;
    write_private(&profile.join("host_id"), HOST_ID)?;
    Ok((home, profile))
}

#[test]
fn opens_the_legacy_profile_and_defaults_a_missing_one() -> Result<(), Box<dyn std::error::Error>> {
    let (_home, profile) = fixture_profile()?;
    let store = Store::new(&profile);
    let auth = store.load()?;
    assert_eq!(auth.active_subject(), Some("fixture-user"));
    let account = auth.active_account()?.expect("active fixture account");
    assert_eq!(account["email"], "fixture@example.invalid");
    assert_eq!(
        account["refresh_token"],
        "fixture-refresh-token-not-a-real-credential"
    );
    assert!(auth.has_login()?);
    assert_eq!(auth.api_keys()?.len(), 2);
    assert_eq!(
        store.host_id()?,
        "urn:uuid:00000000-0000-4000-8000-000000000001"
    );

    let debug = format!("{auth:?}");
    assert!(debug.contains("fixture-user"));
    for secret in [
        "fixture-access-token-not-a-real-credential",
        "fixture-refresh-token-not-a-real-credential",
        "sk-fixture-not-a-real-key-000000000000",
    ] {
        assert!(!debug.contains(secret));
    }

    let empty = tempfile::tempdir()?;
    let empty_store = Store::new(empty.path().join("profile"));
    let auth = empty_store.load()?;
    assert_eq!(auth.active_subject(), None);
    assert_eq!(auth.as_map()["active"], Value::Null);
    assert_eq!(auth.as_map()["accounts"], json!({}));
    assert!(!empty_store.path().exists());
    Ok(())
}

#[test]
fn api_key_edit_keeps_unrelated_records_and_replaces_atomically()
-> Result<(), Box<dyn std::error::Error>> {
    let (home, profile) = fixture_profile()?;
    let store = Store::new(&profile);
    let mut auth = store.load()?;
    auth.as_map_mut()
        .insert("legacy_unknown_setting".into(), json!({"kept": true}));
    auth.account_mut("fixture-user")?
        .expect("active fixture account")
        .insert("unknown_account_field".into(), json!([1, 2, 3]));
    auth.as_map_mut()
        .get_mut("accounts")
        .expect("accounts")
        .as_object_mut()
        .expect("accounts object")
        .insert(
            "unrelated-user".into(),
            json!({"refresh_token": "other-fixture-refresh", "note": "keep"}),
        );
    store.save(&auth)?;
    let before = fs::read(store.path())?;
    let old = home.path().join("old-auth.json");
    fs::hard_link(store.path(), &old)?;

    assert!(store.set_api_key("OPENAI_API_KEY", None)?);
    assert_eq!(fs::read(&old)?, before);
    let auth = store.load()?;
    assert_eq!(auth.active_subject(), Some("fixture-user"));
    let account = auth.active_account()?.expect("active fixture account");
    assert_eq!(
        account["refresh_token"],
        "fixture-refresh-token-not-a-real-credential"
    );
    assert_eq!(
        account["access_token"],
        "fixture-access-token-not-a-real-credential"
    );
    assert_eq!(account["unknown_account_field"], json!([1, 2, 3]));
    let accounts = auth.as_map()["accounts"].as_object().expect("accounts");
    assert_eq!(
        accounts["unrelated-user"],
        json!({"refresh_token": "other-fixture-refresh", "note": "keep"})
    );
    assert_eq!(
        auth.as_map()["legacy_unknown_setting"],
        json!({"kept": true})
    );
    let keys = auth.api_keys()?;
    assert_eq!(
        keys.get("ANTHROPIC_API_KEY"),
        Some(&"sk-ant-fixture-not-a-real-key-000000")
    );
    assert!(!keys.contains_key("OPENAI_API_KEY"));
    assert_eq!(mode(&profile), 0o700);
    assert_eq!(mode(store.path()), 0o600);
    assert_eq!(mode(profile.join("auth.lock")), 0o600);

    assert!(store.set_api_key("NEW_KEY", Some("sk-fixture-added-key"))?);
    let auth = store.load()?;
    assert_eq!(
        auth.api_keys()?.get("NEW_KEY"),
        Some(&"sk-fixture-added-key")
    );
    assert_eq!(auth.api_keys()?.len(), 2);
    assert!(auth.account("unrelated-user")?.is_some());

    let unchanged = fs::read(store.path())?;
    assert!(!store.set_api_key("ABSENT_KEY", None)?);
    assert_eq!(fs::read(store.path())?, unchanged);
    Ok(())
}

#[test]
fn new_profile_files_are_private_and_host_id_is_stable() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let profile = home.path().join("profile");
    let store = Store::new(&profile);
    assert!(store.api_keys()?.is_empty());
    assert!(!profile.exists());

    let id = store.host_id()?;
    assert_eq!(id.len(), "urn:uuid:".len() + 36);
    let uuid = id.strip_prefix("urn:uuid:").expect("urn:uuid prefix");
    assert_eq!(uuid.as_bytes()[14], b'4');
    assert!(matches!(uuid.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
    assert_eq!(store.host_id()?, id);
    assert_eq!(mode(&profile), 0o700);
    assert_eq!(mode(profile.join("host_id")), 0o600);

    assert!(store.set_api_key("OPENAI_API_KEY", Some("sk-fixture-new-key"))?);
    assert_eq!(mode(profile.join("auth.json")), 0o600);
    assert_eq!(mode(profile.join("auth.lock")), 0o600);
    let auth = store.load()?;
    assert_eq!(auth.as_map()["active"], Value::Null);
    assert_eq!(auth.as_map()["accounts"], json!({}));
    assert_eq!(
        auth.api_keys()?.get("OPENAI_API_KEY"),
        Some(&"sk-fixture-new-key")
    );
    Ok(())
}

#[test]
fn corrupt_credentials_fail_closed_without_leaking_values() -> Result<(), Box<dyn std::error::Error>>
{
    let home = tempfile::tempdir()?;
    let profile = home.path().join("profile");
    let store = Store::new(&profile);
    let path = profile.join("auth.json");
    write_private(
        &path,
        br#"{"active":"x","accounts":{"x":{"refresh_token":"fixture-secret-token"}"#,
    )?;
    let before = fs::read(&path)?;
    let error = store.load().unwrap_err();
    assert!(matches!(error, Error::Corrupt));
    assert!(!format!("{error:?}").contains("fixture-secret-token"));
    assert!(!error.to_string().contains("fixture-secret-token"));

    let error = store
        .set_api_key("OPENAI_API_KEY", Some("sk-fixture-new-secret"))
        .unwrap_err();
    assert!(matches!(error, Error::Corrupt));
    assert!(!format!("{error:?}").contains("sk-fixture-new-secret"));
    assert_eq!(fs::read(&path)?, before);
    assert!(store.api_keys().is_err());

    write_private(&path, b"[]")?;
    assert!(matches!(store.load().unwrap_err(), Error::Corrupt));

    let malformed_schema = br#"{"active":null,"accounts":{},"api_keys":"fixture-secret-value"}"#;
    write_private(&path, malformed_schema)?;
    let before = fs::read(&path)?;
    let error = store
        .set_api_key("OPENAI_API_KEY", Some("sk-fixture-new-secret"))
        .unwrap_err();
    assert!(matches!(error, Error::Schema("api_keys")));
    assert!(!format!("{error:?}").contains("fixture-secret-value"));
    assert_eq!(fs::read(&path)?, before);
    Ok(())
}

#[test]
fn lock_excludes_independent_descriptors_until_dropped() -> Result<(), Box<dyn std::error::Error>> {
    let (_home, profile) = fixture_profile()?;
    let store = Store::new(&profile);
    let held = store.try_lock()?.expect("free lock");
    assert!(store.try_lock()?.is_none());

    let other = OpenOptions::new()
        .append(true)
        .open(profile.join("auth.lock"))?;
    assert!(other.try_lock().is_err());

    drop(held);
    assert!(store.try_lock()?.is_some());
    assert!(other.try_lock().is_ok());
    Ok(())
}

#[test]
fn locking_keeps_the_lock_file_inode_and_bytes() -> Result<(), Box<dyn std::error::Error>> {
    let (_home, profile) = fixture_profile()?;
    let lock = profile.join("auth.lock");
    write_private(&lock, b"fixture lock bytes")?;
    let before = fs::metadata(&lock)?;
    let bytes = fs::read(&lock)?;

    let store = Store::new(&profile);
    assert!(store.set_api_key("OPENAI_API_KEY", None)?);

    let after = fs::metadata(&lock)?;
    assert_eq!(after.ino(), before.ino());
    assert_eq!(fs::read(&lock)?, bytes);
    Ok(())
}

#[test]
fn transaction_holds_the_lock_and_preserves_other_records() -> Result<(), Box<dyn std::error::Error>>
{
    let (_home, profile) = fixture_profile()?;
    let store = Store::new(&profile);
    store.transact(|auth| {
        let other = OpenOptions::new()
            .append(true)
            .open(profile.join("auth.lock"))?;
        assert!(other.try_lock().is_err());

        let account = auth.active_account_mut()?.expect("active fixture account");
        account.insert("access_token".into(), json!("rotated-fixture-token"));
        auth.as_map_mut()
            .insert("future_key".into(), json!({"kept": true}));
        Ok(())
    })?;

    let auth = store.load()?;
    let account = auth.active_account()?.expect("active fixture account");
    assert_eq!(account["access_token"], "rotated-fixture-token");
    assert_eq!(
        account["refresh_token"],
        "fixture-refresh-token-not-a-real-credential"
    );
    assert_eq!(auth.as_map()["future_key"], json!({"kept": true}));
    assert_eq!(mode(profile.join("auth.lock")), 0o600);
    Ok(())
}
