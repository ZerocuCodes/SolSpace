//! Command logic over `&AppState`, testable without Tauri.
//!
//! Every function except [`app_status`], [`initialize`], [`unlock`],
//! [`lock`] and [`user_activity`] first applies the auto-lock timer and
//! returns `Locked` when locked. User-initiated actions use
//! [`require_unlocked`], which also records activity; read-only commands the
//! UI polls use [`require_unlocked_passive`], which does not, so background
//! refreshes never keep the session open. Input in the window is reported
//! with [`user_activity`].
//!
//! Nothing here logs. Passwords and phrases arrive as borrowed `&str`
//! (the wrappers hold them in `Zeroizing`) and go straight to `Session`.

use std::collections::{HashMap, HashSet};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wallet_core::WalletError;
use wallet_core::balances::{self, Portfolio};
use wallet_core::db::{AccountRow, WalletRow};
use wallet_core::derivation::{DerivationScheme, derive_address, private_key_address};
use wallet_core::discovery::{self, DiscoveryProgress};
use wallet_core::ledger::{self, LedgerFilter};
use wallet_core::network::Network;
use wallet_core::prices::{self, PriceFillReport};
use wallet_core::rpc::TxStatus;
use wallet_core::send::{self, SendPreview, SendRequest};
use wallet_core::swap::{self, SwapPreview, SwapRequest};
use wallet_core::sync::{self, SyncProgress};
use wallet_core::vault::WalletKind;
use wallet_core::zeroize::Zeroizing;

use super::dto::*;
use crate::state::{self, AppState, NETWORKS, keys};
use crate::synclog;

type Result<T> = std::result::Result<T, WalletError>;

const MAX_NAME_CHARS: usize = 64;
const MAX_LABEL_CHARS: usize = 64;
const MAX_NOTE_CHARS: usize = 2_000;
const MAX_URL_CHARS: usize = 2_048;
const MAX_API_KEY_CHARS: usize = 256;
/// Price files are small (`date,usd_price` per day).
const MAX_PRICE_FILE_BYTES: u64 = 10 * 1024 * 1024;
const AIRDROP_LAMPORTS: u64 = 1_000_000_000;
/// Address-book size limit.
const MAX_CONTACTS: usize = 1_000;
/// Recent recipients listed on the Send page.
const RECENT_RECIPIENTS: usize = 8;
/// Phrase-only actions (new account, scan) on a key wallet.
const ERR_KEY_WALLET: &str = "not available for a wallet imported from a private key";
/// New account: the derived address was added meanwhile (e.g. a concurrent
/// import); constant text instead of the raw SQLite constraint message.
const ERR_ACCOUNT_EXISTS: &str = "that account is already in the app; try again";
/// New account: every `Standard(i)` index is taken (never in practice).
const ERR_NO_FREE_INDEX: &str = "no free account index left in this wallet";
/// Highest + 1 hardened BIP-44 account index.
const MAX_STANDARD_INDEX: u32 = 1 << 31;

fn invalid(msg: &str) -> WalletError {
    WalletError::InvalidInput(msg.to_string())
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

// ------------------------------------------------------------- validation

/// For user-initiated actions: applies the auto-lock, then records
/// activity. Also emits `locked` (via the state's hook) when this call is
/// the one that observes the auto-lock firing.
pub fn require_unlocked(state: &AppState) -> Result<()> {
    authorize(state, true)
}

/// For read-only commands the UI polls: like [`require_unlocked`] but does
/// not record activity.
pub fn require_unlocked_passive(state: &AppState) -> Result<()> {
    authorize(state, false)
}

fn authorize(state: &AppState, activity: bool) -> Result<()> {
    let (just_locked, unlocked) = {
        let mut s = state.session();
        let just_locked = s.check_auto_lock();
        let unlocked = s.is_unlocked();
        if unlocked && activity {
            s.touch();
        }
        (just_locked, unlocked)
    };
    if just_locked {
        state.notify_locked();
    }
    if unlocked {
        Ok(())
    } else {
        Err(WalletError::Locked)
    }
}

fn clean_name(name: &str) -> Result<String> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > MAX_NAME_CHARS || n.chars().any(char::is_control) {
        return Err(invalid("name must be 1-64 printable characters"));
    }
    Ok(n.to_string())
}

/// Base58 of a 64-byte signature: 64..=88 characters of the bitcoin alphabet.
pub fn validate_signature(sig: &str) -> Result<()> {
    const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    if !(64..=88).contains(&sig.len()) || !sig.bytes().all(|b| ALPHABET.contains(&b)) {
        return Err(invalid("not a transaction signature"));
    }
    Ok(())
}

fn validate_path(path: &str) -> Result<&Path> {
    let p = Path::new(path);
    if path.is_empty() || !p.is_absolute() {
        return Err(invalid("path must be absolute"));
    }
    Ok(p)
}

/// `canonical` must come from `fs::canonicalize`, like `state.data_dir`, so
/// both have the same form (on Windows: the `\\?\` prefix, real casing, no
/// `..`, links resolved).
fn refuse_data_dir(state: &AppState, canonical: &Path) -> Result<()> {
    if canonical.starts_with(&state.data_dir) {
        return Err(invalid("files in the app data folder cannot be used"));
    }
    Ok(())
}

fn has_csv_extension(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
}

