import { type KeyboardEvent, useCallback, useEffect, useRef, useState } from "react";

import { useNow } from "../hooks/useNow";
import { clipboard } from "../lib/clipboard";
import { formatBytes, relativeTime } from "../lib/format";
import type { ClipEntry, IgnoredApp, LockAfter, Settings } from "../lib/types";
import type { UpdateState } from "../lib/updates";

type Props = {
  /** Open straight on "clear the history?" (from the menu bar menu). */
  confirmClear: boolean;
  /** The history: when it changes, the numbers are fetched again. */
  entries: ClipEntry[];
  /** Which version runs and what is known about a newer one; null until Rust has answered. */
  update: UpdateState | null;
  onCheckUpdate: () => void;
  onInstallUpdate: () => void;
  onClose: () => void;
  onCleared: () => void;
  onError: (message: string) => void;
};

const DURATIONS: Record<number, string> = { 1: "1 jour", 3: "3 jours", 7: "1 semaine" };
const duration = (days: number) => DURATIONS[days] ?? `${days} jours`;

const LOCK_LABELS: Record<LockAfter, string> = {
  always: "À chaque ouverture",
  "5min": "5 min",
  "10min": "10 min",
  "15min": "15 min",
};

/** What the choice means, under the label of the row. */
function lockNote(after: LockAfter): string {
  if (after === "always") return "Touch ID est demandé à chaque ouverture de l'historique.";
  // "10min" → 10
  return `Après Touch ID, l'historique reste ouvert ${parseInt(after, 10)} minutes, puis se reverrouille avec l'écran ou à la mise en veille.`;
}

/** What the "Mises à jour" row says about where the update stands. */
function updateLine(state: UpdateState, now: number): string {
  const { status } = state;
  switch (status.state) {
    case "disabled":
      return "Désactivées dans une version de développement.";
    case "idle":
      return status.checkedAt === null
        ? "Pas encore vérifié."
        : `À jour · vérifié ${relativeTime(status.checkedAt, now, true)}`;
    case "checking":
      return "Recherche…";
    case "available":
      return `La version ${status.version} est disponible.`;
    case "downloading": {
      const percent = status.percent === null ? "" : ` ${status.percent} %`;
      return `Téléchargement de la version ${status.version}…${percent}`;
    }
    case "restarting":
      return "Installation… Abajoue redémarre.";
    case "failed":
      return status.message;
  }
}

/** The version a click on "Installer" would install, when one is known. */
function installable(state: UpdateState): string | null {
  const { status } = state;
  return status.state === "available" || status.state === "failed" ? status.version : null;
}

/**
 * Settings, over the history, as a compact list of rows (label and note on the
 * left, control on the right): how long copies are kept, when Touch ID is
 * asked, which apps are never listened to, what the history weighs, where the
 * updates stand, and a way to empty it (after a confirmation).
 */
