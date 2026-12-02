//! Tells the user when a newer Abajoue exists, and installs it on a click.
//!
//! "Notify only": the app looks for a newer version on GitHub, but never
//! downloads or installs anything without a click. `tauri-plugin-updater`
//! reads the `latest.json` of the latest release (see `plugins.updater` in
//! tauri.conf.json) and only installs an archive whose signature matches the
//! public key embedded in the app, so a hijacked download cannot run.
//!
//! The webview does not get the plugin's own commands (no `updater:*`
//! permission): it goes through the commands in lib.rs, which call this
//! module. None of them sits behind the Touch ID lock, since neither the
//! version nor its availability is secret.
//!
//! A development build never touches the network: its status stays
//! [`Status::Disabled`].
//!
//! Rust is the source of truth: [`UpdateState`] is sent to the webview
//! through [`CHANGED_EVENT`] on every change, and the menu bar entry follows
//! (see [`TrayItem`]).

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

use crate::clipboard::History;
use crate::tray;

/// Sent to the frontend whenever the state changes. The payload is an
/// [`UpdateState`].
pub const CHANGED_EVENT: &str = "update:changed";

/// Where the release notes of a version live (the tag is `v<version>`).
const RELEASES_URL: &str = "https://github.com/alicanyuksel/abajoue/releases/tag";

/// The first check waits a little, so that the launch itself stays light.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(60);
/// Between two successful checks.
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// How often the checker looks at the clock. The sleep is a monotonic one,
/// which stops while the Mac sleeps: waking up often, and deciding from the
/// wall clock, is what makes a check happen soon after the Mac wakes up.
const WAKE_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// A check that gets no answer must not block the next ones for ever.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// The same for a download, which is much bigger: a stalled one gives up.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// What the user reads when something goes wrong (the detail goes to the log).
const CHECK_FAILED: &str = "La recherche de mise à jour a échoué.";
const INSTALL_FAILED: &str = "La mise à jour n'a pas pu être téléchargée ou installée.";
const NOTHING_TO_INSTALL: &str = "Il n'y a pas de mise à jour à installer.";
const BUSY: &str = "Une recherche ou une installation est déjà en cours.";

/// Where the update stands, as the webview sees it (see `UpdateStatus` in
/// src/lib/updates.ts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Status {
    /// A development build: the network is never used.
    Disabled,
    /// No newer version is known. `checked_at` is when the last successful
    /// check ended, in ms since the Unix epoch.
    Idle { checked_at: Option<i64> },
    /// A check the user asked for is under way.
    Checking,
    /// A newer version waits for a click.
    Available { version: String, notes_url: String },
    Downloading {
        version: String,
        /// `None` when the server did not say how big the download is.
        percent: Option<u8>,
    },
    /// Installed; the app is about to start again.
    Restarting { version: String },
    Failed {
        /// A short text for the user.
        message: String,
        /// The version that could not be installed, so it can be retried.
        /// `None` for a check that failed.
        version: Option<String>,
    },
}

/// What `update_state`, `check_for_update` and [`CHANGED_EVENT`] carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    /// The version that is running.
    pub current: String,
    pub status: Status,
    /// Just updated, and Accessibility no longer works for this build, because
    /// it follows the app's signature and that changed: see
    /// [`needs_reauthorization`].
    pub reauthorize_paste: bool,
}

/// What the "update" entry of the menu bar menu and the icon's tooltip say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayItem {
    pub label: String,
    /// Only a click that can do something is enabled.
    pub enabled: bool,
    pub tooltip: String,
}

impl TrayItem {
    /// Only the running version, as a line of text with nothing to click.
    pub fn version(current: &str) -> Self {
        Self {
            label: format!("Abajoue {current}"),
            enabled: false,
            tooltip: "Abajoue".to_owned(),
        }
    }

