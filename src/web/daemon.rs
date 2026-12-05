//! The browser interface's server kept running in the background, ported from `freehand/daemon.py`.
//!
//! A native `freehand web` process is found through `<profile>/web.json`, which holds its address,
//! token, pid and build. Opening the app again reuses a server of the same build, replaces an idle
//! older one, and keeps a busy older one so an update never cuts a running turn. The server says
//! where it is before it serves, ends after [`idle_seconds`] without work or a page, and removes its
//! own record on the way out.
//!
//! Discovery uses the same loopback HTTP boundary as the browser, with redirects and proxies disabled.

use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::{Client, Method, Response, redirect};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;

use crate::storage::{home, write_private};
use crate::web::{Server, VERSION, app_routes, make_server};

/// How long a server with nothing running and no page open stays up (`FREEHAND_WEB_IDLE_S` for tests).
pub const DEFAULT_IDLE_S: f64 = 600.0;
/// How long `ensure` waits for a spawned server to answer at its recorded address.
const START_TIMEOUT_S: f64 = 45.0;
/// How long one discovery request may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
/// How often discovery polls state, and how long it waits for an older server to stop.
const POLL: Duration = Duration::from_millis(100);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// A log larger than this is rotated before the next spawned server appends to it.
const LOG_MAX_BYTES: u64 = 5_000_000;

/// The discovery record, readable by this account only because it carries the per-server token.
#[derive(Debug, Deserialize, Serialize)]
pub struct State {
    pub url: String,
    pub token: String,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub started: f64,
}

/// What the desktop app needs: where to connect and whether that is the current build.
#[derive(Debug, Serialize)]
pub struct Ensure {
    pub url: String,
    pub version: String,
    pub reused: bool,
    pub stale: bool,
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// An older server answered, but refused to stop for a reason other than being busy.
    Refused(u16),
    NotStarted(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => error.fmt(formatter),
            Self::Refused(code) => {
                write!(formatter, "the background server refused to stop ({code})")
            }
            Self::NotStarted(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug)]
enum CallError {
    Io,
    Status(u16),
    Protocol,
}

pub fn state_path() -> io::Result<PathBuf> {
    Ok(home()?.join("web.json"))
}

/// `FREEHAND_WEB_IDLE_S`, with the production default when unset or unreadable.
pub fn idle_seconds() -> f64 {
    env::var("FREEHAND_WEB_IDLE_S")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(DEFAULT_IDLE_S)
}

/// What this installation's code is: the executable bytes, unless a test names two builds.
pub fn build_id() -> io::Result<String> {
    if let Ok(build) = env::var("FREEHAND_WEB_BUILD")
        && !build.is_empty()
    {
        return Ok(build);
    }
    let mut executable = File::open(env::current_exe()?)?;
    let mut hasher = Sha256::new();
    let mut block = [0_u8; 64 * 1024];
    loop {
        let read = executable.read(&mut block)?;
        if read == 0 {
            break;
        }
        hasher.update(&block[..read]);
    }
    Ok(format!("{:x}", hasher.finalize())[..16].to_owned())
}

/// The record of a running background server, or `None` when nothing usable is recorded.
pub fn read_state() -> Option<State> {
    let raw = fs::read(state_path().ok()?).ok()?;
    let state: State = serde_json::from_slice(&raw).ok()?;
    (!state.url.is_empty() && !state.token.is_empty()).then_some(state)
}

/// The address of a background server of this build, started when there is none.
pub fn ensure(cwd: impl AsRef<Path>) -> Result<Ensure, Error> {
    runtime()?.block_on(ensure_async(cwd.as_ref()))
}

async fn ensure_async(cwd: &Path) -> Result<Ensure, Error> {
    let client = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .timeout(CALL_TIMEOUT)
        .build()
        .map_err(io::Error::other)?;
    let build = build_id()?;
    let state = read_state();
    let answer = match state.as_ref() {
        Some(state) => ping(&client, state).await,
        None => None,
    };
    if let (Some(state), Some(answer)) = (state.as_ref(), answer) {
        if answer.build == build {
            return Ok(Ensure {
                url: state.url.clone(),
                version: VERSION.to_owned(),
                reused: true,
                stale: false,
            });
        }
        if answer.busy {
            return Ok(Ensure {
                url: state.url.clone(),
                version: answer.version,
                reused: true,
                stale: true,
            });
        }
        match call(&client, state, Method::POST, "/api/shutdown").await {
            Ok(_) => {}
            Err(CallError::Status(409)) => {
                // A turn started after the ping: keep tracking this server instead of starting a second one.
                return Ok(Ensure {
                    url: state.url.clone(),
                    version: answer.version,
                    reused: true,
                    stale: true,
                });
            }
            Err(CallError::Status(code)) => return Err(Error::Refused(code)),
            // Older servers can exit before the shutdown response finishes arriving.
            Err(_) => {}
        }
        let end = Instant::now() + STOP_TIMEOUT;
        while Instant::now() < end && ping(&client, state).await.is_some() {
            tokio::time::sleep(POLL).await;
        }
    }

    let home = home()?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&home)?;
    let log_path = home.join("web.log");
    if fs::metadata(&log_path).is_ok_and(|metadata| metadata.len() > LOG_MAX_BYTES) {
        let _ = fs::rename(&log_path, home.join("web.log.1"));
    }
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&log_path)?;
    let mut command = Command::new(env::current_exe()?);
    command
        .args(["web", "--daemon"])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    // Its own session, like `start_new_session`: it outlives the app that started it.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    command.spawn()?;

    let end = Instant::now() + Duration::from_secs_f64(START_TIMEOUT_S);
    while Instant::now() < end {
        if let Some(state) = read_state()
            && state.build == build
            && ping(&client, &state).await.is_some()
        {
            return Ok(Ensure {
                url: state.url,
                version: VERSION.to_owned(),
                reused: false,
                stale: false,
            });
        }
        tokio::time::sleep(POLL).await;
    }
    Err(Error::NotStarted(format!(
        "the background server did not start; see {}{}",
        log_path.display(),
        log_tail(&log_path)
    )))
}

