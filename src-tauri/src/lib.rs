mod clipboard;

use tauri::Manager;

use clipboard::{ClipEntry, History};

// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {}! You've been greeted from Rust!", name)
}

/// Clipboard history, newest first.
#[tauri::command]
fn get_history(history: tauri::State<'_, History>) -> Vec<ClipEntry> {
    history.list()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Info)
                .timezone_strategy(tauri_plugin_log::TimezoneStrategy::UseLocal)
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let images_dir = app.path().app_cache_dir()?.join("images");
            app.manage(History::new(images_dir)?);
            clipboard::spawn_watcher(app.handle().clone())?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![greet, get_history])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
