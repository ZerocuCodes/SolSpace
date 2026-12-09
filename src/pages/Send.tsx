// Send flow: form → prepare_send → confirmation (password) → confirm_send →
// status polling. The preview and the password live only in this page's
// local state (never in the react-query cache) and vanish on unmount.
//
// SendFailed contract: the transaction may or may not have landed. From the
// "failed" phase the only actions are "Check status" (poll the signature) and
// "Try sending again" (confirm_send with the SAME previewId). That phase never
// returns to the form or prepares a new send on its own.
//
// Unresolved sends (SendFailed, or submitted but not yet Confirmed/Failed)
// are also recorded in `lib/pendingSends` (module scope), so leaving the page
// or an auto-lock does not lose the signature and the same-preview retry: the
// form shows a "previous send may still be pending" panel for each entry.

import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import {
  confirmSend,
  listAccounts,
  getPortfolio,
  openExplorer,
  prepareSend,
  sendStatus,
  syncHistory,
  type AccountInfo,
  type AssetBalance,
  type Network,
  type SendPreview,
  type SendWarning,
  type WalletError,
} from "../api";
import { AmountInput, checkAmount } from "../components/AmountInput";
import { TokenIcon } from "../components/TokenIcon";
import { AccountPicker } from "../components/AccountPicker";
import { CopyButton } from "../components/CopyButton";
import { NetworkBadge } from "../components/NetworkBadge";
import { Banner, Button, Card, PageSpinner, Spinner, TextField } from "../components/ui";
import {
  formatAssetAmount,
  formatExact,
  formatUsd,
  parseUnits,
  unitsToPlain,
  unitsToUsd,
  usdToUnits,
} from "../lib/amount";
import { errorKind, errorMessage, isLockedError } from "../lib/errors";
import { AuthModal } from "../components/AuthModal";
import {
  putPendingSend,
  removePendingSend,
  updatePendingSend,
  usePendingSends,
  type PendingSend,
} from "../lib/pendingSends";
import { forNetwork, markLocked, PORTFOLIO_PREFIX, portfolioKey, STATUS_KEY } from "../lib/queryClient";
import { useAction } from "../lib/useAction";
import { useAppStatus } from "../lib/useAppStatus";
import { AddressBook, RECENT_PREFIX, useContacts } from "./send/AddressBook";

export const POLL_INTERVAL_MS = 2_000;
export const POLL_TIMEOUT_MS = 60_000;

export const MSG = {
  networkChanged: "The network changed. Review the transaction again.",
  expired: "This preview expired. Review the transaction again.",
  inProgress: "This transaction is already being sent.",
  wrongPassword: "Incorrect password.",
  signerMismatch: "This account's key doesn't match. The send was not signed.",
  noFeeSol: "Not enough SOL to pay the network fee.",
  sendFailed: "We couldn't confirm the network received this transaction.",
  stillPending: "Still pending — check the explorer",
  pendingTitle: "A previous send may still be pending",
  previewGone:
    "This preview expired, so it can't be sent again. Check the status or the explorer before starting a new send.",
  assetUnavailable: "The selected asset isn't available for this account/network.",
} as const;

const WARNING_TEXT: Record<Exclude<SendWarning, "InsufficientSolForFees">, string> = {
  OffCurveRecipient:
    "This address isn't a regular wallet (it's a program-derived address). Make sure the recipient expects funds here.",
  RecipientIsTokenAccount:
    "This address is a token account, not a wallet. Sending to it may make funds hard to recover.",
  RecipientIsMint: "This address is a token mint. Funds sent here are likely lost.",
  SendingToSelf: "You're sending to your own address.",
  KeepsRentReserve: "Max leaves a small SOL reserve so your token accounts stay usable.",
};

const SOL_ONLY: AssetBalance[] = [
  { asset: "SOL", symbol: "SOL", decimals: 9, amount: "0", usdValue: null },
];

const networkName = (n: Network) => (n === "mainnet" ? "Mainnet" : "Devnet");

const amountText = (p: SendPreview) => formatExact(p.amountRaw, p.decimals);

function pendingFrom(
  preview: SendPreview,
  signature: string | null,
  kind: PendingSend["kind"],
): PendingSend {
  return {
    previewId: preview.previewId,
    signature,
    network: preview.network,
    from: preview.from,
    to: preview.to,
    amountDisplay: amountText(preview),
    symbol: preview.symbol,
    createdAt: Date.now(),
    kind,
  };
}

/** After a send settles (fees were paid either way): refresh balances, sync the ledger. */
function refreshAfterSend(client: QueryClient) {
  const refresh = () => client.invalidateQueries({ queryKey: PORTFOLIO_PREFIX });
  void refresh();
  void client.invalidateQueries({ queryKey: RECENT_PREFIX });
  Promise.resolve()
    .then(() => syncHistory())
    .then(
      () => {
        void refresh();
        void client.invalidateQueries({ queryKey: ["ledger"] });
        void client.invalidateQueries({ queryKey: RECENT_PREFIX });
      },
      (e: unknown) => {
        if (isLockedError(e)) markLocked(client);
      },
    );
}