/// Run as the background server: say where in `web.json`, serve until idle or asked, then clean up.
pub fn serve(cwd: impl AsRef<Path>) -> io::Result<()> {
    let server = make_server(cwd, 0)?;
    let build = build_id()?;
    let hub = server.hub().clone();
    hub.set_build(build.clone());
    let state = State {
        url: server.address(),
        token: hub.token().to_owned(),
        pid: std::process::id(),
        build,
        version: VERSION.to_owned(),
        started: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs_f64(),
    };
    let path = state_path()?;
    write_private(
        &path,
        &serde_json::to_vec(&state).map_err(io::Error::other)?,
    )?;

    let runtime = runtime()?;
    let result = runtime.block_on(async move {
        let stop = Arc::new(Notify::new());
        spawn_signals(&stop);
        let idle = idle_seconds();
        let pause = Duration::from_secs_f64((idle / 4.0).clamp(0.0, 30.0));
        let idle_stop = stop.clone();
        let watched = hub.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(pause).await;
                if watched.idle_for() >= idle {
                    idle_stop.notify_one();
                    return;
                }
            }
        });
        let callback_stop = stop.clone();
        hub.set_on_shutdown(Some(Arc::new(move || callback_stop.notify_one())));
        let routes = app_routes(&hub);
        server
            .serve_with_shutdown(routes, async move { stop.notified().await })
            .await
    });

    if let (Some(current), Ok(path)) = (read_state(), state_path())
        && current.pid == std::process::id()
    {
        let _ = fs::remove_file(path);
    }
    result
}

/// Run as the foreground `freehand web`: announce the address once stopping is wired, then serve
/// until SIGINT or SIGTERM.
pub fn serve_until_signal(server: Server, announce: impl FnOnce()) -> io::Result<()> {
    runtime()?.block_on(async move {
        let stop = Arc::new(Notify::new());
        spawn_signals(&stop);
        announce();
        let routes = app_routes(server.hub());
        server
            .serve_with_shutdown(routes, async move { stop.notified().await })
            .await
    })
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

fn spawn_signals(stop: &Arc<Notify>) {
    // Register before anything visible starts, so Ctrl-C between the address and the serving loop
    // still ends with the clean exit the page expects.
    for kind in [SignalKind::interrupt(), SignalKind::terminate()] {
        let stop = stop.clone();
        if let Ok(mut signal) = signal(kind) {
            tokio::spawn(async move {
                signal.recv().await;
                stop.notify_one();
            });
        }
    }
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    build: String,
    #[serde(default)]
    busy: bool,
    #[serde(default)]
    version: String,
}

/// The running server's answer (its build, whether it works), or `None` when nothing answers there.
async fn ping(client: &Client, state: &State) -> Option<Answer> {
    let mut response = call(client, state, Method::GET, "/api/ping").await.ok()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > 4096 {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok()
}

/// One authenticated request to the recorded loopback server.
async fn call(
    client: &Client,
    state: &State,
    method: Method,
    path: &str,
) -> Result<Response, CallError> {
    let port = endpoint(&state.url)?;
    let url = format!("http://127.0.0.1:{port}{path}");
    let request = if method == Method::POST {
        client
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body("{}")
    } else {
        client.get(url)
    };
    let response = request
        .bearer_auth(&state.token)
        .send()
        .await
        .map_err(|_| CallError::Io)?;
    if !response.status().is_success() {
        return Err(CallError::Status(response.status().as_u16()));
    }
    Ok(response)
}

/// Discovery is ours: it only ever names this machine, never a remote or proxied endpoint.
fn endpoint(url: &str) -> Result<u16, CallError> {
    let rest = url.strip_prefix("http://").ok_or(CallError::Protocol)?;
    let authority = rest.split('/').next().unwrap_or_default();
    let (host, port) = authority.rsplit_once(':').ok_or(CallError::Protocol)?;
    if host != "127.0.0.1" && host != "localhost" {
        return Err(CallError::Protocol);
    }
    port.parse().map_err(|_| CallError::Protocol)
}

fn log_tail(path: &Path) -> String {
    let Ok(text) = fs::read_to_string(path) else {
        return String::new();
    };
    let lines: Vec<&str> = text.trim().lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let start = lines.len().saturating_sub(5);
    format!(": {}", lines[start..].join(" | "))
}

#[cfg(test)]
mod tests {
    use super::{CallError, endpoint};

    #[test]
    fn discovery_only_accepts_this_machines_plain_http_address() {
        assert!(endpoint("http://127.0.0.1:4321/?token=t").is_ok());
        assert!(endpoint("http://localhost:4321/?token=t").is_ok());
        assert!(matches!(
            endpoint("https://127.0.0.1:4321/"),
            Err(CallError::Protocol)
        ));
        assert!(matches!(
            endpoint("http://example.test:80/"),
            Err(CallError::Protocol)
        ));
        assert!(matches!(
            endpoint("http://127.0.0.1/"),
            Err(CallError::Protocol)
        ));
    }
}
