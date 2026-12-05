//! Desktop release discovery and the update lifecycle, ported from `desktop/updates.js`.
//!
//! Discovery is separate from installation: preview releases need not have a prerelease
//! SemVer suffix. The network, dialogs, native updater, local service and platform installer
//! are injected. Nothing here calls a live release, signs or installs anything; those
//! boundaries belong to the desktop shell.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, watch};

/// Where installers and release pages live.
pub const RELEASES: &str = "https://github.com/spgsroot/FreeHand-rs/releases";
/// The unauthenticated GitHub API root for public release metadata.
pub const API: &str = "https://api.github.com/repos/spgsroot/FreeHand-rs/releases";
/// Release metadata must not hold the check open indefinitely.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
/// Native macOS signature validation must finish before the local service is stopped.
pub const MAC_VALIDATION_TIMEOUT: Duration = Duration::from_secs(120);

const USER_AGENT: &str = "Freehand-desktop";
const UP_TO_DATE: &str = "up to date";
const CHECK_FAILED: &str =
    "Update check failed. Check your connection and try again; no update was installed.";
const POSTPONED: &str = "Update postponed.";
const OPENED: &str =
    "Opened the official download. Finish tasks and close Freehand before replacing the app.";
const DOWNLOADED_LATER: &str = "Update downloaded. Check for updates again when ready to install.";
const BUSY: &str = "Finish running tasks and close integrated terminals before installing.";
const RESTARTING: &str = "Restarting to install the update.";
const KEPT: &str =
    "Installation could not start. Your update is kept; check Service Health and try again.";
const UNSIGNED_BUILD: &str =
    "This Mac build cannot install updates in place: a Developer ID signature is required.";
const MANUAL_PACKAGE: &str = "This package cannot install updates in place.";
const UNSIGNED_RELEASE: &str =
    "This release is not marked Developer ID signed; automatic installation is disabled.";
const NOT_AUTOMATIC: &str = "This update cannot be installed automatically on this system.";
const AUTOMATIC_FAILED: &str =
    "Automatic update failed. Check your connection or use the official installer.";
const VERIFICATION_FAILED: &str =
    "Update verification or installation failed. No automatic update was installed.";
const NO_IN_PLACE_INSTALL: &str =
    "This build cannot install updates in place. Download the official installer.";

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A boundary or a rejected update, with the text `updates.js` throws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    InvalidChannel,
    Discovery,
    InvalidReleaseResponse,
    InvalidSettings,
    MissingMetadata,
    MissingArchitecture,
    DownloadFailed,
    NoLongerReady,
    InstallerRefused,
    ValidationTimedOut,
    Native(String),
    Invoke(String),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidChannel => formatter.write_str("Invalid update channel"),
            Self::Discovery => formatter.write_str("Release discovery failed"),
            Self::InvalidReleaseResponse => formatter.write_str("Invalid release response"),
            Self::InvalidSettings => formatter.write_str("Invalid update settings"),
            Self::MissingMetadata => formatter.write_str("Missing update metadata"),
            Self::MissingArchitecture => {
                formatter.write_str("Missing update for this architecture and package")
            }
            Self::DownloadFailed => formatter.write_str("Update download failed"),
            Self::NoLongerReady => formatter.write_str("Update is no longer ready"),
            Self::InstallerRefused => formatter.write_str("Installer refused the update"),
            Self::ValidationTimedOut => formatter.write_str("Native update validation timed out"),
            Self::Native(message) | Self::Invoke(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Preview,
    Stable,
}