// ------------------------------------------------------------ status poll

type PollState =
  | { kind: "idle" }
  | { kind: "pending" }
  | { kind: "confirmed" }
  | { kind: "failed"; error: string }
  | { kind: "timeout" };

/**
 * Polls `send_status` every 2 s until confirmed/failed or 60 s. `NotFound`
 * and transient errors keep polling. Timers are cleared on stop/unmount.
 */
export function useTxStatusPoll() {
  const client = useQueryClient();
  const [state, setState] = useState<PollState>({ kind: "idle" });
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const generation = useRef(0);

  const stop = useCallback(() => {
    generation.current += 1;
    clearTimeout(timer.current);
  }, []);
  useEffect(() => stop, [stop]);

  const start = useCallback(
    (signature: string) => {
      stop();
      const mine = generation.current;
      const deadline = Date.now() + POLL_TIMEOUT_MS;
      setState({ kind: "pending" });
      const tick = async () => {
        let result: Awaited<ReturnType<typeof sendStatus>> | null = null;
        try {
          result = await sendStatus(signature);
        } catch (e) {
          if (isLockedError(e)) {
            markLocked(client);
            return;
          }
        }
        if (mine !== generation.current) return;
        if (result?.status === "confirmed" || result?.status === "finalized") {
          setState({ kind: "confirmed" });
        } else if (result?.status === "failed") {
          setState({ kind: "failed", error: result.error });
        } else if (Date.now() + POLL_INTERVAL_MS > deadline) {
          setState({ kind: "timeout" });
        } else {
          timer.current = setTimeout(tick, POLL_INTERVAL_MS);
        }
      };
      void tick();
    },
    [client, stop],
  );

  return { state, start, stop };
}

// ------------------------------------------------------------------ page

type Phase =
  | { kind: "form" }
  | { kind: "confirm"; preview: SendPreview }
  | { kind: "failed"; preview: SendPreview; signature: string | null; message: string }
  | { kind: "sent"; preview: SendPreview; signature: string };

interface ResolvedNote {
  id: string;
  tone: "success" | "danger";
  text: string;
}

