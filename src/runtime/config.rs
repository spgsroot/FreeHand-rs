//! Runtime configuration resolution: the canonical defaults, the validation a session's
//! `config.json` passes, and the effective config a session started from a profile would get.
//!
//! Rust port of `DEFAULT_CONFIG`/`load_config` from `freehand/runtime/agent.py` and
//! `new_config`/`gateway_route`/`model_changes`/`context_window` from `freehand/session.py`.
//! [`effective`] reads the supplied profile through [`crate::storage::settings`] and never writes
//! a session file; wiring belongs to the caller.
//!
//! The defaults are bundled as data so headless and Harbor runs share one inventory. The
//! context-window table and the bundled model metadata are data too; a profile's `models.json`
//! cache is preferred, as in Python.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde_json::{Map, Value};

use crate::runtime::compaction;
use crate::storage::settings;

/// The provider of a session with no provider setting.
pub const RESPONSES: &str = "openai-responses";
/// Chat Completions, for a compatible endpoint named by `api_base`.
pub const CHAT: &str = "openai-chat";
/// Claude through the Messages API.
pub const ANTHROPIC: &str = "anthropic";
/// GitHub Copilot.
pub const COPILOT: &str = "copilot";
/// The model a gateway route or a profile without a model starts from.
pub const DEFAULT_MODEL: &str = "gpt-6.1-sol";

/// A provider's built-in endpoint, key variable and default model (`PROVIDERS` in `providers.py`
/// and `DEFAULT_MODELS` in `session.py`).
#[derive(Debug, Clone, Copy)]
pub struct Provider {
    pub name: &'static str,
    pub api_base: &'static str,
    pub api_key_env: &'static str,
    pub default_model: Option<&'static str>,
}

/// In `providers.py` order, so the unknown-provider message lists the same choices.
pub const PROVIDERS: &[Provider] = &[
    Provider {
        name: RESPONSES,
        api_base: "https://api.openai.com/v1",
        api_key_env: "OPENAI_API_KEY",
        default_model: Some(DEFAULT_MODEL),
    },
    Provider {
        name: CHAT,
        api_base: "",
        api_key_env: "OPENAI_API_KEY",
        default_model: None,
    },
    Provider {
        name: ANTHROPIC,
        api_base: "https://api.anthropic.com",
        api_key_env: "ANTHROPIC_API_KEY",
        default_model: Some("claude-opus-5-5"),
    },
    Provider {
        name: COPILOT,
        api_base: "https://api.githubcopilot.com",
        api_key_env: "COPILOT_GITHUB_TOKEN",
        default_model: Some("auto"),
    },
];

/// A service whose key is saved under the variable its provider reads.
pub struct Service {
    pub id: &'static str,
    pub label: &'static str,
    pub provider: &'static str,
    pub api_key_env: &'static str,
    pub api_base: Option<&'static str>,
    pub model: Option<&'static str>,
}

