//! Abajoue's icon in the macOS menu bar: a click opens the popup, a right
//! click shows a small menu (open, settings, clear the history, lock, quit).

use tauri::AppHandle;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

use crate::lock;
use crate::popup::{self, Panel};

/// Hamster face, drawn as a template image (only alpha matters: macOS tints
/// it for light and dark menu bars).
const ICON: &[u8] = include_bytes!("../icons/tray.png");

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
    // Locks the history now.
    let lock = MenuItem::with_id(app, "lock", "Verrouiller l’historique", true, None::<&str>)?;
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