    fn for_state(state: &UpdateState) -> Self {
        // The tooltip only mentions a version that waits for the user, not one
        // that is already on its way.
        let waiting = |label: String, version: &str| Self {
            label,
            enabled: true,
            tooltip: format!("Abajoue · version {version} disponible"),
        };
        let working = |label: String| Self {
            label,
            enabled: false,
            tooltip: "Abajoue".to_owned(),
        };
        match &state.status {
            Status::Available { version, .. } => {
                waiting(format!("Installer la version {version}"), version)
            }
            Status::Failed {
                version: Some(version),
                ..
            } => waiting(format!("Réessayer d’installer la {version}"), version),
            Status::Downloading {
                version,
                percent: Some(percent),
            } => working(format!("Téléchargement de la {version}… {percent} %")),
            Status::Downloading {
                version,
                percent: None,
            } => working(format!("Téléchargement de la {version}…")),
            Status::Restarting { .. } => working("Redémarrage…".to_owned()),
            Status::Disabled
            | Status::Idle { .. }
            | Status::Checking
            | Status::Failed { version: None, .. } => Self::version(&state.current),
        }
    }
}

/// What changes while the app runs, behind one lock. The lock is only ever
/// held for a few assignments: never across a check, a download or a call into
/// the menu bar, which may wait for the main thread.
struct Inner {
    status: Status,
    /// A check or an install is under way: no other one starts. A background
    /// check does not show in `status`, so this is what tells them apart.
    busy: bool,
    /// The end of the last successful check, manual or not.
    last_checked: Option<i64>,
}

/// What a check found.
enum Found {
    Newer(String),
    Nothing,
    Failed,
}

impl Inner {
    fn new(status: Status) -> Self {
        Self {
            status,
            busy: false,
            last_checked: None,
        }
    }

    /// Takes the right to check, or says no: never two at once, none while an
    /// install runs, none in a development build.
    ///
    /// Only a check the user asked for shows as [`Status::Checking`], and only
    /// when nothing else is on display: a pending update, or the failure of an
    /// install, must not blink every six hours when the background check runs.
    fn begin_check(&mut self, manual: bool) -> bool {
        if self.busy || self.status == Status::Disabled {
            return false;
        }
        self.busy = true;
        if manual
            && matches!(
                self.status,
                Status::Idle { .. } | Status::Failed { version: None, .. }
            )
        {
            self.status = Status::Checking;
        }
        true
    }

    fn end_check(&mut self, found: Found, now: i64) {
        self.busy = false;
        match found {
            Found::Newer(version) => {
                self.last_checked = Some(now);
                self.status = Status::Available {
                    notes_url: notes_url(&version),
                    version,
                };
            }
            Found::Nothing => {
                self.last_checked = Some(now);
                self.status = Status::Idle {
                    checked_at: Some(now),
                };
            }
            // Offline, GitHub down... A background check says nothing and the
            // status stays as it was (the next wake-up tries again, since
            // nothing was checked). The user only hears about the one they asked for.
            Found::Failed => {
                if self.status == Status::Checking {
                    self.status = Status::Failed {
                        message: CHECK_FAILED.to_owned(),
                        version: None,
                    };
                }
            }
        }
    }

    /// Takes the right to install what is known, and returns its version.
    fn begin_install(&mut self) -> Result<String, &'static str> {
        if self.busy {
            return Err(BUSY);
        }
        let version = match &self.status {
            Status::Available { version, .. }
            | Status::Failed {
                version: Some(version),
                ..
            } => version.clone(),
            _ => return Err(NOTHING_TO_INSTALL),
        };
        self.busy = true;
        self.status = Status::Downloading {
            version: version.clone(),
            percent: None,
        };
        Ok(version)
    }

    /// The download goes on (or starts again, for another version).
    fn downloading(&mut self, version: &str, percent: Option<u8>) {
        self.status = Status::Downloading {
            version: version.to_owned(),
            percent,
        };
    }

    /// Installed. `busy` stays set: nothing else may start before the restart.
    fn restarting(&mut self, version: &str) {
        self.status = Status::Restarting {
            version: version.to_owned(),
        };
    }

    /// The install found nothing to install any more (the release was
    /// withdrawn, or the app is up to date after all).
    fn nothing_to_install(&mut self, now: i64) {
        self.busy = false;
        self.last_checked = Some(now);
        self.status = Status::Idle {
            checked_at: Some(now),
        };
    }

    fn install_failed(&mut self, version: &str) {
        self.busy = false;
        self.status = Status::Failed {
            message: INSTALL_FAILED.to_owned(),
            version: Some(version.to_owned()),
        };
    }
}

