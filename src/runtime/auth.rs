//! ChatGPT sign-in and credential acquisition: the browser PKCE flow, the loopback redirect,
//! token exchange, the cross-process locked refresh, logout, model discovery, and the rule that
//! decides whether the saved sign-in signs a request. Port of `freehand/runtime/auth.py`, plus
//! `api_key` from `freehand/runtime/providers.py` and `plan_signs` from
//! `freehand/runtime/agent.py`.
//!
//! Credentials live in `auth.json` through [`crate::storage::auth::Store`]. No value of a token,
//! authorization code, verifier, state or nonce is ever placed in an error, and every error this
//! module builds names only the endpoint outcome and, for an API failure, its error code.
//! Functions that talk to the network take the auth base and timeouts explicitly so tests and
//! callers can point them at a local endpoint; [`auth_base`] is the only environment read.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use crate::storage::auth::{AuthFile, Error as StorageError, Lock, Store};

/// What the first registration calls this app in the sign-in page.
pub const AGENT_NAME: &str = "Freehand";
/// The client ID the first sign-in registers with; OpenAI issues the one every later sign-in uses.
pub const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
/// The API the access token is scoped to, and the resource sent with every token request.
pub const RESOURCE: &str = "https://api.openai.com/v1";
/// The scope that marks a grant as drawing on the ChatGPT plan.
pub const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// The scopes requested on the first sign-in, in this order.
pub const SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The path the browser is redirected to; the listener is always on 127.0.0.1, never localhost.
pub const CALLBACK_PATH: &str = "/auth/callback";
/// The flow's registered loopback port; another free port is used when it is taken.
pub const DEFAULT_PORT: u16 = 1455;
/// The production auth host.
pub const DEFAULT_AUTH_BASE: &str = "https://auth.openai.com";
/// The environment variable that overrides the auth host for tests and private deployments.
pub const AUTH_BASE_ENV: &str = "FREEHAND_AUTH_BASE";
/// The Responses provider name, which is the only one the sign-in can sign.
pub const RESPONSES_PROVIDER: &str = "openai-responses";
/// The Responses API address that may receive the ChatGPT token.
pub const DEFAULT_API_BASE: &str = "https://api.openai.com/v1";
/// The key variable the Responses provider reads when none is configured.
pub const DEFAULT_API_KEY_ENV: &str = "OPENAI_API_KEY";
/// Refresh this close to expiry so no request starts with a token about to lapse.
pub const REFRESH_MARGIN_S: f64 = 300.0;
/// How long a caller normally waits for the browser to land on the callback.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);
/// The token endpoint's normal deadline.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(60);
/// The model list's normal deadline.
pub const MODELS_TIMEOUT: Duration = Duration::from_secs(5);

/// Refresh errors after which the token set is unusable: clear it and sign in again with the
/// issued client ID.
const TERMINAL_REFRESH_ERRORS: [&str; 6] = [
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];
const NOT_SIGNED_IN: &str = "not signed in with ChatGPT; run `freehand login`";
const LOCK_POLL: Duration = Duration::from_millis(10);
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REQUEST_HEAD: usize = 16 * 1024;

/// A sign-in, refresh, or credential-resolution problem. Messages never contain a token.
#[derive(Debug)]
pub enum Error {
    /// A temporary failure: the caller may report it and retry later.
    Auth(String),
    /// No usable credentials: the person has to run `freehand login`.
    NeedLogin(String),
    /// The auth profile could not be read, written or understood.
    Storage(StorageError),
    /// The loopback listener or the system's random source failed.
    Io(io::Error),
}

impl Error {
    pub fn is_need_login(&self) -> bool {
        matches!(self, Error::NeedLogin(_))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Auth(message) | Error::NeedLogin(message) => formatter.write_str(message),
            Error::Storage(error) => error.fmt(formatter),
            Error::Io(error) => write!(formatter, "auth I/O error: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Storage(error) => Some(error),
            Error::Io(error) => Some(error),
            Error::Auth(_) | Error::NeedLogin(_) => None,
        }
    }
}

