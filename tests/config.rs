//! Offline checks for runtime configuration resolution. Expected maps were read from the Python
//! 0.1.2 modules on the same inputs; only temporary profiles are touched, and nothing is written
//! outside them.

use std::fs;
use std::path::Path;

use freehand::runtime::config::{self, ANTHROPIC, CHAT, RESPONSES};
use serde_json::{Map, Value, json};

const LEGACY_CONFIG: &[u8] = include_bytes!("fixtures/legacy_profile/home/config.json");

fn object(value: Value) -> Map<String, Value> {
    value.as_object().expect("JSON object").clone()
}

fn profile(settings: Value) -> tempfile::TempDir {
    let profile = tempfile::tempdir().expect("temporary profile");
    fs::write(
        profile.path().join("config.json"),
        serde_json::to_vec(&settings).expect("settings JSON"),
    )
    .expect("write settings");
    profile
}

fn cwd() -> &'static Path {
    Path::new("/work/demo")
}

fn gateway() -> Value {
    json!({
        "api_base": "https://gateway.example/v1/",
        "api_key_env": "GW_KEY",
        "accounts": {"gw-": "team-a"},
    })
}

#[test]
fn canonical_defaults_are_the_headless_inventory() {
    let defaults = config::defaults();
    assert_eq!(defaults.len(), 34);
    assert_eq!(defaults["model"], "gpt-6-astra");
    assert_eq!(defaults["api_base"], "https://api.openai.com/v1");
    assert_eq!(defaults["provider"], RESPONSES);
    assert_eq!(defaults["reasoning_effort"], "high");
    assert_eq!(defaults["progress_updates"], false);
    assert_eq!(defaults["max_turns"], 1000);
    assert_eq!(
        defaults["compaction"],
        json!({
            "enabled": false,
            "threshold_tokens": null,
            "reserve_tokens": 16384,
            "keep_recent_tokens": 20000,
        })
    );
    let documentation = defaults["_doc"].as_object().expect("documentation");
    assert_eq!(documentation.len(), 32);
    for key in defaults
        .keys()
        .filter(|key| !matches!(key.as_str(), "_doc" | "compaction"))
    {
        assert!(
            documentation.contains_key(key),
            "_doc does not describe {key}"
        );
    }

    let session = tempfile::tempdir().expect("session");
    assert_eq!(
        config::load_config(session.path()).expect("missing config is the defaults"),
        defaults
    );
}

#[test]
fn invalid_session_config_is_rejected_instead_of_defaulted() {
    let session = tempfile::tempdir().expect("session");
    let path = session.path().join("config.json");
    let write = |raw: &[u8]| fs::write(&path, raw).expect("write config");

    write(b"{\"model\":");
    let error = config::load_config(session.path()).expect_err("broken JSON");
    assert!(matches!(error, config::Error::Json(_)), "{error:?}");
    assert!(error.to_string().contains("line 1"), "{error}");

    write(b"[\"model\"]");
    let error = config::load_config(session.path()).expect_err("not an object");
    assert!(matches!(error, config::Error::Shape), "{error:?}");
    assert_eq!(error.to_string(), "config.json must be a JSON object");

    for (raw, message) in [
        (
            br#"{"progress_updates": 1}"#.as_slice(),
            "progress_updates must be true or false",
        ),
        (
            br#"{"progress_updates": null}"#.as_slice(),
            "progress_updates must be true or false",
        ),
        (
            br#"{"compaction": {"unknown": true}}"#.as_slice(),
            "unknown compaction setting",
        ),
        (
            br#"{"compaction": {"threshold_tokens": -1}}"#.as_slice(),
            "compaction.threshold_tokens must be a positive safe integer",
        ),
        (
            br#"{"compaction": {"keep_recent_tokens": 1.5}}"#.as_slice(),
            "compaction.keep_recent_tokens must be a non-negative safe integer",
        ),
    ] {
        write(raw);
        let error = config::load_config(session.path()).expect_err(message);
        assert!(matches!(error, config::Error::Validation(_)), "{error:?}");
        assert_eq!(error.to_string(), message);
    }

    write(
        br#"{"progress_updates": false, "compaction": {"enabled": true}, "future_flag": {"kept": true}}"#,
    );
    let loaded = config::load_config(session.path()).expect("valid settings");
    assert_eq!(loaded["progress_updates"], false);
    assert_eq!(loaded["compaction"]["enabled"], true);
    assert_eq!(loaded["future_flag"], json!({"kept": true}));
    assert_eq!(loaded["model"], "gpt-6-astra");
}