/// Managed state of the whole module.
struct Updates {
    /// The version that is running.
    current: String,
    /// The version that ran before this launch, if one was recorded.
    previous: Option<String>,
    inner: Mutex<Inner>,
    /// Orders what [`publish`] sends: without it, two tasks could emit their
    /// states in the wrong order and leave the webview on the older one. Only
    /// tasks that are not the main thread may take it, since they wait for
    /// the main thread while holding it.
    publishing: Mutex<()>,
}

impl Updates {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn state(&self) -> UpdateState {
        UpdateState {
            current: self.current.clone(),
            status: self.lock().status.clone(),
            reauthorize_paste: needs_reauthorization(
                self.previous.as_deref(),
                &self.current,
                accessibility_trusted(),
            ),
        }
    }
}

/// The page that tells what a version changes.
fn notes_url(version: &str) -> String {
    format!("{RELEASES_URL}/v{version}")
}

/// After an update, the "just updated" reminder is due when macOS no longer
/// trusts the app: the Accessibility permission follows the app's signature.
/// Releases all share one certificate, so an update keeps it and the reminder
/// shows once: when coming from a version signed ad hoc (0.5.0 or older, whose
/// signature was the hash of that exact build), or if the certificate is ever
/// replaced. The switch in System Settings then stays on but does nothing, and
/// `↵` only copies until the user removes Abajoue from the list and adds it
/// again. Once macOS trusts the app again, the reminder goes away on its own.
fn needs_reauthorization(previous: Option<&str>, current: &str, trusted: bool) -> bool {
    previous.is_some_and(|previous| previous != current) && !trusted
}

/// Whether macOS lets this build send keystrokes, without asking the user.
fn accessibility_trusted() -> bool {
    #[cfg(target_os = "macos")]
    return crate::paste::is_trusted();
    // Nothing to re-grant elsewhere.
    #[cfg(not(target_os = "macos"))]
    true
}

/// Whether a check is due. The clock is the wall clock, which keeps running
/// while the Mac sleeps.
fn is_due(now: i64, last_checked: Option<i64>, launched: i64) -> bool {
    // A clock set back puts the reference in the future: nobody can tell how
    // long ago it really was, and a check costs next to nothing.
    match last_checked {
        None => now < launched || now - launched >= millis(FIRST_CHECK_DELAY),
        Some(at) => now < at || now - at >= millis(CHECK_INTERVAL),
    }
}

const fn millis(duration: Duration) -> i64 {
    duration.as_millis() as i64
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// The share of the download done, in whole percents, when its size is known.
fn percent_of(downloaded: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|total| *total > 0)?;
    let percent = (u128::from(downloaded) * 100 / u128::from(total)).min(100);
    u8::try_from(percent).ok()
}

/// Registers the plugin, notes which version runs (to know later whether the
/// app was just updated) and starts the checker. Call once from `setup`, after
/// the tray exists and `History` is managed.
pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    app.plugin(tauri_plugin_updater::Builder::new().build())?;

    let current = app.package_info().version.to_string();
    let previous = app
        .state::<History>()
        .swap_last_version(&current)
        .unwrap_or_else(|err| {
            log::error!("could not read the last version that ran: {err}");
            None
        });
    match previous.as_deref() {
        Some(previous) if previous != current => {
            log::info!("version {current}, updated from {previous}")
        }
        _ => log::info!("version {current}"),
    }

    let status = if cfg!(debug_assertions) {
        Status::Disabled
    } else {
        Status::Idle { checked_at: None }
    };
    app.manage(Updates {
        current,
        previous,
        inner: Mutex::new(Inner::new(status)),
        publishing: Mutex::new(()),
    });
    // No `publish` here: the tray was just made with the running version, and
    // nobody listens yet.

    if cfg!(debug_assertions) {
        log::info!("updates are off in a development build");
        return Ok(());
    }
    spawn_checker(app.clone())?;
    Ok(())
}

