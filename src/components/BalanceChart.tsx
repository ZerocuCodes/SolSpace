// "Price changes" chart under the total balance: what the CURRENT holdings
// were worth over the last 24 hours at each SOL price. SOL moves with the
// price; stablecoins count at $1 (the rest of the total) and stay flat.
// Mainnet only: devnet SOL has no price.

import { useMemo, useRef, useState, type PointerEvent } from "react";
import { useQuery } from "@tanstack/react-query";
import { getPriceChart, type Portfolio } from "../api";
import { formatUsd } from "../lib/amount";
import { forNetwork } from "../lib/queryClient";

export const PRICE_CHART_PREFIX = ["priceChart"] as const;
const REFRESH_MS = 5 * 60_000;

/** SVG drawing box; the SVG stretches to the card width. */
const W = 600;
const H = 120;
const PAD = 6;

const pct = new Intl.NumberFormat("en-US", {
  style: "percent",
  minimumFractionDigits: 2,
  maximumFractionDigits: 2,
  signDisplay: "exceptZero",
});
const time = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });

export interface ValuePoint {
  time: number;
  /** Price of SOL at `time`. */
  sol: number;
  /** Value of the current holdings at that price. */
  value: number;
}

/** Total SOL held across every account of `p` (hidden ones too, like the total). */
export function solHeld(p: Portfolio): number {
  let lamports = 0n;
  for (const a of p.accounts) {
    for (const b of a.assets) {
      if (b.asset === "SOL" && /^\d+$/.test(b.amount)) lamports += BigInt(b.amount);
    }
  }
  return Number(lamports) / 1e9;
}

/**
 * The value series; the current spot price is appended as the last point so
 * the line ends at the total shown above it. `null` without prices.
 */
export function valueSeries(
  p: Portfolio,
  points: { time: number; usd: number }[],
  now = Date.now(),
): ValuePoint[] | null {
  if (p.totalUsd === null || p.solUsd === null || points.length < 2) return null;
  const sol = solHeld(p);
  const other = p.totalUsd - sol * p.solUsd;
  const all = [...points.filter((x) => x.time < now), { time: now, usd: p.solUsd }];
  return all.map((x) => ({ time: x.time, sol: x.usd, value: sol * x.usd + other }));
}

function signedUsd(v: number) {
  const s = formatUsd(Math.abs(v));
  return v > 0 ? `+${s}` : v < 0 ? `−${s}` : s;
}

export function BalanceChart({ portfolio }: { portfolio: Portfolio }) {
  const network = portfolio.network;
  const chart = useQuery({
    queryKey: [...PRICE_CHART_PREFIX, network],
    queryFn: () => forNetwork(network, getPriceChart),
    enabled: network === "mainnet",
    refetchInterval: REFRESH_MS,
  });
  const [hover, setHover] = useState<number | null>(null);
  const svgRef = useRef<SVGSVGElement>(null);

  const series = useMemo(
    () => (chart.data ? valueSeries(portfolio, chart.data.points) : null),
    [chart.data, portfolio],
  );

  if (network !== "mainnet" || portfolio.totalUsd === null) return null;
  if (!series) {
    if (chart.isError) {
      return <p className="muted text-sm">24-hour price changes are unavailable right now.</p>;
    }
    return null;
  }

  const first = series[0];
  const last = series[series.length - 1];
  const change = last.value - first.value;
  const changePct = first.value > 0 ? change / first.value : 0;
  const solPct = first.sol > 0 ? (last.sol - first.sol) / first.sol : 0;
  const trend = change > 0 ? "up" : change < 0 ? "down" : "flat";

  const t0 = first.time;
  const span = Math.max(1, last.time - t0);
  const values = series.map((s) => s.value);
  const lo = Math.min(...values);
  const hi = Math.max(...values);
  const range = hi - lo || 1;
  const x = (t: number) => ((t - t0) / span) * W;
  const y = (v: number) => (hi === lo ? H / 2 : PAD + (1 - (v - lo) / range) * (H - 2 * PAD));
  const line = series.map((s, i) => `${i ? "L" : "M"}${x(s.time).toFixed(1)},${y(s.value).toFixed(1)}`).join("");
  const area = `${line}L${W},${H}L0,${H}Z`;

  const onMove = (e: PointerEvent<SVGSVGElement>) => {
    const box = svgRef.current?.getBoundingClientRect();
    if (!box || box.width === 0) return;
    const t = t0 + ((e.clientX - box.left) / box.width) * span;
    let best = 0;
    for (let i = 1; i < series.length; i++) {
      if (Math.abs(series[i].time - t) < Math.abs(series[best].time - t)) best = i;
    }
    setHover(best);
  };

  const shown = hover === null ? null : series[hover];
  const summary = `Over 24 hours your current balance went from ${formatUsd(first.value)} to ${formatUsd(
    last.value,
  )} (${signedUsd(change)}, ${pct.format(changePct)}).`;

  return (
    <div className={`balance-chart balance-chart-${trend}`} data-testid="balance-chart">
      <div className="row row-between balance-chart-head">
        {shown ? (
          <span className="text-sm" aria-live="polite">
            <span className="num">{formatUsd(shown.value)}</span>
            <span className="muted">
              {" "}
              · {time.format(shown.time)} · SOL {formatUsd(shown.sol)}
            </span>
          </span>
        ) : (
          <span className="text-sm">
            <span className="balance-chart-change num" data-testid="balance-change">
              {signedUsd(change)} ({pct.format(changePct)})
            </span>
            <span className="muted"> past 24 hours</span>
          </span>
        )}
        <span className="muted text-xs">SOL {pct.format(solPct)}</span>
      </div>
      <svg
        ref={svgRef}
        className="balance-chart-svg"
        viewBox={`0 0 ${W} ${H}`}
        preserveAspectRatio="none"
        role="img"
        aria-label={summary}
        onPointerMove={onMove}
        onPointerLeave={() => setHover(null)}
      >
        <defs>
          <linearGradient id="balance-chart-fill" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="currentColor" stopOpacity="0.28" />
            <stop offset="100%" stopColor="currentColor" stopOpacity="0" />
          </linearGradient>
        </defs>
        <line
          className="balance-chart-base"
          x1="0"
          x2={W}
          y1={y(first.value)}
          y2={y(first.value)}
          vectorEffect="non-scaling-stroke"
        />
        <path d={area} fill="url(#balance-chart-fill)" stroke="none" />
        <path d={line} className="balance-chart-line" vectorEffect="non-scaling-stroke" />
        {shown && (
          <line
            className="balance-chart-cursor"
            x1={x(shown.time)}
            x2={x(shown.time)}
            y1="0"
            y2={H}
            vectorEffect="non-scaling-stroke"
          />
        )}
      </svg>
      <div className="row row-between muted text-xs">
        <span>{time.format(first.time)}</span>
        <span>Now</span>
      </div>
    </div>
  );
}
