import type { CSSProperties } from "react";

import type { Fresh } from "../hooks/useClipboardHistory";
import { clipboard } from "../lib/clipboard";
import { formatBytes, relativeTime } from "../lib/format";
import type { ImageEntry } from "../lib/types";

type Props = {
  entries: ImageEntry[];
  selected: number;
  fresh: Fresh | null;
  now: number;
  onHover: (index: number) => void;
  onPick: (entry: ImageEntry, paste: boolean) => void;
};

/**
 * One capture per row, like the texts: ↑ ↓ work the same in both cheeks,
 * which leaves ← → free to switch between them.
 */
export function ImageList({ entries, selected, fresh, now, onHover, onPick }: Props) {
  return (
    <ul className="rows" role="listbox" id="pouch" aria-labelledby="tab-image">
      {entries.map((entry, index) => {
        const isFresh = fresh?.id === entry.id && fresh.capturedAt === entry.capturedAt;
        return (
          <li
            key={`${entry.id}:${entry.capturedAt}`}
            id={`entry-${entry.id}`}
            role="option"
            aria-selected={index === selected}
            aria-label={`Capture ${entry.width} × ${entry.height} de ${entry.sourceApp ?? "app inconnue"}`}
            className={isFresh ? "row shot is-fresh" : "row shot"}
            style={{ "--i": Math.min(index, 14) } as CSSProperties}
            onMouseMove={() => index !== selected && onHover(index)}
            onClick={(event) => onPick(entry, !event.altKey)}
          >
            <span className="row-index">{index < 9 ? index + 1 : ""}</span>
            <div className="shot-body">
              <div className="shot-frame">
                <img src={clipboard.imageSrc(entry)} alt="" loading="lazy" draggable={false} />
              </div>
              <div className="shot-info">
                <span className="shot-app">{entry.sourceApp ?? "App inconnue"}</span>
                <span className="meta">
                  {entry.width}×{entry.height} · {formatBytes(entry.bytes)}
                </span>
                <time className="meta" dateTime={new Date(entry.capturedAt).toISOString()}>
                  {relativeTime(entry.capturedAt, now)}
                </time>
              </div>
            </div>
          </li>
        );
      })}
    </ul>
  );
}
