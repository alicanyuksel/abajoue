import {
  type ClipboardApi,
  type ClipEntry,
  type IgnoredApp,
  type ImageEntry,
  KEY_LOST_ERROR,
  LOCKED_ERROR,
  type LockAfter,
  type LockStatus,
  type Settings,
  type TextEntry,
} from "./types";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;

let lastId = 0;
const listeners = new Set<(entry: ClipEntry) => void>();
const changeListeners = new Set<() => void>();
let retentionDays = 7;

/** The defaults of `DEFAULT_IGNORED_APPS` in src-tauri/src/clipboard/history.rs. */
let ignoredApps: IgnoredApp[] = [
  { bundleId: "com.nordsec.nordpass", name: "NordPass" },
  { bundleId: "com.apple.Passwords", name: "Mots de passe" },
  { bundleId: "com.apple.keychainaccess", name: "Trousseaux d'accès" },
  { bundleId: "com.1password.1password", name: "1Password" },
  { bundleId: "com.agilebits.onepassword7", name: "1Password 7" },
  { bundleId: "com.bitwarden.desktop", name: "Bitwarden" },
  { bundleId: "org.keepassxc.keepassxc", name: "KeePassXC" },
  { bundleId: "me.proton.pass.electron", name: "Proton Pass" },
  { bundleId: "in.sinew.Enpass-Desktop", name: "Enpass" },
];

/** Apps "running" in the demo: the ones in the demo history, and a few more. */
const demoApps: IgnoredApp[] = [
  { bundleId: "company.thebrowser.Browser", name: "Arc" },
  { bundleId: "com.apple.Terminal", name: "Terminal" },
  { bundleId: "com.apple.mail", name: "Mail" },
  { bundleId: "com.microsoft.VSCode", name: "Visual Studio Code" },
  { bundleId: "com.figma.Desktop", name: "Figma" },
  { bundleId: "com.apple.Safari", name: "Safari" },
  { bundleId: "com.apple.Notes", name: "Notes" },
  { bundleId: "com.tinyspeck.slackmacgap", name: "Slack" },
  { bundleId: "com.nordsec.nordpass", name: "NordPass" },
];

const byName = (a: IgnoredApp, b: IgnoredApp) => a.name.localeCompare(b.name, "fr");

// The Touch ID lock, simulated: like the real app, the demo starts locked.
const LOCK_CHOICES: LockAfter[] = ["always", "5min", "10min", "15min"];
const lockListeners = new Set<(status: LockStatus) => void>();
let lockAfter: LockAfter = "10min";
let lockedNow = true;
let authenticating = false;
/** The last unlock found the key unusable: starting over is offered. */
let keyLost = false;

const isLocked = () => lockedNow;

function setLocked(next: boolean) {
  const before = isLocked();
  lockedNow = next;
  if (isLocked() !== before) lockListeners.forEach((listener) => listener({ locked: isLocked() }));
}

/** The pictures of the demo, by entry id: the real app serves them decrypted from Rust. */
const pictures = new Map<number, string>();

/** Like the Rust commands: nothing about the history or the settings while locked. */
function requireUnlocked() {
  if (isLocked()) throw LOCKED_ERROR;
}

const sleep = (ms: number) => new Promise((resolve) => window.setTimeout(resolve, ms));

function text(value: string, sourceApp: string, sourceBundleId: string, ago: number): TextEntry {
  lastId += 1;
  return {
    id: lastId,
    kind: "text",
    text: value,
    sourceApp,
    sourceBundleId,
    capturedAt: Date.now() - ago,
  };
}

type ShotLayout = "doc" | "chart" | "chat";

function shot(
  width: number,
  height: number,
  hue: number,
  layout: ShotLayout,
  sourceApp: string,
  sourceBundleId: string,
  ago: number,
): ImageEntry {
  lastId += 1;
  pictures.set(lastId, fakeScreenshot(width, height, hue, layout));
  return {
    id: lastId,
    kind: "image",
    width,
    height,
    bytes: Math.round(width * height * 0.9),
    sourceApp,
    sourceBundleId,
    capturedAt: Date.now() - ago,
  };
}

