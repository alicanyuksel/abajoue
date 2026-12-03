import type { Fresh } from "../hooks/useClipboardHistory";
import { clipboard } from "../lib/clipboard";
import { formatBytes, relativeTime, shortAge } from "../lib/format";
import type { ImageEntry } from "../lib/types";
import { Highlight } from "./Highlight";
import { RowKey } from "./RowKey";

type Props = {
  entries: ImageEntry[];
  pattern: RegExp | null;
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
export function ImageList({ entries, pattern, selected, fresh, now, onHover, onPick }: Props) {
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
            className={isFresh ? "row row-shot is-fresh" : "row row-shot"}
            onMouseMove={() => index !== selected && onHover(index)}
            onClick={(event) => onPick(entry, !event.altKey)}
          >
            <div className="thumb">
              <img src={clipboard.imageSrc(entry)} alt="" loading="lazy" draggable={false} />
            </div>
            <div className="row-body">
              <p className="row-text">
                <Highlight text={entry.sourceApp ?? "App inconnue"} pattern={pattern} />
              </p>
              <div className="meta">
                <span>
                  {entry.width} × {entry.height}
                </span>
                <span aria-hidden="true">·</span>
                <span>{formatBytes(entry.bytes)}</span>
                <span aria-hidden="true">·</span>
                <time
                  dateTime={new Date(entry.capturedAt).toISOString()}
                  title={relativeTime(entry.capturedAt, now)}
                >
                  {shortAge(entry.capturedAt, now)}
                </time>
              </div>
            </div>
            <RowKey index={index} selected={index === selected} />
          </li>
        );
      })}
    </ul>
  );
}
