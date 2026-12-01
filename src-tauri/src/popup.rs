//! The main window behaves like Maccy's popup: ⇧⌘C (or the menu bar icon)
//! opens it at the mouse cursor, on the screen the cursor is on, and it goes
//! away once an entry is picked or when the user clicks elsewhere.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

use crate::lock;

const MAIN: &str = "main";

/// Sent to the frontend every time the popup opens, so it can reset itself.
/// The payload is a [`Shown`].
pub const SHOWN_EVENT: &str = "popup:shown";

/// A panel the popup opens on, over the history (from the menu bar menu).
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Panel {
    Settings,
    /// The settings, asking right away whether to clear the history.
    ConfirmClear,
}

#[derive(Clone, Serialize)]
struct Shown {
    panel: Option<Panel>,
    /// Whether the history is locked, so the UI knows without a round trip.
    locked: bool,
}

/// Clicking the menu bar icon while the popup is open first blurs the popup
/// (which hides it), then delivers the click: without this grace period the
/// click would open it again.
const REOPEN_GRACE: Duration = Duration::from_millis(300);
static LAST_BLUR_HIDE: Mutex<Option<Instant>> = Mutex::new(None);

/// The app that was in front when the popup opened: the paste goes there.
static PREVIOUS_APP: Mutex<Option<i32>> = Mutex::new(None);

/// Process id of the app the user was in before opening the popup.
pub fn previous_app() -> Option<i32> {
    PREVIOUS_APP.lock().ok().and_then(|pid| *pid)
}

/// Window traits and global shortcut. Call once, from `setup`.
pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    if let Some(window) = main_window(app) {
        native::style_as_popup(&window);
    }
    #[cfg(desktop)]
    register_shortcut(app)?;
    Ok(())
}

#[cfg(desktop)]
fn register_shortcut(app: &AppHandle) -> tauri::Result<()> {
    use tauri_plugin_global_shortcut::{
        Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState,
    };

    let toggle_shortcut = Shortcut::new(Some(Modifiers::SUPER | Modifiers::SHIFT), Code::KeyC);
    app.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(move |app, shortcut, event| {
                if shortcut == &toggle_shortcut && event.state() == ShortcutState::Pressed {
                    toggle(app);
                }
            })
            .build(),
    )?;

    // Another app (Maccy, for one) may already own ⇧⌘C: keep running without it.
    if let Err(err) = app.global_shortcut().register(toggle_shortcut) {
        log::error!("could not register ⇧⌘C: {err}");
    }
    Ok(())
}

fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(MAIN)
}

pub fn toggle(app: &AppHandle) {
    let Some(window) = main_window(app) else {
        return;
    };
    let open = window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false);
    let just_closed = LAST_BLUR_HIDE
        .lock()
        .ok()
        .and_then(|last| *last)
        .is_some_and(|at| at.elapsed() < REOPEN_GRACE);

    if open {
        dismiss(app);
    } else if !just_closed {
        show(app);
    }
}

pub fn show(app: &AppHandle) {
    open(app, None);
}

pub fn show_panel(app: &AppHandle, panel: Panel) {
    open(app, Some(panel));
}

fn open(app: &AppHandle, panel: Option<Panel>) {
    let handle = app.clone();
    // Window placement goes through AppKit, which only works on the main thread.
    let scheduled = app.run_on_main_thread(move || {
        let Some(window) = main_window(&handle) else {
            return;
        };
        // Before the window shows, so no stale entry is on screen for a frame:
        // the lock may have run out of time since the last opening.
        let locked = lock::on_open(&handle);
        #[cfg(target_os = "macos")]
        {
            // Before Abajoue takes the focus, so it is still the user's app.
            if let Some(pid) = native::frontmost_other_app()
                && let Ok(mut previous) = PREVIOUS_APP.lock()
            {
                *previous = Some(pid);
            }
            native::place_at_cursor(&window);
            // The app may have been hidden by `dismiss`.
            let _ = handle.show();
        }
        #[cfg(not(target_os = "macos"))]
        let _ = window.center();

        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.emit(SHOWN_EVENT, Shown { panel, locked });
    });
    if let Err(err) = scheduled {
        log::error!("could not open the popup: {err}");
    }
}

/// The popup lost the focus: the user went to another app, just hide.
pub fn hide_on_blur(app: &AppHandle) {
    // The Touch ID prompt is a system window on top of the popup, which loses
    // the focus when it appears: it stays, on its lock screen.
    if lock::prompt_is_up(app) {
        return;
    }
    let Some(window) = main_window(app) else {
        return;
    };
    if window.is_visible().unwrap_or(false) {
        if let Ok(mut last) = LAST_BLUR_HIDE.lock() {
            *last = Some(Instant::now());
        }
        let _ = window.hide();
        lock::on_popup_hidden(app);
    }
}

