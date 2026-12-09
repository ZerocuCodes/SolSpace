import { MutationCache, QueryCache, QueryClient } from "@tanstack/react-query";
import type { AppStatus, Network } from "../api";
import { isLockedError } from "./errors";

export const STATUS_KEY = ["appStatus"] as const;

/**
 * Portfolio query key, per network, so one network's balances and asset list
 * are never shown on the other. Invalidate every network with
 * `{ queryKey: PORTFOLIO_PREFIX }`.
 */
export const PORTFOLIO_PREFIX = ["portfolio"] as const;
export const portfolioKey = (network: Network | undefined) => ["portfolio", network ?? null] as const;

/**
 * Runs `fetch` for the cache entry of `network` and rejects data of another
 * network (a `set_network` racing an in-flight fetch), so one network's
 * data is never cached under the other's key.
 */
export async function forNetwork<T extends { network: Network }>(
  network: Network | undefined,
  fetch: () => Promise<T>,
): Promise<T> {
  const data = await fetch();
  if (data.network !== network) {
    throw { kind: "NetworkMismatch", message: "The network changed. Refreshing…" };
  }
  return data;
}

/**
 * Central lock handling: mark the session locked in the cached app status
 * (the route gate then shows Unlock) and drop every other cached query so no
 * wallet data outlives the session in memory.
 */
export function markLocked(client: QueryClient) {
  client.setQueryData<AppStatus>(STATUS_KEY, (s) => (s ? { ...s, unlocked: false } : s));
  client.removeQueries({ predicate: (q) => q.queryKey[0] !== STATUS_KEY[0] });
}

/** Marks the session unlocked (after `unlock`/`initialize` resolved). */
export function markUnlocked(client: QueryClient) {
  client.setQueryData<AppStatus>(STATUS_KEY, (s) =>
    s ? { ...s, initialized: true, unlocked: true } : s,
  );
}

export function createQueryClient(opts: { retry?: boolean } = {}) {
  // Any rejection with kind "Locked", from any query or mutation, is a lock signal.
  const onError = (e: unknown) => {
    if (isLockedError(e)) markLocked(client);
  };
  const client: QueryClient = new QueryClient({
    queryCache: new QueryCache({ onError }),
    mutationCache: new MutationCache({ onError }),
    defaultOptions: {
      queries: {
        retry: opts.retry === false ? false : (n, e) => !isLockedError(e) && n < 2,
        refetchOnWindowFocus: false,
      },
      mutations: { retry: false },
    },
  });
  return client;
}