/// Resolves an export target: absolute, `.csv`, in an existing folder that
/// is not (inside) the app data dir. If the file exists, where it really
/// points is checked too.
fn export_target(state: &AppState, path: &str) -> Result<PathBuf> {
    let p = validate_path(path)?;
    if !has_csv_extension(p) {
        return Err(invalid("export file name must end in .csv"));
    }
    let (Some(name), Some(parent)) = (p.file_name(), p.parent()) else {
        return Err(invalid("not a file path"));
    };
    let parent = std::fs::canonicalize(parent)
        .map_err(|_| WalletError::Io("the export folder does not exist".into()))?;
    refuse_data_dir(state, &parent)?;
    let target = parent.join(name);
    if let Ok(real) = std::fs::canonicalize(&target) {
        refuse_data_dir(state, &real)?;
        if real.is_dir() {
            return Err(invalid("not a file path"));
        }
    }
    Ok(target)
}

/// Writes through a temp file in the target's folder, then renames it over
/// the target, so a failure never leaves a truncated or partial file.
fn write_atomically<T>(
    target: &Path,
    write: impl FnOnce(&mut dyn Write) -> Result<T>,
) -> Result<T> {
    let io = |msg: &str| WalletError::Io(msg.to_string());
    let dir = target.parent().ok_or_else(|| invalid("not a file path"))?;
    let name = target
        .file_name()
        .ok_or_else(|| invalid("not a file path"))?
        .to_string_lossy();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = dir.join(format!(".{name}.{}-{nonce}.tmp", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|_| io("could not create the CSV file"))?;
    let result = (|| {
        let mut w = BufWriter::new(file);
        let out = write(&mut w)?;
        let file = w
            .into_inner()
            .map_err(|_| io("could not write the CSV file"))?;
        file.sync_all()
            .map_err(|_| io("could not write the CSV file"))?;
        drop(file);
        std::fs::rename(&tmp, target).map_err(|_| io("could not replace the CSV file"))?;
        Ok(out)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// `https://<host>` anywhere, or `http://` to localhost / 127.0.0.1 only
/// (local validators). Empty means "use the default".
pub fn validate_rpc_url(url: &str) -> Result<String> {
    let u = url.trim();
    if u.is_empty() {
        return Ok(String::new());
    }
    let err = || invalid("RPC URL must be https:// (http:// only for localhost)");
    if u.len() > MAX_URL_CHARS {
        return Err(err());
    }
    let parsed = tauri::Url::parse(u).map_err(|_| err())?;
    let host = parsed.host_str().unwrap_or("");
    if host.is_empty() || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(err());
    }
    match parsed.scheme() {
        "https" => {}
        "http" if host == "localhost" || host == "127.0.0.1" => {}
        _ => return Err(err()),
    }
    Ok(u.to_string())
}

fn validate_api_key(key: &str) -> Result<()> {
    if key.len() > MAX_API_KEY_CHARS || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid("API key must be printable ASCII without spaces"));
    }
    Ok(())
}

// ------------------------------------------------------------- session

/// Emits `locked` if this call observes the auto-lock firing.
pub fn app_status(state: &AppState) -> AppStatus {
    let (initialized, just_locked, unlocked, pin_locked, pin_set) = {
        let mut s = state.session();
        let just_locked = s.check_auto_lock();
        let unlocked = s.is_unlocked();
        let pin_locked = s.is_pin_locked();
        let pin_set = pin_locked || (unlocked && s.has_pin().unwrap_or(false));
        (
            s.is_initialized(),
            just_locked,
            unlocked,
            pin_locked,
            pin_set,
        )
    };
    if just_locked {
        state.notify_locked();
    }
    AppStatus {
        initialized,
        unlocked,
        network: state.network(),
        pin_locked,
        pin_set,
    }
}

/// Keyboard/pointer input in the window. Applies the auto-lock first (input
/// never revives an expired session), then records activity. A no-op while
/// locked; never fails, so it cannot cause a lock loop.
pub fn user_activity(state: &AppState) {
    let just_locked = {
        let mut s = state.session();
        let just_locked = s.check_auto_lock();
        s.touch();
        just_locked
    };
    if just_locked {
        state.notify_locked();
    }
}

pub fn initialize(state: &AppState, password: &str) -> Result<()> {
    state.session().initialize(password)
}

pub fn unlock(state: &AppState, password: &str) -> Result<()> {
    state.session().unlock(password)
}

/// Ends a PIN lock (`Locked` when the password is needed instead). After the
/// last allowed wrong PIN the session is fully locked (`WrongPin` with
/// `remaining: 0`).
pub fn unlock_with_pin(state: &AppState, pin: &str) -> Result<()> {
    state.session().unlock_with_pin(pin)
}

/// Sets or replaces the PIN (password required).
pub fn set_pin(state: &AppState, password: &str, pin: &str) -> Result<()> {
    require_unlocked(state)?;
    state.session().set_pin(password, pin)
}

/// Removes the PIN (password required): locking and sends use the password again.
pub fn remove_pin(state: &AppState, password: &str) -> Result<()> {
    require_unlocked(state)?;
    state.session().remove_pin(password)
}

/// Always succeeds (locking a locked session is a no-op).
/// Emits `locked`.
pub fn lock(state: &AppState) {
    state.session().lock();
    state.notify_locked();
}

pub fn change_password(state: &AppState, old: &str, new: &str) -> Result<()> {
    require_unlocked(state)?;
    state.session().change_password(old, new)
}

// ------------------------------------------------------------- wallets

pub fn begin_new_wallet(state: &AppState, word_count: usize) -> Result<NewWallet> {
    require_unlocked(state)?;
    let (pending_id, words) = state.session().begin_new_wallet(word_count)?;
    Ok(NewWallet { pending_id, words })
}

/// Stores the pending wallet and its `Standard(0)` account "<name> 1".
pub fn confirm_new_wallet(state: &AppState, pending_id: &str, name: &str) -> Result<WalletInfo> {
    require_unlocked(state)?;
    let name = clean_name(name)?;
    let wallet_id = state.session().confirm_new_wallet(pending_id)?;
    let created_at = now();
    let result = (|| {
        let scheme = DerivationScheme::Standard(0);
        let address = derive(state, &wallet_id, &scheme)?;
        state.app_db.upsert_wallet(&wallet_id, &name, created_at)?;
        store_accounts(state, &wallet_id, &name, &[(scheme, address)]).map(|_| ())
    })();
    if let Err(e) = result {
        return Err(rollback_new_wallet(state, &wallet_id, e));
    }
    Ok(WalletInfo {
        id: wallet_id,
        name,
        created_at,
        kind: WalletKind::Phrase,
    })
}

/// Imports a phrase, discovers its active accounts on mainnet and stores
/// them. Accounts that belonged to a removed wallet with the same phrase are
/// moved to the new wallet (keeping their names). Accounts a live private-key
/// wallet already holds stay with it and are listed in `skipped`. On failure
/// the vault entry is removed again so the import can be retried.
pub async fn import_wallet(
    state: &AppState,
    phrase: &str,
    name: &str,
    progress: impl Fn(DiscoveryProgress) + Send + Sync,
) -> Result<ImportResult> {
    require_unlocked(state)?;
    let name = clean_name(name)?;
    let wallet_id = state.session().import_wallet(phrase)?;
    let created_at = now();
    let result: Result<Vec<SkippedAccount>> = async {
        let rpc = state.rpc_checked(Network::Mainnet).await?;
        let found =
            discovery::discover_for_wallet(&state.session, &wallet_id, &rpc, progress).await?;
        state.app_db.upsert_wallet(&wallet_id, &name, created_at)?;
        store_accounts(state, &wallet_id, &name, &found)
    }
    .await;
    let skipped = match result {
        Ok(skipped) => skipped,
        Err(e) => return Err(rollback_new_wallet(state, &wallet_id, e)),
    };
    Ok(ImportResult {
        wallet: WalletInfo {
            id: wallet_id.clone(),
            name,
            created_at,
            kind: WalletKind::Phrase,
        },
        accounts: wallet_accounts(state, &wallet_id)?,
        skipped,
    })
}

/// Imports a wallet from one private key (see
/// `wallet_core::derivation::parse_private_keypair` for the accepted forms)
/// with its single account, named like the wallet. No discovery, no RPC.
///
/// `DuplicateWallet` when the key's address is already an account of a
/// wallet that is not removed (e.g. index 0 of an imported phrase): checked
/// before the vault is written. An account of a removed wallet comes back
/// (name kept) under the new wallet. On a database failure the vault entry
/// is removed again.
pub fn import_private_key(state: &AppState, key: &str, name: &str) -> Result<ImportKeyResult> {
    require_unlocked(state)?;
    let name = clean_name(name)?;
    let address = private_key_address(key)?;
    let previous = state.app_db.account_wallet(&address)?;
    let removed = state.app_db.removed_wallet_ids()?;
    if previous
        .as_ref()
        .is_some_and(|owner| !removed.contains(owner))
    {
        return Err(WalletError::DuplicateWallet);
    }
    let (wallet_id, stored) = state.session().import_private_key(key)?;
    let created_at = now();
    let result = (|| {
        if stored != address {
            // Cannot happen (same parser); never store a mismatched row.
            return Err(WalletError::SignerMismatch);
        }
        state.app_db.upsert_wallet(&wallet_id, &name, created_at)?;
        if previous.is_some() {
            state
                .app_db
                .move_account(&address, &wallet_id, DerivationScheme::ImportedKey)
        } else {
            state.app_db.insert_account(&AccountRow {
                address: address.clone(),
                wallet_id: wallet_id.clone(),
                scheme: DerivationScheme::ImportedKey,
                name: name.clone(),
                hidden: false,
            })
        }
    })();
    if let Err(e) = result {
        return Err(rollback_new_wallet(state, &wallet_id, e));
    }
    let account = wallet_accounts(state, &wallet_id)?
        .into_iter()
        .find(|a| a.address == address)
        .ok_or(WalletError::NotFound)?;
    Ok(ImportKeyResult {
        wallet: WalletInfo {
            id: wallet_id,
            name,
            created_at,
            kind: WalletKind::PrivateKey,
        },
        account,
    })
}

/// Re-runs discovery for a stored wallet; adds newly active accounts and
/// returns all of the wallet's accounts.
pub async fn rescan_wallet(
    state: &AppState,
    wallet_id: &str,
    progress: impl Fn(DiscoveryProgress) + Send + Sync,
) -> Result<Vec<AccountInfo>> {
    require_unlocked(state)?;
    let wallet = live_wallet(state, wallet_id)?;
    refuse_key_wallet(&wallet)?;
    let rpc = state.rpc_checked(Network::Mainnet).await?;
    let found = discovery::discover_for_wallet(&state.session, wallet_id, &rpc, progress).await?;
    store_accounts(state, wallet_id, &wallet.name, &found)?;
    wallet_accounts(state, wallet_id)
}

pub fn list_wallets(state: &AppState) -> Result<Vec<WalletInfo>> {
    require_unlocked_passive(state)?;
    state
        .app_db
        .list_wallets()?
        .into_iter()
        .map(|w| wallet_info(state, w))
        .collect()
}

/// Accounts of every wallet that is not removed, in creation order.
pub fn list_accounts(state: &AppState) -> Result<Vec<AccountInfo>> {
    require_unlocked_passive(state)?;
    Ok(live_accounts(state)?
        .into_iter()
        .map(AccountInfo::from)
        .collect())
}

/// Adds the wallet's next `Standard(i)` account: the first index after the
/// wallet's highest whose address is not already an account of any wallet
/// (`accounts.address` is the primary key; e.g. a private-key wallet may hold
/// one of this phrase's addresses).
pub fn new_account(state: &AppState, wallet_id: &str, name: &str) -> Result<AccountInfo> {
    require_unlocked(state)?;
    let name = clean_name(name)?;
    refuse_key_wallet(&live_wallet(state, wallet_id)?)?;
    let mut index = state.app_db.next_standard_index(wallet_id)?;
    let (scheme, address) = loop {
        if index >= MAX_STANDARD_INDEX {
            return Err(invalid(ERR_NO_FREE_INDEX));
        }
        let scheme = DerivationScheme::Standard(index);
        let address = derive(state, wallet_id, &scheme)?;
        if state.app_db.account_wallet(&address)?.is_none() {
            break (scheme, address);
        }
        index += 1;
    };
    let row = AccountRow {
        address,
        wallet_id: wallet_id.to_string(),
        scheme,
        name,
        hidden: false,
    };
    match state.app_db.insert_account(&row) {
        Ok(()) => Ok(row.into()),
        Err(WalletError::Db(m)) if m.contains("UNIQUE constraint failed") => {
            Err(invalid(ERR_ACCOUNT_EXISTS))
        }
        Err(e) => Err(e),
    }
}

pub fn rename_account(state: &AppState, address: &str, name: &str) -> Result<()> {
    require_unlocked(state)?;
    let name = clean_name(name)?;
    state.app_db.rename_account(address, &name)
}

pub fn rename_wallet(state: &AppState, wallet_id: &str, name: &str) -> Result<()> {
    require_unlocked(state)?;
    let name = clean_name(name)?;
    state.app_db.rename_wallet(wallet_id, &name)
}

pub fn set_account_hidden(state: &AppState, address: &str, hidden: bool) -> Result<()> {
    require_unlocked(state)?;
    state.app_db.set_hidden(address, hidden)
}

/// Removes the phrase or key from the vault (password re-checked) and marks the
/// wallet removed. Its accounts and history stay for the books.
pub fn remove_wallet(state: &AppState, wallet_id: &str, password: &str) -> Result<()> {
    require_unlocked(state)?;
    {
        let mut s = state.session();
        s.verify_password(password)?;
        s.remove_wallet(wallet_id)?;
    }
    match state.app_db.mark_wallet_removed(wallet_id) {
        Err(WalletError::NotFound) => Ok(()),
        r => r,
    }
}

pub fn reveal_phrase(
    state: &AppState,
    wallet_id: &str,
    password: &str,
) -> Result<Zeroizing<Vec<String>>> {
    require_unlocked(state)?;
    state.session().reveal_phrase(wallet_id, password)
}

/// The key wallet's private key (canonical base58), password re-checked.
/// `InvalidInput` for phrase wallets.
pub fn reveal_private_key(
    state: &AppState,
    wallet_id: &str,
    password: &str,
) -> Result<Zeroizing<String>> {
    require_unlocked(state)?;
    state.session().reveal_private_key(wallet_id, password)
}

/// Undoes a wallet that reached the vault but whose setup then failed with
/// `cause`: removes it from the vault, then marks its DB row (if any)
/// removed, so the user can simply retry. Returns `cause` when that worked.
///
/// If the vault removal fails (e.g. the session locked meanwhile), the DB is
/// left as is (an existing row stays visible, so the user can remove the
/// wallet) and an `Io` error says the rollback failed.
pub(super) fn rollback_new_wallet(
    state: &AppState,
    wallet_id: &str,
    cause: WalletError,
) -> WalletError {
    if state.session().remove_wallet(wallet_id).is_err() {
        // From the DB alone: `live_wallet` asks the (now likely locked)
        // session for the kind and would fail.
        let listed = state
            .app_db
            .list_wallets()
            .is_ok_and(|ws| ws.iter().any(|w| w.id == wallet_id));
        let advice = if listed {
            "unlock, remove the wallet, and try again"
        } else {
            "restart the app; if the wallet is not listed, import it again"
        };
        return WalletError::Io(format!(
            "adding the wallet failed ({cause}) and could not be rolled back; {advice}"
        ));
    }
    match state.app_db.mark_wallet_removed(wallet_id) {
        Ok(()) | Err(WalletError::NotFound) => cause,
        Err(db) => WalletError::Io(format!(
            "adding the wallet failed ({cause}) and the database rollback failed ({db})"
        )),
    }
}

fn derive(state: &AppState, wallet_id: &str, scheme: &DerivationScheme) -> Result<String> {
    state
        .session()
        .with_seed(wallet_id, |seed| derive_address(seed, scheme))?
}

fn live_wallet(state: &AppState, wallet_id: &str) -> Result<WalletInfo> {
    state
        .app_db
        .list_wallets()?
        .into_iter()
        .find(|w| w.id == wallet_id)
        .ok_or(WalletError::NotFound)
        .and_then(|w| wallet_info(state, w))
}

/// The row plus its kind from the vault. A row whose vault entry is gone
/// (a failed rollback) is reported as a phrase wallet; its actions then
/// fail with `NotFound` from the vault, as before.
fn wallet_info(state: &AppState, w: WalletRow) -> Result<WalletInfo> {
    let kind = match state.session().wallet_kind(&w.id) {
        Ok(kind) => kind,
        Err(WalletError::NotFound) => WalletKind::Phrase,
        Err(e) => return Err(e),
    };
    Ok(WalletInfo::from_row(w, kind))
}

fn refuse_key_wallet(wallet: &WalletInfo) -> Result<()> {
    match wallet.kind {
        WalletKind::Phrase => Ok(()),
        WalletKind::PrivateKey => Err(invalid(ERR_KEY_WALLET)),
    }
}

fn was_imported_key(state: &AppState, address: &str) -> Result<bool> {
    Ok(state
        .app_db
        .list_accounts()?
        .iter()
        .any(|a| a.address == address && a.scheme == DerivationScheme::ImportedKey))
}

fn live_accounts(state: &AppState) -> Result<Vec<AccountRow>> {
    let removed = state.app_db.removed_wallet_ids()?;
    Ok(state
        .app_db
        .list_accounts()?
        .into_iter()
        .filter(|a| !removed.contains(&a.wallet_id))
        .collect())
}

fn wallet_accounts(state: &AppState, wallet_id: &str) -> Result<Vec<AccountInfo>> {
    Ok(state
        .app_db
        .list_accounts()?
        .into_iter()
        .filter(|a| a.wallet_id == wallet_id)
        .map(AccountInfo::from)
        .collect())
}

/// Inserts discovered accounts not yet known, named "<wallet name> N".
/// An address already owned by a removed wallet means the same phrase was
/// re-imported: all of that wallet's accounts move to `wallet_id` (an account
/// of a removed private-key wallet moves alone, with the phrase's scheme). An
/// address of a live wallet is left alone; those held by a live private-key
/// wallet are returned so the import can say so.
fn store_accounts(
    state: &AppState,
    wallet_id: &str,
    wallet_name: &str,
    found: &[(DerivationScheme, String)],
) -> Result<Vec<SkippedAccount>> {
    let removed = state.app_db.removed_wallet_ids()?;
    let mut skipped = Vec::new();
    for (scheme, address) in found {
        match state.app_db.account_wallet(address)? {
            Some(owner) if owner == wallet_id => {}
            Some(owner) if removed.contains(&owner) && was_imported_key(state, address)? => {
                // A removed key wallet's account: only it moves, re-derived.
                state.app_db.move_account(address, wallet_id, *scheme)?;
            }
            Some(owner) if removed.contains(&owner) => {
                state.app_db.reassign_accounts(&owner, wallet_id)?;
            }
            Some(_) => {
                if was_imported_key(state, address)? {
                    skipped.push(SkippedAccount {
                        address: address.clone(),
                        derivation_path: scheme.path_string(),
                    });
                }
            }
            None => {
                let n = wallet_accounts(state, wallet_id)?.len() + 1;
                state.app_db.insert_account(&AccountRow {
                    address: address.clone(),
                    wallet_id: wallet_id.to_string(),
                    scheme: *scheme,
                    name: format!("{wallet_name} {n}"),
                    hidden: false,
                })?;
            }
        }
    }
    Ok(skipped)
}

// ------------------------------------------------------------- balances & history

/// Balances of every live account on the current network. The SOL/USD spot
/// price (mainnet only; devnet SOL has no price) is cached for 5 minutes and
/// is `None` when CoinGecko fails.
pub async fn get_portfolio(state: &AppState) -> Result<Portfolio> {
    require_unlocked_passive(state)?;
    let network = state.network();
    let sol_usd = match network {
        Network::Devnet => None,
        Network::Mainnet => match state.cached_sol_usd() {
            Some(p) => Some(p),
            None => {
                let p = state.coingecko()?.current_sol_usd().await.ok();
                if let Some(p) = p {
                    state.put_sol_usd(p);
                }
                p
            }
        },
    };
    let p = balances_of(state, network, sol_usd).await?;
    state.observe_balances(&p);
    Ok(p)
}

/// The background deposit check (`lib.rs`): reads the current network's
/// balances, without prices, and notifies about increases. Runs locked too:
/// it reads only public chain data and the account names, and the
/// notification shows nothing more than an amount and an account name.
pub async fn check_deposits(state: &AppState) -> Result<()> {
    if !state.session().is_initialized() {
        return Ok(());
    }
    let p = balances_of(state, state.network(), None).await?;
    state.observe_balances(&p);
    Ok(())
}

async fn balances_of(
    state: &AppState,
    network: Network,
    sol_usd: Option<f64>,
) -> Result<Portfolio> {
    let rpc = state.rpc_checked(network).await?;
    let accounts = live_accounts(state)?;
    // Token accounts sync has seen (non-associated ones included), so balances
    // are read in one batched request.
    let ledger = state.ledger(network);
    let mut known = Vec::new();
    for a in &accounts {
        known.extend(
            ledger
                .token_accounts_for(&a.address)?
                .into_iter()
                .map(|t| t.address),
        );
    }
    balances::portfolio(&rpc, network, &accounts, &known, sol_usd).await
}

/// Syncs the current network's history for every account (removed wallets'
/// included, so their transfers keep internal tagging) and returns. Missing
/// SOL prices are not filled here (that can take minutes with a free
/// CoinGecko key): the caller runs [`fill_prices_for`] in the background.
pub async fn sync_history(
    state: &AppState,
    progress: impl Fn(SyncProgress) + Send + Sync,
) -> Result<SyncResult> {
    require_unlocked(state)?;
    let log = |msg: &str| synclog::append(&state.data_dir, msg);
    let network = state.network();
    log(&format!("sync requested ({network:?})"));
    let _one_at_a_time = match state.sync_lock.try_lock() {
        Ok(g) => g,
        Err(_) => {
            log("waiting for the running sync or price update to finish");
            state.sync_lock.lock().await
        }
    };
    let result = async {
        let accounts = state.app_db.list_accounts()?;
        let names: HashMap<String, String> = accounts
            .iter()
            .map(|a| (a.address.clone(), a.name.clone()))
            .collect();
        let owned: HashSet<String> = accounts.into_iter().map(|a| a.address).collect();
        log(&format!("started: {} accounts", owned.len()));
        let rpc = state.rpc_checked(network).await?;
        log("network verified");
        let ledger = state.ledger(network);
        sync::sync_all(&rpc, ledger, &owned, network, |p: SyncProgress| {
            if p.checked == 0 {
                let who = names.get(&p.address).map_or_else(
                    || format!("token account {}…", short(&p.address)),
                    Clone::clone,
                );
                log(&format!(
                    "syncing {who} ({} new so far)",
                    p.new_transactions
                ));
            }
            progress(p);
        })
        .await
    }
    .await;
    match &result {
        Ok(r) => log(&format!(
            "finished: {} new, {} skipped, {} pending{}",
            r.new_transactions,
            r.skipped,
            r.pending,
            if r.incomplete {
                ", stopped early (rate limited)"
            } else {
                ""
            }
        )),
        Err(e) => log(&format!("failed: {} ({e})", e.kind())),
    }
    Ok(SyncResult {
        report: result?,
        network,
        prices_updating: true,
    })
}

fn short(addr: &str) -> &str {
    addr.get(..4).unwrap_or(addr)
}

/// The price fill of one ledger, after a sync (run in the background).
pub async fn fill_prices_for(state: &AppState, network: Network) -> Result<PriceFillReport> {
    let _one_at_a_time = state.sync_lock.lock().await;
    synclog::append(&state.data_dir, "price update started");
    let r = fill_prices(state, network).await;
    synclog::append(
        &state.data_dir,
        &match &r {
            Ok(p) => format!(
                "price update finished: {} found, {} unavailable, {} pending",
                p.found, p.unavailable, p.pending
            ),
            Err(e) => format!("price update failed: {}", e.kind()),
        },
    );
    r
}

async fn fill_prices(state: &AppState, network: Network) -> Result<PriceFillReport> {
    let cg = state.coingecko()?;
    prices::fill_missing_prices(&cg, &state.app_db, state.ledger(network)).await
}

/// Re-runs the price fill on both ledgers (after a key change or a price
/// file import). Best effort: errors are returned for the first failure.
pub async fn refill_prices(state: &AppState) -> Result<()> {
    let _one_at_a_time = state.sync_lock.lock().await;
    for n in NETWORKS {
        fill_prices(state, n).await?;
    }
    Ok(())
}

pub fn query_ledger(state: &AppState, filter: &LedgerFilter) -> Result<LedgerPage> {
    require_unlocked_passive(state)?;
    let network = state.network();
    let (rows, totals, total) =
        ledger::query(&state.app_db, state.ledger(network), network, filter)?;
    Ok(LedgerPage {
        network,
        rows,
        totals,
        total,
    })
}

pub fn set_note(state: &AppState, signature: &str, note: &str) -> Result<()> {
    require_unlocked(state)?;
    validate_signature(signature)?;
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(invalid("note is too long"));
    }
    ledger::set_note(state.ledger(state.network()), signature, note)
}

