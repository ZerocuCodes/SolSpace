import { useCallback, useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { isLockedError } from "./errors";
import { markLocked } from "./queryClient";

export type ActionResult<R> = { ok: true; value: R } | { ok: false; error: unknown };

/**
 * Runs an async command with busy/error state, forwarding `Locked` to the
 * central lock handling.
 *
 * Use this instead of `useMutation` for anything that carries a secret
 * (passwords, recovery phrases): react-query keeps mutation variables and
 * results in its cache after the component unmounts, this keeps nothing.
 */
export function useAction<A extends unknown[], R>(fn: (...args: A) => Promise<R>) {
  const client = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const mounted = useRef(true);
  const fnRef = useRef(fn);
  useEffect(() => {
    fnRef.current = fn;
  });
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const run = useCallback(
    async (...args: A): Promise<ActionResult<R>> => {
      setBusy(true);
      setError(null);
      try {
        return { ok: true, value: await fnRef.current(...args) };
      } catch (e) {
        if (isLockedError(e)) markLocked(client);
        if (mounted.current) setError(e);
        return { ok: false, error: e };
      } finally {
        if (mounted.current) setBusy(false);
      }
    },
    [client],
  );

  const reset = useCallback(() => setError(null), []);
  return { run, busy, error, reset };
}
