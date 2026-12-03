<p align="center">
  <img src="assets/brand/app-icon-1024.png" alt="Abajoue: a hamster with full orange cheeks" width="128">
</p>

<h1 align="center">Abajoue</h1>

<p align="center">
  <strong>A clipboard history for your Mac, tucked away in the menu bar.</strong><br>
  Copy now, paste later, like a hamster filling its cheeks.
</p>

<p align="center">
  <img src="docs/images/texts-light.png" alt="The Texts cheek in light mode: the search field on top, the Texts and Captures tabs with their counts, then one row per copied snippet with its source app's icon, the app's name and the age, and a ⌘1 to ⌘9 shortcut at the end (↵ on the selected first row)" width="360">
  &nbsp;&nbsp;
  <img src="docs/images/captures-dark.png" alt="The Captures cheek in dark mode: one row per screenshot, with a thumbnail, the source app, the size in pixels and on disk and the age, the first row selected" width="360">
</p>

<p align="center"><sub>Screenshots use demo data. The interface is in French for now.</sub></p>

Abajoue remembers everything you copy. Press <kbd>⇧</kbd><kbd>⌘</kbd><kbd>C</kbd>, pick an entry, and it lands in the app you were just using. It is inspired by [Maccy](https://github.com/p0deje/Maccy) but written from scratch with [Tauri 2](https://tauri.app) (Rust backend, React 19 + TypeScript + Vite frontend).

**Why the name?** *Abajoues* (ah-bah-ZHOO) is French for a hamster's cheek pouches, where it stores food for later. Abajoue does the same with what you copy: one cheek for texts, one for screenshots.

## Security at a glance

A clipboard history ends up holding passwords, private messages and screenshots. Abajoue is built so that it does not leak them:

- **Encrypted on disk.** Every text, image and source app name is sealed with AES-256-GCM. The key that opens the history lives in your Mac's Secure Enclave and never leaves it: copying the files gets nobody anything.
- **Opened by Touch ID.** The history stays locked until you authenticate with Touch ID (or your Mac password). It locks again after 10 minutes by default, and at once when the screen locks or the Mac goes to sleep.
- **Secrets never stored.** Copies from password managers, and any text holding an API key, a token or a private key, are dropped before anything is written.
- **Nothing leaves your Mac.** No account, no cloud, no analytics, no telemetry. The only network request is the update check, and every update is signed.

How each of these works, and what they do not cover: [Security and privacy](#security-and-privacy).

## Features

- **Lives in the menu bar.** No Dock icon, no window in your way. Click the hamster icon to open the popup, right-click it for a small menu: open Abajoue, settings, clear the history, lock the history, quit (the labels are in French).
- **Catches every copy.** It polls the pasteboard's `changeCount` every 500 ms, like Maccy, and reads the content only when the counter moves.
- **Two cheeks.** *Texts* on one side, *Captures* (screenshots and copied images) on the other, as two tabs that each show how many entries they hold. Images are stored as PNG; TIFF is converted.
- **Opens where you are.** `⇧⌘C` opens the popup at the mouse cursor, on the screen the cursor is on, even over full-screen apps. Click anywhere else and it closes.
- **Pastes straight back.** `↵` puts the entry on the clipboard and pastes it into the app you came from with a simulated `⌘V` (needs the Accessibility permission, see [Install](#install)).
- **Fast search.** The search field is on top and has the focus as soon as the popup opens, so you just type. It is case-insensitive and Unicode-aware (accents and emoji included), with the matches highlighted. It looks at the text and the source app; for captures, at the app and the size.
- **Shows where each copy came from.** A text row has the icon of its source app, then the app's name and the age of the copy (and the number of lines when it has several); a capture row has a thumbnail instead. The icons are drawn by macOS on your Mac, from the app's identifier, and kept in memory only: nothing about them is ever written to disk. An app that is not installed on the Mac gets a small tile with its initial.
- **No duplicates.** Copy the same thing again and it moves back on top instead of piling up. The history keeps the latest 200 entries (texts and captures together).
- **Survives restarts.** The history is saved on your Mac (SQLite), so quitting Abajoue or restarting the Mac loses nothing.
- **Cleans up after itself.** A copy you have not used for a week disappears on its own, even if Abajoue never quits. In the settings (<kbd>⌘</kbd><kbd>,</kbd> or the sliders icon), pick 1 day, 3 days or 1 week from a drop-down menu, see how much space the history takes, and clear it in one go (after a confirmation).
- **Keeps secrets out.** Nothing is stored from a copy that:
  - is marked concealed, transient or auto-generated (the [nspasteboard.org](http://nspasteboard.org) convention, plus the older markers Maccy also honors);
  - comes from an ignored app: NordPass, Passwords, Keychain Access, 1Password, Bitwarden, KeePassXC, Proton Pass and Enpass out of the box, and you can add or remove apps in the settings;
  - holds an API key, a token or a private key anywhere in its text: Anthropic, OpenAI, Google/Gemini, GitHub, GitLab, AWS, Stripe, Slack, Hugging Face, Groq, xAI, npm, SendGrid, PEM and OpenSSH private keys, JWTs, and URLs with a password in them.
- **Encrypted, and opened by your finger.** Everything Abajoue stores is encrypted with a key that lives in your Mac's Secure Enclave and never leaves it. Only Touch ID (or your Mac password) can open the history. It then stays open for 10 minutes by default and locks at once when the screen locks or the Mac goes to sleep. In the settings, choose every opening, 5, 10 or 15 minutes. Copies are still saved, encrypted, while it is locked (see [Security and privacy](#security-and-privacy)).
- **Tells you about updates.** A new version shows up as a one-line banner under the popup's header, an item in the menu bar menu and a line in the settings. Nothing is downloaded or installed until you click, and the download is refused unless its signature matches the key built into the app.
- **Sensible about mixed copies.** When a copy holds both text and an image (Excel, for example), the text wins. Files copied in Finder are ignored for now.
- **Light and dark.** Follows macOS, and uses the system font.

<p align="center">
  <img src="docs/images/search-light.png" alt="Searching for &quot;tauri&quot;: the list is titled Résultats and holds the two matching entries, with the matches highlighted and the first one selected" width="360">
  &nbsp;&nbsp;
  <img src="docs/images/settings-light.png" alt="The settings sheet: drop-down menus for how long copies are kept (1 week) and when Touch ID is asked again (10 min), the ignored apps as removable chips with a menu to add a running app, the local storage (8 texts, 4 captures, 4,2 Mo) and the update check" width="360">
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

The popup's footer reminds you of `↑` `↓`, `↵` and `⌥↵`; the arrows that switch tabs appear as tooltips on the tabs. At the end of each row, the selected entry shows `↵` and the first nine show their `⌘1` to `⌘9` shortcut.

With the mouse, a click pastes and `⌥`-click copies only. Picking an entry also moves it back on top of the history.

When the history is locked, the popup asks for Touch ID as soon as it opens; `↵` asks again and `esc` closes it.

## Install

Releases live on GitHub: [github.com/alicanyuksel/abajoue/releases](https://github.com/alicanyuksel/abajoue/releases), for Apple Silicon.

1. Download `Abajoue_<version>_aarch64.dmg` from the latest release.
2. Open it and drag **Abajoue** to **Applications** (replace the old copy if there is one: the history is kept).
3. Launch it once. The app is not notarized, so macOS blocks the first launch. Open **System Settings › Privacy & Security** and click **Open Anyway** next to Abajoue (the button only appears after a first blocked attempt). On recent macOS versions, the right-click › Open trick no longer works. If you prefer the terminal:
   ```bash
   xattr -dr com.apple.quarantine /Applications/Abajoue.app
   ```
4. Grant **Accessibility** in **System Settings › Privacy & Security › Accessibility** to enable auto-paste. macOS asks the first time you press `↵`. Until it is granted, `↵` only copies the entry and you paste it yourself with `⌘V`. You grant it once: updates keep it, because every release is signed with the same certificate (only when coming from 0.5.0 or older, or if the certificate is ever replaced, does it have to be granted once more: the app reminds you, see [Known limitations](#known-limitations)).
5. If Maccy is running with its default `⇧⌘C`, quit it or change its shortcut: only one app can own a global shortcut, and Abajoue's is fixed for now. Abajoue keeps running without it, so the menu bar icon still works.

Tip: to start Abajoue at login, add it under **System Settings › General › Login Items**.

**Updates.** Abajoue looks for a new version one minute after it starts, then every 6 hours. It only tells you: a banner in the popup (**Installer et redémarrer**), an item in the menu bar menu (**Installer la version X**) and a **Mises à jour** section in the settings, with **Rechercher maintenant** to check at once. Nothing is downloaded or installed until you click. Then Abajoue downloads the update, checks its signature, replaces itself and restarts. The first version that can update itself has to be installed by hand from the DMG; the ones after it are offered by the app, so the DMG is only for a first install or a reinstall.

## Security and privacy

A clipboard history is sensitive by nature, so Abajoue treats it that way. It has no account, no server, no analytics and no telemetry: your history stays on your Mac, encrypted, and only you can open it.

### The Touch ID lock

<p align="center">
  <img src="docs/images/lock-light.png" alt="The lock screen: a padlock, the title Historique verrouillé, a Déverrouiller button and the hints ↵ to unlock and esc to close; no entry, count or search field is shown" width="360">
</p>

- **Locked from the start.** At launch the history is locked. The popup shows a lock screen, a padlock with a **Déverrouiller** button, and asks for Touch ID as soon as it opens. When Touch ID fails or is not available, macOS offers your Mac password instead.
- **Really locked, not just hidden.** The lock is enforced by the Rust side, not by the window: while locked, no entry and no setting is sent to the interface, and captures are refused. Unlocking *is* decrypting: the key that opens the history only comes out of the Secure Enclave after you authenticate (see [Encryption](#encryption)).
- **You choose how long it stays open.** In the settings: every opening, 5, 10 or 15 minutes (10 by default). The delay starts when you unlock and does not stretch as you use it. With **every opening**, the history locks as soon as the popup closes.
- **It locks again on its own** once the delay has run out, and at once when the screen locks, the Mac or its displays go to sleep, or you switch to another user. **Verrouiller l'historique** in the menu bar menu locks it right away.
- **A late Touch ID does not reopen it.** If the history locks while a Touch ID prompt is on screen, an answer that arrives afterwards is thrown away, along with the key it unlocked.
- **Locking erases the key.** The history key is wiped from memory (overwritten, not just released) each time the history locks, whatever the reason.
- **Copying keeps working while locked.** New copies are encrypted with the public half of the Secure Enclave key, which can lock but not unlock: capturing needs no Touch ID, reading does.

### Encryption

Copying the files gets nobody anything: no text, no image, no app name can be read from them.

- **The key never leaves the chip.** Abajoue creates a P-256 key in the Secure Enclave, usable only on this Mac and only after Touch ID or your Mac password. The database holds a handle that only this Mac's Secure Enclave can use, never the key itself.
- **One Touch ID opens everything.** Unlocking unwraps a *history key* (AES-256) through the Secure Enclave. It stays in memory, and only there, while the history is open, and it is erased when it locks.
- **Each entry has its own key.** The text, the source app, the image size and the PNG are sealed with AES-256-GCM under that entry's key. The entry's key is wrapped either for the Secure Enclave (captured while locked) or under the history key (captured while open, or re-wrapped at the next unlock).
- **Little is left in clear.** Only the kind of entry, its date, an image's size on disk and a keyed hash used to spot duplicates. The hash cannot be checked without the history key.
- **No program can use the key silently.** Without a Touch ID prompt, the Secure Enclave refuses, whoever asks, Abajoue included.

### What is never stored

- Copies that password managers mark as concealed or transient.
- Anything copied while an ignored app is in front: its content is not even read. NordPass, Passwords, Keychain Access, 1Password, Bitwarden, KeePassXC, Proton Pass and Enpass are ignored out of the box, and you can edit the list in the settings.
- Any text that holds a recognized API key, token or private key: the whole copy is dropped, not just the secret. Each time Abajoue starts, it also removes such entries left by earlier versions.

### On disk

- **Where the history lives.** In `~/Library/Application Support/com.alicanyuksel.abajoue/`: a SQLite database (`history.sqlite3`) and an `images/` folder, both encrypted. Only your user account can open that folder.
- **How long.** Each copy is deleted once you have not used it for the chosen period (1 week by default, at most), and there are never more than 200.
- **Deleted means gone.** Deleted entries are overwritten with zeros inside the database rather than just marked as free, its write-ahead log is emptied, and the file shrinks back.
- **Clearing it.** **Vider…** in the settings (the **Historique** row) or **Vider l'historique…** in the menu bar menu deletes every entry and every capture file. What is on the clipboard right now stays there.
- **Backups.** The history folder is excluded from Time Machine, so a copy does not outlive its deletion in an old backup.
- **Logs.** They only mention the kind of content, its size and the source app, never the content itself. For an ignored copy, they give the reason (such as `Secret(Anthropic API key)`) and the app, never the content.

### Network and updates

- **The only network access is for updates.** Abajoue reads `latest.json` from github.com one minute after it starts, then every 6 hours, and downloads an update only after you click. GitHub sees those requests like any download: your IP address, and a user agent that names Tauri's updater (`tauri-plugin-updater/<version>`), not Abajoue's version. Nothing you copied is part of them.
- **Updates are signed.** Each one is signed with a key (minisign, Ed25519) made for this project, whose public half is built into the app. Abajoue refuses an archive whose signature does not match, whichever server it comes from, and one signed for another version than the one announced, so an old release cannot be passed off as a new one.
- **The app is signed too.** Releases are signed with a certificate made for this project (see [Releases](#releases)). It is not an Apple Developer ID and the app is not notarized, but each release lists the certificate's SHA-1 and the SHA-256 of its files, so you can check what you install.

### What it does not protect against

No tool covers everything. Here is where Abajoue's protection stops:

- **A program already running in your session** can read the clipboard as you copy, as with any clipboard manager. It can also ask the Secure Enclave for the key, with a Touch ID prompt in its own name: if Touch ID pops up when you did not open Abajoue, cancel it.
- **Someone at your unlocked Mac** while the history is open can browse it until it locks. Choose **every opening** in the settings to be asked for Touch ID each time.
- **An open history is in memory.** While it is open, its entries are in Abajoue's memory, which macOS keeps away from other apps (hardened runtime).
- **The rest of your disk.** FileVault remains the way to protect it.

## Known limitations

Abajoue is young. Here is what it does not do yet.

- **Only copies made while Abajoue runs are captured.** Start it at login (tip above) to miss nothing.
- **Apple Silicon only** for now, and the app is **not signed with an Apple Developer ID or notarized** (see [Install](#install)).
- **Auto-paste relies on the physical position of the V key.** It works on QWERTY, AZERTY, QWERTZ and Turkish Q layouts, not on Dvorak or Colemak. There, use `⌥↵` and paste yourself.
- **Accessibility is granted once, and survives updates, with two exceptions.** Releases are signed with a self-signed certificate made for this project (not an Apple Developer ID), and macOS ties the permission to that signature, so a new release keeps it. It has to be granted once more when you come from 0.5.0 or older (signed ad hoc), or if the certificate is ever replaced. Until then the switch stays on but does nothing, and `↵` only copies: remove Abajoue from the Accessibility list and add it again. After such an update, Abajoue shows a reminder with an **Ouvrir Accessibilité** button. Builds made locally with `pnpm tauri build` are still signed ad hoc, so they lose it on every rebuild.
- **Text and images only.** No files and no rich text: texts come back as plain text.
- **Secret detection knows formats, not passwords.** API keys and tokens are recognized by their shape. A plain password copied from a website is not, unless its app is ignored or marks the copy. A copy from a password manager's browser extension comes from the browser, so it relies on the extension's marker. Example URLs such as `postgres://user:pass@host` count as secrets.
- **The history belongs to this Mac.** Its key lives in this Mac's Secure Enclave: on another Mac, after a restore, or if the chip is reset, the history can no longer be read. Abajoue then offers to start over with an empty one.
- **Few settings.** The shortcut is fixed to `⇧⌘C`, and the interface is in French.

## Development

Prerequisites: macOS 13 or newer, Xcode (the Swift toolchain builds the Secure Enclave bridge), [Rust](https://rustup.rs) via rustup (a recent stable, 1.88 or newer), Node and [pnpm](https://pnpm.io).

```bash
pnpm install
pnpm tauri dev     # run the app with hot reload
pnpm tauri build   # bundle it (signed ad hoc), output in src-tauri/target/release/bundle/
```

**UI work in a browser.** `pnpm dev` alone serves the interface on <http://localhost:1420> with demo data (`src/lib/mock.ts`), no native shell needed. It is handy for polishing the UI, but copy, paste, the popup and the menu bar only exist in the real app.

**Tests.**

```bash
cd src-tauri
cargo test                 # classification, encryption, SQLite history, lock (with a software stand-in for the Secure Enclave)
cargo test -- --ignored    # clipboard round trips (they overwrite the system clipboard) and the real Secure Enclave (Touch ID prompts)
```

### Releases

Every push to `main` that touches the app (`src/`, `src-tauri/`, the package or Vite files) publishes a new release, with no manual step. The [Release workflow](.github/workflows/release.yml) runs on a GitHub-hosted Apple Silicon runner. It:

1. computes the next version with [`scripts/release.mjs`](scripts/release.mjs), from the [Conventional Commits](https://www.conventionalcommits.org) since the last `v*` tag: a breaking change (`feat!:` or a `BREAKING CHANGE:` footer) bumps the major, a `feat` the minor, anything else the patch. The build number (`CFBundleVersion`) is the number of commits on `main`, so it only grows;
2. runs the tests, builds the app and the DMG with that version, signed with the project's self-signed certificate (below), and the update archive, signed with the updater key (below). It stops if the built app does not carry the certificate's signature;
3. creates the tag and the GitHub release, with notes grouped from the commit subjects, the SHA-256 of the DMG and of the archive, the SHA-1 of the signing certificate, and these files:
   - `Abajoue_<version>_aarch64.dmg`: for a first install or a reinstall;
   - `Abajoue_<version>_aarch64.app.tar.gz`: the update archive that installed copies download;
   - `latest.json`: what installed copies read to find it (version, notes, date, archive URL and signature), built by [`scripts/updater-manifest.mjs`](scripts/updater-manifest.mjs). The app always reads the one attached to the latest release.

Pushes that only touch docs or CI do not release anything. To release by hand (to retry a failed run, for instance): `gh workflow run release.yml`. To preview the next version and its notes locally: `node scripts/release.mjs`.

The `version` in `package.json`, `Cargo.toml` and `tauri.conf.json` only applies to local builds; the git tags are the source of truth. A release takes around ten minutes. The app only looks for updates in release builds, not under `pnpm tauri dev`.

**The updater key.** Updates are signed with a Tauri updater key, unrelated to Apple signing. It was made once with:

```bash
pnpm tauri signer generate -w ~/.tauri/abajoue.key
```

The public half is in `plugins.updater.pubkey` in `src-tauri/tauri.conf.json`, built into every copy of the app. The private half lives only in two repository secrets, both required by the workflow (it stops at once when the first is empty):

- `TAURI_SIGNING_PRIVATE_KEY`: the content of the key file (`gh secret set TAURI_SIGNING_PRIVATE_KEY < ~/.tauri/abajoue.key`);
- `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`: the password chosen when generating it.

Keep a copy of the key file and its password somewhere safe, such as a password manager. If the private key is lost, installed copies refuse any update signed with a new one and can no longer be updated: each needs one manual reinstall from the DMG, which carries the new public key.

**The signing certificate.** The app is signed with a self-signed certificate made for this project, not with an Apple Developer ID. It buys one thing: macOS ties the Accessibility permission to the app's signature, and a signature that is the same from one release to the next lets updates keep the permission (an ad hoc signature is the hash of one build, so each update lost it). Gatekeeper and notarization are unchanged: no one trusts this certificate and the app is not notarized, so the first launch is still blocked (see [Install](#install)). Local builds with `pnpm tauri build` stay ad hoc.

The certificate lives in two repository secrets, both required by the workflow (it stops at once when one is empty):

- `CODESIGN_CERTIFICATE`: the certificate and its private key, as a `.p12` file encoded in base64;
- `CODESIGN_CERTIFICATE_PASSWORD`: the password of that file.

Create them with [`scripts/make-signing-cert.sh`](scripts/make-signing-cert.sh), once, on your Mac. It needs the GitHub CLI, logged in (`gh auth login`):

```bash
scripts/make-signing-cert.sh
```

It makes the certificate (valid for 10 years), stores both secrets with `gh` and prints the certificate's name, SHA-1 fingerprint and expiry date. Nothing is kept on the Mac: its temporary files are deleted when it ends, and the private key only exists in the secret. Each release then lists the fingerprint in its notes, and the workflow fails if the built app is not signed with that certificate.

Why not Tauri's `APPLE_CERTIFICATE`? Tauri only resolves identities issued by Apple there (names that start with "Developer ID Application:", "Apple Development:"...), so a self-signed certificate fails. The workflow imports the certificate into a temporary keychain itself and gives Tauri its fingerprint through `APPLE_SIGNING_IDENTITY`.

Replacing the certificate has a cost: a new certificate is a new identity for macOS, so every installed copy has to be granted Accessibility once more. That is why the script refuses to run when the secret already exists, unless you pass `--replace`: replace the certificate only when you have to, such as before it expires. Losing it costs no more than that: nothing needs to be backed up, run the script again (with `--replace` if the old secrets are still there).

**Brand assets.** The original images are in `assets/brand/`. To regenerate the derived assets (app icon, menu bar glyph, header hamster), from the repo root:

```bash
swift scripts/brand-assets.swift
pnpm tauri icon assets/brand/app-icon-1024.png
```

### Project structure

```text
src-tauri/src/
  lib.rs                app setup, Tauri commands, window events
  lock.rs               Touch ID lock: delay, unlock through the Secure Enclave, relock on screen lock and sleep
  crypto.rs             ECIES, AES-256-GCM, HKDF and the keyed hash: what is encrypted with which key
  enclave.rs            the Secure Enclave behind a trait (the real chip, or a software key for tests)
  images.rs             abajoue-image:// scheme: decrypts captures in memory, refuses while locked
  icons.rs              abajoue-icon:// scheme: the icon of an app by bundle id, drawn by macOS, kept in memory only, refuses while locked
  backup.rs             keeps the history folder out of Time Machine
  popup.rs              ⇧⌘C shortcut, popup placement at the cursor, floating-window behavior
  paste.rs              Accessibility check, refocus the previous app, simulated ⌘V
  tray.rs               menu bar icon and its menu
  updater.rs            update checks every 6 h, install on click, menu bar item and banner state
  clipboard/
    mod.rs              watcher thread (500 ms polling), events to the UI, copy back
    macos.rs            NSPasteboard reading and writing (text, PNG, TIFF to PNG)
    classify.rs         what to keep or ignore, from the pasteboard types alone
    secrets.rs          API keys, tokens and private keys to drop
    history.rs          encrypted SQLite history: dedupe, expiry, 200-entry limit, ignored apps, migrations
src/
  App.tsx               tabs, search and keyboard handling
  components/           CheekTabs, SearchField, TextList, ImageList, SettingsPanel, LockScreen, Toast, ...
  hooks/                useClipboardHistory (loads the history, follows capture events), useLock
  lib/                  search and formatting helpers, Tauri bridge, demo data, types
src-tauri/swift/          Swift package: the two calls that need the Secure Enclave (create a key, key agreement behind Touch ID)
scripts/brand-assets.swift   builds the icons from assets/brand/
scripts/release.mjs          next version, build number and release notes, from git
scripts/updater-manifest.mjs latest.json for the updater: version, notes, archive URL and signature
scripts/make-signing-cert.sh makes the self-signed signing certificate and stores it in the GitHub secrets
.github/workflows/release.yml  push to main → tested, built and published release
```

## Credits

Abajoue is inspired by [Maccy](https://github.com/p0deje/Maccy) (MIT), the excellent open-source clipboard manager: the pasteboard polling, the popup at the cursor and the password-manager convention are all nods to it. Abajoue itself is written from scratch.

## License

Private project for now.
