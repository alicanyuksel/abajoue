import type { Fresh } from "../hooks/useClipboardHistory";
import { lineCount, previewLine, relativeTime, shortAge, usesMonospace } from "../lib/format";
import type { TextEntry } from "../lib/types";
import { Highlight } from "./Highlight";
import { RowKey } from "./RowKey";
import { SourceIcon } from "./SourceIcon";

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
        const className = ["row", isFresh && "is-fresh"].filter(Boolean).join(" ");
        return (
          <li
            // Remounts when the entry comes back on top, which replays its entrance.
            key={`${entry.id}:${entry.capturedAt}`}
            id={`entry-${entry.id}`}
            role="option"
            aria-selected={index === selected}
            className={className}
            onMouseMove={() => index !== selected && onHover(index)}
            onClick={(event) => onPick(entry, !event.altKey)}
          >
            <SourceIcon name={entry.sourceApp} bundleId={entry.sourceBundleId} />
            <div className="row-body">
              <p className={usesMonospace(entry.text, entry.sourceBundleId) ? "row-text is-code" : "row-text"}>
                <Highlight text={previewLine(entry.text.normalize("NFC"), pattern)} pattern={pattern} />
              </p>
              <div className="meta">
                <span className="meta-app">
                  <Highlight text={entry.sourceApp ?? "App inconnue"} pattern={pattern} />
                </span>
                <span aria-hidden="true">·</span>
                <time
                  dateTime={new Date(entry.capturedAt).toISOString()}
                  title={relativeTime(entry.capturedAt, now)}
                >
                  {shortAge(entry.capturedAt, now)}
                </time>
                {/* The preview is one line: say when there is more. */}
                {lines > 1 && (
                  <>
                    <span aria-hidden="true">·</span>
                    <span>{lines} lignes</span>
                  </>
                )}
              </div>
            </div>
            <RowKey index={index} selected={index === selected} />
          </li>
        );
      })}
    </ul>
  );
}
