// Swap page: form -> Jupiter quote -> PIN -> sent

import { useEffect, useRef, useState, type FormEvent } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  confirmSwap,
  getPortfolio,
  listAccounts,
  prepareSwap,
  syncHistory,
  type AssetBalance,
  type SwapPreview,
  type WalletError,
} from "../api";
import { AccountPicker } from "../components/AccountPicker";
import { AmountInput, checkAmount } from "../components/AmountInput";
import { AuthModal } from "../components/AuthModal";
import { NetworkBadge } from "../components/NetworkBadge";
import { TokenIcon } from "../components/TokenIcon";
import { Banner, Button, Card, PageSpinner, Spinner } from "../components/ui";
import { formatAssetAmount, formatExact } from "../lib/amount";
import { errorKind, errorMessage, isLockedError } from "../lib/errors";
import { forNetwork, markLocked, PORTFOLIO_PREFIX, portfolioKey } from "../lib/queryClient";
import { useAction } from "../lib/useAction";
import { useAppStatus } from "../lib/useAppStatus";
import { ExplorerButton, NetworkBanner, SignatureBlock, useTxStatusPoll } from "./Send";

const SLIPPAGES = [10, 50, 100];

type Phase =
  | { kind: "form" }
  | { kind: "quote"; preview: SwapPreview }
  | { kind: "failed"; preview: SwapPreview; signature: string | null; message: string }
  | { kind: "sent"; preview: SwapPreview; signature: string };

const inText = (p: SwapPreview) => `${formatExact(p.inAmountRaw, p.inputDecimals)} ${p.inputSymbol}`;
const outText = (p: SwapPreview, raw = p.outAmountRaw) =>
  `${formatExact(raw, p.outputDecimals)} ${p.outputSymbol}`;

function rateText(p: SwapPreview) {
  const amountIn = Number(p.inAmountRaw) / 10 ** p.inputDecimals;
  const amountOut = Number(p.outAmountRaw) / 10 ** p.outputDecimals;
  if (!amountIn) return "—";
  const rate = amountOut / amountIn;
  let digits = 6;
  if (rate >= 1) digits = 4;
  return `1 ${p.inputSymbol} ≈ ${rate.toLocaleString(undefined, { maximumFractionDigits: digits })} ${p.outputSymbol}`;
}

