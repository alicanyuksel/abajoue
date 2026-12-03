import { isTauri } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { type ReactNode, useState } from "react";

import type { UpdateState } from "../lib/updates";

type Props = {
  state: UpdateState | null;
  /** The settings sheet covers the banner: it must not be reachable behind it. */
  inert: boolean;
  /** Downloads, installs and restarts. */
  onInstall: () => void;
  /** Opens the Accessibility list in System Settings. */
  onOpenAccessibility: () => void;
  /**
   * Called after a click: the button may be gone by now, and typing has to
   * go back where it belongs (the search field, or the lock screen's button).
   */
  onActed: () => void;
};

/** Opens a page of the release in the browser (the `opener:default` permission allows web links). */
function openNotes(url: string) {
  if (!isTauri()) {
    // In a browser (`pnpm dev`), where there is no opener.
    window.open(url, "_blank", "noopener");
    return;
  }
  openUrl(url).catch(() => {});
}

/**
 * Under the title bar, in the history and on the lock screen alike: nothing
 * in it is secret. It tells that a newer version exists, follows its
 * download, and, once an update was installed, reminds that the Accessibility
 * permission has to be granted again.
 *
 * The buttons are plain buttons and the global key handler in App does not
 * let Tab reach them while the history is open: they are for the mouse, and
 * the same actions exist in the settings and the menu bar menu.
 */
export function UpdateBanner({ state, inert, onInstall, onOpenAccessibility, onActed }: Props) {
  /** What the user closed, until the app restarts: `available:0.5.0`, `reauthorize`... */
  const [dismissed, setDismissed] = useState<ReadonlySet<string>>(new Set());

  if (!state) return null;
  const { status } = state;

  const acted = (action: () => void) => () => {
    action();
    onActed();
  };
  const dismiss = (key: string) =>
    acted(() => setDismissed((before) => new Set(before).add(key)));

  const closeButton = (key: string) => (
    <button
      type="button"
      className="update-dismiss"
      aria-label="Masquer"
      title="Masquer"
      onClick={dismiss(key)}
    >
      <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
        <path d="M2 2l6 6M8 2l-6 6" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
      </svg>
    </button>
  );

  const install = (label: string) => (
    <button type="button" className="btn btn-small btn-primary" onClick={acted(onInstall)}>
      {label}
    </button>
  );

  /** "stacked": a text too long to share its line with the button, which goes below it. */
  const banner = (children: ReactNode, modifier?: "failed" | "stacked") => (
    <section
      className={modifier ? `update-banner update-banner-${modifier}` : "update-banner"}
      aria-label="Mise à jour"
      role="status"
      inert={inert}
    >
      {children}
    </section>
  );

  if (status.state === "available") {
    const key = `available:${status.version}`;
    if (!dismissed.has(key)) {
      return banner(
        <>
          <p className="update-text">
            <strong>Abajoue {status.version}</strong> est disponible.{" "}
            <button type="button" className="update-link" onClick={acted(() => openNotes(status.notesUrl))}>
              Nouveautés
            </button>
          </p>
          <div className="update-actions">{install("Installer et redémarrer")}</div>
          {closeButton(key)}
        </>,
      );
    }
  }

  if (status.state === "downloading") {
    const { percent } = status;
    return banner(
      <>
        <p className="update-text">Téléchargement de la version {status.version}…</p>
        {percent !== null && (
          <span className="update-percent" aria-hidden="true">
            {percent} %
          </span>
        )}
        <div
          className={percent === null ? "update-progress update-progress-unknown" : "update-progress"}
          role="progressbar"
          aria-label="Téléchargement"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent ?? undefined}
        >
          <span style={percent === null ? undefined : { width: `${percent}%` }} />
        </div>
      </>,
    );
  }

  if (status.state === "restarting") {
    return banner(<p className="update-text">Installation… Abajoue redémarre.</p>);
  }

  if (status.state === "failed" && status.version !== null) {
    const key = `failed:${status.version}`;
    if (!dismissed.has(key)) {
      return banner(
        <>
          <p className="update-text">La mise à jour vers {status.version} a échoué.</p>
          <div className="update-actions">{install("Réessayer")}</div>
          {closeButton(key)}
        </>,
        "failed",
      );
    }
  }

  if (state.reauthorizePaste && !dismissed.has("reauthorize")) {
    return banner(
      <>
        <p className="update-text">
          Abajoue est passé à la version {state.current}. Pour que <kbd>↵</kbd> colle de nouveau,
          retirer Abajoue de la liste Accessibilité puis l'y remettre.
        </p>
        <div className="update-actions">
          <button type="button" className="btn btn-small btn-primary" onClick={acted(onOpenAccessibility)}>
            Ouvrir Accessibilité
          </button>
        </div>
        {closeButton("reauthorize")}
      </>,
      "stacked",
    );
  }

  return null;
}
