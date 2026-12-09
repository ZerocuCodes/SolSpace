import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  removeWallet,
  rescanWallet,
  revealPhrase,
  revealPrivateKey,
  type AccountInfo,
  type WalletInfo,
} from "../../api";
import { Banner, Button, Card, Modal, TextField } from "../../components/ui";
import { CopyButton } from "../../components/CopyButton";
import { clearBackupReminder, hasBackupReminder } from "../../lib/backupReminder";
import { derivationLabel } from "../../lib/derivation";
import { errorMessage } from "../../lib/errors";
import { PORTFOLIO_PREFIX } from "../../lib/queryClient";
import { useAction } from "../../lib/useAction";
import { LEDGER_PREFIX } from "../ledger/LedgerTable";
import { shortAddress } from "../ledger/format";

export const REMOVE_WARNING =
  "Make sure you have this wallet's recovery phrase. Without it, funds in this wallet cannot be recovered.";

export const REMOVE_KEY_WARNING =
  "Make sure you have this wallet's private key. Without it, funds in this wallet cannot be recovered.";

export const KEY_WARNING =
  "Anyone with this key controls this wallet's funds. Windows clipboard history may keep a copy.";

/**
 * Reveal the recovery phrase behind the password. The words live only in this
 * component's state (never in the query cache) and are dropped on Hide, on
 * unmount, and therefore on lock (the route gate unmounts the page).
 */
function RevealPhrase({ wallet }: { wallet: WalletInfo }) {
  const reveal = useAction(revealPhrase);
  const [asking, setAsking] = useState(false);
  const [password, setPassword] = useState("");
  const [words, setWords] = useState<string[] | null>(null);
  const [reminder, setReminder] = useState(() => hasBackupReminder(wallet.id));

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!password) return;
    const res = await reveal.run(wallet.id, password);
    setPassword("");
    if (res.ok) {
      setWords(res.value);
      setAsking(false);
    }
  };
  const hide = () => {
    setWords(null);
    setAsking(false);
    setPassword("");
    reveal.reset();
  };
  const markBackedUp = () => {
    clearBackupReminder(wallet.id);
    setReminder(false);
  };

  if (words) {
    return (
      <div className="stack-sm">
        <Banner tone="danger" alert={false}>
          Anyone with these words can take your funds. Write them down offline and never share them.
        </Banner>
        <ol className="word-grid" aria-label="Recovery phrase">
          {words.map((w, i) => (
            <li key={i}>
              <span className="word-index">{i + 1}</span>
              <span>{w}</span>
            </li>
          ))}
        </ol>
        <div className="row">
          <Button variant="primary" onClick={hide}>
            Hide
          </Button>
          {reminder && <Button onClick={markBackedUp}>Mark as backed up</Button>}
        </div>
      </div>
    );
  }
  if (asking) {
    return (
      <form className="stack-sm" onSubmit={submit}>
        <TextField
          label="Password"
          type="password"
          autoComplete="current-password"
          value={password}
          error={reveal.error ? errorMessage(reveal.error) : null}
          onChange={(e) => setPassword(e.target.value)}
          autoFocus
        />
        <div className="row">
          <Button type="submit" variant="primary" busy={reveal.busy} disabled={!password}>
            Reveal
          </Button>
          <Button onClick={hide} disabled={reveal.busy}>
            Cancel
          </Button>
        </div>
      </form>
    );
  }
  return (
    <div className="row">
      <Button onClick={() => setAsking(true)}>Reveal recovery phrase</Button>
    </div>
  );
}

/**
 * Reveal a key wallet's private key behind the password. Same lifetime rules
 * as the phrase: component state only, dropped on Hide, unmount and lock.
 */
function RevealPrivateKey({ wallet }: { wallet: WalletInfo }) {
  const reveal = useAction(revealPrivateKey);
  const [asking, setAsking] = useState(false);
  const [password, setPassword] = useState("");
  const [key, setKey] = useState<string | null>(null);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!password) return;
    const res = await reveal.run(wallet.id, password);
    setPassword("");
    if (res.ok) {
      setKey(res.value);
      setAsking(false);
    }
  };
  const hide = () => {
    setKey(null);
    setAsking(false);
    setPassword("");
    reveal.reset();
  };

  if (key) {
    return (
      <div className="stack-sm">
        <Banner tone="danger" alert={false}>
          {KEY_WARNING}
        </Banner>
        <p className="mono break-all" aria-label="Private key">
          {key}
        </p>
        <div className="row">
          <Button variant="primary" onClick={hide}>
            Hide
          </Button>
          <CopyButton text={key} secret />
        </div>
        <p className="muted text-xs">A copied key is cleared from the clipboard after 60 seconds.</p>
      </div>
    );
  }
  if (asking) {
    return (
      <form className="stack-sm" onSubmit={submit}>
        <TextField
          label="Password"
          type="password"
          autoComplete="current-password"
          value={password}
          error={reveal.error ? errorMessage(reveal.error) : null}
          onChange={(e) => setPassword(e.target.value)}
          autoFocus
        />
        <div className="row">
          <Button type="submit" variant="primary" busy={reveal.busy} disabled={!password}>
            Reveal
          </Button>
          <Button onClick={hide} disabled={reveal.busy}>
            Cancel
          </Button>
        </div>
      </form>
    );
  }
  return (
    <div className="row">
      <Button onClick={() => setAsking(true)}>Reveal private key</Button>
    </div>
  );
}