/// `SESSION.SERVICES` in the Python profile; ChatGPT and the official Copilot runtime are handled
/// apart from these key presets.
pub const SERVICES: &[Service] = &[
    Service {
        id: "openai",
        label: "OpenAI",
        provider: "openai-responses",
        api_key_env: "OPENAI_API_KEY",
        api_base: None,
        model: None,
    },
    Service {
        id: "anthropic",
        label: "Anthropic",
        provider: "anthropic",
        api_key_env: "ANTHROPIC_API_KEY",
        api_base: None,
        model: None,
    },
    Service {
        id: "openrouter",
        label: "OpenRouter",
        provider: "openai-chat",
        api_key_env: "OPENROUTER_API_KEY",
        api_base: Some("https://openrouter.ai/api/v1"),
        model: Some("anthropic/claude-opus-5.5"),
    },
    Service {
        id: "gemini",
        label: "Google Gemini",
        provider: "openai-chat",
        api_key_env: "GEMINI_API_KEY",
        api_base: Some("https://generativelanguage.googleapis.com/v1beta/openai"),
        model: Some("gemini-4-neon"),
    },
    Service {
        id: "deepseek",
        label: "DeepSeek",
        provider: "openai-chat",
        api_key_env: "DEEPSEEK_API_KEY",
        api_base: Some("https://api.deepseek.com/v1"),
        model: Some("deepseek-v4-pro"),
    },
    Service {
        id: "kimi",
        label: "Moonshot Kimi",
        provider: "openai-chat",
        api_key_env: "MOONSHOT_API_KEY",
        api_base: Some("https://api.moonshot.ai/v1"),
        model: Some("kimi-k3.1-pro"),
    },
    Service {
        id: "kimi-cn",
        label: "Moonshot Kimi (CN)",
        provider: "openai-chat",
        api_key_env: "MOONSHOT_API_KEY",
        api_base: Some("https://api.moonshot.cn/v1"),
        model: Some("kimi-k3.1-pro"),
    },
    Service {
        id: "qwen",
        label: "Alibaba Qwen",
        provider: "openai-chat",
        api_key_env: "DASHSCOPE_API_KEY",
        api_base: Some("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
        model: Some("qwen3.8-max"),
    },
    Service {
        id: "qwen-cn",
        label: "Alibaba Qwen (CN)",
        provider: "openai-chat",
        api_key_env: "DASHSCOPE_API_KEY",
        api_base: Some("https://dashscope.aliyuncs.com/compatible-mode/v1"),
        model: Some("qwen3.8-max"),
    },
    Service {
        id: "zai",
        label: "Z.ai GLM",
        provider: "openai-chat",
        api_key_env: "ZAI_API_KEY",
        api_base: Some("https://api.z.ai/api/paas/v4"),
        model: Some("glm-5.3"),
    },
    Service {
        id: "zhipu",
        label: "Zhipu GLM (CN)",
        provider: "openai-chat",
        api_key_env: "ZHIPU_API_KEY",
        api_base: Some("https://open.bigmodel.cn/api/paas/v4"),
        model: Some("glm-5.3"),
    },
    Service {
        id: "minimax",
        label: "MiniMax",
        provider: "openai-chat",
        api_key_env: "MINIMAX_API_KEY",
        api_base: Some("https://api.minimax.io/v1"),
        model: Some("MiniMax-M3"),
    },
    Service {
        id: "minimax-cn",
        label: "MiniMax (CN)",
        provider: "openai-chat",
        api_key_env: "MINIMAX_API_KEY",
        api_base: Some("https://api.minimax.cn/v1"),
        model: Some("MiniMax-M3"),
    },
    Service {
        id: "xai",
        label: "xAI",
        provider: "openai-chat",
        api_key_env: "XAI_API_KEY",
        api_base: Some("https://api.x.ai/v1"),
        model: Some("grok-4.7"),
    },
    Service {
        id: "groq",
        label: "Groq",
        provider: "openai-chat",
        api_key_env: "GROQ_API_KEY",
        api_base: Some("https://api.groq.com/openai/v1"),
        model: Some("openai/gpt-oss-120b"),
    },
    Service {
        id: "mistral",
        label: "Mistral",
        provider: "openai-chat",
        api_key_env: "MISTRAL_API_KEY",
        api_base: Some("https://api.mistral.ai/v1"),
        model: Some("mistral-large-4"),
    },
];

/// Built-in context windows, checked before the bundled metadata (`CONTEXT_WINDOWS` in
/// `session.py`).
const CONTEXT_WINDOWS: &[(&str, i64)] = &[
    ("gpt-6.2-astra", 1_050_000),
    ("gpt-6.2-sol", 1_050_000),
    ("gpt-6.1-terra", 1_050_000),
    ("gpt-6.1-sol", 500_000),
    ("gpt-6-astra", 272_000),
    ("gpt-6-sol", 272_000),
    ("gpt-6-luna", 272_000),
    ("gpt-5.6-sol", 272_000),
    ("gpt-5.6-terra", 272_000),
    ("gpt-5.6-luna", 272_000),
    ("claude-fable-5-2", 1_000_000),
    ("claude-fable-5-1", 1_000_000),
    ("claude-fable-5", 1_000_000),
    ("claude-opus-5-5", 1_000_000),
    ("claude-opus-5", 1_000_000),
    ("claude-opus-4-8", 1_000_000),
    ("claude-opus-4-7", 1_000_000),
    ("claude-opus-4-6", 1_000_000),
    ("claude-sonnet-4-6", 1_000_000),
    ("claude-sonnet-5-5", 1_000_000),
    ("claude-sonnet-5", 1_000_000),
    ("claude-haiku-5-5", 1_000_000),
    ("claude-haiku-4-5", 200_000),
    ("claude-sonnet-4-5", 200_000),
    ("claude-opus-4-5", 200_000),
    ("gemini-4-neon", 1_048_576),
    ("gemini-4-hydrogen", 1_048_576),
    ("gemini-4-carbon", 1_048_576),
    ("gemini-4-argon", 1_048_576),
    ("gemini-3.8-flash", 1_048_576),
    ("gemini-3.1-pro-preview", 1_048_576),
    ("gemini-2.5-pro", 1_048_576),
    ("gemini-2.5-flash", 1_048_576),
    ("deepseek-v4-pro", 1_048_576),
    ("deepseek-v4.1-flash", 1_048_576),
    ("deepseek-v4-flash", 1_048_576),
    ("deepseek-chat", 128_000),
    ("deepseek-reasoner", 128_000),
    ("kimi-k3.1-pro", 1_048_576),
    ("kimi-k3", 1_048_576),
    ("kimi-k2.7-code", 262_144),
    ("kimi-k2.6", 262_144),
    ("qwen4-max", 1_000_000),
    ("qwen3.8-max", 1_000_000),
    ("qwen3.8-flash", 1_000_000),
    ("glm-5.3", 1_048_576),
    ("glm-5.3-flash", 1_048_576),
    ("glm-5", 200_000),
    ("glm-4.7", 200_000),
    ("MiniMax-M3", 1_000_000),
    ("MiniMax-M3.1-Flash", 1_048_576),
    ("minimax-m3", 1_000_000),
    ("minimax-m3.1-flash", 1_048_576),
    ("mistral-large-4", 1_048_576),
    ("mistral-large-4-0", 1_048_576),
    ("devstral-2512", 262_144),
    ("gpt-oss-120b", 131_072),
    ("grok-4.7", 500_000),
    ("grok-4.6", 500_000),
    ("grok-4.5", 500_000),
    ("grok-4", 256_000),
];

const MODEL_DEFAULTS: [&str; 5] = [
    "reasoning_effort",
    "context_window",
    "max_output_tokens",
    "request_extra",
    "service_tier",
];

const DEFAULT_CONFIG_JSON: &str = include_str!("config/defaults.json");
const MODEL_METADATA_JSON: &str = include_str!("../freehand/model-metadata.json");

#[derive(Debug)]
pub enum Error {
    /// The session's `config.json` exists but cannot be read.
    Io { path: PathBuf, source: io::Error },
    /// The file is not valid JSON.
    Json(serde_json::Error),
    /// Valid JSON, but not an object.
    Shape,
    /// A setting inside the file is invalid; the message comes from the validator.
    Validation(String),
    /// A profile or override names a provider that does not exist.
    UnknownProvider(String),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => {
                write!(formatter, "{} cannot be read ({source}).", path.display())
            }
            Error::Json(source) => source.fmt(formatter),
            Error::Shape => formatter.write_str("config.json must be a JSON object"),
            Error::Validation(message) => formatter.write_str(message),
            Error::UnknownProvider(provider) => {
                let choices = PROVIDERS
                    .iter()
                    .map(|provider| provider.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(
                    formatter,
                    "unknown provider {provider}; choose one of {choices}"
                )
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Json(source) => Some(source),
            Error::Shape | Error::Validation(_) | Error::UnknownProvider(_) => None,
        }
    }
}

/// The canonical runtime defaults, including their `_doc` descriptions (`DEFAULT_CONFIG`).
pub fn defaults() -> Map<String, Value> {
    canonical().clone()
}

/// Load a session's `<session>/config.json`, merged over [`defaults`]. A missing file is the
/// defaults; a file that cannot be used is an error, so the caller keeps the previous settings
/// instead of silently replacing them.
pub fn load_config(session: &Path) -> Result<Map<String, Value>, Error> {
    let path = session.join("config.json");
    let raw = match std::fs::read(&path) {
        Ok(raw) => raw,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(defaults()),
        Err(source) => return Err(Error::Io { path, source }),
    };
    merge(&raw, defaults())
}

/// The config a session started in `cwd` from `profile` would get: the settings, the gateway's
/// route, the interaction defaults and the overrides (`new_config` in `session.py`).
pub fn effective(
    profile: &Path,
    cwd: &Path,
    interactive: bool,
    overrides: Option<&Map<String, Value>>,
) -> Result<Map<String, Value>, Error> {
    effective_with_settings(
        profile,
        cwd,
        interactive,
        &settings::load(profile),
        overrides,
    )
}

pub(crate) fn effective_with_settings(
    profile: &Path,
    cwd: &Path,
    interactive: bool,
    settings: &Map<String, Value>,
    overrides: Option<&Map<String, Value>>,
) -> Result<Map<String, Value>, Error> {
    let mut gateway = settings::gateway(settings).cloned();
    if overrides
        .and_then(|overrides| overrides.get("provider"))
        .is_some_and(truthy)
    {
        gateway = None;
    }

    let route = gateway.as_ref().map(|gateway| {
        let model = overrides
            .and_then(|overrides| overrides.get("model"))
            .filter(|value| truthy(value))
            .or_else(|| settings.get("model").filter(|value| truthy(value)))
            .map_or_else(|| DEFAULT_MODEL.to_owned(), python_str);
        let mut route = Map::new();
        route.insert("model".to_owned(), Value::String(model.clone()));
        for (key, value) in gateway_route(&model, gateway) {
            route.insert(key, value);
        }
        route
    });

    let provider_value = route
        .as_ref()
        .and_then(|route| route.get("provider"))
        .filter(|value| truthy(value))
        .or_else(|| {
            overrides
                .and_then(|overrides| overrides.get("provider"))
                .filter(|value| truthy(value))
        })
        .or_else(|| settings.get("provider").filter(|value| truthy(value)));
    let name = match provider_value {
        None => RESPONSES.to_owned(),
        Some(Value::String(name)) => name.clone(),
        Some(value) => return Err(Error::UnknownProvider(python_repr(value))),
    };
    let provider = provider(&name)
        .ok_or_else(|| Error::UnknownProvider(python_repr(&Value::String(name.clone()))))?;

    let mut config = Map::new();
    config.insert("provider".to_owned(), Value::String(name.clone()));
    config.insert(
        "model".to_owned(),
        provider
            .default_model
            .map_or(Value::Null, |model| Value::String(model.to_owned())),
    );
    config.insert("reasoning_effort".to_owned(), default_reasoning_effort());
    config.insert(
        "workdir".to_owned(),
        Value::String(cwd.to_string_lossy().into_owned()),
    );
    config.insert("auth".to_owned(), Value::String("auto".to_owned()));
    config.insert(
        "api_key_env".to_owned(),
        Value::String(provider.api_key_env.to_owned()),
    );
    config.insert("retry_budget_s".to_owned(), Value::Null);
    if !provider.api_base.is_empty() {
        config.insert(
            "api_base".to_owned(),
            Value::String(provider.api_base.to_owned()),
        );
    }

    let same = route.is_some()
        || match settings.get("provider").filter(|value| truthy(value)) {
            Some(provider) => provider.as_str() == Some(name.as_str()),
            None => name == RESPONSES,
        };
    for (key, value) in settings {
        if settings::USER_SETTINGS.contains(&key.as_str())
            && (same || !settings::PROVIDER_SETTINGS.contains(&key.as_str()))
        {
            config.insert(key.clone(), value.clone());
        }
    }
    if let Some(route) = &route {
        for (key, value) in route {
            config.insert(key.clone(), value.clone());
        }
    }
    if interactive {
        config.insert("max_turns".to_owned(), Value::Null);
        config.insert(
            "reasoning_summary".to_owned(),
            Value::String("auto".to_owned()),
        );
        if !config.contains_key("progress_updates") {
            config.insert("progress_updates".to_owned(), Value::Bool(true));
        }
    }
    config.insert(
        "gateway".to_owned(),
        gateway.map_or(Value::Null, Value::Object),
    );
    config.insert(
        "connection_id".to_owned(),
        settings
            .get("active_connection")
            .filter(|value| truthy(value))
            .cloned()
            .unwrap_or_else(|| Value::String("current".to_owned())),
    );

    let mut model_defaults = Map::new();
    for key in MODEL_DEFAULTS {
        let value = overrides
            .and_then(|overrides| overrides.get(key))
            .cloned()
            .unwrap_or_else(|| config.get(key).cloned().unwrap_or(Value::Null));
        model_defaults.insert(key.to_owned(), value);
    }
    config.insert("model_defaults".to_owned(), Value::Object(model_defaults));

    let model = overrides
        .and_then(|overrides| overrides.get("model"))
        .filter(|value| truthy(value))
        .or_else(|| config.get("model").filter(|value| truthy(value)))
        .map_or_else(String::new, python_str);
    let models = models_cache(profile);
    let changes = model_changes_in(&models, &config, &model);
    for (key, value) in changes {
        config.insert(key, value);
    }
    if let Some(overrides) = overrides {
        for (key, value) in overrides {
            config.insert(key.clone(), value.clone());
        }
    }
    Ok(config)
}

/// Provider settings for a gateway model: Claude models take the Messages API at the base without
/// `/v1` (or at `anthropic_api_base`), Gemini models Chat Completions at the base, everything else
/// the Responses API. `accounts` travels along for the runtime's deployment aliases.
pub fn gateway_route(model: &str, gateway: &Map<String, Value>) -> Map<String, Value> {
    let base = gateway.get("api_base").map_or_else(String::new, python_str);
    let base = base.trim_end_matches('/');
    let mut route = Map::new();
    route.insert(
        "api_key_env".to_owned(),
        gateway.get("api_key_env").cloned().unwrap_or(Value::Null),
    );
    route.insert("auth".to_owned(), Value::String("api_key".to_owned()));
    route.insert(
        "accounts".to_owned(),
        gateway.get("accounts").cloned().unwrap_or(Value::Null),
    );

    if model.contains("claude-") {
        let api_base = match gateway
            .get("anthropic_api_base")
            .filter(|value| truthy(value))
        {
            Some(api_base) => python_str(api_base),
            None => base.strip_suffix("/v1").unwrap_or(base).to_owned(),
        };
        let mut route = provider_route(ANTHROPIC, route);
        route.insert("api_base".to_owned(), Value::String(api_base));
        return route;
    }
    let provider = if model.contains("gemini-") {
        CHAT
    } else {
        RESPONSES
    };
    let mut route = provider_route(provider, route);
    route.insert("api_base".to_owned(), Value::String(base.to_owned()));
    route
}

/// Only explicitly configured per-model options override connection defaults (`model_changes`).
pub fn model_changes(
    profile: &Path,
    config: &Map<String, Value>,
    model: &str,
) -> Map<String, Value> {
    model_changes_in(&models_cache(profile), config, model)
}

/// The model's own name without a gateway or provider prefix (`base_model` in `agent.py`).
pub fn base_model(model: &str) -> String {
    let name = model.split_once('@').map_or(model, |(name, _)| name);
    let slug = name.rsplit_once('/').map_or(name, |(_, slug)| slug);
    let slug = slug.split_once(':').map_or(slug, |(slug, _)| slug);
    let low = slug.to_lowercase();
    if CONTEXT_WINDOWS.iter().any(|(name, _)| *name == low) {
        return low;
    }
    for family in [
        "claude-",
        "gemini-",
        "deepseek-",
        "kimi-",
        "qwen",
        "glm-",
        "minimax-",
        "grok-",
    ] {
        if let Some(index) = low.find(family) {
            return low[index..].to_owned();
        }
    }
    let mut longest: Option<&str> = None;
    for (name, _) in CONTEXT_WINDOWS {
        if low.ends_with(&format!("-{name}"))
            && longest.is_none_or(|longest| name.len() > longest.len())
        {
            longest = Some(name);
        }
    }
    longest.map_or_else(|| slug.to_owned(), str::to_owned)
}

/// The model's context window: the profile's `models.json` cache, then the built-in table, then
/// the bundled metadata (`context_window` in `session.py`).
pub fn context_window(profile: &Path, model: &str) -> Option<i64> {
    context_window_in(&models_cache(profile), model)
}

fn provider(name: &str) -> Option<Provider> {
    PROVIDERS
        .iter()
        .find(|provider| provider.name == name)
        .copied()
}

fn canonical() -> &'static Map<String, Value> {
    static DEFAULTS: LazyLock<Map<String, Value>> = LazyLock::new(|| {
        serde_json::from_str::<Value>(DEFAULT_CONFIG_JSON)
            .expect("bundled defaults are valid JSON")
            .as_object()
            .expect("bundled defaults are a JSON object")
            .clone()
    });
    &DEFAULTS
}

