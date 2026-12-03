import { useEffect, useRef, useState } from "react";

type Props = {
  /** The system prompt is up. */
  authenticating: boolean;
  /** Why the last attempt failed; null after a cancel. */
  error: string | null;
  /** The Secure Enclave key cannot be used any more: the old history is unreadable. */
  keyLost: boolean;
  onUnlock: () => void;
  /** Deletes the old history and makes a new key. */
  onReset: () => void;
};

/**
 * Stands in for the history (tabs, search, list) while it is locked. Enter
 * unlocks and Escape closes the popup: both are handled by the global key
 * handler in App.
 */
export function LockScreen({ authenticating, error, keyLost, onUnlock, onReset }: Props) {
  const buttonRef = useRef<HTMLButtonElement>(null);
  /** Asking whether to start over, once the key is known to be lost. */
  const [confirming, setConfirming] = useState(false);

  useEffect(() => {
    if (!keyLost) setConfirming(false);
  }, [keyLost]);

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
      <LockIcon />
      <h2 id="lock-title">Historique verrouillé</h2>
      <p className="lock-text">Utilisez Touch ID pour accéder à vos copies.</p>
      <button
        type="button"
        className="btn btn-primary lock-button"
        ref={buttonRef}
        aria-busy={authenticating}
        onClick={onUnlock}
      >
        {authenticating ? "Vérification…" : "Déverrouiller"}
      </button>
      {error && (
        <p className="lock-error" role="alert">
          {error}
        </p>
      )}
      {keyLost && (
        <>
          <p className="lock-error" role="alert">
            La clé de l'historique n'est plus utilisable : le Mac a été réinitialisé, ou la clé a disparu.
            Les copies déjà gardées ne peuvent plus être relues.
          </p>
          {confirming ? (
            <div className="confirm lock-confirm" role="alert">
              <p>
                <strong>Tout effacer ?</strong> L'ancien historique est supprimé et une nouvelle clé est
                créée. Ça ne peut pas se défaire.
              </p>
              <div className="confirm-actions">
                <button type="button" className="btn btn-small" onClick={() => setConfirming(false)}>
                  Annuler
                </button>
                <button type="button" className="btn btn-small btn-danger" onClick={onReset}>
                  Repartir de zéro
                </button>
              </div>
            </div>
          ) : (
            <button
              type="button"
              className="btn btn-small btn-quiet-danger lock-reset"
              onClick={() => setConfirming(true)}
            >
              Repartir de zéro…
            </button>
          )}
        </>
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

/** A padlock, drawn with the text colour: it says "locked" and nothing about what is inside. */
function LockIcon() {
  return (
    <svg
      className="lock-icon"
      width="32"
      height="32"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      aria-hidden="true"
    >
      <rect x="5" y="10" width="14" height="11" rx="3" />
      <path d="M8 10V7a4 4 0 0 1 8 0v3" />
      <circle cx="12" cy="15" r="1" />
    </svg>
  );
}