fn clean_label(label: &str) -> Result<String> {
    let l = label.trim();
    if l.is_empty() || l.chars().count() > MAX_LABEL_CHARS || l.chars().any(char::is_control) {
        return Err(invalid("label must be 1-64 printable characters"));
    }
    Ok(l.to_string())
}

pub fn add_label(state: &AppState, signature: &str, label: &str) -> Result<()> {
    require_unlocked(state)?;
    validate_signature(signature)?;
    ledger::add_label(
        state.ledger(state.network()),
        signature,
        &clean_label(label)?,
    )
}

pub fn remove_label(state: &AppState, signature: &str, label: &str) -> Result<()> {
    require_unlocked(state)?;
    validate_signature(signature)?;
    ledger::remove_label(state.ledger(state.network()), signature, label.trim())
}

pub fn list_labels(state: &AppState) -> Result<Vec<String>> {
    require_unlocked_passive(state)?;
    ledger::all_labels(state.ledger(state.network()))
}

/// Writes the filtered ledger as CSV to `path` (from the save dialog).
/// Returns the number of data rows.
pub fn export_csv(state: &AppState, filter: &LedgerFilter, path: &str) -> Result<usize> {
    require_unlocked(state)?;
    let target = export_target(state, path)?;
    let network = state.network();
    write_atomically(&target, |w| {
        ledger::export_csv(&state.app_db, state.ledger(network), network, filter, w)
    })
}

