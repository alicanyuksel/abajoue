import { type KeyboardEvent, useCallback, useEffect, useRef, useState } from "react";

import { useNow } from "../hooks/useNow";
import { clipboard } from "../lib/clipboard";
import { formatBytes, relativeTime } from "../lib/format";
import type { ClipEntry, IgnoredApp, LockAfter, Settings } from "../lib/types";
import type { UpdateState } from "../lib/updates";
import { ChoiceGroup } from "./ChoiceGroup";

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

/** What the choice means, under the choices. */
function lockNote(after: LockAfter): string {
  const kept = "Les nouvelles copies sont gardées quand même, chiffrées.";
  if (after === "always") {
    return `Touch ID est demandé à chaque ouverture de l'historique. ${kept}`;
  }
  // "10min" → 10
  return `Après Touch ID, l'historique reste ouvert ${parseInt(after, 10)} minutes. Il se reverrouille dès que l'écran se verrouille ou que le Mac se met en veille. ${kept}`;
}

/** What the "Mises à jour" group says about where the update stands. */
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
 * Settings, over the history: how long copies are kept, which apps are never
 * listened to, what the history weighs, a way to empty it (after a
 * confirmation), and where the updates stand.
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

  // The safe choice gets the focus: "Annuler" when asking, else the current duration.
  const loaded = settings !== null;
  useEffect(() => {
    if (!loaded) return;
    const selector = asking ? "[data-autofocus]" : '[role="radio"][aria-checked="true"]';
    panelRef.current?.querySelector<HTMLElement>(selector)?.focus();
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
        <h2 id="sheet-title">Réglages</h2>
        <button type="button" className="sheet-close" onClick={onClose} aria-label="Fermer les réglages">
          <kbd>esc</kbd>
        </button>
      </div>

      <section className="sheet-group" aria-labelledby="keep-title">
        <h3 id="keep-title">Garder les copies</h3>
        <ChoiceGroup
          labelledBy="keep-title"
          choices={retentionChoices}
          value={retentionDays}
          label={duration}
          onChoose={choose}
        />
        <p className="sheet-note">
          Une copie inutilisée pendant {duration(retentionDays)} s'efface toute seule, même si Abajoue
          ne quitte jamais la barre des menus. Au plus 200 copies en réserve.
        </p>
      </section>

      <section className="sheet-group" aria-labelledby="lock-title">
        <h3 id="lock-title">Touch ID</h3>
        <ChoiceGroup
          labelledBy="lock-title"
          className="choices-lock"
          choices={lockChoices}
          value={lockAfter}
          label={(after) => LOCK_LABELS[after]}
          onChoose={chooseLock}
        />
        <p className="sheet-note">{lockNote(lockAfter)}</p>
        <p className="sheet-note">
          Sur le disque, l'historique est chiffré : la clé reste dans la puce Secure Enclave du Mac et ne
          s'ouvre qu'avec Touch ID (ou le mot de passe du Mac). Copier les fichiers ne donne rien.
        </p>
      </section>

      <section className="sheet-group" aria-labelledby="ignored-title">
        <h3 id="ignored-title">Apps ignorées</h3>
        <p className="sheet-note sheet-note-lead">
          Rien de ce qui est copié depuis ces apps n'est gardé. Les clés d'API, jetons et clés privées
          reconnus ne le sont jamais non plus.
        </p>

        {ignoredApps.length > 0 ? (
          <ul className="chips" aria-labelledby="ignored-title">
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
          <p className="sheet-note sheet-note-lead">Aucune app ignorée pour l'instant.</p>
        )}

        <div className="picker">
          <select
            ref={pickerRef}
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
        </div>
        <p className="sheet-note">Ajouter une app efface aussi ce qu'elle a déjà copié.</p>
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

      {update && (
        <section className="sheet-group" aria-labelledby="updates-title">
          <h3 id="updates-title">Mises à jour</h3>
          <p
            className={update.status.state === "failed" ? "update-line update-line-failed" : "update-line"}
            aria-live="polite"
          >
            {updateLine(update, now)}
          </p>
          <UpdateButton state={update} onCheck={onCheckUpdate} onInstall={onInstallUpdate} />
          <p className="sheet-note">
            Abajoue regarde toutes les 6 heures sur GitHub si une nouvelle version existe. Rien ne
            s'installe sans un clic, et chaque mise à jour est vérifiée par sa signature avant d'être
            installée.
          </p>
        </section>
      )}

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
      <button type="button" className="btn btn-primary" onClick={onInstall}>
        Installer la {version} et redémarrer
      </button>
    );
  }
  if (status.state === "downloading" || status.state === "restarting") return null;
  return (
    <button
      type="button"
      className="btn"
      // Nothing to look for in a development build.
      disabled={status.state === "checking" || status.state === "disabled"}
      onClick={onCheck}
    >
      Rechercher maintenant
    </button>
  );
}
