import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/** Same name as `CHANGED_EVENT` in src-tauri/src/updater.rs. */
const CHANGED_EVENT = "update:changed";

/** Mirrors `Status` in src-tauri/src/updater.rs. */
export type UpdateStatus =
  /** A development build: the network is never used. */
  | { state: "disabled" }
  /** No newer version is known. `checkedAt` ends the last successful check (ms since the Unix epoch). */
  | { state: "idle"; checkedAt: number | null }
  /** A check the user asked for is under way. */
  | { state: "checking" }
  /** A newer version waits for a click. */
  | { state: "available"; version: string; notesUrl: string }
  /** `percent` is null when the size of the download is unknown. */
  | { state: "downloading"; version: string; percent: number | null }
  /** Installed: the app is about to start again. */
  | { state: "restarting"; version: string }
  /** `version` is null for a check that failed, and set for an install that can be retried. */
  | { state: "failed"; message: string; version: string | null };

/** Mirrors `UpdateState` in src-tauri/src/updater.rs. */
export type UpdateState = {
  /** The version that is running. */
  current: string;
  status: UpdateStatus;
  /**
   * Just updated, and macOS no longer lets this build paste: Abajoue has to be
   * removed from the Accessibility list and added again. The permission follows
   * the app's signature and releases share one certificate, so this shows once:
   * when coming from a version signed ad hoc (0.5.0 or older), or if the
   * certificate changes.
   */
  reauthorizePaste: boolean;
};

export interface UpdatesApi {
  updateState(): Promise<UpdateState>;
  /** Looks now. Resolves once the check is over, with the state afterwards. */
  checkForUpdate(): Promise<UpdateState>;
  /**
   * Downloads, installs and restarts the app. Only returns, rejected with a
   * message for the user, when that did not work: `onUpdateChanged` then
   * says `failed`.
   */
  installUpdate(): Promise<void>;
  /** Opens the Accessibility list in System Settings. */
  openAccessibilitySettings(): Promise<void>;
  /** Called on every change, with the whole state. */
  onUpdateChanged(handler: (state: UpdateState) => void): Promise<() => void>;
}

const tauriUpdates: UpdatesApi = {
  updateState: () => invoke<UpdateState>("update_state"),
  checkForUpdate: () => invoke<UpdateState>("check_for_update"),
  installUpdate: () => invoke<void>("install_update"),
  openAccessibilitySettings: () => invoke<void>("open_accessibility_settings"),
  onUpdateChanged: (handler) => listen<UpdateState>(CHANGED_EVENT, (event) => handler(event.payload)),
};

// ---------- Demo, for `pnpm dev` in a browser ----------

const sleep = (ms: number) => new Promise((resolve) => window.setTimeout(resolve, ms));

const demoListeners = new Set<(state: UpdateState) => void>();
let demoState: UpdateState = {
  current: "0.4.0",
  status: {
    state: "available",
    version: "0.5.0",
    notesUrl: "https://github.com/alicanyuksel/abajoue/releases/tag/v0.5.0",
  },
  reauthorizePaste: false,
};
let demoBusy = false;

function setDemoState(next: Partial<UpdateState>) {
  demoState = { ...demoState, ...next };
  demoListeners.forEach((listener) => listener(demoState));
}

/** The states the banner and the settings can show, to try from the browser console. */
const DEMO_STATUSES = {
  idle: { state: "idle", checkedAt: Date.now() - 2 * 60 * 60_000 },
  checking: { state: "checking" },
  available: demoState.status,
  downloading: { state: "downloading", version: "0.5.0", percent: 42 },
  downloadingUnknownSize: { state: "downloading", version: "0.5.0", percent: null },
  restarting: { state: "restarting", version: "0.5.0" },
  failedInstall: {
    state: "failed",
    message: "La mise à jour n'a pas pu être téléchargée ou installée.",
    version: "0.5.0",
  },
  failedCheck: { state: "failed", message: "La recherche de mise à jour a échoué.", version: null },
  disabled: { state: "disabled" },
} satisfies Record<string, UpdateStatus>;

declare global {
  interface Window {
    /**
     * Demo only: shows one of the update states, from the browser console.
     * `abajoueUpdate("downloading")`, or `abajoueUpdate("reauthorize")` for the
     * reminder after an update.
     */
    abajoueUpdate?: (name: keyof typeof DEMO_STATUSES | "reauthorize") => void;
  }
}

function installDemoHelper() {
  window.abajoueUpdate = (name) => {
    if (name === "reauthorize") {
      setDemoState({ status: DEMO_STATUSES.idle, reauthorizePaste: true });
    } else {
      setDemoState({ status: DEMO_STATUSES[name], reauthorizePaste: false });
    }
  };
}

const mockUpdates: UpdatesApi = {
  async updateState() {
    return demoState;
  },
  async checkForUpdate() {
    if (demoBusy || demoState.status.state === "disabled") return demoState;
    demoBusy = true;
    try {
      if (demoState.status.state === "idle" || demoState.status.state === "failed") {
        setDemoState({ status: { state: "checking" } });
      }
      await sleep(900);
      if (demoState.status.state === "checking") {
        setDemoState({ status: { state: "idle", checkedAt: Date.now() } });
      }
      return demoState;
    } finally {
      demoBusy = false;
    }
  },
  async installUpdate() {
    const { status } = demoState;
    // Like Rust: only a version that is known can be installed, and one thing at a time.
    const version = status.state === "available" || status.state === "failed" ? status.version : null;
    if (demoBusy || !version) throw "Il n'y a pas de mise à jour à installer.";
    demoBusy = true;
    for (let percent = 0; percent <= 100; percent += 5) {
      setDemoState({ status: { state: "downloading", version, percent } });
      await sleep(120);
    }
    setDemoState({ status: { state: "restarting", version } });
    await sleep(1800);
    // The "restart": the new version runs, and has nothing newer to offer.
    demoBusy = false;
    setDemoState({ current: version, status: { state: "idle", checkedAt: Date.now() } });
  },
  async openAccessibilitySettings() {
    console.info("Demo: the Accessibility list in System Settings would open here.");
  },
  async onUpdateChanged(handler) {
    demoListeners.add(handler);
    installDemoHelper();
    return () => {
      demoListeners.delete(handler);
    };
  },
};

/**
 * Outside Tauri, i.e. the Vite dev server opened in a browser, a demo that
 * reports 0.5.0 as available stands in, so the banner can be worked on.
 */
export const updates: UpdatesApi = isTauri() || !import.meta.env.DEV ? tauriUpdates : mockUpdates;
