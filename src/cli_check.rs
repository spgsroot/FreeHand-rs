//! `freehand check`: a live credential and loop check for a provider. Ported from `cmd_check`.
//!
//! The check lists models when the service allows it, then runs one tiny native turn in a
//! temporary session: the model is asked to call bash, the tool writes/reads a fixture token, a
//! second model call carries the result back, and the reply ends the turn. A failure is reported
//! with the API key redacted. No permanent session or real profile file is written.

use std::error::Error;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use freehand::runtime::auth;
use freehand::runtime::config;
use freehand::runtime::providers::copilot;
use freehand::runtime::responses_turn::{self, CredentialKind, Event, Outcome, Turn};
use freehand::storage::auth::Store;
use freehand::storage::session_start;
use freehand::storage::{context, project::Project, settings, transcript};
use serde_json::{Map, Value, json};

const CHECK_MODEL: &str = "gpt-6.1-sol";
const CHECK_TASK: &str = "This is a connectivity check of the Freehand harness. Call the bash tool with command \
                          'echo freehand-check && cat check_token.txt' right now, then reply with its output.";

pub struct Args {
    pub service: Option<String>,
    pub provider: Option<String>,
    pub api_base: Option<String>,
    pub api_key_env: Option<String>,
    pub model: Option<String>,
    pub effort: String,
}

