use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use freehand::runtime::auth::{
    self, AGENT_NAME, CALLBACK_PATH, DYNAMIC_CLIENT_ID, Error, LoginOptions, Model, RESOURCE, SCOPE,
};
use freehand::storage::auth::Store;
use freehand::storage::write_private;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

const WAIT: Duration = Duration::from_secs(5);

#[test]
fn plan_signs_is_the_default_sign_in_only_at_openai_and_without_a_named_key() {
    let (_dir, store) = temp_store();
    signed_in(&store, 3600.0);
    let config = |value: Value| value.as_object().expect("object").clone();

    let default = config(json!({"provider": "openai-responses", "auth": "auto"}));
    assert!(auth::plan_signs(&default, &store));
    assert!(auth::plan_signs(
        &config(json!({"api_base": "https://api.openai.com/v1/"})),
        &store
    ));
    assert!(!auth::plan_signs(
        &config(json!({"api_base": "http://127.0.0.1:18990/v1"})),
        &store
    ));
    store
        .set_api_key("FREEHAND_TEST_NAMED_KEY", Some("sk-fixture"))
        .expect("save key");
    assert!(!auth::plan_signs(
        &config(json!({"api_key_env": "FREEHAND_TEST_NAMED_KEY"})),
        &store
    ));
    assert!(!auth::plan_signs(
        &config(json!({"auth": "api_key"})),
        &store
    ));
    assert!(!auth::plan_signs(
        &config(json!({"auth": "chatgpt", "api_base": "http://127.0.0.1:1/v1"})),
        &store
    ));
    assert!(auth::plan_signs(
        &config(json!({"auth": "chatgpt"})),
        &store
    ));
    assert!(!auth::plan_signs(
        &config(json!({"provider": "anthropic", "auth": "auto"})),
        &store
    ));

    let (_empty_dir, empty) = temp_store();
    assert!(!auth::plan_signs(&default, &empty));
}

#[test]
fn api_key_reads_the_key_saved_under_its_environment_variable_name() {
    let (_dir, store) = temp_store();
    store
        .set_api_key("FREEHAND_TEST_SAVED_KEY", Some("sk-fixture"))
        .expect("save key");
    assert_eq!(
        auth::api_key(&store, Some("FREEHAND_TEST_SAVED_KEY")),
        Some("sk-fixture".to_owned())
    );
    assert_eq!(
        auth::api_key(&store, Some("FREEHAND_TEST_ABSENT_KEY")),
        None
    );
    assert_eq!(auth::api_key(&store, None), None);
    assert_eq!(auth::api_key(&store, Some("")), None);
}

#[tokio::test]
async fn first_sign_in_registers_and_stores_credentials_privately() {
    let srv = FakeAuth::start();
    let (_dir, store) = temp_store();
    let seen = Arc::new(Mutex::new(BTreeMap::new()));
    let browser = Browser::new(&srv, seen.clone(), Some("oaiapp_test"), false);
    let (connected, first) = login(&store, &srv, &browser).await.expect("login");

    assert!(first);
    assert_eq!(connected["client_id"], "oaiapp_test");
    assert_eq!(connected["email"], "dev@example.com");
    assert_eq!(connected["plan_usage"], true);
    assert!(store.has_login().unwrap());

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen["client_id"], DYNAMIC_CLIENT_ID);
    assert_eq!(seen["agent_name_hint"], AGENT_NAME);
    assert_eq!(seen["scope"], SCOPE);
    assert_eq!(seen["resource"], RESOURCE);
    assert_eq!(seen["code_challenge_method"], "S256");
    assert!(seen["redirect_uri"].starts_with("http://127.0.0.1:"));
    assert!(seen["redirect_uri"].ends_with(CALLBACK_PATH));
    let host = store.host_id().unwrap();
    assert_eq!(seen["ext_agent_host_id"], host);

    let form = srv.forms()[0].clone();
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["client_id"], "oaiapp_test");
    assert_eq!(form["redirect_uri"], seen["redirect_uri"]);
    assert_eq!(form["resource"], RESOURCE);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes()));
    assert_eq!(challenge, seen["code_challenge"]);

    assert_eq!(mode(store.path()), 0o600);
    let saved = account(&store);
    assert_eq!(saved["refresh_token"], "refresh-1");
    assert_eq!(store.load().unwrap().as_map()["active"], "user-1");
}

