mod clipboard;
#[cfg(target_os = "macos")]
mod paste;
mod popup;
#[cfg(desktop)]
mod tray;

use tauri::{Manager, RunEvent, WindowEvent};

use clipboard::{ClipEntry, History};

/// Clipboard history, newest first.
#[tauri::command]
fn get_history(history: tauri::State<'_, History>) -> Vec<ClipEntry> {
    history.list()
}

/// Puts an entry back on the clipboard and closes the popup. With `paste`,
/// also pastes it into the app the user came from (needs Accessibility;
/// without it, the entry is only copied and macOS asks for the permission).
#[tauri::command]
fn copy_entry(app: tauri::AppHandle, id: u64, paste: bool) -> Result<(), String> {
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
fn hide_popup(app: tauri::AppHandle) {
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

            let images_dir = app.path().app_cache_dir()?.join("images");
            app.manage(History::new(images_dir)?);
            clipboard::spawn_watcher(app.handle().clone())?;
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
            hide_popup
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