impl Channel {
    pub fn parse(name: &str) -> Result<Self, Error> {
        match name {
            "preview" => Ok(Self::Preview),
            "stable" => Ok(Self::Stable),
            _ => Err(Error::InvalidChannel),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::Stable => "stable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Linux,
    Other,
}

impl Platform {
    pub fn parse(name: &str) -> Self {
        match name {
            "darwin" | "macos" | "mac" => Self::MacOs,
            "linux" => Self::Linux,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    Arm64,
    X64,
    Other,
}

impl Arch {
    pub fn parse(name: &str) -> Self {
        match name {
            "arm64" | "aarch64" => Self::Arm64,
            "x64" | "x86_64" => Self::X64,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageType {
    AppImage,
    Deb,
    Rpm,
    Other,
}

impl PackageType {
    pub fn parse(name: &str) -> Self {
        match name {
            "AppImage" => Self::AppImage,
            "deb" => Self::Deb,
            "rpm" => Self::Rpm,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Asset {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub browser_download_url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Release {
    #[serde(default)]
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

impl Release {
    /// The version a canonical `vX.Y.Z` tag names.
    pub fn version(&self) -> &str {
        self.tag_name.strip_prefix('v').unwrap_or(&self.tag_name)
    }
}

pub trait ReleaseSource: Send + Sync {
    fn releases<'a>(&'a self, channel: Channel) -> BoxFuture<'a, Result<Vec<Release>, Error>>;
}

/// The official unauthenticated GitHub releases feed.
pub struct GithubReleases {
    client: reqwest::Client,
    api: String,
}

impl GithubReleases {
    pub fn new() -> Result<Self, Error> {
        let client = reqwest::Client::builder()
            .build()
            .map_err(|error| Error::Invoke(error.to_string()))?;
        Ok(Self {
            client,
            api: API.to_string(),
        })
    }

    #[cfg(test)]
    fn at(api: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            api: api.into(),
        }
    }
}

impl ReleaseSource for GithubReleases {
    fn releases<'a>(&'a self, channel: Channel) -> BoxFuture<'a, Result<Vec<Release>, Error>> {
        Box::pin(async move {
            let url = match channel {
                Channel::Stable => format!("{}/latest", self.api),
                Channel::Preview => format!("{}?per_page=100", self.api),
            };
            let response = self
                .client
                .get(url)
                .header(reqwest::header::ACCEPT, "application/vnd.github+json")
                .header(reqwest::header::USER_AGENT, USER_AGENT)
                .timeout(FETCH_TIMEOUT)
                .send()
                .await
                .map_err(|_| Error::Discovery)?;
            if response.status() == reqwest::StatusCode::NOT_FOUND && channel == Channel::Stable {
                return Ok(Vec::new());
            }
            if !response.status().is_success() {
                return Err(Error::Discovery);
            }
            let body = response.bytes().await.map_err(|_| Error::Discovery)?;
            match channel {
                Channel::Stable => serde_json::from_slice::<Release>(&body)
                    .map(|release| vec![release])
                    .map_err(|_| Error::InvalidReleaseResponse),
                Channel::Preview => {
                    let data: Value =
                        serde_json::from_slice(&body).map_err(|_| Error::InvalidReleaseResponse)?;
                    let Value::Array(items) = data else {
                        return Err(Error::InvalidReleaseResponse);
                    };
                    serde_json::from_value(Value::Array(items))
                        .map_err(|_| Error::InvalidReleaseResponse)
                }
            }
        })
    }
}

/// Pick the newest published release the channel allows, never an older or equal one.
///
/// A tag counts only when it is exactly `v` plus the canonical SemVer text: `v0.2.0` is
/// canonical, `v0.2` is not, so the tag and the version it claims stay the same string.
pub fn latest_release<'a>(
    releases: &'a [Release],
    current: &str,
    channel: Channel,
) -> Result<Option<&'a Release>, Error> {
    let current = Version::parse(current.strip_prefix('v').unwrap_or(current))
        .map_err(|_| Error::InvalidSettings)?;
    let mut newest: Option<(&Release, Version)> = None;
    for release in releases {
        let Some(version) = published_version(release, channel) else {
            continue;
        };
        if version <= current {
            continue;
        }
        if newest
            .as_ref()
            .is_none_or(|(_, selected)| version > *selected)
        {
            newest = Some((release, version));
        }
    }
    Ok(newest.map(|(release, _)| release))
}

fn published_version(release: &Release, channel: Channel) -> Option<Version> {
    if release.draft {
        return None;
    }
    let raw = release.tag_name.strip_prefix('v')?;
    let version = Version::parse(raw).ok()?;
    if version.to_string() != raw || !version.build.is_empty() {
        return None;
    }
    if channel == Channel::Stable && (release.prerelease || !version.pre.is_empty()) {
        return None;
    }
    Some(version)
}

/// Installer names for a version, architecture and package type. RPM never falls back.
pub fn installer_names(
    version: &str,
    platform: Platform,
    arch: Arch,
    package_type: PackageType,
) -> Vec<String> {
    match (platform, arch) {
        (Platform::MacOs, Arch::Arm64) => vec![format!("Freehand-{version}-arm64.dmg")],
        (Platform::MacOs, Arch::X64) => vec![format!("Freehand-{version}.dmg")],
        (Platform::Linux, Arch::X64) => match package_type {
            PackageType::Deb => vec![format!("freehand-desktop_{version}_amd64.deb")],
            PackageType::Rpm => vec![format!("freehand-desktop-{version}.x86_64.rpm")],
            _ => vec![format!("Freehand-{version}.AppImage")],
        },
        _ => Vec::new(),
    }
}

/// The canonical download URL, only when that exact asset and URL are published.
pub fn installer_url(
    release: &Release,
    platform: Platform,
    arch: Arch,
    package_type: PackageType,
) -> Option<String> {
    for name in installer_names(release.version(), platform, arch, package_type) {
        let url = format!(
            "{RELEASES}/download/{}/{}",
            release.tag_name,
            encode_uri_component(&name)
        );
        if release
            .assets
            .iter()
            .any(|asset| asset.name == name && asset.browser_download_url == url)
        {
            return Some(url);
        }
    }
    None
}

/// `encodeURIComponent` for the fixed ASCII artifact names this module builds.
fn encode_uri_component(name: &str) -> String {
    let mut encoded = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dialog {
    pub message: String,
    pub detail: String,
    pub buttons: Vec<String>,
    pub cancel_id: usize,
}

pub trait ShowDialog: Send + Sync {
    /// Zero is the first button; anything else postpones.
    fn show<'a>(&'a self, dialog: Dialog) -> BoxFuture<'a, Result<usize, Error>>;
}

pub trait OpenExternal: Send + Sync {
    fn open<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<(), Error>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Health {
    /// Only an explicit `false` allows installation; an unknown state does not.
    pub busy: Option<bool>,
}

pub trait CallService: Send + Sync {
    fn ping<'a>(&'a self) -> BoxFuture<'a, Result<Health, Error>>;
    fn shutdown<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>>;
    fn recover<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>>;
}

pub trait SaveDrafts: Send + Sync {
    fn save<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>>;
}

pub trait PrepareInstall: Send + Sync {
    /// Resolve only after the native installer has validated the downloaded update.
    fn prepare<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>>;
}

/// Properties `electron-updater` needs before its first check; no install on ordinary quit.
///
/// `channel` may enable downgrades while it is set, so a native implementation must apply
/// `allow_downgrade` afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdaterConfig {
    pub auto_download: bool,
    pub auto_install_on_app_quit: bool,
    pub allow_prerelease: bool,
    pub channel: String,
    pub allow_downgrade: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feed {
    pub provider: String,
    pub url: String,
    pub channel: String,
    pub use_multiple_range_request: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateFile {
    pub url: String,
    pub sha512: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeUpdate {
    pub url: String,
    pub signature: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub freehand_mac_signed: Option<bool>,
    pub files: Vec<UpdateFile>,
    pub is_update_available: Option<bool>,
    /// A Tauri updater release. The engine verifies the signature before installing.
    pub native: Option<NativeUpdate>,
}

pub type UpdaterFactory = dyn Fn() -> Result<Arc<dyn NativeUpdater>, Error> + Send + Sync;

pub trait NativeUpdater: Send + Sync {
    fn configure(&self, config: UpdaterConfig);
    fn set_feed_url(&self, feed: Feed);
    fn check_for_updates<'a>(&'a self) -> BoxFuture<'a, Result<Option<UpdateInfo>, Error>>;
    fn download_update<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>>;
    /// Quit the app and hand the staged update to the installer.
    fn quit_and_install(&self, silent: bool, run_after: bool) -> Result<(), Error>;
    /// The shell reports engine failures here; the handler clears any downloaded update.
    fn set_error_handler(&self, handler: Arc<dyn Fn() + Send + Sync>);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeEvent {
    Downloaded,
    Error(String),
}

pub trait MacValidator: Send + Sync {
    /// Ask the native updater to validate the staged ZIP. Events may fire synchronously.
    fn check_for_updates(&self) -> Result<(), Error>;
    fn events(&self) -> mpsc::UnboundedReceiver<NativeEvent>;
}

/// Wait for native macOS validation without enabling install-on-quit.
///
/// With `autoInstallOnAppQuit=false`, a downloaded ZIP is not yet staged; the
/// `update-downloaded` event is the confirmation that the service may be stopped.
pub async fn prepare_mac_install(
    validator: &dyn MacValidator,
    timeout: Duration,
) -> Result<(), Error> {
    let mut events = validator.events();
    validator.check_for_updates()?;
    match tokio::time::timeout(timeout, events.recv()).await {
        Ok(Some(NativeEvent::Downloaded)) => Ok(()),
        Ok(Some(NativeEvent::Error(message))) => Err(Error::Native(message)),
        Ok(None) => Err(Error::Native(
            "Native update validation stopped unexpectedly".to_string(),
        )),
        Err(_) => Err(Error::ValidationTimedOut),
    }
}

#[derive(Clone)]
pub struct Config {
    pub current_version: String,
    pub channel: Channel,
    pub platform: Platform,
    pub arch: Arch,
    pub package_type: PackageType,
    pub mac_signed: bool,
    /// Set while this shell has no in-process installer; every update becomes a manual download.
    pub manual_only: bool,
    pub releases: Arc<dyn ReleaseSource>,
    pub get_updater: Arc<UpdaterFactory>,
    pub show_dialog: Arc<dyn ShowDialog>,
    pub open_external: Arc<dyn OpenExternal>,
    pub call_service: Arc<dyn CallService>,
    pub save_drafts: Arc<dyn SaveDrafts>,
    pub prepare_install: Arc<dyn PrepareInstall>,
}

#[derive(Default)]
struct State {
    engine: Option<Arc<dyn NativeUpdater>>,
    prepared: bool,
}

enum Automatic {
    Ready,
    Message(String),
}

/// The lifecycle `desktop/main.js` creates once per installed app.
pub struct Updates {
    config: Config,
    ready: Arc<Mutex<Option<Release>>>,
    failed: Arc<AtomicBool>,
    state: Mutex<State>,
    pending: tokio::sync::Mutex<Option<watch::Receiver<Option<String>>>>,
}

impl Updates {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            ready: Arc::new(Mutex::new(None)),
            failed: Arc::new(AtomicBool::new(false)),
            state: Mutex::new(State::default()),
            pending: tokio::sync::Mutex::new(None),
        }
    }

    /// Run one update operation. Concurrent calls share it, so only one dialog appears.
    pub async fn check_updates(&self) -> String {
        enum Role {
            Run(watch::Sender<Option<String>>),
            Wait(watch::Receiver<Option<String>>),
        }
        loop {
            let role = {
                let mut pending = self.pending.lock().await;
                match pending.as_ref() {
                    Some(receiver) if receiver.has_changed().is_ok() => {
                        Role::Wait(receiver.clone())
                    }
                    _ => {
                        let (sender, receiver) = watch::channel(None);
                        *pending = Some(receiver);
                        Role::Run(sender)
                    }
                }
            };
            match role {
                Role::Run(sender) => {
                    let result = match self.run_check().await {
                        Ok(message) => message,
                        Err(_) => CHECK_FAILED.to_string(),
                    };
                    let _ = sender.send(Some(result.clone()));
                    *self.pending.lock().await = None;
                    return result;
                }
                Role::Wait(mut receiver) => loop {
                    let current = receiver.borrow().clone();
                    if let Some(result) = current {
                        // Also drop a latch left by a runner cancelled after publishing.
                        let mut pending = self.pending.lock().await;
                        if pending
                            .as_ref()
                            .is_some_and(|stored| stored.same_channel(&receiver))
                        {
                            *pending = None;
                        }
                        return result;
                    }
                    if receiver.changed().await.is_ok() {
                        continue;
                    }
                    // The runner was dropped: take over on the next pass instead of staying stuck.
                    break;
                },
            }
        }
    }

    async fn run_check(&self) -> Result<String, Error> {
        let ready = lock(&self.ready).clone();
        if let Some(release) = ready {
            return self.install(release).await;
        }
        let releases = self.config.releases.releases(self.config.channel).await?;
        let Some(release) =
            latest_release(&releases, &self.config.current_version, self.config.channel)?
        else {
            return Ok(format!(
                "You're {UP_TO_DATE} on the {} channel.",
                self.config.channel.name()
            ));
        };
        let release = release.clone();
        let version = release.version().to_string();
        if self.manual_only(&release) {
            let reason = if self.config.manual_only {
                NO_IN_PLACE_INSTALL
            } else if self.config.platform == Platform::MacOs {
                UNSIGNED_BUILD
            } else {
                MANUAL_PACKAGE
            };
            return self.manual(&release, reason).await;
        }
        match self.automatic(&release, &version).await {
            Ok(Automatic::Message(message)) => Ok(message),
            Ok(Automatic::Ready) => self.install(release).await,
            Err(_) => self.manual(&release, AUTOMATIC_FAILED).await,
        }
    }

    fn manual_only(&self, release: &Release) -> bool {
        self.config.manual_only
            || (self.config.platform == Platform::MacOs && !self.config.mac_signed)
            || (self.config.platform == Platform::Linux
                && !matches!(
                    self.config.package_type,
                    PackageType::AppImage | PackageType::Deb
                ))
            || installer_names(
                release.version(),
                self.config.platform,
                self.config.arch,
                self.config.package_type,
            )
            .is_empty()
    }

    async fn automatic(&self, release: &Release, version: &str) -> Result<Automatic, Error> {
        self.failed.store(false, Ordering::SeqCst);
        let engine = self.engine()?;
        // Pin metadata and downloads to the selected release, not GitHub's stable-only /latest.
        engine.set_feed_url(Feed {
            provider: "generic".to_string(),
            url: format!("{RELEASES}/download/{}/", release.tag_name),
            channel: "latest".to_string(),
            use_multiple_range_request: false,
        });
        let Some(found) = engine.check_for_updates().await? else {
            return Err(Error::MissingMetadata);
        };
        if found.version != version {
            return Err(Error::MissingMetadata);
        }
        if self.config.platform == Platform::MacOs && found.freehand_mac_signed != Some(true) {
            return Ok(Automatic::Message(
                self.manual(release, UNSIGNED_RELEASE).await?,
            ));
        }
        if let Some(native) = &found.native {
            let expected = self.expected_native_asset(version)?;
            let expected_url = format!("{RELEASES}/download/{}/{}", release.tag_name, expected);
            if native.signature.trim().is_empty() || native.url != expected_url {
                return Err(Error::MissingArchitecture);
            }
        } else {
            let expected = self.expected_native_file(version)?;
            // MacUpdater would otherwise allow an Intel fallback when a broken feed omits the ZIP.
            if !found
                .files
                .iter()
                .any(|file| file.url == expected && file.sha512.is_some())
            {
                return Err(Error::MissingArchitecture);
            }
        }
        if found.is_update_available == Some(false) {
            return Ok(Automatic::Message(
                self.manual(release, NOT_AUTOMATIC).await?,
            ));
        }
        let response = self
            .config
            .show_dialog
            .show(Dialog {
                message: format!("Freehand {version} is available"),
                detail:
                    "Download the update? You will be asked again before restarting to install."
                        .to_string(),
                buttons: vec!["Download".to_string(), "Later".to_string()],
                cancel_id: 1,
            })
            .await?;
        if response != 0 {
            return Ok(Automatic::Message(POSTPONED.to_string()));
        }
        engine.download_update().await?;
        if self.failed.load(Ordering::SeqCst) {
            return Err(Error::DownloadFailed);
        }
        *lock(&self.ready) = Some(release.clone());
        lock(&self.state).prepared = false;
        Ok(Automatic::Ready)
    }

    /// The Tauri updater artifact for this platform, renamed into the release's asset set.
    fn expected_native_asset(&self, version: &str) -> Result<String, Error> {
        match (
            self.config.platform,
            self.config.arch,
            self.config.package_type,
        ) {
            (Platform::MacOs, Arch::Arm64, _) => Ok(format!("Freehand-{version}-arm64.app.tar.gz")),
            (Platform::MacOs, Arch::X64, _) => Ok(format!("Freehand-{version}.app.tar.gz")),
            (Platform::Linux, Arch::X64, PackageType::AppImage) => {
                Ok(format!("Freehand-{version}.AppImage"))
            }
            _ => Err(Error::MissingArchitecture),
        }
    }

    fn expected_native_file(&self, version: &str) -> Result<String, Error> {
        if self.config.platform == Platform::MacOs {
            let suffix = if self.config.arch == Arch::Arm64 {
                "-arm64"
            } else {
                ""
            };
            Ok(format!("Freehand-{version}{suffix}-mac.zip"))
        } else {
            installer_names(
                version,
                self.config.platform,
                self.config.arch,
                self.config.package_type,
            )
            .into_iter()
            .next()
            .ok_or(Error::MissingArchitecture)
        }
    }

    async fn install(&self, release: Release) -> Result<String, Error> {
        let response = self
            .config
            .show_dialog
            .show(Dialog {
                message: format!("Freehand {} is ready", release.version()),
                detail: "Installation waits until tasks and integrated terminals are finished."
                    .to_string(),
                buttons: vec!["Restart and install".to_string(), "Later".to_string()],
                cancel_id: 1,
            })
            .await?;
        if response != 0 {
            return Ok(DOWNLOADED_LATER.to_string());
        }
        let mut stopped = false;
        let outcome = async {
            let health = self.config.call_service.ping().await?;
            if health.busy != Some(false) {
                return Ok(BUSY.to_string());
            }
            let prepared = lock(&self.state).prepared;
            if self.config.platform == Platform::MacOs && !prepared {
                self.config.prepare_install.prepare().await?;
                lock(&self.state).prepared = true;
            }
            let gone = lock(&self.ready).is_none();
            if self.failed.load(Ordering::SeqCst) || gone {
                return Err(Error::NoLongerReady);
            }
            self.config.save_drafts.save().await?;
            self.config.call_service.shutdown().await?;
            stopped = true;
            self.engine()?.quit_and_install(false, true)?;
            if self.failed.load(Ordering::SeqCst) {
                return Err(Error::InstallerRefused);
            }
            Ok(RESTARTING.to_string())
        }
        .await;
        match outcome {
            Ok(message) => Ok(message),
            Err(_) => {
                if stopped {
                    // The existing Service Health panel offers recovery if this also fails.
                    let _ = self.config.call_service.recover().await;
                }
                let gone = lock(&self.ready).is_none();
                if gone {
                    self.manual(&release, VERIFICATION_FAILED).await
                } else {
                    Ok(KEPT.to_string())
                }
            }
        }
    }

    async fn manual(&self, release: &Release, reason: &str) -> Result<String, Error> {
        let url = installer_url(
            release,
            self.config.platform,
            self.config.arch,
            self.config.package_type,
        );
        let detail = format!(
            "{reason}\n{}",
            if url.is_some() {
                "Download the installer for this computer, then install it manually."
            } else {
                "No matching installer was found. Open the release page to review supported platforms."
            }
        );
        let response = self
            .config
            .show_dialog
            .show(Dialog {
                message: format!("Freehand {} is available", release.version()),
                detail,
                buttons: vec![
                    if url.is_some() {
                        "Open installer download"
                    } else {
                        "Open release page"
                    }
                    .to_string(),
                    "Later".to_string(),
                ],
                cancel_id: 1,
            })
            .await?;
        if response != 0 {
            return Ok(POSTPONED.to_string());
        }
        let target = url.unwrap_or_else(|| format!("{RELEASES}/tag/{}", release.tag_name));
        self.config.open_external.open(&target).await?;
        Ok(OPENED.to_string())
    }

    fn engine(&self) -> Result<Arc<dyn NativeUpdater>, Error> {
        let mut state = lock(&self.state);
        if let Some(engine) = &state.engine {
            return Ok(engine.clone());
        }
        let engine = (self.config.get_updater)()?;
        engine.configure(UpdaterConfig {
            auto_download: false,
            auto_install_on_app_quit: false,
            allow_prerelease: self.config.channel == Channel::Preview,
            channel: "latest".to_string(),
            allow_downgrade: false,
        });
        let failed = self.failed.clone();
        let ready = self.ready.clone();
        engine.set_error_handler(Arc::new(move || {
            failed.store(true, Ordering::SeqCst);
            *lock(&ready) = None;
        }));
        state.engine = Some(engine.clone());
        Ok(engine)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use tokio::sync::oneshot;

    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    enum Call {
        Releases(Channel),
        Updater,
        Configure(UpdaterConfig),
        Feed(Feed),
        Check,
        Download,
        Quit(bool, bool),
        Dialog(Dialog),
        Open(String),
        Ping,
        Shutdown,
        Recover,
        Save,
        Prepare,
    }

    fn update_info(version: &str) -> UpdateInfo {
        let files = [
            format!("Freehand-{version}-arm64-mac.zip"),
            format!("Freehand-{version}-mac.zip"),
            format!("Freehand-{version}.AppImage"),
            format!("freehand-desktop_{version}_amd64.deb"),
            format!("freehand-desktop-{version}.x86_64.rpm"),
        ]
        .into_iter()
        .map(|url| UpdateFile {
            url,
            sha512: Some("fixture-hash".to_string()),
        })
        .collect();
        UpdateInfo {
            version: version.to_string(),
            freehand_mac_signed: Some(true),
            files,
            is_update_available: None,
            native: None,
        }
    }

    fn native_info(version: &str, signed: bool, url: String, signature: &str) -> UpdateInfo {
        UpdateInfo {
            version: version.to_string(),
            freehand_mac_signed: Some(signed),
            files: Vec::new(),
            is_update_available: None,
            native: Some(NativeUpdate {
                url,
                signature: signature.to_string(),
            }),
        }
    }

    fn release(version: &str) -> Release {
        let names = [
            format!("Freehand-{version}-arm64.dmg"),
            format!("Freehand-{version}.dmg"),
            format!("Freehand-{version}.AppImage"),
            format!("freehand-desktop_{version}_amd64.deb"),
            format!("freehand-desktop-{version}.x86_64.rpm"),
        ];
        Release {
            tag_name: format!("v{version}"),
            draft: false,
            prerelease: true,
            assets: names
                .into_iter()
                .map(|name| Asset {
                    browser_download_url: format!("{RELEASES}/download/v{version}/{name}"),
                    name,
                })
                .collect(),
        }
    }

    type Check = Box<dyn Fn(&MockUpdater) -> Result<Option<UpdateInfo>, Error> + Send + Sync>;
    type Download = Box<dyn Fn(&MockUpdater) -> Result<(), Error> + Send + Sync>;
    type Quit = Box<dyn Fn(&MockUpdater) -> Result<(), Error> + Send + Sync>;
    type ResultFn = Box<dyn Fn() -> Result<(), Error> + Send + Sync>;

    struct MockUpdater {
        calls: Arc<Mutex<Vec<Call>>>,
        handler: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
        check: Mutex<Check>,
        download: Mutex<Download>,
        quit: Mutex<Quit>,
    }

    impl MockUpdater {
        fn new(calls: Arc<Mutex<Vec<Call>>>) -> Self {
            Self {
                calls,
                handler: Mutex::new(None),
                check: Mutex::new(Box::new(|_| Ok(Some(update_info("0.2.0"))))),
                download: Mutex::new(Box::new(|_| Ok(()))),
                quit: Mutex::new(Box::new(|_| Ok(()))),
            }
        }

        fn set_check(
            &self,
            check: impl Fn(&Self) -> Result<Option<UpdateInfo>, Error> + Send + Sync + 'static,
        ) {
            *lock(&self.check) = Box::new(check);
        }

        fn set_download(
            &self,
            download: impl Fn(&Self) -> Result<(), Error> + Send + Sync + 'static,
        ) {
            *lock(&self.download) = Box::new(download);
        }

        fn set_quit(&self, quit: impl Fn(&Self) -> Result<(), Error> + Send + Sync + 'static) {
            *lock(&self.quit) = Box::new(quit);
        }

        fn fail(&self) {
            if let Some(handler) = lock(&self.handler).as_ref() {
                handler();
            }
        }

        fn has_error_handler(&self) -> bool {
            lock(&self.handler).is_some()
        }

        fn configured(&self) -> Option<UpdaterConfig> {
            lock(&self.calls).iter().find_map(|call| match call {
                Call::Configure(config) => Some(config.clone()),
                _ => None,
            })
        }

        fn fed(&self) -> Option<Feed> {
            lock(&self.calls).iter().find_map(|call| match call {
                Call::Feed(feed) => Some(feed.clone()),
                _ => None,
            })
        }
    }

    impl NativeUpdater for MockUpdater {
        fn configure(&self, config: UpdaterConfig) {
            lock(&self.calls).push(Call::Configure(config));
        }

        fn set_feed_url(&self, feed: Feed) {
            lock(&self.calls).push(Call::Feed(feed));
        }

        fn check_for_updates<'a>(&'a self) -> BoxFuture<'a, Result<Option<UpdateInfo>, Error>> {
            lock(&self.calls).push(Call::Check);
            let result = (*lock(&self.check))(self);
            Box::pin(async move { result })
        }

        fn download_update<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
            lock(&self.calls).push(Call::Download);
            let result = (*lock(&self.download))(self);
            Box::pin(async move { result })
        }

        fn quit_and_install(&self, silent: bool, run_after: bool) -> Result<(), Error> {
            lock(&self.calls).push(Call::Quit(silent, run_after));
            (*lock(&self.quit))(self)
        }

        fn set_error_handler(&self, handler: Arc<dyn Fn() + Send + Sync>) {
            *lock(&self.handler) = Some(handler);
        }
    }

    enum ReleasesResponse {
        Respond(Vec<Release>),
        Fail,
        Wait(oneshot::Receiver<Vec<Release>>),
    }

    struct MockReleases {
        calls: Arc<Mutex<Vec<Call>>>,
        response: Mutex<Option<ReleasesResponse>>,
    }

    impl MockReleases {
        fn new(calls: Arc<Mutex<Vec<Call>>>, response: ReleasesResponse) -> Self {
            Self {
                calls,
                response: Mutex::new(Some(response)),
            }
        }

        fn respond(&self, releases: Vec<Release>) {
            *lock(&self.response) = Some(ReleasesResponse::Respond(releases));
        }

        fn fail(&self) {
            *lock(&self.response) = Some(ReleasesResponse::Fail);
        }

        fn wait(&self, receiver: oneshot::Receiver<Vec<Release>>) {
            *lock(&self.response) = Some(ReleasesResponse::Wait(receiver));
        }
    }

    impl ReleaseSource for MockReleases {
        fn releases<'a>(&'a self, channel: Channel) -> BoxFuture<'a, Result<Vec<Release>, Error>> {
            lock(&self.calls).push(Call::Releases(channel));
            let response = lock(&self.response)
                .take()
                .unwrap_or(ReleasesResponse::Fail);
            Box::pin(async move {
                match response {
                    ReleasesResponse::Respond(releases) => Ok(releases),
                    ReleasesResponse::Fail => Err(Error::Discovery),
                    ReleasesResponse::Wait(receiver) => {
                        receiver.await.map_err(|_| Error::Discovery)
                    }
                }
            })
        }
    }

    struct MockDialog {
        calls: Arc<Mutex<Vec<Call>>>,
        answers: Arc<Mutex<VecDeque<usize>>>,
    }

    impl ShowDialog for MockDialog {
        fn show<'a>(&'a self, dialog: Dialog) -> BoxFuture<'a, Result<usize, Error>> {
            lock(&self.calls).push(Call::Dialog(dialog));
            let answer = lock(&self.answers).pop_front().unwrap_or(1);
            Box::pin(async move { Ok(answer) })
        }
    }

