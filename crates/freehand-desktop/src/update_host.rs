//! Tauri boundaries for [`crate::updates`]: dialogs, the browser opener, the local service,
//! draft flushing and the signed Tauri updater engine.
//!
//! Release discovery and the install lifecycle stay in `updates.rs`. The engine below is the
//! maintained `tauri-plugin-updater`: it fetches the release's `latest.json`, selects the asset
//! for this target, verifies the minisign signature (including the signed version) before any
//! install, and replaces the macOS app bundle or Linux AppImage only after that check. Builds
//! without a compiled-in public key stay manual and never construct the engine.

use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};
use tauri_plugin_updater::{Update, UpdaterExt};
use url::Url;

use crate::app::{self, AppState};
use crate::service::{self, Ping};
use crate::updates::{
    Arch, BoxFuture, CallService, Channel, Config, Dialog, Error, FETCH_TIMEOUT, Feed, Health,
    NativeUpdate, NativeUpdater, OpenExternal, PackageType, Platform, PrepareInstall, RELEASES,
    Release, ReleaseSource, SaveDrafts, ShowDialog, UpdateInfo, UpdaterConfig,
};

const NO_NATIVE_UPDATER: &str =
    "No signed updater is configured for this build; download the official installer.";

struct Host {
    app: AppHandle,
}

fn dialog_buttons(labels: &[String]) -> MessageDialogButtons {
    match labels {
        [ok, cancel] => MessageDialogButtons::OkCancelCustom(ok.clone(), cancel.clone()),
        [yes, no, cancel, ..] => {
            MessageDialogButtons::YesNoCancelCustom(yes.clone(), no.clone(), cancel.clone())
        }
        [ok] => MessageDialogButtons::OkCustom(ok.clone()),
        _ => MessageDialogButtons::Ok,
    }
}

fn dialog_answer(result: MessageDialogResult, labels: &[String], cancel_id: usize) -> usize {
    let fallback = cancel_id.min(labels.len().saturating_sub(1));
    match result {
        MessageDialogResult::Custom(label) => labels
            .iter()
            .position(|candidate| *candidate == label)
            .unwrap_or(fallback),
        MessageDialogResult::Ok | MessageDialogResult::Yes => 0,
        MessageDialogResult::No => 1.min(labels.len().saturating_sub(1)),
        MessageDialogResult::Cancel => fallback,
    }
}

impl ShowDialog for Host {
    fn show<'a>(&'a self, dialog: Dialog) -> BoxFuture<'a, Result<usize, Error>> {
        let app = self.app.clone();
        Box::pin(async move {
            let message = if dialog.detail.is_empty() {
                dialog.message
            } else {
                format!("{}\n\n{}", dialog.message, dialog.detail)
            };
            let labels = dialog.buttons;
            let answer = tauri::async_runtime::spawn_blocking(move || {
                let result = app
                    .dialog()
                    .message(message)
                    .title("Freehand")
                    .kind(MessageDialogKind::Info)
                    .buttons(dialog_buttons(&labels))
                    .blocking_show_with_result();
                dialog_answer(result, &labels, dialog.cancel_id)
            })
            .await
            .map_err(|error| Error::Invoke(error.to_string()))?;
            Ok(answer)
        })
    }
}

impl OpenExternal for Host {
    fn open<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<(), Error>> {
        let parsed = Url::parse(url).map_err(|error| Error::Invoke(error.to_string()));
        Box::pin(async move {
            app::open_external(&parsed?);
            Ok(())
        })
    }
}

