import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { CheekTabs } from "./components/CheekTabs";
import { EmptyState } from "./components/EmptyState";
import { HamsterMark } from "./components/HamsterMark";
import { ImageList } from "./components/ImageList";
import { LockScreen } from "./components/LockScreen";
import { SearchField } from "./components/SearchField";
import { SettingsPanel } from "./components/SettingsPanel";
import { TextList } from "./components/TextList";
import { Toast, type ToastMessage } from "./components/Toast";
import { UpdateBanner } from "./components/UpdateBanner";
import { useClipboardHistory } from "./hooks/useClipboardHistory";
import { useLock } from "./hooks/useLock";
import { useNow } from "./hooks/useNow";
import { useUpdate } from "./hooks/useUpdate";
import { clipboard } from "./lib/clipboard";
import { itemCount, matches, searchPattern } from "./lib/format";
import { hidePopup, onPopupShown } from "./lib/popup";
import {
  type Cheek,
  type ClipEntry,
  isImage,
  isLockedError,
  isText,
  type Panel,
} from "./lib/types";

const TOAST_MS = 1600;

export default function App() {
  const { locked, setLocked, authenticating, error: lockError, keyLost, unlock, reset } = useLock();
  const { entries, loaded, error, fresh } = useClipboardHistory(locked);
  // Not behind the lock: nothing in it is secret.
  const update = useUpdate();
  const [cheek, setCheek] = useState<Cheek>("text");
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState(0);
  const [toast, setToast] = useState<ToastMessage | null>(null);
  /** The settings sheet over the history, or null. */
  const [panel, setPanel] = useState<Panel | null>(null);
  /** Remounts the sheet when the menu bar menu opens it again. */
  const [panelKey, setPanelKey] = useState(0);
  const now = useNow(30_000);
  const searchRef = useRef<HTMLInputElement>(null);
  const pouchRef = useRef<HTMLElement>(null);
  const panelOpen = useRef(false);
  panelOpen.current = panel !== null;
  /** The panel a menu bar item asked for while locked: opened once unlocked. */
  const wantedPanel = useRef<Panel | null>(null);

  const texts = useMemo(() => entries.filter(isText), [entries]);
  const images = useMemo(() => entries.filter(isImage), [entries]);

  const pattern = useMemo(() => searchPattern(query), [query]);
  const visibleTexts = useMemo(
    () => texts.filter((e) => matches(e.text, pattern) || matches(e.sourceApp, pattern)),
    [texts, pattern],
  );
  const visibleImages = useMemo(
    () =>
      images.filter(
        (e) =>
          matches(e.sourceApp, pattern) || matches(`${e.width}×${e.height} ${e.width}x${e.height}`, pattern),
      ),
    [images, pattern],
  );
  const visible: ClipEntry[] = cheek === "text" ? visibleTexts : visibleImages;
  const current = visible[Math.min(selected, visible.length - 1)];

  // A new search or another cheek starts again from the top.
  useEffect(() => setSelected(0), [cheek, query]);

  // A new copy lands on top: follow it, like Maccy.
  useEffect(() => {
    if (fresh) setSelected(0);
  }, [fresh]);

  useEffect(() => {
    pouchRef.current
      ?.querySelector('[aria-selected="true"]')
      ?.scrollIntoView({ block: "nearest" });
  }, [selected, cheek, visible.length]);

  useEffect(() => {
    if (!toast) return;
    const timer = window.setTimeout(() => setToast(null), TOAST_MS);
    return () => window.clearTimeout(timer);
  }, [toast]);

  const showToast = useCallback((text: string, tone: ToastMessage["tone"] = "info") => {
    setToast({ key: Date.now(), text, tone });
  }, []);

  const openPanel = useCallback((next: Panel | null) => {
    setPanel(next);
    setPanelKey((key) => key + 1);
  }, []);

  /** Typing goes back where it belongs once a button was clicked: the search, or the lock screen's button. */
  const restoreFocus = useCallback(() => {
    if (locked) document.querySelector<HTMLElement>(".lock-button")?.focus();
    else searchRef.current?.focus();
  }, [locked]);

  // Back to the history (or just unlocked): typing goes to the search again.
  useEffect(() => {
    if (!locked && panel === null) searchRef.current?.focus();
  }, [panel, locked]);

  // Locked: nothing of the history stays on screen or in memory (the entries
  // are dropped by `useClipboardHistory`), not even a search or a toast.
  useEffect(() => {
    if (!locked) return;
    setPanel(null);
    setQuery("");
    setSelected(0);
    setToast(null);
  }, [locked]);

  /** Unlocks, then opens the panel that was asked for, if any. */
  const unlockAndOpen = useCallback(async () => {
    if (!(await unlock())) return;
    const wanted = wantedPanel.current;
    wantedPanel.current = null;
    if (wanted) openPanel(wanted);
  }, [unlock, openPanel]);

  const onSettingsError = useCallback(
    (message: string) => {
      // Rust says it is locked (the lock event may be on its way): follow it.
      if (isLockedError(message)) setLocked(true);
      else showToast(`Réglages indisponibles : ${message}`, "error");
    },
    [showToast, setLocked],
  );
  const onCleared = useCallback(() => {
    setPanel(null);
    showToast("Historique vidé");
  }, [showToast]);

  /** Pastes into the previous app, or only copies when `paste` is false (⌥). */
  const pick = useCallback(
    async (entry: ClipEntry, paste: boolean) => {
      try {
        await clipboard.copyEntry(entry.id, paste);
        const what = entry.kind === "text" ? "Texte" : "Capture";
        showToast(paste ? `${what} collé${entry.kind === "text" ? "" : "e"}` : `${what} copié${entry.kind === "text" ? "" : "e"}`);
      } catch (err) {
        if (isLockedError(err)) setLocked(true);
        else showToast(`Impossible de copier : ${String(err)}`, "error");
      }
      searchRef.current?.focus();
    },
    [showToast, setLocked],
  );

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing) return;
      // Locked: only Escape (closes the popup) and Enter (unlocks) do anything.
      if (locked) {
        if (event.key === "Escape") {
          event.preventDefault();
          void hidePopup();
        } else if (
          event.key === "Enter" &&
          !(event.target instanceof Element && event.target.closest(".lock-confirm, .update-banner"))
        ) {
          // (Enter on a button of the "start over" question, or of the update banner, presses that button.)
          event.preventDefault();
          void unlockAndOpen();
        }
        return;
      }
      // ⌘, opens the settings, as in any Mac app.
      if (event.metaKey && event.key === ",") {
        event.preventDefault();
        openPanel(panel ? null : "settings");
        return;
      }
      // The sheet handles its own keys; only Escape reaches here, to close it.
      if (panel) {
        if (event.key === "Escape") {
          event.preventDefault();
          setPanel(null);
        }
        return;
      }
      const last = visible.length - 1;
      const move = (delta: number) => {
        event.preventDefault();
        setSelected((index) => Math.max(0, Math.min(last, Math.min(index, last) + delta)));
      };
      const switchTo = (next: Cheek) => {
        event.preventDefault();
        setCheek(next);
      };
      // With an empty search ← → switch cheeks; once something is typed they
      // move the caret again, and Tab still switches.
      const arrowsSwitch = query === "";

      if (event.key === "Tab") {
        switchTo(cheek === "text" ? "image" : "text");
      } else if (event.key === "ArrowLeft" && arrowsSwitch) {
        switchTo("text");
      } else if (event.key === "ArrowRight" && arrowsSwitch) {
        switchTo("image");
      } else if (event.key === "ArrowDown") {
        move(1);
      } else if (event.key === "ArrowUp") {
        move(-1);
      } else if (event.key === "Enter" && current) {
        event.preventDefault();
        void pick(current, !event.altKey);
      } else if (event.metaKey && /^Digit[1-9]$/.test(event.code)) {
        // `code`, not `key`: ⌥ changes the character typed, not the key.
        const entry = visible[Number(event.code.slice(-1)) - 1];
        if (entry) {
          event.preventDefault();
          void pick(entry, !event.altKey);
        }
      } else if (event.key === "Escape") {
        event.preventDefault();
        if (query) setQuery("");
        else void hidePopup();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [visible, current, cheek, query, pick, panel, openPanel, locked, unlockAndOpen]);

  // Typing always goes to the search, even after a click elsewhere. (The lock
  // screen keeps the focus on its own button.)
  useEffect(() => {
    const refocus = () => {
      if (!panelOpen.current) searchRef.current?.focus();
    };
    window.addEventListener("focus", refocus);
    return () => window.removeEventListener("focus", refocus);
  }, []);

  // Each ⇧⌘C opens a clean popup: empty search, latest copy selected.
  useEffect(() => {
    let active = true;
    let stop: (() => void) | undefined;
    onPopupShown(({ panel: asked, locked: isLocked }) => {
      setQuery("");
      setSelected(0);
      setLocked(isLocked);
      if (isLocked) {
        // The panel waits for the user: the prompt comes first, once per
        // opening (it can be started again from the lock screen).
        wantedPanel.current = asked;
        setPanel(null);
        void unlockAndOpen();
      } else {
        wantedPanel.current = null;
        openPanel(asked);
        if (!asked) searchRef.current?.focus();
      }
    }).then((unlisten) => {
      if (active) stop = unlisten;
      else unlisten();
    });
    return () => {
      active = false;
      stop?.();
    };
  }, [openPanel, setLocked, unlockAndOpen]);

  const selectedIndex = current ? visible.indexOf(current) : -1;

  return (
    <div className="app">
      <header className="titlebar" data-tauri-drag-region>
        <HamsterMark size={26} puffKey={fresh ? `${fresh.id}:${fresh.capturedAt}` : undefined} />
        <h1>abajoue</h1>
        {/* Nothing while locked: a count would tell how much is in there. */}
        {!locked && <span className="count">{itemCount(entries.length)}</span>}
        {!locked && (
          <button
            type="button"
            className="tool"
            title="Réglages (⌘,)"
            aria-label="Réglages"
            aria-expanded={panel !== null}
            onClick={() => openPanel(panel ? null : "settings")}
          >
            <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
              <path d="M4 7h16M4 17h16" />
              <circle cx="9" cy="7" r="2.5" />
              <circle cx="15" cy="17" r="2.5" />
            </svg>
          </button>
        )}
      </header>

      <UpdateBanner
        state={update.state}
        inert={panel !== null}
        onInstall={update.install}
        onOpenAccessibility={update.openAccessibilitySettings}
        onActed={restoreFocus}
      />

      {locked ? (
        <LockScreen
          authenticating={authenticating}
          error={lockError}
          keyLost={keyLost}
          onUnlock={() => void unlockAndOpen()}
          onReset={() => void reset()}
        />
      ) : (
        // Out of reach (focus, clicks, screen readers) while the sheet covers it.
        <div className="history" inert={panel !== null}>
          <SearchField
            value={query}
            activeId={current ? `entry-${current.id}` : undefined}
            inputRef={searchRef}
            onChange={setQuery}
          />

          <CheekTabs
            value={cheek}
            counts={{ text: texts.length, image: images.length }}
            onChange={(next) => {
              setCheek(next);
              searchRef.current?.focus();
            }}
          />

          <main className="pouch" ref={pouchRef}>
            {error ? (
              <div className="empty" id="pouch">
                <h2>Oups.</h2>
                <p>L'historique n'a pas pu être chargé : {error}</p>
              </div>
            ) : !loaded ? null : visible.length === 0 ? (
              <EmptyState cheek={cheek} query={query} />
            ) : (
              <>
                {/* Only a visual caption: the listbox is named by its tab. */}
                <div className="list-label" aria-hidden="true">
                  {query ? "Résultats" : "Récents"}
                </div>
                {cheek === "text" ? (
                  <TextList
                    entries={visibleTexts}
                    pattern={pattern}
                    selected={selectedIndex}
                    fresh={fresh}
                    now={now}
                    onHover={setSelected}
                    onPick={pick}
                  />
                ) : (
                  <ImageList
                    entries={visibleImages}
                    pattern={pattern}
                    selected={selectedIndex}
                    fresh={fresh}
                    now={now}
                    onHover={setSelected}
                    onPick={pick}
                  />
                )}
              </>
            )}
          </main>
        </div>
      )}

      {/* Always mounted (a live region must exist before its text does), and out of the inert parts: the sheet's errors are announced here. */}
      <Toast toast={toast} />

      {!locked && (
        <footer className="hints" inert={panel !== null}>
          <span>
            <kbd>↑</kbd> <kbd>↓</kbd> Naviguer
          </span>
          <span>
            <kbd>↵</kbd> Coller
          </span>
          <span>
            <kbd>⌥ ↵</kbd> Copier
          </span>
        </footer>
      )}

      {/* Over the history and the footer: it starts under the header. */}
      {!locked && panel && (
        <SettingsPanel
          key={panelKey}
          confirmClear={panel === "confirmClear"}
          entries={entries}
          update={update.state}
          onCheckUpdate={update.check}
          onInstallUpdate={update.install}
          onClose={() => setPanel(null)}
          onCleared={onCleared}
          onError={onSettingsError}
        />
      )}
    </div>
  );
}
