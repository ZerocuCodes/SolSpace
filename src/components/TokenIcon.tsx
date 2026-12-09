import type { Network } from "../api";
import pyusd from "../assets/tokens/pyusd-128.webp";
import sol from "../assets/tokens/sol-128.webp";
import usdc from "../assets/tokens/usdc-128.webp";
import usdt from "../assets/tokens/usdt-128.webp";

// Bundled emblems (128×128 copies of the owner-supplied originals next to
// them; CSP `img-src 'self' data:` allows them). Adding a token = one entry.
const ICONS: Record<string, string> = {
  SOL: sol,
  PYUSD: pyusd,
  USDC: usdc,
  USDT: usdt,
};

/**
 * Registry mints (`wallet_core::tokens`) → icon key. Tokens are identified by
 * mint, never by a symbol a mint could claim. Native SOL is matched by its
 * asset id "SOL" (not a mint).
 */
export const TOKEN_MINTS: Record<Network, Record<string, string>> = {
  mainnet: {
    EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v: "USDC",
    Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB: "USDT",
    "2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo": "PYUSD",
  },
  devnet: {
    "4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU": "USDC",
    CXk2AMBfi3TwaEL2468s6zP8xq9NxTXjp9gjMgzeUynM: "PYUSD",
  },
};

function iconFor(asset: string | undefined, symbol: string, network: Network | undefined) {
  if (asset === undefined) {
    // Only where no asset id is at hand (e.g. a stored pending send).
    return ICONS[symbol];
  }
  if (asset === "SOL") return ICONS.SOL;
  const nets: Network[] = network ? [network] : ["mainnet", "devnet"];
  for (const n of nets) {
    const key = TOKEN_MINTS[n][asset];
    if (key) return ICONS[key];
  }
  return undefined;
}

/**
 * The token's emblem, shown to the LEFT of its name. Decorative (the name
 * follows as text): `alt=""` + `aria-hidden`. Renders nothing (no gap) for a
 * token without an icon.
 */
export function TokenIcon({
  asset,
  symbol,
  network,
  size = "1.25em",
}: {
  /** "SOL" or a mint. Preferred over `symbol`. */
  asset?: string;
  symbol: string;
  /** Restricts mint matching to this network's registry. */
  network?: Network;
  size?: string;
}) {
  const src = iconFor(asset, symbol, network);
  if (!src) return null;
  return (
    <img
      src={src}
      alt=""
      aria-hidden="true"
      className="token-icon"
      width={16}
      height={16}
      style={{ width: size, height: size }}
      draggable={false}
    />
  );
}