impl CallService for Host {
    fn ping<'a>(&'a self) -> BoxFuture<'a, Result<Health, Error>> {
        let address = self.address();
        Box::pin(async move {
            let address = address?;
            tauri::async_runtime::spawn_blocking(move || match service::ping(&address) {
                Some(Ping::Busy) => Ok(Health { busy: Some(true) }),
                Some(Ping::Idle) => Ok(Health { busy: Some(false) }),
                Some(Ping::Unknown) => Ok(Health { busy: None }),
                None => Err(Error::Invoke(
                    "The local service is not answering.".to_owned(),
                )),
            })
            .await
            .map_err(|error| Error::Invoke(error.to_string()))?
        })
    }

    fn shutdown<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
        let address = self.address();
        Box::pin(async move {
            let address = address?;
            tauri::async_runtime::spawn_blocking(move || {
                service::shutdown(&address).map_err(Error::Invoke)
            })
            .await
            .map_err(|error| Error::Invoke(error.to_string()))?
        })
    }

    fn recover<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
        let app = self.app.clone();
        Box::pin(async move {
            tauri::async_runtime::spawn_blocking(move || {
                app::restart(&app, false).map_err(Error::Invoke)
            })
            .await
            .map_err(|error| Error::Invoke(error.to_string()))?
        })
    }
}

impl Host {
    fn address(&self) -> Result<service::Address, Error> {
        self.app
            .try_state::<AppState>()
            .and_then(|state| state.current())
            .map(|current| current.address)
            .ok_or_else(|| Error::Invoke("The local service is not running.".to_owned()))
    }
}

impl SaveDrafts for Host {
    fn save<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
        let app = self.app.clone();
        Box::pin(async move {
            tauri::async_runtime::spawn_blocking(move || {
                app::flush_drafts(&app).map_err(Error::Invoke)
            })
            .await
            .map_err(|error| Error::Invoke(error.to_string()))?
        })
    }
}

struct CachedUpdate {
    update: Update,
    bytes: Option<Vec<u8>>,
}

struct TauriUpdater {
    app: AppHandle,
    pubkey: String,
    feed: Mutex<Option<Feed>>,
    current: Mutex<Option<CachedUpdate>>,
    error_handler: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl TauriUpdater {
    fn new(app: AppHandle, pubkey: String) -> Self {
        Self {
            app,
            pubkey,
            feed: Mutex::new(None),
            current: Mutex::new(None),
            error_handler: Mutex::new(None),
        }
    }

    fn fail(&self, message: impl Into<String>) -> Error {
        if let Some(handler) = lock(&self.error_handler).as_ref() {
            handler();
        }
        Error::Native(message.into())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The tag in a pinned official release feed URL, e.g. `v0.2.0`.
fn release_tag(feed: &str) -> Option<&str> {
    let tag = feed
        .strip_prefix(&format!("{RELEASES}/download/"))?
        .strip_suffix('/')?;
    if tag.is_empty() || tag.contains('/') {
        None
    } else {
        Some(tag)
    }
}

/// `feed` is the pinned official release directory; only its `latest.json` may be fetched.
fn manifest_url(feed: &str) -> Result<(Url, String), Error> {
    let base = Url::parse(feed).map_err(|_| Error::MissingMetadata)?;
    let tag = release_tag(feed).ok_or(Error::MissingMetadata)?.to_owned();
    if base.scheme() != "https"
        || base.host_str() != Some("github.com")
        || base.query().is_some()
        || base.fragment().is_some()
        || !base
            .path()
            .starts_with("/spgsroot/FreeHand-rs/releases/download/")
    {
        return Err(Error::MissingMetadata);
    }
    let manifest = base
        .join("latest.json")
        .map_err(|_| Error::MissingMetadata)?;
    Ok((manifest, tag))
}

impl NativeUpdater for TauriUpdater {
    fn configure(&self, _config: UpdaterConfig) {}

    fn set_feed_url(&self, feed: Feed) {
        *lock(&self.feed) = Some(feed);
    }

    fn check_for_updates<'a>(&'a self) -> BoxFuture<'a, Result<Option<UpdateInfo>, Error>> {
        Box::pin(async move {
            let feed = lock(&self.feed)
                .clone()
                .ok_or_else(|| self.fail("No pinned release feed".to_owned()))?;
            let (endpoint, tag) = manifest_url(&feed.url)?;
            let updater = self
                .app
                .updater_builder()
                .endpoints(vec![endpoint])
                .map_err(|error| self.fail(error.to_string()))?
                .pubkey(self.pubkey.clone())
                .timeout(FETCH_TIMEOUT)
                .build()
                .map_err(|error| self.fail(error.to_string()))?;
            let Some(update) = updater
                .check()
                .await
                .map_err(|error| self.fail(format!("Update check failed: {error}")))?
            else {
                return Ok(None);
            };
            let canonical = format!("{RELEASES}/download/{tag}/");
            if !update.download_url.as_str().starts_with(&canonical) {
                return Err(
                    self.fail("The update asset is not from the selected release".to_owned())
                );
            }
            if update.signature.trim().is_empty() {
                return Err(self.fail("The update has no signature".to_owned()));
            }
            let signed = update
                .raw_json
                .get("freehandMacSigned")
                .and_then(Value::as_bool);
            let info = UpdateInfo {
                version: update.version.clone(),
                freehand_mac_signed: signed,
                files: Vec::new(),
                is_update_available: None,
                native: Some(NativeUpdate {
                    url: update.download_url.to_string(),
                    signature: update.signature.clone(),
                }),
            };
            *lock(&self.current) = Some(CachedUpdate {
                update,
                bytes: None,
            });
            Ok(Some(info))
        })
    }

    fn download_update<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            let update = lock(&self.current)
                .as_ref()
                .map(|cached| cached.update.clone())
                .ok_or_else(|| self.fail("No update is ready to download".to_owned()))?;
            let bytes = update
                .download(|_, _| {}, || {})
                .await
                .map_err(|error| self.fail(format!("Update download failed: {error}")))?;
            if let Some(cached) = lock(&self.current).as_mut() {
                cached.bytes = Some(bytes);
            }
            Ok(())
        })
    }

    fn quit_and_install(&self, _silent: bool, _run_after: bool) -> Result<(), Error> {
        let cached = lock(&self.current)
            .take()
            .ok_or_else(|| self.fail("No update is ready to install".to_owned()))?;
        let bytes = cached
            .bytes
            .as_deref()
            .ok_or_else(|| self.fail("The update was not downloaded".to_owned()))?;
        cached
            .update
            .install(bytes)
            .map_err(|error| self.fail(format!("Update install failed: {error}")))?;
        drop(cached);
        self.app.request_restart();
        Ok(())
    }

    fn set_error_handler(&self, handler: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.error_handler) = Some(handler);
    }
}