pub fn state(app: &AppHandle) -> UpdateState {
    app.state::<Updates>().state()
}

/// Sends the current state to the webview and the menu bar.
///
/// Never call it from the main thread once tasks are running, and never while
/// holding [`Updates::lock`]: the menu bar change waits for the main thread.
fn publish(app: &AppHandle) {
    let updates = app.state::<Updates>();
    let _in_order = updates
        .publishing
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // Read inside the lock, so the last to publish sends the latest state.
    let state = updates.state();
    if let Err(err) = app.emit(CHANGED_EVENT, &state) {
        log::error!("could not send {CHANGED_EVENT}: {err}");
    }
    tray::show_update(app, &TrayItem::for_state(&state));
}

/// Looks for a newer version, from GitHub. `Ok(None)`: this one is the latest.
async fn find_update(
    app: &AppHandle,
) -> Result<Option<tauri_plugin_updater::Update>, tauri_plugin_updater::Error> {
    app.updater_builder()
        .timeout(CHECK_TIMEOUT)
        .build()?
        .check()
        .await
}

/// Checks the clock every [`WAKE_INTERVAL`] and looks for an update when one
/// is due. A thread of its own, like the other watchers.
fn spawn_checker(app: AppHandle) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("update-checker".into())
        .spawn(move || {
            let launched = now_ms();
            std::thread::sleep(FIRST_CHECK_DELAY);
            loop {
                let last_checked = app.state::<Updates>().lock().last_checked;
                if is_due(now_ms(), last_checked, launched) {
                    tauri::async_runtime::block_on(check(&app, false));
                }
                std::thread::sleep(WAKE_INTERVAL);
            }
        })?;
    Ok(())
}

/// Checks now, because the user asked. Resolves once the check is over, with
/// the state afterwards: a failure shows as [`Status::Failed`].
pub async fn check_now(app: &AppHandle) -> UpdateState {
    check(app, true).await;
    state(app)
}

/// One check. `manual` is true when the user asked for it. Does nothing when
/// another check or an install runs.
async fn check(app: &AppHandle, manual: bool) {
    let updates = app.state::<Updates>();
    let started = updates.lock().begin_check(manual);
    if !started {
        return;
    }
    if manual {
        publish(app);
    }

    let found = match find_update(app).await {
        Ok(Some(update)) => {
            log::info!(
                "update check: {} is out (running {})",
                update.version,
                updates.current
            );
            Found::Newer(update.version)
        }
        Ok(None) => {
            log::info!("update check: {} is the latest", updates.current);
            Found::Nothing
        }
        Err(err) => {
            log::warn!("update check failed: {err}");
            Found::Failed
        }
    };
    updates.lock().end_check(found, now_ms());
    publish(app);
}

/// What became of an install.
enum Installed {
    Done(String),
    /// There is no update any more.
    Gone,
    Failed(String),
}

/// Downloads the update, installs it and restarts the app. Resolves with an
/// error (a text for the user) when it could not: the state then says
/// [`Status::Failed`], so the user can retry. On success the app restarts and
/// this never matters again.
pub async fn install(app: &AppHandle) -> Result<(), String> {
    let updates = app.state::<Updates>();
    let known = updates.lock().begin_install().map_err(String::from)?;
    publish(app);
    log::info!("installing {known} over {}", updates.current);

    match download_and_install(app, known.clone()).await {
        Installed::Done(version) => {
            updates.lock().restarting(&version);
            publish(app);
            log::info!("{version} installed, restarting");
            // Not `restart()`: from a task, it would park this thread for
            // ever while the app exits.
            app.request_restart();
            Ok(())
        }
        Installed::Gone => {
            log::info!("{known} is not offered any more");
            updates.lock().nothing_to_install(now_ms());
            publish(app);
            Err(NOTHING_TO_INSTALL.to_owned())
        }
        Installed::Failed(version) => {
            updates.lock().install_failed(&version);
            publish(app);
            Err(INSTALL_FAILED.to_owned())
        }
    }
}