function ScanAccounts({ wallet }: { wallet: WalletInfo }) {
  const client = useQueryClient();
  const scan = useAction(rescanWallet);
  const [found, setFound] = useState<AccountInfo[] | null>(null);

  const run = async () => {
    setFound(null);
    const res = await scan.run(wallet.id);
    if (res.ok) {
      setFound(res.value);
      await Promise.all([
        client.invalidateQueries({ queryKey: ["accounts"] }),
        client.invalidateQueries({ queryKey: PORTFOLIO_PREFIX }),
      ]);
    }
  };

  return (
    <div className="stack-sm">
      <div className="row">
        <Button onClick={run} busy={scan.busy}>
          Scan for accounts
        </Button>
        {scan.busy && <span className="muted text-sm">Checking derivation paths on mainnet…</span>}
      </div>
      {found && (
        <div className="stack-tight" aria-live="polite">
          <p className="text-sm">
            Found {found.length} account{found.length === 1 ? "" : "s"}.
          </p>
          {found.length > 0 && (
            <ul className="stack-tight text-sm">
              {found.map((a) => (
                <li key={a.address}>
                  {a.name} <span className="mono muted">{shortAddress(a.address)}</span>{" "}
                  <span className="muted text-xs">{derivationLabel(a.derivationPath)}</span>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
      {scan.error != null && (
        <Banner tone="danger" title="Scan failed.">
          {errorMessage(scan.error)}
        </Banner>
      )}
    </div>
  );
}

function RemoveWalletDialog({
  wallet,
  open,
  onClose,
}: {
  wallet: WalletInfo;
  open: boolean;
  onClose: () => void;
}) {
  const client = useQueryClient();
  const remove = useAction(removeWallet);
  const [typed, setTyped] = useState("");
  const [password, setPassword] = useState("");
  const ready = typed === "REMOVE" && password.length > 0;

  const close = () => {
    if (remove.busy) return;
    setTyped("");
    setPassword("");
    remove.reset();
    onClose();
  };
  const submit = async (e?: FormEvent) => {
    e?.preventDefault();
    if (!ready) return;
    const res = await remove.run(wallet.id, password);
    setPassword("");
    if (res.ok) {
      clearBackupReminder(wallet.id);
      setTyped("");
      onClose();
      await Promise.all([
        client.invalidateQueries({ queryKey: ["wallets"] }),
        client.invalidateQueries({ queryKey: ["accounts"] }),
        client.invalidateQueries({ queryKey: PORTFOLIO_PREFIX }),
        client.invalidateQueries({ queryKey: LEDGER_PREFIX }),
      ]);
    }
  };

  return (
    <Modal
      open={open}
      title={`Remove ${wallet.name}?`}
      onClose={close}
      footer={
        <>
          <Button onClick={close} disabled={remove.busy}>
            Cancel
          </Button>
          <Button variant="danger" onClick={() => submit()} disabled={!ready} busy={remove.busy}>
            Remove wallet
          </Button>
        </>
      }
    >
      <form className="stack-sm" onSubmit={submit}>
        <Banner tone="danger" alert={false}>
          {wallet.kind === "privateKey" ? REMOVE_KEY_WARNING : REMOVE_WARNING}
        </Banner>
        <TextField
          label="Type REMOVE to confirm"
          value={typed}
          autoComplete="off"
          spellCheck={false}
          onChange={(e) => setTyped(e.target.value)}
        />
        <TextField
          label="Password"
          type="password"
          autoComplete="current-password"
          value={password}
          error={remove.error ? errorMessage(remove.error) : null}
          onChange={(e) => setPassword(e.target.value)}
        />
        {/* Enter in a field submits */}
        <button type="submit" hidden />
      </form>
    </Modal>
  );
}

function WalletCard({ wallet }: { wallet: WalletInfo }) {
  const [removing, setRemoving] = useState(false);
  return (
    <Card as="section" title={wallet.name} aria-label={wallet.name}>
      <div className="stack">
        {wallet.kind === "privateKey" ? (
          <>
            <p className="muted text-sm">Imported key: one account, no recovery phrase.</p>
            <RevealPrivateKey wallet={wallet} />
          </>
        ) : (
          <>
            <RevealPhrase wallet={wallet} />
            <ScanAccounts wallet={wallet} />
          </>
        )}
        <div className="row">
          <Button variant="danger" onClick={() => setRemoving(true)}>
            Remove wallet
          </Button>
        </div>
      </div>
      <RemoveWalletDialog wallet={wallet} open={removing} onClose={() => setRemoving(false)} />
    </Card>
  );
}

export function WalletsSection({ wallets }: { wallets: WalletInfo[] }) {
  return (
    <section className="stack" aria-label="Wallets">
      <h2 className="section-title">Wallets</h2>
      {wallets.length === 0 && <p className="muted">No wallets yet.</p>}
      {wallets.map((w) => (
        <WalletCard key={w.id} wallet={w} />
      ))}
    </section>
  );
}