impl PrepareInstall for TauriUpdater {
    fn prepare<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            let current = lock(&self.current);
            let cached = current
                .as_ref()
                .ok_or_else(|| Error::Native("No update is ready".to_owned()))?;
            let bytes = cached
                .bytes
                .as_deref()
                .ok_or_else(|| Error::Native("The update was not downloaded".to_owned()))?;
            cached
                .update
                .verify(bytes)
                .map_err(|error| self.fail(format!("Update verification failed: {error}")))
        })
    }
}

struct NoReleaseSource;

impl ReleaseSource for NoReleaseSource {
    fn releases<'a>(&'a self, _channel: Channel) -> BoxFuture<'a, Result<Vec<Release>, Error>> {
        Box::pin(async { Err(Error::Discovery) })
    }
}

struct NoInPlaceInstaller;

impl PrepareInstall for NoInPlaceInstaller {
    fn prepare<'a>(&'a self) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(async { Err(Error::Native(NO_NATIVE_UPDATER.to_owned())) })
    }
}

fn package_type() -> PackageType {
    // Electron recorded deb/rpm in a package-type resource; the native bundle has no such marker.
    if std::env::var_os("APPIMAGE").is_some() {
        PackageType::AppImage
    } else {
        PackageType::Other
    }
}

fn channel() -> Channel {
    // build.rs embeds the workflow's validated `preview` or `stable` choice.
    option_env!("FREEHAND_UPDATE_CHANNEL")
        .and_then(|name| Channel::parse(name).ok())
        .unwrap_or(Channel::Preview)
}

fn mac_signed() -> bool {
    option_env!("FREEHAND_MAC_SIGNED") == Some("true")
}

