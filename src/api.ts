// Typed wrappers over the Tauri commands in src-tauri/src/commands.
//
// Every command rejects with a `WalletError` ({ kind, message, signature? }).
//
// LOCK SIGNAL: the UI must treat ANY rejection with `kind === "Locked"` as
// "the session is locked" and show the unlock screen, exactly like the
// `locked` event (see `onLocked`). The event is best-effort (it fires on
// `lock()`, on the 15 s auto-lock timer, and when a command or `appStatus`
// observes the auto-lock); the error is authoritative.
// Integer amounts that can exceed 2^53 (lamports, token base units) are
// decimal strings; never convert them with Number() for arithmetic.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";

// ------------------------------------------------------------------ types

export type Network = "mainnet" | "devnet";

export type WalletErrorKind =
  | "WrongPassword"
  /** Wrong PIN; see `remaining`. At 0 the wallet locked fully (password needed). */
  | "WrongPin"
  | "WeakPassword"
  | "AlreadyInitialized"
  | "Locked"
  | "InvalidPhrase"
  | "InvalidPrivateKey"
  /** A 32-byte value (an address) was given as a private key. */
  | "LooksLikeAddress"
  | "InvalidDerivationPath"
  | "DuplicateWallet"
  | "Rpc"
  | "RateLimited"
  | "Db"
  | "InvalidAddress"
  | "InvalidAmount"
  | "NetworkMismatch"
  | "SimulationFailed"
  | "NotFound"
  | "Io"
  | "SendFailed"
  | "SendInProgress"
  | "SignerMismatch"
  | "InvalidInput"
  /** The RPC endpoint configured for `network` serves another cluster. */
  | "RpcNetworkMismatch";

export interface WalletError {
  kind: WalletErrorKind;
  message: string;
  /** Only for `SendFailed`: retry the same preview or poll this signature. */
  signature?: string;
  /** Only for `RpcNetworkMismatch`: the network the endpoint is NOT. */
  network?: Network;
  /** Only for `WrongPin`: attempts left before the password is required. */
  remaining?: number;
}

export function isWalletError(e: unknown): e is WalletError {
  return (
    typeof e === "object" &&
    e !== null &&
    typeof (e as WalletError).kind === "string" &&
    typeof (e as WalletError).message === "string"
  );
}

export interface AppStatus {
  initialized: boolean;
  unlocked: boolean;
  network: Network;
  /** Locked, and the PIN can unlock (else the password is needed). */
  pinLocked?: boolean;
  /** A PIN is set: sends ask for it instead of the password. */
  pinSet?: boolean;
}

export interface NewWallet {
  pendingId: string;
  words: string[];
}

/** What a wallet was created from. Key wallets have exactly one account. */
export type WalletKind = "phrase" | "privateKey";

export interface WalletInfo {
  id: string;
  name: string;
  /** Unix seconds. */
  createdAt: number;
  kind: WalletKind;
}

export interface AccountInfo {
  address: string;
  walletId: string;
  /** e.g. "m/44'/501'/0'/0'", "bare-seed", or "imported-key". */
  derivationPath: string;
  name: string;
  hidden: boolean;
}

export interface ImportResult {
  wallet: WalletInfo;
  accounts: AccountInfo[];
  /** Discovered accounts not added: a private-key wallet already holds them. */
  skipped: SkippedAccount[];
}

export interface SkippedAccount {
  address: string;
  derivationPath: string;
}

export interface ImportKeyResult {
  wallet: WalletInfo;
  account: AccountInfo;
}

export interface DiscoveryProgress {
  schemeLabel: "standard" | "legacy" | "root" | "bare-seed";
  index: number | null;
  checked: number;
  found: number;
}

export interface AssetBalance {
  /** "SOL" or a mint address. */
  asset: string;
  symbol: string;
  decimals: number;
  /** Base units (decimal string). */
  amount: string;
  usdValue: number | null;
}

export interface AccountBalances {
  address: string;
  name: string;
  hidden: boolean;
  assets: AssetBalance[];
}

export interface Portfolio {
  /** The network these balances are from. */
  network: Network;
  accounts: AccountBalances[];
  totalUsd: number | null;
  solUsd: number | null;
}

export interface SyncProgress {
  address: string;
  pages: number;
  /** Signatures of `address` handled so far in this run; 0 = just started. */
  checked: number;
  newTransactions: number;
}

export interface SyncResult {
  newTransactions: number;
  addressesSynced: number;
  /** True when the RPC rate-limited the run; sync again later. */
  incomplete: boolean;
  skipped: number;
  pending: number;
  /** The network that was synced. */
  network: Network;
  /** Missing prices are being filled in the background (`onPricesUpdated` fires when done). */
  pricesUpdating: boolean;
}