/** A small drawn "screenshot" so the image grid has something to show. */
function fakeScreenshot(w: number, h: number, hue: number, layout: ShotLayout): string {
  const bar = Math.round(h * 0.09);
  const pad = Math.round(w * 0.06);
  const body = h - bar;
  const block = (x: number, y: number, bw: number, bh: number, fill: string, r = 6) =>
    `<rect x="${x}" y="${y}" width="${bw}" height="${bh}" rx="${r}" fill="${fill}"/>`;

  let content = "";
  if (layout === "doc") {
    content += block(pad, bar + pad, w * 0.45, body * 0.09, `hsl(${hue} 30% 25%)`);
    for (let i = 0; i < 6; i += 1) {
      const width = w - pad * 2 - (i % 3) * w * 0.12;
      content += block(pad, bar + pad * 2.4 + i * body * 0.1, width, body * 0.04, `hsl(${hue} 15% 82%)`, 3);
    }
  } else if (layout === "chart") {
    const bars = [0.35, 0.6, 0.45, 0.8, 0.55, 0.9, 0.7];
    const slot = (w - pad * 2) / bars.length;
    bars.forEach((v, i) => {
      const bh = (body - pad * 2) * v;
      content += block(pad + i * slot + slot * 0.18, h - pad - bh, slot * 0.64, bh, `hsl(${hue} 70% ${45 + i * 4}%)`, 4);
    });
  } else {
    const bubbles = [
      [pad, 0.55, 0.12],
      [w * 0.38, 0.5, 0.3],
      [pad, 0.62, 0.48],
      [w * 0.3, 0.6, 0.66],
    ] as const;
    bubbles.forEach(([x, bw, y], i) => {
      const fill = i % 2 ? `hsl(${hue} 70% 55%)` : `hsl(${hue} 20% 88%)`;
      content += block(x, bar + body * y, w * bw, body * 0.13, fill, 14);
    });
  }

  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}">
    <rect width="${w}" height="${h}" rx="10" fill="hsl(${hue} 25% 97%)"/>
    <rect width="${w}" height="${bar}" rx="10" fill="hsl(${hue} 15% 90%)"/>
    <rect y="${bar - 10}" width="${w}" height="10" fill="hsl(${hue} 15% 90%)"/>
    <circle cx="${bar * 0.6}" cy="${bar / 2}" r="${bar * 0.16}" fill="#ff5f57"/>
    <circle cx="${bar * 1.1}" cy="${bar / 2}" r="${bar * 0.16}" fill="#febc2e"/>
    <circle cx="${bar * 1.6}" cy="${bar / 2}" r="${bar * 0.16}" fill="#28c840"/>
    ${content}
  </svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

let entries: ClipEntry[] = [
  text("https://tauri.app/develop/calling-rust/", "Arc", "company.thebrowser.Browser", 20_000),
  text("pnpm tauri dev", "Terminal", "com.apple.Terminal", 3 * MINUTE),
  shot(1440, 900, 24, "doc", "Capture d'écran", "com.apple.screencaptureui", 6 * MINUTE),
  text(
    "Réunion déplacée à jeudi 14h, salle Bergson. Pense à reprendre le compte-rendu de la dernière fois et les chiffres du panel.",
    "Mail",
    "com.apple.mail",
    12 * MINUTE,
  ),
  text(
    `fn classify(types: &[&str]) -> Decision {
    if types.contains(&OWN_COPY) {
        return Decision::Ignore(IgnoreReason::OwnCopy);
    }
    Decision::Text
}`,
    "Visual Studio Code",
    "com.microsoft.VSCode",
    34 * MINUTE,
  ),
  shot(1200, 760, 210, "chart", "Figma", "com.figma.Desktop", 50 * MINUTE),
  text("12 rue des Écoles, 75005 Paris", "Plans", "com.apple.Maps", 1.5 * HOUR),
  shot(900, 1100, 150, "chat", "Capture d'écran", "com.apple.screencaptureui", 2 * HOUR),
  text('{ "id": 42, "kind": "text", "sourceApp": "Notes" }', "Safari", "com.apple.Safari", 3 * HOUR),
  text(
    `git commit -m "feat: capture le texte et les images du presse-papier"`,
    "Terminal",
    "com.apple.Terminal",
    5 * HOUR,
  ),
  shot(1600, 1000, 330, "doc", "Aperçu", "com.apple.Preview", 26 * HOUR),
  text(
    "Les abajoues sont des poches extensibles situées dans les joues de certains rongeurs. Le hamster y transporte sa nourriture jusqu'à son terrier, où il la stocke pour l'hiver.",
    "Safari",
    "com.apple.Safari",
    30 * HOUR,
  ),
];

function emit(entry: ClipEntry) {
  listeners.forEach((listener) => listener(entry));
}

function settings(): Settings {
  const images = entries.filter((e): e is ImageEntry => e.kind === "image");
  const textBytes = entries.reduce((sum, e) => sum + (e.kind === "text" ? e.text.length * 2 : 0), 0);
  return {
    retentionDays,
    retentionChoices: [1, 3, 7],
    lockAfter,
    lockChoices: LOCK_CHOICES,
    stats: {
      texts: entries.length - images.length,
      images: images.length,
      diskBytes: 64 * 1024 + textBytes + images.reduce((sum, e) => sum + e.bytes, 0),
    },
    ignoredApps: [...ignoredApps].sort(byName),
    version: "démo",
    build: null,
  };
}