    struct MockOpener {
        calls: Arc<Mutex<Vec<Call>>>,
    }

    impl OpenExternal for MockOpener {
        fn open<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<(), Error>> {
            lock(&self.calls).push(Call::Open(url.to_string()));
            Box::pin(async { Ok(()) })
        }
    }

    struct MockService {
        calls: Arc<Mutex<Vec<Call>>>,
        ping: Mutex<Box<dyn Fn() -> Result<Health, Error> + Send + Sync>>,
        shutdown: Mutex<ResultFn>,
        recover: Mutex<ResultFn>,
    }

    impl MockService {
        fn new(calls: Arc<Mutex<Vec<Call>>>) -> Self {
            Self {
                calls,
                ping: Mutex::new(Box::new(|| Ok(Health { busy: Some(false) }))),
                shutdown: Mutex::new(Box::new(|| Ok(()))),
                recover: Mutex::new(Box::new(|| Ok(()))),
            }
        }

        fn set_ping(&self, ping: impl Fn() -> Result<Health, Error> + Send + Sync + 'static) {
            *lock(&self.ping) = Box::new(ping);
        }

        fn set_shutdown(&self, shutdown: impl Fn() -> Result<(), Error> + Send + Sync + 'static) {
            *lock(&self.shutdown) = Box::new(shutdown);
        }
    }

