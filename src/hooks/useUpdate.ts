import { useCallback, useEffect, useRef, useState } from "react";

import { onPopupShown } from "../lib/popup";
import { type UpdateState, updates } from "../lib/updates";

/**
 * Which version runs, and what is known about a newer one, mirrored from Rust
 * (which decides). Nothing here is secret, so it follows the update events
 * whether the history is locked or not. `null` until Rust has answered.
 */
export function useUpdate() {
  const [state, setState] = useState<UpdateState | null>(null);
  /** Counts the events: a fetch that was overtaken by one is stale. */
  const events = useRef(0);

  /** Asks again, unless an event brought something newer meanwhile. */
  const refresh = useCallback(() => {
    const seen = events.current;
    updates
      .updateState()
      .then((next) => {
        if (events.current === seen) setState(next);
      })
      // Cannot tell: nothing is shown, which is the safe default.
      .catch(() => {});
  }, []);

  useEffect(() => {
    let active = true;
    const stops: (() => void)[] = [];
    const keep = (stop: () => void) => {
      if (active) stops.push(stop);
      else stop();
    };

    // Listen before asking, so a change in between is not lost.
    updates
      .onUpdateChanged((next) => {
        if (!active) return;
        events.current += 1;
        setState(next);
      })
      .then(keep);
    // Each opening asks again: the reminder about Accessibility depends on a
    // switch in System Settings, which no event tells about.
    onPopupShown(() => {
      if (active) refresh();
    }).then(keep);
    refresh();

    return () => {
      active = false;
      stops.forEach((stop) => stop());
    };
  }, [refresh]);

  /**
   * Looks for a newer version now. The answer comes through the events (the
   * status turns to "checking", then to what was found), not from here.
   */
  const check = useCallback(() => {
    updates.checkForUpdate().catch(() => {});
  }, []);

  /**
   * Downloads, installs and restarts. A failure shows as the "failed" status,
   * which the events bring: the rejection itself has nothing more to say.
   */
  const install = useCallback(() => {
    updates.installUpdate().catch(() => {});
  }, []);

  const openAccessibilitySettings = useCallback(() => {
    updates.openAccessibilitySettings().catch(() => {});
  }, []);

  return { state, check, install, openAccessibilitySettings };
}
