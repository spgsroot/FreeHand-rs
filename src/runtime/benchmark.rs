use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use super::Cancel;
use super::auth;
use super::config;
use super::responses_turn::{self, CompactionEvent, Event, Outcome, Turn, Usage};
use crate::storage::{session_lock, transcript, write_private};

/// The Harbor container entry: run a staged session using its task, prompt and provider configuration.
pub async fn run(session: &Path, cancel: &Cancel) -> Result<(), Box<dyn std::error::Error>> {
    let state_dir = session.join(".state");
    let log_dir = session.join("log");
    let _lock = session_lock::acquire(&state_dir)?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&log_dir)?;
    let mut defaults = config::defaults();
    defaults.insert("stream".into(), Value::Bool(false));
    defaults.insert("prompt_cache_key".into(), Value::Bool(false));
    let config = config::merge(&fs::read(session.join("config.json"))?, defaults)?;
    let provider = responses_turn::Provider::from_config(&config)?;
    let key_env = config
        .get("api_key_env")
        .and_then(Value::as_str)
        .unwrap_or("OPENAI_API_KEY");
    let api_key = std::env::var(key_env).ok().filter(|key| !key.is_empty());
    let rates = config.get("pricing_per_token").and_then(Value::as_object);
    let meta_path = state_dir.join("meta.json");
    let mut meta: Map<String, Value> = match fs::read(&meta_path) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(err) => return Err(err.into()),
    };
    meta.entry("t0").or_insert_with(|| json!(now()));
    meta.insert("status".into(), json!("running"));
    meta.insert("finish_summary".into(), Value::Null);
    meta.insert("version".into(), json!(env!("CARGO_PKG_VERSION")));
    let auth = if provider == responses_turn::Provider::Copilot {
        "copilot"
    } else if api_key.is_some() {
        "api_key"
    } else {
        "none"
    };
    meta.insert("auth".into(), json!(auth));
    meta.entry("throttle_waits").or_insert(json!(0));
    meta.entry("throttle_wait_s").or_insert(json!(0.0));
    let start_turn = integer(&meta, "turn");
    let mut journal = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(log_dir.join("journal.jsonl"))?;
    if !session.join("transcript.json").try_exists()? {
        let task = match fs::read_to_string(session.join("task.md")) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => "No task given.".to_owned(),
            Err(err) => return Err(err.into()),
        };
        let item = provider.user_text(&task);
        let fingerprint = transcript::save(session, &[item], true)?;
        meta.insert("transcript_sha".into(), json!(fingerprint.sha256));
    }
    persist(&meta_path, &mut meta)?;
    let home = crate::storage::home()?;
    let auth_base = auth::auth_base();
    let report = responses_turn::run_turn(
        Turn {
            session,
            config: &config,
            start_turn,
            api_key: api_key.as_deref(),
            home: &home,
            auth_base: &auth_base,
            steering: None,
            hooks: None,
        },
        cancel,
        |event| {
            let (kind, fields) = match event {
                Event::ModelCall { turn } => {
                    meta.insert("turn".into(), json!(turn));
                    return Ok(());
                }
                Event::Usage { usage, latency, .. } => {
                    let cost = account(&mut meta, usage, rates);
                    let latency = latency.as_secs_f64();
                    let total = number(&meta, "model_latency_s") + latency;
                    meta.insert("model_latency_s".into(), json!(rounded(total, 10.0)));
                    persist(&meta_path, &mut meta)?;
                    ("model_call", json!({"request_model": config.get("model"), "input_tokens": usage.input_tokens,
                        "cached_tokens": usage.cached_tokens, "cache_write_tokens": usage.cache_write_tokens,
                        "output_tokens": usage.output_tokens, "reasoning_tokens": usage.reasoning_tokens,
                        "cost_usd": cost, "latency_s": rounded(latency, 10.0)}))
                }
                Event::Reply { text, .. } => ("assistant", json!({"text": text})),
                retry @ Event::Retry { status, wait, .. } => {
                    if matches!(status, Some(429) | Some(500..=599)) {
                        let waits = integer(&meta, "throttle_waits") + 1;
                        meta.insert("throttle_waits".into(), json!(waits));
                        let total = number(&meta, "throttle_wait_s") + wait.as_secs_f64();
                        meta.insert("throttle_wait_s".into(), json!(rounded(total, 10.0)));
                        persist(&meta_path, &mut meta)?;
                    }
                    ("retry", retry.retry_fields().expect("retry fields"))
                }
                Event::Compaction { turn, event } => {
                    meta.insert("turn".into(), json!(turn));
                    match event {
                        CompactionEvent::Usage { usage, latency } => {
                            let cost = account(&mut meta, usage, rates);
                            let latency = latency.as_secs_f64();
                            let total = number(&meta, "model_latency_s") + latency;
                            meta.insert("model_latency_s".into(), json!(rounded(total, 10.0)));
                            persist(&meta_path, &mut meta)?;
                            (
                                "model_call",
                                json!({"purpose": "compaction",
                                    "request_model": config.get("model"),
                                    "input_tokens": usage.input_tokens,
                                    "cached_tokens": usage.cached_tokens,
                                    "cache_write_tokens": usage.cache_write_tokens,
                                    "output_tokens": usage.output_tokens,
                                    "reasoning_tokens": usage.reasoning_tokens,
                                    "cost_usd": cost,
                                    "latency_s": rounded(latency, 10.0)}),
                            )
                        }
                        observation => observation.fields().expect("summary usage is handled above"),
                    }
                }
                Event::ToolCall { name, arguments, .. } => {
                    let count = integer(&meta, "tool_calls") + 1;
                    meta.insert("tool_calls".into(), json!(count));
                    ("tool_call", json!({"tool": name, "args": arguments.to_string()}))
                }
                Event::ToolResult { output: responses_turn::ToolOutput::Bash(run), .. } => ("tool_result", json!({
                    "tool": "bash", "exit_code": run.exit_code, "killed": run.killed,
                    "duration_s": rounded(run.duration_s, 10.0), "chars": run.chars,
                    "output": run.output_path.to_string_lossy(),
                })),
                Event::ToolResult { .. } => return Ok(()),
                Event::Auth { kind } => {
                    meta.insert("auth".into(), json!(kind));
                    return Ok(());
                }
                Event::TransportFallback { detail } => {
                    ("transport_fallback", json!({"detail": detail}))
                }
                Event::Steered { texts, .. } => ("steered", json!({"texts": texts})),
                Event::Refusal { category } => ("refusal", json!({"category": category})),
                Event::TranscriptSaved { sha256 } => {
                    meta.insert("transcript_sha".into(), json!(sha256));
                    return Ok(());
                }
            };
            append(&mut journal, integer(&meta, "turn"), kind, fields)
        },
    ).await;
    let mut failure = None;
    let (status, summary) = match report.map(|report| report.outcome) {
        Ok(Outcome::Done { reply }) => ("done", reply),
        Ok(Outcome::Refused { message, .. }) => ("stopped_refusal", message),
        Ok(Outcome::Cancelled) => {
            let reason = "interrupted by the user";
            failure = Some(io::Error::new(io::ErrorKind::Interrupted, reason));
            ("interrupted", reason.to_owned())
        }
        Ok(Outcome::StoppedMaxTurns { limit }) => {
            ("stopped_max_turns", format!("max_turns={limit} reached"))
        }
        Err(error) => {
            let summary = error.to_string();
            let summary = match api_key.as_deref() {
                Some(key) if summary.contains(key) => summary.replace(key, "[redacted]"),
                _ => summary,
            };
            failure = Some(io::Error::other(summary.clone()));
            (error.status(), summary)
        }
    };
    let result = format!("# {status}\n\n{summary}\n");
    write_private(&log_dir.join("result.md"), result.as_bytes())?;
    let summary_prefix = summary
        .char_indices()
        .nth(2000)
        .map_or(summary.as_str(), |(end, _)| &summary[..end]);
    append(
        &mut journal,
        integer(&meta, "turn"),
        "finish",
        json!({"status": status, "summary": summary_prefix}),
    )?;
    meta.insert("status".into(), json!(status));
    meta.insert("finish_summary".into(), json!(summary));
    persist(&meta_path, &mut meta)?;
    failure.map_or(Ok(()), |error| Err(error.into()))
}