// ------------------------------------------------------------- send

/// The request must be for the current network; it is prepared with that
/// network's RPC client.
pub async fn prepare_send(state: &AppState, req: SendRequest) -> Result<SendPreview> {
    require_unlocked(state)?;
    if req.network != state.network() {
        return Err(WalletError::NetworkMismatch);
    }
    if !live_accounts(state)?.iter().any(|a| a.address == req.from) {
        return Err(WalletError::NotFound);
    }
    let rpc = state.rpc_checked(req.network).await?;
    send::prepare_send(&rpc, &state.app_db, &state.session, &state.previews, req).await
}

/// Confirms with the current network's client; wallet-core rejects a
/// preview of another network with `NetworkMismatch`.
pub async fn confirm_send(state: &AppState, preview_id: &str, password: &str) -> Result<String> {
    require_unlocked(state)?;
    let network = state.network();
    let rpc = state.rpc_checked(network).await?;
    let to = state.previews.recipient(preview_id);
    let sig = match send::confirm_send(
        &rpc,
        &state.session,
        &state.previews,
        network,
        preview_id,
        password,
    )
    .await
    {
        Ok(sig) => sig,
        Err(e) => {
            // Too many wrong PINs: the session just locked fully.
            if e == (WalletError::WrongPin { remaining: 0 }) {
                state.notify_locked();
            }
            return Err(e);
        }
    };
    // Sent: a failure to remember the recipient must not look like a failed send.
    if let Some(to) = to {
        let _ = state.ledger(network).touch_recipient(&to, now());
    }
    Ok(sig)
}

