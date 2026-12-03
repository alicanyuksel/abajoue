import type { ReactNode } from "react";

import type { Cheek } from "../lib/types";

type Props = {
  value: Cheek;
  counts: Record<Cheek, number>;
  onChange: (cheek: Cheek) => void;
};

const LinesIcon = (
  <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" aria-hidden="true">
    <path d="M4 7h16M4 12h16M4 17h10" />
  </svg>
);

const PictureIcon = (
  <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
    <rect x="3" y="4" width="18" height="16" rx="3" />
    <circle cx="9" cy="9" r="1.5" />
    <path d="m3 17 6-5 4 4 4-5 4 5" />
  </svg>
);

/**
 * The two cheeks: texts on the left, screenshots on the right. ← and →
 * switch between them (the title says so, the screen reader hears it too).
 */
export function CheekTabs({ value, counts, onChange }: Props) {
  const tab = (cheek: Cheek, label: string, icon: ReactNode, arrow: "←" | "→") => (
    <button
      type="button"
      role="tab"
      id={`tab-${cheek}`}
      aria-selected={value === cheek}
      aria-controls="pouch"
      aria-keyshortcuts={arrow === "←" ? "ArrowLeft" : "ArrowRight"}
      title={`${label} (${arrow})`}
      tabIndex={-1}
      className="cheek"
      onClick={() => onChange(cheek)}
    >
      {icon}
      <span>{label}</span>
      <small className="cheek-count">{counts[cheek]}</small>
    </button>
  );

  return (
    <div className="cheeks" role="tablist" aria-label="Type de copie">
      {tab("text", "Textes", LinesIcon, "←")}
      {tab("image", "Captures", PictureIcon, "→")}
    </div>
  );
}
