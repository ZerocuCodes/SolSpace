// Unresolved sends, kept at module scope so they outlive the Send page:
// navigation, auto-lock and the `locked` event unmount it, and without this
// the signature and the same-preview retry would be lost (double-pay risk).
// Also persisted to localStorage, so a restart still shows them; restored
// entries older than 2 hours are dropped (by then the blockhash has long
// expired). After a restart the backend no longer has the preview, so a
// retry gets NotFound and only status/explorer remain (already handled).
//
// Holds no secrets (signature, addresses, display amount). `markLocked` must
// NOT clear it.

import { useSyncExternalStore } from "react";
import type { Network } from "../api";

export interface PendingSend {
  /** Key: one entry per preview; a retry of the same preview updates it. */
  previewId: string;
  /** Null only if the backend returned SendFailed without a signature. */
  signature: string | null;
  network: Network;
  from: string;
  to: string;
  amountDisplay: string;
  symbol: string;
  /** Unix ms. */
  createdAt: number;
  /** "failed" = SendFailed (retry allowed); "sent" = submitted, awaiting status. */
  kind: "failed" | "sent";
  /** The backend no longer has this preview (NotFound on retry). */
  previewExpired?: boolean;
}

export const STORAGE_KEY = "sol-wallet.pending-sends.v1";
/** Restored entries older than this are dropped. */
export const MAX_RESTORE_AGE_MS = 2 * 60 * 60 * 1000;

const listeners = new Set<() => void>();
let entries: readonly PendingSend[] = [];

/** Only the listed fields are written (never anything else on the entry). */
function toStored(e: PendingSend) {
  const { signature, previewId, network, from, to, amountDisplay, symbol, createdAt, kind } = e;
  return { signature, previewId, network, from, to, amountDisplay, symbol, createdAt, kind };
}

function isStored(v: unknown): v is PendingSend {
  if (typeof v !== "object" || v === null) return false;
  const e = v as Record<string, unknown>;
  const str = (k: string) => typeof e[k] === "string";
  return (
    str("previewId") &&
    (e.signature === null || str("signature")) &&
    (e.network === "mainnet" || e.network === "devnet") &&
    str("from") &&
    str("to") &&
    str("amountDisplay") &&
    str("symbol") &&
    typeof e.createdAt === "number" &&
    (e.kind === "failed" || e.kind === "sent")
  );
}

function persist(next: readonly PendingSend[]) {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next.map(toStored)));
  } catch {
    // Storage unavailable or full: the in-memory list still works.
  }
}

function emit(next: readonly PendingSend[]) {
  entries = next;
  persist(next);
  for (const l of listeners) l();
}

/**
 * Loads the persisted entries (run once at startup; exported for tests),
 * dropping malformed ones and those older than 2 hours.
 */
export function restorePendingSends(now = Date.now()) {
  let restored: PendingSend[] = [];
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : [];
    if (Array.isArray(parsed)) {
      restored = parsed
        .filter(isStored)
        .filter((e) => now - e.createdAt < MAX_RESTORE_AGE_MS)
        .map(toStored);
    }
  } catch {
    restored = [];
  }
  emit(restored);
}

restorePendingSends();

/** Adds the entry, or replaces the one with the same previewId. */
export function putPendingSend(entry: PendingSend) {
  const rest = entries.filter((e) => e.previewId !== entry.previewId);
  emit([...rest, entry]);
}

export function updatePendingSend(previewId: string, patch: Partial<Omit<PendingSend, "previewId">>) {
  if (!entries.some((e) => e.previewId === previewId)) return;
  emit(entries.map((e) => (e.previewId === previewId ? { ...e, ...patch } : e)));
}

export function removePendingSend(previewId: string) {
  if (!entries.some((e) => e.previewId === previewId)) return;
  emit(entries.filter((e) => e.previewId !== previewId));
}

export function getPendingSends(): readonly PendingSend[] {
  return entries;
}

/** Test helper. */
export function resetPendingSends() {
  emit([]);
}

function subscribe(cb: () => void) {
  listeners.add(cb);
  return () => {
    listeners.delete(cb);
  };
}

export function usePendingSends(): readonly PendingSend[] {
  return useSyncExternalStore(subscribe, getPendingSends, getPendingSends);
}
