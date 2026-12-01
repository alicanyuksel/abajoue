import { useEffect, useRef } from "react";

import { HamsterMark } from "./HamsterMark";

type Props = {
  /** The system prompt is up. */
  authenticating: boolean;
  /** Why the last attempt failed; null after a cancel. */
  error: string | null;
  onUnlock: () => void;
};

/**
 * Stands in for the history (tabs, search, list) while it is locked. Enter
 * unlocks and Escape closes the popup: both are handled by the global key
 * handler in App.
 */
export function LockScreen({ authenticating, error, onUnlock }: Props) {
  const buttonRef = useRef<HTMLButtonElement>(null);

  // The button keeps the focus, also when the popup gets it back from the
  // system prompt.
  useEffect(() => {
    const focus = () => buttonRef.current?.focus();
    focus();
    window.addEventListener("focus", focus);
    return () => window.removeEventListener("focus", focus);
  }, []);

  return (
    <main className="lock" aria-labelledby="lock-title">
      <HamsterMark size={76} className="empty-mark" />
      <h2 id="lock-title">Historique verrouillé</h2>
      <p>Les copies continuent d'être gardées. Il faut Touch ID pour les revoir.</p>
      <button
        type="button"
        className="btn btn-primary lock-button"
        ref={buttonRef}
        aria-busy={authenticating}
        onClick={onUnlock}
      >
        <FingerprintIcon />
        {authenticating ? "Vérification…" : "Déverrouiller avec Touch ID"}
      </button>
      {error && (
        <p className="lock-error" role="alert">
          {error}
        </p>
      )}
      <p className="lock-hint">
        <span>
          <kbd>↵</kbd> déverrouiller
        </span>
        <span>
          <kbd>esc</kbd> fermer
        </span>
      </p>
    </main>
  );
}

function FingerprintIcon() {
  return (
    <svg
      className="lock-icon"
      width="18"
      height="18"
      viewBox="0 0 20 20"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M3.6 8.2A7.2 7.2 0 0 1 10 3a7.2 7.2 0 0 1 6.4 5.2" />
      <path d="M5.4 16.2c.5-1.4.8-3.2.8-5.2a3.8 3.8 0 0 1 7.6 0c0 2.4-.2 4.3-.7 5.9" />
      <path d="M10 8.9V11c0 2.4-.3 4.6-1 6.2" />
      <path d="M16.2 11c0 2-.1 3.4-.4 4.8" />
      <path d="M3.4 11.2c0 1.2 0 2.3-.2 3.3" />
    </svg>
  );
}
