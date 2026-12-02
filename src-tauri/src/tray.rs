//! Abajoue's icon in the macOS menu bar: a click opens the popup, a right
//! click shows a small menu (open, settings, the version or its update, clear
//! the history, lock, quit).

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::lock;
use crate::popup::{self, Panel};
use crate::updater::{self, TrayItem};

/// The id of the tray icon, to find it again from `show_update`.
const TRAY_ID: &str = "main";

/// Hamster face, drawn as a template image (only alpha matters: macOS tints
/// it for light and dark menu bars).
const ICON: &[u8] = include_bytes!("../icons/tray.png");

/// The menu entry that says which version runs, and installs the next one when
/// there is one. Kept as managed state so `updater` can change it later.
struct UpdateEntry(MenuItem<Wry>);

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(
        app,
        "open",
        "Ouvrir Abajoue",
        true,
        Some("Shift+CmdOrCtrl+C"),
    )?;
    let settings = MenuItem::with_id(app, "settings", "Réglages…", true, None::<&str>)?;
    // Only shows the version, until `updater` finds a newer one (then a click
    // installs it).
    let version = TrayItem::version(&app.package_info().version.to_string());
    let update = MenuItem::with_id(app, "update", &version.label, version.enabled, None::<&str>)?;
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
            &update,
            &PredefinedMenuItem::separator(app)?,
            &clear,
            &lock,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;

    app.manage(UpdateEntry(update));

    TrayIconBuilder::with_id(TRAY_ID)
        .icon_templated(Image::from_bytes(ICON)?)
        .tooltip(version.tooltip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => popup::show(app),
            "settings" => popup::show_panel(app, Panel::Settings),
            "update" => updater::install_in_background(app),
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

/// Shows `item` in the menu and the tooltip. Safe from any thread: Tauri runs
/// the change on the main thread and waits for it, so the caller must not
/// hold a lock the main thread may be waiting for.
pub fn show_update(app: &AppHandle, item: &TrayItem) {
    if let Some(entry) = app.try_state::<UpdateEntry>() {
        if let Err(err) = entry.0.set_text(&item.label) {
            log::error!("could not change the update entry of the menu: {err}");
        }
        if let Err(err) = entry.0.set_enabled(item.enabled) {
            log::error!("could not enable or disable the update entry: {err}");
        }
    }
    if let Some(tray) = app.tray_by_id(TRAY_ID)
        && let Err(err) = tray.set_tooltip(Some(&item.tooltip))
    {
        log::error!("could not change the tooltip of the menu bar icon: {err}");
    }
}
