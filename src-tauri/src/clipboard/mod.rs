//! Clipboard capture: watches the pasteboard, keeps a history, notifies the UI.
//!
//! Nothing sensitive is ever kept in clear: what is kept is encrypted (see
//! `history`). A copy is dropped, before its content is even read when
//! possible, if it is marked concealed by a password manager, if it comes from
//! an app the user ignores, or if its text holds a secret (API key, token,
//! private key). The logs name the reason and the app, never the content.

mod classify;
mod history;
#[cfg(target_os = "macos")]
mod macos;
mod secrets;

use std::collections::HashSet;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

pub use history::{
    ClipEntry, Error as HistoryError, History, IgnoredApp, KeyRing, RETENTION_CHOICES, Stats,
};

#[cfg(target_os = "macos")]
use crate::lock::Lock;

/// Event sent to the frontend with the `ClipEntry` that was just captured.
/// An entry copied again comes back with the same `id`.
pub const CAPTURED_EVENT: &str = "clipboard:captured";

/// Event sent when entries went away (expired, or the history was cleared):
/// the frontend reloads the whole list.
pub const CHANGED_EVENT: &str = "history:changed";

/// How often expired entries are dropped while the app runs.
const PURGE_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Platform-neutral result of reading the pasteboard.
pub struct Capture {
    pub content: Captured,
    pub source_app: Option<String>,
    pub source_bundle_id: Option<String>,
}

pub enum Captured {
    Text(String),
    Image {
        png: Vec<u8>,
        width: u32,
        height: u32,
    },
}

/// A regular app that is running, which the user may ask to ignore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningApp {
    pub bundle_id: String,
    pub name: String,
}

/// The apps worth offering in the "ignore an app" list: sorted by name, one
/// per bundle id, without Abajoue itself and without the apps already ignored.
fn ignorable(
    mut apps: Vec<RunningApp>,
    own_bundle_id: &str,
    ignored: &HashSet<String>,
) -> Vec<RunningApp> {
    let mut seen = HashSet::new();
    apps.retain(|app| {
        app.bundle_id != own_bundle_id
            && !ignored.contains(&app.bundle_id)
            && seen.insert(app.bundle_id.clone())
    });
    apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.bundle_id.clone()));
    apps
}

/// The regular apps (the ones with a Dock icon) running right now that could
/// be ignored.
#[cfg(target_os = "macos")]
pub fn running_apps(app: &AppHandle) -> Result<Vec<RunningApp>, String> {
    let ignored = app
        .state::<History>()
        .ignored_apps()
        .map_err(|err| err.to_string())?
        .into_iter()
        .map(|ignored| ignored.bundle_id)
        .collect();
    Ok(ignorable(
        macos::running_apps(),
        &app.config().identifier,
        &ignored,
    ))
}

#[cfg(not(target_os = "macos"))]
pub fn running_apps(_app: &AppHandle) -> Result<Vec<RunningApp>, String> {
    Ok(Vec::new())
}

pub fn notify_changed(app: &AppHandle) {
    if let Err(err) = app.emit(CHANGED_EVENT, ()) {
        log::error!("could not send {CHANGED_EVENT}: {err}");
    }
}

