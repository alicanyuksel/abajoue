import { useEffect, useState } from "react";

import { clipboard } from "../lib/clipboard";
import type { ClipEntry } from "../lib/types";

export type Fresh = { id: number; capturedAt: number };

/** An entry seen again (copied back, or copied twice) moves on top. */
export function upsert(entries: ClipEntry[], entry: ClipEntry): ClipEntry[] {
  return [entry, ...entries.filter((e) => e.id !== entry.id)];
}

/**
 * The history from Rust, kept up to date by the capture events.
 * `fresh` is the last entry that arrived, to animate it.
 */
export function useClipboardHistory() {
  const [entries, setEntries] = useState<ClipEntry[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [fresh, setFresh] = useState<Fresh | null>(null);

  useEffect(() => {
    let active = true;
    const stops: (() => void)[] = [];
    const keep = (stop: () => void) => {
      if (active) stops.push(stop);
      else stop();
    };

    // Listen before loading, so a copy made in between is not lost.
    clipboard
      .onCaptured((entry) => {
        if (!active) return;
        setEntries((current) => upsert(current, entry));
        setFresh({ id: entry.id, capturedAt: entry.capturedAt });
      })
      .then(keep);

    // Expired or cleared entries: the store is the reference, take it whole.
    clipboard
      .onChanged(() => {
        clipboard
          .getHistory()
          .then((history) => {
            if (active) setEntries(history);
          })
          .catch((err: unknown) => {
            if (active) setError(String(err));
          });
      })
      .then(keep);

    clipboard
      .getHistory()
      .then((history) => {
        if (!active) return;
        // Entries received through events are newer than the snapshot.
        setEntries((current) => {
          const seen = new Set(current.map((e) => e.id));
          return [...current, ...history.filter((e) => !seen.has(e.id))];
        });
        setLoaded(true);
      })
      .catch((err: unknown) => {
        if (active) setError(String(err));
      });

    return () => {
      active = false;
      stops.forEach((stop) => stop());
    };
  }, []);

  return { entries, loaded, error, fresh };
}