// ------------------------------------------------------------- swap

/// Mainnet only (`NetworkMismatch` otherwise, or when `req` is for another
/// network than the current one).
pub async fn prepare_swap(state: &AppState, req: SwapRequest) -> Result<SwapPreview> {
    require_unlocked(state)?;
    if req.network != state.network() {
        return Err(WalletError::NetworkMismatch);
    }
    if !live_accounts(state)?.iter().any(|a| a.address == req.from) {
        return Err(WalletError::NotFound);
    }
    let rpc = state.rpc_checked(req.network).await?;
    swap::prepare_swap(&rpc, &state.app_db, &state.session, &state.swaps, req).await
}

pub async fn confirm_swap(state: &AppState, preview_id: &str, secret: &str) -> Result<String> {
    require_unlocked(state)?;
    let network = state.network();
    let rpc = state.rpc_checked(network).await?;
    let r = swap::confirm_swap(
        &rpc,
        &state.session,
        &state.swaps,
        network,
        preview_id,
        secret,
    )
    .await;
    if r == Err(WalletError::WrongPin { remaining: 0 }) {
        state.notify_locked();
    }
    r
}

// ------------------------------------------------------------- address book

pub fn list_contacts(state: &AppState) -> Result<Vec<Contact>> {
    require_unlocked_passive(state)?;
    Ok(state
        .app_db
        .list_contacts()?
        .into_iter()
        .map(Contact::from)
        .collect())
}

