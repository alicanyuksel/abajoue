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
}

export const isText = (entry: ClipEntry): entry is TextEntry => entry.kind === "text";
export const isImage = (entry: ClipEntry): entry is ImageEntry => entry.kind === "image";
