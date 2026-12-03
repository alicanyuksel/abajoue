/** Mirrors `ClipEntry` in src-tauri/src/clipboard/history.rs. */
type EntryBase = {
  id: number;
  sourceApp: string | null;
  sourceBundleId: string | null;
  /** Milliseconds since the Unix epoch. */
  capturedAt: number;
};

export type TextEntry = EntryBase & { kind: "text"; text: string };

export type ImageEntry = EntryBase & {
  kind: "image";
  width: number;
  height: number;
  /** Size of the PNG. The picture itself comes from `ClipboardApi.imageSrc`. */
  bytes: number;
};

export type ClipEntry = TextEntry | ImageEntry;

export type Cheek = "text" | "image";

/** Mirrors `Stats` in src-tauri/src/clipboard/history.rs. */
export type Stats = {
  texts: number;
  images: number;
  /** Database and image files together. */
  diskBytes: number;
};

/**
 * An app, by bundle id. Mirrors `IgnoredApp` in src-tauri/src/clipboard/history.rs;
 * `running_apps` returns the same shape (`RunningApp` in clipboard/mod.rs).
 */
export type IgnoredApp = {
  bundleId: string;
  /** What the settings panel shows. */
  name: string;
};

/**
 * When the Touch ID lock applies, as stored by Rust (`LockAfter` in src-tauri/src/lock.rs).
 * There is no "never": what is on disk is encrypted, and only Touch ID opens it.
 */
export type LockAfter = "always" | "5min" | "10min" | "15min";

/** Mirrors `Status` in src-tauri/src/lock.rs: sent by `lock:changed`, returned by the lock commands. */
export type LockStatus = { locked: boolean };

/** What every command rejects with while the history is locked (`LOCKED_ERROR` in lock.rs). */
export const LOCKED_ERROR = "locked";
export const isLockedError = (err: unknown) => String(err) === LOCKED_ERROR;

/**
 * What `unlock` rejects with when the Secure Enclave key cannot be used any more
 * (`KEY_LOST_ERROR` in lock.rs): the history is unreadable for good, and the
 * lock screen offers to start over with a new key.
 */
export const KEY_LOST_ERROR = "key-lost";
export const isKeyLostError = (err: unknown) => String(err) === KEY_LOST_ERROR;

/** Mirrors `Settings` in src-tauri/src/lib.rs. */
export type Settings = {
  /** An entry not copied for this many days is dropped. */
  retentionDays: number;
  retentionChoices: number[];
  lockAfter: LockAfter;
  lockChoices: LockAfter[];
  stats: Stats;
  /** Apps whose copies are never kept, sorted by name. */
  ignoredApps: IgnoredApp[];
  version: string;
  build: string | null;
};

/** What the popup can open on, over the history (see `Panel` in popup.rs). */
export type Panel = "settings" | "confirmClear";

export interface ClipboardApi {
  /** Newest first. */
  getHistory(): Promise<ClipEntry[]>;
  /** Called for every new copy, and when an entry is copied again (same id). */
  onCaptured(handler: (entry: ClipEntry) => void): Promise<() => void>;
  /**
   * Puts the entry back on the system clipboard and closes the popup. With
   * `paste`, also pastes it into the app the user came from.
   */
  copyEntry(id: number, paste: boolean): Promise<void>;
  /**
   * Where the webview loads a picture from: Rust decrypts it from the disk, in
   * memory, for as long as the history is unlocked (`abajoue-image://`).
   */
  imageSrc(entry: ImageEntry): string;
  /**
   * Where the webview loads the icon of an app from, by bundle id: macOS draws
   * it in Rust, in memory (`abajoue-icon://`), and answers with an error when
   * the app is not installed or the history is locked. `null` when there is no
   * way to get one (the browser demo): the interface keeps its tile with the
   * app's initial, as it does on that error.
   */
  iconSrc(bundleId: string): string | null;
  /** Entries went away (expired, or the history was cleared): reload it. */
  onChanged(handler: () => void): Promise<() => void>;
  getSettings(): Promise<Settings>;
  /** Saves the retention and drops right away what is already older. */
  setRetention(days: number): Promise<Settings>;
  /** Saves when the history locks (one of `Settings.lockChoices`). */
  setLockAfter(after: LockAfter): Promise<Settings>;
  /** Empties the history. The system clipboard is left alone. */
  clearHistory(): Promise<Settings>;
  /** Stops keeping what the app copies, and deletes what it already copied. */
  ignoreApp(bundleId: string, name: string): Promise<Settings>;
  /** Keeps what the app copies again. What it copied while ignored stays gone. */
  unignoreApp(bundleId: string): Promise<Settings>;
  /** Regular apps running now that could be ignored, sorted by name. */
  runningApps(): Promise<IgnoredApp[]>;
  lockState(): Promise<LockStatus>;
  /**
   * Shows the Touch ID prompt (or the Mac password) and resolves once the
   * user answered, with the state afterwards: still locked if they cancelled.
   * Rejects with a message to show when authentication is not possible.
   */
  unlock(): Promise<LockStatus>;
  lockNow(): Promise<LockStatus>;
  /**
   * Starts over with a new Secure Enclave key, after `unlock` rejected with
   * `KEY_LOST_ERROR`: the old history is deleted. Rejected otherwise.
   */
  resetHistory(): Promise<LockStatus>;
  /** The history locked or unlocked (also when the screen locks, or the Mac sleeps). */
  onLockChanged(handler: (status: LockStatus) => void): Promise<() => void>;
}

export const isText = (entry: ClipEntry): entry is TextEntry => entry.kind === "text";
export const isImage = (entry: ClipEntry): entry is ImageEntry => entry.kind === "image";
