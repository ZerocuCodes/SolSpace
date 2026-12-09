/**
 * Masks an RPC URL for display: keeps scheme and host, hides credentials,
 * path, query and fragment (providers put API keys there).
 * `https://mainnet.helius-rpc.com/?api-key=…` → `https://mainnet.helius-rpc.com/…`
 */
export function maskRpcUrl(raw: string): string {
  let u: URL;
  try {
    u = new URL(raw);
  } catch {
    return "•••";
  }
  const base = `${u.protocol}//${u.host}`;
  const hasMore = (u.pathname && u.pathname !== "/") || u.search || u.hash;
  return hasMore ? `${base}/…` : base;
}

/**
 * Mirrors the backend rule: `https://<host>` anywhere, `http://` only for
 * localhost / 127.0.0.1 (local validators); no credentials in the URL.
 */
export function isValidRpcUrl(raw: string): boolean {
  try {
    const u = new URL(raw);
    if (!u.hostname || u.username || u.password) return false;
    if (u.protocol === "https:") return true;
    return u.protocol === "http:" && (u.hostname === "localhost" || u.hostname === "127.0.0.1");
  } catch {
    return false;
  }
}
