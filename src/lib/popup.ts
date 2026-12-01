import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type { Panel } from "./types";

/** Same name as `SHOWN_EVENT` in src-tauri/src/popup.rs. */
const SHOWN_EVENT = "popup:shown";

/** Mirrors `Shown` in src-tauri/src/popup.rs. */
export type Shown = {
  /** The panel to open on (null for the plain history). */
  panel: Panel | null;
  /** Whether the history is locked at this opening. */
  locked: boolean;
};

/** Called each time ⇧⌘C, the menu bar icon or its menu opens the popup. */
export function onPopupShown(handler: (shown: Shown) => void): Promise<() => void> {
  if (!isTauri()) return Promise.resolve(() => {});
  return listen<Shown>(SHOWN_EVENT, (event) => handler(event.payload));
}

/** Closes the popup and gives the focus back to the previous app. */
export function hidePopup(): Promise<void> {
  if (!isTauri()) return Promise.resolve();
  return invoke<void>("hide_popup");
}
