import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { setNetwork, type Network } from "../../api";
import { NetworkBadge } from "../../components/NetworkBadge";
import { Banner, Card, ConfirmDialog } from "../../components/ui";
import { errorMessage } from "../../lib/errors";
import { STATUS_KEY } from "../../lib/queryClient";
import { useAction } from "../../lib/useAction";

export const MAINNET_CONFIRM = "Switch to mainnet? Transactions there use real funds.";

const OPTIONS: { value: Network; label: string }[] = [
  { value: "devnet", label: "Devnet" },
  { value: "mainnet", label: "Mainnet" },
];

export function NetworkSection({ network }: { network: Network }) {
  const client = useQueryClient();
  const change = useAction(setNetwork);
  const [confirming, setConfirming] = useState(false);

  const apply = async (next: Network) => {
    const res = await change.run(next);
    setConfirming(false);
    if (res.ok) {
      // Status first (the badge and every network-scoped query key follow it),
      // then everything else: balances, ledger and settings are per network.
      await client.invalidateQueries({ queryKey: STATUS_KEY });
      await client.invalidateQueries();
    }
  };

  const pick = (next: Network) => {
    if (next === network || change.busy) return;
    if (next === "mainnet") setConfirming(true);
    else void apply(next);
  };

  return (
    <Card title="Network" aria-label="Network" actions={<NetworkBadge network={network} />}>
      <div className="stack-sm">
        <fieldset className="segmented" aria-label="Network" disabled={change.busy}>
          {OPTIONS.map((o) => (
            <label key={o.value}>
              <input
                type="radio"
                name="network"
                checked={network === o.value}
                onChange={() => pick(o.value)}
              />
              {o.label}
            </label>
          ))}
        </fieldset>
        <p className="muted text-sm">
          Devnet is a test network; its tokens have no value. Mainnet uses real funds.
        </p>
        {change.error != null && (
          <Banner tone="danger" title="Could not switch the network.">
            {errorMessage(change.error)}
          </Banner>
        )}
      </div>
      <ConfirmDialog
        open={confirming}
        title="Switch to mainnet?"
        confirmLabel="Switch to mainnet"
        tone="danger"
        busy={change.busy}
        onConfirm={() => apply("mainnet")}
        onCancel={() => setConfirming(false)}
      >
        <p>{MAINNET_CONFIRM}</p>
      </ConfirmDialog>
    </Card>
  );
}