/// Hides the popup and gives the focus back to the app the user came from,
/// so ⌘V pastes there right away.
pub fn dismiss(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let _ = window.hide();
    }
    #[cfg(target_os = "macos")]
    let _ = app.hide();
    lock::on_popup_hidden(app);
}

pub fn is_visible(app: &AppHandle) -> bool {
    main_window(app).is_some_and(|window| window.is_visible().unwrap_or(false))
}

/// Gives the keyboard back to the popup if it is on screen, e.g. once a
/// system prompt that was over it is gone.
pub fn refocus(app: &AppHandle) {
    if let Some(window) = main_window(app)
        && window.is_visible().unwrap_or(false)
    {
        let _ = window.set_focus();
    }
}

#[cfg(target_os = "macos")]
mod native {
    //! What Maccy does with its floating NSPanel, applied to Tauri's NSWindow.

    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSEvent, NSScreen, NSStatusWindowLevel, NSWindow, NSWindowButton,
        NSWindowCollectionBehavior, NSWorkspace,
    };
    use objc2_foundation::{NSPoint, NSRect};
    use tauri::WebviewWindow;

    fn with_ns_window(window: &WebviewWindow, f: impl FnOnce(&NSWindow, MainThreadMarker)) {
        let Some(mtm) = MainThreadMarker::new() else {
            log::error!("AppKit window access off the main thread");
            return;
        };
        let Ok(ptr) = window.ns_window() else {
            return;
        };
        // SAFETY: Tauri returns the live NSWindow behind this window, and we
        // are on the main thread, where NSWindow may be used.
        let ns_window = unsafe { &*ptr.cast::<NSWindow>() };
        f(ns_window, mtm);
    }

    /// Floats above other windows, opens on the current Space (also over
    /// full-screen apps), and drops the traffic lights.
    pub fn style_as_popup(window: &WebviewWindow) {
        with_ns_window(window, |ns_window, _| {
            ns_window.setLevel(NSStatusWindowLevel);
            ns_window.setCollectionBehavior(
                NSWindowCollectionBehavior::MoveToActiveSpace
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            for kind in [
                NSWindowButton::CloseButton,
                NSWindowButton::MiniaturizeButton,
                NSWindowButton::ZoomButton,
            ] {
                if let Some(button) = ns_window.standardWindowButton(kind) {
                    button.setHidden(true);
                }
            }
        });
    }

    /// Maccy's "cursor" position: top-left corner on the mouse, kept inside
    /// the visible area (no menu bar, no Dock) of the screen the mouse is on.
    /// Everything is in AppKit points, so screens with different pixel
    /// densities line up.
    pub fn place_at_cursor(window: &WebviewWindow) {
        with_ns_window(window, |ns_window, mtm| {
            let mouse = NSEvent::mouseLocation();
            let size = ns_window.frame().size;
            let mut origin = NSPoint::new(mouse.x, mouse.y - size.height);

            let screens = NSScreen::screens(mtm);
            if let Some(screen) = screens.iter().find(|s| contains(s.frame(), mouse)) {
                let area = screen.visibleFrame();
                origin.x = origin
                    .x
                    .min(area.origin.x + area.size.width - size.width)
                    .max(area.origin.x);
                origin.y = origin
                    .y
                    .min(area.origin.y + area.size.height - size.height)
                    .max(area.origin.y);
            }
            ns_window.setFrameOrigin(origin);
        });
    }

    /// Process id of the frontmost app, unless it is Abajoue itself.
    pub fn frontmost_other_app() -> Option<i32> {
        let pid = NSWorkspace::sharedWorkspace()
            .frontmostApplication()?
            .processIdentifier();
        (pid != std::process::id() as i32).then_some(pid)
    }

    /// Same rule as AppKit's `NSMouseInRect` for unflipped coordinates.
    fn contains(rect: NSRect, point: NSPoint) -> bool {
        point.x >= rect.origin.x
            && point.x < rect.origin.x + rect.size.width
            && point.y > rect.origin.y
            && point.y <= rect.origin.y + rect.size.height
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use objc2_foundation::NSSize;

        #[test]
        fn mouse_on_the_top_edge_belongs_to_the_screen() {
            let screen = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0));
            assert!(contains(screen, NSPoint::new(0.0, 900.0)));
            assert!(contains(screen, NSPoint::new(1439.0, 1.0)));
            assert!(!contains(screen, NSPoint::new(1440.0, 450.0)));
            assert!(!contains(screen, NSPoint::new(10.0, 0.0)));
        }

        #[test]
        fn second_screen_on_the_left_has_negative_x() {
            let left = NSRect::new(NSPoint::new(-1920.0, 0.0), NSSize::new(1920.0, 1080.0));
            assert!(contains(left, NSPoint::new(-1.0, 500.0)));
            assert!(!contains(left, NSPoint::new(0.0, 500.0)));
        }
    }
}