impl From<StorageError> for Error {
    fn from(error: StorageError) -> Self {
        Error::Storage(error)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// One model the active credential may use, in the server's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub slug: String,
    pub name: String,
}

/// How [`login`] drives the browser and waits for it. The caller supplies the opener: this module
/// never launches a process. Without an opener the person can still visit the URL [`login`]
/// passes to `notify`.
pub struct LoginOptions<'a> {
    pub new_account: bool,
    pub port: u16,
    pub timeout: Duration,
    pub open_browser: Option<&'a dyn Fn(&str)>,
    pub notify: Option<&'a dyn Fn(&str)>,
}

impl Default for LoginOptions<'_> {
    fn default() -> Self {
        Self {
            new_account: false,
            port: DEFAULT_PORT,
            timeout: LOGIN_TIMEOUT,
            open_browser: None,
            notify: None,
        }
    }
}

/// The auth host, environment override first, with trailing slashes removed.
pub fn auth_base() -> String {
    std::env::var(AUTH_BASE_ENV)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_AUTH_BASE.to_owned())
        .trim_end_matches('/')
        .to_owned()
}

/// Run the browser sign-in against `auth_base` and save the account. Returns the account record
/// and whether this registration is the first sign-in for it.
pub async fn login(
    store: &Store,
    auth_base: &str,
    options: LoginOptions<'_>,
) -> Result<(Map<String, Value>, bool)> {
    let auth_base = auth_base.trim_end_matches('/');
    let host_id = store.host_id()?;
    let existing: Option<Map<String, Value>> = if options.new_account {
        None
    } else {
        store.load()?.active_account()?.cloned()
    };
    let reauth_client = existing
        .as_ref()
        .and_then(|account| truthy(account, "client_id"))
        .map(str::to_owned);
    let reauth = reauth_client.is_some();
    let client_id = reauth_client.unwrap_or_else(|| DYNAMIC_CLIENT_ID.to_owned());
    let verifier = b64url(&random_bytes()?);
    let state = b64url(&random_bytes()?);
    let nonce = b64url(&random_bytes()?);
    let mut callback = Callback::start(state.clone(), options.port)?;
    let redirect_uri = callback.redirect_uri();
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));

    let mut params: Vec<(&str, String)> = vec![
        ("client_id", client_id.clone()),
        ("response_type", "code".to_owned()),
        ("redirect_uri", redirect_uri.clone()),
        ("scope", SCOPE.to_owned()),
        ("resource", RESOURCE.to_owned()),
        ("state", state),
        ("nonce", nonce.clone()),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256".to_owned()),
        ("ext_agent_host_id", host_id.clone()),
    ];
    if reauth {
        if let Some(email) = existing
            .as_ref()
            .and_then(|account| truthy(account, "email"))
        {
            params.push(("login_hint", email.to_owned()));
        }
    } else {
        params.push(("agent_name_hint", AGENT_NAME.to_owned()));
    }
    let url = format!(
        "{auth_base}/api/accounts/authorize?{}",
        encode_form(&params)
    );
    if let Some(notify) = options.notify {
        notify(&format!(
            "Continue with ChatGPT in your browser. If it does not open, visit:\n{url}"
        ));
    }
    if let Some(open_browser) = options.open_browser {
        open_browser(&url);
    }
    let result = match callback.wait(options.timeout).await {
        Ok(result) => result,
        Err(error) => return Err(error),
    };
    drop(callback);

    if let Some(error) = result.get("error") {
        let code = public_error_code(error).unwrap_or("unknown error");
        return Err(Error::Auth(format!(
            "ChatGPT sign-in was not completed ({code})"
        )));
    }
    let issued = result.get("client_id").filter(|value| !value.is_empty());
    let issued = if reauth {
        if let Some(issued) = issued
            && issued != &client_id
        {
            return Err(Error::Auth(
                "the callback returned a different client ID than this registration; not saved"
                    .to_owned(),
            ));
        }
        client_id.clone()
    } else {
        match issued {
            Some(issued) if issued != DYNAMIC_CLIENT_ID => issued.clone(),
            _ => {
                return Err(Error::Auth(
                    "registration incomplete: the callback did not contain an issued client ID"
                        .to_owned(),
                ));
            }
        }
    };
    let code = result.get("code").cloned().unwrap_or_default();
    let client = http_client(HTTP_TIMEOUT, "code exchange")?;
    let fields = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("client_id", issued.clone()),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri.clone()),
        ("resource", RESOURCE.to_owned()),
    ];
    let token = match post_form(
        &client,
        &format!("{auth_base}/api/accounts/oauth/token"),
        &fields,
    )
    .await
    {
        Ok(token) => token,
        Err(PostError::Status { status, body }) => {
            let code = error_code(&body);
            return Err(Error::Auth(format!(
                "code exchange failed (HTTP {status}, {}); run `freehand login` again",
                code.unwrap_or("no error code")
            )));
        }
        Err(PostError::Timeout) => {
            return Err(Error::Auth(
                "code exchange failed (timeout); run `freehand login` again".to_owned(),
            ));
        }
        Err(PostError::Transport) => {
            return Err(Error::Auth(
                "code exchange failed (request); run `freehand login` again".to_owned(),
            ));
        }
        Err(PostError::Json) => {
            return Err(Error::Auth(
                "code exchange failed (invalid JSON); run `freehand login` again".to_owned(),
            ));
        }
    };
    let id_token = truthy(&token, "id_token")
        .ok_or_else(|| Error::Auth("token response did not contain an ID token".to_owned()))?;
    let claims = check_id_token(id_token, &issued, &nonce, auth_base)?;
    let subject = truthy(&claims, "sub")
        .ok_or_else(|| Error::Auth("ID token has no subject".to_owned()))?
        .to_owned();
    if reauth
        && let Some(existing) = existing.as_ref()
        && let Some(previous) = truthy(existing, "subject")
        && previous != subject
    {
        return Err(Error::Auth(
            "signed in as a different account; use `freehand login --new-account` to add it"
                .to_owned(),
        ));
    }

    let mut auth = store.load()?;
    let first = auth
        .account(&subject)?
        .is_none_or(|account| truthy(account, "client_id").is_none());
    {
        let account = upsert_account(&mut auth, &subject)?;
        account.insert("subject".to_owned(), Value::String(subject.clone()));
        account.insert(
            "email".to_owned(),
            claims.get("email").cloned().unwrap_or(Value::Null),
        );
        account.insert(
            "issuer".to_owned(),
            claims.get("iss").cloned().unwrap_or(Value::Null),
        );
        account.insert("client_id".to_owned(), Value::String(issued));
        account.insert("ext_agent_host_id".to_owned(), Value::String(host_id));
        apply_token_response(account, &token)?;
    }
    auth.as_map_mut()
        .insert("active".to_owned(), Value::String(subject.clone()));
    store.save(&auth)?;
    let account = auth
        .account(&subject)?
        .cloned()
        .ok_or(Error::Storage(StorageError::Schema("account")))?;
    Ok((account, first))
}