#[tokio::test]
async fn wrong_state_is_ignored_and_the_real_callback_still_completes() {
    let srv = FakeAuth::start();
    let (_dir, store) = temp_store();
    let seen = Arc::new(Mutex::new(BTreeMap::new()));
    let browser = Browser::new(&srv, seen, Some("oaiapp_test"), true);
    login(&store, &srv, &browser).await.expect("login");

    assert_eq!(srv.forms().len(), 1);
}

#[tokio::test]
async fn registration_without_an_issued_client_id_is_incomplete() {
    let srv = FakeAuth::start();
    let (_dir, store) = temp_store();
    let seen = Arc::new(Mutex::new(BTreeMap::new()));
    let browser = Browser::new(&srv, seen, None, false);
    let error = login(&store, &srv, &browser).await.expect_err("incomplete");

    assert!(matches!(&error, Error::Auth(message) if message.contains("registration incomplete")));
    assert!(srv.forms().is_empty());
    assert_eq!(store.load().unwrap().as_map()["active"], Value::Null);
}

#[tokio::test]
async fn later_sign_in_reuses_the_issued_client_id() {
    let srv = FakeAuth::start();
    let (_dir, store) = temp_store();
    let seen = Arc::new(Mutex::new(BTreeMap::new()));
    let browser = Browser::new(&srv, seen, Some("oaiapp_test"), false);
    login(&store, &srv, &browser).await.expect("first login");
    assert!(auth::logout(&store, &srv.url, WAIT).await.expect("logout"));

    let seen = Arc::new(Mutex::new(BTreeMap::new()));
    let browser = Browser::new(&srv, seen.clone(), None, false);
    let (account, first) = login(&store, &srv, &browser).await.expect("second login");

    assert!(!first);
    assert_eq!(account["client_id"], "oaiapp_test");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen["client_id"], "oaiapp_test");
    assert!(!seen.contains_key("agent_name_hint"));
    assert_eq!(seen["login_hint"], "dev@example.com");
    assert_eq!(seen["ext_agent_host_id"], store.host_id().unwrap());
}

#[tokio::test]
async fn nonce_mismatch_is_rejected() {
    let srv = FakeAuth::start();
    srv.pin_nonce("another-sign-in");
    let (_dir, store) = temp_store();
    let seen = Arc::new(Mutex::new(BTreeMap::new()));
    let browser = Browser::new(&srv, seen, Some("oaiapp_test"), false);
    let error = login(&store, &srv, &browser).await.expect_err("nonce");

    assert!(matches!(&error, Error::Auth(message) if message.contains("nonce")));
    assert_eq!(store.load().unwrap().as_map()["active"], Value::Null);
}

#[tokio::test]
async fn a_grant_without_the_plan_scope_disables_plan_usage() {
    let srv = FakeAuth::start();
    srv.set_scope("openid profile email offline_access");
    let (_dir, store) = temp_store();
    let seen = Arc::new(Mutex::new(BTreeMap::new()));
    let browser = Browser::new(&srv, seen, Some("oaiapp_test"), false);
    let (account, _) = login(&store, &srv, &browser).await.expect("login");

    assert_eq!(account["plan_usage"], false);
    assert!(!store.has_login().unwrap());
}