export function SwapPage() {
  const { data: status } = useAppStatus();
  const network = status?.network;
  const accounts = useQuery({ queryKey: ["accounts"], queryFn: listAccounts });
  const portfolio = useQuery({
    queryKey: portfolioKey(network),
    queryFn: () => forNetwork(network, getPortfolio),
    enabled: !!network,
  });

  const [from, setFrom] = useState<string | null>(null);
  const [inAsset, setInAsset] = useState("SOL");
  const [outAsset, setOutAsset] = useState<string | null>(null);
  const [amount, setAmount] = useState("");
  const [max, setMax] = useState(false);
  const [slippage, setSlippage] = useState(50);
  const [amountError, setAmountError] = useState<string | null>(null);
  const [formError, setFormError] = useState<{ title: string; text: string } | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const [phase, setPhase] = useState<Phase>({ kind: "form" });
  const [asking, setAsking] = useState(false);
  const [confirmError, setConfirmError] = useState<string | null>(null);
  const [blocked, setBlocked] = useState(false);

  const prepare = useAction(prepareSwap);
  const confirm = useAction(confirmSwap);
  const inFlight = useRef(false);

  const all = accounts.data ?? [];
  const visible = all.filter((a) => !a.hidden);
  let selectable = visible;
  if (selectable.length === 0) selectable = all;
  const account = selectable.find((a) => a.address === from) ?? selectable[0];
  const balances = portfolio.data?.accounts.find((a) => a.address === account?.address);
  const assets: AssetBalance[] = balances?.assets ?? [];
  const input = assets.find((a) => a.asset === inAsset) ?? assets[0];
  const outputs = assets.filter((a) => a.asset !== input?.asset);
  const output = outputs.find((a) => a.asset === outAsset) ?? outputs[0];

  // quote went stale under a network switch
  useEffect(() => {
    if (phase.kind !== "quote") return;
    if (network && phase.preview.network !== network) {
      setPhase({ kind: "form" });
      setAsking(false);
      setNotice("The network changed. Get a new quote.");
    }
  }, [network, phase]);

  const toForm = (msg: string | null) => {
    setAsking(false);
    setConfirmError(null);
    setBlocked(false);
    setNotice(msg);
    setPhase({ kind: "form" });
  };

  const getQuote = async (e?: FormEvent) => {
    e?.preventDefault();
    if (!account || !input || !output || !network || prepare.busy) return;
    const aErr = checkAmount(amount, max);
    setAmountError(aErr);
    setFormError(null);
    if (aErr) return;
    setNotice(null);
    const res = await prepare.run({
      network,
      from: account.address,
      inputAsset: input.asset,
      outputAsset: output.asset,
      amount: max ? "" : amount.trim(),
      max,
      slippageBps: slippage,
    });
    if (res.ok) {
      setConfirmError(null);
      setBlocked(false);
      setPhase({ kind: "quote", preview: res.value });
      return;
    }
    const msg = errorMessage(res.error);
    switch (errorKind(res.error)) {
      case "InvalidAmount":
        setAmountError(msg);
        break;
      case "SimulationFailed":
        setFormError({ title: "This swap would fail.", text: msg });
        break;
      case "Locked":
        break;
      default:
        setFormError({ title: "Could not get a quote.", text: msg });
    }
  };

  // true = done, close the dialog
  const runSwap = async (preview: SwapPreview, secret: string) => {
    if (inFlight.current) return false;
    inFlight.current = true;
    setConfirmError(null);
    const res = await confirm.run(preview.previewId, secret);
    inFlight.current = false;
    if (res.ok) {
      setPhase({ kind: "sent", preview, signature: res.value });
      return true;
    }
    const err = res.error;
    switch (errorKind(err)) {
      case "SendFailed": {
        let sig = (err as WalletError).signature ?? null;
        if (!sig && phase.kind === "failed") sig = phase.signature;
        setPhase({ kind: "failed", preview, signature: sig, message: errorMessage(err) });
        return true;
      }
      case "NotFound":
        if (phase.kind === "failed") {
          setBlocked(true);
          setConfirmError("This quote expired, so it can't be sent again. Check the status first.");
          return false;
        }
        toForm("That quote expired. Get a new one.");
        return true;
      case "SignerMismatch":
        setBlocked(true);
        setConfirmError("This account's key doesn't match. Nothing was signed.");
        return false;
      case "Locked":
        return true;
      default:
        setConfirmError(errorMessage(err));
        return false;
    }
  };

  if (phase.kind === "quote") {
    const p = phase.preview;
    return (
      <div className="page stack">
        <h1>Review swap</h1>
        <NetworkBanner network={p.network} />
        <Card>
          <form
            className="stack"
            onSubmit={(e) => {
              e.preventDefault();
              if (confirm.busy || blocked) return;
              setConfirmError(null);
              setAsking(true);
            }}
          >
            <dl className="send-details">
              <dt>You pay</dt>
              <dd>
                <span className="num send-amount">
                  {formatExact(p.inAmountRaw, p.inputDecimals)}{" "}
                  <TokenIcon asset={p.inputAsset} symbol={p.inputSymbol} network={p.network} />
                  {p.inputSymbol}
                </span>
              </dd>
              <dt>You get</dt>
              <dd>
                <span className="num swap-out">
                  ≈ {formatExact(p.outAmountRaw, p.outputDecimals)}{" "}
                  <TokenIcon asset={p.outputAsset} symbol={p.outputSymbol} network={p.network} />
                  {p.outputSymbol}
                </span>
                <span className="muted text-sm">At least {outText(p, p.minOutRaw)}</span>
              </dd>
            </dl>
            <dl className="swap-quote">
              <dt>Rate</dt>
              <dd className="num">{rateText(p)}</dd>
              <dt>Price impact</dt>
              <dd className="num">{p.priceImpactPct < 0.01 ? "< 0.01%" : `${p.priceImpactPct.toFixed(2)}%`}</dd>
              <dt>Max slippage</dt>
              <dd className="num">{(p.slippageBps / 100).toFixed(2)}%</dd>
              <dt>Route</dt>
              <dd>{p.route.join(" → ") || "—"}</dd>
              <dt>Network fee</dt>
              <dd className="num">{formatExact(p.feeLamports, 9)} SOL</dd>
              <dt>App fee</dt>
              <dd>None</dd>
            </dl>
            {p.priceImpactPct >= 1 && (
              <Banner tone="warn">
                High price impact ({p.priceImpactPct.toFixed(2)}%). You'll get noticeably less than the market rate.
              </Banner>
            )}
            {!asking && confirmError && <p className="field-error">{confirmError}</p>}
            <div className="row row-end">
              <Button onClick={() => toForm(null)} disabled={confirm.busy}>
                Back
              </Button>
              <Button onClick={() => void getQuote()} busy={prepare.busy} disabled={confirm.busy}>
                Refresh quote
              </Button>
              <Button type="submit" variant="danger" busy={confirm.busy} disabled={blocked} autoFocus>
                Swap
              </Button>
            </div>
          </form>
        </Card>
        <AuthModal
          open={asking}
          title="Approve swap"
          tone="danger"
          confirmLabel="Swap"
          busy={confirm.busy}
          blocked={blocked}
          error={confirmError}
          onSubmit={async (secret) => {
            if (await runSwap(p, secret)) setAsking(false);
          }}
          onCancel={() => setAsking(false)}
        >
          <p className="num">
            {inText(p)} → ≈ {outText(p)}
          </p>
        </AuthModal>
      </div>
    );
  }

  if (phase.kind === "failed" && network) {
    return (
      <SwapFailed
        preview={phase.preview}
        signature={phase.signature}
        message={phase.message}
        busy={confirm.busy}
        blocked={blocked}
        error={confirmError}
        onClearError={() => setConfirmError(null)}
        onRetry={(secret) => runSwap(phase.preview, secret)}
        onLanded={(sig) => setPhase({ kind: "sent", preview: phase.preview, signature: sig })}
      />
    );
  }

  if (phase.kind === "sent") {
    return (
      <SwapSent
        preview={phase.preview}
        signature={phase.signature}
        onDone={() => {
          setAmount("");
          setMax(false);
          toForm(null);
        }}
      />
    );
  }

  if (accounts.isPending || !status || portfolio.isPending) return <PageSpinner />;

  if (status.network !== "mainnet") {
    return (
      <div className="page stack">
        <div className="row row-between">
          <h1>Swap</h1>
          <NetworkBadge network={status.network} />
        </div>
        <Banner tone="info" alert={false}>
          Swaps run on Mainnet through Jupiter. Devnet has no swap routes. Switch to Mainnet in Settings to swap.
        </Banner>
      </div>
    );
  }

  if (!accounts.data || portfolio.isError) {
    return (
      <div className="page stack">
        <h1>Swap</h1>
        <Banner tone="danger" title="Could not load balances.">
          {errorMessage(accounts.error ?? portfolio.error)}
        </Banner>
        <Button
          onClick={() => {
            void accounts.refetch();
            void portfolio.refetch();
          }}
        >
          Try again
        </Button>
      </div>
    );
  }

  return (
    <div className="page stack">
      <div className="row row-between">
        <h1>Swap</h1>
        <NetworkBadge network={status.network} />
      </div>
      {notice && <Banner tone="warn">{notice}</Banner>}
      {!account || !input || !output ? (
        <p className="muted">No accounts yet.</p>
      ) : (
        <Card>
          <form className="stack" onSubmit={getQuote} noValidate>
            <AccountPicker label="Account" accounts={selectable} value={account.address} onChange={setFrom} />
            <AssetSelect
              id="swap-in"
              label="You pay"
              assets={assets}
              value={input.asset}
              onChange={(v) => {
                setInAsset(v);
                if (v === output.asset) setOutAsset(input.asset);
                setAmountError(null);
              }}
            />
            <AmountInput
              value={amount}
              max={max}
              symbol={input.symbol}
              asset={input.asset}
              network={status.network}
              error={amountError}
              hint={input.asset === "SOL" ? "About 0.006 SOL stays back for fees." : undefined}
              onChange={(v) => {
                setAmount(v);
                setAmountError(null);
              }}
              onMaxChange={(v) => {
                setMax(v);
                setAmountError(null);
              }}
            />
            <Button
              className="swap-flip"
              variant="ghost"
              aria-label="Switch assets"
              onClick={() => {
                setInAsset(output.asset);
                setOutAsset(input.asset);
                setAmount("");
                setMax(false);
                setAmountError(null);
              }}
            >
              ⇅ Switch
            </Button>
            <AssetSelect
              id="swap-out"
              label="You get"
              assets={outputs}
              value={output.asset}
              onChange={setOutAsset}
            />
            <div className="field">
              <span className="field-label">Max slippage</span>
              <div className="segmented" role="group" aria-label="Max slippage">
                {SLIPPAGES.map((bps) => (
                  <button
                    key={bps}
                    type="button"
                    aria-pressed={slippage === bps}
                    onClick={() => setSlippage(bps)}
                  >
                    {bps / 100}%
                  </button>
                ))}
              </div>
            </div>
            {formError && (
              <Banner tone="danger" title={formError.title}>
                {formError.text}
              </Banner>
            )}
            <p className="muted text-sm">
              Best route across Solana exchanges via Jupiter. No app fee, only the network fee.
            </p>
            <div className="row row-end">
              <Button type="submit" variant="primary" busy={prepare.busy}>
                Get quote
              </Button>
            </div>
          </form>
        </Card>
      )}
    </div>
  );
}