/// Revoke the active refresh token, then clear the tokens while keeping the issued client ID and
/// the host ID. Returns whether the revocation was confirmed. A failed revocation still clears
/// the local tokens: they must not be reused.
pub async fn logout(store: &Store, auth_base: &str, timeout: Duration) -> Result<bool> {
    let auth_base = auth_base.trim_end_matches('/');
    let mut auth = store.load()?;
    let Some(account) = auth.active_account()? else {
        return Ok(true);
    };
    let Some(refresh_token) = truthy(account, "refresh_token").map(str::to_owned) else {
        return Ok(true);
    };
    let client_id = truthy(account, "client_id").unwrap_or_default().to_owned();
    let client = http_client(timeout, "logout")?;
    let mut revoked = false;
    for attempt in 0..3 {
        let discovery = get_json(
            &client,
            &format!("{auth_base}/.well-known/openid-configuration"),
            None,
        )
        .await;
        let endpoint = match discovery {
            Ok(Value::Object(data)) => data
                .get("revocation_endpoint")
                .and_then(Value::as_str)
                .map(str::to_owned),
            Err(GetError::Status(status)) if status < 500 => break,
            Ok(_) | Err(_) => None,
        };
        if let Some(endpoint) = endpoint {
            let fields = vec![
                ("token", refresh_token.clone()),
                ("token_type_hint", "refresh_token".to_owned()),
                ("client_id", client_id.clone()),
            ];
            match post_form(&client, &endpoint, &fields).await {
                Ok(_) => {
                    revoked = true;
                    break;
                }
                Err(PostError::Status { status, .. }) if status < 500 => break,
                Err(_) => {}
            }
        }
        if attempt < 2 {
            tokio::time::sleep(Duration::from_secs(attempt as u64 + 1)).await;
        }
    }
    if let Some(account) = auth.active_account_mut()? {
        clear_tokens(account);
    }
    store.save(&auth)?;
    Ok(revoked)
}