#[tokio::test]
async fn refresh_rotates_tokens_without_sending_scope() {
    let srv = FakeAuth::start();
    let (_dir, store) = temp_store();
    signed_in(&store, 10.0);

    let token = auth::access_token(&store, &srv.url, false, WAIT)
        .await
        .expect("refresh");
    assert_eq!(token, "access-1");
    assert_eq!(
        srv.forms()[0],
        form(&[
            ("grant_type", "refresh_token"),
            ("client_id", "oaiapp_test"),
            ("refresh_token", "refresh-0"),
            ("resource", RESOURCE),
        ])
    );
    assert_eq!(account(&store)["refresh_token"], "refresh-1");
    assert_eq!(
        auth::access_token(&store, &srv.url, false, WAIT)
            .await
            .expect("cached"),
        "access-1"
    );
    assert_eq!(srv.forms().len(), 1);
}

#[tokio::test]
async fn forced_refresh_replaces_a_still_valid_token() {
    let srv = FakeAuth::start();
    let (_dir, store) = temp_store();
    signed_in(&store, 3600.0);

    assert_eq!(
        auth::access_token(&store, &srv.url, true, WAIT)
            .await
            .expect("forced refresh"),
        "access-1"
    );
    assert_eq!(srv.forms().len(), 1);
}

#[tokio::test]
async fn two_callers_refresh_under_the_lock_only_once() {
    let srv = FakeAuth::start();
    srv.rotate_refresh_tokens(Duration::from_millis(100));
    let (_dir, store) = temp_store();
    signed_in(&store, 10.0);

    let (first, second) = tokio::join!(
        auth::access_token(&store, &srv.url, false, WAIT),
        auth::access_token(&store, &srv.url, false, WAIT),
    );
    assert_eq!(first.expect("first refresh"), "access-1");
    assert_eq!(second.expect("second sees the rotated token"), "access-1");
    assert_eq!(srv.forms().len(), 1);
    assert_eq!(account(&store)["refresh_token"], "refresh-1");
}

#[tokio::test]
async fn terminal_refresh_error_clears_tokens_but_keeps_the_registration() {
    let srv = FakeAuth::start();
    srv.fail_refresh("refresh_token_reused");
    let (_dir, store) = temp_store();
    signed_in(&store, 10.0);

    let error = auth::access_token(&store, &srv.url, false, WAIT)
        .await
        .expect_err("terminal refresh error");
    assert!(error.is_need_login());
    assert!(matches!(&error, Error::NeedLogin(message) if message.contains("no longer valid")));
    let account = account(&store);
    assert!(account.get("refresh_token").is_none());
    assert!(account.get("access_token").is_none());
    assert_eq!(account["client_id"], "oaiapp_test");
}

#[tokio::test]
async fn a_refresh_error_cannot_echo_credentials_or_clear_a_retriable_sign_in() {
    let srv = FakeAuth::start();
    srv.fail_refresh("sensitive-fixture-text");
    let (_dir, store) = temp_store();
    signed_in(&store, 10.0);

    let error = auth::access_token(&store, &srv.url, false, WAIT)
        .await
        .expect_err("refresh failed");
    assert_eq!(
        error.to_string(),
        "token refresh failed (HTTP 400, no error code)"
    );
    assert!(store.has_login().unwrap());
}

#[tokio::test]
async fn logout_revokes_the_refresh_token_and_keeps_the_registration() {
    let srv = FakeAuth::start();
    let (_dir, store) = temp_store();
    signed_in(&store, 3600.0);
    let host = store.host_id().unwrap();

    assert!(auth::logout(&store, &srv.url, WAIT).await.expect("logout"));
    assert_eq!(
        srv.revoked()[0],
        form(&[
            ("token", "refresh-0"),
            ("token_type_hint", "refresh_token"),
            ("client_id", "oaiapp_test"),
        ])
    );
    let account = account(&store);
    assert!(account.get("refresh_token").is_none());
    assert_eq!(account["client_id"], "oaiapp_test");
    assert_eq!(store.host_id().unwrap(), host);
}

