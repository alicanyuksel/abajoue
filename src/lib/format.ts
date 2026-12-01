const longRelative = new Intl.RelativeTimeFormat("fr", { numeric: "auto" });
const shortRelative = new Intl.RelativeTimeFormat("fr", { numeric: "auto", style: "short" });
const shortDate = new Intl.DateTimeFormat("fr", { day: "numeric", month: "short" });

/** "il y a 6 minutes", or "il y a 6 min" with `short` for tight spots. */
export function relativeTime(ms: number, now: number, short = false): string {
  const relative = short ? shortRelative : longRelative;
  const seconds = Math.round((ms - now) / 1000);
  const abs = Math.abs(seconds);
  if (abs < 45) return "à l'instant";
  if (abs < 3600) return relative.format(Math.round(seconds / 60), "minute");
  if (abs < 86_400) return relative.format(Math.round(seconds / 3600), "hour");
  if (abs < 7 * 86_400) return relative.format(Math.round(seconds / 86_400), "day");
  return shortDate.format(ms);
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} o`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} Ko`;
  const mb = bytes / 1024 / 1024;
  if (mb < 1024) return `${mb.toLocaleString("fr", { maximumFractionDigits: 1 })} Mo`;
  return `${(mb / 1024).toLocaleString("fr", { maximumFractionDigits: 1 })} Go`;
}

export function lineCount(text: string): number {
  return text.trimEnd().split("\n").length;
}

export function isUrl(text: string): boolean {
  return /^https?:\/\/\S+$/.test(text.trim());
}

/** Rough guess, only to pick a monospace font for snippets of code or shell. */
export function looksLikeCode(text: string): boolean {
  const t = text.trim();
  if (/^(\$ |git |pnpm |npm |cargo |cd |ls |curl |brew )/.test(t)) return true;
  if (/^[[{]/.test(t) && /[\]}]$/.test(t)) return true;
  const lines = t.split("\n");
  const indented = lines.filter((line) => /^( {2,}|\t)/.test(line)).length;
  const symbols = (t.match(/[{};=<>()]/g) ?? []).length;
  return lines.length > 1 && (indented > 0 || symbols / t.length > 0.04);
}

/**
 * Case-insensitive, Unicode-aware pattern for the search, or null when the
 * search is empty. Texts and query are compared in NFC, so an "é" typed on
 * the keyboard also finds an "é" stored as "e" + accent.
 */
export function searchPattern(query: string): RegExp | null {
  if (!query) return null;
  const escaped = query.normalize("NFC").replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(escaped, "iu");
}

export function matches(haystack: string | null, pattern: RegExp | null): boolean {
  if (!pattern) return true;
  return haystack !== null && pattern.test(haystack.normalize("NFC"));
}

/**
 * The part of a long text worth showing: its start, or the area around the
 * first match of the search so the match is visible.
 */
export function excerpt(text: string, pattern: RegExp | null, max = 360): string {
  const index = pattern ? text.search(pattern) : -1;
  if (index < 90) return clip(text, 0, max);
  const space = text.lastIndexOf(" ", index - 40);
  const start = space > 0 ? space + 1 : index - 40;
  return `…${clip(text, start, max)}`;
}

const graphemes = new Intl.Segmenter("fr", { granularity: "grapheme" });

/**
 * Up to `max` characters from `start`, cut on grapheme boundaries: an emoji
 * like 👨‍👩‍👧 or 🇫🇷 is several UTF-16 units and must never be split.
 */
function clip(text: string, start: number, max: number): string {
  if (start === 0 && text.length <= max) return text;
  let out = "";
  let count = 0;
  for (const { segment, index } of graphemes.segment(text)) {
    if (index < start) continue;
    if (count === max) return `${out}…`;
    out += segment;
    count += 1;
  }
  return out;
}
