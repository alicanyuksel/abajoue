#[cfg(target_os = "macos")]
mod backup;
mod clipboard;
mod crypto;
mod enclave;
mod icons;
mod images;
mod lock;
#[cfg(target_os = "macos")]
mod paste;
mod popup;
#[cfg(test)]
mod testing;
#[cfg(desktop)]
mod tray;
#[cfg(desktop)]
mod updater;

use serde::Serialize;
use tauri::{AppHandle, Manager, RunEvent, State, WindowEvent};

use clipboard::{ClipEntry, History, IgnoredApp, RETENTION_CHOICES, RunningApp, Stats};
use lock::{Lock, LockAfter, Status};

/// Clipboard history, newest first. Fails while the history is locked, like
/// every command below that reads or changes it or the settings.
#[tauri::command]
fn get_history(
    history: State<'_, History>,
    lock: State<'_, Lock>,
) -> Result<Vec<ClipEntry>, String> {
    lock.require_unlocked()?;
    history.list().map_err(|err| err.to_string())
}

/// What the settings panel shows.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    retention_days: u32,
    retention_choices: [u32; 3],
    /// When the Touch ID lock applies: one of `lock_choices`.
    lock_after: LockAfter,
    lock_choices: [LockAfter; 4],
    stats: Stats,
    /// Apps whose copies are never kept, sorted by name.
    ignored_apps: Vec<IgnoredApp>,
    /// `CFBundleShortVersionString`, set from the git tag by the release workflow.
    version: String,
    /// `CFBundleVersion`.
    build: Option<String>,
}

fn settings(app: &AppHandle, history: &History) -> Result<Settings, String> {
    Ok(Settings {
        retention_days: history.retention_days().map_err(|err| err.to_string())?,
        retention_choices: RETENTION_CHOICES,
        lock_after: history.lock_after().map_err(|err| err.to_string())?,
        lock_choices: LockAfter::CHOICES,
        stats: history.stats().map_err(|err| err.to_string())?,
        ignored_apps: history.ignored_apps().map_err(|err| err.to_string())?,
        version: app.package_info().version.to_string(),
        build: app.config().bundle.macos.bundle_version.clone(),
    })
}

#[tauri::command]
fn get_settings(
    app: AppHandle,
    history: State<'_, History>,
    lock: State<'_, Lock>,
) -> Result<Settings, String> {
    lock.require_unlocked()?;
    settings(&app, &history)
}

/// Keeps entries for `days` (one of `RETENTION_CHOICES`), and drops right
/// away what is already older.
#[tauri::command]
fn set_retention(
    app: AppHandle,
    history: State<'_, History>,
    lock: State<'_, Lock>,
    days: u32,
) -> Result<Settings, String> {
    lock.require_unlocked()?;
    let removed = history
        .set_retention_days(days)
        .map_err(|err| err.to_string())?;
    log::info!("retention set to {days} days, {removed} entries removed");
    if removed > 0 {
        clipboard::notify_changed(&app);
    }
    settings(&app, &history)
}

/// Chooses when the history locks: `after` is the key of one of
/// `LockAfter::CHOICES`.
#[tauri::command]
fn set_lock_after(
    app: AppHandle,
    history: State<'_, History>,
    lock: State<'_, Lock>,
    after: String,
) -> Result<Settings, String> {
    lock.require_unlocked()?;
    let after =
        LockAfter::from_key(&after).ok_or_else(|| format!("{after:?} is not a lock choice"))?;
    history
        .set_lock_after(after)
        .map_err(|err| err.to_string())?;
    log::info!("lock set to {}", after.key());
    lock::apply_policy(&app, after);
    settings(&app, &history)
}

/// Whether the history is locked right now.
#[tauri::command]
fn lock_state(app: AppHandle) -> Status {
    lock::status(&app)
}

/// Asks for Touch ID (or the Mac password, or an Apple Watch) and unlocks
/// the history. Resolves once the user answered, with the state afterwards:
/// still locked if they cancelled. Rejects with a message to show if
/// authentication is not possible.
#[tauri::command]
async fn unlock(app: AppHandle) -> Result<Status, String> {
    lock::unlock(&app).await
}

/// Locks the history now.
#[tauri::command]
fn lock_now(app: AppHandle) -> Status {
    lock::lock_now(&app, "requested")
}

/// Starts the history over with a new Secure Enclave key, for when the old
/// one cannot be used any more (`unlock` rejected with `KEY_LOST_ERROR`): what
/// the history held is lost for good. Refused otherwise.
#[tauri::command]
fn reset_history(app: AppHandle) -> Result<Status, String> {
    lock::reset(&app)
}

/// Empties the history, image files included. The clipboard itself is left alone.
#[tauri::command]
fn clear_history(
    app: AppHandle,
    history: State<'_, History>,
    lock: State<'_, Lock>,
) -> Result<Settings, String> {
    lock.require_unlocked()?;
    let removed = history.clear().map_err(|err| err.to_string())?;
    log::info!("history cleared, {removed} entries removed");
    clipboard::notify_changed(&app);
    settings(&app, &history)
}

/// Stops keeping what an app copies, and deletes what it already copied.
#[tauri::command]
fn ignore_app(
    app: AppHandle,
    history: State<'_, History>,
    lock: State<'_, Lock>,
    bundle_id: String,
    name: String,
) -> Result<Settings, String> {
    lock.require_unlocked()?;
    let removed = history
        .ignore_app(&bundle_id, &name)
        .map_err(|err| err.to_string())?;
    log::info!("{bundle_id} is now ignored, {removed} entries removed");
    if removed > 0 {
        clipboard::notify_changed(&app);
    }
    settings(&app, &history)
}

