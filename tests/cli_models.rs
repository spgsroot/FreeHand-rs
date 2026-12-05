//! The native `freehand models` command against isolated profiles: a localhost model list, honest
//! credential errors, and a models.dev catalog sync into the private models.json. No real service
//! is reached.

#[path = "support/json_server.rs"]
mod json_server;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use json_server::JsonServer;
use serde_json::{Value, json};

fn command(home: &Path, cwd: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_freehand"));
    command
        .env_clear()
        .env("FREEHAND_HOME", home)
        .current_dir(cwd)
        .args(args);
    command
}

fn run(home: &Path, cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = command(home, cwd, args);
    for (name, value) in envs {
        command.env(name, value);
    }
    command.output().expect("spawn the CLI")
}

fn home(settings: Value) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("config.json"), settings.to_string()).unwrap();
    home
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn models_lists_the_configured_provider_with_its_key() {
    let server = JsonServer::start(json!({"data": [{"id": "alpha"}, {"id": "beta"}]}));
    let home = home(json!({
        "provider": "openai-responses",
        "api_base": format!("{}/v1", server.url()),
        "auth": "api_key",
        "api_key_env": "FIXTURE_MODEL_KEY",
    }));
    let cwd = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["models"],
        &[("FIXTURE_MODEL_KEY", "sk-model-key")],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "alpha\nbeta\n");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/models");
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer sk-model-key")
    );
}

#[test]
fn models_rejects_an_invalid_ca_bundle_before_sending_credentials() {
    let server = JsonServer::start(json!({"data": [{"id": "fixture-model"}]}));
    let home = home(json!({
        "provider": "openai-chat",
        "api_base": format!("{}/v1", server.url()),
        "auth": "api_key",
        "api_key_env": "FIXTURE_MODEL_KEY",
    }));
    let cwd = tempfile::tempdir().unwrap();
    let pem = cwd.path().join("invalid.pem");
    fs::write(&pem, "not a certificate bundle\n").unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["models"],
        &[
            ("SSL_CERT_FILE", pem.to_str().unwrap()),
            ("FIXTURE_MODEL_KEY", "sk-model-key"),
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("SSL_CERT_FILE"),
        "{}",
        stderr(&output)
    );
    assert!(server.requests().is_empty());
}