#[test]
fn named_gateway_routes_choose_the_api_and_account() {
    assert_eq!(
        Value::Object(config::gateway_route(
            "gw-claude-private",
            &object(gateway())
        )),
        json!({
            "provider": ANTHROPIC,
            "api_key_env": "GW_KEY",
            "auth": "api_key",
            "accounts": {"gw-": "team-a"},
            "api_base": "https://gateway.example",
        })
    );
    assert_eq!(
        Value::Object(config::gateway_route("gemini-4-neon", &object(gateway()))),
        json!({
            "provider": CHAT,
            "api_base": "https://gateway.example/v1",
            "api_key_env": "GW_KEY",
            "auth": "api_key",
            "accounts": {"gw-": "team-a"},
        })
    );
    assert_eq!(
        Value::Object(config::gateway_route("gpt-6-astra", &object(gateway()))),
        json!({
            "provider": RESPONSES,
            "api_base": "https://gateway.example/v1",
            "api_key_env": "GW_KEY",
            "auth": "api_key",
            "accounts": {"gw-": "team-a"},
        })
    );
    let dedicated = object(json!({
        "api_base": "https://gateway.example/v1",
        "anthropic_api_base": "https://claude.example/v1",
    }));
    let route = config::gateway_route("claude-opus-5-5", &dedicated);
    assert_eq!(route["api_base"], "https://claude.example/v1");
    assert_eq!(route["api_key_env"], Value::Null);
    assert_eq!(route["accounts"], Value::Null);
}

#[test]
fn effective_config_follows_gateway_routes_and_provider_overrides() {
    let home = profile(json!({
        "gateway": gateway(),
        "model": "gw-claude-private",
    }));
    let config = config::effective(home.path(), cwd(), true, None).expect("gateway config");
    assert_eq!(config["provider"], ANTHROPIC);
    assert_eq!(config["model"], "gw-claude-private");
    assert_eq!(config["api_base"], "https://gateway.example");
    assert_eq!(config["api_key_env"], "GW_KEY");
    assert_eq!(config["auth"], "api_key");
    assert_eq!(config["accounts"], json!({"gw-": "team-a"}));
    assert_eq!(config["gateway"], gateway());
    assert_eq!(config["connection_id"], "current");
    assert_eq!(config["context_window"], Value::Null);
    assert_eq!(config["max_turns"], Value::Null);
    assert_eq!(config["reasoning_summary"], "auto");
    assert_eq!(config["progress_updates"], true);

    let home = profile(json!({
        "gateway": gateway(),
        "model": "gemini-4-neon",
    }));
    let config = config::effective(home.path(), cwd(), true, None).expect("gemini route");
    assert_eq!(config["provider"], CHAT);
    assert_eq!(config["api_base"], "https://gateway.example/v1");
    assert_eq!(config["context_window"], 1_048_576);

    let home = profile(json!({
        "gateway": gateway(),
        "model": "settings-model",
    }));
    let overrides = object(json!({"provider": CHAT, "model": "local"}));
    let config =
        config::effective(home.path(), cwd(), false, Some(&overrides)).expect("provider switch");
    assert_eq!(config["gateway"], Value::Null);
    assert_eq!(config["provider"], CHAT);
    assert_eq!(config["model"], "local");
    assert_eq!(config["api_key_env"], "OPENAI_API_KEY");
    assert!(!config.contains_key("api_base"));
    assert!(!config.contains_key("max_turns"));
    assert!(!config.contains_key("reasoning_summary"));
    assert!(!config.contains_key("progress_updates"));

    let home = profile(json!({}));
    let config = config::effective(home.path(), cwd(), true, None).expect("interactive config");
    assert_eq!(config["max_turns"], Value::Null);
    assert_eq!(config["reasoning_summary"], "auto");
    assert_eq!(config["progress_updates"], true);
    let home = profile(json!({"progress_updates": false}));
    let config = config::effective(home.path(), cwd(), true, None).expect("explicit false");
    assert_eq!(config["progress_updates"], false);
}