export type Direction = "in" | "out" | "internal";
export type TxKind = "transfer" | "other" | "spam";

/** Every field is optional; omitted = no restriction. */
/** Row order; amount and USD compare sizes (in or out), unpriced rows last. */
export type LedgerSort = "dateDesc" | "dateAsc" | "amountDesc" | "amountAsc" | "usdDesc" | "usdAsc";

export interface LedgerFilter {
  accounts?: string[];
  assets?: string[];
  direction?: Direction | null;
  /** Inclusive unix-seconds bounds. */
  from?: number | null;
  to?: number | null;
  label?: string | null;
  text?: string | null;
  showHidden?: boolean;
  /** Page size; 0 = no limit. */
  limit?: number;
  offset?: number;
  /** Default "dateDesc". Ignored by CSV export (always oldest first). */
  sort?: LedgerSort;
}

export interface LedgerRow {
  signature: string;
  blockTime: number | null;
  account: string;
  accountName: string;
  toAccount: string | null;
  asset: string;
  symbol: string;
  decimals: number;
  /** Signed base units (decimal string); negative = out. */
  amount: string;
  direction: Direction;
  /** Lamports (decimal string), only on the row carrying the fee. */
  feeLamports: string | null;
  counterparty: string | null;
  success: boolean;
  kind: TxKind;
  usdPrice: number | null;
  usdValue: number | null;
  /** coingecko | imported | assumed_peg | none | pending | unavailable */
  priceSource: string;
  labels: string[];
  note: string | null;
  explorerUrl: string;
}

export interface LedgerTotals {
  inUsd: number;
  outUsd: number;
  /** Lamports (decimal string). */
  feesSol: string;
  unpricedRows: number;
}

export interface LedgerPage {
  /** The network these rows are from. */
  network: Network;
  rows: LedgerRow[];
  totals: LedgerTotals;
  total: number;
}

export interface SendRequest {
  network: Network;
  from: string;
  to: string;
  /** "SOL" or a registry mint. */
  asset: string;
  /** Decimal amount in whole units, e.g. "1.5". Ignored when `max`. */
  amount: string;
  max: boolean;
}

export type SendWarning =
  | "OffCurveRecipient"
  | "RecipientIsTokenAccount"
  | "RecipientIsMint"
  | "SendingToSelf"
  /** The preview cannot be confirmed: disable Confirm. */
  | "InsufficientSolForFees"
  /** Max SOL kept the rent-exempt minimum (the sender holds token accounts). */
  | "KeepsRentReserve";

export interface SendPreview {
  previewId: string;
  network: Network;
  from: string;
  to: string;
  asset: string;
  symbol: string;
  /** Base units (decimal string). */
  amountRaw: string;
  decimals: number;
  /** Lamports (decimal string). */
  feeLamports: string;
  /** Lamports (decimal string); "0" when no token account is created. */
  ataRentLamports: string;
  warnings: SendWarning[];
  /** Estimated unix seconds when the blockhash expires. */
  expiresAt: number;
}

export interface SwapRequest {
  network: Network;
  from: string;
  inputAsset: string;
  outputAsset: string;
  amount: string;
  max: boolean;
  slippageBps?: number;
}

export interface SwapPreview {
  previewId: string;
  network: Network;
  from: string;
  inputAsset: string;
  inputSymbol: string;
  inputDecimals: number;
  inAmountRaw: string;
  outputAsset: string;
  outputSymbol: string;
  outputDecimals: number;
  outAmountRaw: string;
  // worst case after slippage
  minOutRaw: string;
  slippageBps: number;
  priceImpactPct: number;
  route: string[];
  feeLamports: string;
  expiresAt: number;
}

export type TxStatus =
  | { status: "processed" }
  | { status: "confirmed" }
  | { status: "finalized" }
  | { status: "failed"; error: string };

export interface Settings {
  autoLockMinutes: number;
  rpcMainnet: string;
  rpcDevnet: string;
  /** Whether a CoinGecko key is stored (the key itself is never returned). */
  coingeckoKey: boolean;
  coingeckoPro: boolean;
  network: Network;
  /** Desktop notification when a balance goes up. */
  depositNotifications: boolean;
}

/** Omitted fields are unchanged; an empty RPC URL resets it to the default. */
export interface SettingsPatch {
  autoLockMinutes?: number;
  rpcMainnet?: string;
  rpcDevnet?: string;
  depositNotifications?: boolean;
}