/// A valid access token for the active account, refreshing it when it is near expiry or when
/// `force_refresh` is set. The refresh runs under the cross-process `auth.lock`; a terminal
/// refresh error clears the tokens but keeps the issued client ID.
pub async fn access_token(
    store: &Store,
    auth_base: &str,
    force_refresh: bool,
    timeout: Duration,
) -> Result<String> {
    let auth_base = auth_base.trim_end_matches('/');
    let auth = store.load()?;
    let account = auth
        .active_account()?
        .ok_or_else(|| Error::NeedLogin(NOT_SIGNED_IN.to_owned()))?;
    refresh_token(account)?;
    if !force_refresh && expires_at(account) - REFRESH_MARGIN_S > now() {
        return Ok(truthy(account, "access_token")
            .unwrap_or_default()
            .to_owned());
    }
    let seen = truthy(account, "access_token")
        .unwrap_or_default()
        .to_owned();
    drop(auth);

    let _lock = exclusive_lock(store).await?;
    let mut auth = store.load()?;
    let account = auth
        .active_account()?
        .ok_or_else(|| Error::NeedLogin(NOT_SIGNED_IN.to_owned()))?;
    refresh_token(account)?;
    let access = truthy(account, "access_token")
        .unwrap_or_default()
        .to_owned();
    if expires_at(account) - REFRESH_MARGIN_S > now() && (!force_refresh || access != seen) {
        return Ok(access);
    }
    let client_id = truthy(account, "client_id")
        .ok_or_else(|| {
            Error::Auth(
                "the saved ChatGPT sign-in has no client ID; run `freehand login`".to_owned(),
            )
        })?
        .to_owned();
    let refresh = refresh_token(account)?.to_owned();
    let client = http_client(timeout, "token refresh")?;
    let fields = vec![
        ("grant_type", "refresh_token".to_owned()),
        ("client_id", client_id),
        ("refresh_token", refresh),
        ("resource", RESOURCE.to_owned()),
    ];
    let token = match post_form(
        &client,
        &format!("{auth_base}/api/accounts/oauth/token"),
        &fields,
    )
    .await
    {
        Ok(token) => token,
        Err(PostError::Status { status, body }) => {
            let code = error_code(&body);
            if let Some(code) = code.filter(|code| TERMINAL_REFRESH_ERRORS.contains(code)) {
                if let Some(account) = auth.active_account_mut()? {
                    clear_tokens(account);
                }
                store.save(&auth)?;
                return Err(Error::NeedLogin(format!(
                    "the ChatGPT sign-in is no longer valid ({code}); run `freehand login`"
                )));
            }
            return Err(Error::Auth(format!(
                "token refresh failed (HTTP {status}, {})",
                code.unwrap_or("no error code")
            )));
        }
        Err(PostError::Timeout) => {
            return Err(Error::Auth("token refresh failed (timeout)".to_owned()));
        }
        Err(PostError::Transport) => {
            return Err(Error::Auth("token refresh failed (request)".to_owned()));
        }
        Err(PostError::Json) => {
            return Err(Error::Auth(
                "token refresh failed (invalid JSON)".to_owned(),
            ));
        }
    };
    {
        let account = auth
            .active_account_mut()?
            .ok_or_else(|| Error::NeedLogin(NOT_SIGNED_IN.to_owned()))?;
        apply_token_response(account, &token)?;
    }
    store.save(&auth)?;
    Ok(auth
        .active_account()?
        .and_then(|account| truthy(account, "access_token"))
        .unwrap_or_default()
        .to_owned())
}

