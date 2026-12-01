//! Abajoue's icon in the macOS menu bar: a click opens the popup, a right
//! click shows a small menu (open, settings, clear the history, lock, quit).

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::lock::{self, Lock, LockAfter};
use crate::popup::{self, Panel};

/// Hamster face, drawn as a template image (only alpha matters: macOS tints
/// it for light and dark menu bars).
const ICON: &[u8] = include_bytes!("../icons/tray.png");

/// The "lock" menu item, kept to switch it off while the lock is off.
struct LockItem(MenuItem<Wry>);

/// Enables the "lock" item when the lock is on, since locking means nothing otherwise.
pub fn sync_lock_item(app: &AppHandle, enabled: bool) {
    if let Some(item) = app.try_state::<LockItem>()
        && let Err(err) = item.0.set_enabled(enabled)
    {
        log::error!("could not update the lock menu item: {err}");
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(
        app,
        "open",
        "Ouvrir Abajoue",
        true,
        Some("Shift+CmdOrCtrl+C"),
    )?;
    let settings = MenuItem::with_id(app, "settings", "Réglages…", true, None::<&str>)?;
    // Opens the popup on a confirmation: one stray click must not wipe a week of copies.
    let clear = MenuItem::with_id(app, "clear", "Vider l’historique…", true, None::<&str>)?;
    // Locks the history now; moot while the lock is off.
    let lock_enabled = app.state::<Lock>().policy() != LockAfter::Off;
    let lock = MenuItem::with_id(
        app,
        "lock",
        "Verrouiller l’historique",
        lock_enabled,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Quitter Abajoue", true, Some("CmdOrCtrl+Q"))?;
    let menu = Menu::with_items(
        app,
        &[
            &open,
            &settings,
            &PredefinedMenuItem::separator(app)?,
            &clear,
            &lock,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    app.manage(LockItem(lock));

    TrayIconBuilder::with_id("main")
        .icon_templated(Image::from_bytes(ICON)?)
        .tooltip("Abajoue")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => popup::show(app),
            "settings" => popup::show_panel(app, Panel::Settings),
            "clear" => popup::show_panel(app, Panel::ConfirmClear),
            "lock" => {
                lock::lock_now(app, "menu");
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // The cursor is on the icon, so the popup opens right below it.
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                popup::toggle(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}
