//! Tauri command wrappers. Each is a one-liner over [`inner`] (which holds
//! the logic and is unit-tested without Tauri). Commands are `async` so the
//! Argon2 and RPC work never runs on the main (UI) thread.
//!
//! Secrets passed in (passwords, phrases, private keys, the CoinGecko key) are moved into
//! `Zeroizing` immediately and never stored in `AppState` or logged.

pub mod dto;
pub mod inner;
#[cfg(test)]
mod tests;

use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use wallet_core::WalletError;
use wallet_core::balances::Portfolio;
use wallet_core::discovery::DiscoveryProgress;
use wallet_core::ledger::LedgerFilter;
use wallet_core::network::Network;
use wallet_core::rpc::TxStatus;
use wallet_core::send::{SendPreview, SendRequest};
use wallet_core::swap::{SwapPreview, SwapRequest};
use wallet_core::sync::SyncProgress;
use wallet_core::zeroize::Zeroizing;

use crate::state::AppState;
use dto::*;

type Result<T> = std::result::Result<T, WalletError>;

pub const EVENT_SYNC_PROGRESS: &str = "sync-progress";
pub const EVENT_DISCOVERY_PROGRESS: &str = "discovery-progress";
pub const EVENT_LOCKED: &str = "locked";
/// A background price fill finished (payload: none); refetch the ledger.
pub const EVENT_PRICES_UPDATED: &str = "prices-updated";
/// A balance went up (payload: none); refetch balances and the ledger.
pub const EVENT_DEPOSIT: &str = "deposit";

fn discovery_emitter(app: &AppHandle) -> impl Fn(DiscoveryProgress) + Send + Sync + use<> {
    let app = app.clone();
    move |p| {
        let _ = app.emit(EVENT_DISCOVERY_PROGRESS, &p);
    }
}

/// Re-runs the price fill in the background (after a key change or a price
/// file import); the UI sees the result on its next ledger query.
fn spawn_refill(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let _ = inner::refill_prices(&state).await;
        let _ = app.emit(EVENT_PRICES_UPDATED, ());
    });
}

#[tauri::command]
pub async fn app_status(state: State<'_, AppState>) -> Result<AppStatus> {
    Ok(inner::app_status(&state))
}

/// Input in the window (throttled by the UI). Never fails.
#[tauri::command]
pub async fn user_activity(state: State<'_, AppState>) -> Result<()> {
    inner::user_activity(&state);
    Ok(())
}

#[tauri::command]
pub async fn initialize(state: State<'_, AppState>, password: String) -> Result<()> {
    inner::initialize(&state, &Zeroizing::new(password))
}

#[tauri::command]
pub async fn unlock(state: State<'_, AppState>, password: String) -> Result<()> {
    inner::unlock(&state, &Zeroizing::new(password))
}

#[tauri::command]
pub async fn unlock_with_pin(state: State<'_, AppState>, pin: String) -> Result<()> {
    inner::unlock_with_pin(&state, &Zeroizing::new(pin))
}

#[tauri::command]
pub async fn set_pin(state: State<'_, AppState>, password: String, pin: String) -> Result<()> {
    inner::set_pin(&state, &Zeroizing::new(password), &Zeroizing::new(pin))
}

#[tauri::command]
pub async fn remove_pin(state: State<'_, AppState>, password: String) -> Result<()> {
    inner::remove_pin(&state, &Zeroizing::new(password))
}

#[tauri::command]
pub async fn lock(state: State<'_, AppState>) -> Result<()> {
    inner::lock(&state);
    Ok(())
}

#[tauri::command]
pub async fn begin_new_wallet(state: State<'_, AppState>, word_count: usize) -> Result<NewWallet> {
    inner::begin_new_wallet(&state, word_count)
}

#[tauri::command]
pub async fn confirm_new_wallet(
    state: State<'_, AppState>,
    pending_id: String,
    name: String,
) -> Result<WalletInfo> {
    inner::confirm_new_wallet(&state, &pending_id, &name)
}

#[tauri::command]
pub async fn import_wallet(
    app: AppHandle,
    state: State<'_, AppState>,
    phrase: String,
    name: String,
) -> Result<ImportResult> {
    let phrase = Zeroizing::new(phrase);
    inner::import_wallet(&state, &phrase, &name, discovery_emitter(&app)).await
}