#[test]
fn provider_presets_and_switches_filter_foreign_provider_settings() {
    let provider = |name: &str| {
        *config::PROVIDERS
            .iter()
            .find(|provider| provider.name == name)
            .expect("known provider")
    };
    assert_eq!(provider(RESPONSES).default_model, Some("gpt-6.1-sol"));
    assert_eq!(provider(RESPONSES).api_base, "https://api.openai.com/v1");
    assert_eq!(provider(RESPONSES).api_key_env, "OPENAI_API_KEY");
    assert_eq!(provider(CHAT).default_model, None);
    assert_eq!(provider(CHAT).api_base, "");
    assert_eq!(provider(ANTHROPIC).default_model, Some("claude-opus-5-5"));
    assert_eq!(provider(ANTHROPIC).api_base, "https://api.anthropic.com");
    assert_eq!(provider(ANTHROPIC).api_key_env, "ANTHROPIC_API_KEY");
    assert_eq!(provider("copilot").default_model, Some("auto"));

    let home = profile(json!({"provider": RESPONSES}));
    let config = config::effective(home.path(), cwd(), false, None).expect("responses preset");
    assert_eq!(config["model"], "gpt-6.1-sol");
    assert_eq!(config["api_base"], "https://api.openai.com/v1");
    assert_eq!(config["context_window"], 500_000);
    let home = profile(json!({"provider": "copilot"}));
    let config = config::effective(home.path(), cwd(), false, None).expect("copilot preset");
    assert_eq!(config["model"], "auto");
    assert_eq!(config["api_base"], "https://api.githubcopilot.com");
    assert_eq!(config["api_key_env"], "COPILOT_GITHUB_TOKEN");
    let home = profile(json!({"provider": CHAT}));
    let config = config::effective(home.path(), cwd(), false, None).expect("chat preset");
    assert_eq!(config["model"], Value::Null);
    assert!(!config.contains_key("api_base"));
    assert_eq!(config["context_window"], Value::Null);

    let home = profile(json!({
        "provider": CHAT,
        "model": "settings-model",
        "api_base": "http://127.0.0.1:9000/v1",
        "auth": "none",
        "api_key_env": "LOCAL_KEY",
        "max_output_tokens": 800,
        "bash_timeout_s": 39,
        "reasoning_effort": "low",
    }));
    let config = config::effective(home.path(), cwd(), false, None).expect("matching provider");
    assert_eq!(config["provider"], CHAT);
    assert_eq!(config["model"], "settings-model");
    assert_eq!(config["api_base"], "http://127.0.0.1:9000/v1");
    assert_eq!(config["auth"], "none");
    assert_eq!(config["api_key_env"], "LOCAL_KEY");
    assert_eq!(config["max_output_tokens"], 800);
    assert_eq!(config["bash_timeout_s"], 39);
    assert_eq!(config["reasoning_effort"], "low");

    let overrides = object(json!({"provider": ANTHROPIC}));
    let config =
        config::effective(home.path(), cwd(), true, Some(&overrides)).expect("provider switch");
    assert_eq!(config["provider"], ANTHROPIC);
    assert_eq!(config["model"], "claude-opus-5-5");
    assert_eq!(config["api_base"], "https://api.anthropic.com");
    assert_eq!(config["api_key_env"], "ANTHROPIC_API_KEY");
    assert_eq!(config["auth"], "auto");
    assert!(!config.contains_key("max_output_tokens"));
    assert_eq!(config["bash_timeout_s"], 39);
    assert_eq!(config["reasoning_effort"], "low");
    assert_eq!(config["model_defaults"]["max_output_tokens"], Value::Null);
    assert_eq!(config["context_window"], 1_000_000);

    let home = profile(json!({"provider": "typo"}));
    let error = config::effective(home.path(), cwd(), false, None).expect_err("unknown provider");
    assert!(
        matches!(error, config::Error::UnknownProvider(_)),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "unknown provider 'typo'; choose one of openai-responses, openai-chat, anthropic, copilot"
    );
    let home = profile(json!({}));
    let overrides = object(json!({"provider": 7}));
    let error =
        config::effective(home.path(), cwd(), false, Some(&overrides)).expect_err("bad provider");
    assert_eq!(
        error.to_string(),
        "unknown provider 7; choose one of openai-responses, openai-chat, anthropic, copilot"
    );
}

