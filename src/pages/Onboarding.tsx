import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import {
  beginNewWallet,
  confirmNewWallet,
  importPrivateKey,
  importWallet,
  initialize,
  onDiscoveryProgress,
  type DiscoveryProgress,
  type ImportResult,
  type NewWallet,
  type SkippedAccount,
} from "../api";
import { Banner, Button, Card, Checkbox, TextField } from "../components/ui";
import { clearBackupReminder, setBackupReminder } from "../lib/backupReminder";
import { derivationLabel } from "../lib/derivation";
import { errorKind, errorMessage } from "../lib/errors";
import { markUnlocked } from "../lib/queryClient";
import { useAction } from "../lib/useAction";
import { useAppStatus } from "../lib/useAppStatus";
import { useActivityReporter } from "../lib/useActivityReporter";
import { AppLogo } from "../components/AppLogo";

export const MIN_PASSWORD_LENGTH = 8;
const QUIZ_SIZE = 3;

/** Discovery always scans mainnet (backend), whatever network the app is set to. */
export const IMPORT_LEAD =
  "Accounts are discovered on Solana mainnet, whichever network the app is using. This can take a minute.";

export const KEY_IMPORT_LEAD = "Adds the one account this key controls. Nothing is scanned.";

export const KEY_HINT =
  "Paste a private key exported from Phantom or Solflare, or the contents of a Solana CLI keypair file ([12, 34, …]).";

/** Error copy for a failed private-key import. */
export function keyImportError(e: unknown): string {
  return errorKind(e) === "DuplicateWallet" ? "This address is already in the app." : errorMessage(e);
}

/**
 * A discovered account a private-key wallet already holds, e.g.
 * "Account 1 (m/44'/501'/0'/0') is already in the app as an imported key."
 */
export function skippedText(s: SkippedAccount): string {
  const standard = /^m\/44'\/501'\/(\d+)'\/0'$/.exec(s.derivationPath);
  const which = standard
    ? `Account ${Number(standard[1]) + 1} (${s.derivationPath})`
    : `The account at ${s.derivationPath}`;
  return `${which} is already in the app as an imported key.`;
}

export const PHRASE_WARNING =
  "Write these down. Anyone with them controls your funds. They are the only way to recover this wallet.";

/** Lowercase, trimmed, single-spaced. */
export function normalizeWord(s: string) {
  return s.trim().toLowerCase();
}

export function normalizePhrase(s: string) {
  return s.trim().toLowerCase().split(/\s+/).filter(Boolean).join(" ");
}

/** `count` distinct 0-based indexes below `n`, ascending, from a CSPRNG. */
export function pickPositions(n: number, count: number): number[] {
  const picked = new Set<number>();
  const buf = new Uint32Array(1);
  while (picked.size < Math.min(count, n)) {
    crypto.getRandomValues(buf);
    picked.add(buf[0] % n);
  }
  return [...picked].sort((a, b) => a - b);
}

type Step = "password" | "choose" | "words" | "quiz" | "import" | "imported";
type ImportMode = "phrase" | "key";

/**
 * First-run flow: password → create (words + quiz) or import (discovery).
 *
 * The recovery phrase and a pasted private key live only in this component's
 * state: never put in react-query (whose cache outlives the component), never
 * logged; cleared after every attempt, on Back or a mode switch, and on
 * unmount (which a lock causes: the route gate leaves this page).
 */
