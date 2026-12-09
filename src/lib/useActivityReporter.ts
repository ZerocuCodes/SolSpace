import { useEffect } from "react";
import { userActivity } from "../api";

/** At most one `user_activity` call per this many ms. */
export const ACTIVITY_THROTTLE_MS = 30_000;

const EVENTS = ["keydown", "pointerdown", "wheel"] as const;

/**
 * Reports keyboard/pointer input to the backend's auto-lock timer
 * (throttled). Background polling deliberately does not count as activity,
 * so without this the session would lock while the user is working.
 */
export function useActivityReporter() {
  useEffect(() => {
    let last = Number.NEGATIVE_INFINITY;
    const onInput = () => {
      const now = Date.now();
      if (now - last < ACTIVITY_THROTTLE_MS) return;
      last = now;
      // Never fails by contract; a bridge error is not worth surfacing.
      Promise.resolve(userActivity()).catch(() => {});
    };
    const opts: AddEventListenerOptions = { capture: true, passive: true };
    for (const t of EVENTS) window.addEventListener(t, onInput, opts);
    return () => {
      for (const t of EVENTS) window.removeEventListener(t, onInput, opts);
    };
  }, []);
}
