import { convertFileSrc, invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import { mockClipboard } from "./mock";
import type { ClipboardApi, ClipEntry, IgnoredApp, LockStatus, Settings } from "./types";

/** Same names as `CAPTURED_EVENT` and `CHANGED_EVENT` in src-tauri/src/clipboard/mod.rs. */
const CAPTURED_EVENT = "clipboard:captured";
const CHANGED_EVENT = "history:changed";
/** Same name as `CHANGED_EVENT` in src-tauri/src/lock.rs. */
const LOCK_CHANGED_EVENT = "lock:changed";
/** Same name as `SCHEME` in src-tauri/src/images.rs. */
const IMAGE_SCHEME = "abajoue-image";
/** Same name as `SCHEME` in src-tauri/src/icons.rs. */
const ICON_SCHEME = "abajoue-icon";

const tauriClipboard: ClipboardApi = {
  getHistory: () => invoke<ClipEntry[]>("get_history"),
  onCaptured: (handler) =>
    listen<ClipEntry>(CAPTURED_EVENT, (event) => handler(event.payload)),
  copyEntry: (id, paste) => invoke<void>("copy_entry", { id, paste }),
  imageSrc: (entry) => convertFileSrc(String(entry.id), IMAGE_SCHEME),
  iconSrc: (bundleId) => convertFileSrc(bundleId, ICON_SCHEME),
  onChanged: (handler) => listen(CHANGED_EVENT, () => handler()),
  getSettings: () => invoke<Settings>("get_settings"),
  setRetention: (days) => invoke<Settings>("set_retention", { days }),
  setLockAfter: (after) => invoke<Settings>("set_lock_after", { after }),
  clearHistory: () => invoke<Settings>("clear_history"),
  ignoreApp: (bundleId, name) => invoke<Settings>("ignore_app", { bundleId, name }),
  unignoreApp: (bundleId) => invoke<Settings>("unignore_app", { bundleId }),
  runningApps: () => invoke<IgnoredApp[]>("running_apps"),
  lockState: () => invoke<LockStatus>("lock_state"),
  unlock: () => invoke<LockStatus>("unlock"),
  lockNow: () => invoke<LockStatus>("lock_now"),
  resetHistory: () => invoke<LockStatus>("reset_history"),
  onLockChanged: (handler) =>
    listen<LockStatus>(LOCK_CHANGED_EVENT, (event) => handler(event.payload)),
};

/**
 * Outside Tauri, i.e. the Vite dev server opened in a browser, demo data
 * stands in so the interface can be worked on without the native app.
 */
export const clipboard: ClipboardApi =
  isTauri() || !import.meta.env.DEV ? tauriClipboard : mockClipboard;
