import { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { onSyncProgress, syncHistory, type SyncProgress, type SyncResult } from "../../api";
import { Banner, Button } from "../../components/ui";
import { errorMessage } from "../../lib/errors";
import { PORTFOLIO_PREFIX } from "../../lib/queryClient";
import { useAction } from "../../lib/useAction";
import { LABELS_KEY, LEDGER_PREFIX } from "./LedgerTable";
import { shortAddress } from "./format";

export const PARTIAL_SYNC = "Partially synced — try again later";
export const pendingText = (n: number) =>
  `${n} transaction${n === 1 ? "" : "s"} couldn't be loaded yet; they'll be retried on the next sync.`;

/** Sync button + progress + result notices. Syncs once when mounted. */
export function SyncPanel({ accountNames }: { accountNames: Map<string, string> }) {
  const client = useQueryClient();
  const sync = useAction(syncHistory);
  const [progress, setProgress] = useState<SyncProgress | null>(null);
  const [result, setResult] = useState<SyncResult | null>(null);
  const autoStarted = useRef(false);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    Promise.resolve(onSyncProgress((p) => setProgress(p)))
      .then((un) => {
        if (cancelled) un?.();
        else unlisten = un;
      })
      .catch(() => {
        // No progress events: the sync still runs and reports its result.
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const run = async () => {
    setProgress(null);
    const res = await sync.run();
    setProgress(null);
    if (res.ok) {
      setResult(res.value);
      await Promise.all([
        client.invalidateQueries({ queryKey: LEDGER_PREFIX }),
        client.invalidateQueries({ queryKey: LABELS_KEY }),
        client.invalidateQueries({ queryKey: PORTFOLIO_PREFIX }),
      ]);
    }
  };
  const runRef = useRef(run);
  useEffect(() => {
    runRef.current = run;
  });

  // Auto-sync on open: once per mount (the ref also absorbs StrictMode's double effect).
  useEffect(() => {
    if (autoStarted.current) return;
    autoStarted.current = true;
    void runRef.current();
  }, []);

  const name = progress ? (accountNames.get(progress.address) ?? shortAddress(progress.address)) : null;

  return (
    <div className="stack-sm">
      <div className="row">
        <Button variant="primary" onClick={run} busy={sync.busy}>
          {sync.busy ? "Syncing…" : "Sync"}
        </Button>
        {sync.busy && (
          <span className="muted text-sm" aria-live="polite">
            {progress
              ? progress.checked === 0
                ? `${name}: starting… (${progress.newTransactions} new so far)`
                : `${name}: ${progress.checked} checked, ${progress.newTransactions} new so far`
              : "Checking for new transactions…"}
          </span>
        )}
        {!sync.busy && result && !result.incomplete && (
          <span className="muted text-sm" aria-live="polite">
            {result.newTransactions === 0
              ? "Up to date."
              : `${result.newTransactions} new transaction${result.newTransactions === 1 ? "" : "s"}.`}
          </span>
        )}
      </div>
      {sync.busy && <div className="progress" aria-hidden="true" />}
      {sync.error != null && (
        <Banner tone="danger" title="Sync failed.">
          {errorMessage(sync.error)}
        </Banner>
      )}
      {result?.incomplete && <Banner tone="warn">{PARTIAL_SYNC}</Banner>}
      {result && result.pending > 0 && (
        <Banner tone="info" alert={false}>
          {pendingText(result.pending)}
        </Banner>
      )}
      {result?.pricesUpdating && (
        <p className="muted text-sm" aria-live="polite">
          Prices updating in the background…
        </p>
      )}
    </div>
  );
}
