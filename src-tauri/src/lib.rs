mod clipboard;
#[cfg(target_os = "macos")]
mod paste;
mod popup;
#[cfg(desktop)]
mod tray;

use serde::Serialize;
use tauri::{AppHandle, Manager, RunEvent, State, WindowEvent};

use clipboard::{ClipEntry, History, RETENTION_CHOICES, Stats};

/// Clipboard history, newest first.
#[tauri::command]
fn get_history(history: State<'_, History>) -> Result<Vec<ClipEntry>, String> {
    history.list().map_err(|err| err.to_string())
}

/// What the settings panel shows.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    retention_days: u32,
    retention_choices: [u32; 3],
    stats: Stats,
    /// `CFBundleShortVersionString`, set from the git tag by the release workflow.
    version: String,
    /// `CFBundleVersion`.
    build: Option<String>,
}

fn settings(app: &AppHandle, history: &History) -> Result<Settings, String> {
    Ok(Settings {
        retention_days: history.retention_days().map_err(|err| err.to_string())?,
        retention_choices: RETENTION_CHOICES,
        stats: history.stats().map_err(|err| err.to_string())?,
        version: app.package_info().version.to_string(),
        build: app.config().bundle.macos.bundle_version.clone(),
    })
}

#[tauri::command]
fn get_settings(app: AppHandle, history: State<'_, History>) -> Result<Settings, String> {
    settings(&app, &history)
}

/// Keeps entries for `days` (one of `RETENTION_CHOICES`), and drops right
/// away what is already older.
#[tauri::command]
fn set_retention(
    app: AppHandle,
    history: State<'_, History>,
    days: u32,
) -> Result<Settings, String> {
    let removed = history
        .set_retention_days(days)
        .map_err(|err| err.to_string())?;
    log::info!("retention set to {days} days, {removed} entries removed");
    if removed > 0 {
        clipboard::notify_changed(&app);
    }
    settings(&app, &history)
}

/// Empties the history, image files included. The clipboard itself is left alone.
#[tauri::command]
fn clear_history(app: AppHandle, history: State<'_, History>) -> Result<Settings, String> {
    let removed = history.clear().map_err(|err| err.to_string())?;
    log::info!("history cleared, {removed} entries removed");
    clipboard::notify_changed(&app);
    settings(&app, &history)
}

/// Puts an entry back on the clipboard and closes the popup. With `paste`,
/// also pastes it into the app the user came from (needs Accessibility;
/// without it, the entry is only copied and macOS asks for the permission).
#[tauri::command]
fn copy_entry(app: AppHandle, id: i64, paste: bool) -> Result<(), String> {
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
        .setup(|app| {
            // Background app, like Maccy: no Dock icon, only the menu bar icon.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            // Version 0.1 kept captures in the cache folder, for one launch only.
            if let Ok(cache) = app.path().app_cache_dir() {
                let _ = std::fs::remove_dir_all(cache.join("images"));
            }
            let history = History::open(&app.path().app_data_dir()?)?;
            if let Ok(stats) = history.stats() {
                log::info!(
                    "history loaded: {} texts, {} images, {} KB on disk",
                    stats.texts,
                    stats.images,
                    stats.disk_bytes / 1024
                );
            }
            app.manage(history);
            clipboard::spawn_watcher(app.handle().clone())?;
            clipboard::spawn_janitor(app.handle().clone())?;
            popup::setup(app.handle())?;
            #[cfg(desktop)]
            tray::create(app.handle())?;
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
            clear_history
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
