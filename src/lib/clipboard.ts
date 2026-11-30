import { convertFileSrc, invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import { mockClipboard } from "./mock";
import type { ClipboardApi, ClipEntry } from "./types";

/** Same name as `CAPTURED_EVENT` in src-tauri/src/clipboard/mod.rs. */
const CAPTURED_EVENT = "clipboard:captured";

const tauriClipboard: ClipboardApi = {
  getHistory: () => invoke<ClipEntry[]>("get_history"),
  onCaptured: (handler) =>
    listen<ClipEntry>(CAPTURED_EVENT, (event) => handler(event.payload)),
  copyEntry: (id, paste) => invoke<void>("copy_entry", { id, paste }),
  imageSrc: (entry) => convertFileSrc(entry.path),
};

/**
 * Outside Tauri, i.e. the Vite dev server opened in a browser, demo data
 * stands in so the interface can be worked on without the native app.
 */
export const clipboard: ClipboardApi =
  isTauri() || !import.meta.env.DEV ? tauriClipboard : mockClipboard;