function AssetSelect({
  id,
  label,
  assets,
  value,
  onChange,
}: {
  id: string;
  label: string;
  assets: AssetBalance[];
  value: string;
  onChange: (asset: string) => void;
}) {
  const chosen = assets.find((a) => a.asset === value);
  return (
    <div className="field">
      <label htmlFor={id} className="field-label">
        {label}
      </label>
      <div className="icon-select">
        {chosen && <TokenIcon asset={chosen.asset} symbol={chosen.symbol} network="mainnet" size="1.5em" />}
        <select id={id} className="field-input" value={value} onChange={(e) => onChange(e.target.value)}>
          {assets.map((a) => (
            <option key={a.asset} value={a.asset}>
              {a.symbol} — {formatAssetAmount(a)}
            </option>
          ))}
        </select>
      </div>
    </div>
  );
}

function SwapFailed({
  preview,
  signature,
  message,
  busy,
  blocked,
  error,
  onClearError,
  onRetry,
  onLanded,
}: {
  preview: SwapPreview;
  signature: string | null;
  message: string;
  busy: boolean;
  blocked: boolean;
  error: string | null;
  onClearError: () => void;
  onRetry: (secret: string) => Promise<boolean>;
  onLanded: (sig: string) => void;
}) {
  const [asking, setAsking] = useState(false);
  const poll = useTxStatusPoll();
  const polling = poll.state.kind === "pending";

  useEffect(() => {
    if (!signature) return;
    if (poll.state.kind === "confirmed" || poll.state.kind === "failed") onLanded(signature);
  }, [poll.state.kind, signature, onLanded]);

  return (
    <div className="page stack">
      <h1>Swap not confirmed</h1>
      <Banner tone="danger" title="We couldn't confirm the network received this swap.">
        It may still go through. Check its status before swapping again.
      </Banner>
      <Card className="no-glow">
        <div className="stack">
          <p className="num">
            {inText(preview)} → ≈ {outText(preview)}
          </p>
          {signature ? (
            <>
              <SignatureBlock signature={signature} />
              <div className="row">
                <ExplorerButton network={preview.network} signature={signature} />
              </div>
            </>
          ) : (
            <p className="muted">No signature was returned. Check the explorer for this account.</p>
          )}
          {message && <p className="muted text-sm">Details: {message}</p>}
          {polling && (
            <p className="row" role="status">
              <Spinner size="sm" label="" /> Checking status…
            </p>
          )}
          {poll.state.kind === "timeout" && (
            <Banner tone="warn">The network still doesn't know this swap. Check the explorer before retrying.</Banner>
          )}
          {!asking && error && <p className="field-error">{error}</p>}
          <div className="row row-end">
            <Button onClick={() => signature && poll.start(signature)} disabled={!signature || polling || busy}>
              Check status
            </Button>
            <Button
              variant="primary"
              busy={busy}
              disabled={blocked || polling}
              onClick={() => {
                onClearError();
                setAsking(true);
              }}
            >
              Try again
            </Button>
          </div>
        </div>
      </Card>
      <AuthModal
        open={asking}
        title="Try the swap again"
        confirmLabel="Swap again"
        tone="danger"
        busy={busy}
        blocked={blocked}
        error={error}
        onSubmit={async (secret) => {
          if (await onRetry(secret)) setAsking(false);
        }}
        onCancel={() => setAsking(false)}
      >
        <p className="muted text-sm">Signs the same transaction again, so it can't swap twice.</p>
      </AuthModal>
    </div>
  );
}

