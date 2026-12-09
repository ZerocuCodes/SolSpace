//! Application state shared by every command.
//!
//! Holds no secret material of its own: phrases and the vault password live
//! only inside [`Session`]. Settings are persisted in the AppDb `settings`
//! table; the CoinGecko key is read from there when needed and never cached
//! here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use wallet_core::WalletError;
use wallet_core::balances::Portfolio;
use wallet_core::db::{AppDb, LedgerDb};
use wallet_core::network::Network;
use wallet_core::prices::CoinGecko;
use wallet_core::rpc::RpcClient;
use wallet_core::send::PreviewStore;
use wallet_core::session::{DEFAULT_AUTO_LOCK, Session};
use wallet_core::swap::SwapStore;

use crate::deposits::{Deposit, DepositWatcher};

/// Settings table keys.
pub mod keys {
    pub const AUTO_LOCK_MINUTES: &str = "auto_lock_minutes";
    pub const RPC_MAINNET: &str = "rpc_mainnet";
    pub const RPC_DEVNET: &str = "rpc_devnet";
    pub const COINGECKO_API_KEY: &str = "coingecko_api_key";
    pub const COINGECKO_PRO: &str = "coingecko_pro";
    pub const NETWORK: &str = "network";
    /// `"false"` turns deposit notifications off (default on).
    pub const DEPOSIT_NOTIFICATIONS: &str = "deposit_notifications";
}

pub const MIN_AUTO_LOCK_MINUTES: u32 = 1;
pub const MAX_AUTO_LOCK_MINUTES: u32 = 120;

/// How long a fetched SOL/USD spot price (and the 24-hour chart) is reused.
const SOL_PRICE_TTL: Duration = Duration::from_secs(5 * 60);

pub const NETWORKS: [Network; 2] = [Network::Mainnet, Network::Devnet];

/// The `Io` message when another process holds the data folder's lock.
pub const DATA_DIR_IN_USE: &str = "the wallet data folder is in use by another running copy";

/// A network's client plus whether its endpoint has been shown to serve
/// that network (genesis hash). Success is cached per client; a rebuilt
/// client starts unverified, and a failed check is never cached.
#[derive(Clone)]
struct VerifiedRpc {
    client: RpcClient,
    verified: Arc<AtomicBool>,
}

/// Called whenever the session locks (explicitly or by the auto-lock timer).
pub type LockedHook = Box<dyn Fn() + Send + Sync>;

/// SOL/USD points: (unix ms, usd), oldest first.
pub type PriceSeries = Vec<(i64, f64)>;

/// Called with new deposits (when deposit notifications are on).
pub type DepositHook = Box<dyn Fn(&[Deposit]) + Send + Sync>;

