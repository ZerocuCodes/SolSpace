import { beforeEach, describe, expect, it } from "vitest";
import {
  getPendingSends,
  MAX_RESTORE_AGE_MS,
  putPendingSend,
  resetPendingSends,
  restorePendingSends,
  STORAGE_KEY,
  updatePendingSend,
  type PendingSend,
} from "./pendingSends";

const NOW = 1_800_000_000_000;

function entry(over: Partial<PendingSend> = {}): PendingSend {
  return {
    previewId: "p1",
    signature: "Sig1",
    network: "mainnet",
    from: "From1",
    to: "To1",
    amountDisplay: "1.5",
    symbol: "SOL",
    createdAt: NOW,
    kind: "failed",
    ...over,
  };
}

beforeEach(() => {
  window.localStorage.clear();
  resetPendingSends();
});

describe("pending sends persistence", () => {
  it("persists_only_the_listed_fields", () => {
    putPendingSend(entry());
    updatePendingSend("p1", { previewExpired: true });
    const stored = JSON.parse(window.localStorage.getItem(STORAGE_KEY)!);
    expect(stored).toEqual([
      {
        signature: "Sig1",
        previewId: "p1",
        network: "mainnet",
        from: "From1",
        to: "To1",
        amountDisplay: "1.5",
        symbol: "SOL",
        createdAt: NOW,
        kind: "failed",
      },
    ]);
  });

  it("restores_recent_entries_and_drops_old_or_malformed", () => {
    putPendingSend(entry({ previewId: "fresh", createdAt: NOW - 60_000 }));
    putPendingSend(entry({ previewId: "old", createdAt: NOW - MAX_RESTORE_AGE_MS - 1 }));
    putPendingSend(entry({ previewId: "nosig", signature: null, kind: "sent", network: "devnet" }));
    const raw = JSON.parse(window.localStorage.getItem(STORAGE_KEY)!);
    window.localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify([...raw, { previewId: "bad", network: "testnet" }, 42]),
    );
    // Simulates an app restart: memory is gone, storage remains.
    restorePendingSends(NOW);
    expect(getPendingSends().map((e) => e.previewId)).toEqual(["fresh", "nosig"]);
    expect(getPendingSends()[1]).toEqual(
      entry({ previewId: "nosig", signature: null, kind: "sent", network: "devnet" }),
    );
    // The dropped ones are gone from storage too.
    expect(JSON.parse(window.localStorage.getItem(STORAGE_KEY)!)).toHaveLength(2);
  });

  it("survives_unreadable_storage", () => {
    window.localStorage.setItem(STORAGE_KEY, "{not json");
    restorePendingSends(NOW);
    expect(getPendingSends()).toEqual([]);
  });
});