/// Models this credential may use, in the server's order. Plan sign-in returns
/// `{"models": [...]}` with slug, display_name and visibility (only `list` is shown); an API key
/// returns the standard `{"data": [{"id": ...}]}`.
pub async fn list_models(api_base: &str, token: &str, timeout: Duration) -> Result<Vec<Model>> {
    let url = format!("{}/models", api_base.trim_end_matches('/'));
    let client = http_client(timeout, "model list")?;
    let data = match get_json(&client, &url, Some(token)).await {
        Ok(data) => data,
        Err(GetError::Status(status)) => {
            return Err(Error::Auth(format!("model list failed (HTTP {status})")));
        }
        Err(GetError::Timeout) => {
            return Err(Error::Auth("model list failed (timeout)".to_owned()));
        }
        Err(GetError::Transport) => {
            return Err(Error::Auth("model list failed (request)".to_owned()));
        }
        Err(GetError::Json) => {
            return Err(Error::Auth("model list failed (invalid JSON)".to_owned()));
        }
    };
    let Some(data) = data.as_object() else {
        return Err(Error::Auth("model list failed (invalid JSON)".to_owned()));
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
                let slug = truthy(model, "slug")?;
                let name = truthy(model, "display_name").unwrap_or(slug);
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
                    let id = truthy(item.as_object()?, "id")?;
                    Some(Model {
                        slug: id.to_owned(),
                        name: id.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

/// The key named `env_name`: from the environment, else the one saved under that name in
/// `auth.json`. An unset or empty value falls through; a storage error means no saved key.
pub fn api_key(store: &Store, env_name: Option<&str>) -> Option<String> {
    api_key_with(store, env_name, |name| std::env::var(name).ok())
}

fn api_key_with(
    store: &Store,
    env_name: Option<&str>,
    environment: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    let name = env_name.filter(|name| !name.is_empty())?;
    if let Some(value) = environment(name).filter(|value| !value.is_empty()) {
        return Some(value);
    }
    store.api_keys().ok()?.remove(name)
}

/// Whether the ChatGPT sign-in signs this config's calls. Only OpenAI's own address gets it, and
/// not when the config names a key of its own (`api_key_env`): a gateway or local server set as
/// `api_base` must never receive the person's ChatGPT token. `auth: "chatgpt"` asks for it
/// outright. A storage error is not a sign-in.
pub fn plan_signs(config: &Map<String, Value>, store: &Store) -> bool {
    if truthy(config, "provider").unwrap_or(RESPONSES_PROVIDER) != RESPONSES_PROVIDER {
        return false;
    }
    let api_base = truthy(config, "api_base").unwrap_or(DEFAULT_API_BASE);
    if api_base.trim_end_matches('/') != DEFAULT_API_BASE.trim_end_matches('/') {
        return false;
    }
    let mode = truthy(config, "auth").unwrap_or("auto");
    if mode != "auto" {
        return mode == "chatgpt";
    }
    if let Some(env) = truthy(config, "api_key_env")
        && env != DEFAULT_API_KEY_ENV
        && api_key(store, Some(env)).is_some()
    {
        return false;
    }
    store.has_login().unwrap_or(false)
}

/// The claims in an ID token's JSON payload. The signature is not checked: the token arrives
/// straight from the token endpoint over TLS, which OpenID Connect Core 3.1.3.7 accepts in place
/// of a signature check.
fn jwt_claims(token: &str) -> Result<Map<String, Value>> {
    let malformed = |detail: &'static str| Error::Auth(format!("malformed ID token ({detail})"));
    let payload = token
        .split('.')
        .nth(1)
        .ok_or_else(|| malformed("missing payload"))?;
    let payload = payload.trim_end_matches('=');
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| malformed("invalid base64"))?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| malformed("invalid JSON"))?;
    match value {
        Value::Object(claims) => Ok(claims),
        _ => Err(malformed("not a JSON object")),
    }
}

fn check_id_token(
    id_token: &str,
    client_id: &str,
    nonce: &str,
    auth_base: &str,
) -> Result<Map<String, Value>> {
    let claims = jwt_claims(id_token)?;
    if claims.get("iss").and_then(Value::as_str) != Some(auth_base) {
        return Err(Error::Auth("ID token issuer does not match".to_owned()));
    }
    let audience = claims.get("aud");
    let audiences: Vec<&str> = match audience {
        Some(Value::String(audience)) => vec![audience],
        Some(Value::Array(audience)) => audience.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !audiences.contains(&client_id) {
        return Err(Error::Auth(
            "ID token audience does not match the issued client ID".to_owned(),
        ));
    }
    if number(&claims, "exp") < now() - 60.0 {
        return Err(Error::Auth("ID token has expired".to_owned()));
    }
    if claims.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err(Error::Auth(
            "ID token nonce does not match this sign-in".to_owned(),
        ));
    }
    if truthy(&claims, "sub").is_none() {
        return Err(Error::Auth("ID token has no subject".to_owned()));
    }
    Ok(claims)
}

/// Replace access token, expiry, scopes and (rotated) refresh token together.
fn apply_token_response(
    account: &mut Map<String, Value>,
    token: &Map<String, Value>,
) -> Result<()> {
    let missing = |field: &str| Error::Auth(format!("token response is missing {field}"));
    let access_token = truthy(token, "access_token").ok_or_else(|| missing("access_token"))?;
    let refresh_token = truthy(token, "refresh_token").ok_or_else(|| missing("refresh_token"))?;
    let expires_in = number(token, "expires_in");
    if expires_in <= 0.0 {
        return Err(missing("expires_in"));
    }
    let mut scopes: Vec<String> = token
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if scopes.is_empty() {
        scopes = match account.get("scopes") {
            Some(Value::Array(old)) => old
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            Some(Value::String(old)) => old.split_whitespace().map(str::to_owned).collect(),
            _ => Vec::new(),
        };
    }
    let token_type = truthy(token, "token_type").unwrap_or("Bearer").to_owned();
    let access_token = access_token.to_owned();
    let refresh_token = refresh_token.to_owned();
    let plan_usage = scopes.iter().any(|scope| scope == PLAN_SCOPE);
    account.insert("access_token".to_owned(), Value::String(access_token));
    account.insert("refresh_token".to_owned(), Value::String(refresh_token));
    account.insert("token_type".to_owned(), Value::String(token_type));
    account.insert("expires_at".to_owned(), json!(now() + expires_in));
    account.insert(
        "scopes".to_owned(),
        Value::Array(scopes.into_iter().map(Value::String).collect()),
    );
    account.insert("plan_usage".to_owned(), Value::Bool(plan_usage));
    account.insert(
        "saved_at".to_owned(),
        Value::String(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()),
    );
    if let Some(id_token) = truthy(token, "id_token") {
        account.insert("id_token".to_owned(), Value::String(id_token.to_owned()));
    }
    Ok(())
}

fn clear_tokens(account: &mut Map<String, Value>) {
    for key in ["access_token", "refresh_token", "id_token", "expires_at"] {
        account.remove(key);
    }
}

fn upsert_account<'a>(auth: &'a mut AuthFile, subject: &str) -> Result<&'a mut Map<String, Value>> {
    let accounts = match auth.as_map_mut().get_mut("accounts") {
        Some(Value::Object(accounts)) => accounts,
        _ => return Err(Error::Storage(StorageError::Schema("accounts"))),
    };
    match accounts
        .entry(subject.to_owned())
        .or_insert_with(|| Value::Object(Map::new()))
    {
        Value::Object(account) => Ok(account),
        _ => Err(Error::Storage(StorageError::Schema("account"))),
    }
}

