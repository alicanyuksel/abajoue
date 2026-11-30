import type { Cheek } from "../lib/types";

type Props = {
  value: Cheek;
  counts: Record<Cheek, number>;
  onChange: (cheek: Cheek) => void;
};

/**
 * The two cheeks: texts on the left, screenshots on the right. The faint
 * arrows tell that ← and → switch between them.
 */
export function CheekTabs({ value, counts, onChange }: Props) {
  const tab = (cheek: Cheek, label: string, arrow: "←" | "→") => (
    <button
      type="button"
      role="tab"
      id={`tab-${cheek}`}
      aria-selected={value === cheek}
      aria-controls="pouch"
      aria-keyshortcuts={arrow === "←" ? "ArrowLeft" : "ArrowRight"}
      tabIndex={-1}
      className="cheek"
      onClick={() => onChange(cheek)}
    >
      {arrow === "←" && <span className="cheek-arrow">←</span>}
      <span>{label}</span>
      {/* Remounted when the count changes, which replays the puff. */}
      <span key={counts[cheek]} className="cheek-count">
        {counts[cheek]}
      </span>
      {arrow === "→" && <span className="cheek-arrow">→</span>}
    </button>
  );

  return (
    <div className="cheeks" role="tablist" aria-label="Type de copie">
      {tab("text", "Textes", "←")}
      {tab("image", "Captures", "→")}
    </div>
  );
}