pub struct AppState {
    /// Canonical app data directory (vault and databases). Commands refuse
    /// to write or read user-chosen files inside it.
    pub data_dir: PathBuf,
    pub session: Mutex<Session>,
    pub app_db: AppDb,
    pub ledgers: HashMap<Network, LedgerDb>,
    pub network: RwLock<Network>,
    pub previews: PreviewStore,
    pub swaps: SwapStore,
    /// One client per network, rebuilt when its RPC URL setting changes.
    rpc: RwLock<HashMap<Network, VerifiedRpc>>,
    /// Cached SOL/USD spot price.
    sol_usd: Mutex<Option<(Instant, f64)>>,
    /// Cached 24-hour SOL/USD chart: (unix ms, usd), oldest first.
    sol_chart: Mutex<Option<(Instant, PriceSeries)>>,
    /// Balance baselines for deposit notifications.
    pub deposits: DepositWatcher,
    /// Shows deposit notifications in the app; unset in unit tests.
    deposit_hook: OnceLock<DepositHook>,
    /// Serializes history syncs (one ledger writer at a time).
    pub sync_lock: tokio::sync::Mutex<()>,
    /// Emits the `locked` event in the app; unset in unit tests.
    locked_hook: OnceLock<LockedHook>,
    /// Exclusive OS lock on `<data_dir>/vault.lock`, held while this state
    /// lives, so two processes never write the vault (each would drop the
    /// other's new wallets). Released when the file is closed.
    _data_lock: std::fs::File,
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl AppState {
    /// Opens (creating if needed) `dir` with `vault.bin`, `app.sqlite`,
    /// `ledger-mainnet.sqlite` and `ledger-devnet.sqlite`, and applies the
    /// stored settings.
    pub fn open(dir: &Path) -> Result<Self, WalletError> {
        std::fs::create_dir_all(dir)
            .map_err(|_| WalletError::Io("failed to create data directory".into()))?;
        let dir = &std::fs::canonicalize(dir)
            .map_err(|_| WalletError::Io("failed to resolve data directory".into()))?;
        let data_lock = lock_data_dir(dir)?;
        let app_db = AppDb::open(&dir.join("app.sqlite"))?;
        let mut ledgers = HashMap::new();
        ledgers.insert(
            Network::Mainnet,
            LedgerDb::open(&dir.join("ledger-mainnet.sqlite"))?,
        );
        ledgers.insert(
            Network::Devnet,
            LedgerDb::open(&dir.join("ledger-devnet.sqlite"))?,
        );
        let network = match app_db.get_setting(keys::NETWORK)?.as_deref() {
            Some("devnet") => Network::Devnet,
            _ => Network::Mainnet,
        };
        let auto_lock = auto_lock_from(&app_db)?;
        let state = Self {
            data_dir: dir.clone(),
            session: Mutex::new(Session::new(dir.join("vault.bin"), auto_lock)),
            app_db,
            ledgers,
            network: RwLock::new(network),
            previews: PreviewStore::new(),
            swaps: SwapStore::new(),
            rpc: RwLock::new(HashMap::new()),
            sol_usd: Mutex::new(None),
            sol_chart: Mutex::new(None),
            deposits: DepositWatcher::default(),
            deposit_hook: OnceLock::new(),
            sync_lock: tokio::sync::Mutex::new(()),
            locked_hook: OnceLock::new(),
            _data_lock: data_lock,
        };
        for n in NETWORKS {
            state.rebuild_rpc(n)?;
        }
        Ok(state)
    }

    pub fn session(&self) -> MutexGuard<'_, Session> {
        guard(&self.session)
    }

    pub fn network(&self) -> Network {
        *self.network.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_network(&self, n: Network) {
        *self.network.write().unwrap_or_else(|e| e.into_inner()) = n;
    }

    pub fn ledger(&self, n: Network) -> &LedgerDb {
        &self.ledgers[&n]
    }

    /// The configured RPC URL of `n` (the default when unset or empty).
    pub fn rpc_url(&self, n: Network) -> Result<String, WalletError> {
        let key = match n {
            Network::Mainnet => keys::RPC_MAINNET,
            Network::Devnet => keys::RPC_DEVNET,
        };
        Ok(self
            .app_db
            .get_setting(key)?
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| n.default_rpc().to_string()))
    }

    /// Rebuilds the client of `n` from its current setting (unverified).
    pub fn rebuild_rpc(&self, n: Network) -> Result<(), WalletError> {
        let entry = VerifiedRpc {
            client: RpcClient::new(&self.rpc_url(n)?),
            verified: Arc::new(AtomicBool::new(false)),
        };
        self.rpc
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(n, entry);
        Ok(())
    }

    fn rpc_entry(&self, n: Network) -> VerifiedRpc {
        self.rpc.read().unwrap_or_else(|e| e.into_inner())[&n].clone()
    }

    /// The client bound to `n`, without the network check. Tests only:
    /// commands use [`Self::rpc_checked`].
    #[cfg(test)]
    pub fn rpc_for(&self, n: Network) -> RpcClient {
        self.rpc_entry(n).client
    }

    /// The client bound to `n` (a cheap clone: the HTTP pool is shared),
    /// after checking once per client that its endpoint really is `n`.
    /// Errors: `RpcNetworkMismatch(n)`, or the RPC error of the check.
    pub async fn rpc_checked(&self, n: Network) -> Result<RpcClient, WalletError> {
        let entry = self.rpc_entry(n);
        if !entry.verified.load(Ordering::Acquire) {
            entry.client.verify_network(n).await?;
            entry.verified.store(true, Ordering::Release);
        }
        Ok(entry.client)
    }