#[test]
fn model_options_override_connection_defaults_by_model() {
    let home = profile(json!({
        "provider": CHAT,
        "model": "base",
        "api_base": "http://127.0.0.1:9000/v1",
        "auth": "none",
        "max_output_tokens": 800,
        "reasoning_effort": "low",
        "service_tier": "priority",
        "model_options": {
            "base": {
                "context_window": 32000,
                "max_output_tokens": 300,
                "request_extra": {"temperature": 0.2},
                "service_tier": null,
            },
            "large": {"context_window": 200000, "reasoning_effort": "high"},
            "no-window": {"context_window": null, "max_output_tokens": 500},
        },
    }));

    let config = config::effective(home.path(), cwd(), true, None).expect("base model");
    assert_eq!(config["context_window"], 32_000);
    assert_eq!(config["max_output_tokens"], 300);
    assert_eq!(config["request_extra"], json!({"temperature": 0.2}));
    assert_eq!(config["service_tier"], "priority");
    assert_eq!(config["reasoning_effort"], "low");
    assert_eq!(config["model_defaults"]["context_window"], Value::Null);
    assert_eq!(config["model_defaults"]["max_output_tokens"], 800);
    assert_eq!(config["model_defaults"]["reasoning_effort"], "low");
    assert_eq!(config["model_defaults"]["service_tier"], "priority");

    let overrides = object(json!({"model": "large"}));
    let config =
        config::effective(home.path(), cwd(), true, Some(&overrides)).expect("large model");
    assert_eq!(config["context_window"], 200_000);
    assert_eq!(config["max_output_tokens"], 800);
    assert_eq!(config["request_extra"], Value::Null);
    assert_eq!(config["service_tier"], "priority");
    assert_eq!(config["reasoning_effort"], "high");
    assert_eq!(config["model_defaults"]["context_window"], Value::Null);

    let overrides = object(json!({"model": "large", "context_window": 20000}));
    let config = config::effective(home.path(), cwd(), true, Some(&overrides)).expect("override");
    assert_eq!(config["context_window"], 20_000);
    assert_eq!(config["model_defaults"]["context_window"], 20_000);

    let overrides = object(json!({"model": "no-window"}));
    let config =
        config::effective(home.path(), cwd(), true, Some(&overrides)).expect("null window");
    assert_eq!(config["context_window"], Value::Null);
    assert_eq!(config["max_output_tokens"], 500);

    let changes = config::model_changes(home.path(), &config, "gpt-6-astra");
    assert_eq!(changes["context_window"], 272_000);
    assert_eq!(changes["max_output_tokens"], 800);
    assert_eq!(changes["reasoning_effort"], "low");
    assert_eq!(changes["service_tier"], "priority");
}

#[test]
fn context_window_prefers_the_cache_then_the_table_then_the_bundle() {
    let home = profile(json!({}));
    assert_eq!(
        config::context_window(home.path(), "gpt-6-astra"),
        Some(272_000)
    );
    assert_eq!(
        config::context_window(home.path(), "vendor/gpt-6.1-sol"),
        Some(500_000)
    );
    assert_eq!(config::context_window(home.path(), "unknown-model"), None);

    fs::write(
        home.path().join("models.json"),
        br#"{"models": {
            "gpt-6-astra": {"context_window": 123456},
            "catalog-model": {"context_window": 42000},
            "bad": {"context_window": -1},
            "secret": {"context_window": 9000, "pricing": {"input": 1}}
        }}"#,
    )
    .expect("models cache");
    assert_eq!(
        config::context_window(home.path(), "gpt-6-astra"),
        Some(123_456)
    );
    assert_eq!(
        config::context_window(home.path(), "catalog-model"),
        Some(42_000)
    );
    assert_eq!(config::context_window(home.path(), "bad"), None);

    let overrides = object(json!({"model": "catalog-model"}));
    let config =
        config::effective(home.path(), cwd(), true, Some(&overrides)).expect("cache model");
    assert_eq!(config["context_window"], 42_000);
    assert_eq!(
        config["model_defaults"]["context_window"],
        Value::Null,
        "the cache supplies the window, not the connection default"
    );

    let home = profile(json!({"model": "gemini-2.5-flash-lite"}));
    assert_eq!(
        config::context_window(home.path(), "gemini-2.5-flash-lite"),
        Some(1_048_576),
        "the bundled metadata is the last source"
    );
    assert_eq!(
        config::effective(home.path(), cwd(), false, None).expect("bundled window")["context_window"],
        1_048_576
    );
}

#[test]
fn legacy_configured_profile_builds_an_effective_config_offline() {
    let home = tempfile::tempdir().expect("legacy profile");
    fs::write(home.path().join("config.json"), LEGACY_CONFIG).expect("legacy settings");
    let config = config::effective(home.path(), cwd(), true, None).expect("legacy config");

    assert_eq!(config["provider"], RESPONSES);
    assert_eq!(config["model"], "fixture-model");
    assert_eq!(config["api_base"], "http://127.0.0.1:18080");
    assert_eq!(config["api_key_env"], "OPENAI_API_KEY");
    assert_eq!(config["auth"], "auto");
    assert_eq!(config["connection_id"], "fixture-connection");
    assert_eq!(config["gateway"], Value::Null);
    assert_eq!(config["reasoning_effort"], "high");
    assert_eq!(config["context_window"], Value::Null);
    assert_eq!(config["model_defaults"]["reasoning_effort"], "high");
    assert_eq!(config["workdir"], "/work/demo");
    for key in [
        "theme",
        "legacy_unknown_setting",
        "future_flag",
        "connections",
    ] {
        assert!(!config.contains_key(key), "{key} is not a session setting");
    }

    let names = fs::read_dir(home.path())
        .expect("profile")
        .map(|entry| entry.expect("entry").file_name())
        .collect::<Vec<_>>();
    assert_eq!(names, [std::ffi::OsString::from("config.json")]);
}