/// `key` is moved into `Zeroizing` immediately (like a phrase).
#[tauri::command]
pub async fn import_private_key(
    state: State<'_, AppState>,
    key: String,
    name: String,
) -> Result<ImportKeyResult> {
    let key = Zeroizing::new(key);
    inner::import_private_key(&state, &key, &name)
}

#[tauri::command]
pub async fn rescan_wallet(
    app: AppHandle,
    state: State<'_, AppState>,
    wallet_id: String,
) -> Result<Vec<AccountInfo>> {
    inner::rescan_wallet(&state, &wallet_id, discovery_emitter(&app)).await
}

#[tauri::command]
pub async fn list_wallets(state: State<'_, AppState>) -> Result<Vec<WalletInfo>> {
    inner::list_wallets(&state)
}

#[tauri::command]
pub async fn list_accounts(state: State<'_, AppState>) -> Result<Vec<AccountInfo>> {
    inner::list_accounts(&state)
}

#[tauri::command]
pub async fn new_account(
    state: State<'_, AppState>,
    wallet_id: String,
    name: String,
) -> Result<AccountInfo> {
    inner::new_account(&state, &wallet_id, &name)
}

#[tauri::command]
pub async fn rename_account(
    state: State<'_, AppState>,
    address: String,
    name: String,
) -> Result<()> {
    inner::rename_account(&state, &address, &name)
}

#[tauri::command]
pub async fn rename_wallet(
    state: State<'_, AppState>,
    wallet_id: String,
    name: String,
) -> Result<()> {
    inner::rename_wallet(&state, &wallet_id, &name)
}

#[tauri::command]
pub async fn set_account_hidden(
    state: State<'_, AppState>,
    address: String,
    hidden: bool,
) -> Result<()> {
    inner::set_account_hidden(&state, &address, hidden)
}

#[tauri::command]
pub async fn remove_wallet(
    state: State<'_, AppState>,
    wallet_id: String,
    password: String,
) -> Result<()> {
    inner::remove_wallet(&state, &wallet_id, &Zeroizing::new(password))
}

#[tauri::command]
pub async fn reveal_phrase(
    state: State<'_, AppState>,
    wallet_id: String,
    password: String,
) -> Result<Zeroizing<Vec<String>>> {
    inner::reveal_phrase(&state, &wallet_id, &Zeroizing::new(password))
}

#[tauri::command]
pub async fn reveal_private_key(
    state: State<'_, AppState>,
    wallet_id: String,
    password: String,
) -> Result<Zeroizing<String>> {
    inner::reveal_private_key(&state, &wallet_id, &Zeroizing::new(password))
}

#[tauri::command]
pub async fn change_password(state: State<'_, AppState>, old: String, new: String) -> Result<()> {
    inner::change_password(&state, &Zeroizing::new(old), &Zeroizing::new(new))
}

#[tauri::command]
pub async fn get_portfolio(state: State<'_, AppState>) -> Result<Portfolio> {
    inner::get_portfolio(&state).await
}

#[tauri::command]
pub async fn sync_history(app: AppHandle, state: State<'_, AppState>) -> Result<SyncResult> {
    let emitter = app.clone();
    let emit = move |p: SyncProgress| {
        let _ = emitter.emit(EVENT_SYNC_PROGRESS, &p);
    };
    let result = inner::sync_history(&state, emit).await?;
    // Prices can take minutes (CoinGecko rate limits): fill them after
    // returning, like `spawn_refill`. Failures are retried on the next run.
    let network = result.network;
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let _ = inner::fill_prices_for(&state, network).await;
        let _ = app.emit(EVENT_PRICES_UPDATED, ());
    });
    Ok(result)
}

#[tauri::command]
pub async fn query_ledger(state: State<'_, AppState>, filter: LedgerFilter) -> Result<LedgerPage> {
    inner::query_ledger(&state, &filter)
}

#[tauri::command]
pub async fn set_note(state: State<'_, AppState>, signature: String, note: String) -> Result<()> {
    inner::set_note(&state, &signature, &note)
}

#[tauri::command]
pub async fn add_label(state: State<'_, AppState>, signature: String, label: String) -> Result<()> {
    inner::add_label(&state, &signature, &label)
}

#[tauri::command]
pub async fn remove_label(
    state: State<'_, AppState>,
    signature: String,
    label: String,
) -> Result<()> {
    inner::remove_label(&state, &signature, &label)
}

#[tauri::command]
pub async fn list_labels(state: State<'_, AppState>) -> Result<Vec<String>> {
    inner::list_labels(&state)
}

