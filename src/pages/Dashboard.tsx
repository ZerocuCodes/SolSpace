import { useEffect, useRef, useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  getPortfolio,
  listAccounts,
  listWallets,
  newAccount,
  renameAccount,
  renameWallet,
  requestAirdrop,
  setAccountHidden,
  type AccountBalances,
  type AccountInfo,
  type Network,
  type WalletInfo,
} from "../api";
import { BalanceChart } from "../components/BalanceChart";
import { CopyButton } from "../components/CopyButton";
import { TokenIcon } from "../components/TokenIcon";
import { Banner, Button, Card, PageSpinner, Spinner } from "../components/ui";
import { formatAssetAmount, formatExact, formatUsd } from "../lib/amount";
import { hasBackupReminder } from "../lib/backupReminder";
import { errorKind, errorMessage } from "../lib/errors";
import { useAction } from "../lib/useAction";
import { useAppStatus } from "../lib/useAppStatus";
import { usePendingSends } from "../lib/pendingSends";
import { forNetwork, PORTFOLIO_PREFIX, portfolioKey } from "../lib/queryClient";

export const AIRDROP_REFUSED =
  "The devnet faucet refused the request. Try again later or use another devnet faucet.";

const REFRESH_MS = 30_000;

function useRefresh() {
  const client = useQueryClient();
  return () =>
    Promise.all([
      client.invalidateQueries({ queryKey: PORTFOLIO_PREFIX }),
      client.invalidateQueries({ queryKey: ["accounts"] }),
      client.invalidateQueries({ queryKey: ["wallets"] }),
    ]);
}

/** Account name; click to edit. */
function AccountName({ address, name }: { address: string; name: string }) {
  return (
    <EditableName
      name={name}
      fieldLabel="Account name"
      save={(next) => renameAccount(address, next)}
    />
  );
}

/** Wallet nickname; click to edit. */
function WalletName({ walletId, name }: { walletId: string; name: string }) {
  return (
    <EditableName
      name={name}
      fieldLabel="Wallet nickname"
      className="section-title"
      save={(next) => renameWallet(walletId, next)}
    />
  );
}

/** A name shown as a button; click to edit. Enter saves, Esc cancels, empty is rejected. */
function EditableName({
  name,
  fieldLabel,
  save,
  className,
}: {
  name: string;
  fieldLabel: string;
  save: (next: string) => Promise<void>;
  className?: string;
}) {
  const refresh = useRefresh();
  const [editing, setEditing] = useState(false);
  const [value, setValue] = useState(name);
  const [error, setError] = useState<string | null>(null);
  const rename = useAction(save);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (editing) inputRef.current?.select();
  }, [editing]);

  const start = () => {
    setValue(name);
    setError(null);
    rename.reset();
    setEditing(true);
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const next = value.trim();
    if (!next) {
      setError("Enter a name.");
      return;
    }
    if (next === name) {
      setEditing(false);
      return;
    }
    const res = await rename.run(next);
    if (res.ok) {
      setEditing(false);
      void refresh();
    }
  };

  if (!editing) {
    return (
      <button
        type="button"
        className={className ? `name-button ${className}` : "name-button"}
        onClick={start}
        aria-label={`Rename ${name}`}
        title="Click to rename"
      >
        {name}
      </button>
    );
  }
  const shownError = error ?? (rename.error ? errorMessage(rename.error) : null);
  return (
    <form onSubmit={submit} className="stack-tight">
      <input
        ref={inputRef}
        className="field-input"
        aria-label={fieldLabel}
        aria-invalid={shownError ? true : undefined}
        value={value}
        maxLength={64}
        onChange={(e) => {
          setValue(e.target.value);
          setError(null);
        }}
        onKeyDown={(e) => {
          if (e.key === "Escape") setEditing(false);
        }}
        onBlur={() => {
          if (!rename.busy) setEditing(false);
        }}
        autoFocus
      />
      {shownError && (
        <p className="field-error" role="alert">
          {shownError}
        </p>
      )}
    </form>
  );
}