    /// CoinGecko client built from the stored key settings.
    pub fn coingecko(&self) -> Result<CoinGecko, WalletError> {
        let key = self.app_db.get_setting(keys::COINGECKO_API_KEY)?;
        let pro = self.app_db.get_setting(keys::COINGECKO_PRO)?.as_deref() == Some("true");
        Ok(CoinGecko::new(key, pro))
    }

    pub fn cached_sol_usd(&self) -> Option<f64> {
        match *guard(&self.sol_usd) {
            Some((at, p)) if at.elapsed() < SOL_PRICE_TTL => Some(p),
            _ => None,
        }
    }

    pub fn put_sol_usd(&self, p: f64) {
        *guard(&self.sol_usd) = Some((Instant::now(), p));
    }

    pub fn clear_sol_usd(&self) {
        *guard(&self.sol_usd) = None;
    }

    pub fn cached_sol_chart(&self) -> Option<PriceSeries> {
        match &*guard(&self.sol_chart) {
            Some((at, points)) if at.elapsed() < SOL_PRICE_TTL => Some(points.clone()),
            _ => None,
        }
    }

    pub fn put_sol_chart(&self, points: PriceSeries) {
        *guard(&self.sol_chart) = Some((Instant::now(), points));
    }

    /// Whether deposit notifications are on (the default).
    pub fn deposit_notifications(&self) -> Result<bool, WalletError> {
        Ok(self
            .app_db
            .get_setting(keys::DEPOSIT_NOTIFICATIONS)?
            .as_deref()
            != Some("false"))
    }

    /// Installs the deposit notifier (once; later calls are ignored).
    pub fn set_deposit_hook(&self, hook: DepositHook) {
        let _ = self.deposit_hook.set(hook);
    }

    /// Compares `p` with the last balances seen and notifies about any
    /// increase. The baseline is updated even when notifications are off,
    /// so turning them on never reports old deposits.
    pub fn observe_balances(&self, p: &Portfolio) {
        let found = self.deposits.observe(p);
        if found.is_empty() || !self.deposit_notifications().unwrap_or(true) {
            return;
        }
        if let Some(hook) = self.deposit_hook.get() {
            hook(&found);
        }
    }

    /// Installs the lock notifier (once; later calls are ignored).
    pub fn set_locked_hook(&self, hook: LockedHook) {
        let _ = self.locked_hook.set(hook);
    }

    /// Runs the lock notifier. Never call while holding the session lock.
    pub fn notify_locked(&self) {
        if let Some(hook) = self.locked_hook.get() {
            hook();
        }
    }

    /// Runs the auto-lock check; true (and notifies) if the session just
    /// locked.
    pub fn check_auto_lock(&self) -> bool {
        let just_locked = self.session().check_auto_lock();
        if just_locked {
            self.notify_locked();
        }
        just_locked
    }
}

/// Takes the exclusive lock on `<dir>/vault.lock` without waiting.
fn lock_data_dir(dir: &Path) -> Result<std::fs::File, WalletError> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("vault.lock"))
        .map_err(|_| WalletError::Io("failed to open the data folder lock".into()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(WalletError::Io(DATA_DIR_IN_USE.into())),
        Err(std::fs::TryLockError::Error(_)) => {
            Err(WalletError::Io("failed to lock the data folder".into()))
        }
    }
}

/// Stored auto-lock minutes (clamped to the allowed range), or the default.
pub fn auto_lock_from(db: &AppDb) -> Result<Duration, WalletError> {
    Ok(db
        .get_setting(keys::AUTO_LOCK_MINUTES)?
        .and_then(|v| v.parse::<u32>().ok())
        .map(|m| {
            Duration::from_secs(
                u64::from(m.clamp(MIN_AUTO_LOCK_MINUTES, MAX_AUTO_LOCK_MINUTES)) * 60,
            )
        })
        .unwrap_or(DEFAULT_AUTO_LOCK))
}