/// Saves `address` under `name`, or renames it if it is already saved.
pub fn save_contact(state: &AppState, address: &str, name: &str) -> Result<Contact> {
    require_unlocked(state)?;
    let address = send::canonical_address(address)?;
    let name = clean_name(name)?;
    let contacts = state.app_db.list_contacts()?;
    if contacts.len() >= MAX_CONTACTS && !contacts.iter().any(|c| c.address == address) {
        return Err(invalid("the address book is full"));
    }
    state.app_db.upsert_contact(&address, &name, now())?;
    state
        .app_db
        .list_contacts()?
        .into_iter()
        .find(|c| c.address == address)
        .map(Contact::from)
        .ok_or(WalletError::NotFound)
}

pub fn remove_contact(state: &AppState, address: &str) -> Result<()> {
    require_unlocked(state)?;
    state.app_db.remove_contact(address.trim())
}

/// Addresses recently sent to on the current network, newest first; our
/// own accounts are left out (the Send page lists them separately).
pub fn recent_recipients(state: &AppState) -> Result<Vec<RecentRecipient>> {
    require_unlocked_passive(state)?;
    let own: HashSet<String> = state
        .app_db
        .list_accounts()?
        .into_iter()
        .map(|a| a.address)
        .collect();
    Ok(state
        .ledger(state.network())
        .recent_recipients(RECENT_RECIPIENTS + own.len())?
        .into_iter()
        .filter(|(a, _)| !own.contains(a))
        .take(RECENT_RECIPIENTS)
        .map(|(address, last_used)| RecentRecipient { address, last_used })
        .collect())
}

