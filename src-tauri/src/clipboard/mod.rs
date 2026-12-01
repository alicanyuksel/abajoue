//! Clipboard capture: watches the pasteboard, keeps a history, notifies the UI.

mod classify;
mod history;
#[cfg(target_os = "macos")]
mod macos;

use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

pub use history::{ClipEntry, History, RETENTION_CHOICES, Stats};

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
                let capture = match reader.poll() {
                    Poll::Unchanged => continue,
                    Poll::Ignored(reason) => {
                        log::info!("clipboard change ignored: {reason:?}");
                        continue;
                    }
                    Poll::Captured(capture) => capture,
                };

                match app.state::<History>().record(capture) {
                    Ok(entry) => {
                        // The content itself stays out of the logs.
                        log::info!(
                            "captured {} #{} from {}",
                            describe(&entry),
                            entry.id,
                            entry.source_bundle_id.as_deref().unwrap_or("unknown app")
                        );
                        if let Err(err) = app.emit(CAPTURED_EVENT, &entry) {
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
    let entry = history
        .get(id)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("no clipboard entry #{id}"))?;
    macos::write(&entry.content)?;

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