async fn download_and_install(app: &AppHandle, known: String) -> Installed {
    // The update that was found earlier is not kept: asking again gives a
    // fresh one, and catches a version that came out since.
    let mut update = match find_update(app).await {
        Ok(Some(update)) => update,
        Ok(None) => return Installed::Gone,
        Err(err) => {
            log::error!("could not look for {known} again: {err}");
            return Installed::Failed(known);
        }
    };
    let version = update.version.clone();
    if version != known {
        log::info!("{version} came out since {known}");
        app.state::<Updates>().lock().downloading(&version, None);
        publish(app);
    }
    update.timeout = Some(DOWNLOAD_TIMEOUT);

    let handle = app.clone();
    let shown_version = version.clone();
    let mut downloaded: u64 = 0;
    let mut shown: Option<u8> = None;
    let result = update
        .download_and_install(
            move |chunk, total| {
                downloaded += chunk as u64;
                // Only when the whole percent changes: not once per chunk.
                let percent = percent_of(downloaded, total);
                if percent != shown {
                    shown = percent;
                    handle
                        .state::<Updates>()
                        .lock()
                        .downloading(&shown_version, percent);
                    publish(&handle);
                }
            },
            || {},
        )
        .await;

    match result {
        Ok(()) => Installed::Done(version),
        Err(err) => {
            log::error!("could not install {version}: {err}");
            Installed::Failed(version)
        }
    }
}