/// SOL/USD over the last 24 hours (mainnet; devnet SOL has no price, so
/// the chart is empty there). Cached for 5 minutes.
pub async fn get_price_chart(state: &AppState) -> Result<PriceChart> {
    require_unlocked_passive(state)?;
    let network = state.network();
    let points = match network {
        Network::Devnet => Vec::new(),
        Network::Mainnet => match state.cached_sol_chart() {
            Some(p) => p,
            None => {
                let p = state.coingecko()?.sol_usd_24h().await?;
                state.put_sol_chart(p.clone());
                p
            }
        },
    };
    Ok(PriceChart {
        network,
        points: points
            .into_iter()
            .map(|(time, usd)| PricePoint { time, usd })
            .collect(),
    })
}

pub async fn send_status(state: &AppState, signature: &str) -> Result<TxStatus> {
    require_unlocked_passive(state)?;
    validate_signature(signature)?;
    let rpc = state.rpc_checked(state.network()).await?;
    send::send_status(&rpc, signature).await
}

/// Total time budget for [`test_rpc`] (one attempt, no retries).
const RPC_TEST_TIMEOUT: Duration = Duration::from_secs(10);

/// A throwaway client for checking a URL: one attempt, short timeout.
fn probe_client(url: &str) -> wallet_core::rpc::RpcClient {
    let mut rpc = wallet_core::rpc::RpcClient::new(url).with_timeout(RPC_TEST_TIMEOUT);
    rpc.max_retries = 0;
    rpc
}

/// Checks an RPC URL for `network` (same rules as [`update_settings`]; empty
/// is rejected) on a throwaway client: its genesis hash must be `network`'s
/// (else `RpcNetworkMismatch`), then one `getLatestBlockhash` is timed.
/// Returns that round-trip time in milliseconds. The URL is never stored,
/// and errors never contain it (the RPC client strips URLs from transport
/// errors).
pub async fn test_rpc(state: &AppState, network: Network, url: &str) -> Result<u64> {
    require_unlocked(state)?;
    let url = validate_rpc_url(url)?;
    if url.is_empty() {
        return Err(invalid("enter an RPC URL to test"));
    }
    let rpc = probe_client(&url);
    rpc.verify_network(network).await?;
    let started = std::time::Instant::now();
    rpc.get_latest_blockhash().await?;
    Ok(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX))
}

/// Devnet only: airdrops 1 SOL to one of our accounts.
pub async fn request_airdrop(state: &AppState, address: &str) -> Result<String> {
    require_unlocked(state)?;
    if state.network() != Network::Devnet {
        return Err(WalletError::NetworkMismatch);
    }
    if !live_accounts(state)?.iter().any(|a| a.address == address) {
        return Err(WalletError::NotFound);
    }
    state
        .rpc_checked(Network::Devnet)
        .await?
        .request_airdrop(address, AIRDROP_LAMPORTS)
        .await
}