fn error_code(body: &str) -> Option<&'static str> {
    let data: Value = serde_json::from_str(body).ok()?;
    let code = match data.get("error") {
        Some(Value::Object(error)) => error
            .get("code")
            .and_then(Value::as_str)
            .filter(|code| !code.is_empty())
            .or_else(|| error.get("type").and_then(Value::as_str)),
        Some(Value::String(error)) => Some(error.as_str()),
        _ => data.get("code").and_then(Value::as_str),
    }?;
    public_error_code(code)
}

fn public_error_code(code: &str) -> Option<&'static str> {
    const OAUTH_ERRORS: &[&str] = &[
        "access_denied",
        "invalid_client",
        "invalid_request",
        "invalid_scope",
        "missing_code",
        "server_error",
        "temporarily_unavailable",
        "unauthorized_client",
        "unsupported_grant_type",
        "unsupported_response_type",
    ];
    TERMINAL_REFRESH_ERRORS
        .into_iter()
        .chain(OAUTH_ERRORS.iter().copied())
        .find(|&known| known == code)
}

fn truthy<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn number(map: &Map<String, Value>, key: &str) -> f64 {
    match map.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(number)) => number.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn expires_at(account: &Map<String, Value>) -> f64 {
    number(account, "expires_at")
}

fn refresh_token(account: &Map<String, Value>) -> Result<&str> {
    truthy(account, "refresh_token").ok_or_else(|| Error::NeedLogin(NOT_SIGNED_IN.to_owned()))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn random_bytes() -> Result<[u8; 32]> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")
        .map_err(Error::Io)?
        .read_exact(&mut bytes)
        .map_err(Error::Io)?;
    Ok(bytes)
}