/** An address-book entry (the same address on every network). */
export interface Contact {
  address: string;
  name: string;
  /** Unix seconds. */
  createdAt: number;
}

/** An address sent to on the current network. */
export interface RecentRecipient {
  address: string;
  /** Unix seconds of the last send (0 if unknown). */
  lastUsed: number;
}

/** SOL/USD over the last 24 hours, oldest first; empty on devnet. */
export interface PriceChart {
  network: Network;
  points: { time: number; usd: number }[];
}

// --------------------------------------------------------------- commands

export const appStatus = () => invoke<AppStatus>("app_status");

/**
 * Reports user input to the auto-lock timer (call throttled; see
 * `useActivityReporter`). A no-op while locked; never rejects with Locked.
 * Read-only commands (portfolio, ledger, lists, settings, send status) do
 * not count as activity.
 */
export const userActivity = () => invoke<void>("user_activity");

export const initialize = (password: string) => invoke<void>("initialize", { password });

export const unlock = (password: string) => invoke<void>("unlock", { password });

export const lock = () => invoke<void>("lock");

/** Ends a PIN lock. `WrongPin` (with `remaining`); `Locked` when the password is needed. */
export const unlockWithPin = (pin: string) => invoke<void>("unlock_with_pin", { pin });

/** Sets or replaces the 4-8 digit PIN (password required). */
export const setPin = (password: string, pin: string) => invoke<void>("set_pin", { password, pin });

/** Removes the PIN (password required). */
export const removePin = (password: string) => invoke<void>("remove_pin", { password });

export const beginNewWallet = (wordCount: 12 | 24) =>
  invoke<NewWallet>("begin_new_wallet", { wordCount });

export const confirmNewWallet = (pendingId: string, name: string) =>
  invoke<WalletInfo>("confirm_new_wallet", { pendingId, name });

/** Runs account discovery on mainnet; listen with `onDiscoveryProgress`. */
export const importWallet = (phrase: string, name: string) =>
  invoke<ImportResult>("import_wallet", { phrase, name });

/**
 * Imports one private key (base58 of the 64-byte keypair, or a Solana CLI
 * keypair file's JSON array). `key` is a secret: never cache or log it.
 */
export const importPrivateKey = (key: string, name: string) =>
  invoke<ImportKeyResult>("import_private_key", { key, name });

export const rescanWallet = (walletId: string) =>
  invoke<AccountInfo[]>("rescan_wallet", { walletId });

export const listWallets = () => invoke<WalletInfo[]>("list_wallets");

export const listAccounts = () => invoke<AccountInfo[]>("list_accounts");

export const newAccount = (walletId: string, name: string) =>
  invoke<AccountInfo>("new_account", { walletId, name });

export const renameAccount = (address: string, name: string) =>
  invoke<void>("rename_account", { address, name });

/** Changes a wallet's nickname (1–64 printable characters). */
export const renameWallet = (walletId: string, name: string) =>
  invoke<void>("rename_wallet", { walletId, name });

export const setAccountHidden = (address: string, hidden: boolean) =>
  invoke<void>("set_account_hidden", { address, hidden });

export const removeWallet = (walletId: string, password: string) =>
  invoke<void>("remove_wallet", { walletId, password });

export const revealPhrase = (walletId: string, password: string) =>
  invoke<string[]>("reveal_phrase", { walletId, password });

/** Password re-checked. The key is a secret: component state only. */
export const revealPrivateKey = (walletId: string, password: string) =>
  invoke<string>("reveal_private_key", { walletId, password });

export const changePassword = (old: string, newPassword: string) =>
  invoke<void>("change_password", { old, new: newPassword });

export const getPortfolio = () => invoke<Portfolio>("get_portfolio");

/** Listen with `onSyncProgress`. */
export const syncHistory = () => invoke<SyncResult>("sync_history");

export const queryLedger = (filter: LedgerFilter) =>
  invoke<LedgerPage>("query_ledger", { filter });

export const setNote = (signature: string, note: string) =>
  invoke<void>("set_note", { signature, note });

export const addLabel = (signature: string, label: string) =>
  invoke<void>("add_label", { signature, label });

export const removeLabel = (signature: string, label: string) =>
  invoke<void>("remove_label", { signature, label });

export const listLabels = () => invoke<string[]>("list_labels");

/** `path` must be absolute (use `chooseCsvSavePath`). Returns rows written. */
export const exportCsv = (filter: LedgerFilter, path: string) =>
  invoke<number>("export_csv", { filter, path });

