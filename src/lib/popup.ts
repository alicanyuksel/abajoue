import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type { Panel } from "./types";

/** Same name as `SHOWN_EVENT` in src-tauri/src/popup.rs. */
const SHOWN_EVENT = "popup:shown";

/**
 * Called each time ⇧⌘C, the menu bar icon or its menu opens the popup, with
 * the panel to open on (null for the plain history).
 */
export function onPopupShown(handler: (panel: Panel | null) => void): Promise<() => void> {
  if (!isTauri()) return Promise.resolve(() => {});
  return listen<{ panel: Panel | null }>(SHOWN_EVENT, (event) => handler(event.payload.panel));
}

/** Closes the popup and gives the focus back to the previous app. */
export function hidePopup(): Promise<void> {
  if (!isTauri()) return Promise.resolve();
  return invoke<void>("hide_popup");
}