/// The app may never be quit: expired entries are dropped every few minutes,
/// not only at launch.
pub fn spawn_janitor(app: AppHandle) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("history-janitor".into())
        .spawn(move || {
            loop {
                std::thread::sleep(PURGE_INTERVAL);
                match app.state::<History>().purge_expired() {
                    Ok(0) => {}
                    Ok(removed) => {
                        log::info!("{removed} expired entries removed");
                        notify_changed(&app);
                    }
                    Err(err) => log::error!("could not purge the history: {err}"),
                }
            }
        })?;
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn spawn_watcher(app: AppHandle) -> std::io::Result<()> {
    use std::thread;

    use macos::{PasteboardReader, Poll};

    /// Same default as Maccy.
    const POLL_INTERVAL: Duration = Duration::from_millis(500);

    thread::Builder::new()
        .name("clipboard-watcher".into())
        .spawn(move || {
            let mut reader = PasteboardReader::new();
            loop {
                thread::sleep(POLL_INTERVAL);
                let history = app.state::<History>();
                // If the list cannot be read, nothing is kept: better to miss
                // a copy than to keep what the user asked not to.
                let is_ignored = |bundle_id: &str| {
                    history.is_ignored(bundle_id).unwrap_or_else(|err| {
                        log::error!("could not read the ignored apps: {err}");
                        true
                    })
                };
                let capture = match reader.poll(is_ignored) {
                    Poll::Unchanged => continue,
                    Poll::Ignored {
                        reason,
                        source_bundle_id,
                    } => {
                        // The reason and the app, never the content.
                        log::info!(
                            "clipboard change ignored: {reason:?} from {}",
                            source_bundle_id.as_deref().unwrap_or("unknown app")
                        );
                        continue;
                    }
                    Poll::Captured(capture) => capture,
                };

                match history.record(capture) {
                    Ok(entry) => {
                        // The content itself stays out of the logs.
                        log::info!(
                            "captured {} #{} from {}",
                            describe(&entry),
                            entry.id,
                            entry.source_bundle_id.as_deref().unwrap_or("unknown app")
                        );
                        // Locked: the entry is kept, but its content stays out of
                        // the webview. The UI reloads the list once unlocked.
                        if !app.state::<Lock>().is_locked()
                            && let Err(err) = app.emit(CAPTURED_EVENT, &entry)
                        {
                            log::error!("could not send {CAPTURED_EVENT}: {err}");
                        }
                    }
                    Err(err) => log::error!("could not record clipboard entry: {err}"),
                }
            }
        })?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub fn spawn_watcher(_app: AppHandle) -> std::io::Result<()> {
    log::warn!("clipboard capture is only implemented on macOS");
    Ok(())
}

/// Puts a history entry back on the clipboard and moves it on top. The UI is
/// told through [`CAPTURED_EVENT`], like for a new copy.
#[cfg(target_os = "macos")]
pub fn copy_entry(app: &AppHandle, id: i64) -> Result<(), String> {
    let history = app.state::<History>();
    // Decrypted in memory, for the pasteboard only.
    let content = history
        .content(id)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("no clipboard entry #{id}"))?;
    macos::write(&content)?;

    if let Some(entry) = history.touch(id).map_err(|err| err.to_string())? {
        log::info!("copied back {} #{id}", describe(&entry));
        app.emit(CAPTURED_EVENT, &entry)
            .map_err(|err| format!("could not send {CAPTURED_EVENT}: {err}"))?;
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub fn copy_entry(_app: &AppHandle, _id: i64) -> Result<(), String> {
    Err("copying back is only implemented on macOS".to_owned())
}

#[cfg(target_os = "macos")]
fn describe(entry: &ClipEntry) -> String {
    match &entry.content {
        history::EntryContent::Text { text } => format!("text ({} chars)", text.chars().count()),
        history::EntryContent::Image {
            width,
            height,
            bytes,
            ..
        } => {
            format!("image ({width}x{height}, {} KB)", bytes / 1024)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(bundle_id: &str, name: &str) -> RunningApp {
        RunningApp {
            bundle_id: bundle_id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn ignorable_apps_are_sorted_and_leave_out_abajoue_and_ignored_ones() {
        let ignored = HashSet::from(["com.nordsec.nordpass".to_owned()]);
        let apps = vec![
            app("com.apple.Safari", "Safari"),
            app("com.nordsec.nordpass", "NordPass"),
            app("com.alicanyuksel.abajoue", "Abajoue"),
            app("com.apple.Notes", "notes"),
            app("com.apple.Terminal", "Terminal"),
            app("com.apple.Terminal", "Terminal"),
            app("com.apple.mail", "Mail"),
        ];

        let names: Vec<_> = ignorable(apps, "com.alicanyuksel.abajoue", &ignored)
            .into_iter()
            .map(|app| app.name)
            .collect();

        assert_eq!(names, ["Mail", "notes", "Safari", "Terminal"]);
    }

    #[test]
    fn running_apps_serialize_for_the_frontend() {
        let json = serde_json::to_value(app("com.apple.Notes", "Notes")).unwrap();
        assert_eq!(json["bundleId"], "com.apple.Notes");
        assert_eq!(json["name"], "Notes");
    }
}