#[tauri::command]
pub async fn export_csv(
    state: State<'_, AppState>,
    filter: LedgerFilter,
    path: String,
) -> Result<usize> {
    inner::export_csv(&state, &filter, &path)
}

#[tauri::command]
pub async fn prepare_send(state: State<'_, AppState>, req: SendRequest) -> Result<SendPreview> {
    inner::prepare_send(&state, req).await
}

#[tauri::command]
pub async fn confirm_send(
    state: State<'_, AppState>,
    preview_id: String,
    password: String,
) -> Result<String> {
    inner::confirm_send(&state, &preview_id, &Zeroizing::new(password)).await
}

#[tauri::command]
pub async fn prepare_swap(state: State<'_, AppState>, req: SwapRequest) -> Result<SwapPreview> {
    inner::prepare_swap(&state, req).await
}

#[tauri::command]
pub async fn confirm_swap(
    state: State<'_, AppState>,
    preview_id: String,
    password: String,
) -> Result<String> {
    inner::confirm_swap(&state, &preview_id, &Zeroizing::new(password)).await
}

#[tauri::command]
pub async fn send_status(state: State<'_, AppState>, signature: String) -> Result<TxStatus> {
    inner::send_status(&state, &signature).await
}

#[tauri::command]
pub async fn list_contacts(state: State<'_, AppState>) -> Result<Vec<Contact>> {
    inner::list_contacts(&state)
}

#[tauri::command]
pub async fn save_contact(
    state: State<'_, AppState>,
    address: String,
    name: String,
) -> Result<Contact> {
    inner::save_contact(&state, &address, &name)
}

#[tauri::command]
pub async fn remove_contact(state: State<'_, AppState>, address: String) -> Result<()> {
    inner::remove_contact(&state, &address)
}

#[tauri::command]
pub async fn recent_recipients(state: State<'_, AppState>) -> Result<Vec<RecentRecipient>> {
    inner::recent_recipients(&state)
}

#[tauri::command]
pub async fn get_price_chart(state: State<'_, AppState>) -> Result<PriceChart> {
    inner::get_price_chart(&state).await
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<Settings> {
    inner::get_settings(&state)
}

#[tauri::command]
pub async fn update_settings(state: State<'_, AppState>, patch: SettingsPatch) -> Result<Settings> {
    inner::update_settings(&state, &patch).await
}

/// Round-trip milliseconds of one `getLatestBlockhash` to `url` (not
/// stored), after checking that `url` serves `network`.
#[tauri::command]
pub async fn test_rpc(state: State<'_, AppState>, network: Network, url: String) -> Result<u64> {
    inner::test_rpc(&state, network, &url).await
}

#[tauri::command]
pub async fn set_coingecko_key(
    app: AppHandle,
    state: State<'_, AppState>,
    key: Option<String>,
    pro: bool,
) -> Result<()> {
    let key = key.map(Zeroizing::new);
    inner::set_coingecko_key(&state, key.as_deref().map(String::as_str), pro)?;
    spawn_refill(&app);
    Ok(())
}

#[tauri::command]
pub async fn import_price_file(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<usize> {
    let n = inner::import_price_file(&state, &path)?;
    spawn_refill(&app);
    Ok(n)
}

#[tauri::command]
pub async fn set_network(state: State<'_, AppState>, network: Network) -> Result<()> {
    inner::set_network(&state, network)
}

#[tauri::command]
pub async fn request_airdrop(state: State<'_, AppState>, address: String) -> Result<String> {
    inner::request_airdrop(&state, &address).await
}

/// Opens one of the author's pages (Settings → About) in the system browser.
/// Works locked too: it reveals nothing about the wallet.
#[tauri::command]
pub async fn open_credit_link(app: AppHandle, link: inner::CreditLink) -> Result<()> {
    app.opener()
        .open_url(inner::credit_url(link), None::<&str>)
        .map_err(|_| WalletError::Io("could not open the browser".into()))
}

/// Opens the transaction in the system browser. The URL is built in Rust
/// from the validated signature; the webview has no opener permission.
#[tauri::command]
pub async fn open_explorer(
    app: AppHandle,
    state: State<'_, AppState>,
    network: Network,
    signature: String,
) -> Result<()> {
    let url = inner::explorer_url(&state, network, &signature)?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|_| WalletError::Io("could not open the browser".into()))
}