/// Explorer URL of `signature` on `network`: the transaction's own network
/// (a pending send or ledger row knows it), not the current one. `network`
/// is validated by deserialization (mainnet | devnet only).
/// The author's pages linked from Settings → About. A closed list: the
/// webview picks one by name and never supplies a URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CreditLink {
    Github,
    Website,
}

pub fn credit_url(link: CreditLink) -> &'static str {
    match link {
        CreditLink::Github => "https://github.com/ZerocuCodes",
        CreditLink::Website => "https://zend.direct/",
    }
}

pub fn explorer_url(state: &AppState, network: Network, signature: &str) -> Result<String> {
    require_unlocked(state)?;
    validate_signature(signature)?;
    Ok(network.explorer_tx_url(signature))
}

// ------------------------------------------------------------- settings

pub fn get_settings(state: &AppState) -> Result<Settings> {
    require_unlocked_passive(state)?;
    let db = &state.app_db;
    let key_set = db
        .get_setting(keys::COINGECKO_API_KEY)?
        .is_some_and(|k| !k.trim().is_empty());
    Ok(Settings {
        auto_lock_minutes: (state::auto_lock_from(db)?.as_secs() / 60) as u32,
        rpc_mainnet: state.rpc_url(Network::Mainnet)?,
        rpc_devnet: state.rpc_url(Network::Devnet)?,
        coingecko_key: key_set,
        coingecko_pro: db.get_setting(keys::COINGECKO_PRO)?.as_deref() == Some("true"),
        network: state.network(),
        deposit_notifications: state.deposit_notifications()?,
    })
}

/// Validates the whole patch before writing any of it. A non-empty RPC URL
/// must serve its field's network (genesis hash checked on a throwaway
/// client), else nothing is written and `RpcNetworkMismatch` is returned.
pub async fn update_settings(state: &AppState, patch: &SettingsPatch) -> Result<Settings> {
    require_unlocked(state)?;
    let allowed = state::MIN_AUTO_LOCK_MINUTES..=state::MAX_AUTO_LOCK_MINUTES;
    if patch
        .auto_lock_minutes
        .is_some_and(|m| !allowed.contains(&m))
    {
        return Err(invalid("auto-lock must be 1-120 minutes"));
    }
    let mainnet = patch
        .rpc_mainnet
        .as_deref()
        .map(validate_rpc_url)
        .transpose()?;
    let devnet = patch
        .rpc_devnet
        .as_deref()
        .map(validate_rpc_url)
        .transpose()?;
    // Empty = the built-in default, which is known to be right.
    for (url, network) in [(&mainnet, Network::Mainnet), (&devnet, Network::Devnet)] {
        if let Some(url) = url.as_deref().filter(|u| !u.is_empty()) {
            probe_client(url).verify_network(network).await?;
        }
    }

    let db = &state.app_db;
    if let Some(m) = patch.auto_lock_minutes {
        db.set_setting(keys::AUTO_LOCK_MINUTES, &m.to_string())?;
        state
            .session()
            .set_auto_lock(Duration::from_secs(u64::from(m) * 60));
    }
    for (url, key, network) in [
        (mainnet, keys::RPC_MAINNET, Network::Mainnet),
        (devnet, keys::RPC_DEVNET, Network::Devnet),
    ] {
        if let Some(url) = url {
            db.set_setting(key, &url)?;
            state.rebuild_rpc(network)?;
        }
    }
    if let Some(on) = patch.deposit_notifications {
        db.set_setting(
            keys::DEPOSIT_NOTIFICATIONS,
            if on { "true" } else { "false" },
        )?;
    }
    get_settings(state)
}

/// Stores (or with `None`/empty, clears) the CoinGecko key and tier, and
/// clears every date's price status so unavailable dates are retried. The
/// caller then runs [`refill_prices`].
pub fn set_coingecko_key(state: &AppState, key: Option<&str>, pro: bool) -> Result<()> {
    require_unlocked(state)?;
    let key = key.map(str::trim).unwrap_or("");
    validate_api_key(key)?;
    state.app_db.set_setting(keys::COINGECKO_API_KEY, key)?;
    state
        .app_db
        .set_setting(keys::COINGECKO_PRO, if pro { "true" } else { "false" })?;
    state.clear_sol_usd();
    clear_price_status(state)
}

fn clear_price_status(state: &AppState) -> Result<()> {
    for n in NETWORKS {
        state.ledger(n).clear_price_status()?;
    }
    Ok(())
}

/// Imports a `date,usd_price` CSV (path from the open dialog). Returns the
/// number of rows; the caller then runs [`refill_prices`].
pub fn import_price_file(state: &AppState, path: &str) -> Result<usize> {
    require_unlocked(state)?;
    let path = validate_path(path)?;
    let real = std::fs::canonicalize(path)
        .map_err(|_| WalletError::Io("could not open the price file".into()))?;
    refuse_data_dir(state, &real)?;
    let file = std::fs::File::open(&real)
        .map_err(|_| WalletError::Io("could not open the price file".into()))?;
    let len = file
        .metadata()
        .map_err(|_| WalletError::Io("could not read the price file".into()))?
        .len();
    if len > MAX_PRICE_FILE_BYTES {
        return Err(invalid("price file is larger than 10 MB"));
    }
    let n = prices::import_price_csv(&state.app_db, file)?;
    clear_price_status(state)?;
    Ok(n)
}

pub fn set_network(state: &AppState, network: Network) -> Result<()> {
    require_unlocked(state)?;
    let value = match network {
        Network::Mainnet => "mainnet",
        Network::Devnet => "devnet",
    };
    state.app_db.set_setting(keys::NETWORK, value)?;
    state.set_network(network);
    Ok(())
}
