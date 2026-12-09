import type { Network } from "../api";

/** Always-visible network indicator: red MAINNET (real funds), grey DEVNET. */
export function NetworkBadge({ network }: { network: Network }) {
  return network === "mainnet" ? (
    <span className="badge badge-mainnet" title="Mainnet: real funds, transactions are final">
      MAINNET
    </span>
  ) : (
    <span className="badge badge-devnet" title="Devnet: test network, tokens have no value">
      DEVNET
    </span>
  );
}
