//! `freehand models`: the model list the current credential can use, or a sync of context windows
//! and pricing from a models.dev catalog into the profile's private `models.json`.
//!
//! The live list uses the configured provider, address and key variable exactly as a new session
//! would; a ChatGPT sign-in signs the Responses list. The catalog parser follows the bundled
//! `model-metadata` schema: limits become context/output windows, modalities are intersected,
//! reasoning is kept only when every host reports it, and per-million-token prices are converted.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use freehand::runtime::auth::{self, Model};
use freehand::runtime::config;
use freehand::runtime::providers::copilot;
use freehand::runtime::tls;
use freehand::storage::auth::Store;
use freehand::storage::{settings, write_private};
use serde_json::{Map, Value, json};

const DEFAULT_CATALOG_URL: &str = "https://models.dev/api.json";
const CATALOG_TIMEOUT: Duration = Duration::from_secs(15);

/// Every model the credential a new session would use may access, in the service's order.
pub async fn list(home: &Path, cwd: &Path, provider: Option<&str>) -> Result<i32, Box<dyn Error>> {
    let mut overrides = Map::new();
    if let Some(provider) = provider {
        overrides.insert("provider".to_owned(), Value::String(provider.to_owned()));
    }
    let config = config::effective(home, cwd, false, Some(&overrides))?;
    let name = config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES);
    if name == config::COPILOT {
        let listed = tokio::task::spawn_blocking(|| {
            let mut client = copilot::Client::new();
            client.models()
        })
        .await?;
        return match listed {
            Ok(payload) => {
                for model in payload
                    .get("models")
                    .and_then(Value::as_array)
                    .map(|models| models.as_slice())
                    .unwrap_or_default()
                {
                    let slug = model.get("slug").and_then(Value::as_str).unwrap_or("");
                    let name = model.get("name").and_then(Value::as_str).unwrap_or("");
                    if name.is_empty() || name == slug {
                        println!("{slug}");
                    } else {
                        println!("{slug}  ({name})");
                    }
                }
                Ok(0)
            }
            Err(error) => {
                eprintln!("{error}");
                Ok(1)
            }
        };
    }
    let Some(spec) = config::PROVIDERS.iter().find(|spec| spec.name == name) else {
        eprintln!("unknown provider {name}");
        return Ok(1);
    };
    let base = config
        .get("api_base")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if base.is_empty() {
        eprintln!("This provider has no address of its own: set \"api_base\" in config.json.");
        return Ok(1);
    }
    let env = config
        .get("api_key_env")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(spec.api_key_env);
    let mode = config.get("auth").and_then(Value::as_str).unwrap_or("auto");
    if mode == "chatgpt"
        && (name != config::RESPONSES || base.trim_end_matches('/') != auth::DEFAULT_API_BASE)
    {
        eprintln!("ChatGPT sign-in requires the default OpenAI Responses address.");
        return Ok(1);
    }
    let store = Store::new(home);

    let listed = if auth::plan_signs(&config, &store) {
        match auth::access_token(&store, &auth::auth_base(), false, auth::HTTP_TIMEOUT).await {
            Ok(token) => auth::list_models(&base, &token, auth::MODELS_TIMEOUT).await,
            Err(error) => Err(error),
        }
    } else {
        let key = matches!(mode, "auto" | "api_key")
            .then(|| auth::api_key(&store, Some(env)))
            .flatten();
        if key.is_none() && base.trim_end_matches('/') == spec.api_base.trim_end_matches('/') {
            eprintln!(
                "{}",
                crate::credential_problem(home, &config).unwrap_or_else(|| format!("Set {env}."))
            );
            return Ok(1);
        }
        match key {
            Some(key) => auth::list_models(&base, &key, auth::MODELS_TIMEOUT).await,
            None => list_models_public(&base).await,
        }
    };
    match listed {
        Ok(models) => {
            for model in models {
                if model.name == model.slug {
                    println!("{}", model.slug);
                } else {
                    println!("{}  ({})", model.slug, model.name);
                }
            }
            Ok(0)
        }
        Err(error) => {
            eprintln!("{}", honest_error(&error));
            Ok(1)
        }
    }
}