fn updater_pubkey() -> Option<String> {
    option_env!("FREEHAND_UPDATER_PUBKEY")
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
}

/// Build the one updater lifecycle this installed app keeps for its lifetime.
pub(crate) fn config(app: &AppHandle) -> Config {
    let host = Arc::new(Host { app: app.clone() });
    let releases: Arc<dyn ReleaseSource> = match crate::updates::GithubReleases::new() {
        Ok(releases) => Arc::new(releases),
        Err(_) => Arc::new(NoReleaseSource),
    };
    let updater = updater_pubkey().map(|key| Arc::new(TauriUpdater::new(app.clone(), key)));
    let manual_only = updater.is_none();
    let get_updater = {
        let updater = updater.clone();
        Arc::new(move || -> Result<Arc<dyn NativeUpdater>, Error> {
            updater
                .clone()
                .map(|updater| updater as Arc<dyn NativeUpdater>)
                .ok_or_else(|| Error::Native(NO_NATIVE_UPDATER.to_owned()))
        })
    };
    let prepare_install: Arc<dyn PrepareInstall> = match &updater {
        Some(updater) => updater.clone(),
        None => Arc::new(NoInPlaceInstaller),
    };
    Config {
        current_version: env!("CARGO_PKG_VERSION").to_owned(),
        channel: channel(),
        platform: Platform::parse(std::env::consts::OS),
        arch: Arch::parse(std::env::consts::ARCH),
        package_type: package_type(),
        mac_signed: mac_signed(),
        manual_only,
        releases,
        get_updater,
        show_dialog: host.clone(),
        open_external: host.clone(),
        call_service: host.clone(),
        save_drafts: host,
        prepare_install,
    }
}

/// Show the message an update operation produced, as the Electron menu did.
pub(crate) fn show_message(app: &AppHandle, message: impl Into<String>) {
    app.dialog()
        .message(message.into())
        .title("Freehand")
        .kind(MessageDialogKind::Info)
        .show(|_| {});
}

/// The page command's shape: `{ "message": "..." }`, like `desktop/main.js`.
pub(crate) fn message(value: impl Into<String>) -> Value {
    serde_json::json!({ "message": value.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialog_labels_select_the_first_button_and_postpone_otherwise() {
        let labels = ["Download".to_owned(), "Later".to_owned()];
        assert_eq!(dialog_answer(MessageDialogResult::Ok, &labels, 1), 0);
        assert_eq!(dialog_answer(MessageDialogResult::Yes, &labels, 1), 0);
        assert_eq!(
            dialog_answer(MessageDialogResult::Custom(labels[0].clone()), &labels, 1),
            0
        );
        assert_eq!(dialog_answer(MessageDialogResult::No, &labels, 1), 1);
        assert_eq!(dialog_answer(MessageDialogResult::Cancel, &labels, 1), 1);
        assert_eq!(
            dialog_answer(MessageDialogResult::Custom("Later".to_owned()), &labels, 1),
            1
        );
    }

    #[test]
    fn only_the_pinned_official_release_feed_is_accepted() {
        let feed = format!("{RELEASES}/download/v0.2.0/");
        let (url, tag) = manifest_url(&feed).unwrap();
        assert_eq!(tag, "v0.2.0");
        assert_eq!(
            url.as_str(),
            format!("{RELEASES}/download/v0.2.0/latest.json")
        );
        for bad in [
            format!("{RELEASES}/download/v0.2.0"),
            format!("{RELEASES}/download/v0.2.0/../v0.1.0/"),
            "https://example.invalid/download/v0.2.0/".to_owned(),
            format!("{RELEASES}/download/v0.2.0/?x=1"),
            "http://github.com/spgsroot/FreeHand-rs/releases/download/v0.2.0/".to_owned(),
            "https://github.com/microsoft/FreeHand/releases/download/v0.2.0/".to_owned(),
        ] {
            assert!(manifest_url(&bad).is_err(), "{bad}");
        }
    }
}
