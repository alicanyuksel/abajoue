//! Clipboard capture: watches the pasteboard, keeps a history, notifies the UI.

mod classify;
mod history;
#[cfg(target_os = "macos")]
mod macos;

pub use history::{ClipEntry, History};

/// Event sent to the frontend with the `ClipEntry` that was just captured.
/// An entry copied again comes back with the same `id`.
pub const CAPTURED_EVENT: &str = "clipboard:captured";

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

#[cfg(target_os = "macos")]
pub fn spawn_watcher(app: tauri::AppHandle) -> std::io::Result<()> {
    use std::thread;
    use std::time::Duration;

    use tauri::{Emitter, Manager};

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
pub fn spawn_watcher(_app: tauri::AppHandle) -> std::io::Result<()> {
    log::warn!("clipboard capture is only implemented on macOS");
    Ok(())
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