#[tokio::test]
async fn list_models_shows_only_listed_plan_models_and_reads_api_key_lists() {
    let srv = FakeAuth::start();
    let models = auth::list_models(&format!("{}/v1", srv.url), "t", WAIT)
        .await
        .expect("plan models");
    assert_eq!(
        models,
        vec![Model {
            slug: "gpt-6.1-sol".to_owned(),
            name: "GPT-6.1 Sol".to_owned(),
        }]
    );

    srv.use_api_key_models();
    let models = auth::list_models(&format!("{}/v1", srv.url), "sk-test", WAIT)
        .await
        .expect("api key models");
    assert_eq!(
        models,
        vec![Model {
            slug: "gpt-x".to_owned(),
            name: "gpt-x".to_owned(),
        }]
    );
}

#[tokio::test]
async fn a_sign_in_timeout_reports_a_redacted_error() {
    let (_dir, store) = temp_store();
    let options = LoginOptions {
        port: 0,
        timeout: Duration::from_millis(50),
        ..Default::default()
    };
    let error = auth::login(&store, "http://127.0.0.1:1", options)
        .await
        .expect_err("timeout");

    assert!(matches!(&error, Error::Auth(message) if message.contains("timed out")));
    assert_eq!(store.load().unwrap().as_map()["active"], Value::Null);
}

#[tokio::test]
async fn sign_in_does_not_echo_untrusted_callback_errors() {
    let (_dir, store) = temp_store();
    let open = |url: &str| {
        let query = query_of(url);
        let target = format!(
            "{}?state={}&error=sensitive-fixture-text",
            query["redirect_uri"], query["state"]
        );
        tokio::spawn(async move {
            let _ = reqwest::get(target).await;
        });
    };
    let options = LoginOptions {
        port: 0,
        timeout: WAIT,
        open_browser: Some(&open),
        ..Default::default()
    };
    let error = auth::login(&store, "http://127.0.0.1:1", options)
        .await
        .expect_err("callback failure");
    assert_eq!(
        error.to_string(),
        "ChatGPT sign-in was not completed (unknown error)"
    );
    assert!(!store.has_login().unwrap());
}

#[tokio::test]
async fn a_missing_sign_in_reports_need_login() {
    let (_dir, store) = temp_store();
    let error = auth::access_token(&store, "http://127.0.0.1:1", false, WAIT)
        .await
        .expect_err("need login");

    assert!(error.is_need_login());
}

async fn login(
    store: &Store,
    srv: &FakeAuth,
    browser: &Browser,
) -> auth::Result<(Map<String, Value>, bool)> {
    let open = |url: &str| browser.open(url);
    let notify = |_: &str| {};
    auth::login(
        store,
        &srv.url,
        LoginOptions {
            port: 0,
            open_browser: Some(&open),
            notify: Some(&notify),
            ..Default::default()
        },
    )
    .await
}

fn temp_store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().expect("temporary home");
    let store = Store::new(dir.path().join("profile"));
    (dir, store)
}

fn signed_in(store: &Store, expires_in: f64) {
    let record = json!({
        "subject": "user-1",
        "email": "dev@example.com",
        "client_id": "oaiapp_test",
        "access_token": "access-0",
        "refresh_token": "refresh-0",
        "expires_at": now() + expires_in,
        "plan_usage": true,
        "scopes": ["chatgpt.tokens.use.direct"],
    });
    let data = json!({"active": "user-1", "accounts": {"user-1": record}});
    write_private(&store.path(), data.to_string().as_bytes()).expect("write credentials");
}

fn account(store: &Store) -> Map<String, Value> {
    let auth = store.load().expect("load credentials");
    auth.active_account()
        .expect("active account")
        .cloned()
        .expect("account record")
}

fn mode(path: impl AsRef<Path>) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