export const prepareSend = (req: SendRequest) => invoke<SendPreview>("prepare_send", { req });

/**
 * On `SendFailed`, retry with the SAME previewId or poll `error.signature`
 * with `sendStatus`; never prepare a new send. `NotFound` = preview expired.
 */
export const confirmSend = (previewId: string, password: string) =>
  invoke<string>("confirm_send", { previewId, password });

// mainnet only (Jupiter). NetworkMismatch on devnet
export const prepareSwap = (req: SwapRequest) => invoke<SwapPreview>("prepare_swap", { req });

// same SendFailed / NotFound contract as confirmSend
export const confirmSwap = (previewId: string, password: string) =>
  invoke<string>("confirm_swap", { previewId, password });

/** Rejects with `NotFound` while the cluster does not know the signature. */
export const sendStatus = (signature: string) => invoke<TxStatus>("send_status", { signature });

export const getSettings = () => invoke<Settings>("get_settings");

/** Address book, sorted by name. */
export const listContacts = () => invoke<Contact[]>("list_contacts");

/** Saves (or renames) a contact. `InvalidAddress` / `InvalidInput` on bad input. */
export const saveContact = (address: string, name: string) =>
  invoke<Contact>("save_contact", { address, name });

export const removeContact = (address: string) => invoke<void>("remove_contact", { address });

/** Up to 8 addresses recently sent to on the current network, newest first. */
export const recentRecipients = () => invoke<RecentRecipient[]>("recent_recipients");

/** 24-hour SOL/USD price history (cached 5 minutes by the backend). */
export const getPriceChart = () => invoke<PriceChart>("get_price_chart");

export const updateSettings = (patch: SettingsPatch) =>
  invoke<Settings>("update_settings", { patch });

/**
 * Checks that `url` serves `network` (else `RpcNetworkMismatch`), then times
 * one `getLatestBlockhash` (validated like `updateSettings`, never stored).
 * Resolves to the round-trip time in milliseconds.
 */
export const testRpc = (network: Network, url: string) =>
  invoke<number>("test_rpc", { network, url });

/** `null` clears the key. Prices are re-fetched in the background. */
export const setCoingeckoKey = (key: string | null, pro: boolean) =>
  invoke<void>("set_coingecko_key", { key, pro });

/** `path` must be absolute (use `choosePriceFile`). Returns rows imported. */
export const importPriceFile = (path: string) => invoke<number>("import_price_file", { path });

export const setNetwork = (network: Network) => invoke<void>("set_network", { network });

/** Devnet only (else `NetworkMismatch`); 1 SOL to one of our accounts. */
export const requestAirdrop = (address: string) =>
  invoke<string>("request_airdrop", { address });

/** The author's pages (Settings → About); the backend holds the URLs. */
export type CreditLink = "github" | "website";

export const openCreditLink = (link: CreditLink) => invoke<void>("open_credit_link", { link });

/** Opens the transaction in the system browser on `network` (the transaction's own). */
export const openExplorer = (network: Network, signature: string) =>
  invoke<void>("open_explorer", { network, signature });

// ----------------------------------------------------------------- events

export const onSyncProgress = (cb: (p: SyncProgress) => void): Promise<UnlistenFn> =>
  listen<SyncProgress>("sync-progress", (e) => cb(e.payload));

export const onDiscoveryProgress = (cb: (p: DiscoveryProgress) => void): Promise<UnlistenFn> =>
  listen<DiscoveryProgress>("discovery-progress", (e) => cb(e.payload));

/**
 * Fired whenever the session locks: `lock()`, the auto-lock timer, or a
 * command that found the timer expired. A `Locked` error means the same.
 */
/** A background price fill finished: ledger USD values may have changed. */
export const onPricesUpdated = (cb: () => void): Promise<UnlistenFn> =>
  listen("prices-updated", () => cb());

export const onLocked = (cb: () => void): Promise<UnlistenFn> => listen("locked", () => cb());

/** A balance went up (the desktop notification was shown): refetch balances. */
export const onDeposit = (cb: () => void): Promise<UnlistenFn> => listen("deposit", () => cb());

// ---------------------------------------------------------------- dialogs

/** Save dialog for a CSV export; `null` if cancelled. */
export const chooseCsvSavePath = (defaultPath = "ledger.csv") =>
  save({ defaultPath, filters: [{ name: "CSV", extensions: ["csv"] }] });

/** Open dialog for a `date,usd_price` CSV; `null` if cancelled. */
export const choosePriceFile = () =>
  open({ multiple: false, directory: false, filters: [{ name: "CSV", extensions: ["csv"] }] });
