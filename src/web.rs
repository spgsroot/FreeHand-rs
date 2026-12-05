//! The loopback HTTP boundary of `freehand web`.
//!
//! One [`Hub`] holds what a server process shares with its supervisor: the random token made at
//! startup, the folder it was started in, the port it is bound to, and the decisions `/api/ping`
//! and `/api/shutdown` read. The protocol and its security checks live in [`http`].
//!
//! [`make_server`] binds the listener to 127.0.0.1 before the token exists, so the port can be
//! part of the cookie and origin names. [`Server`] exposes the bound address and a future a native
//! supervisor can drive on its own Tokio runtime. The page and data routes share one HTTP guard.

pub mod assets;
pub mod daemon;
pub mod discovery;
pub mod http;
pub mod live;
pub mod preview;
mod rewind;
pub mod state_api;
pub mod terminal;
pub mod terminal_api;
pub mod workbench_api;

use std::future::Future;
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use axum::Router;

use self::terminal::Terminal;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A request may carry several attached images.
pub const BODY_MAX: usize = 64_000_000;

/// A background server's way to stop itself when `/api/shutdown` asks it to.
pub type Shutdown = Arc<dyn Fn() + Send + Sync>;

/// What one server process holds: the token, the folder it was started in, and the port it serves.
pub struct Hub {
    cwd: PathBuf,
    token: String,
    port: u16,
    build: Mutex<String>,
    busy: AtomicBool,
    terminals: Mutex<Vec<Arc<Terminal>>>,
    active: Mutex<Instant>,
    on_shutdown: Mutex<Option<Shutdown>>,
}

impl Hub {
    /// Make the per-server token; it is not a credential of the person signing in.
    pub fn new(cwd: impl AsRef<Path>, port: u16) -> io::Result<Self> {
        Ok(Self {
            cwd: std::path::absolute(cwd)?,
            token: random_token()?,
            port,
            build: Mutex::new(String::new()),
            busy: AtomicBool::new(false),
            terminals: Mutex::new(Vec::new()),
            active: Mutex::new(Instant::now()),
            on_shutdown: Mutex::new(None),
        })
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// The port embedded in the cookie name and in the accepted Host and Origin values.
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// The installation's build id, reported by `/api/ping`; empty until a supervisor sets one.
    pub fn build(&self) -> String {
        self.build
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn set_build(&self, build: impl Into<String>) {
        *self
            .build
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = build.into();
    }

    /// Whether work is running here: `/api/ping` says so and `/api/shutdown` refuses while it is.
    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    pub fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::Relaxed);
    }

    /// The integrated terminals this server owns, in the order they were started.
    pub(crate) fn terminals(&self) -> MutexGuard<'_, Vec<Arc<Terminal>>> {
        self.terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Active shells count toward daemon shutdown independently of running agent turns.
    pub fn terminals_running(&self) -> bool {
        self.terminals().iter().any(|terminal| terminal.running())
    }

    /// Record activity so the daemon does not go idle while a client is using it.
    pub fn touch(&self) {
        *self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Instant::now();
    }

    pub fn idle_for(&self) -> f64 {
        if self.busy() || self.terminals_running() {
            self.touch();
            return 0.0;
        }
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .elapsed()
            .as_secs_f64()
    }

    /// Set by a background server, whose `/api/shutdown` stops it; `None` keeps the route absent.
    pub fn set_on_shutdown(&self, callback: Option<Shutdown>) {
        *self
            .on_shutdown
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = callback;
    }

    pub fn on_shutdown(&self) -> Option<Shutdown> {
        self.on_shutdown
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// A listener already bound to 127.0.0.1, with the [`Hub`] that will answer for it.
pub struct Server {
    hub: Arc<Hub>,
    listener: TcpListener,
}

impl Server {
    /// The port the address, cookie name and allowed origins use.
    pub fn port(&self) -> u16 {
        self.hub.port
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    /// The address `freehand web` prints, which carries the token once.
    pub fn address(&self) -> String {
        address(self.port(), self.hub.token())
    }

    /// Serve until the process ends; a supervisor that needs to stop uses [`Self::serve_with_shutdown`].
    pub async fn serve(self) -> io::Result<()> {
        let routes = app_routes(self.hub());
        self.serve_with_shutdown(routes, std::future::pending())
            .await
    }

    /// Serve protected routes on the caller's runtime until `shutdown` resolves.
    pub async fn serve_with_shutdown<F>(
        self,
        routes: Router<Arc<Hub>>,
        shutdown: F,
    ) -> io::Result<()>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.listener.set_nonblocking(true)?;
        let listener = tokio::net::TcpListener::from_std(self.listener)?;
        axum::serve(listener, http::router(self.hub, routes))
            .with_graceful_shutdown(shutdown)
            .await
    }
}

fn app_routes(hub: &Hub) -> Router<Arc<Hub>> {
    assets::router()
        .merge(state_api::router())
        .merge(preview::router(hub))
        .merge(live::router(hub))
        .merge(terminal_api::router())
        .merge(workbench_api::router())
        .merge(discovery::router())
}

/// Bind the loopback interface and make the server's token after the port is known.
pub fn make_server(cwd: impl AsRef<Path>, port: u16) -> io::Result<Server> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))?;
    let port = listener.local_addr()?.port();
    let hub = Arc::new(Hub::new(cwd, port)?);
    Ok(Server { hub, listener })
}

/// The address `freehand web` opens: the token is dropped into the cookie on the first request.
pub fn address(port: u16, token: &str) -> String {
    format!("http://127.0.0.1:{port}/?token={token}")
}

/// `secrets.token_urlsafe(24)`: 24 random bytes, base64url without padding.
fn random_token() -> io::Result<String> {
    let mut bytes = [0_u8; 24];
    // The project already targets Unix (storage permissions); this is the std-only secret source.
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(base64_url(&bytes))
}

fn base64_url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or_default(),
            chunk.get(2).copied().unwrap_or_default(),
        ];
        let bits = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(bits >> 18) as usize & 63] as char);
        out.push(ALPHABET[(bits >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(bits >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[bits as usize & 63] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{address, base64_url, make_server};
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn the_address_carries_the_loopback_port_and_the_per_server_token() {
        let first = make_server(".", 0).unwrap();
        let second = make_server(".", 0).unwrap();
        assert_eq!(
            first.local_addr().unwrap().ip(),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        assert_eq!(first.port(), first.local_addr().unwrap().port());
        assert_eq!(first.address(), address(first.port(), first.hub().token()));
        assert!(first.address().starts_with("http://127.0.0.1:"));
        assert!(first.address().contains("/?token="));
        assert_eq!(first.hub().token().len(), 32);
        assert!(
            first
                .hub()
                .token()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_ne!(first.hub().token(), second.hub().token());
    }

    #[test]
    fn token_bytes_use_url_safe_base64_without_padding() {
        assert_eq!(base64_url(b""), "");
        assert_eq!(base64_url(b"f"), "Zg");
        assert_eq!(base64_url(b"fo"), "Zm8");
        assert_eq!(base64_url(b"foo"), "Zm9v");
    }
}