fn account(
    meta: &mut Map<String, Value>,
    usage: Usage,
    rates: Option<&Map<String, Value>>,
) -> Option<f64> {
    for (key, n) in [
        ("model_calls", 1),
        ("input_tokens", usage.input_tokens),
        ("cached_tokens", usage.cached_tokens),
        ("cache_write_tokens", usage.cache_write_tokens),
        ("output_tokens", usage.output_tokens),
        ("reasoning_tokens", usage.reasoning_tokens),
    ] {
        let total = integer(meta, key).saturating_add(n);
        meta.insert(key.into(), json!(total));
    }
    meta.insert("last_context_tokens".into(), json!(usage.input_tokens));
    let Some(rates) = rates else {
        meta.insert("cost_known".into(), json!(false));
        meta.entry("cost_usd").or_insert(json!(0.0));
        return None;
    };
    let uncached = usage
        .input_tokens
        .saturating_sub(usage.cached_tokens)
        .saturating_sub(usage.cache_write_tokens);
    let input = number(rates, "input");
    let write = rates
        .get("cache_write")
        .and_then(Value::as_f64)
        .unwrap_or(input);
    let cost = uncached as f64 * input
        + usage.cached_tokens as f64 * number(rates, "cached_input")
        + usage.cache_write_tokens as f64 * write
        + usage.output_tokens as f64 * number(rates, "output");
    let total = number(meta, "cost_usd") + cost;
    meta.insert("cost_usd".into(), json!(rounded(total, 1_000_000.0)));
    meta.entry("cost_known").or_insert(json!(true));
    Some(rounded(cost, 1_000_000.0))
}

fn integer(map: &Map<String, Value>, key: &str) -> u64 {
    map.get(key).and_then(Value::as_u64).unwrap_or_default()
}
fn number(map: &Map<String, Value>, key: &str) -> f64 {
    map.get(key).and_then(Value::as_f64).unwrap_or_default()
}
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
fn rounded(value: f64, places: f64) -> f64 {
    (value * places).round_ties_even() / places
}

fn persist(path: &Path, meta: &mut Map<String, Value>) -> io::Result<()> {
    meta.insert(
        "elapsed_s".into(),
        json!(rounded(now() - number(meta, "t0"), 10.0)),
    );
    write_private(path, &serde_json::to_vec(meta)?)
}

fn append(journal: &mut File, turn: u64, kind: &str, mut fields: Value) -> io::Result<()> {
    fields["kind"] = json!(kind);
    fields["turn"] = json!(turn);
    fields["ts"] = json!(rounded(now(), 1000.0));
    let mut line = serde_json::to_vec(&fields)?;
    line.push(b'\n');
    journal.write_all(&line)
}