/// Run the temporary check session and report each part. Returns 0 only when every checked part
/// and the agent run passed.
pub async fn check(
    home: &Path,
    cwd: &Path,
    args: Args,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Box<dyn Error>> {
    let service = args
        .service
        .as_deref()
        .and_then(|id| config::SERVICES.iter().find(|service| service.id == id));
    let mut overrides = Map::new();
    for (key, value) in [
        (
            "provider",
            args.provider
                .as_deref()
                .or_else(|| service.map(|service| service.provider)),
        ),
        (
            "api_base",
            args.api_base
                .as_deref()
                .or_else(|| service.and_then(|service| service.api_base)),
        ),
        (
            "api_key_env",
            args.api_key_env
                .as_deref()
                .or_else(|| service.map(|service| service.api_key_env)),
        ),
        (
            "model",
            args.model
                .as_deref()
                .or_else(|| service.and_then(|service| service.model)),
        ),
    ] {
        if let Some(value) = value {
            overrides.insert(key.to_owned(), json!(value));
        }
    }
    let mut config = config::effective(home, cwd, false, Some(&overrides))?;
    let provider = config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES)
        .to_owned();
    let api_base = config
        .get("api_base")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if let Some(problem) = crate::credential_problem(home, &config) {
        writeln!(err, "{problem}")?;
        return Ok(1);
    }
    let caller_key = crate::resolved_key(home, &config);
    let mut ok = true;
    let credential = match responses_turn::credentials(
        &config,
        caller_key.as_deref(),
        home,
        &auth::auth_base(),
        false,
    )
    .await
    {
        Ok(credential) => credential,
        Err(error) => {
            check_row(
                out,
                &mut ok,
                false,
                &format!("credential resolution failed: {error}"),
            )?;
            return Ok(1);
        }
    };
    let mut model = overrides
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut run_key = None;
    match credential.kind {
        CredentialKind::Copilot => {
            writeln!(
                out,
                "Freehand {} check: copilot via the official runtime",
                env!("CARGO_PKG_VERSION")
            )?;
            let mut client = copilot::Client::new().with_home(home);
            match client.models() {
                Ok(value) => {
                    let slugs: Vec<String> = value
                        .get("models")
                        .and_then(Value::as_array)
                        .map(|models| {
                            models
                                .iter()
                                .filter_map(|model| {
                                    model.get("slug").and_then(Value::as_str).map(str::to_owned)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    check_row(
                        out,
                        &mut ok,
                        !slugs.is_empty(),
                        &format!(
                            "{} models listed (sample: {})",
                            slugs.len(),
                            sample(&slugs, 6)
                        ),
                    )?;
                    if model.is_none() {
                        model = slugs.first().cloned();
                    }
                }
                Err(error) => writeln!(out, "  · model list skipped ({error})")?,
            }
            if model.is_none() {
                model = config
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if model.is_none() {
                model = Some("auto".to_owned());
            }
        }
        CredentialKind::ChatGpt => {
            let subject = Store::new(home)
                .load()
                .ok()
                .and_then(|auth| {
                    auth.active_account().ok().flatten().and_then(|account| {
                        account
                            .get("email")
                            .or_else(|| account.get("subject"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                })
                .unwrap_or_else(|| "your account".to_owned());
            writeln!(
                out,
                "Freehand {} check: Sign in with ChatGPT as {subject}",
                env!("CARGO_PKG_VERSION")
            )?;
            writeln!(
                out,
                "  This sends a few small requests on your ChatGPT plan."
            )?;
            let token = credential.token.clone().unwrap_or_default();
            let listed = auth::list_models(&api_base, &token, auth::MODELS_TIMEOUT).await;
            let slugs = model_slugs(&listed);
            check_row(
                out,
                &mut ok,
                !slugs.is_empty(),
                &format!("{} models available: {}", slugs.len(), sample(&slugs, 12)),
            )?;
            if slugs.is_empty() {
                return Ok(1);
            }
            if model.is_none() {
                model = Some(if slugs.iter().any(|slug| slug == CHECK_MODEL) {
                    CHECK_MODEL.to_owned()
                } else {
                    slugs[0].clone()
                });
            }
            config.insert("auth".to_owned(), json!("chatgpt"));
        }
        CredentialKind::ApiKey | CredentialKind::None => {
            run_key = credential.token.clone();
            writeln!(
                out,
                "Freehand {} check: {provider} at {api_base}",
                env!("CARGO_PKG_VERSION")
            )?;
            if !api_base.is_empty() {
                let listed = auth::list_models(
                    &api_base,
                    run_key.as_deref().unwrap_or_default(),
                    auth::MODELS_TIMEOUT,
                )
                .await;
                match listed {
                    Ok(models) => {
                        let slugs = models
                            .iter()
                            .map(|model| model.slug.clone())
                            .collect::<Vec<_>>();
                        check_row(
                            out,
                            &mut ok,
                            !slugs.is_empty(),
                            &format!(
                                "{} models listed (sample: {})",
                                slugs.len(),
                                sample(&slugs, 6)
                            ),
                        )?;
                        if model.is_none() {
                            model = slugs.first().cloned();
                        }
                    }
                    Err(error) => writeln!(out, "  · model list skipped ({error})")?,
                }
            }
            if model.is_none() {
                model = config
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
        }
    }
    let Some(model) = model.filter(|model| !model.is_empty()) else {
        writeln!(
            err,
            "Pass --model MODEL (none configured and model list returned none)."
        )?;
        return Ok(1);
    };
    writeln!(
        out,
        "  model for the run: {model} (reasoning effort {})",
        args.effort
    )?;

    let temp = tempfile::tempdir()?;
    let session = temp.path().join("session");
    let work = temp.path().join("work");
    fs::create_dir_all(&session)?;
    fs::create_dir_all(&work)?;
    fs::write(work.join("check_token.txt"), "ok\n")?;
    fs::write(
        session.join("prompt.md"),
        freehand::runtime::prompt::SYSTEM_PROMPT,
    )?;
    let project = Project::discover(&work).await?;
    let body = context::render_with_trust(home, &project, &settings::load(home), false, false)?;
    let task = format!("{body}{CHECK_TASK}\n");
    fs::write(session.join("task.md"), &task)?;
    config.insert("model".to_owned(), json!(model));
    config.insert("reasoning_effort".to_owned(), json!(args.effort));
    config.insert("max_turns".to_owned(), json!(6));
    config.insert("workdir".to_owned(), json!(work));
    let native_provider = session_start::Provider::from_config(&config)?;
    let item = native_provider.user(&[json!({"type": "input_text", "text": task})]);
    transcript::save(&session, &[item], true)?;

    let cancel = freehand::runtime::Cancel::new();
    let mut model_calls = 0_u64;
    let mut replies = 0_u64;
    let mut tool_output = String::new();
    let result = responses_turn::run_turn(
        Turn {
            session: &session,
            config: &config,
            start_turn: 0,
            api_key: run_key.as_deref(),
            home,
            auth_base: &auth::auth_base(),
            steering: None,
            hooks: None,
        },
        &cancel,
        |event| {
            match event {
                Event::ModelCall { .. } => model_calls += 1,
                Event::Reply { .. } => replies += 1,
                Event::ToolResult { output, .. } => tool_output.push_str(output.text()),
                _ => {}
            }
            Ok(())
        },
    )
    .await;

    let mut run_ok = false;
    match result {
        Ok(report) => {
            let done = matches!(report.outcome, Outcome::Done { .. });
            run_ok = done;
            check_row(
                out,
                &mut ok,
                done,
                &format!(
                    "agent run: status {} after {model_calls} model calls",
                    status(&report.outcome)
                ),
            )?;
            check_row(
                out,
                &mut ok,
                replies > 0,
                &format!("streaming: {replies} replies over {model_calls} calls"),
            )?;
            check_row(
                out,
                &mut ok,
                tool_output.contains("freehand-check"),
                "function tool call (bash) accepted and executed",
            )?;
            check_row(
                out,
                &mut ok,
                done && model_calls >= 2,
                &format!(
                    "multi-turn tool + status round trip accepted ({model_calls} model calls)"
                ),
            )?;
            writeln!(
                out,
                "  tokens: input {} (cached {}), output {}",
                report.usage.input_tokens, report.usage.cached_tokens, report.usage.output_tokens
            )?;
        }
        Err(error) => {
            let mut text = crate::redact(error.to_string(), run_key.as_deref());
            if let Some(token) = credential.token.as_deref() {
                text = crate::redact(text, Some(token));
            }
            check_row(out, &mut ok, false, &format!("agent run: {text}"))?;
        }
    }
    if credential.kind == CredentialKind::ChatGpt {
        writeln!(
            out,
            "  · encrypted reasoning round trip is not checked by the native harness"
        )?;
    }
    writeln!(
        out,
        "{}",
        if ok && run_ok {
            "All checks passed."
        } else {
            "Some checks failed."
        }
    )?;
    Ok(if ok && run_ok { 0 } else { 1 })
}

fn check_row(out: &mut dyn Write, ok: &mut bool, passed: bool, text: &str) -> io::Result<()> {
    *ok = *ok && passed;
    writeln!(out, "  {} {text}", if passed { "✓" } else { "✗" })
}

fn model_slugs(listed: &Result<Vec<auth::Model>, auth::Error>) -> Vec<String> {
    listed
        .as_ref()
        .map(|models| models.iter().map(|model| model.slug.clone()).collect())
        .unwrap_or_default()
}

fn sample(slugs: &[String], limit: usize) -> String {
    if slugs.is_empty() {
        "none".to_owned()
    } else {
        slugs
            .iter()
            .take(limit)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn status(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Done { .. } => "done",
        Outcome::Refused { .. } => "stopped_refusal",
        Outcome::Cancelled => "interrupted",
        Outcome::StoppedMaxTurns { .. } => "stopped_max_turns",
    }
}