export function SendPage() {
  const client = useQueryClient();
  const { data: status } = useAppStatus();
  const network = status?.network;
  const accounts = useQuery({ queryKey: ["accounts"], queryFn: listAccounts });
  const portfolio = useQuery({
    queryKey: portfolioKey(network),
    queryFn: () => forNetwork(network, getPortfolio),
    enabled: !!network,
  });
  const pending = usePendingSends();
  const contacts = useContacts();

  // Form fields (kept across Back / expired / network-changed).
  const [from, setFrom] = useState<string | null>(null);
  const [asset, setAsset] = useState("SOL");
  const [to, setTo] = useState("");
  const [amount, setAmount] = useState("");
  const [max, setMax] = useState(false);
  /** The typed amount is US dollars (only while the asset has a price). */
  const [inUsd, setInUsd] = useState(false);
  const [toError, setToError] = useState<string | null>(null);
  const [amountError, setAmountError] = useState<string | null>(null);
  const [formError, setFormError] = useState<{ title?: string; text: string } | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [assetNotice, setAssetNotice] = useState<string | null>(null);
  const [resolved, setResolved] = useState<ResolvedNote[]>([]);

  const [phase, setPhase] = useState<Phase>({ kind: "form" });
  const [confirmError, setConfirmError] = useState<string | null>(null);
  /** Confirm/retry may not be attempted again for this preview. */
  const [blocked, setBlocked] = useState(false);

  const prepare = useAction(prepareSend);
  const confirm = useAction(confirmSend);
  const confirmInFlight = useRef(false);

  // Derived form data (computed before any early return: the effect below needs it).
  const all = accounts.data ?? [];
  const visible = all.filter((a) => !a.hidden);
  const selectable = visible.length > 0 ? visible : all;
  const account = selectable.find((a) => a.address === from) ?? selectable[0];
  const balances = portfolio.data?.accounts.find((a) => a.address === account?.address);
  const assetList = balances?.assets.length ? balances.assets : SOL_ONLY;
  const assetIds = assetList.map((a) => a.asset).join(",");
  const selected = assetList.find((a) => a.asset === asset) ?? assetList[0];
  const assetsReady = !!accounts.data && !!network && !portfolio.isPending;
  const price = priceOf(selected, portfolio.data?.solUsd ?? null);
  const usdMode = inUsd && price !== null;
  // The token amount the typed text stands for (base units), if it parses.
  const typedUnits = usdMode
    ? usdTextToUnits(amount, selected.decimals, price)
    : parseUnits(amount, selected.decimals);

  const backToForm = useCallback((message: string | null) => {
    setConfirmError(null);
    setBlocked(false);
    setNotice(message);
    setPhase({ kind: "form" });
  }, []);

  // Discard an unconfirmed preview when the network changes under it.
  useEffect(() => {
    if (!network || phase.kind !== "confirm" || confirm.busy) return;
    if (phase.preview.network !== network) backToForm(MSG.networkChanged);
  }, [network, phase, confirm.busy, backToForm]);

  // Never silently swap the asset under a typed amount: reset both and say so.
  useEffect(() => {
    if (!assetsReady) return;
    if (!assetIds.split(",").includes(asset)) {
      setAsset(assetIds.split(",")[0]);
      setAmount("");
      setMax(false);
      setAmountError(null);
      setAssetNotice(MSG.assetUnavailable);
    }
  }, [assetsReady, assetIds, asset]);

  const onPendingResolved = useCallback((entry: PendingSend, outcome: PollState) => {
    const what = `${entry.amountDisplay} ${entry.symbol}`;
    setResolved((r) => [
      ...r.filter((n) => n.id !== entry.previewId),
      outcome.kind === "confirmed"
        ? { id: entry.previewId, tone: "success", text: "Previous send confirmed." }
        : {
            id: entry.previewId,
            tone: "danger",
            text: `Previous send of ${what} failed on the network${
              outcome.kind === "failed" ? `: ${outcome.error}` : ""
            }.`,
          },
    ]);
  }, []);

  // true = attempt is over, close the PIN dialog
  const runConfirm = async (preview: SendPreview, retry: boolean, secret: string) => {
    if (confirmInFlight.current) return false;
    confirmInFlight.current = true;
    setConfirmError(null);
    const res = await confirm.run(preview.previewId, secret);
    confirmInFlight.current = false;
    if (res.ok) {
      putPendingSend(pendingFrom(preview, res.value, "sent"));
      setPhase({ kind: "sent", preview, signature: res.value });
      return true;
    }
    const err = res.error;
    switch (errorKind(err)) {
      case "SendFailed": {
        const prev = phase.kind === "failed" ? phase.signature : null;
        const signature = (err as WalletError).signature ?? prev;
        putPendingSend(pendingFrom(preview, signature, "failed"));
        setPhase({ kind: "failed", preview, signature, message: errorMessage(err) });
        return true;
      }
      case "NotFound":
        if (retry) {
          updatePendingSend(preview.previewId, { previewExpired: true });
          setBlocked(true);
          setConfirmError(MSG.previewGone);
        } else backToForm(MSG.expired);
        break;
      case "NetworkMismatch":
        if (retry) {
          setConfirmError(
            `The network changed. Switch back to ${networkName(preview.network)} to check or retry this transaction.`,
          );
        } else backToForm(MSG.networkChanged);
        break;
      case "WrongPassword":
        setConfirmError(MSG.wrongPassword);
        break;
      case "SendInProgress":
        setConfirmError(MSG.inProgress);
        break;
      case "SignerMismatch":
        setBlocked(true);
        setConfirmError(MSG.signerMismatch);
        break;
      case "Locked":
        break;
      default:
        setConfirmError(errorMessage(err));
    }
    return false;
  };

  const nameOf = (addr: string) =>
    contacts.data?.find((c) => c.address === addr)?.name ?? all.find((a) => a.address === addr)?.name;

  // Non-form phases render first so a background refetch never unmounts them.
  if (phase.kind === "confirm") {
    return (
      <ConfirmView
        preview={phase.preview}
        account={all.find((a) => a.address === phase.preview.from)}
        usdPrice={(() => {
          const a = portfolio.data?.accounts
            .find((x) => x.address === phase.preview.from)
            ?.assets.find((x) => x.asset === phase.preview.asset);
          return a ? priceOf(a, portfolio.data?.solUsd ?? null) : null;
        })()}
        recipientName={nameOf(phase.preview.to)}
        busy={confirm.busy}
        blocked={blocked}
        error={confirmError}
        onClearError={() => setConfirmError(null)}
        onConfirm={(secret) => runConfirm(phase.preview, false, secret)}
        onBack={() => backToForm(null)}
      />
    );
  }

  if (phase.kind === "failed" && network) {
    return (
      <FailedView
        preview={phase.preview}
        signature={phase.signature}
        message={phase.message}
        recipientName={nameOf(phase.preview.to)}
        network={network}
        busy={confirm.busy}
        blocked={blocked}
        error={confirmError}
        onClearError={() => setConfirmError(null)}
        onRetry={(secret) => runConfirm(phase.preview, true, secret)}
        onLanded={(sig) => setPhase({ kind: "sent", preview: phase.preview, signature: sig })}
      />
    );
  }

  if (phase.kind === "sent" && network) {
    return (
      <SentView
        preview={phase.preview}
        signature={phase.signature}
        recipientName={nameOf(phase.preview.to)}
        network={network}
        onNewSend={() => {
          setTo("");
          setAmount("");
          setMax(false);
          setToError(null);
          setAmountError(null);
          setFormError(null);
          backToForm(null);
        }}
      />
    );
  }

  if (accounts.isPending || !status || portfolio.isPending) return <PageSpinner />;
  if (!accounts.data) {
    return (
      <div className="page stack">
        <h1>Send</h1>
        <Banner tone="danger" title="Could not load accounts.">
          {errorMessage(accounts.error)}
        </Banner>
        <Button onClick={() => accounts.refetch()}>Try again</Button>
      </div>
    );
  }

  const switchUnit = (usd: boolean) => {
    // Keep what was typed: convert it to the new unit.
    if (!max && price !== null && typedUnits !== null) {
      setAmount(
        usd
          ? unitsToUsd(typedUnits, selected.decimals, price).toFixed(2)
          : unitsToPlain(typedUnits, selected.decimals),
      );
    }
    setAmountError(null);
    setInUsd(usd);
  };

  const onReview = async (e: FormEvent) => {
    e.preventDefault();
    if (!account || prepare.busy) return;
    const recipient = to.trim();
    let aErr = checkAmount(amount, max);
    if (!aErr && !max && usdMode && (typedUnits === null || typedUnits === 0n)) {
      aErr = `That's less than the smallest amount of ${selected.symbol} that can be sent.`;
    }
    setToError(recipient ? null : "Enter the recipient's address.");
    setAmountError(aErr);
    setFormError(null);
    if (!recipient || aErr) return;
    setNotice(null);
    setAssetNotice(null);
    const res = await prepare.run({
      network: status.network,
      from: account.address,
      to: recipient,
      asset: selected.asset,
      amount: max ? "" : usdMode && typedUnits !== null ? unitsToPlain(typedUnits, selected.decimals) : amount.trim(),
      max,
    });
    if (res.ok) {
      setConfirmError(null);
      setBlocked(false);
      setPhase({ kind: "confirm", preview: res.value });
      return;
    }
    const err = res.error;
    const message = errorMessage(err);
    switch (errorKind(err)) {
      case "InvalidAddress":
        setToError(message);
        break;
      case "InvalidAmount":
        setAmountError(message);
        break;
      case "SimulationFailed":
        setFormError({ title: "This transaction would fail.", text: message });
        break;
      case "NetworkMismatch":
        setNotice(MSG.networkChanged);
        void client.invalidateQueries({ queryKey: STATUS_KEY });
        break;
      case "Locked":
        break;
      default:
        setFormError({ title: "Could not prepare the transaction.", text: message });
    }
  };

  return (
    <div className="page stack">
      <div className="row row-between">
        <h1>Send</h1>
        <NetworkBadge network={status.network} />
      </div>
      {pending.map((entry) => (
        <PendingSendPanel
          key={entry.previewId}
          entry={entry}
          network={status.network}
          onResolved={onPendingResolved}
        />
      ))}
      {resolved.map((n) => (
        <Banner key={n.id} tone={n.tone} alert={false}>
          {n.text}
        </Banner>
      ))}
      {notice && <Banner tone="warn">{notice}</Banner>}
      {!account ? (
        <p className="muted">No accounts yet.</p>
      ) : (
        <Card>
          <form className="stack" onSubmit={onReview} noValidate>
            <AccountPicker
              label="From"
              accounts={selectable}
              value={account.address}
              onChange={setFrom}
            />
            <AssetPicker
              assets={assetList}
              network={status.network}
              value={selected.asset}
              showBalances={!!balances}
              usdPrice={price}
              onChange={(v) => {
                setAsset(v);
                setAmountError(null);
                setAssetNotice(null);
              }}
            />
            {assetNotice && <Banner tone="warn">{assetNotice}</Banner>}
            {portfolio.isError && (
              <Banner tone="warn" alert={false}>
                Balances could not be loaded, so only SOL is listed.
              </Banner>
            )}
            <TextField
              label="To"
              className="mono"
              value={to}
              autoComplete="off"
              spellCheck={false}
              placeholder="Recipient address"
              error={toError}
              onChange={(e) => {
                setTo(e.target.value);
                setToError(null);
              }}
            />
            <AddressBook
              to={to.trim()}
              network={status.network}
              accounts={all}
              from={account.address}
              disabled={prepare.busy}
              onPick={(address) => {
                setTo(address);
                setToError(null);
              }}
            />
            <AmountInput
              value={amount}
              max={max}
              symbol={selected.symbol}
              asset={selected.asset}
              network={status.network}
              error={amountError}
              usdMode={price !== null ? { usd: usdMode, onChange: switchUnit } : undefined}
              hint={amountHint({
                max,
                usd: usdMode,
                units: max ? (balances ? BigInt(selected.amount) : null) : typedUnits,
                asset: selected,
                price,
              })}
              onChange={(v) => {
                setAmount(v);
                setAmountError(null);
              }}
              onMaxChange={(v) => {
                setMax(v);
                setAmountError(null);
              }}
            />
            {formError && (
              <Banner tone="danger" title={formError.title}>
                {formError.text}
              </Banner>
            )}
            <div className="row row-end">
              <Button type="submit" variant="primary" busy={prepare.busy}>
                Review
              </Button>
            </div>
          </form>
        </Card>
      )}
    </div>
  );
}

