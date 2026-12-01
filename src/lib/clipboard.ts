import { convertFileSrc, invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import { mockClipboard } from "./mock";
import type { ClipboardApi, ClipEntry, Settings } from "./types";

/** Same names as `CAPTURED_EVENT` and `CHANGED_EVENT` in src-tauri/src/clipboard/mod.rs. */
const CAPTURED_EVENT = "clipboard:captured";
const CHANGED_EVENT = "history:changed";

const tauriClipboard: ClipboardApi = {
  getHistory: () => invoke<ClipEntry[]>("get_history"),
  onCaptured: (handler) =>
    listen<ClipEntry>(CAPTURED_EVENT, (event) => handler(event.payload)),
  copyEntry: (id, paste) => invoke<void>("copy_entry", { id, paste }),
  imageSrc: (entry) => convertFileSrc(entry.path),
  onChanged: (handler) => listen(CHANGED_EVENT, () => handler()),
  getSettings: () => invoke<Settings>("get_settings"),
  setRetention: (days) => invoke<Settings>("set_retention", { days }),
  clearHistory: () => invoke<Settings>("clear_history"),
};

/**
 * Outside Tauri, i.e. the Vite dev server opened in a browser, demo data
 * stands in so the interface can be worked on without the native app.
 */
export const clipboard: ClipboardApi =
  isTauri() || !import.meta.env.DEV ? tauriClipboard : mockClipboard;
