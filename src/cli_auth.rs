//! `freehand login`, `logout` and `status`: ChatGPT sign-in through the native OAuth runtime, API
//! keys saved under their environment variable's name, and a credential summary that shows no
//! secret. A key is read without echo on a terminal, or from the first standard-input line when
//! there is no terminal, and is stored only in `auth.json`.

use std::error::Error;
use std::io::{self, IsTerminal, Write};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use freehand::runtime::auth::{self, LoginOptions};
use freehand::runtime::config::{self, SERVICES, Service};
use freehand::runtime::providers::copilot;
use freehand::storage::auth::Store;
use freehand::storage::settings;
use serde_json::{Map, Value};

const USAGE_URL: &str = "https://chatgpt.com/settings/usage";
const CHATGPT: &str = "chatgpt";

fn service_ids() -> impl Iterator<Item = &'static str> {
    [CHATGPT, config::COPILOT]
        .into_iter()
        .chain(SERVICES.iter().map(|service| service.id))
}

pub fn service_choices() -> clap::builder::PossibleValuesParser {
    clap::builder::PossibleValuesParser::new(service_ids())
}

pub struct LoginArgs {
    pub service: String,
    pub key_env: Option<String>,
    pub make_default: bool,
    pub new_account: bool,
    pub port: u16,
    pub no_browser: bool,
}

pub async fn login(home: &Path, args: LoginArgs) -> Result<i32, Box<dyn Error>> {
    let key_env = args.key_env.as_deref().filter(|name| !name.is_empty());
    if let Some(name) = key_env {
        return login_key(home, name, None, false);
    }
    if args.service == CHATGPT {
        return login_chatgpt(home, &args).await;
    }
    if args.service == config::COPILOT {
        return login_copilot(home, &args).await;
    }
    let Some(service) = service(&args.service) else {
        return invalid_service(&args.service);
    };
    login_key(home, service.api_key_env, Some(service), args.make_default)
}

async fn login_copilot(home: &Path, args: &LoginArgs) -> Result<i32, Box<dyn Error>> {
    println!("Starting the official Copilot runtime (first use may download it).");
    let no_browser = args.no_browser;
    let result = tokio::task::spawn_blocking(move || {
        copilot::Client::new().login(|event| {
            let Some(login) = event.get("login") else {
                return;
            };
            let (Some(url), Some(code)) = (
                login.get("url").and_then(Value::as_str),
                login.get("code").and_then(Value::as_str),
            ) else {
                return;
            };
            println!("Open {url} and enter code {code}.");
            let _ = io::stdout().flush();
            if !no_browser {
                open_browser(url);
            }
        })
    })
    .await?;
    match result {
        Ok(status) => {
            if !truthy(status.get("authenticated")) {
                eprintln!("GitHub Copilot sign-in was not completed.");
                return Ok(1);
            }
            let login = status
                .get("login")
                .and_then(Value::as_str)
                .filter(|login| !login.is_empty())
                .unwrap_or("your GitHub account");
            println!("Signed in with GitHub Copilot as {login}.");
            println!(
                "Requests use your Copilot subscription and are subject to its usage limits and billing."
            );
            if args.make_default {
                set_default(home, config::COPILOT, &[])?;
            } else {
                println!(
                    "Use `freehand --provider copilot`, or sign in with --default for new sessions."
                );
            }
            Ok(0)
        }
        Err(error) => {
            eprintln!("Copilot sign-in failed: {error}");
            Ok(1)
        }
    }
}

async fn login_chatgpt(home: &Path, args: &LoginArgs) -> Result<i32, Box<dyn Error>> {
    let store = Store::new(home);
    let hint = remote_hint(args.port);
    if let Some(hint) = &hint {
        eprintln!("{hint}");
    }
    let notify = |message: &str| {
        println!("{message}");
        let _ = io::stdout().flush();
    };
    let opener = |url: &str| open_browser(url);
    let open_browser = (!args.no_browser && hint.is_none()).then_some(&opener as &dyn Fn(&str));
    let result = auth::login(
        &store,
        &auth::auth_base(),
        LoginOptions {
            new_account: args.new_account,
            port: args.port,
            timeout: auth::LOGIN_TIMEOUT,
            open_browser,
            notify: Some(&notify),
        },
    )
    .await;
    let (account, first) = match result {
        Ok(result) => result,
        Err(error) => {
            eprintln!("Sign-in failed: {error}");
            return Ok(1);
        }
    };
    let who = account
        .get("email")
        .and_then(Value::as_str)
        .filter(|email| !email.is_empty())
        .or_else(|| account.get("subject").and_then(Value::as_str))
        .unwrap_or("your ChatGPT account");
    println!("Signed in with ChatGPT as {who}.");
    if !truthy(account.get("plan_usage")) {
        println!(
            "Plan usage was not granted, so Freehand cannot use your ChatGPT plan with this sign-in. Run \
             `freehand login` again and allow it, or use your own API key (`freehand login openai`)."
        );
        return Ok(1);
    }
    if first {
        println!(
            "\nYou're using your ChatGPT plan\nFreehand's requests count toward your ChatGPT plan usage. You can cap \
             Freehand's weekly share or check your usage at {USAGE_URL}\n"
        );
    }
    println!("Using ChatGPT plan · Manage usage: {USAGE_URL}");
    if args.make_default {
        set_default(home, auth::RESPONSES_PROVIDER, &[])?;
    }
    Ok(0)
}