// ------------------------------------------------------------- pieces

/** USD per whole token: SOL at the spot price, stablecoins at $1 (when priced). */
export function priceOf(a: AssetBalance, solUsd: number | null): number | null {
  if (a.asset === "SOL") return solUsd !== null && solUsd > 0 ? solUsd : null;
  return a.usdValue !== null ? 1 : null;
}

/** Typed US dollars as base units of a token at `price`; `null` if not a plain decimal. */
function usdTextToUnits(text: string, decimals: number, price: number): bigint | null {
  const cents = parseUnits(text, 2);
  return cents === null ? null : usdToUnits(Number(cents) / 100, decimals, price);
}

/** Under the amount: the other unit's value of what is typed. */
function amountHint({
  max,
  usd,
  units,
  asset,
  price,
}: {
  max: boolean;
  usd: boolean;
  units: bigint | null;
  asset: AssetBalance;
  price: number | null;
}): string | undefined {
  if (units === null || units === 0n) return undefined;
  if (usd) return `≈ ${formatExact(units.toString(), asset.decimals)} ${asset.symbol}`;
  if (price === null) return undefined;
  const value = `≈ ${formatUsd(unitsToUsd(units, asset.decimals, price))}`;
  return max ? `${value} (whole balance, less fees)` : value;
}