export const mockClipboard: ClipboardApi = {
  async getHistory() {
    requireUnlocked();
    return entries.map((entry) => ({ ...entry }));
  },
  async onCaptured(handler) {
    listeners.add(handler);
    installDemoHelper();
    return () => {
      listeners.delete(handler);
    };
  },
  async copyEntry(id, _paste) {
    requireUnlocked();
    const entry = entries.find((e) => e.id === id);
    if (!entry) throw new Error(`no clipboard entry #${id}`);
    const touched = { ...entry, capturedAt: Date.now() };
    entries = [touched, ...entries.filter((e) => e.id !== id)];
    emit(touched);
  },
  imageSrc: (entry) => pictures.get(entry.id) ?? "",
  // No app icons in a browser: the rows keep their tiles with the initial.
  iconSrc: () => null,
  async onChanged(handler) {
    changeListeners.add(handler);
    return () => {
      changeListeners.delete(handler);
    };
  },
  async getSettings() {
    requireUnlocked();
    return settings();
  },
  async setRetention(days) {
    requireUnlocked();
    retentionDays = days;
    const cutoff = Date.now() - days * 24 * HOUR;
    const before = entries.length;
    entries = entries.filter((e) => e.capturedAt >= cutoff);
    if (entries.length !== before) changeListeners.forEach((listener) => listener());
    return settings();
  },
  async setLockAfter(after) {
    requireUnlocked();
    if (!LOCK_CHOICES.includes(after)) throw `${after} is not a lock choice`;
    lockAfter = after;
    return settings();
  },
  async clearHistory() {
    requireUnlocked();
    entries = [];
    changeListeners.forEach((listener) => listener());
    return settings();
  },
  async ignoreApp(bundleId, name) {
    if (!ignoredApps.some((app) => app.bundleId === bundleId)) {
      ignoredApps = [...ignoredApps, { bundleId, name }];
    }
    // What the app already copied goes too, like the real thing.
    const before = entries.length;
    entries = entries.filter((e) => e.sourceBundleId !== bundleId);
    if (entries.length !== before) changeListeners.forEach((listener) => listener());
    return settings();
  },
  async unignoreApp(bundleId) {
    ignoredApps = ignoredApps.filter((app) => app.bundleId !== bundleId);
    return settings();
  },
  async runningApps() {
    const ignored = new Set(ignoredApps.map((app) => app.bundleId));
    return demoApps.filter((app) => !ignored.has(app.bundleId)).sort(byName);
  },
  async lockState() {
    return { locked: isLocked() };
  },
  async unlock() {
    if (!isLocked()) return { locked: false };
    // One prompt at a time, as in Rust.
    if (authenticating) return { locked: true };
    authenticating = true;
    try {
      await sleep(900);
      const outcome = window.abajoueAuth ?? "ok";
      if (outcome === "fail") throw "L'authentification a échoué.";
      if (outcome === "keyLost") {
        keyLost = true;
        throw KEY_LOST_ERROR;
      }
      if (outcome === "ok") {
        keyLost = false;
        setLocked(false);
      }
      return { locked: isLocked() };
    } finally {
      authenticating = false;
    }
  },
  async lockNow() {
    setLocked(true);
    return { locked: isLocked() };
  },
  async resetHistory() {
    // Like Rust: only once an unlock found the key unusable.
    if (!isLocked() || !keyLost) throw "L'historique n'a pas besoin d'être réinitialisé.";
    entries = [];
    keyLost = false;
    window.abajoueAuth = "ok";
    return { locked: isLocked() };
  },
  async onLockChanged(handler) {
    lockListeners.add(handler);
    installDemoHelper();
    return () => {
      lockListeners.delete(handler);
    };
  },
};

declare global {
  interface Window {
    /** Demo only: simulates a new copy, from the browser console. */
    abajoueCapture?: (value?: string) => void;
    /** Demo only: locks the history again (screen lock, sleep...). */
    abajoueLock?: () => void;
    /** Demo only: what the next Touch ID prompt does (default "ok"; "keyLost" offers starting over). */
    abajoueAuth?: "ok" | "cancel" | "fail" | "keyLost";
  }
}

function installDemoHelper() {
  window.abajoueCapture = (value = "Nouvelle copie de démo") => {
    const entry = text(value, "Notes", "com.apple.Notes", 0);
    entries = [entry, ...entries];
    // Locked, the copy is kept but not sent: the list is reloaded on unlock.
    if (!isLocked()) emit(entry);
  };
  window.abajoueLock = () => setLocked(true);
}