fn login_key(
    home: &Path,
    name: &str,
    service: Option<&Service>,
    make_default: bool,
) -> Result<i32, Box<dyn Error>> {
    let label = service.map_or(name, |service| service.label);
    let key = match read_secret(label)? {
        Secret::Key(key) => key,
        Secret::Empty => {
            eprintln!("No key given; nothing was saved.");
            return Ok(1);
        }
        // Ctrl-C: nothing of the partial key was printed or saved, and the caller exits as the
        // Python prompt did after KeyboardInterrupt.
        Secret::Cancelled => return Ok(1),
    };
    let store = Store::new(home);
    // Decided before this key is saved, as `save_key` did: the credential being added is not one
    // of the "other" credentials that keeps the current provider default.
    let others = store.has_login().unwrap_or(false)
        || SERVICES
            .iter()
            .any(|service| key_present(&store, service.api_key_env));
    store.set_api_key(name, Some(&key))?;
    println!(
        "Saved in {} (only your account can read it). It is used when {name} is not set in the environment.",
        store.path().display()
    );
    let Some(service) = service else {
        println!("Name it in the settings that use it: \"api_key_env\": \"{name}\".");
        return Ok(0);
    };

    let settings = settings::load(home);
    let current = settings::provider(&settings).unwrap_or("openai-responses");
    let same = current == service.provider && preset_matches(service, &settings);
    if make_default || (!same && !others) {
        set_default(home, service.provider, &preset_overrides(service))?;
        println!("New sessions use {}.", service.label);
    } else if !same {
        let mut suggestion = format!("Use it with `freehand --provider {}`", service.provider);
        if let Some(base) = service.api_base {
            suggestion.push_str(&format!(" --api-base {base}"));
        }
        suggestion.push_str(&format!(
            " --api-key-env {name}, or make it the default: `freehand login {} --default`.",
            service.id
        ));
        println!("{suggestion}");
    }
    Ok(0)
}

pub async fn logout(home: &Path, id: &str, key_env: Option<&str>) -> Result<i32, Box<dyn Error>> {
    let key_env = key_env.filter(|name| !name.is_empty());
    if let Some(name) = key_env {
        return remove_key(home, name, name);
    }
    if id == config::COPILOT {
        return match tokio::task::spawn_blocking(|| copilot::Client::new().logout()).await? {
            Ok(status) => {
                println!(
                    "Removed the active Copilot-managed sign-in. Credentials are managed by the official runtime."
                );
                if truthy(status.get("authenticated")) {
                    println!(
                        "Another credential source remains active; check COPILOT_GITHUB_TOKEN, GH_TOKEN and gh auth."
                    );
                }
                println!(
                    "To revoke authorization, use GitHub Settings > Applications > Authorized OAuth Apps."
                );
                Ok(0)
            }
            Err(error) => {
                eprintln!("Copilot sign-out failed: {error}");
                Ok(1)
            }
        };
    }
    if id != CHATGPT {
        let Some(service) = service(id) else {
            return invalid_service(id);
        };
        return remove_key(home, service.api_key_env, service.label);
    }
    let store = Store::new(home);
    let saved = store.load()?;
    let signed_in = saved
        .active_account()?
        .and_then(|account| account.get("refresh_token"))
        .is_some_and(|value| truthy(Some(value)));
    if !signed_in {
        println!("Not signed in.");
        return Ok(0);
    }
    match auth::logout(&store, &auth::auth_base(), auth::HTTP_TIMEOUT).await {
        Ok(true) => println!("Signed out; the refresh token was revoked."),
        Ok(false) => println!(
            "Signed out locally, but revocation could not be confirmed. To be sure, disconnect Freehand in ChatGPT \
             Settings > Security and login > Sign in with ChatGPT."
        ),
        Err(error) => {
            eprintln!("Sign-out failed: {error}");
            return Ok(1);
        }
    }
    Ok(0)
}