fn http_client(timeout: Duration, operation: &'static str) -> Result<Client> {
    Client::builder()
        .tls_certs_merge(
            super::tls::ca_certificates().map_err(|error| Error::Auth(error.to_string()))?,
        )
        .timeout(timeout)
        .build()
        .map_err(|_| Error::Auth(format!("{operation} failed (client)")))
}

async fn exclusive_lock(store: &Store) -> Result<Lock> {
    loop {
        if let Some(lock) = store.try_lock()? {
            return Ok(lock);
        }
        tokio::time::sleep(LOCK_POLL).await;
    }
}

#[derive(Debug)]
enum PostError {
    Status { status: u16, body: String },
    Timeout,
    Transport,
    Json,
}

async fn post_form(
    client: &Client,
    url: &str,
    fields: &[(&str, String)],
) -> std::result::Result<Map<String, Value>, PostError> {
    let response = client
        .post(url)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(ACCEPT, "application/json")
        .body(encode_form(fields))
        .send()
        .await
        .map_err(post_error)?;
    let status = response.status().as_u16();
    let bytes = response.bytes().await.map_err(post_error)?;
    if !(200..300).contains(&status) {
        return Err(PostError::Status {
            status,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        });
    }
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(token)) => Ok(token),
        _ => Err(PostError::Json),
    }
}

fn post_error(error: reqwest::Error) -> PostError {
    if error.is_timeout() {
        PostError::Timeout
    } else {
        PostError::Transport
    }
}

#[derive(Debug)]
enum GetError {
    Status(u16),
    Timeout,
    Transport,
    Json,
}

async fn get_json(
    client: &Client,
    url: &str,
    token: Option<&str>,
) -> std::result::Result<Value, GetError> {
    let mut request = client.get(url).header(ACCEPT, "application/json");
    if let Some(token) = token {
        request = request.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = request.send().await.map_err(get_error)?;
    let status = response.status().as_u16();
    let bytes = response.bytes().await.map_err(get_error)?;
    if !(200..300).contains(&status) {
        return Err(GetError::Status(status));
    }
    serde_json::from_slice(&bytes).map_err(|_| GetError::Json)
}

fn get_error(error: reqwest::Error) -> GetError {
    if error.is_timeout() {
        GetError::Timeout
    } else {
        GetError::Transport
    }
}

fn encode_form(fields: &[(&str, String)]) -> String {
    let mut out = String::new();
    for (index, (key, value)) in fields.iter().enumerate() {
        if index > 0 {
            out.push('&');
        }
        encode_component(key, &mut out);
        out.push('=');
        encode_component(value, &mut out);
    }
    out
}

fn encode_component(text: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0f) as usize] as char);
            }
        }
    }
}

fn decode_component(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => out.push(b' '),
            b'%' if index + 2 < bytes.len() => {
                match (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                    (Some(high), Some(low)) => {
                        out.push((high << 4) | low);
                        index += 3;
                        continue;
                    }
                    _ => out.push(b'%'),
                }
            }
            byte => out.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Loopback listener for the browser redirect, started before the browser opens.
struct Callback {
    port: u16,
    receiver: mpsc::Receiver<BTreeMap<String, String>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Callback {
    fn start(state: String, port: u16) -> Result<Self> {
        let listener = match TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => listener,
            Err(_) if port != 0 => TcpListener::bind(("127.0.0.1", 0)).map_err(Error::Io)?,
            Err(error) => return Err(Error::Io(error)),
        };
        let port = listener.local_addr().map_err(Error::Io)?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::channel(1);
        let thread_stop = stop.clone();
        let state = Arc::new(state);
        let thread = thread::spawn(move || serve(listener, state, sender, thread_stop));
        Ok(Self {
            port,
            receiver,
            stop,
            thread: Some(thread),
        })
    }

    fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}{}", self.port, CALLBACK_PATH)
    }

    async fn wait(&mut self, timeout: Duration) -> Result<BTreeMap<String, String>> {
        match tokio::time::timeout(timeout, self.receiver.recv()).await {
            Ok(Some(result)) => Ok(result),
            Ok(None) => Err(Error::Auth(
                "the sign-in callback listener stopped".to_owned(),
            )),
            Err(_) => Err(Error::Auth(
                "timed out waiting for the browser sign-in".to_owned(),
            )),
        }
    }
}