function SwapSent({
  preview,
  signature,
  onDone,
}: {
  preview: SwapPreview;
  signature: string;
  onDone: () => void;
}) {
  const client = useQueryClient();
  const poll = useTxStatusPoll();
  const { start } = poll;
  const synced = useRef(false);

  useEffect(() => {
    start(signature);
  }, [signature, start]);

  const settled = poll.state.kind !== "pending" && poll.state.kind !== "idle";
  useEffect(() => {
    if (!settled || synced.current) return;
    synced.current = true;
    void client.invalidateQueries({ queryKey: PORTFOLIO_PREFIX });
    syncHistory().then(
      () => {
        void client.invalidateQueries({ queryKey: PORTFOLIO_PREFIX });
        void client.invalidateQueries({ queryKey: ["ledger"] });
      },
      (e: unknown) => {
        if (isLockedError(e)) markLocked(client);
      },
    );
  }, [settled, client]);

  return (
    <div className="page stack">
      <h1>Swap sent</h1>
      <Card>
        <div className="stack">
          <p className="num">
            {inText(preview)} → ≈ {outText(preview)}
          </p>
          <div aria-live="polite">
            {!settled && (
              <p className="row">
                <Spinner size="sm" label="" /> Waiting for confirmation…
              </p>
            )}
            {poll.state.kind === "confirmed" && (
              <Banner tone="success" title="Confirmed" alert={false}>
                Swap complete. Balances are refreshing.
              </Banner>
            )}
            {poll.state.kind === "failed" && (
              <Banner tone="danger" title="Failed">
                The swap failed on the network: {poll.state.error}. Nothing was swapped; the network fee was still
                charged.
              </Banner>
            )}
            {poll.state.kind === "timeout" && (
              <Banner tone="warn" title="Still pending — check the explorer">
                It may still be confirmed. Check the explorer before swapping again.
              </Banner>
            )}
          </div>
          <SignatureBlock signature={signature} />
          <div className="row row-end">
            <ExplorerButton network={preview.network} signature={signature} />
            <Button variant="primary" onClick={onDone}>
              New swap
            </Button>
          </div>
        </div>
      </Card>
    </div>
  );
}