    impl CallService for MockService {
        fn ping<'a>(&'a self) -> BoxFuture<'a, Result<Health, Error>> {
            lock(&self.calls).push(Call::Ping);
            let result = (*lock(&self.ping))();
            Box::pin(async move { result })
        }

        fn shutdown<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
            lock(&self.calls).push(Call::Shutdown);
            let result = (*lock(&self.shutdown))();
            Box::pin(async move { result })
        }

        fn recover<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
            lock(&self.calls).push(Call::Recover);
            let result = (*lock(&self.recover))();
            Box::pin(async move { result })
        }
    }

    struct MockDrafts {
        calls: Arc<Mutex<Vec<Call>>>,
        save: Mutex<ResultFn>,
    }

    impl MockDrafts {
        fn new(calls: Arc<Mutex<Vec<Call>>>) -> Self {
            Self {
                calls,
                save: Mutex::new(Box::new(|| Ok(()))),
            }
        }

        fn set(&self, save: impl Fn() -> Result<(), Error> + Send + Sync + 'static) {
            *lock(&self.save) = Box::new(save);
        }
    }

    impl SaveDrafts for MockDrafts {
        fn save<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
            lock(&self.calls).push(Call::Save);
            let result = (*lock(&self.save))();
            Box::pin(async move { result })
        }
    }

    struct MockPrepare {
        calls: Arc<Mutex<Vec<Call>>>,
        prepare: Mutex<ResultFn>,
    }

    impl MockPrepare {
        fn new(calls: Arc<Mutex<Vec<Call>>>) -> Self {
            Self {
                calls,
                prepare: Mutex::new(Box::new(|| Ok(()))),
            }
        }

        fn set(&self, prepare: impl Fn() -> Result<(), Error> + Send + Sync + 'static) {
            *lock(&self.prepare) = Box::new(prepare);
        }
    }

    impl PrepareInstall for MockPrepare {
        fn prepare<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
            lock(&self.calls).push(Call::Prepare);
            let result = (*lock(&self.prepare))();
            Box::pin(async move { result })
        }
    }

    struct Harness {
        calls: Arc<Mutex<Vec<Call>>>,
        answers: Arc<Mutex<VecDeque<usize>>>,
        engine: Arc<MockUpdater>,
        releases: Arc<MockReleases>,
        service: Arc<MockService>,
        drafts: Arc<MockDrafts>,
        prepare: Arc<MockPrepare>,
        config: Config,
    }

    impl Harness {
        fn new() -> Self {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let answers = Arc::new(Mutex::new(VecDeque::new()));
            let engine = Arc::new(MockUpdater::new(calls.clone()));
            let releases = Arc::new(MockReleases::new(
                calls.clone(),
                ReleasesResponse::Respond(vec![release("0.2.0")]),
            ));
            let service = Arc::new(MockService::new(calls.clone()));
            let drafts = Arc::new(MockDrafts::new(calls.clone()));
            let prepare = Arc::new(MockPrepare::new(calls.clone()));
            let dialog = Arc::new(MockDialog {
                calls: calls.clone(),
                answers: answers.clone(),
            });
            let opener = Arc::new(MockOpener {
                calls: calls.clone(),
            });
            let factory = engine.clone();
            let config = Config {
                current_version: "0.1.1".to_string(),
                channel: Channel::Preview,
                platform: Platform::MacOs,
                arch: Arch::Arm64,
                package_type: PackageType::Other,
                mac_signed: true,
                manual_only: false,
                releases: releases.clone(),
                get_updater: Arc::new(move || {
                    lock(&factory.calls).push(Call::Updater);
                    Ok(factory.clone() as Arc<dyn NativeUpdater>)
                }),
                show_dialog: dialog,
                open_external: opener,
                call_service: service.clone(),
                save_drafts: drafts.clone(),
                prepare_install: prepare.clone(),
            };
            Self {
                calls,
                answers,
                engine,
                releases,
                service,
                drafts,
                prepare,
                config,
            }
        }

        fn updates(&self) -> Updates {
            Updates::new(self.config.clone())
        }

        fn answer(&self, answer: usize) {
            lock(&self.answers).push_back(answer);
        }

        fn calls(&self) -> Vec<Call> {
            lock(&self.calls).clone()
        }

        fn count(&self, predicate: impl Fn(&Call) -> bool) -> usize {
            self.calls().iter().filter(|call| predicate(call)).count()
        }

        fn dialogs(&self) -> Vec<Dialog> {
            self.calls()
                .into_iter()
                .filter_map(|call| match call {
                    Call::Dialog(dialog) => Some(dialog),
                    _ => None,
                })
                .collect()
        }

        fn opened(&self) -> Vec<String> {
            self.calls()
                .into_iter()
                .filter_map(|call| match call {
                    Call::Open(url) => Some(url),
                    _ => None,
                })
                .collect()
        }
    }

    fn lifecycle(harness: &Harness) -> Vec<Call> {
        harness
            .calls()
            .into_iter()
            .filter(|call| {
                matches!(
                    call,
                    Call::Ping
                        | Call::Prepare
                        | Call::Save
                        | Call::Shutdown
                        | Call::Recover
                        | Call::Quit(_, _)
                )
            })
            .collect()
    }

    #[test]
    fn release_selection_keeps_channels_drafts_and_newer_versions() {
        let mut draft = release("2.0.0");
        draft.draft = true;
        let mut stable = release("0.8.0");
        stable.prerelease = false;
        let mut beta = release("3.0.0-beta.1");
        beta.prerelease = false;
        let mut named = release("0.3.0");
        named.tag_name = "other-tag".to_string();
        let all = vec![
            release("0.10.0"),
            release("0.9.0"),
            draft,
            stable,
            beta,
            named,
        ];
        assert_eq!(
            latest_release(&all, "0.1.1", Channel::Preview)
                .unwrap()
                .unwrap()
                .tag_name,
            "v3.0.0-beta.1"
        );
        assert_eq!(
            latest_release(&all[..4], "0.1.1", Channel::Preview)
                .unwrap()
                .unwrap()
                .tag_name,
            "v0.10.0"
        );
        assert_eq!(
            latest_release(&all, "0.1.1", Channel::Stable)
                .unwrap()
                .unwrap()
                .tag_name,
            "v0.8.0"
        );
        assert_eq!(
            latest_release(
                &[release("0.1.1"), release("0.1.0")],
                "0.1.1",
                Channel::Preview
            )
            .unwrap(),
            None
        );
        assert_eq!(
            latest_release(&[], "invalid", Channel::Stable),
            Err(Error::InvalidSettings)
        );
        assert_eq!(Channel::parse("unknown"), Err(Error::InvalidChannel));
    }

    async fn serve(status: u16, body: String) -> (String, tokio::task::JoinHandle<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = tokio::task::spawn_blocking(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            let response = format!(
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            String::from_utf8(request).unwrap()
        });
        (format!("http://{address}"), handle)
    }

    #[tokio::test]
    async fn release_discovery_is_bounded_unauthenticated_and_handles_404() {
        let body = serde_json::to_string(&[release("0.2.0")]).unwrap();
        let (base, request) = serve(200, body).await;
        let published = GithubReleases::at(base)
            .releases(Channel::Preview)
            .await
            .unwrap();
        assert_eq!(published[0].tag_name, "v0.2.0");
        let request = request.await.unwrap();
        assert!(request.starts_with("GET /?per_page=100 HTTP/1.1"));
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("accept: application/vnd.github+json"));
        assert!(lower.contains("user-agent: freehand-desktop"));
        assert!(!lower.contains("authorization:"));

        let (base, request) = serve(404, "{}".to_string()).await;
        assert!(
            GithubReleases::at(base)
                .releases(Channel::Stable)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(request.await.unwrap().starts_with("GET /latest HTTP/1.1"));

        for status in [403, 429, 500] {
            let (base, _) = serve(status, "{}".to_string()).await;
            assert_eq!(
                GithubReleases::at(base).releases(Channel::Preview).await,
                Err(Error::Discovery)
            );
        }
        let (base, _) = serve(200, "{}".to_string()).await;
        assert_eq!(
            GithubReleases::at(base).releases(Channel::Preview).await,
            Err(Error::InvalidReleaseResponse)
        );
        assert_eq!(
            GithubReleases::at("http://127.0.0.1:1")
                .releases(Channel::Stable)
                .await,
            Err(Error::Discovery)
        );
    }

    #[test]
    fn manual_links_select_the_exact_architecture_and_package() {
        let published = release("0.2.0");
        assert_eq!(
            installer_url(&published, Platform::MacOs, Arch::Arm64, PackageType::Other).unwrap(),
            format!("{RELEASES}/download/v0.2.0/Freehand-0.2.0-arm64.dmg")
        );
        assert!(
            installer_url(&published, Platform::MacOs, Arch::X64, PackageType::Other)
                .unwrap()
                .ends_with("0.2.0.dmg")
        );
        assert!(
            installer_url(&published, Platform::Linux, Arch::X64, PackageType::Deb)
                .unwrap()
                .ends_with("_amd64.deb")
        );
        assert!(
            installer_url(
                &published,
                Platform::Linux,
                Arch::X64,
                PackageType::AppImage
            )
            .unwrap()
            .ends_with(".AppImage")
        );
        assert!(
            installer_url(&published, Platform::Linux, Arch::X64, PackageType::Rpm)
                .unwrap()
                .ends_with(".x86_64.rpm")
        );
        assert_eq!(
            installer_url(&published, Platform::Linux, Arch::Arm64, PackageType::Other),
            None
        );
        assert_eq!(
            installer_names("0.2.0", Platform::Linux, Arch::X64, PackageType::Rpm),
            vec!["freehand-desktop-0.2.0.x86_64.rpm"]
        );
        let mut malicious = published;
        for asset in &mut malicious.assets {
            asset.browser_download_url = "https://example.invalid/installer".to_string();
        }
        assert_eq!(
            installer_url(&malicious, Platform::MacOs, Arch::Arm64, PackageType::Other),
            None
        );
    }

    #[tokio::test]
    async fn unsigned_mac_offers_the_matching_installer_without_loading_the_native_updater() {
        let mut harness = Harness::new();
        harness.config.mac_signed = false;
        harness.answer(0);
        let message = harness.updates().check_updates().await;
        assert!(message.contains("Opened the official download"));
        assert_eq!(harness.count(|call| matches!(call, Call::Updater)), 0);
        assert_eq!(
            harness.opened(),
            vec![format!(
                "{RELEASES}/download/v0.2.0/Freehand-0.2.0-arm64.dmg"
            )]
        );
    }

    #[tokio::test]
    async fn a_tauri_release_must_match_the_pinned_tag_asset_and_signature() {
        let canonical = format!("{RELEASES}/download/v0.2.0/Freehand-0.2.0-arm64.app.tar.gz");
        let harness = Harness::new();
        harness.engine.set_check(move |_| {
            Ok(Some(native_info(
                "0.2.0",
                true,
                canonical.clone(),
                "fixture-signature",
            )))
        });
        harness.answer(0);
        harness.answer(0);
        assert!(
            harness
                .updates()
                .check_updates()
                .await
                .contains("Restarting")
        );
        assert_eq!(harness.count(|call| matches!(call, Call::Download)), 1);
        assert_eq!(
            harness.count(|call| matches!(call, Call::Quit(false, true))),
            1
        );
    }

    #[tokio::test]
    async fn linux_appimage_accepts_its_versioned_signed_asset() {
        let mut harness = Harness::new();
        harness.config.platform = Platform::Linux;
        harness.config.arch = Arch::X64;
        harness.config.package_type = PackageType::AppImage;
        harness.engine.set_check(|_| {
            Ok(Some(native_info(
                "0.2.0",
                false,
                format!("{RELEASES}/download/v0.2.0/Freehand-0.2.0.AppImage"),
                "fixture-signature",
            )))
        });
        harness.answer(0);
        harness.answer(0);
        assert!(
            harness
                .updates()
                .check_updates()
                .await
                .contains("Restarting")
        );
        assert_eq!(harness.count(|call| matches!(call, Call::Download)), 1);
        assert_eq!(
            harness.count(|call| matches!(call, Call::Quit(false, true))),
            1
        );
    }

    #[tokio::test]
    async fn a_tauri_release_from_another_origin_or_name_is_never_downloaded() {
        for url in [
            format!("{RELEASES}/download/v0.2.0/Freehand-0.2.0-mac.zip"),
            format!("{RELEASES}/download/v0.2.0/Freehand-0.2.0-arm64.app.tar.gz?x=1"),
            "https://example.invalid/Freehand-0.2.0-arm64.app.tar.gz".to_string(),
        ] {
            let harness = Harness::new();
            let checked_url = url.clone();
            harness.engine.set_check(move |_| {
                Ok(Some(native_info(
                    "0.2.0",
                    true,
                    checked_url.clone(),
                    "fixture-signature",
                )))
            });
            harness.answer(0);
            harness.updates().check_updates().await;
            assert_eq!(
                harness.count(|call| matches!(call, Call::Download)),
                0,
                "{url}"
            );
            assert_eq!(
                harness.count(|call| matches!(call, Call::Quit(..))),
                0,
                "{url}"
            );
            let details = harness.dialogs().last().unwrap().detail.clone();
            assert!(
                details.contains("Automatic update failed"),
                "{url}: {details}"
            );
        }
    }

    #[tokio::test]
    async fn a_native_update_still_respects_cancellation_and_busy_refusal() {
        let canonical = format!("{RELEASES}/download/v0.2.0/Freehand-0.2.0-arm64.app.tar.gz");
        let harness = Harness::new();
        let checked = canonical.clone();
        harness.engine.set_check(move |_| {
            Ok(Some(native_info(
                "0.2.0",
                true,
                checked.clone(),
                "fixture-signature",
            )))
        });
        harness.answer(1);
        assert!(
            harness
                .updates()
                .check_updates()
                .await
                .contains("postponed")
        );
        assert_eq!(harness.count(|call| matches!(call, Call::Download)), 0);

        harness.releases.respond(vec![release("0.2.0")]);
        harness.service.set_ping(|| Ok(Health { busy: Some(true) }));
        for answer in [0, 0] {
            harness.answer(answer);
        }
        assert!(
            harness
                .updates()
                .check_updates()
                .await
                .contains("Finish running tasks")
        );
        assert_eq!(harness.count(|call| matches!(call, Call::Download)), 1);
        assert_eq!(harness.count(|call| matches!(call, Call::Quit(..))), 0);
        assert_eq!(harness.count(|call| matches!(call, Call::Recover)), 0);
    }

    #[tokio::test]
    async fn a_tauri_release_without_a_signature_is_never_downloaded() {
        let harness = Harness::new();
        harness.engine.set_check(|_| {
            Ok(Some(native_info(
                "0.2.0",
                true,
                format!("{RELEASES}/download/v0.2.0/Freehand-0.2.0-arm64.app.tar.gz"),
                "",
            )))
        });
        harness.answer(0);
        harness.updates().check_updates().await;
        assert_eq!(harness.count(|call| matches!(call, Call::Download)), 0);
        assert_eq!(harness.count(|call| matches!(call, Call::Quit(..))), 0);
    }

    #[tokio::test]
    async fn manual_only_builds_never_load_the_native_engine() {
        let mut harness = Harness::new();
        harness.config.manual_only = true;
        harness.config.mac_signed = true;
        harness.answer(0);
        let message = harness.updates().check_updates().await;
        assert!(message.contains("Opened the official download"));
        assert_eq!(harness.count(|call| matches!(call, Call::Updater)), 0);
        let dialog = harness.dialogs().into_iter().next().unwrap();
        assert!(
            dialog.detail.contains("cannot install updates in place"),
            "{dialog:?}"
        );
    }

    #[tokio::test]
    async fn unsupported_packages_offer_the_release_page_instead_of_another_architecture() {
        let mut harness = Harness::new();
        harness.config.platform = Platform::Linux;
        harness.config.arch = Arch::Arm64;
        harness.answer(0);
        harness.updates().check_updates().await;
        assert_eq!(harness.opened(), vec![format!("{RELEASES}/tag/v0.2.0")]);
        assert_eq!(harness.count(|call| matches!(call, Call::Updater)), 0);
    }

    #[tokio::test]
    async fn a_downloaded_update_survives_later_and_installs_without_network_or_a_second_download()
    {
        let harness = Harness::new();
        for answer in [0, 1, 0] {
            harness.answer(answer);
        }
        let updates = harness.updates();
        assert!(updates.check_updates().await.contains("Update downloaded"));
        assert_eq!(harness.count(|call| matches!(call, Call::Quit(..))), 0);
        assert!(updates.check_updates().await.contains("Restarting"));
        assert_eq!(
            harness.count(|call| matches!(call, Call::Releases(Channel::Preview))),
            1
        );
        for expected in [
            Call::Updater,
            Call::Check,
            Call::Download,
            Call::Quit(false, true),
        ] {
            assert_eq!(harness.count(|call| *call == expected), 1, "{expected:?}");
        }
        assert_eq!(
            lifecycle(&harness),
            vec![
                Call::Ping,
                Call::Prepare,
                Call::Save,
                Call::Shutdown,
                Call::Quit(false, true)
            ]
        );
        let config = harness.engine.configured().unwrap();
        assert!(!config.auto_download);
        assert!(!config.auto_install_on_app_quit);
        assert!(config.allow_prerelease);
        assert!(!config.allow_downgrade);
        assert_eq!(config.channel, "latest");
        assert!(harness.engine.has_error_handler());
        let feed = harness.engine.fed().unwrap();
        assert_eq!(feed.url, format!("{RELEASES}/download/v0.2.0/"));
        assert_eq!(feed.provider, "generic");
        assert_eq!(feed.channel, "latest");
        assert!(!feed.use_multiple_range_request);
    }

    #[tokio::test]
    async fn download_later_does_not_download_and_can_be_retried() {
        let harness = Harness::new();
        let updates = harness.updates();
        assert!(updates.check_updates().await.contains("postponed"));
        assert_eq!(harness.count(|call| matches!(call, Call::Download)), 0);
        harness.releases.respond(vec![release("0.2.0")]);
        harness.answer(0);
        harness.answer(1);
        updates.check_updates().await;
        assert_eq!(harness.count(|call| matches!(call, Call::Download)), 1);
        assert!(harness.engine.has_error_handler());
    }

    #[tokio::test]
    async fn busy_and_unknown_service_state_block_installation_but_keep_the_download() {
        for health in [Health { busy: Some(true) }, Health { busy: None }] {
            let harness = Harness::new();
            harness.service.set_ping(move || Ok(health));
            for answer in [0, 0, 0] {
                harness.answer(answer);
            }
            let updates = harness.updates();
            assert!(
                updates
                    .check_updates()
                    .await
                    .contains("Finish running tasks")
            );
            assert_eq!(harness.count(|call| matches!(call, Call::Save)), 0);
            assert_eq!(harness.count(|call| matches!(call, Call::Quit(..))), 0);
            harness
                .service
                .set_ping(|| Ok(Health { busy: Some(false) }));
            updates.check_updates().await;
            assert_eq!(harness.count(|call| matches!(call, Call::Download)), 1);
            assert_eq!(
                harness.count(|call| matches!(call, Call::Quit(false, true))),
                1
            );
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Step {
        Ping,
        Save,
        Shutdown,
    }

    #[tokio::test]
    async fn ping_save_and_shutdown_failures_never_quit_or_lose_the_download() {
        for step in [Step::Ping, Step::Save, Step::Shutdown] {
            let harness = Harness::new();
            let failing = Arc::new(AtomicBool::new(true));
            let ping_failing = failing.clone();
            harness.service.set_ping(move || {
                if ping_failing.load(Ordering::SeqCst) && step == Step::Ping {
                    Err(Error::Invoke("not ready".to_string()))
                } else {
                    Ok(Health { busy: Some(false) })
                }
            });
            let shutdown_failing = failing.clone();
            harness.service.set_shutdown(move || {
                if shutdown_failing.load(Ordering::SeqCst) && step == Step::Shutdown {
                    Err(Error::Invoke("not ready".to_string()))
                } else {
                    Ok(())
                }
            });
            let save_failing = failing.clone();
            harness.drafts.set(move || {
                if save_failing.load(Ordering::SeqCst) && step == Step::Save {
                    Err(Error::Invoke("not ready".to_string()))
                } else {
                    Ok(())
                }
            });
            for answer in [0, 0, 0] {
                harness.answer(answer);
            }
            let updates = harness.updates();
            assert!(
                updates
                    .check_updates()
                    .await
                    .contains("Installation could not start")
            );
            assert_eq!(harness.count(|call| matches!(call, Call::Quit(..))), 0);
            failing.store(false, Ordering::SeqCst);
            updates.check_updates().await;
            assert_eq!(
                harness.count(|call| matches!(call, Call::Quit(false, true))),
                1
            );
            assert_eq!(harness.count(|call| matches!(call, Call::Download)), 1);
        }
    }

    #[tokio::test]
    async fn concurrent_checks_share_one_operation_and_one_dialog() {
        let harness = Harness::new();
        let (sender, receiver) = oneshot::channel();
        harness.releases.wait(receiver);
        let updates = Arc::new(harness.updates());
        let first = tokio::spawn({
            let updates = updates.clone();
            async move { updates.check_updates().await }
        });
        let second = tokio::spawn({
            let updates = updates.clone();
            async move { updates.check_updates().await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        sender.send(vec![release("0.2.0")]).unwrap();
        let (first, second) = tokio::join!(first, second);
        assert_eq!(first.unwrap(), second.unwrap());
        assert_eq!(
            harness.count(|call| matches!(call, Call::Releases(Channel::Preview))),
            1
        );
        assert_eq!(harness.count(|call| matches!(call, Call::Dialog(_))), 1);
    }

    #[tokio::test]
    async fn a_cancelled_check_does_not_poison_later_checks() {
        let harness = Harness::new();
        let (_sender, receiver) = oneshot::channel();
        harness.releases.wait(receiver);
        let updates = Arc::new(harness.updates());
        let runner = tokio::spawn({
            let updates = updates.clone();
            async move { updates.check_updates().await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        runner.abort();
        let _ = runner.await;
        harness.releases.respond(vec![release("0.2.0")]);
        harness.answer(0);
        harness.answer(0);
        let message = updates.check_updates().await;
        assert!(message.contains("Restarting"));
        assert_eq!(
            harness.count(|call| matches!(call, Call::Releases(Channel::Preview))),
            2
        );
    }

    #[tokio::test]
    async fn failed_downloads_are_retryable_including_asynchronous_errors() {
        for asynchronous in [false, true] {
            let harness = Harness::new();
            harness.answer(0);
            harness.answer(1);
            harness.engine.set_download(move |engine| {
                if asynchronous {
                    engine.fail();
                    Ok(())
                } else {
                    Err(Error::Native("offline".to_string()))
                }
            });
            let updates = harness.updates();
            assert!(updates.check_updates().await.contains("postponed"));
            assert_eq!(harness.count(|call| matches!(call, Call::Quit(..))), 0);
            let details = harness.dialogs().last().unwrap().detail.clone();
            assert!(details.contains("Automatic update failed"));
            harness.engine.set_download(|_| Ok(()));
            harness.releases.respond(vec![release("0.2.0")]);
            harness.answer(0);
            harness.answer(0);
            updates.check_updates().await;
            assert_eq!(
                harness.count(|call| matches!(call, Call::Quit(false, true))),
                1
            );
            assert!(harness.engine.has_error_handler());
        }
    }

    #[tokio::test]
    async fn a_signed_client_refuses_unsigned_or_mismatched_native_metadata() {
        let unsigned = UpdateInfo {
            freehand_mac_signed: Some(false),
            ..update_info("0.2.0")
        };
        let mismatched = update_info("0.1.0");
        for info in [Some(unsigned), Some(mismatched), None] {
            let harness = Harness::new();
            harness.engine.set_check(move |_| Ok(info.clone()));
            harness.updates().check_updates().await;
            assert_eq!(harness.count(|call| matches!(call, Call::Download)), 0);
            assert_eq!(harness.count(|call| matches!(call, Call::Quit(..))), 0);
            let dialog = harness.dialogs().into_iter().next().unwrap();
            assert!(dialog.buttons[0].contains("download"));
        }
    }

    #[tokio::test]
    async fn linux_appimage_and_deb_use_native_updates_and_stable_excludes_prereleases() {
        for package_type in [PackageType::AppImage, PackageType::Deb] {
            let mut harness = Harness::new();
            harness.config.platform = Platform::Linux;
            harness.config.arch = Arch::X64;
            harness.config.package_type = package_type;
            harness.config.channel = Channel::Stable;
            let mut published = release("0.2.0");
            published.prerelease = false;
            harness.releases.respond(vec![published]);
            harness.answer(0);
            harness.answer(0);
            harness.updates().check_updates().await;
            assert_eq!(
                harness.count(|call| matches!(call, Call::Quit(false, true))),
                1
            );
            let config = harness.engine.configured().unwrap();
            assert!(!config.allow_prerelease);
        }
    }

    #[tokio::test]
    async fn offline_discovery_is_not_up_to_date_and_can_be_retried() {
        let harness = Harness::new();
        harness.releases.fail();
        let updates = harness.updates();
        assert!(updates.check_updates().await.contains("check failed"));
        harness.releases.respond(vec![]);
        assert!(updates.check_updates().await.contains("up to date"));
        assert_eq!(harness.count(|call| matches!(call, Call::Updater)), 0);
    }

    type Outcome =
        Box<dyn Fn(&mpsc::UnboundedSender<NativeEvent>) -> Result<(), Error> + Send + Sync>;

    struct MockValidator {
        sender: Mutex<Option<mpsc::UnboundedSender<NativeEvent>>>,
        outcome: Mutex<Outcome>,
    }

    impl MockValidator {
        fn new(
            outcome: impl Fn(&mpsc::UnboundedSender<NativeEvent>) -> Result<(), Error>
            + Send
            + Sync
            + 'static,
        ) -> Self {
            Self {
                sender: Mutex::new(None),
                outcome: Mutex::new(Box::new(outcome)),
            }
        }

        fn closed(&self) -> bool {
            lock(&self.sender)
                .as_ref()
                .is_none_or(|sender| sender.is_closed())
        }
    }

    impl MacValidator for MockValidator {
        fn check_for_updates(&self) -> Result<(), Error> {
            let sender = lock(&self.sender).clone().expect("listener subscribed");
            (*lock(&self.outcome))(&sender)
        }

        fn events(&self) -> mpsc::UnboundedReceiver<NativeEvent> {
            let (sender, receiver) = mpsc::unbounded_channel();
            *lock(&self.sender) = Some(sender);
            receiver
        }
    }

    #[tokio::test]
    async fn native_validation_success_error_throw_and_timeout_remove_their_listeners() {
        let cases = [
            (
                "success",
                MockValidator::new(|sender| {
                    sender.send(NativeEvent::Downloaded).unwrap();
                    Ok(())
                }),
                false,
            ),
            (
                "error",
                MockValidator::new(|sender| {
                    sender
                        .send(NativeEvent::Error("signature".to_string()))
                        .unwrap();
                    Ok(())
                }),
                false,
            ),
            (
                "throw",
                MockValidator::new(|_| Err(Error::Native("signature".to_string()))),
                false,
            ),
            ("timeout", MockValidator::new(|_| Ok(())), true),
        ];
        for (name, validator, timeout) in cases {
            let wait = if timeout {
                Duration::from_millis(20)
            } else {
                Duration::from_millis(100)
            };
            let result = prepare_mac_install(&validator, wait).await;
            match name {
                "success" => assert_eq!(result, Ok(())),
                "error" | "throw" => assert!(
                    matches!(result, Err(Error::Native(message)) if message.contains("signature"))
                ),
                "timeout" => assert_eq!(result, Err(Error::ValidationTimedOut)),
                _ => unreachable!(),
            }
            assert!(validator.closed(), "{name}");
        }
    }

    #[tokio::test]
    async fn native_signature_failure_never_shuts_down_the_service() {
        let harness = Harness::new();
        let engine = harness.engine.clone();
        harness.prepare.set(move || {
            engine.fail();
            Err(Error::Native("signature mismatch".to_string()))
        });
        for answer in [0, 0, 1] {
            harness.answer(answer);
        }
        harness.updates().check_updates().await;
        assert_eq!(harness.count(|call| matches!(call, Call::Shutdown)), 0);
        assert_eq!(harness.count(|call| matches!(call, Call::Save)), 0);
        assert_eq!(harness.count(|call| matches!(call, Call::Quit(..))), 0);
        let details = harness.dialogs().last().unwrap().detail.clone();
        assert!(details.contains("verification or installation failed"));
    }

    #[tokio::test]
    async fn installer_rejection_after_shutdown_recovers_the_service_and_offers_a_manual_download()
    {
        let mut harness = Harness::new();
        harness.config.platform = Platform::Linux;
        harness.config.arch = Arch::X64;
        harness.config.package_type = PackageType::Deb;
        harness.engine.set_quit(|engine| {
            engine.fail();
            Ok(())
        });
        for answer in [0, 0, 1] {
            harness.answer(answer);
        }
        harness.updates().check_updates().await;
        assert_eq!(harness.count(|call| matches!(call, Call::Shutdown)), 1);
        assert_eq!(harness.count(|call| matches!(call, Call::Recover)), 1);
        let details = harness.dialogs().last().unwrap().detail.clone();
        assert!(details.contains("verification or installation failed"));
    }

    #[tokio::test]
    async fn an_incomplete_feed_never_falls_back_from_apple_silicon_to_intel() {
        let harness = Harness::new();
        harness.engine.set_check(|_| {
            Ok(Some(UpdateInfo {
                version: "0.2.0".to_string(),
                freehand_mac_signed: Some(true),
                files: vec![UpdateFile {
                    url: "Freehand-0.2.0-mac.zip".to_string(),
                    sha512: Some("fixture-hash".to_string()),
                }],
                is_update_available: None,
                native: None,
            }))
        });
        harness.updates().check_updates().await;
        assert_eq!(harness.count(|call| matches!(call, Call::Download)), 0);
        let dialog = harness.dialogs().into_iter().next().unwrap();
        assert!(dialog.detail.contains("Automatic update failed"));
    }

    #[tokio::test]
    async fn rpm_updates_offer_only_the_matching_manual_rpm_download() {
        for missing in [false, true] {
            let mut harness = Harness::new();
            harness.config.platform = Platform::Linux;
            harness.config.arch = Arch::X64;
            harness.config.package_type = PackageType::Rpm;
            let mut published = release("0.2.0");
            if missing {
                published
                    .assets
                    .retain(|asset| !asset.name.ends_with(".rpm"));
            }
            harness.releases.respond(vec![published]);
            harness.answer(0);
            harness.updates().check_updates().await;
            assert_eq!(harness.count(|call| matches!(call, Call::Updater)), 0);
            assert_eq!(harness.count(|call| matches!(call, Call::Quit(..))), 0);
            let expected = if missing {
                format!("{RELEASES}/tag/v0.2.0")
            } else {
                format!("{RELEASES}/download/v0.2.0/freehand-desktop-0.2.0.x86_64.rpm")
            };
            assert_eq!(harness.opened(), vec![expected]);
        }
    }
}