export function Onboarding() {
  const client = useQueryClient();
  const navigate = useNavigate();
  const { data: status } = useAppStatus();
  // Wallet setup can run while unlocked (outside the Shell): keep input
  // counting as activity there too. A no-op before the first unlock.
  useActivityReporter();
  const [step, setStep] = useState<Step>(status?.initialized ? "choose" : "password");

  // ---- password
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [showPassword, setShowPassword] = useState(false);
  const [showConfirm, setShowConfirm] = useState(false);
  const initAction = useAction(initialize);
  const mismatch = confirm.length > 0 && confirm !== password;
  const passwordOk = password.length >= MIN_PASSWORD_LENGTH && password === confirm;

  // ---- create
  const [wordCount, setWordCount] = useState<12 | 24>(12);
  const [pending, setPending] = useState<NewWallet | null>(null);
  const [walletName, setWalletName] = useState("Main wallet");
  const [writtenDown, setWrittenDown] = useState(false);
  const [answers, setAnswers] = useState<string[]>([]);
  const [quizError, setQuizError] = useState<string | null>(null);
  const beginAction = useAction(beginNewWallet);
  const confirmAction = useAction(confirmNewWallet);

  // ---- import
  const [importName, setImportName] = useState("Imported wallet");
  const [phrase, setPhrase] = useState("");
  const [importMode, setImportMode] = useState<ImportMode>("phrase");
  const [privateKey, setPrivateKey] = useState("");
  const [showKey, setShowKey] = useState(false);
  const keyAction = useAction(importPrivateKey);
  const [progress, setProgress] = useState<DiscoveryProgress | null>(null);
  const [imported, setImported] = useState<ImportResult | null>(null);
  const importAction = useAction(async (p: string, name: string) => {
    const unlisten = await onDiscoveryProgress(setProgress).catch(() => undefined);
    try {
      return await importWallet(p, name);
    } finally {
      unlisten?.();
    }
  });

  const positions = useMemo(
    () => (pending ? pickPositions(pending.words.length, QUIZ_SIZE) : []),
    [pending],
  );

  // Best-effort scrub of the phrase on unmount (state is dropped with the component).
  const secretRef = useRef<string[] | null>(null);
  useEffect(() => {
    secretRef.current = pending?.words ?? null;
  });
  useEffect(
    () => () => {
      secretRef.current?.fill("");
    },
    [],
  );

  const clearSecrets = () => {
    pending?.words.fill("");
    setPending(null);
    setAnswers([]);
    setPhrase("");
    clearKey();
  };

  const clearKey = () => {
    setPrivateKey("");
    setShowKey(false);
  };

  const switchImportMode = (mode: ImportMode) => {
    if (mode === importMode) return;
    setPhrase("");
    clearKey();
    importAction.reset();
    keyAction.reset();
    setImportMode(mode);
  };

  // ------------------------------------------------------------ handlers

  const submitPassword = async (e: FormEvent) => {
    e.preventDefault();
    if (!passwordOk || initAction.busy) return;
    const res = await initAction.run(password);
    if (!res.ok) return;
    setPassword("");
    setConfirm("");
    setShowPassword(false);
    setShowConfirm(false);
    markUnlocked(client);
    setStep("choose");
  };

  const startCreate = async () => {
    const res = await beginAction.run(wordCount);
    if (!res.ok) return;
    setPending(res.value);
    setWrittenDown(false);
    setAnswers(Array(QUIZ_SIZE).fill(""));
    setQuizError(null);
    setStep("words");
  };

  const finishCreate = async (skipped: boolean) => {
    if (!pending || confirmAction.busy) return;
    const res = await confirmAction.run(pending.pendingId, walletName.trim() || "Main wallet");
    if (!res.ok) return;
    clearSecrets();
    if (skipped) setBackupReminder(res.value.id);
    else clearBackupReminder(res.value.id);
    await client.invalidateQueries({ predicate: (q) => q.queryKey[0] !== "appStatus" });
    navigate("/dashboard", { replace: true });
  };

  const submitQuiz = (e: FormEvent) => {
    e.preventDefault();
    if (!pending) return;
    const allCorrect = positions.every(
      (pos, i) => normalizeWord(answers[i] ?? "") === normalizeWord(pending.words[pos]),
    );
    if (!allCorrect) {
      setQuizError("Those words don't match. Check your written copy and try again.");
      return;
    }
    setQuizError(null);
    void finishCreate(false);
  };

  const submitImport = async (e: FormEvent) => {
    e.preventDefault();
    const normalized = normalizePhrase(phrase);
    if (!normalized || importAction.busy) return;
    setProgress(null);
    const res = await importAction.run(normalized, importName.trim() || "Imported wallet");
    // Never keep the phrase around, success or not.
    setPhrase("");
    if (!res.ok) return;
    setImported(res.value);
    setStep("imported");
    await client.invalidateQueries({ predicate: (q) => q.queryKey[0] !== "appStatus" });
  };

  const submitKey = async (e: FormEvent) => {
    e.preventDefault();
    const key = privateKey.trim();
    if (!key || keyAction.busy) return;
    const res = await keyAction.run(key, importName.trim() || "Imported wallet");
    // Never keep the key around, success or not.
    clearKey();
    if (!res.ok) return;
    setImported({ wallet: res.value.wallet, accounts: [res.value.account], skipped: [] });
    setStep("imported");
    await client.invalidateQueries({ predicate: (q) => q.queryKey[0] !== "appStatus" });
  };

  const leaveImport = () => {
    setPhrase("");
    clearKey();
    importAction.reset();
    keyAction.reset();
    setStep("choose");
  };

  // ------------------------------------------------------------- render

  let body;
  switch (step) {
    case "password":
      body = (
        <Card>
          <form className="stack" onSubmit={submitPassword}>
            <Heading
              title="Create a password"
              lead="This password encrypts your wallet on this computer. It can't be reset, so keep it somewhere safe."
            />
            <div className="secret-input">
              <TextField
                label="Password"
                type={showPassword ? "text" : "password"}
                autoComplete="new-password"
                autoFocus
                hint={`At least ${MIN_PASSWORD_LENGTH} characters.`}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
              />
              <Button
                variant="ghost"
                aria-pressed={showPassword}
                aria-label={showPassword ? "Hide password" : "Show password"}
                onClick={() => setShowPassword((v) => !v)}
              >
                {showPassword ? "Hide" : "Show"}
              </Button>
            </div>
            <div className="secret-input">
              <TextField
                label="Confirm password"
                type={showConfirm ? "text" : "password"}
                autoComplete="new-password"
                value={confirm}
                onChange={(e) => setConfirm(e.target.value)}
                error={mismatch ? "Passwords do not match." : null}
              />
              <Button
                variant="ghost"
                aria-pressed={showConfirm}
                aria-label={showConfirm ? "Hide confirm password" : "Show confirm password"}
                onClick={() => setShowConfirm((v) => !v)}
              >
                {showConfirm ? "Hide" : "Show"}
              </Button>
            </div>
            {initAction.error != null && (
              <Banner tone="danger">{errorMessage(initAction.error)}</Banner>
            )}
            <div className="row row-end">
              <Button
                type="submit"
                variant="primary"
                disabled={!passwordOk}
                busy={initAction.busy}
              >
                Continue
              </Button>
            </div>
          </form>
        </Card>
      );
      break;

    case "choose":
      body = (
        <div className="stack-lg">
          <Heading title="Set up your wallet" lead="Create a new wallet or bring one you already have." />
          {beginAction.error != null && (
            <Banner tone="danger">{errorMessage(beginAction.error)}</Banner>
          )}
          <div className="choice-grid">
            <Card as="div" className="choice gloss">
              <h2 className="card-title">New wallet</h2>
              <p className="muted">Generate a new recovery phrase on this computer.</p>
              <fieldset className="segmented" aria-label="Phrase length">
                {([12, 24] as const).map((n) => (
                  <label key={n}>
                    <input
                      type="radio"
                      name="word-count"
                      checked={wordCount === n}
                      onChange={() => setWordCount(n)}
                    />
                    {n} words
                  </label>
                ))}
              </fieldset>
              <Button variant="primary" onClick={startCreate} busy={beginAction.busy}>
                Create a new wallet
              </Button>
            </Card>
            <Card as="div" className="choice gloss">
              <h2 className="card-title">Existing wallet</h2>
              <p className="muted">Restore from a 12- or 24-word recovery phrase or a private key.</p>
              <div className="spacer" />
              <Button onClick={() => setStep("import")}>Import an existing wallet</Button>
            </Card>
          </div>
        </div>
      );
      break;

    case "words":
      body = pending && (
        <Card>
          <div className="stack">
            <Heading title="Your recovery phrase" />
            <Banner tone="danger" alert={false}>
              {PHRASE_WARNING}
            </Banner>
            <ol className="word-grid" aria-label="Recovery phrase">
              {pending.words.map((w, i) => (
                <li key={i}>
                  <span className="word-index">{i + 1}</span>
                  <span>{w}</span>
                </li>
              ))}
            </ol>
            <TextField
              label="Wallet name"
              value={walletName}
              maxLength={64}
              onChange={(e) => setWalletName(e.target.value)}
            />
            <Checkbox
              label="I have written these down"
              checked={writtenDown}
              onChange={(e) => setWrittenDown(e.target.checked)}
            />
            {confirmAction.error != null && (
              <Banner tone="danger">{errorMessage(confirmAction.error)}</Banner>
            )}
            <div className="row row-between">
              <Button
                variant="ghost"
                onClick={() => finishCreate(true)}
                busy={confirmAction.busy}
              >
                Skip for now
              </Button>
              <Button variant="primary" disabled={!writtenDown} onClick={() => setStep("quiz")}>
                Continue to check
              </Button>
            </div>
          </div>
        </Card>
      );
      break;

    case "quiz":
      body = pending && (
        <Card>
          <form className="stack" onSubmit={submitQuiz} autoComplete="off">
            <Heading
              title="Check your backup"
              lead="Enter these words from your written copy."
            />
            {positions.map((pos, i) => (
              <TextField
                key={pos}
                label={`Word #${pos + 1}`}
                autoComplete="off"
                autoCapitalize="off"
                spellCheck={false}
                autoFocus={i === 0}
                value={answers[i] ?? ""}
                onChange={(e) => {
                  const next = [...answers];
                  next[i] = e.target.value;
                  setAnswers(next);
                  setQuizError(null);
                }}
              />
            ))}
            {quizError && <Banner tone="danger">{quizError}</Banner>}
            {confirmAction.error != null && (
              <Banner tone="danger">{errorMessage(confirmAction.error)}</Banner>
            )}
            <div className="row row-between">
              <div className="row">
                <Button onClick={() => setStep("words")}>Show words again</Button>
                <Button variant="ghost" onClick={() => finishCreate(true)} disabled={confirmAction.busy}>
                  Skip for now
                </Button>
              </div>
              <Button
                type="submit"
                variant="primary"
                busy={confirmAction.busy}
                disabled={answers.some((a) => !a.trim())}
              >
                Confirm
              </Button>
            </div>
          </form>
        </Card>
      );
      break;

    case "import": {
      const busy = importAction.busy || keyAction.busy;
      body = (
        <Card>
          <form
            className="stack"
            onSubmit={importMode === "phrase" ? submitImport : submitKey}
            autoComplete="off"
          >
            <Heading
              title="Import an existing wallet"
              lead={importMode === "phrase" ? IMPORT_LEAD : KEY_IMPORT_LEAD}
            />
            <div className="segmented" role="group" aria-label="Import from">
              {(
                [
                  ["phrase", "Recovery phrase"],
                  ["key", "Private key"],
                ] as const
              ).map(([mode, label]) => (
                <button
                  key={mode}
                  type="button"
                  aria-pressed={importMode === mode}
                  disabled={busy}
                  onClick={() => switchImportMode(mode)}
                >
                  {label}
                </button>
              ))}
            </div>
            <TextField
              label="Wallet name"
              value={importName}
              maxLength={64}
              disabled={busy}
              onChange={(e) => setImportName(e.target.value)}
            />
            {importMode === "phrase" ? (
              <TextField
                multiline
                label="Recovery phrase"
                hint="12 or 24 words, separated by spaces."
                autoComplete="off"
                autoCapitalize="off"
                spellCheck={false}
                disabled={busy}
                value={phrase}
                onChange={(e) => {
                  setPhrase(e.target.value);
                  importAction.reset();
                }}
                error={importAction.error ? errorMessage(importAction.error) : null}
              />
            ) : (
              <div className="secret-input">
                <TextField
                  label="Private key"
                  type={showKey ? "text" : "password"}
                  className="mono"
                  hint={KEY_HINT}
                  autoComplete="off"
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  disabled={busy}
                  value={privateKey}
                  onChange={(e) => {
                    setPrivateKey(e.target.value);
                    keyAction.reset();
                  }}
                  error={keyAction.error ? keyImportError(keyAction.error) : null}
                />
                <Button
                  variant="ghost"
                  aria-pressed={showKey}
                  disabled={busy}
                  onClick={() => setShowKey((v) => !v)}
                >
                  {showKey ? "Hide" : "Show"}
                </Button>
              </div>
            )}
            {importAction.busy && (
              <div className="stack-sm">
                <div
                  className="progress"
                  role="progressbar"
                  aria-label="Looking for accounts"
                  aria-valuetext={progress ? `${progress.checked} checked` : "Starting"}
                />
                <p className="muted num" aria-live="polite">
                  {progress
                    ? `Looking for accounts… ${progress.checked} checked, ${progress.found} found.`
                    : "Looking for accounts…"}
                </p>
              </div>
            )}
            <div className="row row-between">
              <Button variant="ghost" onClick={leaveImport} disabled={busy}>
                Back
              </Button>
              <Button
                type="submit"
                variant="primary"
                busy={busy}
                disabled={importMode === "phrase" ? !normalizePhrase(phrase) : !privateKey.trim()}
              >
                Import
              </Button>
            </div>
          </form>
        </Card>
      );
      break;
    }

    case "imported":
      body = imported && (
        <Card>
          <div className="stack">
            <Heading
              title="Wallet imported"
              lead={`${imported.accounts.length} ${imported.accounts.length === 1 ? "account" : "accounts"} found in ${imported.wallet.name}.`}
            />
            <ul className="account-list" aria-label="Accounts found">
              {imported.accounts.map((a) => (
                <li key={a.address}>
                  <span>{a.name}</span>
                  <span className="mono muted">{a.address}</span>
                  <span className="muted text-xs">{derivationLabel(a.derivationPath)}</span>
                </li>
              ))}
            </ul>
            {imported.skipped.length > 0 && (
              <ul className="stack-tight text-sm" aria-label="Accounts already in the app">
                {imported.skipped.map((s) => (
                  <li key={s.address}>{skippedText(s)}</li>
                ))}
              </ul>
            )}
            <div className="row row-end">
              <Button variant="primary" onClick={() => navigate("/dashboard", { replace: true })}>
                Go to dashboard
              </Button>
            </div>
          </div>
        </Card>
      );
      break;
  }

  return (
    <div className="center-screen">
      <div className="center-panel">
        {step === "password" || step === "choose" ? (
          <div className="app-hero">
            <AppLogo size={80} />
            <p className="app-mark">SOL Wallet</p>
          </div>
        ) : (
          <p className="app-mark">SOL Wallet</p>
        )}
        {body}
      </div>
    </div>
  );
}

function Heading({ title, lead }: { title: string; lead?: string }) {
  return (
    <div className="stack-tight">
      <h1>{title}</h1>
      {lead && <p className="muted">{lead}</p>}
    </div>
  );
}
