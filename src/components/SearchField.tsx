import type { RefObject } from "react";

type Props = {
  value: string;
  activeId: string | undefined;
  inputRef: RefObject<HTMLInputElement | null>;
  onChange: (value: string) => void;
};

export function SearchField({ value, activeId, inputRef, onChange }: Props) {
  return (
    <div className="search">
      {/* The label stops short of the clear button: a button may not live inside a label. */}
      <label className="search-field">
        <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
          <circle cx="10.5" cy="10.5" r="6.5" />
          <path d="m16 16 4 4" strokeLinecap="round" />
        </svg>
        <input
          ref={inputRef}
          type="text"
          value={value}
          autoFocus
          spellCheck={false}
          autoComplete="off"
          placeholder="Rechercher dans l'historique…"
          aria-label="Rechercher"
          aria-controls="pouch"
          aria-activedescendant={activeId}
          onChange={(event) => onChange(event.currentTarget.value)}
        />
      </label>
      {value && (
        // Esc does the same from the keyboard (App), and Tab is taken to switch cheeks.
        <button
          type="button"
          className="search-clear"
          title="Effacer la recherche"
          aria-label="Effacer la recherche"
          tabIndex={-1}
          onClick={() => {
            onChange("");
            inputRef.current?.focus();
          }}
        >
          <kbd>esc</kbd>
        </button>
      )}
    </div>
  );
}