pub(super) fn merge(
    raw: &[u8],
    mut config: Map<String, Value>,
) -> Result<Map<String, Value>, Error> {
    let data = match serde_json::from_slice::<Value>(raw).map_err(Error::Json)? {
        Value::Object(data) => data,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            return Err(Error::Shape);
        }
    };
    compaction::validate(data.get("compaction")).map_err(Error::Validation)?;
    if data
        .get("progress_updates")
        .is_some_and(|progress| !progress.is_boolean())
    {
        return Err(Error::Validation(
            "progress_updates must be true or false".to_owned(),
        ));
    }
    config.extend(data);
    Ok(config)
}

fn default_reasoning_effort() -> Value {
    canonical()["reasoning_effort"].clone()
}

fn provider_route(provider: &str, settings: Map<String, Value>) -> Map<String, Value> {
    let mut route = Map::new();
    route.insert("provider".to_owned(), Value::String(provider.to_owned()));
    for (key, value) in settings {
        route.insert(key, value);
    }
    route
}

fn models_cache(profile: &Path) -> Map<String, Value> {
    std::fs::read(profile.join("models.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .and_then(|data| data.get("models").and_then(Value::as_object).cloned())
        .unwrap_or_default()
}

fn context_window_in(models: &Map<String, Value>, model: &str) -> Option<i64> {
    let base = base_model(model);
    window_of(models.get(model))
        .or_else(|| built_in_window(model))
        .or_else(|| built_in_window(&base))
        .or_else(|| built_in_window(&base.to_lowercase()))
        .or_else(|| bundled_window(model))
        .or_else(|| bundled_window(&base))
}

fn model_changes_in(
    models: &Map<String, Value>,
    config: &Map<String, Value>,
    model: &str,
) -> Map<String, Value> {
    let options = config
        .get("model_options")
        .and_then(Value::as_object)
        .filter(|options| !options.is_empty());
    let defaults = config.get("model_defaults").and_then(Value::as_object);
    let Some(options) = options else {
        let window = defaults
            .and_then(|defaults| defaults.get("context_window"))
            .filter(|value| truthy(value))
            .cloned()
            .unwrap_or_else(|| window_value(context_window_in(models, model)));
        let mut changes = Map::new();
        changes.insert("context_window".to_owned(), window);
        return changes;
    };

    let mut changes = Map::new();
    for key in MODEL_DEFAULTS[1..].iter().copied() {
        changes.insert(
            key.to_owned(),
            defaults
                .and_then(|defaults| defaults.get(key))
                .cloned()
                .unwrap_or(Value::Null),
        );
    }
    changes.insert(
        "reasoning_effort".to_owned(),
        defaults
            .and_then(|defaults| defaults.get("reasoning_effort"))
            .cloned()
            .unwrap_or_else(default_reasoning_effort),
    );
    if let Some(entry) = options.get(model).and_then(Value::as_object) {
        for (key, value) in entry {
            if !value.is_null() {
                changes.insert(key.clone(), value.clone());
            }
        }
    }
    if !changes.get("context_window").is_some_and(truthy) {
        changes.insert(
            "context_window".to_owned(),
            window_value(context_window_in(models, model)),
        );
    }
    changes
}

fn window_value(window: Option<i64>) -> Value {
    window.map_or(Value::Null, Value::from)
}

fn window_of(value: Option<&Value>) -> Option<i64> {
    let window = value?.get("context_window")?.as_i64()?;
    (1..=100_000_000).contains(&window).then_some(window)
}

fn built_in_window(model: &str) -> Option<i64> {
    CONTEXT_WINDOWS
        .iter()
        .find(|(name, _)| *name == model)
        .map(|(_, window)| *window)
}

fn bundled_window(model: &str) -> Option<i64> {
    static WINDOWS: LazyLock<HashMap<String, i64>> = LazyLock::new(|| {
        let data = serde_json::from_str::<Value>(MODEL_METADATA_JSON)
            .expect("bundled model metadata is valid JSON");
        let mut windows = HashMap::new();
        if let Some(models) = data.get("models").and_then(Value::as_object) {
            for (name, info) in models {
                if let Some(window) = window_of(Some(info)) {
                    windows.insert(name.clone(), window);
                }
            }
        }
        windows
    });
    WINDOWS.get(model).copied()
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(values) => !values.is_empty(),
        Value::Object(values) => !values.is_empty(),
    }
}

fn python_str(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Null => "None".to_owned(),
        Value::Bool(value) => if *value { "True" } else { "False" }.to_owned(),
        Value::Number(number) => number.to_string(),
        Value::Array(_) | Value::Object(_) => {
            serde_json::to_string(value).expect("a JSON value serializes")
        }
    }
}

fn python_repr(value: &Value) -> String {
    match value {
        Value::String(value) => format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'")),
        other => python_str(other),
    }
}