function AssetPicker({
  assets,
  network,
  value,
  showBalances,
  usdPrice,
  onChange,
}: {
  assets: AssetBalance[];
  network: Network;
  value: string;
  /** Balances are loaded (else every amount would read 0). */
  showBalances: boolean;
  /** USD per whole token of the chosen asset. */
  usdPrice: number | null;
  onChange: (asset: string) => void;
}) {
  const chosen = assets.find((a) => a.asset === value);
  return (
    <div className="field">
      <label htmlFor="send-asset" className="field-label">
        Asset
      </label>
      {/* A native <select> cannot show images: the chosen asset's emblem sits beside it. */}
      <div className="icon-select">
        {chosen && <TokenIcon asset={chosen.asset} symbol={chosen.symbol} network={network} size="1.5em" />}
        <select
          id="send-asset"
          className="field-input"
          value={value}
          onChange={(e) => onChange(e.target.value)}
        >
          {assets.map((a) => (
            <option key={a.asset} value={a.asset}>
              {showBalances ? `${a.symbol} — ${formatAssetAmount(a)}` : a.symbol}
            </option>
          ))}
        </select>
      </div>
      {showBalances && chosen && (
        <p className="field-hint" data-testid="asset-balance">
          Balance: <span className="num">{formatExact(chosen.amount, chosen.decimals)}</span> {chosen.symbol}
          {usdPrice !== null && (
            <span className="muted">
              {" "}
              ≈ {formatUsd(unitsToUsd(BigInt(chosen.amount), chosen.decimals, usdPrice))}
            </span>
          )}
        </p>
      )}
    </div>
  );
}

export function NetworkBanner({ network }: { network: Network }) {
  return network === "mainnet" ? (
    <div className="mainnet-banner" role="note">
      <strong>MAINNET — real funds</strong>
      <span>Transactions are final and cannot be reversed.</span>
    </div>
  ) : (
    <Banner tone="info" alert={false}>
      <span className="row">
        <NetworkBadge network="devnet" /> Devnet: test tokens with no value.
      </span>
    </Banner>
  );
}

export function ExplorerButton({
  network,
  signature,
  disabled,
}: {
  /** The transaction's network (not necessarily the current one). */
  network: Network;
  signature: string;
  disabled?: boolean;
}) {
  const explorer = useAction(openExplorer);
  return (
    <>
      <Button onClick={() => explorer.run(network, signature)} busy={explorer.busy} disabled={disabled}>
        View in explorer
      </Button>
      {explorer.error != null && (
        <span className="field-error" role="alert">
          Could not open the explorer: {errorMessage(explorer.error)}
        </span>
      )}
    </>
  );
}

export function SignatureBlock({ signature }: { signature: string }) {
  return (
    <div className="stack-tight">
      <span className="muted text-sm">Transaction signature</span>
      <p className="mono break-all send-signature">{signature}</p>
      <div className="row">
        <CopyButton text={signature} />
      </div>
    </div>
  );
}

function WrongNetworkNote({ sent, current }: { sent: Network; current: Network }) {
  return (
    <Banner tone="warn">
      This transaction was sent on {networkName(sent)}, but the wallet is now on{" "}
      {networkName(current)}. Switch back to {networkName(sent)} to check it.
    </Banner>
  );
}