#[test]
fn models_never_sends_the_saved_plan_token_to_a_custom_address() {
    let server = JsonServer::start(json!({"data": [{"id": "local-model"}]}));
    let base = format!("{}/v1", server.url());
    let settings =
        |mode: &str| json!({"provider": "openai-responses", "api_base": base, "auth": mode});
    let home = home(settings("auto"));
    fs::write(home.path().join("auth.json"), json!({
        "active": "fixture", "accounts": {"fixture": {
            "access_token": "fixture-plan-token", "refresh_token": "fixture-refresh", "expires_at": 4_000_000_000u64,
        }},
    }).to_string()).unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let listed = run(home.path(), cwd.path(), &["models"], &[]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    assert_eq!(stdout(&listed), "local-model\n");
    assert_eq!(server.requests()[0].authorization, None);

    fs::write(
        home.path().join("config.json"),
        settings("chatgpt").to_string(),
    )
    .unwrap();
    let refused = run(home.path(), cwd.path(), &["models"], &[]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(stderr(&refused).contains("requires the default OpenAI Responses address"));
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn models_honours_the_provider_flag_and_prints_display_names() {
    let server = JsonServer::start(json!({
        "models": [
            {"slug": "plan-a", "display_name": "Plan A", "visibility": "list"},
            {"slug": "plan-hidden", "visibility": "hide"}
        ]
    }));
    let home = home(json!({
        "provider": "openai-chat",
        "api_base": format!("{}/v1", server.url()),
        "auth": "api_key",
        "api_key_env": "CHAT_KEY",
    }));
    let cwd = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["models", "--provider", "openai-chat"],
        &[("CHAT_KEY", "sk-chat-key")],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "plan-a  (Plan A)\n");
    assert_eq!(server.requests()[0].path, "/v1/models");
}

#[test]
fn models_reports_missing_credentials_and_copilot_honestly() {
    let home = home(json!({}));
    let cwd = tempfile::tempdir().unwrap();
    let missing = run(home.path(), cwd.path(), &["models"], &[]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        stderr(&missing).contains("Not signed in"),
        "{}",
        stderr(&missing)
    );

    let anthropic = run(
        home.path(),
        cwd.path(),
        &["models", "--provider", "anthropic"],
        &[],
    );
    assert_eq!(anthropic.status.code(), Some(1));
    assert!(
        stderr(&anthropic).contains("No Anthropic API key"),
        "{}",
        stderr(&anthropic)
    );

    let copilot = run(
        home.path(),
        cwd.path(),
        &["models", "--provider", "copilot"],
        &[],
    );
    assert_eq!(copilot.status.code(), Some(1));
    assert!(
        stderr(&copilot).contains("GitHub Copilot runtime"),
        "{}",
        stderr(&copilot)
    );
}

#[test]
fn models_maps_a_missing_endpoint_to_a_safe_message() {
    let server = JsonServer::start_status(404, json!({"error": "backend secret text"}));
    let home = home(json!({
        "provider": "openai-responses",
        "api_base": format!("{}/v1", server.url()),
        "auth": "api_key",
        "api_key_env": "FIXTURE_MODEL_KEY",
    }));
    let cwd = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["models"],
        &[("FIXTURE_MODEL_KEY", "sk-model-key")],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("Model list endpoint not found or unsupported (HTTP 404)"),
        "{}",
        stderr(&output)
    );
    assert!(
        !stderr(&output).contains("backend secret text"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn sync_writes_capabilities_and_prices_to_the_private_cache() {
    let catalog = json!({
        "alpha": {"models": {
            "vendor/model-a": {
                "name": "Model A",
                "limit": {"context": 200000, "output": 64000},
                "modalities": {"input": ["text", "image"]},
                "reasoning": true,
                "cost": {"input": 3.0, "output": 15.0, "cache_read": 0.3}
            },
            "only-alpha": {
                "limit": {"context": 1000},
                "modalities": {"input": ["text"]}
            }
        }},
        "beta": {"models": {
            "vendor/model-a": {
                "name": "Model A (beta)",
                "limit": {"context": 100000, "output": 32000},
                "modalities": {"input": ["text"]},
                "reasoning": false,
                "cost": {"input": 1.0, "output": 5.0}
            }
        }}
    });
    let server = JsonServer::start(catalog);
    let home = home(json!({}));
    fs::write(
        home.path().join("models.json"),
        json!({"fetched": 1, "models": {
            "known-model": {"display_name": "Known", "context_window": 4096}
        }})
        .to_string(),
    )
    .unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["models", "--sync", "--catalog-url", server.url()],
        &[],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let path = home.path().join("models.json");
    assert!(
        stdout(&output).contains(&format!("Synced 3 model entries into {}.", path.display())),
        "{}",
        stdout(&output)
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let cache: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(cache["fetched"].as_f64().unwrap() > 1.0);
    assert_eq!(cache["catalog_synced"], cache["fetched"]);
    let models = cache["models"].as_object().unwrap();
    assert_eq!(models["known-model"]["display_name"], "Known");
    for name in ["vendor/model-a", "model-a"] {
        let model = &models[name];
        assert_eq!(model["context_window"], 100000, "{name}");
        assert_eq!(model["max_output_tokens"], 32000, "{name}");
        assert_eq!(model["input_modalities"], json!(["text"]), "{name}");
        assert_eq!(model["reasoning"], false, "{name}");
        assert_eq!(model["display_name"], "Model A (beta)", "{name}");
        assert!(
            (model["pricing"]["input"].as_f64().unwrap() - 1.0e-6).abs() < 1.0e-12,
            "{name}"
        );
        assert!(
            (model["pricing"]["output"].as_f64().unwrap() - 5.0e-6).abs() < 1.0e-12,
            "{name}"
        );
        assert!(
            (model["pricing"]["cached_input"].as_f64().unwrap() - 0.0).abs() < 1.0e-12,
            "{name}"
        );
    }
    let only = &models["only-alpha"];
    assert_eq!(only["context_window"], 1000);
    assert_eq!(only["input_modalities"], json!(["text"]));
    assert!(only.get("max_output_tokens").is_none());
    assert!(only.get("reasoning").is_none());
}

#[test]
fn sync_respects_a_disabled_setting_and_catalog_url_override() {
    let server = JsonServer::start(json!({
        "alpha": {"models": {"alpha-one": {"limit": {"context": 4096}}}}
    }));
    let home = home(json!({"model_catalog_url": null}));
    let cwd = tempfile::tempdir().unwrap();
    let disabled = run(home.path(), cwd.path(), &["models", "--sync"], &[]);
    assert!(disabled.status.success());
    assert!(stdout(&disabled).contains("Catalog sync is disabled"));
    assert!(!home.path().join("models.json").exists());

    let override_run = run(
        home.path(),
        cwd.path(),
        &["models", "--sync", "--catalog-url", server.url()],
        &[],
    );
    assert!(override_run.status.success(), "{}", stderr(&override_run));
    assert!(stdout(&override_run).contains("Synced 1 model entries"));
    assert!(home.path().join("models.json").exists());
}

#[test]
fn sync_reports_a_catalog_failure_without_the_response_body() {
    let server = JsonServer::start_status(500, json!({"error": "backend secret text"}));
    let home = home(json!({}));
    let cwd = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        cwd.path(),
        &["models", "--sync", "--catalog-url", server.url()],
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    let err = stderr(&output);
    assert!(
        err.contains("Could not sync model catalog: HTTP 500"),
        "{err}"
    );
    assert!(!err.contains("backend secret text"), "{err}");
    assert!(!home.path().join("models.json").exists());
}
