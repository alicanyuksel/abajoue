import type { CSSProperties } from "react";

import type { Fresh } from "../hooks/useClipboardHistory";
import { excerpt, isUrl, lineCount, looksLikeCode, relativeTime } from "../lib/format";
import type { TextEntry } from "../lib/types";
import { Highlight } from "./Highlight";

type Props = {
  entries: TextEntry[];
  pattern: RegExp | null;
  selected: number;
  fresh: Fresh | null;
  now: number;
  onHover: (index: number) => void;
  /** `paste` is false when ⌥ is held: copy only. */
  onPick: (entry: TextEntry, paste: boolean) => void;
};

export function TextList({ entries, pattern, selected, fresh, now, onHover, onPick }: Props) {
  return (
    <ul className="rows" role="listbox" id="pouch" aria-labelledby="tab-text">
      {entries.map((entry, index) => {
        const lines = lineCount(entry.text);
        const isFresh = fresh?.id === entry.id && fresh.capturedAt === entry.capturedAt;
        const style = [
          "row",
          isFresh && "is-fresh",
          looksLikeCode(entry.text) && "is-code",
          isUrl(entry.text) && "is-url",
        ]
          .filter(Boolean)
          .join(" ");
        return (
          <li
            // Remounts when the entry comes back on top, which replays its entrance.
            key={`${entry.id}:${entry.capturedAt}`}
            id={`entry-${entry.id}`}
            role="option"
            aria-selected={index === selected}
            className={style}
            style={{ "--i": Math.min(index, 14) } as CSSProperties}
            onMouseMove={() => index !== selected && onHover(index)}
            onClick={(event) => onPick(entry, !event.altKey)}
          >
            <span className="row-index">{index < 9 ? index + 1 : ""}</span>
            <div className="row-body">
              <p className="row-text">
                <Highlight text={excerpt(entry.text.normalize("NFC"), pattern)} pattern={pattern} />
              </p>
              <div className="meta">
                <span className="meta-app">
                  <Highlight text={entry.sourceApp ?? "App inconnue"} pattern={pattern} />
                </span>
                <span aria-hidden="true">·</span>
                <time dateTime={new Date(entry.capturedAt).toISOString()}>
                  {relativeTime(entry.capturedAt, now)}
                </time>
                {lines > 1 && (
                  <>
                    <span aria-hidden="true">·</span>
                    <span>{lines} lignes</span>
                  </>
                )}
              </div>
            </div>
          </li>
        );
      })}
    </ul>
  );
}
