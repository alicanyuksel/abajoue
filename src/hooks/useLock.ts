import { useCallback, useEffect, useRef, useState } from "react";

import { clipboard } from "../lib/clipboard";

/**
 * The Touch ID lock, mirrored from Rust (which decides). It starts locked, so
 * nothing shows before Rust has answered.
 */
export function useLock() {
  const [locked, setLocked] = useState(true);
  /** The system prompt is up. */
  const [authenticating, setAuthenticating] = useState(false);
  /** Why the last attempt failed (not shown for a plain cancel). */
  const [error, setError] = useState<string | null>(null);
  const pending = useRef(false);

  useEffect(() => {
    let active = true;
    const stops: (() => void)[] = [];

    // Listen before asking, so a change in between is not lost.
    clipboard
      .onLockChanged((status) => {
        if (!active) return;
        setLocked(status.locked);
        if (!status.locked) setError(null);
      })
      .then((stop) => {
        if (active) stops.push(stop);
        else stop();
      });
    clipboard
      .lockState()
      .then((status) => {
        if (active) setLocked(status.locked);
      })
      // Cannot tell: stay locked.
      .catch(() => {});

    return () => {
      active = false;
      stops.forEach((stop) => stop());
    };
  }, []);

  /**
   * Shows the system prompt. Resolves to true once the history is open.
   * Does nothing while a prompt is already up.
   */
  const unlock = useCallback(async (): Promise<boolean> => {
    if (pending.current) return false;
    pending.current = true;
    setAuthenticating(true);
    setError(null);
    try {
      const status = await clipboard.unlock();
      setLocked(status.locked);
      return !status.locked;
    } catch (err) {
      setError(String(err));
      return false;
    } finally {
      pending.current = false;
      setAuthenticating(false);
    }
  }, []);

  return { locked, setLocked, authenticating, error, unlock };
}
