import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/** Same name as `SHOWN_EVENT` in src-tauri/src/popup.rs. */
const SHOWN_EVENT = "popup:shown";

/** Called each time ⇧⌘C (or the Dock icon) opens the popup. */
export function onPopupShown(handler: () => void): Promise<() => void> {
  if (!isTauri()) return Promise.resolve(() => {});
  return listen(SHOWN_EVENT, () => handler());
}

/** Closes the popup and gives the focus back to the previous app. */
export function hidePopup(): Promise<void> {
  if (!isTauri()) return Promise.resolve();
  return invoke<void>("hide_popup");
}