fn remove_key(home: &Path, name: &str, label: &str) -> Result<i32, Box<dyn Error>> {
    let store = Store::new(home);
    if store.set_api_key(name, None)? {
        println!("Removed the saved {label} API key.");
    } else {
        println!("No {label} API key is saved.");
    }
    Ok(0)
}

/// Every credential the profile has, without showing any of them. Exit 0 when one is usable.
pub fn status(home: &Path) -> Result<i32, Box<dyn Error>> {
    let store = Store::new(home);
    let auth = store.load()?;
    let account = auth.active_account()?;
    let signed_in = account
        .and_then(|account| account.get("refresh_token"))
        .is_some_and(|value| truthy(Some(value)));
    if signed_in {
        let account = account.expect("a signed-in account");
        let who = account
            .get("email")
            .and_then(Value::as_str)
            .filter(|email| !email.is_empty())
            .or_else(|| account.get("subject").and_then(Value::as_str))
            .unwrap_or("your ChatGPT account");
        println!("Signed in with ChatGPT as {who}");
        if truthy(account.get("plan_usage")) {
            println!("Using ChatGPT plan · Manage usage: {USAGE_URL}");
        } else {
            println!(
                "Plan usage is not enabled for this sign-in; run `freehand login` again and allow it."
            );
        }
        let left = account
            .get("expires_at")
            .and_then(Value::as_f64)
            .map_or(0.0, |expires| expires - now());
        if left > 0.0 {
            println!(
                "Access token: valid for {} min (refreshed automatically)",
                (left / 60.0).floor() as i64
            );
        } else {
            println!("Access token: expired (refreshed automatically)");
        }
    } else {
        println!("Not signed in with ChatGPT (`freehand login`).");
    }

    let saved = store.api_keys().unwrap_or_default();
    let mut names: Vec<String> = SERVICES
        .iter()
        .map(|service| service.api_key_env.to_owned())
        .collect();
    names.extend(saved.keys().cloned());
    names.sort();
    names.dedup();
    let mut found = 0;
    for name in names {
        let in_environment = std::env::var(&name)
            .ok()
            .is_some_and(|value| !value.is_empty());
        if in_environment || saved.get(&name).is_some_and(|value| !value.is_empty()) {
            found += 1;
            println!(
                "API key {name}: {}",
                if in_environment {
                    "environment"
                } else {
                    "saved"
                }
            );
        }
    }
    if found == 0 {
        println!(
            "No API keys (`freehand login openai`, `freehand login anthropic`, or the environment)."
        );
    }
    let copilot_ready = copilot::ready();
    if copilot_ready {
        println!("GitHub Copilot: configured (official runtime verifies credentials when used).");
    }

    let settings = settings::load(home);
    let provider = settings::provider(&settings).unwrap_or("openai-responses");
    println!(
        "Provider of new sessions: {provider}{}",
        if settings::gateway(&settings).is_some() {
            " (through the gateway in config.json)"
        } else {
            ""
        }
    );
    println!("Credentials: {}", store.path().display());
    Ok(if signed_in || found > 0 || copilot_ready {
        0
    } else {
        1
    })
}

fn service(id: &str) -> Option<&'static Service> {
    SERVICES.iter().find(|service| service.id == id)
}

fn invalid_service(service: &str) -> Result<i32, Box<dyn Error>> {
    let choices = service_ids().collect::<Vec<_>>().join(", ");
    eprintln!("invalid choice: '{service}' (choose from {choices})");
    Ok(2)
}

fn preset_overrides(service: &Service) -> Vec<(&'static str, Value)> {
    let mut extra = Vec::new();
    if service.provider == config::CHAT {
        if let Some(base) = service.api_base {
            extra.push(("api_base", Value::String(base.to_owned())));
        }
        extra.push(("api_key_env", Value::String(service.api_key_env.to_owned())));
        if let Some(model) = service.model {
            extra.push(("model", Value::String(model.to_owned())));
        }
    }
    extra
}

fn preset_matches(service: &Service, settings: &Map<String, Value>) -> bool {
    service.provider != config::CHAT
        || (settings.get("api_key_env").and_then(Value::as_str) == Some(service.api_key_env)
            && service
                .api_base
                .is_none_or(|base| settings.get("api_base").and_then(Value::as_str) == Some(base)))
}