fn form(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

struct Browser {
    state: Arc<Mutex<FakeState>>,
    handle: tokio::runtime::Handle,
    seen: Arc<Mutex<BTreeMap<String, String>>>,
    client_id: Option<String>,
    forged: bool,
}

impl Browser {
    fn new(
        srv: &FakeAuth,
        seen: Arc<Mutex<BTreeMap<String, String>>>,
        client_id: Option<&str>,
        forged: bool,
    ) -> Self {
        Self {
            state: srv.state.clone(),
            handle: tokio::runtime::Handle::current(),
            seen,
            client_id: client_id.map(str::to_owned),
            forged,
        }
    }

    fn open(&self, url: &str) {
        let query = query_of(url);
        self.seen.lock().unwrap().extend(query.clone());
        {
            let mut state = self.state.lock().unwrap();
            if state.pinned_nonce.is_none() {
                state.nonce = query.get("nonce").cloned();
            }
        }
        let redirect = query["redirect_uri"].clone();
        let state = query["state"].clone();
        if self.forged {
            self.fetch(format!("{redirect}?code=code-1&state=forged"));
        }
        let mut target = format!("{redirect}?code=code-1&state={state}");
        if let Some(client_id) = &self.client_id {
            target.push_str(&format!("&client_id={client_id}"));
        }
        self.fetch(target);
    }

    fn fetch(&self, target: String) {
        self.handle.spawn(async move {
            let _ = reqwest::Client::new().get(target).send().await;
        });
    }
}

#[derive(Clone)]
struct FakeState {
    scope: String,
    forms: Vec<BTreeMap<String, String>>,
    revoked: Vec<BTreeMap<String, String>>,
    nonce: Option<String>,
    pinned_nonce: Option<String>,
    refresh_error: Option<String>,
    rotate: bool,
    refresh_delay: Duration,
    issued: usize,
    valid_refresh: String,
    api_key_models: bool,
}

struct FakeAuth {
    url: String,
    state: Arc<Mutex<FakeState>>,
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeAuth {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake auth listener");
        let address = listener.local_addr().expect("fake auth address");
        let url = format!("http://{address}");
        let state = Arc::new(Mutex::new(FakeState {
            scope: SCOPE.to_owned(),
            forms: Vec::new(),
            revoked: Vec::new(),
            nonce: None,
            pinned_nonce: None,
            refresh_error: None,
            rotate: false,
            refresh_delay: Duration::ZERO,
            issued: 0,
            valid_refresh: "refresh-0".to_owned(),
            api_key_models: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = state.clone();
        let thread_stop = stop.clone();
        let thread_url = url.clone();
        let thread = thread::spawn(move || serve(listener, thread_state, thread_stop, thread_url));
        Self {
            url,
            state,
            address,
            stop,
            thread: Some(thread),
        }
    }

    fn forms(&self) -> Vec<BTreeMap<String, String>> {
        self.state.lock().unwrap().forms.clone()
    }

    fn revoked(&self) -> Vec<BTreeMap<String, String>> {
        self.state.lock().unwrap().revoked.clone()
    }

    fn set_scope(&self, scope: &str) {
        self.state.lock().unwrap().scope = scope.to_owned();
    }

    fn pin_nonce(&self, nonce: &str) {
        self.state.lock().unwrap().pinned_nonce = Some(nonce.to_owned());
    }

    fn fail_refresh(&self, code: &str) {
        self.state.lock().unwrap().refresh_error = Some(code.to_owned());
    }

    fn rotate_refresh_tokens(&self, delay: Duration) {
        let mut state = self.state.lock().unwrap();
        state.rotate = true;
        state.refresh_delay = delay;
    }

    fn use_api_key_models(&self) {
        self.state.lock().unwrap().api_key_models = true;
    }
}

impl Drop for FakeAuth {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(listener: TcpListener, state: Arc<Mutex<FakeState>>, stop: Arc<AtomicBool>, url: String) {
    let _ = listener.set_nonblocking(true);
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream
                    .set_nonblocking(false)
                    .expect("blocking fixture connection");
                let _ = stream.set_read_timeout(Some(WAIT));
                let _ = stream.set_write_timeout(Some(WAIT));
                handle(&mut stream, &state, &url);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return,
        }
    }
}

fn handle(stream: &mut TcpStream, state: &Arc<Mutex<FakeState>>, url: &str) {
    let Some((method, target, body)) = read_request(stream) else {
        return;
    };
    if method == "POST" && target == "/oauth/revoke" {
        state.lock().unwrap().revoked.push(parse_form(&body));
        write_response(stream, 200, "application/json", "");
        return;
    }
    if method == "POST" && target == "/api/accounts/oauth/token" {
        let (status, value) = token_response(state, &parse_form(&body), url);
        write_response(stream, status, "application/json", &value.to_string());
        return;
    }
    let value = match target.as_str() {
        "/.well-known/openid-configuration" => {
            json!({"revocation_endpoint": format!("{url}/oauth/revoke")})
        }
        "/v1/models" => {
            if state.lock().unwrap().api_key_models {
                json!({"data": [{"id": "gpt-x"}, {"object": "model"}]})
            } else {
                json!({"models": [
                    {"slug": "gpt-6.1-sol", "display_name": "GPT-6.1 Sol", "visibility": "list"},
                    {"slug": "internal-x", "display_name": "X", "visibility": "hide"},
                ]})
            }
        }
        _ => {
            write_response(stream, 404, "application/json", r#"{"error":"not found"}"#);
            return;
        }
    };
    write_response(stream, 200, "application/json", &value.to_string());
}

fn token_response(
    state: &Arc<Mutex<FakeState>>,
    form: &BTreeMap<String, String>,
    url: &str,
) -> (u16, Value) {
    let mut state = state.lock().unwrap();
    state.forms.push(form.clone());
    let refresh = form.get("grant_type").map(String::as_str) == Some("refresh_token");
    if refresh {
        if let Some(error) = state.refresh_error.clone() {
            return (400, json!({"error": error}));
        }
        if state.rotate
            && form.get("refresh_token").map(String::as_str) != Some(state.valid_refresh.as_str())
        {
            return (400, json!({"error": "refresh_token_reused"}));
        }
    }
    state.issued += 1;
    let issued = state.issued;
    if state.rotate {
        state.valid_refresh = format!("refresh-{issued}");
    }
    let delay = state.refresh_delay;
    let scope = state.scope.clone();
    let nonce = state.pinned_nonce.clone().or_else(|| state.nonce.clone());
    drop(state);
    if refresh && !delay.is_zero() {
        thread::sleep(delay);
    }
    let id_token = fake_jwt(json!({
        "iss": url,
        "aud": "oaiapp_test",
        "sub": "user-1",
        "email": "dev@example.com",
        "nonce": nonce,
        "exp": now() + 3600.0,
    }));
    (
        200,
        json!({
            "access_token": format!("access-{issued}"),
            "refresh_token": format!("refresh-{issued}"),
            "id_token": id_token,
            "token_type": "Bearer",
            "expires_in": 3600,
            "scope": scope,
        }),
    )
}

fn fake_jwt(claims: Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"alg": "none"})).unwrap());
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
    format!("{header}.{payload}.sig")
}

fn read_request(stream: &mut TcpStream) -> Option<(String, String, String)> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 * 1024 {
            return None;
        }
        stream.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.split("\r\n");
    let mut start = lines.next()?.split_whitespace();
    let method = start.next()?.to_owned();
    let target = start.next()?.to_owned();
    let mut length = 0;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0u8; length];
    if length > 0 {
        stream.read_exact(&mut body).ok()?;
    }
    Some((method, target, String::from_utf8(body).ok()?))
}

fn write_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn query_of(url: &str) -> BTreeMap<String, String> {
    let query = url.split_once('?').map(|(_, query)| query).unwrap_or("");
    parse_form(query)
}

fn parse_form(body: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for pair in body.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if value.is_empty() {
            continue;
        }
        out.entry(decode(key)).or_insert_with(|| decode(value));
    }
    out
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => out.push(b' '),
            b'%' if index + 2 < bytes.len() => match (hex(bytes[index + 1]), hex(bytes[index + 2]))
            {
                (Some(high), Some(low)) => {
                    out.push((high << 4) | low);
                    index += 3;
                    continue;
                }
                _ => out.push(b'%'),
            },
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
