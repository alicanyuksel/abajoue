<p align="center">
  <img src="assets/brand/app-icon-1024.png" alt="Abajoue: a hamster with full orange cheeks" width="128">
</p>

<h1 align="center">Abajoue</h1>

<p align="center">
  <strong>A clipboard history for your Mac, tucked away in the menu bar.</strong><br>
  Copy now, paste later, like a hamster filling its cheeks.
</p>

<p align="center">
  <img src="docs/images/texts-light.png" alt="The Texts cheek in light mode: a list of copied snippets with their source app and age" width="360">
  &nbsp;&nbsp;
  <img src="docs/images/captures-dark.png" alt="The Captures cheek in dark mode: a list of screenshots with thumbnails, size and age" width="360">
</p>

<p align="center"><sub>Screenshots use demo data. The interface is in French for now.</sub></p>

Abajoue remembers everything you copy. Press <kbd>⇧</kbd><kbd>⌘</kbd><kbd>C</kbd>, pick an entry, and it lands in the app you were just using. It is inspired by [Maccy](https://github.com/p0deje/Maccy) but written from scratch with [Tauri 2](https://tauri.app) (Rust backend, React 19 + TypeScript + Vite frontend).

**Why the name?** *Abajoues* (ah-bah-ZHOO) is French for a hamster's cheek pouches, where it stores food for later. Abajoue does the same with what you copy: one cheek for texts, one for screenshots.

## Features

- **Lives in the menu bar.** No Dock icon, no window in your way. Click the hamster icon to open the popup, right-click it for a small menu: open Abajoue, settings, clear the history, quit (the labels are in French).
- **Catches every copy.** It polls the pasteboard's `changeCount` every 500 ms, like Maccy, and reads the content only when the counter moves.
- **Two cheeks.** *Texts* on one side, *Captures* (screenshots and copied images) on the other. Images are stored as PNG; TIFF is converted.
- **Opens where you are.** `⇧⌘C` opens the popup at the mouse cursor, on the screen the cursor is on, even over full-screen apps. Click anywhere else and it closes.
- **Pastes straight back.** `↵` puts the entry on the clipboard and pastes it into the app you came from with a simulated `⌘V` (needs the Accessibility permission, see [Install](#install)).
- **Fast search.** Case-insensitive and Unicode-aware (accents and emoji included), with the matches highlighted. It looks at the text and the source app; for captures, at the app and the size.
- **No duplicates.** Copy the same thing again and it moves back on top instead of piling up. The history keeps the latest 200 entries (texts and captures together).
- **Survives restarts.** The history is saved on your Mac (SQLite), so quitting Abajoue or restarting the Mac loses nothing.
- **Cleans up after itself.** A copy you have not used for a week disappears on its own, even if Abajoue never quits. In the settings (<kbd>⌘</kbd><kbd>,</kbd> or the sliders icon), choose 1 day, 3 days or 1 week, see how much space the history takes, and clear it in one go (after a confirmation).
- **Discreet with secrets.** Copies marked concealed, transient or auto-generated (the [nspasteboard.org](http://nspasteboard.org) convention used by password managers) are never stored.
- **Sensible about mixed copies.** When a copy holds both text and an image (Excel, for example), the text wins. Files copied in Finder are ignored for now.
- **Light and dark.** Follows macOS.

<p align="center">
  <img src="docs/images/search-light.png" alt="Searching for &quot;tauri&quot;: two matching entries, with the matches highlighted" width="360">
  &nbsp;&nbsp;
  <img src="docs/images/settings-light.png" alt="The settings: keep copies for 1 day, 3 days or 1 week, the number of texts and captures, the space used on disk, and a button to clear the history" width="360">
</p>

## Keyboard shortcuts

| Shortcut | What it does |
| --- | --- |
| `⇧⌘C` | Open (or close) the popup, from anywhere |
| `↑` `↓` | Choose an entry |
| `↵` | Paste the entry into the app you came from |
| `⌥↵` | Copy only, no paste |
| `←` `→` | Switch between Texts and Captures (when the search is empty) |
| `⇥` | Switch cheeks, even while searching |
| `⌘1` to `⌘9` | Paste the 1st to 9th entry of the current cheek (add `⌥` to copy only) |
| `⌘,` | Open or close the settings |
| `esc` | Clear the search; press again to close |

With the mouse, a click pastes and `⌥`-click copies only. Picking an entry also moves it back on top of the history.

## Install

Releases live on the (private) GitHub repo: [github.com/alicanyuksel/abajoue/releases](https://github.com/alicanyuksel/abajoue/releases), for Apple Silicon.

1. Download `Abajoue_<version>_aarch64.dmg` from the latest release.
2. Open it and drag **Abajoue** to **Applications** (replace the old copy when updating: the history is kept).
3. Launch it once. The app is not notarized, so macOS blocks the first launch. Open **System Settings › Privacy & Security** and click **Open Anyway** next to Abajoue (the button only appears after a first blocked attempt). On recent macOS versions, the right-click › Open trick no longer works. If you prefer the terminal:
   ```bash
   xattr -dr com.apple.quarantine /Applications/Abajoue.app
   ```
4. Grant **Accessibility** in **System Settings › Privacy & Security › Accessibility** to enable auto-paste. macOS asks the first time you press `↵`. Until it is granted, `↵` only copies the entry and you paste it yourself with `⌘V`. After each update, remove Abajoue from that list and add it again (see [Known limitations](#known-limitations)).
5. If Maccy is running with its default `⇧⌘C`, quit it or change its shortcut: only one app can own a global shortcut, and Abajoue's is fixed for now. Abajoue keeps running without it, so the menu bar icon still works.

Tip: to start Abajoue at login, add it under **System Settings › General › Login Items**.

## Privacy

Everything stays on your Mac. Abajoue has no networking code, no analytics and no telemetry.

- **Where the history lives.** In `~/Library/Application Support/com.alicanyuksel.abajoue/`: a SQLite database (`history.sqlite3`) for the texts, and an `images/` folder for the captures, as PNG files. Only your user account can open that folder.
- **How long.** Each copy is deleted once you have not used it for the chosen period (1 week by default, at most), and there are never more than 200. Deleted entries are overwritten in the database, not just unlinked, and the file shrinks back.
- **Clearing it.** **Vider l'historique…** in the settings or in the menu bar menu deletes every entry and every capture file. What is on the clipboard right now stays there.
- **What is never stored.** Copies that password managers mark as concealed or transient.
- **Logs.** They only mention the kind of content, its size and the source app, never the content itself.

The database is not encrypted by Abajoue: like the rest of your files, it is protected by your macOS account and by FileVault if it is on.

## Known limitations

Abajoue is young. Here is what it does not do yet.

- **Only copies made while Abajoue runs are captured.** Start it at login (tip above) to miss nothing.
- **Apple Silicon only** for now, and the app is **not signed with an Apple Developer ID or notarized** (see [Install](#install)).
- **Auto-paste relies on the physical position of the V key.** It works on QWERTY, AZERTY, QWERTZ and Turkish Q layouts, not on Dvorak or Colemak. There, use `⌥↵` and paste yourself.
- **Accessibility must be granted again after each rebuild** of an unsigned app. If `↵` stops pasting, remove Abajoue from the Accessibility list and add it again.
- **Text and images only.** No files and no rich text: texts come back as plain text.
- **No settings yet.** The shortcut is fixed to `⇧⌘C`, and the interface is in French.

## Development

Prerequisites: macOS, [Rust](https://rustup.rs) via rustup (a recent stable, 1.88 or newer), Node and [pnpm](https://pnpm.io).

```bash
pnpm install
pnpm tauri dev     # run the app with hot reload
pnpm tauri build   # bundle it, output in src-tauri/target/release/bundle/
```

**UI work in a browser.** `pnpm dev` alone serves the interface on <http://localhost:1420> with demo data (`src/lib/mock.ts`), no native shell needed. It is handy for polishing the UI, but copy, paste, the popup and the menu bar only exist in the real app.

**Tests.**

```bash
cd src-tauri
cargo test                 # classification rules, SQLite history, window placement
cargo test -- --ignored    # clipboard round-trip tests: they overwrite the system clipboard
```

### Releases

Every push to `main` that touches the app (`src/`, `src-tauri/`, the package or Vite files) publishes a new release, with no manual step. The [Release workflow](.github/workflows/release.yml) runs on a GitHub-hosted Apple Silicon runner. It:

1. computes the next version with [`scripts/release.mjs`](scripts/release.mjs), from the [Conventional Commits](https://www.conventionalcommits.org) since the last `v*` tag: a breaking change (`feat!:` or a `BREAKING CHANGE:` footer) bumps the major, a `feat` the minor, anything else the patch. The build number (`CFBundleVersion`) is the number of commits on `main`, so it only grows;
2. runs the tests, builds the app and the DMG with that version, ad-hoc signed;
3. creates the tag and the GitHub release, with notes grouped from the commit subjects and the DMG's SHA-256.

Pushes that only touch docs or CI do not release anything. To release by hand (to retry a failed run, for instance): `gh workflow run release.yml`. To preview the next version and its notes locally: `node scripts/release.mjs`.

The `version` in `package.json`, `Cargo.toml` and `tauri.conf.json` only applies to local builds; the git tags are the source of truth. On a private repo, the macOS runner minutes come out of the GitHub Actions quota, at a higher rate than Linux minutes; a release takes around ten minutes.

**Brand assets.** The original images are in `assets/brand/`. To regenerate the derived assets (app icon, menu bar glyph, header hamster), from the repo root:

```bash
swift scripts/brand-assets.swift
pnpm tauri icon assets/brand/app-icon-1024.png
```

### Project structure

```text
src-tauri/src/
  lib.rs                app setup, Tauri commands, window events
  popup.rs              ⇧⌘C shortcut, popup placement at the cursor, floating-window behavior
  paste.rs              Accessibility check, refocus the previous app, simulated ⌘V
  tray.rs               menu bar icon and its menu
  clipboard/
    mod.rs              watcher thread (500 ms polling), events to the UI, copy back
    macos.rs            NSPasteboard reading and writing (text, PNG, TIFF to PNG)
    classify.rs         what to keep or ignore, from the pasteboard types alone
    history.rs          SQLite history: dedupe, expiry, 200-entry limit, PNG files on disk
src/
  App.tsx               tabs, search and keyboard handling
  components/           CheekTabs, SearchField, TextList, ImageList, SettingsPanel, Toast, ...
  hooks/                useClipboardHistory (loads the history, follows capture events)
  lib/                  search and formatting helpers, Tauri bridge, demo data, types
scripts/brand-assets.swift   builds the icons from assets/brand/
scripts/release.mjs          next version, build number and release notes, from git
.github/workflows/release.yml  push to main → tested, built and published release
```

## Credits

Abajoue is inspired by [Maccy](https://github.com/p0deje/Maccy) (MIT), the excellent open-source clipboard manager: the pasteboard polling, the popup at the cursor and the password-manager convention are all nods to it. Abajoue itself is written from scratch. Typefaces: Bricolage Grotesque, Young Serif and IBM Plex Mono, bundled through [Fontsource](https://fontsource.org).

## License

Private project for now.