/// Set the provider of new sessions. Only the provider-specific keys are replaced, so unrelated
/// settings and connection profiles survive.
fn set_default(
    home: &Path,
    provider: &str,
    extra: &[(&str, Value)],
) -> Result<(), settings::Error> {
    settings::update(home, |settings| {
        for key in settings::PROVIDER_SETTINGS {
            settings.remove(*key);
        }
        settings.insert("provider".to_owned(), Value::String(provider.to_owned()));
        for (key, value) in extra {
            settings.insert((*key).to_owned(), value.clone());
        }
        settings::sync_connection(settings);
        Ok(())
    })
}

enum Secret {
    Key(String),
    Empty,
    Cancelled,
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

/// The first standard-input line without a terminal echo, as `getpass` reads it; a pipe gives its
/// first line instead. On a terminal a real Ctrl-C cancels instead of killing the process, and the
/// interrupted read restores the echo before returning. Nothing typed here is printed or saved.
fn read_secret(label: &str) -> io::Result<Secret> {
    if !io::stdin().is_terminal() {
        let mut line = String::new();
        let read = io::stdin().read_line(&mut line)?;
        if read == 0 {
            return Ok(Secret::Empty);
        }
        let key = line.trim().to_owned();
        return Ok(if key.is_empty() {
            Secret::Empty
        } else {
            Secret::Key(key)
        });
    }

    let _signals = SignalGuard::install()?;
    let _echo = EchoOff::new()?;
    print!("{label} API key (not shown): ");
    io::stdout().flush()?;
    let fd = io::stdin().as_raw_fd();
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        let count = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if count < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                if INTERRUPTED.load(Ordering::SeqCst) {
                    println!();
                    return Ok(Secret::Cancelled);
                }
                continue;
            }
            return Err(error);
        }
        if count == 0 {
            println!();
            return Ok(Secret::Empty);
        }
        bytes.extend_from_slice(&buffer[..count as usize]);
        if INTERRUPTED.load(Ordering::SeqCst) {
            println!();
            return Ok(Secret::Cancelled);
        }
        if bytes.contains(&b'\n') {
            break;
        }
    }
    println!();
    if INTERRUPTED.load(Ordering::SeqCst) {
        return Ok(Secret::Cancelled);
    }
    let key = String::from_utf8_lossy(&bytes).trim().to_owned();
    Ok(if key.is_empty() {
        Secret::Empty
    } else {
        Secret::Key(key)
    })
}

/// A SIGINT handler without `SA_RESTART`, so the blocked terminal read returns `EINTR` and the
/// prompt can clean up; the previous disposition is put back when the prompt ends.
struct SignalGuard {
    previous: libc::sigaction,
}

impl SignalGuard {
    fn install() -> io::Result<Self> {
        INTERRUPTED.store(false, Ordering::SeqCst);
        unsafe {
            let mut action = std::mem::zeroed::<libc::sigaction>();
            action.sa_sigaction = on_interrupt as *const () as libc::sighandler_t;
            action.sa_flags = 0;
            libc::sigemptyset(&mut action.sa_mask);
            let mut previous = std::mem::zeroed::<libc::sigaction>();
            if libc::sigaction(libc::SIGINT, &action, &mut previous) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { previous })
        }
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        unsafe {
            libc::sigaction(libc::SIGINT, &self.previous, std::ptr::null_mut());
        }
    }
}

struct EchoOff {
    saved: libc::termios,
}

impl EchoOff {
    fn new() -> io::Result<Self> {
        let fd = io::stdin().as_raw_fd();
        let mut current = unsafe { std::mem::zeroed::<libc::termios>() };
        if unsafe { libc::tcgetattr(fd, &mut current) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let saved = current;
        current.c_lflag &= !libc::ECHO;
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &current) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { saved })
    }
}

impl Drop for EchoOff {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(io::stdin().as_raw_fd(), libc::TCSANOW, &self.saved);
        }
    }
}

fn key_present(store: &Store, env: &str) -> bool {
    std::env::var(env)
        .ok()
        .is_some_and(|value| !value.is_empty())
        || store
            .api_keys()
            .unwrap_or_default()
            .get(env)
            .is_some_and(|value| !value.is_empty())
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        _ => false,
    }
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn remote_hint(port: u16) -> Option<String> {
    if std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some() {
        return Some(format!(
            "This is a remote machine: the sign-in ends at 127.0.0.1:{port} here. Forward that port from your own \
             computer first (ssh -L {port}:127.0.0.1:{port} <this host>), then open the link there."
        ));
    }
    if Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists() {
        return Some(format!(
            "This is a container: the sign-in ends at 127.0.0.1:{port} inside it, which your browser cannot reach. \
             Sign in on your own machine instead (see docs/container.md), or publish the port."
        ));
    }
    None
}

fn open_browser(url: &str) {
    let program = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}
