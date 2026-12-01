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

- **Lives in the menu bar.** No Dock icon, no window in your way. Click the hamster icon to open the popup, right-click it for a small menu (Open Abajoue `⇧⌘C`, Quit Abajoue `⌘Q`; the labels are in French).
- **Catches every copy.** It polls the pasteboard's `changeCount` every 500 ms, like Maccy, and reads the content only when the counter moves.
- **Two cheeks.** *Texts* on one side, *Captures* (screenshots and copied images) on the other. Images are stored as PNG; TIFF is converted.
- **Opens where you are.** `⇧⌘C` opens the popup at the mouse cursor, on the screen the cursor is on, even over full-screen apps. Click anywhere else and it closes.
- **Pastes straight back.** `↵` puts the entry on the clipboard and pastes it into the app you came from with a simulated `⌘V` (needs the Accessibility permission, see [Install](#install)).
- **Fast search.** Case-insensitive and Unicode-aware (accents and emoji included), with the matches highlighted. It looks at the text and the source app; for captures, at the app and the size.
- **No duplicates.** Copy the same thing again and it moves back on top instead of piling up. The history keeps the latest 200 entries (texts and captures together).
- **Discreet with secrets.** Copies marked concealed, transient or auto-generated (the [nspasteboard.org](http://nspasteboard.org) convention used by password managers) are never stored.
- **Sensible about mixed copies.** When a copy holds both text and an image (Excel, for example), the text wins. Files copied in Finder are ignored for now.
- **Light and dark.** Follows macOS.

<p align="center">
  <img src="docs/images/search-light.png" alt="Searching for &quot;tauri&quot;: two matching entries, with the matches highlighted" width="360">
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
| `esc` | Clear the search; press again to close |

With the mouse, a click pastes and `⌥`-click copies only. Picking an entry also moves it back on top of the history.

## Install

Releases live on the (private) GitHub repo: [github.com/alicanyuksel/abajoue/releases](https://github.com/alicanyuksel/abajoue/releases). The first one is **v0.1.0**, for Apple Silicon.

1. Download `Abajoue_0.1.0_aarch64.dmg`.
2. Open it and drag **Abajoue** to **Applications**.
3. Launch it once. The app is not notarized, so macOS blocks the first launch. Open **System Settings › Privacy & Security** and click **Open Anyway** next to Abajoue (the button only appears after a first blocked attempt). On recent macOS versions, the right-click › Open trick no longer works. If you prefer the terminal:
   ```bash
   xattr -dr com.apple.quarantine /Applications/Abajoue.app
   ```
4. Grant **Accessibility** in **System Settings › Privacy & Security › Accessibility** to enable auto-paste. macOS asks the first time you press `↵`. Until it is granted, `↵` only copies the entry and you paste it yourself with `⌘V`.
5. If Maccy is running with its default `⇧⌘C`, quit it or change its shortcut: only one app can own a global shortcut, and Abajoue's is fixed for now. Abajoue keeps running without it, so the menu bar icon still works.

Tip: to start Abajoue at login, add it under **System Settings › General › Login Items**.

## Privacy

Everything stays on your Mac. Abajoue has no networking code, no analytics and no telemetry. The history lives in memory; captures are also written as PNG files in `~/Library/Caches/com.alicanyuksel.abajoue/images`, and that folder is wiped the next time the app starts. The logs only mention the kind of content, its size and the source app, never the clipboard content itself.

## Known limitations

Abajoue is young. Here is what it does not do yet.

- **The history is not saved.** It lives in memory and is lost when the app quits (persistence is planned). Only copies made while Abajoue is running are captured.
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
cargo test                 # classification rules, history, window placement
cargo test -- --ignored    # clipboard round-trip tests: they overwrite the system clipboard
```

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
    history.rs          in-memory history: dedupe, 200-entry limit, PNG files on disk
src/
  App.tsx               tabs, search and keyboard handling
  components/           CheekTabs, SearchField, TextList, ImageList, Highlight, Toast, ...
  hooks/                useClipboardHistory (loads the history, follows capture events)
  lib/                  search and formatting helpers, Tauri bridge, demo data, types
scripts/brand-assets.swift   builds the icons from assets/brand/
```

## Credits

Abajoue is inspired by [Maccy](https://github.com/p0deje/Maccy) (MIT), the excellent open-source clipboard manager: the pasteboard polling, the popup at the cursor and the password-manager convention are all nods to it. Abajoue itself is written from scratch. Typefaces: Bricolage Grotesque, Young Serif and IBM Plex Mono, bundled through [Fontsource](https://fontsource.org).

## License

Private project for now.