function AccountCard({ account, network }: { account: AccountBalances; network: Network }) {
  const devnet = network === "devnet";
  const refresh = useRefresh();
  const hide = useAction(setAccountHidden);
  const airdrop = useAction(requestAirdrop);
  const [airdropDone, setAirdropDone] = useState(false);

  const toggleHidden = async () => {
    const res = await hide.run(account.address, !account.hidden);
    if (res.ok) void refresh();
  };
  const onAirdrop = async () => {
    setAirdropDone(false);
    const res = await airdrop.run(account.address);
    if (res.ok) {
      setAirdropDone(true);
      await refresh();
    }
  };

  return (
    <Card
      as="article"
      title={<AccountName address={account.address} name={account.name} />}
      actions={
        <Button
          variant="ghost"
          onClick={toggleHidden}
          busy={hide.busy}
          aria-label={`${account.hidden ? "Unhide" : "Hide"} ${account.name}`}
        >
          {account.hidden ? "Unhide" : "Hide"}
        </Button>
      }
    >
      <div className="stack-sm">
        {hide.error != null && (
          <Banner tone="danger" title={`Could not ${account.hidden ? "unhide" : "hide"} this account.`}>
            {errorMessage(hide.error)}
          </Banner>
        )}
        <div className="row account-address">
          <p className="mono muted text-sm break-all">{account.address}</p>
          <CopyButton text={account.address} variant="ghost" />
        </div>
        <ul className="asset-list">
          {account.assets.map((a) => (
            <li key={a.asset}>
              <span
                className="num asset-amount"
                title={`${formatExact(a.amount, a.decimals)} ${a.symbol}`}
              >
                {formatAssetAmount(a)} <TokenIcon asset={a.asset} symbol={a.symbol} network={network} />
                {a.symbol}
              </span>
              <span className="num muted">{a.usdValue === null ? "—" : formatUsd(a.usdValue)}</span>
            </li>
          ))}
        </ul>
        {devnet && (
          <div className="row">
            <Button
              onClick={onAirdrop}
              busy={airdrop.busy}
              aria-label={`Request airdrop (1 SOL) for ${account.name}`}
            >
              Request airdrop (1 SOL)
            </Button>
          </div>
        )}
        {airdropDone && (
          <Banner tone="success" alert={false}>
            Airdrop requested. The balance updates shortly.
          </Banner>
        )}
        {airdrop.error != null && (
          <Banner tone="danger">
            {errorKind(airdrop.error) === "NetworkMismatch"
              ? errorMessage(airdrop.error)
              : AIRDROP_REFUSED}
          </Banner>
        )}
      </div>
    </Card>
  );
}

function WalletSection({
  wallet,
  accounts,
  accountCount,
  network,
  showHidden,
  onShowHidden,
}: {
  wallet: WalletInfo;
  accounts: AccountBalances[];
  accountCount: number;
  network: Network;
  showHidden: boolean;
  onShowHidden: () => void;
}) {
  const refresh = useRefresh();
  const create = useAction(newAccount);
  const shown = accounts.filter((a) => showHidden || !a.hidden);
  // A private-key wallet has exactly one account: nothing to derive.
  const keyWallet = wallet.kind === "privateKey";

  const onNew = async () => {
    const res = await create.run(wallet.id, `Account ${accountCount + 1}`);
    if (res.ok) await refresh();
  };

  return (
    <section className="stack" aria-label={wallet.name}>
      <div className="row row-between">
        <div className="row">
          <h2 className="section-title">
            <WalletName walletId={wallet.id} name={wallet.name} />
          </h2>
          {keyWallet && <span className="tag tag-accent">Imported key</span>}
        </div>
        {!keyWallet && (
          <Button onClick={onNew} busy={create.busy}>
            New account
          </Button>
        )}
      </div>
      {create.error != null && (
        <Banner tone="danger" title="Could not create the account.">
          {errorMessage(create.error)}
        </Banner>
      )}
      {shown.length === 0 && (
        <div className="row">
          <p className="muted">No accounts to show.</p>
          {accounts.length > 0 && (
            <Button variant="ghost" onClick={onShowHidden}>
              Show hidden accounts
            </Button>
          )}
        </div>
      )}
      {shown.map((a) => (
        <AccountCard key={a.address} account={a} network={network} />
      ))}
    </section>
  );
}

