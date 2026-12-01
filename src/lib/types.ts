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
  /** Absolute path of the PNG file (a data URI with the demo data). */
  path: string;
  width: number;
  height: number;
  /** Size of the PNG file. */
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

/** Mirrors `Settings` in src-tauri/src/lib.rs. */
export type Settings = {
  /** An entry not copied for this many days is dropped. */
  retentionDays: number;
  retentionChoices: number[];
  stats: Stats;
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
  imageSrc(entry: ImageEntry): string;
  /** Entries went away (expired, or the history was cleared): reload it. */
  onChanged(handler: () => void): Promise<() => void>;
  getSettings(): Promise<Settings>;
  /** Saves the retention and drops right away what is already older. */
  setRetention(days: number): Promise<Settings>;
  /** Empties the history. The system clipboard is left alone. */
  clearHistory(): Promise<Settings>;
}

export const isText = (entry: ClipEntry): entry is TextEntry => entry.kind === "text";
export const isImage = (entry: ClipEntry): entry is ImageEntry => entry.kind === "image";