/// What the menu bar entry does. The click comes on the main thread, which
/// must not wait for the download: it goes to a task.
pub fn install_in_background(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(err) = install(&app).await {
            log::warn!("no update installed: {err}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000_000;
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;

    fn state(status: Status) -> UpdateState {
        UpdateState {
            current: "0.4.0".to_owned(),
            status,
            reauthorize_paste: false,
        }
    }

    fn available(version: &str) -> Status {
        Status::Available {
            version: version.to_owned(),
            notes_url: notes_url(version),
        }
    }

    fn idle() -> Inner {
        Inner::new(Status::Idle { checked_at: None })
    }

    fn json(status: Status) -> serde_json::Value {
        serde_json::to_value(status).unwrap()
    }

    // ---- When a check is due ----

    #[test]
    fn the_first_check_comes_a_minute_after_launch() {
        assert!(!is_due(NOW, None, NOW));
        assert!(!is_due(NOW + 59_999, None, NOW));
        assert!(is_due(NOW + MINUTE, None, NOW));
    }

    #[test]
    fn then_a_check_is_due_every_six_hours() {
        let last = NOW + MINUTE;
        assert!(!is_due(last + 6 * HOUR - 1, Some(last), NOW));
        assert!(is_due(last + 6 * HOUR, Some(last), NOW));
    }

    #[test]
    fn a_mac_that_slept_through_the_delay_checks_as_soon_as_it_wakes() {
        // Only the wall clock moved on: eight hours, with no tick in between.
        let last = NOW + MINUTE;
        assert!(is_due(last + 8 * HOUR, Some(last), NOW));
        assert!(is_due(NOW + 8 * HOUR, None, NOW));
    }

    #[test]
    fn a_clock_set_back_does_not_postpone_the_check() {
        // The last check is "in the future": the delay cannot be trusted.
        assert!(is_due(NOW - 3 * HOUR, Some(NOW), NOW - 4 * HOUR));
        // Same before the first check.
        assert!(is_due(NOW - HOUR, None, NOW));
    }

    // ---- The shape the webview reads ----

    #[test]
    fn the_status_is_tagged_by_state_in_camel_case() {
        assert_eq!(
            json(Status::Disabled),
            serde_json::json!({"state": "disabled"})
        );
        assert_eq!(
            json(Status::Idle {
                checked_at: Some(NOW)
            }),
            serde_json::json!({"state": "idle", "checkedAt": NOW})
        );
        assert_eq!(
            json(Status::Idle { checked_at: None }),
            serde_json::json!({"state": "idle", "checkedAt": null})
        );
        assert_eq!(
            json(Status::Checking),
            serde_json::json!({"state": "checking"})
        );
        assert_eq!(
            json(available("0.5.0")),
            serde_json::json!({
                "state": "available",
                "version": "0.5.0",
                "notesUrl": "https://github.com/alicanyuksel/abajoue/releases/tag/v0.5.0"
            })
        );
        assert_eq!(
            json(Status::Downloading {
                version: "0.5.0".into(),
                percent: Some(42)
            }),
            serde_json::json!({"state": "downloading", "version": "0.5.0", "percent": 42})
        );
        assert_eq!(
            json(Status::Downloading {
                version: "0.5.0".into(),
                percent: None
            }),
            serde_json::json!({"state": "downloading", "version": "0.5.0", "percent": null})
        );
        assert_eq!(
            json(Status::Restarting {
                version: "0.5.0".into()
            }),
            serde_json::json!({"state": "restarting", "version": "0.5.0"})
        );
        assert_eq!(
            json(Status::Failed {
                message: "Oups".into(),
                version: Some("0.5.0".into())
            }),
            serde_json::json!({"state": "failed", "message": "Oups", "version": "0.5.0"})
        );
        assert_eq!(
            json(Status::Failed {
                message: "Oups".into(),
                version: None
            }),
            serde_json::json!({"state": "failed", "message": "Oups", "version": null})
        );
    }

    #[test]
    fn the_state_nests_the_status_next_to_the_version_and_the_reminder() {
        let mut state = state(Status::Checking);
        state.reauthorize_paste = true;
        assert_eq!(
            serde_json::to_value(state).unwrap(),
            serde_json::json!({
                "current": "0.4.0",
                "status": {"state": "checking"},
                "reauthorizePaste": true
            })
        );
    }

    #[test]
    fn the_notes_of_a_version_are_on_its_tag() {
        assert_eq!(
            notes_url("1.2.3"),
            "https://github.com/alicanyuksel/abajoue/releases/tag/v1.2.3"
        );
    }

    // ---- The menu bar ----

    fn item(status: Status) -> TrayItem {
        TrayItem::for_state(&state(status))
    }

    #[test]
    fn with_nothing_to_install_the_menu_only_shows_the_version() {
        let plain = TrayItem {
            label: "Abajoue 0.4.0".to_owned(),
            enabled: false,
            tooltip: "Abajoue".to_owned(),
        };
        assert_eq!(item(Status::Disabled), plain);
        assert_eq!(
            item(Status::Idle {
                checked_at: Some(NOW)
            }),
            plain
        );
        assert_eq!(item(Status::Checking), plain);
        assert_eq!(
            item(Status::Failed {
                message: CHECK_FAILED.into(),
                version: None
            }),
            plain
        );
        assert_eq!(TrayItem::version("0.4.0"), plain);
    }

    #[test]
    fn an_available_version_is_offered_in_the_menu_and_the_tooltip() {
        assert_eq!(
            item(available("0.5.0")),
            TrayItem {
                label: "Installer la version 0.5.0".to_owned(),
                enabled: true,
                tooltip: "Abajoue · version 0.5.0 disponible".to_owned(),
            }
        );
    }

    #[test]
    fn a_download_shows_its_progress_and_cannot_be_clicked() {
        let downloading = |percent| {
            item(Status::Downloading {
                version: "0.5.0".into(),
                percent,
            })
        };
        let with = downloading(Some(7));
        assert_eq!(with.label, "Téléchargement de la 0.5.0… 7 %");
        assert!(!with.enabled);
        assert_eq!(with.tooltip, "Abajoue");
        let without = downloading(None);
        assert_eq!(without.label, "Téléchargement de la 0.5.0…");
        assert!(!without.enabled);
    }

    #[test]
    fn the_menu_says_when_the_app_is_restarting() {
        let restarting = item(Status::Restarting {
            version: "0.5.0".into(),
        });
        assert_eq!(restarting.label, "Redémarrage…");
        assert!(!restarting.enabled);
        assert_eq!(restarting.tooltip, "Abajoue");
    }

    #[test]
    fn a_failed_install_can_be_retried_from_the_menu() {
        assert_eq!(
            item(Status::Failed {
                message: INSTALL_FAILED.into(),
                version: Some("0.5.0".into())
            }),
            TrayItem {
                label: "Réessayer d’installer la 0.5.0".to_owned(),
                enabled: true,
                tooltip: "Abajoue · version 0.5.0 disponible".to_owned(),
            }
        );
    }

    // ---- The "just updated" reminder ----

    #[test]
    fn the_reminder_needs_an_update_and_a_permission_that_no_longer_works() {
        // Updated, and macOS no longer trusts this build.
        assert!(needs_reauthorization(Some("0.4.0"), "0.5.0", false));
        // Updated, but macOS still trusts it (it was granted again).
        assert!(!needs_reauthorization(Some("0.4.0"), "0.5.0", true));
        // A plain restart.
        assert!(!needs_reauthorization(Some("0.5.0"), "0.5.0", false));
        // First launch ever, or a history from before the version was kept.
        assert!(!needs_reauthorization(None, "0.5.0", false));
    }

    // ---- Progress ----

    #[test]
    fn the_progress_is_a_whole_percent_when_the_size_is_known() {
        assert_eq!(percent_of(0, Some(200)), Some(0));
        assert_eq!(percent_of(1, Some(200)), Some(0));
        assert_eq!(percent_of(2, Some(200)), Some(1));
        assert_eq!(percent_of(100, Some(200)), Some(50));
        assert_eq!(percent_of(200, Some(200)), Some(100));
        // A server that sends more than it announced does not go past 100.
        assert_eq!(percent_of(300, Some(200)), Some(100));
        assert_eq!(percent_of(u64::MAX, Some(1)), Some(100));
        assert_eq!(percent_of(50, None), None);
        assert_eq!(percent_of(50, Some(0)), None);
    }

    // ---- What a check or an install does to the status ----

    #[test]
    fn a_background_check_stays_invisible_until_it_finds_something() {
        let mut inner = idle();
        assert!(inner.begin_check(false));
        assert_eq!(inner.status, Status::Idle { checked_at: None });

        inner.end_check(Found::Newer("0.5.0".into()), NOW);
        assert_eq!(inner.status, available("0.5.0"));
        assert_eq!(inner.last_checked, Some(NOW));
        assert!(!inner.busy);
    }

    #[test]
    fn a_pending_update_does_not_blink_while_the_background_check_runs_again() {
        let mut inner = idle();
        inner.status = available("0.5.0");
        assert!(inner.begin_check(false));
        assert_eq!(inner.status, available("0.5.0"));
        // A newer one came out meanwhile.
        inner.end_check(Found::Newer("0.5.1".into()), NOW);
        assert_eq!(inner.status, available("0.5.1"));
    }

    #[test]
    fn a_failed_background_check_leaves_everything_as_it_was() {
        for before in [
            Status::Idle {
                checked_at: Some(NOW - HOUR),
            },
            available("0.5.0"),
            Status::Failed {
                message: INSTALL_FAILED.into(),
                version: Some("0.5.0".into()),
            },
        ] {
            let mut inner = Inner::new(before.clone());
            inner.last_checked = Some(NOW - HOUR);
            assert!(inner.begin_check(false));
            inner.end_check(Found::Failed, NOW);
            assert_eq!(inner.status, before);
            // Nothing was checked: the next wake-up tries again.
            assert_eq!(inner.last_checked, Some(NOW - HOUR));
            assert!(!inner.busy);
        }
    }

    #[test]
    fn a_manual_check_shows_while_it_runs_and_says_when_it_fails() {
        let mut inner = idle();
        assert!(inner.begin_check(true));
        assert_eq!(inner.status, Status::Checking);
        inner.end_check(Found::Failed, NOW);
        assert_eq!(
            inner.status,
            Status::Failed {
                message: CHECK_FAILED.to_owned(),
                version: None
            }
        );
        assert_eq!(inner.last_checked, None);

        // Again, and this time it works.
        assert!(inner.begin_check(true));
        assert_eq!(inner.status, Status::Checking);
        inner.end_check(Found::Nothing, NOW);
        assert_eq!(
            inner.status,
            Status::Idle {
                checked_at: Some(NOW)
            }
        );
        assert_eq!(inner.last_checked, Some(NOW));
    }

    #[test]
    fn a_manual_check_does_not_hide_a_pending_update_either() {
        let mut inner = idle();
        inner.status = available("0.5.0");
        assert!(inner.begin_check(true));
        assert_eq!(inner.status, available("0.5.0"));
        inner.end_check(Found::Failed, NOW);
        assert_eq!(inner.status, available("0.5.0"));
    }

    #[test]
    fn never_two_checks_at_once() {
        let mut inner = idle();
        assert!(inner.begin_check(false));
        assert!(!inner.begin_check(false));
        assert!(!inner.begin_check(true));
        inner.end_check(Found::Nothing, NOW);
        assert!(inner.begin_check(true));
    }

    #[test]
    fn a_development_build_never_checks() {
        let mut inner = Inner::new(Status::Disabled);
        assert!(!inner.begin_check(false));
        assert!(!inner.begin_check(true));
        assert_eq!(inner.begin_install(), Err(NOTHING_TO_INSTALL));
        assert_eq!(inner.status, Status::Disabled);
        assert!(!inner.busy);
    }

    #[test]
    fn nothing_is_checked_while_an_install_runs() {
        let mut inner = idle();
        inner.status = available("0.5.0");
        assert_eq!(inner.begin_install(), Ok("0.5.0".to_owned()));
        assert_eq!(
            inner.status,
            Status::Downloading {
                version: "0.5.0".into(),
                percent: None
            }
        );
        assert!(!inner.begin_check(false));
        assert!(!inner.begin_check(true));
        // Nor a second install.
        assert_eq!(inner.begin_install(), Err(BUSY));
    }

    #[test]
    fn only_a_known_version_can_be_installed() {
        for status in [
            Status::Idle { checked_at: None },
            Status::Checking,
            Status::Failed {
                message: CHECK_FAILED.into(),
                version: None,
            },
            Status::Restarting {
                version: "0.5.0".into(),
            },
        ] {
            let mut inner = Inner::new(status.clone());
            assert_eq!(inner.begin_install(), Err(NOTHING_TO_INSTALL), "{status:?}");
            assert_eq!(inner.status, status);
        }
    }

    #[test]
    fn a_failed_install_can_be_tried_again() {
        let mut inner = idle();
        inner.status = available("0.5.0");
        inner.begin_install().unwrap();
        inner.downloading("0.5.0", Some(60));
        inner.install_failed("0.5.0");
        assert_eq!(
            inner.status,
            Status::Failed {
                message: INSTALL_FAILED.to_owned(),
                version: Some("0.5.0".into())
            }
        );
        assert!(!inner.busy);
        assert_eq!(inner.begin_install(), Ok("0.5.0".to_owned()));
    }

    #[test]
    fn a_withdrawn_update_leaves_the_app_up_to_date() {
        let mut inner = idle();
        inner.status = available("0.5.0");
        inner.begin_install().unwrap();
        inner.nothing_to_install(NOW);
        assert_eq!(
            inner.status,
            Status::Idle {
                checked_at: Some(NOW)
            }
        );
        assert!(!inner.busy);
    }

    #[test]
    fn once_installed_nothing_else_may_start() {
        let mut inner = idle();
        inner.status = available("0.5.0");
        inner.begin_install().unwrap();
        inner.restarting("0.5.0");
        assert_eq!(
            inner.status,
            Status::Restarting {
                version: "0.5.0".into()
            }
        );
        assert!(!inner.begin_check(true));
        assert_eq!(inner.begin_install(), Err(BUSY));
    }
}
