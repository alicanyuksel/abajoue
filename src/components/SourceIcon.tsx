import { useState } from "react";

import { clipboard } from "../lib/clipboard";

type Props = {
  name: string | null;
  bundleId: string | null;
};

/** The mock-up's tiles (see `.tone-*` in history.css). */
const TONES = ["arc", "terminal", "mail", "code", "maps", "safari", "git", "notes"] as const;
type Tone = (typeof TONES)[number];

/**
 * The apps the mock-up draws, with the tile it gives them; terminals and
 * editors take the Terminal and VS Code ones. By bundle id prefix.
 */
const KNOWN: [prefix: string, tone: Tone][] = [
  ["company.thebrowser.", "arc"],
  ["com.apple.Terminal", "terminal"],
  ["com.googlecode.iterm2", "terminal"],
  ["dev.warp.", "terminal"],
  ["com.mitchellh.ghostty", "terminal"],
  ["com.apple.mail", "mail"],
  ["com.microsoft.VSCode", "code"],
  ["com.todesktop.230313mzl4w4u92", "code"],
  ["dev.zed.", "code"],
  ["com.apple.dt.Xcode", "code"],
  ["com.apple.Maps", "maps"],
  ["com.apple.Safari", "safari"],
  ["com.apple.Notes", "notes"],
];

/**
 * Same app, same tile: a known app gets its own, any other a small hash of
 * its bundle id (or name). The copies of one app line up by colour without
 * any icon having to be fetched.
 */
function toneOf(key: string, bundleId: string | null): Tone {
  const known = bundleId && KNOWN.find(([prefix]) => bundleId.startsWith(prefix));
  if (known) return known[1];
  let hash = 0;
  for (const char of key) hash = (hash * 31 + char.codePointAt(0)!) >>> 0;
  return TONES[hash % TONES.length];
}

/**
 * The app's own icon, which macOS draws from its bundle id (`iconSrc`), over
 * a tile that stands in for it: the app's initial, or a plain page when the
 * app is unknown. The tile is what shows while the icon loads, when there is
 * none to load (an app that is not installed, no bundle id, the browser demo)
 * and when loading it fails. Purely decorative: the app's name is written
 * right next to it.
 */
export function SourceIcon({ name, bundleId }: Props) {
  // An app known by its bundle id only: "com.apple.Terminal" gives "T".
  const label = name?.trim() || bundleId?.split(".").pop() || "";
  const initial = Array.from(label)[0]?.toLocaleUpperCase("fr");

  const src = bundleId ? clipboard.iconSrc(bundleId) : null;
  // How loading `src` went, once known. Kept with the URL it is about, so an
  // icon for another app starts over instead of inheriting the answer.
  const [outcome, setOutcome] = useState<{ src: string; loaded: boolean } | null>(null);
  const known = outcome?.src === src ? outcome : null;
  // Tells the tile to step aside (see `.has-icon`).
  const covered = known?.loaded === true ? " has-icon" : "";

  // Invisible until it has loaded (see `.source-img`), and gone if it fails.
  const icon =
    src !== null && known?.loaded !== false ? (
      <img
        className="source-img"
        src={src}
        alt=""
        draggable={false}
        decoding="async"
        onLoad={() => setOutcome({ src, loaded: true })}
        onError={() => setOutcome({ src, loaded: false })}
      />
    ) : null;

  if (!initial) {
    return (
      <span className={`source-icon source-unknown${covered}`} aria-hidden="true">
        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7">
          <path d="M6 3h8l4 4v14H6Z" strokeLinejoin="round" />
          <path d="M14 3v4h4M9 12h6M9 16h6" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
        {icon}
      </span>
    );
  }

  const tone = `tone-${toneOf(bundleId ?? label, bundleId)}`;
  return (
    <span className={`source-icon ${tone}${covered}`} aria-hidden="true">
      {initial}
      {icon}
    </span>
  );
}