export function DashboardPage() {
  const { data: status } = useAppStatus();
  const pending = usePendingSends();
  const portfolio = useQuery({
    queryKey: portfolioKey(status?.network),
    queryFn: () => forNetwork(status?.network, getPortfolio),
    enabled: !!status,
    refetchInterval: REFRESH_MS,
  });
  const wallets = useQuery({ queryKey: ["wallets"], queryFn: listWallets });
  const accounts = useQuery({ queryKey: ["accounts"], queryFn: listAccounts });
  const [showHidden, setShowHidden] = useState(false);

  const header = (
    <div className="row row-between">
      <h1>Dashboard</h1>
      <Link to="/onboarding" className="btn btn-secondary">
        Add wallet
      </Link>
    </div>
  );

  if (!portfolio.data || !wallets.data || !accounts.data) {
    const err = portfolio.error ?? wallets.error ?? accounts.error;
    if (!err) {
      return (
        <div className="page stack">
          {header}
          <PageSpinner />
        </div>
      );
    }
    return (
      <div className="page stack">
        {header}
        <Banner tone="danger" title="Could not load your accounts.">
          {errorMessage(err)}
        </Banner>
        <Button
          onClick={() => {
            portfolio.refetch();
            wallets.refetch();
            accounts.refetch();
          }}
        >
          Try again
        </Button>
      </div>
    );
  }

  const p = portfolio.data;
  const infoByWallet = new Map<string, AccountInfo[]>();
  for (const a of accounts.data) {
    infoByWallet.set(a.walletId, [...(infoByWallet.get(a.walletId) ?? []), a]);
  }
  // Name and hidden come from the local account list (fast, refreshed right
  // after a rename/hide); the portfolio only supplies balances, which can take
  // a while on a rate-limited public RPC.
  const infoByAddr = new Map(accounts.data.map((a) => [a.address, a]));
  const balanceByAddr = new Map(
    p.accounts.map((a) => {
      const info = infoByAddr.get(a.address);
      return [a.address, info ? { ...a, name: info.name, hidden: info.hidden } : a];
    }),
  );
  const hiddenCount = [...balanceByAddr.values()].filter((a) => a.hidden).length;
  const backupWallets = wallets.data.filter((w) => hasBackupReminder(w.id));

  return (
    <div className="page stack-lg">
      {header}
      {pending.length > 0 && (
        <Banner tone="warn" title="A previous send may still be pending.">
          Check it before sending again.{" "}
          <Link to="/send">Review pending send</Link>
        </Banner>
      )}
      {backupWallets.length > 0 && (
        <Banner tone="warn" title="Back up your recovery phrase.">
          {backupWallets.map((w) => w.name).join(", ")}: you skipped the backup. Reveal the phrase
          in Settings and write it down.
        </Banner>
      )}
      {portfolio.isError && (
        <Banner tone="warn">Could not refresh balances: {errorMessage(portfolio.error)}</Banner>
      )}
      <Card className="hero-glow gloss">
        <div className="stack-tight">
          <span className="muted text-sm">Total balance</span>
          <span className="total-usd num" data-testid="total-usd">
            {formatUsd(p.totalUsd)}
          </span>
          {p.totalUsd === null && <span className="muted text-sm">price unavailable</span>}
          {portfolio.isFetching && <Spinner size="sm" label="Refreshing" />}
        </div>
        <BalanceChart portfolio={p} />
      </Card>
      {wallets.data.map((w) => {
        const info = infoByWallet.get(w.id) ?? [];
        return (
          <WalletSection
            key={w.id}
            wallet={w}
            accountCount={info.length}
            accounts={info
              .map((i) => balanceByAddr.get(i.address))
              .filter((b): b is AccountBalances => !!b)}
            network={p.network}
            showHidden={showHidden}
            onShowHidden={() => setShowHidden(true)}
          />
        );
      })}
      {hiddenCount > 0 && (
        <div className="row">
          <Button variant="ghost" onClick={() => setShowHidden((v) => !v)} aria-expanded={showHidden}>
            {showHidden ? `Hide hidden (${hiddenCount})` : `Show hidden (${hiddenCount})`}
          </Button>
        </div>
      )}
    </div>
  );
}
