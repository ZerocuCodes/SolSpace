//! Command request/response types. Serialized camelCase; integer amounts
//! that can exceed 2^53 are decimal strings (see `wallet_core::serde_util`).
//! These never carry vault internals (`VaultWallet`/`VaultContents`).

use serde::{Deserialize, Serialize};
use wallet_core::db::{AccountRow, ContactRow, WalletRow};
use wallet_core::ledger::{LedgerRow, LedgerTotals};
use wallet_core::network::Network;
use wallet_core::sync::SyncReport;
use wallet_core::vault::WalletKind;
use wallet_core::zeroize::Zeroizing;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStatus {
    pub initialized: bool,
    pub unlocked: bool,
    pub network: Network,
    /// Locked, and the PIN can unlock (else the password is needed).
    pub pin_locked: bool,
    /// A PIN is set (known while unlocked or PIN-locked; false otherwise).
    /// Sends then ask for the PIN.
    pub pin_set: bool,
}

/// A freshly generated phrase to show once. The words are zeroized when
/// this value is dropped (right after serialization).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewWallet {
    pub pending_id: String,
    pub words: Zeroizing<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalletInfo {
    pub id: String,
    pub name: String,
    /// Unix seconds.
    pub created_at: i64,
    /// `phrase` or `privateKey` (decides which actions the UI offers).
    pub kind: WalletKind,
}

impl WalletInfo {
    pub fn from_row(w: WalletRow, kind: WalletKind) -> Self {
        Self {
            id: w.id,
            name: w.name,
            created_at: w.created_at,
            kind,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub address: String,
    pub wallet_id: String,
    /// Derivation path, e.g. `m/44'/501'/0'/0'` (or `bare-seed`, `imported-key`).
    pub derivation_path: String,
    pub name: String,
    pub hidden: bool,
}

impl From<AccountRow> for AccountInfo {
    fn from(a: AccountRow) -> Self {
        Self {
            derivation_path: a.scheme.path_string(),
            address: a.address,
            wallet_id: a.wallet_id,
            name: a.name,
            hidden: a.hidden,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub wallet: WalletInfo,
    pub accounts: Vec<AccountInfo>,
    /// Discovered addresses not added because a live private-key wallet
    /// already holds them.
    pub skipped: Vec<SkippedAccount>,
}

/// A discovered account of a phrase that is already in the app as an
/// imported key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedAccount {
    pub address: String,
    pub derivation_path: String,
}

/// A wallet imported from a private key: exactly one account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportKeyResult {
    pub wallet: WalletInfo,
    pub account: AccountInfo,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerPage {
    /// The network these rows are from (the UI drops data of another).
    pub network: Network,
    pub rows: Vec<LedgerRow>,
    pub totals: LedgerTotals,
    /// Matching rows before pagination.
    pub total: usize,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResult {
    #[serde(flatten)]
    pub report: SyncReport,
    /// The network that was synced.
    pub network: Network,
    /// True: missing prices are being filled in the background; the
    /// `prices-updated` event fires when that finishes.
    pub prices_updating: bool,
}

/// Never contains the CoinGecko key itself, only whether one is set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub auto_lock_minutes: u32,
    pub rpc_mainnet: String,
    pub rpc_devnet: String,
    /// True when a CoinGecko API key is stored.
    pub coingecko_key: bool,
    pub coingecko_pro: bool,
    pub network: Network,
    /// Desktop notification when a balance goes up.
    pub deposit_notifications: bool,
}

/// Fields left out are unchanged. An empty RPC URL resets it to the default.
/// The CoinGecko key is changed only through `set_coingecko_key`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsPatch {
    pub auto_lock_minutes: Option<u32>,
    pub rpc_mainnet: Option<String>,
    pub rpc_devnet: Option<String>,
    pub deposit_notifications: Option<bool>,
}

/// An address-book entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub address: String,
    pub name: String,
    /// Unix seconds.
    pub created_at: i64,
}

impl From<ContactRow> for Contact {
    fn from(c: ContactRow) -> Self {
        Self {
            address: c.address,
            name: c.name,
            created_at: c.created_at,
        }
    }
}

/// An address we sent to on the current network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentRecipient {
    pub address: String,
    /// Unix seconds of the last send (0 if unknown).
    pub last_used: i64,
}

/// SOL/USD over the last 24 hours, oldest first. Empty on devnet (no price).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceChart {
    pub network: Network,
    pub points: Vec<PricePoint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PricePoint {
    /// Unix milliseconds.
    pub time: i64,
    pub usd: f64,
}
