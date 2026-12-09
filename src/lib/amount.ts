// Amount formatting from base-unit decimal strings. BigInt string math only:
// lamports and token amounts can exceed 2^53, so floats are never involved.

function group(intPart: string): string {
  return intPart.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

/**
 * Formats base units as a decimal, truncating (never rounding up) to
 * `maxFraction` places. Trailing zeros are trimmed unless `fixed`. A non-zero
 * amount smaller than the shown precision renders as "<0.0001".
 */
export function formatUnits(
  amount: string,
  decimals: number,
  maxFraction: number,
  fixed = false,
): string {
  let raw: bigint;
  try {
    raw = BigInt(amount);
  } catch {
    return "—";
  }
  const negative = raw < 0n;
  if (negative) raw = -raw;
  const digits = raw.toString().padStart(decimals + 1, "0");
  const intPart = digits.slice(0, digits.length - decimals);
  const frac = digits.slice(digits.length - decimals);
  const shown = frac.slice(0, maxFraction);
  const trimmed = fixed ? shown.padEnd(maxFraction, "0") : shown.replace(/0+$/, "");
  const sign = negative ? "-" : "";
  if (raw > 0n && BigInt(intPart) === 0n && /^0*$/.test(shown) && maxFraction > 0) {
    return `${sign}<0.${"0".repeat(maxFraction - 1)}1`;
  }
  return sign + group(intPart) + (trimmed ? `.${trimmed}` : "");
}

/** Full-precision decimal (for tooltips). */
export function formatExact(amount: string, decimals: number): string {
  return formatUnits(amount, decimals, decimals);
}

/** Card display amount: SOL up to 4 decimals, tokens 2 decimals. */
export function formatAssetAmount(a: { asset: string; decimals: number; amount: string }): string {
  return a.asset === "SOL"
    ? formatUnits(a.amount, a.decimals, 4)
    : formatUnits(a.amount, a.decimals, 2, true);
}

/** Card display: amount and symbol (see `formatAssetAmount`). */
export function formatAsset(a: { asset: string; symbol: string; decimals: number; amount: string }): string {
  return `${formatAssetAmount(a)} ${a.symbol}`;
}

const usd = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" });

export function formatUsd(v: number | null | undefined): string {
  return v === null || v === undefined || !Number.isFinite(v) ? "—" : usd.format(v);
}

/**
 * Parses a typed decimal ("1.5", ".25", "3.") into base units, truncating
 * digits past `decimals`. `null` if it is not a plain decimal.
 */
export function parseUnits(text: string, decimals: number): bigint | null {
  const v = text.trim();
  if (!/^\d*\.?\d*$/.test(v) || !/\d/.test(v)) return null;
  const [int, frac = ""] = v.split(".");
  const digits = (int || "0") + frac.slice(0, decimals).padEnd(decimals, "0");
  return BigInt(digits);
}

/** Base units as a plain decimal (no grouping, trailing zeros trimmed), e.g. "0.0125". */
export function unitsToPlain(raw: bigint, decimals: number): string {
  const digits = raw.toString().padStart(decimals + 1, "0");
  const int = digits.slice(0, digits.length - decimals);
  const frac = digits.slice(digits.length - decimals).replace(/0+$/, "");
  return frac ? `${int}.${frac}` : int;
}

/** USD value of `raw` base units at `price` per whole token. */
export function unitsToUsd(raw: bigint, decimals: number, price: number): number {
  return (Number(raw) / 10 ** decimals) * price;
}

/**
 * Base units worth `usd` at `price` per whole token, truncated (never more
 * than the USD amount). `null` when it cannot be computed exactly enough.
 */
export function usdToUnits(usd: number, decimals: number, price: number): bigint | null {
  if (!Number.isFinite(usd) || usd < 0 || !Number.isFinite(price) || price <= 0) return null;
  const units = Math.floor((usd / price) * 10 ** decimals);
  return Number.isSafeInteger(units) ? BigInt(units) : null;
}
