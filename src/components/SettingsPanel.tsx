import { type KeyboardEvent, useEffect, useRef, useState } from "react";

import { clipboard } from "../lib/clipboard";
import { formatBytes } from "../lib/format";
import type { ClipEntry, Settings } from "../lib/types";

type Props = {
  /** Open straight on "clear the history?" (from the menu bar menu). */
  confirmClear: boolean;
  /** The history: when it changes, the numbers are fetched again. */
  entries: ClipEntry[];
  onClose: () => void;
  onCleared: () => void;
  onError: (message: string) => void;
};

const DURATIONS: Record<number, string> = { 1: "1 jour", 3: "3 jours", 7: "1 semaine" };
const duration = (days: number) => DURATIONS[days] ?? `${days} jours`;

/**
 * Settings, over the history: how long copies are kept, what the history
 * weighs, and a way to empty it (after a confirmation).
 */
export function SettingsPanel({ confirmClear, entries, onClose, onCleared, onError }: Props) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [confirming, setConfirming] = useState(confirmClear);
  const [busy, setBusy] = useState(false);
  const panelRef = useRef<HTMLElement>(null);

  useEffect(() => {
    let active = true;
    clipboard
      .getSettings()
      .then((next) => {
        if (active) setSettings(next);
      })
      .catch((err: unknown) => onError(String(err)));
    return () => {
      active = false;
    };
  }, [entries, onError]);

  const total = settings ? settings.stats.texts + settings.stats.images : 0;
  const asking = confirming && total > 0;

  // The safe choice gets the focus: "Annuler" when asking, else the current duration.
  const loaded = settings !== null;
  useEffect(() => {
    if (!loaded) return;
    const selector = asking ? "[data-autofocus]" : '[role="radio"][aria-checked="true"]';
    panelRef.current?.querySelector<HTMLElement>(selector)?.focus();
  }, [loaded, asking]);

  if (!settings) return <section className="sheet" aria-busy="true" />;

  const { retentionDays, retentionChoices, stats } = settings;

  const choose = (days: number) => {
    if (days === retentionDays) return;
    setSettings({ ...settings, retentionDays: days });
    clipboard
      .setRetention(days)
      .then(setSettings)
      .catch((err: unknown) => {
        onError(String(err));
        clipboard.getSettings().then(setSettings, () => {});
      });
  };

  const clear = () => {
    setBusy(true);
    clipboard
      .clearHistory()
      .then((next) => {
        setSettings(next);
        setConfirming(false);
        onCleared();
      })
      .catch((err: unknown) => onError(String(err)))
      .finally(() => setBusy(false));
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Escape") return;
    // Escape steps back once: the question first, then the panel.
    event.preventDefault();
    event.stopPropagation();
    if (asking) setConfirming(false);
    else onClose();
  };

  // Arrow keys move along the durations, like any radio group.
  const onChoiceKey = (event: KeyboardEvent) => {
    const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const index = retentionChoices.indexOf(retentionDays);
    const next = retentionChoices[Math.max(0, Math.min(retentionChoices.length - 1, index + step))];
    choose(next);
    window.requestAnimationFrame(() =>
      panelRef.current?.querySelector<HTMLElement>(`[data-days="${next}"]`)?.focus(),
    );
  };

  return (
    <section
      className="sheet"
      role="dialog"
      aria-modal="true"
      aria-labelledby="sheet-title"
      ref={panelRef}
      onKeyDown={onKeyDown}
    >
      <div className="sheet-head">
        <h2 id="sheet-title">Réglages</h2>
        <button type="button" className="sheet-close" onClick={onClose} aria-label="Fermer les réglages">
          <kbd>esc</kbd>
        </button>
      </div>

      <section className="sheet-group" aria-labelledby="keep-title">
        <h3 id="keep-title">Garder les copies</h3>
        <div className="choices" role="radiogroup" aria-labelledby="keep-title" onKeyDown={onChoiceKey}>
          {retentionChoices.map((days) => (
            <button
              key={days}
              type="button"
              role="radio"
              aria-checked={days === retentionDays}
              tabIndex={days === retentionDays ? 0 : -1}
              data-days={days}
              className="choice"
              onClick={() => choose(days)}
            >
              {duration(days)}
            </button>
          ))}
        </div>
        <p className="sheet-note">
          Une copie inutilisée pendant {duration(retentionDays)} s'efface toute seule, même si Abajoue
          ne quitte jamais la barre des menus. Au plus 200 copies en réserve.
        </p>
      </section>

      <section className="sheet-group" aria-labelledby="larder-title">
        <h3 id="larder-title">Dans les joues</h3>
        <dl className="larder">
          <div>
            <dt>{stats.texts > 1 ? "textes" : "texte"}</dt>
            <dd>{stats.texts}</dd>
          </div>
          <div>
            <dt>{stats.images > 1 ? "captures" : "capture"}</dt>
            <dd>{stats.images}</dd>
          </div>
          <div>
            <dt>sur le disque</dt>
            <dd>{formatBytes(stats.diskBytes)}</dd>
          </div>
        </dl>

        {asking ? (
          <div className="confirm" role="alert">
            <p>
              <strong>Tout effacer ?</strong>{" "}
              {total > 1 ? `Les ${total} copies s'en vont` : "La copie s'en va"} pour de bon. Ce qui est
              dans le presse-papier en ce moment ne bouge pas.
            </p>
            <div className="confirm-actions">
              <button type="button" className="btn" data-autofocus onClick={() => setConfirming(false)}>
                Annuler
              </button>
              <button type="button" className="btn btn-danger" disabled={busy} onClick={clear}>
                Tout effacer
              </button>
            </div>
          </div>
        ) : (
          <button
            type="button"
            className="btn btn-quiet-danger"
            disabled={total === 0}
            onClick={() => setConfirming(true)}
          >
            {total === 0 ? "Rien à effacer" : "Vider l'historique…"}
          </button>
        )}
      </section>

      <p className="sheet-foot">
        Abajoue {settings.version}
        {settings.build && ` · build ${settings.build}`}
      </p>
    </section>
  );
}
