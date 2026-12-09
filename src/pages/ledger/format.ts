// Pure helpers for the ledger page.

/** Tooltip / label text for a row's `priceSource`. */
export function priceSourceText(source: string): string {
  switch (source) {
    case "coingecko":
      return "Daily price from CoinGecko";
    case "imported":
      return "Imported price";
    case "assumed_peg":
      return "Stablecoin valued at $1.00 (assumed)";
    case "pending":
      return "Price pending";
    default:
      return "Price unavailable";
  }
}

function localDayStart(date: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  if (!m) return null;
  return new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]), 0, 0, 0, 0).getTime() / 1000;
}

/**
 * `<input type="date">` values (local calendar days) to inclusive unix-second
 * bounds: `from` is the start of its local day, `to` the last second of its
 * local day. Empty/invalid = no bound.
 */
export function dateRangeToUnix(from: string, to: string): { from: number | null; to: number | null } {
  const start = localDayStart(from);
  let end: number | null = null;
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(to);
  if (m) {
    end = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]) + 1, 0, 0, 0, 0).getTime() / 1000 - 1;
  }
  return { from: start, to: end };
}

const dateFmt = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

/** Local date/time for a block time; "—" when unknown. */
export function formatBlockTime(t: number | null): string {
  return t === null ? "—" : dateFmt.format(new Date(t * 1000));
}

export const shortAddress = (a: string) => (a.length > 10 ? `${a.slice(0, 4)}…${a.slice(-4)}` : a);

/** Display symbol; unverified mints are flagged. */
export function displaySymbol(symbol: string): string {
  return symbol.startsWith("UNVERIFIED:") ? "Unverified token" : symbol;
}
