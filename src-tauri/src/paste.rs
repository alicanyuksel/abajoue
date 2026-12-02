//! Pastes into the app the user came from, like Maccy: once the entry is on
//! the clipboard and the popup is gone, a ⌘V keystroke is simulated.
//!
//! macOS only lets apps granted Accessibility send keystrokes (System
//! Settings › Privacy & Security › Accessibility).

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
use objc2_application_services::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{CFBoolean, CFDictionary};
use objc2_core_graphics::{
    CGEvent, CGEventFilterMask, CGEventFlags, CGEventSource, CGEventSourceStateID,
    CGEventSuppressionState, CGEventTapLocation,
};
use tauri::AppHandle;

/// `kVK_ANSI_V`: where V sits on QWERTY, AZERTY, QWERTZ and Turkish Q.
const KEY_V: u16 = 9;
/// "Left ⌘ key" device flag, on top of the generic Command flag: some apps
/// ignore a ⌘ without it (same trick as Maccy and Flycut).
const LEFT_COMMAND: u64 = 0x08;
/// How long the previous app gets to come back in front.
const FOCUS_TIMEOUT: Duration = Duration::from_millis(800);
/// The Accessibility list in System Settings (a link only the system handles,
/// so the webview's opener permission does not cover it).
const ACCESSIBILITY_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

static PROMPTED: AtomicBool = AtomicBool::new(false);

/// Whether macOS lets Abajoue send keystrokes right now. Unlike
/// [`is_allowed`], it never shows the system dialog, so it can be asked at any
/// time, for instance to know whether a reminder is needed.
pub fn is_trusted() -> bool {
    // SAFETY: plain C call with no argument.
    unsafe { AXIsProcessTrusted() }
}

/// True when macOS lets Abajoue send keystrokes. The first time it does not,
/// macOS shows its own dialog pointing to the right setting.
pub fn is_allowed() -> bool {
    if is_trusted() {
        return true;
    }
    log::warn!("auto-paste needs Accessibility: copied only");
    if !PROMPTED.swap(true, Ordering::Relaxed) {
        // SAFETY: the key is a CFString constant exported by HIServices.
        let key = unsafe { kAXTrustedCheckOptionPrompt };
        let options = CFDictionary::from_slices(&[key], &[CFBoolean::new(true)]);
        // SAFETY: the dictionary maps the documented option key to a CFBoolean.
        unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) };
    }
    false
}

/// Opens System Settings on the Accessibility list, where the user grants the
/// permission (or, after an update, removes Abajoue and adds it again).
pub fn open_settings(app: &AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;

    app.opener()
        .open_url(ACCESSIBILITY_SETTINGS_URL, None::<&str>)
        .map_err(|err| err.to_string())
}

/// Brings `target` back in front, then sends it ⌘V. Runs on its own thread:
/// it waits for the focus to move, which needs the main thread to keep going.
pub fn paste_into(target: Option<i32>) {
    let spawned = thread::Builder::new().name("paste".into()).spawn(move || {
        if let Some(pid) = target {
            activate(pid);
        }
        if wait_for_front(target) {
            send_command_v();
            log::info!("pasted into the previous app");
        } else {
            // Better no paste than a paste into the wrong app.
            log::warn!("paste skipped: the previous app did not come back in front");
        }
    });
    if let Err(err) = spawned {
        log::error!("could not start the paste thread: {err}");
    }
}

fn activate(pid: i32) {
    autoreleasepool(|_| {
        if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            app.activateWithOptions(NSApplicationActivationOptions::empty());
        }
    });
}

fn frontmost_pid() -> Option<i32> {
    autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|app| app.processIdentifier())
    })
}

/// Waits for `target` to be in front, or, when the target is unknown, for
/// any app other than Abajoue.
fn wait_for_front(target: Option<i32>) -> bool {
    let me = std::process::id() as i32;
    let start = Instant::now();
    while start.elapsed() < FOCUS_TIMEOUT {
        match (frontmost_pid(), target) {
            (Some(front), Some(target)) if front == target => return true,
            (Some(front), None) if front != me => return true,
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    false
}

fn send_command_v() {
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState);
    // Keys the user may still hold (↵, ⌘…) must not mix with our ⌘V.
    CGEventSource::set_local_events_filter_during_suppression_state(
        source.as_deref(),
        CGEventFilterMask::PermitLocalMouseEvents | CGEventFilterMask::PermitSystemDefinedEvents,
        CGEventSuppressionState::EventSuppressionStateSuppressionInterval,
    );
    let flags = CGEventFlags::MaskCommand | CGEventFlags::from_bits_retain(LEFT_COMMAND);
    for key_down in [true, false] {
        let event = CGEvent::new_keyboard_event(source.as_deref(), KEY_V, key_down);
        CGEvent::set_flags(event.as_deref(), flags);
        CGEvent::post(CGEventTapLocation::SessionEventTap, event.as_deref());
    }
}