/// Sync context windows, output limits and per-token prices from a models.dev catalog into
/// `<home>/models.json`, keeping every entry the file already has.
pub fn sync(home: &Path, catalog_url: Option<&str>) -> Result<i32, Box<dyn Error>> {
    let settings = settings::load(home);
    let target = match catalog_url.filter(|url| !url.is_empty()) {
        Some(url) => Some(url.to_owned()),
        None => match settings.get("model_catalog_url") {
            None => Some(DEFAULT_CATALOG_URL.to_owned()),
            Some(value) => value
                .as_str()
                .filter(|url| !url.is_empty())
                .map(str::to_owned),
        },
    };
    let Some(target) = target else {
        println!(
            "Catalog sync is disabled (`model_catalog_url` is empty/null) or returned no entries."
        );
        return Ok(0);
    };
    let raw = match fetch_catalog(&target) {
        Ok(raw) => raw,
        Err(message) => {
            eprintln!("Could not sync model catalog: {message}");
            return Ok(1);
        }
    };
    let updates = build_catalog(&raw);
    if updates.is_empty() {
        println!(
            "Catalog sync is disabled (`model_catalog_url` is empty/null) or returned no entries."
        );
        return Ok(0);
    }

    let path = home.join("models.json");
    let mut known = std::fs::read(&path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .and_then(|data| data.get("models").and_then(Value::as_object).cloned())
        .unwrap_or_default();
    for (slug, entry) in &updates {
        let mut merged = known
            .get(slug)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Value::Object(entry) = entry {
            for (key, value) in entry {
                merged.insert(key.clone(), value.clone());
            }
        }
        known.insert(slug.clone(), Value::Object(merged));
    }
    let now = now();
    let document = json!({
        "fetched": now,
        "catalog_synced": now,
        "models": known,
    });
    write_private(&path, &serde_json::to_vec(&document)?)?;
    println!(
        "Synced {} model entries into {}.",
        updates.len(),
        path.display()
    );
    Ok(0)
}

fn fetch_catalog(url: &str) -> Result<Value, String> {
    let client = reqwest::blocking::Client::builder()
        .tls_certs_merge(tls::ca_certificates().map_err(|error| error.to_string())?)
        .timeout(CATALOG_TIMEOUT)
        .build()
        .map_err(|_| "request".to_owned())?;
    let response = client
        .get(url)
        .header("Accept", "application/json")
        .send()
        .map_err(|error| {
            if error.is_timeout() {
                "timeout".to_owned()
            } else {
                "request".to_owned()
            }
        })?;
    let status = response.status().as_u16();
    let bytes = response.bytes().map_err(|_| "invalid JSON".to_owned())?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid JSON".to_owned())
}

/// The catalog's capability groups, followed by names and prices from every host, exactly as
/// `modelmetadata.build` and `sync_catalog` combine them.
fn build_catalog(catalog: &Value) -> Map<String, Value> {
    let Some(providers) = catalog.as_object() else {
        return Map::new();
    };
    let mut groups: BTreeMap<String, Vec<Map<String, Value>>> = BTreeMap::new();
    for provider in providers.values() {
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        for (name, info) in models {
            let Some(info) = info.as_object() else {
                continue;
            };
            let entry = capabilities(info);
            if !entry.is_empty() {
                groups.entry(name.clone()).or_default().push(entry);
            }
        }
    }
    let mut aliases: BTreeMap<String, Vec<Map<String, Value>>> = BTreeMap::new();
    for (name, entries) in &groups {
        let bare = name.rsplit('/').next().unwrap_or_default();
        if !bare.is_empty() && !groups.contains_key(bare) {
            aliases
                .entry(bare.to_owned())
                .or_default()
                .extend(entries.iter().cloned());
        }
    }
    let mut updates: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for (name, entries) in groups.iter().chain(aliases.iter()) {
        updates.insert(name.clone(), merge_capabilities(entries));
    }

    for provider in providers.values() {
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        for (slug, info) in models {
            let Some(info) = info.as_object() else {
                continue;
            };
            let mut entry = Map::new();
            if let Some(name) = info
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
            {
                entry.insert("display_name".to_owned(), Value::String(name.to_owned()));
            }
            if let Some(pricing) = pricing(info) {
                entry.insert("pricing".to_owned(), pricing);
            }
            if entry.is_empty() {
                continue;
            }
            let bare = slug.rsplit('/').next().unwrap_or_default();
            for key in [slug.as_str(), bare] {
                if key.is_empty() {
                    continue;
                }
                let current = updates.entry(key.to_owned()).or_default();
                for (name, value) in &entry {
                    current.insert(name.clone(), value.clone());
                }
            }
        }
    }
    updates
        .into_iter()
        .map(|(name, entry)| (name, Value::Object(entry)))
        .collect()
}

fn capabilities(info: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(limit) = info.get("limit").and_then(Value::as_object) {
        for (key, field) in [
            ("context_window", "context"),
            ("max_output_tokens", "output"),
        ] {
            if let Some(value) = limit.get(field).and_then(limit_value) {
                out.insert(key.to_owned(), json!(value));
            }
        }
    }
    if let Some(input) = info
        .get("modalities")
        .and_then(Value::as_object)
        .and_then(|modalities| modalities.get("input"))
        .and_then(Value::as_array)
    {
        let mut values = BTreeSet::new();
        let mut valid = true;
        for item in input {
            match item.as_str().filter(|value| !value.is_empty()) {
                Some(value) => {
                    values.insert(value.to_owned());
                }
                None => {
                    valid = false;
                    break;
                }
            }
        }
        if valid && !values.is_empty() {
            out.insert(
                "input_modalities".to_owned(),
                Value::Array(values.into_iter().map(Value::String).collect()),
            );
        }
    }
    if let Some(reasoning) = info.get("reasoning").and_then(Value::as_bool) {
        out.insert("reasoning".to_owned(), json!(reasoning));
    }
    out
}

fn merge_capabilities(entries: &[Map<String, Value>]) -> Map<String, Value> {
    let mut out = Map::new();
    for key in ["context_window", "max_output_tokens"] {
        if let Some(value) = entries
            .iter()
            .filter_map(|entry| entry.get(key).and_then(Value::as_i64))
            .min()
        {
            out.insert(key.to_owned(), json!(value));
        }
    }
    let sets: Vec<BTreeSet<String>> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("input_modalities")
                .and_then(Value::as_array)
                .map(|modalities| {
                    modalities
                        .iter()
                        .filter_map(|value| value.as_str().map(str::to_owned))
                        .collect()
                })
        })
        .collect();
    if let Some(first) = sets.first() {
        let mut intersection = first.clone();
        for set in &sets[1..] {
            intersection.retain(|value| set.contains(value));
        }
        out.insert(
            "input_modalities".to_owned(),
            Value::Array(intersection.into_iter().map(Value::String).collect()),
        );
    }
    let reasoning: Vec<bool> = entries
        .iter()
        .filter_map(|entry| entry.get("reasoning").and_then(Value::as_bool))
        .collect();
    if !reasoning.is_empty() {
        out.insert(
            "reasoning".to_owned(),
            json!(reasoning.iter().all(|reasoning| *reasoning)),
        );
    }
    out
}