/// Keeps what an app copies again. What it copied while ignored stays gone.
#[tauri::command]
fn unignore_app(
    app: AppHandle,
    history: State<'_, History>,
    lock: State<'_, Lock>,
    bundle_id: String,
) -> Result<Settings, String> {
    lock.require_unlocked()?;
    history
        .unignore_app(&bundle_id)
        .map_err(|err| err.to_string())?;
    log::info!("{bundle_id} is not ignored anymore");
    settings(&app, &history)
}

/// The regular apps running now that could be ignored: not Abajoue, not the
/// ones already ignored, sorted by name.
#[tauri::command]
fn running_apps(app: AppHandle, lock: State<'_, Lock>) -> Result<Vec<RunningApp>, String> {
    lock.require_unlocked()?;
    clipboard::running_apps(&app)
}

/// Puts an entry back on the clipboard and closes the popup. With `paste`,
/// also pastes it into the app the user came from (needs Accessibility;
/// without it, the entry is only copied and macOS asks for the permission).
#[tauri::command]
fn copy_entry(app: AppHandle, lock: State<'_, Lock>, id: i64, paste: bool) -> Result<(), String> {
    lock.require_unlocked()?;
    clipboard::copy_entry(&app, id)?;
    #[cfg(target_os = "macos")]
    let paste = paste && paste::is_allowed();
    popup::dismiss(&app);

    #[cfg(target_os = "macos")]
    if paste {
        paste::paste_into(popup::previous_app());
    }
    #[cfg(not(target_os = "macos"))]
    let _ = paste;
    Ok(())
}

/// Closes the popup (Escape with an empty search).
#[tauri::command]
fn hide_popup(app: AppHandle) {
    popup::dismiss(&app);
}

/// Which version runs, and what is known about a newer one. Not behind the
/// lock like the commands above: the version is not secret, and an update
/// only installs if its signature matches the public key built into the app.
#[cfg(desktop)]
#[tauri::command]
fn update_state(app: AppHandle) -> updater::UpdateState {
    updater::state(&app)
}

/// Looks for a newer version now. Resolves once the check is over, with the
/// state afterwards (in a development build, right away, still disabled).
#[cfg(desktop)]
#[tauri::command]
async fn check_for_update(app: AppHandle) -> updater::UpdateState {
    updater::check_now(&app).await
}

/// Downloads and installs the version that is on offer, then restarts the
/// app: it only returns, with a message for the user, when that failed.
#[cfg(desktop)]
#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    updater::install(&app).await
}

/// Opens the Accessibility list in System Settings, which the webview cannot
/// do itself: its opener permission only covers web links.
#[tauri::command]
fn open_accessibility_settings(app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return paste::open_settings(&app);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err("Accessibility only exists on macOS".to_owned())
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Info)
                .timezone_strategy(tauri_plugin_log::TimezoneStrategy::UseLocal)
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        // The pictures of the history, decrypted in memory (see `images`).
        .register_asynchronous_uri_scheme_protocol(images::SCHEME, images::handle)
        // The icons of the apps the history comes from, drawn by macOS and
        // kept in memory (see `icons`).
        .manage(icons::IconCache::default())
        .register_asynchronous_uri_scheme_protocol(icons::SCHEME, icons::handle)
        .setup(|app| {
            // Background app, like Maccy: no Dock icon, only the menu bar icon.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            // Version 0.1 kept captures in the cache folder, for one launch only.
            if let Ok(cache) = app.path().app_cache_dir() {
                let _ = std::fs::remove_dir_all(cache.join("images"));
            }
            let data_dir = app.path().app_data_dir()?;
            // The key of the history lives in this Mac's Secure Enclave. Without
            // one, the app does not start: nothing is kept in clear instead.
            let history = History::open(&data_dir, enclave::system()).inspect_err(|err| {
                log::error!("the history cannot be opened: {err}");
            })?;
            // Copies must not live on in backups after they leave the history.
            #[cfg(target_os = "macos")]
            if let Err(err) = backup::exclude_from_backups(&data_dir) {
                log::error!("could not exclude the history from Time Machine: {err}");
            }
            if let Ok(stats) = history.stats() {
                log::info!(
                    "history loaded: {} texts, {} images, {} KB on disk",
                    stats.texts,
                    stats.images,
                    stats.disk_bytes / 1024
                );
            }
            app.manage(history);
            // Before the watcher, which asks whether the history is locked.
            lock::setup(app.handle())?;
            clipboard::spawn_watcher(app.handle().clone())?;
            clipboard::spawn_janitor(app.handle().clone())?;
            popup::setup(app.handle())?;
            #[cfg(desktop)]
            tray::create(app.handle())?;
            // After the tray, whose update entry it changes.
            #[cfg(desktop)]
            updater::setup(app.handle())?;
            Ok(())
        })
        .on_window_event(|window, event| match event {
            // Clicking elsewhere closes the popup, like a menu.
            WindowEvent::Focused(false) => popup::hide_on_blur(window.app_handle()),
            // The red button only hides: capture keeps running in the background.
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                popup::dismiss(window.app_handle());
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            get_history,
            copy_entry,
            hide_popup,
            get_settings,
            set_retention,
            set_lock_after,
            clear_history,
            ignore_app,
            unignore_app,
            running_apps,
            lock_state,
            unlock,
            lock_now,
            reset_history,
            #[cfg(desktop)]
            update_state,
            #[cfg(desktop)]
            check_for_update,
            #[cfg(desktop)]
            install_update,
            open_accessibility_settings
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app, event| {
        // Opening the app again (Finder, Spotlight) brings the popup back.
        #[cfg(target_os = "macos")]
        if let RunEvent::Reopen { .. } = event {
            popup::show(app);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (app, event);
    });
}