export function SettingsPanel({
  confirmClear,
  entries,
  update,
  onCheckUpdate,
  onInstallUpdate,
  onClose,
  onCleared,
  onError,
}: Props) {
  const [settings, setSettings] = useState<Settings | null>(null);
  /** Running apps that could be ignored, for the "Ajouter une app…" list. */
  const [running, setRunning] = useState<IgnoredApp[]>([]);
  const [confirming, setConfirming] = useState(confirmClear);
  const [busy, setBusy] = useState(false);
  const now = useNow(30_000);
  const panelRef = useRef<HTMLElement>(null);
  const pickerRef = useRef<HTMLSelectElement>(null);
  const retentionRef = useRef<HTMLSelectElement>(null);
  /** An add or a remove is under way: a second one waits for it. */
  const editing = useRef(false);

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

  // Apps launched since the sheet opened are not listed: close and open it again.
  const loadRunning = useCallback(() => {
    clipboard
      .runningApps()
      .then(setRunning)
      .catch((err: unknown) => onError(String(err)));
  }, [onError]);
  useEffect(loadRunning, [loadRunning]);

  const total = settings ? settings.stats.texts + settings.stats.images : 0;
  const asking = confirming && total > 0;

  // The safe choice gets the focus: "Annuler" when asking, else the retention list.
  const loaded = settings !== null;
  useEffect(() => {
    if (!loaded) return;
    const target = asking
      ? panelRef.current?.querySelector<HTMLElement>("[data-autofocus]")
      : retentionRef.current;
    target?.focus();
  }, [loaded, asking]);

  if (!settings) return <section className="sheet" aria-busy="true" />;

  const { retentionDays, retentionChoices, lockAfter, lockChoices, stats, ignoredApps } = settings;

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

  const chooseLock = (after: LockAfter) => {
    if (after === lockAfter) return;
    setSettings({ ...settings, lockAfter: after });
    clipboard
      .setLockAfter(after)
      .then(setSettings)
      .catch((err: unknown) => {
        onError(String(err));
        clipboard.getSettings().then(setSettings, () => {});
      });
  };

  /** Changes the ignored apps, then updates what depends on them. */
  const editIgnored = (change: () => Promise<Settings>, afterwards: () => void) => {
    if (editing.current) return;
    editing.current = true;
    change()
      .then((next) => {
        setSettings(next);
        loadRunning();
        // Once the list is drawn again: the focused chip is gone by now.
        window.requestAnimationFrame(afterwards);
      })
      .catch((err: unknown) => onError(String(err)))
      .finally(() => {
        editing.current = false;
      });
  };

  const addApp = (bundleId: string) => {
    const app = running.find((candidate) => candidate.bundleId === bundleId);
    if (!app) return;
    editIgnored(
      () => clipboard.ignoreApp(app.bundleId, app.name),
      () => pickerRef.current?.focus(),
    );
  };

  const removeApp = (app: IgnoredApp, index: number) =>
    editIgnored(
      () => clipboard.unignoreApp(app.bundleId),
      () => {
        // Focus stays in the list, on the chip that took the place of the removed one.
        const buttons = panelRef.current?.querySelectorAll<HTMLElement>("[data-unignore]");
        const next = buttons?.[Math.min(index, buttons.length - 1)];
        (next ?? pickerRef.current)?.focus();
      },
    );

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
        <h2 id="sheet-title" className="sheet-title">
          Réglages
        </h2>
        <button type="button" className="sheet-close" onClick={onClose} aria-label="Retour à l'historique">
          <span>Retour</span>
          <kbd aria-hidden="true">esc</kbd>
        </button>
      </div>

      <div className="settings">
        <div className="setting">
          <div className="setting-text">
            <label className="setting-label" htmlFor="setting-retention">
              Conservation
            </label>
            <p className="setting-note" id="setting-retention-note">
              Une copie inutilisée pendant {duration(retentionDays)} s'efface toute seule. 200 copies au plus.
            </p>
          </div>
          <select
            id="setting-retention"
            className="setting-control"
            ref={retentionRef}
            aria-describedby="setting-retention-note"
            value={retentionDays}
            onChange={(event) => choose(Number(event.target.value))}
          >
            {retentionChoices.map((days) => (
              <option key={days} value={days}>
                {duration(days)}
              </option>
            ))}
          </select>
        </div>

        <div className="setting">
          <div className="setting-text">
            <label className="setting-label" htmlFor="setting-lock">
              Verrouillage
            </label>
            <p className="setting-note" id="setting-lock-note">
              {lockNote(lockAfter)}
            </p>
          </div>
          <select
            id="setting-lock"
            className="setting-control"
            aria-describedby="setting-lock-note"
            value={lockAfter}
            onChange={(event) => {
              const after = lockChoices.find((choice) => choice === event.target.value);
              if (after) chooseLock(after);
            }}
          >
            {lockChoices.map((after) => (
              <option key={after} value={after}>
                {LOCK_LABELS[after]}
              </option>
            ))}
          </select>
          <p className="setting-note setting-extra">
            Verrouillé, Abajoue garde quand même les nouvelles copies, chiffrées sur le disque : la clé reste
            dans la puce Secure Enclave du Mac et ne s'ouvre qu'avec Touch ID (ou le mot de passe du Mac).
          </p>
        </div>

        <div className="setting" role="group" aria-labelledby="setting-ignored-label">
          <div className="setting-text">
            <span className="setting-label" id="setting-ignored-label">
              Applications ignorées
            </span>
            <p className="setting-note">Rien de ce qui est copié depuis ces apps n'est gardé.</p>
          </div>
          <select
            ref={pickerRef}
            className="setting-control"
            aria-label="Ajouter une app à ignorer"
            value=""
            disabled={running.length === 0}
            onChange={(event) => addApp(event.target.value)}
          >
            <option value="">{running.length > 0 ? "Ajouter une app…" : "Aucune autre app ouverte"}</option>
            {running.map((app) => (
              <option key={app.bundleId} value={app.bundleId}>
                {app.name}
              </option>
            ))}
          </select>
          <div className="setting-extra">
            {ignoredApps.length > 0 ? (
              <ul className="chips" aria-labelledby="setting-ignored-label">
                {ignoredApps.map((app, index) => (
                  <li key={app.bundleId} className="chip" title={app.bundleId}>
                    <span>{app.name}</span>
                    <button
                      type="button"
                      className="chip-remove"
                      data-unignore
                      aria-label={`Ne plus ignorer ${app.name}`}
                      onClick={() => removeApp(app, index)}
                    >
                      <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                        <path d="M2 2l6 6M8 2l-6 6" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
                      </svg>
                    </button>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="setting-note">Aucune app ignorée pour l'instant.</p>
            )}
            <p className="setting-note">
              Les clés d'API, jetons et clés privées reconnus ne sont jamais gardés. Ajouter une app efface
              aussi ce qu'elle a déjà copié.
            </p>
          </div>
        </div>

        <div className="setting">
          <div className="setting-text">
            <span className="setting-label">Stockage local</span>
            <p className="setting-note">
              {stats.texts} {stats.texts > 1 ? "textes" : "texte"} · {stats.images}{" "}
              {stats.images > 1 ? "captures" : "capture"}
            </p>
          </div>
          <span className="setting-value">{formatBytes(stats.diskBytes)}</span>
        </div>

        {update && (
          <div className="setting">
            <div className="setting-text">
              <span className="setting-label">Mises à jour</span>
              <p
                className={update.status.state === "failed" ? "setting-note setting-note-failed" : "setting-note"}
                aria-live="polite"
              >
                {updateLine(update, now)}
              </p>
            </div>
            <UpdateButton state={update} onCheck={onCheckUpdate} onInstall={onInstallUpdate} />
            <p className="setting-note setting-extra">
              Vérifié toutes les 6 heures sur GitHub. Rien ne s'installe sans un clic, et chaque mise à jour
              est vérifiée par sa signature avant d'être installée.
            </p>
          </div>
        )}

        <div className="setting">
          <div className="setting-text">
            <span className="setting-label">Historique</span>
            <p className="setting-note">Efface toutes les copies gardées.</p>
          </div>
          {asking ? (
            <div className="confirm" role="alert">
              <p>
                <strong>Tout effacer ?</strong>{" "}
                {total > 1 ? `Les ${total} copies s'en vont` : "La copie s'en va"} pour de bon. Ce qui est
                dans le presse-papier en ce moment ne bouge pas.
              </p>
              <div className="confirm-actions">
                <button type="button" className="btn btn-small" data-autofocus onClick={() => setConfirming(false)}>
                  Annuler
                </button>
                <button type="button" className="btn btn-small btn-danger" disabled={busy} onClick={clear}>
                  Tout effacer
                </button>
              </div>
            </div>
          ) : (
            <button
              type="button"
              className="btn btn-quiet-danger setting-control"
              aria-label={total === 0 ? undefined : "Vider l'historique"}
              disabled={total === 0}
              onClick={() => setConfirming(true)}
            >
              {total === 0 ? "Rien à effacer" : "Vider…"}
            </button>
          )}
        </div>
      </div>

      <p className="sheet-foot">
        Abajoue {settings.version}
        {settings.build && ` · build ${settings.build}`}
      </p>
    </section>
  );
}

/** One button: install what is known, or look for something (nothing while an install runs). */
function UpdateButton({
  state,
  onCheck,
  onInstall,
}: {
  state: UpdateState;
  onCheck: () => void;
  onInstall: () => void;
}) {
  const { status } = state;
  const version = installable(state);
  if (version !== null) {
    return (
      <button type="button" className="btn btn-primary setting-control" onClick={onInstall}>
        Installer la {version} et redémarrer
      </button>
    );
  }
  if (status.state === "downloading" || status.state === "restarting") return null;
  return (
    <button
      type="button"
      className="btn setting-control"
      // Nothing to look for in a development build.
      disabled={status.state === "checking" || status.state === "disabled"}
      onClick={onCheck}
    >
      Rechercher maintenant
    </button>
  );
}