function ConfirmView({
  preview,
  account,
  usdPrice,
  recipientName,
  busy,
  blocked,
  error,
  onClearError,
  onConfirm,
  onBack,
}: {
  preview: SendPreview;
  account: AccountInfo | undefined;
  usdPrice?: number | null;
  recipientName?: string;
  busy: boolean;
  blocked: boolean;
  error: string | null;
  onClearError: () => void;
  onConfirm: (secret: string) => Promise<boolean>;
  onBack: () => void;
}) {
  const [asking, setAsking] = useState(false);
  const noFeeSol = preview.warnings.includes("InsufficientSolForFees");
  const ataRent = BigInt(/^\d+$/.test(preview.ataRentLamports) ? preview.ataRentLamports : "0");
  const callouts = preview.warnings.filter(
    (w): w is Exclude<SendWarning, "InsufficientSolForFees"> => w !== "InsufficientSolForFees",
  );
  const tone = preview.network === "mainnet" ? "danger" : "primary";

  return (
    <div className="page stack">
      <h1>Confirm send</h1>
      <NetworkBanner network={preview.network} />
      <Card>
        <form
          className="stack"
          onSubmit={(e) => {
            e.preventDefault();
            if (busy || blocked || noFeeSol) return;
            onClearError();
            setAsking(true);
          }}
        >
          <dl className="send-details">
            <dt>From</dt>
            <dd>
              {account && <span>{account.name}</span>}
              <span className="mono break-all">{preview.from}</span>
            </dd>
            <dt>To</dt>
            <dd>
              {recipientName && <span>{recipientName}</span>}
              <span className="mono break-all send-recipient">{preview.to}</span>
            </dd>
            <dt>Amount</dt>
            <dd>
              <span className="num send-amount">
                {amountText(preview)}{" "}
                <TokenIcon asset={preview.asset} symbol={preview.symbol} network={preview.network} />
                {preview.symbol}
              </span>
              {usdPrice != null && /^\d+$/.test(preview.amountRaw) && (
                <span className="muted text-sm" data-testid="confirm-usd">
                  ≈ {formatUsd(unitsToUsd(BigInt(preview.amountRaw), preview.decimals, usdPrice))}
                </span>
              )}
              {preview.asset !== "SOL" && (
                <span className="mono muted text-xs break-all">Token mint {preview.asset}</span>
              )}
            </dd>
            <dt>Network fee</dt>
            <dd>
              <span className="num">{formatExact(preview.feeLamports, 9)} SOL</span>
            </dd>
          </dl>
          {ataRent > 0n && (
            <p className="send-ata">
              Creates recipient's token account: {formatExact(ataRent.toString(), 9)} SOL (one-time)
            </p>
          )}
          {callouts.map((w) => (
            <Banner key={w} tone={w === "KeepsRentReserve" ? "info" : "warn"} alert={false}>
              {WARNING_TEXT[w]}
            </Banner>
          ))}
          {noFeeSol && <Banner tone="danger">{MSG.noFeeSol}</Banner>}
          {!asking && error && <p className="field-error">{error}</p>}
          <div className="row row-end">
            <Button onClick={onBack} disabled={busy}>
              Back
            </Button>
            <Button type="submit" variant={tone} busy={busy} disabled={blocked || noFeeSol} autoFocus>
              Confirm
            </Button>
          </div>
        </form>
      </Card>
      <AuthModal
        open={asking}
        title="Approve send"
        tone={tone}
        confirmLabel="Send"
        busy={busy}
        blocked={blocked}
        error={error}
        onSubmit={async (secret) => {
          if (await onConfirm(secret)) setAsking(false);
        }}
        onCancel={() => setAsking(false)}
      >
        <p className="num">
          {amountText(preview)} {preview.symbol} to{" "}
          <span className="mono break-all">{recipientName ?? preview.to}</span>
        </p>
      </AuthModal>
    </div>
  );
}

