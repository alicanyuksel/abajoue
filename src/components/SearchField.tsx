import type { Ref } from "react";

import type { Cheek } from "../lib/types";

type Props = {
  value: string;
  cheek: Cheek;
  activeId: string | undefined;
  inputRef: Ref<HTMLInputElement>;
  onChange: (value: string) => void;
};

export function SearchField({ value, cheek, activeId, inputRef, onChange }: Props) {
  return (
    <label className="search">
      <svg className="search-icon" width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
        <circle cx="7" cy="7" r="5" fill="none" stroke="currentColor" strokeWidth="1.8" />
        <path d="M11 11l3.5 3.5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
      </svg>
      <input
        ref={inputRef}
        type="text"
        value={value}
        autoFocus
        spellCheck={false}
        autoComplete="off"
        placeholder={cheek === "text" ? "Fouiller dans les textes…" : "Fouiller par app ou taille…"}
        aria-label="Rechercher"
        aria-controls="pouch"
        aria-activedescendant={activeId}
        onChange={(event) => onChange(event.currentTarget.value)}
      />
      {value && <kbd className="search-esc">esc</kbd>}
    </label>
  );
}