impl Drop for Callback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(
    listener: TcpListener,
    state: Arc<String>,
    sender: mpsc::Sender<BTreeMap<String, String>>,
    stop: Arc<AtomicBool>,
) {
    let _ = listener.set_nonblocking(true);
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let state = state.clone();
                let sender = sender.clone();
                thread::spawn(move || respond(stream, &state, &sender));
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(LOCK_POLL);
            }
            Err(_) => return,
        }
    }
}

fn respond(mut stream: TcpStream, state: &str, sender: &mpsc::Sender<BTreeMap<String, String>>) {
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(CALLBACK_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CALLBACK_READ_TIMEOUT));
    let Some(target) = read_target(&mut stream) else {
        return;
    };
    let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
    if path != CALLBACK_PATH {
        write_page(&mut stream, 404, "Not found.");
        return;
    }
    let mut result = parse_query(query);
    if result.get("state").map(String::as_str) != Some(state) {
        write_page(
            &mut stream,
            400,
            "This sign-in link does not match the pending Freehand sign-in.",
        );
        return;
    }
    if result.contains_key("error") {
        write_page(
            &mut stream,
            400,
            "ChatGPT was not connected. You can close this window.",
        );
    } else if !result.contains_key("code") {
        result.insert("error".to_owned(), "missing_code".to_owned());
        write_page(
            &mut stream,
            400,
            "The callback did not contain an authorization code.",
        );
    } else {
        write_page(
            &mut stream,
            200,
            "Signed in. You can close this window and return to the terminal.",
        );
    }
    let _ = sender.try_send(result);
}

fn read_target(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > MAX_REQUEST_HEAD {
            return None;
        }
        stream.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut parts = head.lines().next()?.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    Some(parts.next()?.to_owned())
}

fn parse_query(query: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if value.is_empty() {
            continue;
        }
        out.entry(decode_component(key))
            .or_insert_with(|| decode_component(value));
    }
    out
}

fn write_page(stream: &mut TcpStream, status: u16, text: &str) {
    use std::io::Write;
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Freehand</title><body \
         style='font-family:system-ui;padding:3em'><p>{text}</p></body>"
    );
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: \
         {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_key_wins_over_the_saved_key_and_an_empty_value_falls_through() {
        let home = tempfile::tempdir().expect("temporary profile");
        let store = Store::new(home.path());
        store
            .set_api_key("FREEHAND_TEST_KEY", Some("saved"))
            .expect("save key");

        assert_eq!(
            api_key_with(&store, Some("FREEHAND_TEST_KEY"), |_| Some("env".into())),
            Some("env".into())
        );
        assert_eq!(
            api_key_with(&store, Some("FREEHAND_TEST_KEY"), |_| Some(String::new())),
            Some("saved".into())
        );
        assert_eq!(
            api_key_with(&store, Some("FREEHAND_TEST_KEY"), |_| None),
            Some("saved".into())
        );
        assert_eq!(api_key_with(&store, None, |_| Some("env".into())), None);
        assert_eq!(api_key_with(&store, Some(""), |_| Some("env".into())), None);
    }

    #[test]
    fn error_codes_come_from_the_error_object_or_the_top_level_code() {
        assert_eq!(
            error_code(r#"{"error":{"code":"invalid_grant"}}"#),
            Some("invalid_grant")
        );
        assert_eq!(
            error_code(r#"{"error":{"type":"token_expired"}}"#),
            Some("token_expired")
        );
        assert_eq!(
            error_code(r#"{"error":"refresh_token_reused"}"#),
            Some("refresh_token_reused")
        );
        assert_eq!(
            error_code(r#"{"code":"refresh_token_invalidated"}"#),
            Some("refresh_token_invalidated")
        );
        assert_eq!(error_code(r#"{"error":{}}"#), None);
        assert_eq!(error_code("not json"), None);
        assert_eq!(error_code("[]"), None);
    }
}