function FailedView({
  preview,
  signature,
  message,
  recipientName,
  network,
  busy,
  blocked,
  error,
  onClearError,
  onRetry,
  onLanded,
}: {
  preview: SendPreview;
  signature: string | null;
  message: string;
  recipientName?: string;
  network: Network;
  busy: boolean;
  blocked: boolean;
  error: string | null;
  onClearError: () => void;
  onRetry: (secret: string) => Promise<boolean>;
  onLanded: (signature: string) => void;
}) {
  const [asking, setAsking] = useState(false);
  const poll = useTxStatusPoll();
  const networkOk = network === preview.network;
  const { stop } = poll;

  // A terminal status means it landed: show the normal result screen.
  useEffect(() => {
    if (signature && (poll.state.kind === "confirmed" || poll.state.kind === "failed")) {
      onLanded(signature);
    }
  }, [poll.state.kind, signature, onLanded]);
  useEffect(() => {
    if (!networkOk) stop();
  }, [networkOk, stop]);

  const polling = poll.state.kind === "pending";
  let canRetry = networkOk;
  if (busy || blocked || polling) canRetry = false;

  return (
    <div className="page stack">
      <h1>Transaction not confirmed</h1>
      <NetworkBanner network={preview.network} />
      <Banner tone="danger" title={MSG.sendFailed}>
        It may still go through. Check its status before doing anything else, and do not start a
        new send for the same payment until you know it did not land.
      </Banner>
      {!networkOk && <WrongNetworkNote sent={preview.network} current={network} />}
      <Card className="no-glow">
        <div className="stack">
          <p className="num">
            {amountText(preview)}{" "}
            <TokenIcon asset={preview.asset} symbol={preview.symbol} network={preview.network} />
            {preview.symbol} to {recipientName && <span>{recipientName} </span>}
            <span className="mono break-all">{preview.to}</span>
          </p>
          {signature ? (
            <>
              <SignatureBlock signature={signature} />
              <div className="row">
                <ExplorerButton network={preview.network} signature={signature} disabled={!networkOk} />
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
            <Banner tone="warn">
              The network still doesn't know this transaction. Check the explorer before sending
              again.
            </Banner>
          )}
          <form
            className="stack"
            onSubmit={(e) => {
              e.preventDefault();
              if (!canRetry) return;
              onClearError();
              setAsking(true);
            }}
          >
            {!asking && error && <p className="field-error">{error}</p>}
            <div className="row row-end">
              <Button
                onClick={() => signature && poll.start(signature)}
                disabled={!signature || polling || busy || !networkOk}
              >
                Check status
              </Button>
              <Button type="submit" variant="primary" busy={busy} disabled={!canRetry}>
                Try sending again
              </Button>
            </div>
          </form>
          <p className="muted text-sm">
            If you leave this page, check the explorer before sending again: this transaction may
            still go through.
          </p>
        </div>
      </Card>
      <AuthModal
        open={asking}
        title="Try sending again"
        confirmLabel="Send again"
        busy={busy}
        blocked={blocked}
        error={error}
        onSubmit={async (secret) => {
          if (await onRetry(secret)) setAsking(false);
        }}
        onCancel={() => setAsking(false)}
      >
        <p className="muted text-sm">Signs the same transaction again, so it can't pay twice.</p>
      </AuthModal>
    </div>
  );
}

function SentView({
  preview,
  signature,
  recipientName,
  network,
  onNewSend,
}: {
  preview: SendPreview;
  signature: string;
  recipientName?: string;
  network: Network;
  onNewSend: () => void;
}) {
  const client = useQueryClient();
  const poll = useTxStatusPoll();
  const { start, stop } = poll;
  const networkOk = network === preview.network;
  const synced = useRef(false);

  useEffect(() => {
    if (networkOk) start(signature);
    else stop();
  }, [networkOk, signature, start, stop]);

  const resolvedOnChain = poll.state.kind === "confirmed" || poll.state.kind === "failed";
  const settled = resolvedOnChain || poll.state.kind === "timeout";

  // Confirmed/Failed resolves the pending entry; a timeout leaves it pending.
  useEffect(() => {
    if (resolvedOnChain) removePendingSend(preview.previewId);
  }, [resolvedOnChain, preview.previewId]);

  useEffect(() => {
    if (!settled || synced.current) return;
    synced.current = true;
    refreshAfterSend(client);
  }, [settled, client]);

  return (
    <div className="page stack">
      <h1>Sent</h1>
      {!networkOk && <WrongNetworkNote sent={preview.network} current={network} />}
      <Card>
        <div className="stack">
          <p className="num">
            {amountText(preview)}{" "}
            <TokenIcon asset={preview.asset} symbol={preview.symbol} network={preview.network} />
            {preview.symbol} to {recipientName && <span>{recipientName} </span>}
            <span className="mono break-all">{preview.to}</span>
          </p>
          <div aria-live="polite">
            {(poll.state.kind === "pending" || poll.state.kind === "idle") && (
              <p className="row">
                <Spinner size="sm" label="" /> Waiting for confirmation…
              </p>
            )}
            {poll.state.kind === "confirmed" && (
              <Banner tone="success" title="Confirmed" alert={false}>
                The network confirmed this transaction.
              </Banner>
            )}
            {poll.state.kind === "failed" && (
              <Banner tone="danger" title="Failed">
                The transaction failed on the network: {poll.state.error}. The network fee was
                still charged.
              </Banner>
            )}
            {poll.state.kind === "timeout" && (
              <Banner tone="warn" title={MSG.stillPending}>
                It may still be confirmed. Check the explorer before sending again.
              </Banner>
            )}
          </div>
          <SignatureBlock signature={signature} />
          <div className="row row-end">
            <ExplorerButton network={preview.network} signature={signature} disabled={!networkOk} />
            <Button variant="primary" onClick={onNewSend}>
              New send
            </Button>
          </div>
        </div>
      </Card>
    </div>
  );
}