fn pricing(info: &Map<String, Value>) -> Option<Value> {
    let cost = info.get("cost")?.as_object()?;
    let input = cost.get("input")?.as_f64()?;
    let output = cost.get("output")?.as_f64()?;
    let cached_input = cost
        .get("cache_read")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let cache_write = cost
        .get("cache_write")
        .and_then(Value::as_f64)
        .unwrap_or(input);
    Some(json!({
        "input": input / 1_000_000.0,
        "cached_input": cached_input / 1_000_000.0,
        "cache_write": cache_write / 1_000_000.0,
        "output": output / 1_000_000.0,
    }))
}

fn limit_value(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .filter(|value| *value > 0 && *value <= 100_000_000)
}

/// A public model list for a gateway or local server that needs no key. The two response shapes
/// are the same ones the plan sign-in and an API key return.
async fn list_models_public(api_base: &str) -> Result<Vec<Model>, auth::Error> {
    let url = format!("{}/models", api_base.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .tls_certs_merge(
            tls::ca_certificates().map_err(|error| auth::Error::Auth(error.to_string()))?,
        )
        .timeout(auth::MODELS_TIMEOUT)
        .build()
        .map_err(|_| auth::Error::Auth("model list failed (request)".to_owned()))?;
    let response = client
        .get(&url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|error| {
            auth::Error::Auth(if error.is_timeout() {
                "model list failed (timeout)".to_owned()
            } else {
                "model list failed (request)".to_owned()
            })
        })?;
    let status = response.status().as_u16();
    let bytes = response
        .bytes()
        .await
        .map_err(|_| auth::Error::Auth("model list failed (request)".to_owned()))?;
    if !(200..300).contains(&status) {
        return Err(auth::Error::Auth(format!(
            "model list failed (HTTP {status})"
        )));
    }
    let data: Value = serde_json::from_slice(&bytes)
        .map_err(|_| auth::Error::Auth("model list failed (invalid JSON)".to_owned()))?;
    let Some(data) = data.as_object() else {
        return Err(auth::Error::Auth(
            "model list failed (invalid JSON)".to_owned(),
        ));
    };
    if let Some(Value::Array(models)) = data.get("models") {
        return Ok(models
            .iter()
            .filter_map(|model| {
                let model = model.as_object()?;
                if model
                    .get("visibility")
                    .is_some_and(|visibility| visibility.as_str() != Some("list"))
                {
                    return None;
                }
                let slug = model
                    .get("slug")
                    .and_then(Value::as_str)
                    .filter(|slug| !slug.is_empty())?;
                let name = model
                    .get("display_name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .unwrap_or(slug);
                Some(Model {
                    slug: slug.to_owned(),
                    name: name.to_owned(),
                })
            })
            .collect());
    }
    Ok(data
        .get("data")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.as_object()?.get("id")?.as_str()?;
                    Some(Model {
                        slug: id.to_owned(),
                        name: id.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

fn honest_error(error: &auth::Error) -> String {
    match error {
        auth::Error::NeedLogin(_) => {
            "Credentials are unavailable. Check the key variable or sign in again.".to_owned()
        }
        auth::Error::Storage(error) => format!("Could not load models: {error}"),
        auth::Error::Io(_) => unsupported(),
        auth::Error::Auth(message) => {
            if message.starts_with("SSL_CERT_FILE ") {
                return message.to_owned();
            }
            if let Some(status) = http_status(message) {
                return match status {
                    401 => "Authentication failed (HTTP 401). Check the API key or sign in again."
                        .to_owned(),
                    403 => {
                        "Access denied (HTTP 403). Check this credential's permissions.".to_owned()
                    }
                    404 | 405 => format!(
                        "Model list endpoint not found or unsupported (HTTP {status}). Check the address; a \
                         model ID can still be entered manually."
                    ),
                    408 | 504 => "Connection check timed out. Try again later.".to_owned(),
                    other => {
                        format!(
                            "The service could not list models (HTTP {other}). Try again later."
                        )
                    }
                };
            }
            if message.contains("timeout") {
                "Connection check timed out. Try again later.".to_owned()
            } else if message.contains("request") {
                "Could not reach the service. Check the address, network and TLS certificates."
                    .to_owned()
            } else {
                unsupported()
            }
        }
    }
}

fn http_status(message: &str) -> Option<u16> {
    message
        .split_once("(HTTP ")?
        .1
        .split(')')
        .next()?
        .parse()
        .ok()
}

fn unsupported() -> String {
    "Could not load models. This service may not support model discovery; a model ID can still be \
     entered manually."
        .to_owned()
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