/**
 * An unresolved send from an earlier visit (or before an auto-lock). Offers
 * Check status, the explorer, "Try sending again" (SendFailed entries only,
 * same previewId) and an explicit dismiss. Never prepares a new send.
 */
function PendingSendPanel({
  entry,
  network,
  onResolved,
}: {
  entry: PendingSend;
  network: Network;
  onResolved: (entry: PendingSend, outcome: PollState) => void;
}) {
  const client = useQueryClient();
  const poll = useTxStatusPoll();
  const { stop } = poll;
  const confirm = useAction(confirmSend);
  const inFlight = useRef(false);
  const [asking, setAsking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [blocked, setBlocked] = useState(false);
  const networkOk = network === entry.network;
  const polling = poll.state.kind === "pending";
  const showRetry = entry.kind === "failed" && !entry.previewExpired;
  let canRetry = showRetry && networkOk;
  if (blocked || polling || confirm.busy) canRetry = false;

  useEffect(() => {
    if (!networkOk) stop();
  }, [networkOk, stop]);

  useEffect(() => {
    if (poll.state.kind === "confirmed" || poll.state.kind === "failed") {
      onResolved(entry, poll.state);
      removePendingSend(entry.previewId);
      refreshAfterSend(client);
    }
  }, [poll.state]);

  const retry = async (secret: string) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setError(null);
    const res = await confirm.run(entry.previewId, secret);
    inFlight.current = false;
    if (res.ok) {
      setAsking(false);
      updatePendingSend(entry.previewId, { kind: "sent", signature: res.value });
      poll.start(res.value);
      return;
    }
    const err = res.error;
    switch (errorKind(err)) {
      case "SendFailed":
        setAsking(false);
        updatePendingSend(entry.previewId, {
          signature: (err as WalletError).signature ?? entry.signature,
        });
        setError(MSG.sendFailed);
        break;
      case "NotFound":
        setAsking(false);
        updatePendingSend(entry.previewId, { previewExpired: true });
        break;
      case "NetworkMismatch":
        setError(`The network changed. Switch back to ${networkName(entry.network)} to retry.`);
        break;
      case "WrongPassword":
        setError(MSG.wrongPassword);
        break;
      case "SendInProgress":
        setError(MSG.inProgress);
        break;
      case "SignerMismatch":
        setBlocked(true);
        setError(MSG.signerMismatch);
        break;
      case "Locked":
        break;
      default:
        setError(errorMessage(err));
    }
  };

  return (
    <Card title={MSG.pendingTitle} className="pending-send">
      <div className="stack">
        <p>
          {entry.kind === "failed"
            ? "We couldn't confirm the network received this transaction. It may still go through."
            : "This transaction was sent, but its confirmation wasn't seen yet."}{" "}
          Check it before sending this payment again.
        </p>
        <p className="num">
          {entry.amountDisplay} {/* stored entries carry no mint: matched by symbol */}
          <TokenIcon symbol={entry.symbol} />
          {entry.symbol} on {networkName(entry.network)} to{" "}
          <span className="mono break-all">{entry.to}</span>
        </p>
        {!networkOk && <WrongNetworkNote sent={entry.network} current={network} />}
        {entry.signature ? (
          <SignatureBlock signature={entry.signature} />
        ) : (
          <p className="muted">No signature was returned. Check the explorer for this account.</p>
        )}
        {polling && (
          <p className="row" role="status">
            <Spinner size="sm" label="" /> Checking status…
          </p>
        )}
        {poll.state.kind === "timeout" && (
          <Banner tone="warn">{MSG.stillPending}</Banner>
        )}
        {entry.previewExpired && <Banner tone="warn">{MSG.previewGone}</Banner>}
        {!asking && error && <p className="field-error">{error}</p>}
        <div className="row row-end">
          <Button
            onClick={() => entry.signature && poll.start(entry.signature)}
            disabled={!entry.signature || polling || confirm.busy || !networkOk}
          >
            Check status
          </Button>
          {entry.signature && (
            <ExplorerButton network={entry.network} signature={entry.signature} disabled={!networkOk} />
          )}
          {showRetry && (
            <Button
              variant="primary"
              busy={confirm.busy}
              disabled={!canRetry}
              onClick={() => {
                setError(null);
                setAsking(true);
              }}
            >
              Try sending again
            </Button>
          )}
          <AuthModal
            open={asking}
            title="Try sending again"
            confirmLabel="Send again"
            busy={confirm.busy}
            blocked={blocked}
            error={error}
            onSubmit={(secret) => void retry(secret)}
            onCancel={() => setAsking(false)}
          >
            <p className="num">
              {entry.amountDisplay} {entry.symbol} to <span className="mono break-all">{entry.to}</span>
            </p>
          </AuthModal>
          <Button variant="ghost" onClick={() => removePendingSend(entry.previewId)}>
            I've checked — dismiss
          </Button>
        </div>
      </div>
    </Card>
  );
}
