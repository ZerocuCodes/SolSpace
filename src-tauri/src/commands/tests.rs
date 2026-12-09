use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mockito::{Server, ServerGuard};
use serde_json::{Value, json};
use wallet_core::WalletError;
use wallet_core::ledger::LedgerFilter;
use wallet_core::network::Network;
use wallet_core::send::SendRequest;

use super::dto::SettingsPatch;
use super::inner;
use crate::state::{AppState, keys};
use wallet_core::vault::WalletKind;

const PASSWORD: &str = "correct horse battery staple";
const PHRASE: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
/// An on-curve address that is not ours.
const OTHER: &str = "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM";
const SIG: &str =
    "5VERv8NMvzbJMEkV8xnrLkEaWRtSz9CosKDYjCJjBRnbJLgp8uirBgmQpjKhoR4tjF3ZpRzrFmBV6UjKdiSZkQUW";

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("sol-wallet-cmd-{}", uuid_like())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    format!(
        "{}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}

fn unlocked_state(dir: &TempDir) -> AppState {
    let state = AppState::open(&dir.0).unwrap();
    inner::initialize(&state, PASSWORD).unwrap();
    state
}

#[test]
fn credit_links_are_fixed() {
    use inner::{CreditLink, credit_url};
    assert_eq!(
        credit_url(CreditLink::Github),
        "https://github.com/ZerocuCodes"
    );
    assert_eq!(credit_url(CreditLink::Website), "https://zend.direct/");
    let parsed: CreditLink = serde_json::from_str(r#""github""#).unwrap();
    assert_eq!(parsed, CreditLink::Github);
    assert!(serde_json::from_str::<CreditLink>(r#""https://evil.example""#).is_err());
}

/// Minimal mainnet JSON-RPC fake (see [`fake_rpc_on`]).
async fn fake_rpc(calls: Arc<Mutex<Vec<String>>>) -> ServerGuard {
    fake_rpc_on(Network::Mainnet, calls).await
}

/// Minimal JSON-RPC fake of `network`: answers the methods discovery and a
/// SOL send use (and `getGenesisHash` with `network`'s), recording each
/// method called.
async fn fake_rpc_on(network: Network, calls: Arc<Mutex<Vec<String>>>) -> ServerGuard {
    let mut server = Server::new_async().await;
    server
        .mock("POST", "/")
        .with_body_from_request(move |req| {
            let body: Value = serde_json::from_slice(req.body().unwrap()).unwrap();
            let method = body["method"].as_str().unwrap().to_string();
            calls.lock().unwrap().push(method.clone());
            let result = match method.as_str() {
                "getGenesisHash" => json!(network.genesis_hash()),
                "getSignaturesForAddress" => json!([]),
                "getTokenAccountsByOwner" => json!({"value": []}),
                "getAccountInfo" => json!({"value": null}),
                "getBalance" => json!({"value": 10_000_000_000u64}),
                "getMultipleAccounts" => {
                    let n = body["params"][0].as_array().map_or(0, Vec::len);
                    let sys = json!({"lamports": 10_000_000_000u64,
                        "owner": "11111111111111111111111111111111", "data": ["", "base64"]});
                    json!({"value": vec![sys; n]})
                }
                "getLatestBlockhash" => json!({"value": {
                    "blockhash": "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi",
                    "lastValidBlockHeight": 1000}}),
                "getRecentPrioritizationFees" => json!([]),
                "getMinimumBalanceForRentExemption" => json!(890_880),
                "simulateTransaction" => {
                    json!({"value": {"err": null, "logs": [], "unitsConsumed": 450}})
                }
                "getBlockHeight" => json!(10),
                "sendTransaction" => json!(SIG),
                "getSignatureStatuses" => {
                    json!({"value": [{"err": null, "confirmationStatus": "finalized"}]})
                }
                other => panic!("unexpected rpc method {other}"),
            };
            json!({"jsonrpc": "2.0", "id": 1, "result": result})
                .to_string()
                .into_bytes()
        })
        .expect_at_least(0)
        .create_async()
        .await;
    server
}

/// Standard(0) of PHRASE.
fn phrase_addr0() -> String {
    use wallet_core::derivation::{DerivationScheme, derive_address, phrase_to_seed};
    derive_address(&phrase_to_seed(PHRASE), &DerivationScheme::Standard(0)).unwrap()
}

fn point_rpc(state: &AppState, network: Network, url: &str) {
    let key = match network {
        Network::Mainnet => keys::RPC_MAINNET,
        Network::Devnet => keys::RPC_DEVNET,
    };
    state.app_db.set_setting(key, url).unwrap();
    state.rebuild_rpc(network).unwrap();
}

/// No `Debug` bound: `NewWallet` deliberately has no Debug (it holds words).
fn locked<T>(r: Result<T, WalletError>) {
    match r {
        Err(e) => assert_eq!(e, WalletError::Locked),
        Ok(_) => panic!("expected Locked"),
    }
}

#[test]
fn commands_require_unlock() {
    let dir = TempDir::new();
    let state = AppState::open(&dir.0).unwrap();
    // Not initialized: everything but app_status/initialize/unlock is locked.
    locked(inner::list_accounts(&state));
    inner::initialize(&state, PASSWORD).unwrap();
    inner::lock(&state);
    let status = inner::app_status(&state);
    assert!(status.initialized && !status.unlocked);

    locked(inner::list_accounts(&state));
    locked(inner::list_wallets(&state));
    locked(inner::begin_new_wallet(&state, 12));
    locked(inner::confirm_new_wallet(&state, "p", "Main"));
    locked(inner::new_account(&state, "w", "A"));
    locked(inner::rename_account(&state, OTHER, "A"));
    locked(inner::set_account_hidden(&state, OTHER, true));
    locked(inner::remove_wallet(&state, "w", PASSWORD));
    locked(inner::reveal_phrase(&state, "w", PASSWORD));
    locked(inner::import_private_key(&state, &key_of(PHRASE, 0), "Key"));
    locked(inner::reveal_private_key(&state, "w", PASSWORD));
    locked(inner::change_password(&state, PASSWORD, "another password"));
    locked(inner::query_ledger(&state, &LedgerFilter::default()));
    locked(inner::set_note(&state, SIG, "n"));
    locked(inner::add_label(&state, SIG, "l"));
    locked(inner::remove_label(&state, SIG, "l"));
    locked(inner::list_labels(&state));
    locked(inner::export_csv(
        &state,
        &LedgerFilter::default(),
        "C:\\x.csv",
    ));
    locked(inner::get_settings(&state));
    locked(inner::set_coingecko_key(&state, Some("k"), false));
    locked(inner::import_price_file(&state, "C:\\p.csv"));
    locked(inner::set_network(&state, Network::Devnet));
    locked(inner::explorer_url(&state, Network::Mainnet, SIG));

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        locked(inner::import_wallet(&state, PHRASE, "Main", |_| {}).await);
        locked(inner::rescan_wallet(&state, "w", |_| {}).await);
        locked(inner::get_portfolio(&state).await);
        locked(inner::sync_history(&state, |_| {}).await);
        let req = SendRequest {
            network: Network::Mainnet,
            from: OTHER.into(),
            to: OTHER.into(),
            asset: "SOL".into(),
            amount: "1".into(),
            max: false,
        };
        locked(inner::prepare_send(&state, req).await);
        locked(inner::confirm_send(&state, "p", PASSWORD).await);
        locked(inner::send_status(&state, SIG).await);
        locked(inner::request_airdrop(&state, OTHER).await);
        locked(inner::update_settings(&state, &SettingsPatch::default()).await);
        locked(inner::test_rpc(&state, Network::Mainnet, "https://x.example").await);
    });

    // Network setting untouched while locked.
    assert_eq!(state.network(), Network::Mainnet);
    inner::unlock(&state, PASSWORD).unwrap();
    assert!(inner::list_accounts(&state).unwrap().is_empty());
}

#[test]
fn new_wallet_creates_first_account() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    assert_eq!(nw.words.len(), 12);
    let v = serde_json::to_value(&nw).unwrap();
    assert!(v.get("pendingId").is_some() && v["words"].is_array());
    let w = inner::confirm_new_wallet(&state, &nw.pending_id, "  Main  ").unwrap();
    assert_eq!(w.name, "Main");
    let accts = inner::list_accounts(&state).unwrap();
    assert_eq!(accts.len(), 1);
    assert_eq!(accts[0].name, "Main 1");
    assert_eq!(accts[0].derivation_path, "m/44'/501'/0'/0'");
    let a2 = inner::new_account(&state, &w.id, "Savings").unwrap();
    assert_eq!(a2.derivation_path, "m/44'/501'/1'/0'");
    assert_eq!(inner::list_wallets(&state).unwrap(), vec![w]);
    assert!(matches!(
        inner::confirm_new_wallet(&state, "nope", "X"),
        Err(WalletError::NotFound)
    ));
    assert!(matches!(
        inner::new_account(&state, &a2.wallet_id, ""),
        Err(WalletError::InvalidInput(_))
    ));
}

#[test]
fn rename_wallet_changes_its_nickname() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    let w = inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    inner::rename_wallet(&state, &w.id, "  Long-term savings  ").unwrap();
    assert_eq!(
        inner::list_wallets(&state).unwrap()[0].name,
        "Long-term savings"
    );
    assert!(matches!(
        inner::rename_wallet(&state, &w.id, "   "),
        Err(WalletError::InvalidInput(_))
    ));
    assert_eq!(
        inner::rename_wallet(&state, "nope", "X"),
        Err(WalletError::NotFound)
    );
    inner::lock(&state);
    locked(inner::rename_wallet(&state, &w.id, "X"));
}

#[tokio::test(flavor = "multi_thread")]
async fn reimport_after_remove_restores_accounts() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let server = fake_rpc(calls.clone()).await;
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    point_rpc(&state, Network::Mainnet, &server.url());

    let progress = Arc::new(Mutex::new(0u32));
    let p = progress.clone();
    let first = inner::import_wallet(&state, PHRASE, "Main", move |_| {
        *p.lock().unwrap() += 1;
    })
    .await
    .unwrap();
    assert!(*progress.lock().unwrap() > 0, "discovery-progress emitted");
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .all(|m| m == "getSignaturesForAddress" || m == "getGenesisHash")
    );
    assert_eq!(first.accounts.len(), 1);
    assert_eq!(first.accounts[0].address, phrase_addr0());
    let second = inner::new_account(&state, &first.wallet.id, "Extra").unwrap();
    inner::rename_account(&state, &phrase_addr0(), "Renamed").unwrap();

    // Re-importing a live phrase is refused.
    assert_eq!(
        inner::import_wallet(&state, PHRASE, "Again", |_| {})
            .await
            .unwrap_err(),
        WalletError::DuplicateWallet
    );

    assert_eq!(
        inner::remove_wallet(&state, &first.wallet.id, "wrong password"),
        Err(WalletError::WrongPassword)
    );
    inner::remove_wallet(&state, &first.wallet.id, PASSWORD).unwrap();
    assert!(inner::list_accounts(&state).unwrap().is_empty());
    assert!(inner::list_wallets(&state).unwrap().is_empty());

    let again = inner::import_wallet(&state, PHRASE, "Restored", |_| {})
        .await
        .unwrap();
    assert_ne!(again.wallet.id, first.wallet.id);
    let accts = inner::list_accounts(&state).unwrap();
    assert_eq!(accts.len(), 2, "both old accounts are back");
    assert!(accts.iter().all(|a| a.wallet_id == again.wallet.id));
    assert_eq!(accts[0].address, phrase_addr0());
    assert_eq!(accts[0].name, "Renamed");
    assert_eq!(accts[1].address, second.address);
    assert_eq!(again.accounts, accts);
    assert!(
        state
            .app_db
            .removed_wallet_ids()
            .unwrap()
            .contains(&first.wallet.id)
    );
    assert!(
        !state
            .app_db
            .removed_wallet_ids()
            .unwrap()
            .contains(&again.wallet.id)
    );
    // The restored wallet works: its next account index continues after 1.
    let third = inner::new_account(&state, &again.wallet.id, "Third").unwrap();
    assert_eq!(third.derivation_path, "m/44'/501'/2'/0'");
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_discovery_rolls_back_the_import() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    // The node answers HTTP 500 (not retried): discovery fails.
    let mut failing = Server::new_async().await;
    failing
        .mock("POST", "/")
        .with_status(500)
        .create_async()
        .await;
    point_rpc(&state, Network::Mainnet, &failing.url());
    assert!(
        inner::import_wallet(&state, PHRASE, "Main", |_| {})
            .await
            .is_err()
    );
    assert!(inner::list_wallets(&state).unwrap().is_empty());
    // The phrase is not left in the vault, so a later import can succeed.
    let calls = Arc::new(Mutex::new(Vec::new()));
    let server = fake_rpc(calls).await;
    point_rpc(&state, Network::Mainnet, &server.url());
    inner::import_wallet(&state, PHRASE, "Main", |_| {})
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn prepare_and_confirm_use_the_networks_rpc_client() {
    let mainnet_calls = Arc::new(Mutex::new(Vec::new()));
    let devnet_calls = Arc::new(Mutex::new(Vec::new()));
    let mainnet = fake_rpc(mainnet_calls.clone()).await;
    let devnet = fake_rpc_on(Network::Devnet, devnet_calls.clone()).await;
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    point_rpc(&state, Network::Mainnet, &mainnet.url());
    point_rpc(&state, Network::Devnet, &devnet.url());
    assert_eq!(state.rpc_for(Network::Devnet).url, devnet.url());
    assert_eq!(state.rpc_for(Network::Mainnet).url, mainnet.url());

    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    let from = inner::list_accounts(&state).unwrap()[0].address.clone();
    let req = SendRequest {
        network: Network::Devnet,
        from: from.clone(),
        to: OTHER.into(),
        asset: "SOL".into(),
        amount: "1".into(),
        max: false,
    };

    // A devnet request while on mainnet is refused before any RPC call.
    assert_eq!(
        inner::prepare_send(&state, req.clone()).await.unwrap_err(),
        WalletError::NetworkMismatch
    );
    inner::set_network(&state, Network::Devnet).unwrap();

    let preview = inner::prepare_send(&state, req).await.unwrap();
    assert_eq!(preview.network, Network::Devnet);
    assert_eq!(preview.amount_raw, 1_000_000_000);
    let v = serde_json::to_value(&preview).unwrap();
    assert_eq!(v["amountRaw"], "1000000000");
    assert!(v["feeLamports"].is_string());

    let sig = inner::confirm_send(&state, &preview.preview_id, PASSWORD)
        .await
        .unwrap();
    inner::send_status(&state, &sig).await.unwrap();

    let dev = devnet_calls.lock().unwrap().clone();
    for m in [
        "getLatestBlockhash",
        "simulateTransaction",
        "sendTransaction",
        "getSignatureStatuses",
    ] {
        assert!(dev.iter().any(|c| c == m), "devnet client got {m}");
    }
    assert!(
        mainnet_calls.lock().unwrap().is_empty(),
        "mainnet client untouched"
    );
    // Prepare, confirm and status share one cached network check.
    assert_eq!(dev.iter().filter(|c| *c == "getGenesisHash").count(), 1);

    // Switching back to mainnet: confirming a devnet preview is refused.
    let preview2 = inner::prepare_send(
        &state,
        SendRequest {
            network: Network::Devnet,
            from,
            to: OTHER.into(),
            asset: "SOL".into(),
            amount: "1".into(),
            max: false,
        },
    )
    .await
    .unwrap();
    inner::set_network(&state, Network::Mainnet).unwrap();
    assert_eq!(
        inner::confirm_send(&state, &preview2.preview_id, PASSWORD)
            .await
            .unwrap_err(),
        WalletError::NetworkMismatch
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_settings_never_returns_the_coingecko_key() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let s = inner::get_settings(&state).unwrap();
    assert!(!s.coingecko_key);
    assert_eq!(s.auto_lock_minutes, 15);
    assert_eq!(s.rpc_mainnet, "https://api.mainnet-beta.solana.com");

    inner::set_coingecko_key(&state, Some("  CG-secret-key-123  "), true).unwrap();
    assert_eq!(
        state
            .app_db
            .get_setting(keys::COINGECKO_API_KEY)
            .unwrap()
            .as_deref(),
        Some("CG-secret-key-123")
    );
    let s = inner::get_settings(&state).unwrap();
    assert!(s.coingecko_key);
    assert!(s.coingecko_pro);
    let json = serde_json::to_string(&s).unwrap();
    assert!(!json.contains("CG-secret-key-123"), "{json}");
    let v: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["coingeckoKey"], true);

    // update_settings returns Settings too, and cannot set the key.
    let s = inner::update_settings(&state, &SettingsPatch::default())
        .await
        .unwrap();
    assert!(!serde_json::to_string(&s).unwrap().contains("secret"));
    assert!(serde_json::from_value::<SettingsPatch>(json!({"coingeckoKey": "x"})).is_err());

    inner::set_coingecko_key(&state, None, false).unwrap();
    let s = inner::get_settings(&state).unwrap();
    assert!(!s.coingecko_key && !s.coingecko_pro);
    assert!(matches!(
        inner::set_coingecko_key(&state, Some("has space"), false),
        Err(WalletError::InvalidInput(_))
    ));
}

#[test]
fn set_network_persists() {
    let dir = TempDir::new();
    {
        let state = unlocked_state(&dir);
        assert_eq!(state.network(), Network::Mainnet);
        inner::set_network(&state, Network::Devnet).unwrap();
        assert_eq!(state.network(), Network::Devnet);
        assert_eq!(inner::app_status(&state).network, Network::Devnet);
        assert_eq!(
            inner::get_settings(&state).unwrap().network,
            Network::Devnet
        );
    }
    let reopened = AppState::open(&dir.0).unwrap();
    assert_eq!(reopened.network(), Network::Devnet);
    assert_eq!(inner::app_status(&reopened).network, Network::Devnet);
}

#[tokio::test(flavor = "multi_thread")]
async fn update_settings_validates_and_applies() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let patch = |v: Value| serde_json::from_value::<SettingsPatch>(v).unwrap();
    for bad in [
        json!({"rpcMainnet": "http://example.com"}),
        json!({"rpcMainnet": "ftp://example.com"}),
        json!({"rpcDevnet": "https://"}),
        json!({"rpcDevnet": "https://user:pw@example.com"}),
        json!({"rpcDevnet": "not a url"}),
        json!({"autoLockMinutes": 0}),
        json!({"autoLockMinutes": 121}),
        // A bad field rejects the whole patch: nothing below is written.
        json!({"autoLockMinutes": 5, "rpcMainnet": "http://evil.example"}),
    ] {
        assert!(
            matches!(
                inner::update_settings(&state, &patch(bad.clone())).await,
                Err(WalletError::InvalidInput(_))
            ),
            "{bad}"
        );
    }
    assert_eq!(inner::get_settings(&state).unwrap().auto_lock_minutes, 15);
    // http:// is allowed for localhost too (checked without a node here).
    assert!(inner::validate_rpc_url("http://localhost:8899").is_ok());

    let calls = Arc::new(Mutex::new(Vec::new()));
    let mainnet = fake_rpc_on(Network::Mainnet, calls.clone()).await;
    let devnet = fake_rpc_on(Network::Devnet, calls.clone()).await;
    let mainnet_url = mainnet.url();
    let s = inner::update_settings(
        &state,
        &patch(json!({
            "autoLockMinutes": 5,
            "rpcMainnet": mainnet_url,
            "rpcDevnet": devnet.url()
        })),
    )
    .await
    .unwrap();
    assert_eq!(s.auto_lock_minutes, 5);
    assert_eq!(state.session().auto_lock().as_secs(), 300);
    assert_eq!(state.rpc_for(Network::Mainnet).url, mainnet_url);
    assert_eq!(state.rpc_for(Network::Devnet).url, devnet.url());
    // Empty resets to the default (no check needed).
    let before = calls.lock().unwrap().len();
    let s = inner::update_settings(&state, &patch(json!({"rpcMainnet": ""})))
        .await
        .unwrap();
    assert_eq!(calls.lock().unwrap().len(), before);
    assert_eq!(s.rpc_mainnet, "https://api.mainnet-beta.solana.com");
    assert_eq!(
        state.rpc_for(Network::Mainnet).url,
        "https://api.mainnet-beta.solana.com"
    );
    // Auto-lock survives a restart.
    drop(state);
    let state = AppState::open(&dir.0).unwrap();
    assert_eq!(state.session().auto_lock().as_secs(), 300);
}

/// A URL of the other cluster is refused everywhere.
#[tokio::test(flavor = "multi_thread")]
async fn rpc_of_the_wrong_cluster_is_refused() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let calls = Arc::new(Mutex::new(Vec::new()));
    // A mainnet node, pasted into the devnet field.
    let mainnet = fake_rpc_on(Network::Mainnet, calls.clone()).await;
    let mismatch = WalletError::RpcNetworkMismatch(Network::Devnet);

    // update_settings refuses and writes nothing (not even auto-lock).
    let patch: SettingsPatch =
        serde_json::from_value(json!({"autoLockMinutes": 7, "rpcDevnet": mainnet.url()})).unwrap();
    assert_eq!(
        inner::update_settings(&state, &patch).await.unwrap_err(),
        mismatch
    );
    let s = inner::get_settings(&state).unwrap();
    assert_eq!(s.rpc_devnet, "https://api.devnet.solana.com");
    assert_eq!(s.auto_lock_minutes, 15);

    // test_rpc reports the mismatch; the same URL as mainnet is fine.
    assert_eq!(
        inner::test_rpc(&state, Network::Devnet, &mainnet.url())
            .await
            .unwrap_err(),
        mismatch
    );
    inner::test_rpc(&state, Network::Mainnet, &mainnet.url())
        .await
        .unwrap();

    // A mismatched client already in place (e.g. stored by an older
    // version): a "devnet" send is refused before anything is built.
    point_rpc(&state, Network::Devnet, &mainnet.url());
    inner::set_network(&state, Network::Devnet).unwrap();
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    let from = inner::list_accounts(&state).unwrap()[0].address.clone();
    calls.lock().unwrap().clear();
    let req = SendRequest {
        network: Network::Devnet,
        from: from.clone(),
        to: OTHER.into(),
        asset: "SOL".into(),
        amount: "1".into(),
        max: false,
    };
    assert_eq!(
        inner::prepare_send(&state, req).await.unwrap_err(),
        mismatch
    );
    assert_eq!(inner::get_portfolio(&state).await.unwrap_err(), mismatch);
    assert_eq!(
        inner::sync_history(&state, |_| {}).await.unwrap_err(),
        mismatch
    );
    assert_eq!(
        inner::request_airdrop(&state, &from).await.unwrap_err(),
        mismatch
    );
    // A failed check is not cached: each call asked again, and nothing else.
    let seen = calls.lock().unwrap().clone();
    assert!(seen.iter().all(|m| m == "getGenesisHash"), "{seen:?}");
    assert_eq!(seen.len(), 4);
}

#[test]
fn explorer_url_and_paths_are_validated() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    assert_eq!(
        inner::explorer_url(&state, Network::Mainnet, SIG).unwrap(),
        format!("https://explorer.solana.com/tx/{SIG}")
    );
    assert!(
        inner::explorer_url(&state, Network::Devnet, SIG)
            .unwrap()
            .ends_with("?cluster=devnet")
    );
    // The transaction's network wins over the current one.
    inner::set_network(&state, Network::Devnet).unwrap();
    assert_eq!(
        inner::explorer_url(&state, Network::Mainnet, SIG).unwrap(),
        format!("https://explorer.solana.com/tx/{SIG}")
    );
    assert!(serde_json::from_value::<Network>(json!("testnet")).is_err());
    for bad in [
        "",
        "abc",
        "javascript:alert(1)",
        &format!("{SIG}/../../evil"),
        &format!("{SIG}?x=1"),
        &"0".repeat(88), // '0' is not base58
        &"1".repeat(89),
    ] {
        assert!(
            matches!(
                inner::explorer_url(&state, Network::Mainnet, bad),
                Err(WalletError::InvalidInput(_))
            ),
            "{bad}"
        );
    }
    let f = LedgerFilter::default();
    assert!(matches!(
        inner::export_csv(&state, &f, "relative.csv"),
        Err(WalletError::InvalidInput(_))
    ));
    assert!(matches!(
        inner::import_price_file(&state, "prices.csv"),
        Err(WalletError::InvalidInput(_))
    ));
}

#[test]
fn export_csv_and_price_import_use_absolute_paths() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    // User files live outside the app data dir.
    let user = TempDir::new();
    std::fs::create_dir_all(&user.0).unwrap();
    let out = user.0.join("Ledger.CSV");
    std::fs::write(&out, "old contents that must be replaced").unwrap();
    let n = inner::export_csv(&state, &LedgerFilter::default(), out.to_str().unwrap()).unwrap();
    assert_eq!(n, 0);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.starts_with("date_utc,account_name"), "{text}");
    // The temp file was renamed over the target: nothing else is left.
    let names: Vec<_> = std::fs::read_dir(&user.0)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("Ledger.CSV")]);

    let prices = user.0.join("prices.csv");
    std::fs::write(&prices, "date,usd_price\n2024-01-01,101.5\n2024-01-02,99\n").unwrap();
    state
        .ledger(Network::Mainnet)
        .set_price_status("2023-01-01", "unavailable")
        .unwrap();
    assert_eq!(
        inner::import_price_file(&state, prices.to_str().unwrap()).unwrap(),
        2
    );
    assert_eq!(
        state.app_db.get_price("2024-01-01").unwrap(),
        Some((101.5, "imported".to_string()))
    );
    // Statuses are cleared so unavailable dates are retried.
    assert_eq!(
        state
            .ledger(Network::Mainnet)
            .get_price_status("2023-01-01")
            .unwrap(),
        None
    );
}

#[test]
fn export_csv_requires_csv_extension() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let user = TempDir::new();
    std::fs::create_dir_all(&user.0).unwrap();
    for name in [
        "ledger.txt",
        "ledger",
        "run.bat",
        "ledger.csv.bat",
        "ledger.csvx",
    ] {
        let p = user.0.join(name);
        assert!(
            matches!(
                inner::export_csv(&state, &LedgerFilter::default(), p.to_str().unwrap()),
                Err(WalletError::InvalidInput(_))
            ),
            "{name}"
        );
        assert!(!p.exists(), "{name} must not be created");
    }
    // A missing folder is an Io error, not a created path.
    let missing = user.0.join("no-such-dir").join("x.csv");
    assert!(matches!(
        inner::export_csv(&state, &LedgerFilter::default(), missing.to_str().unwrap()),
        Err(WalletError::Io(_))
    ));
}

#[test]
fn export_and_import_refuse_the_app_data_dir() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let vault = dir.0.join("vault.bin");
    let vault_before = std::fs::read(&vault).unwrap();
    std::fs::create_dir_all(dir.0.join("sub")).unwrap();
    let dir_name = dir.0.file_name().unwrap().to_str().unwrap().to_string();
    let user = TempDir::new();
    std::fs::create_dir_all(&user.0).unwrap();

    let inside = [
        dir.0.join("ledger.csv"),
        dir.0.join("sub").join("ledger.csv"),
        // `..` segments resolving back into the data dir.
        dir.0.join("sub").join("..").join("ledger.csv"),
        dir.0.join("..").join(&dir_name).join("x.CSV"),
        user.0.join("..").join(&dir_name).join("sub").join("y.csv"),
    ];
    for p in &inside {
        let r = inner::export_csv(&state, &LedgerFilter::default(), p.to_str().unwrap());
        assert!(
            matches!(r, Err(WalletError::InvalidInput(_))),
            "{} -> {r:?}",
            p.display()
        );
        assert!(!p.exists(), "{} must not be created", p.display());
    }
    // Windows verbatim form of a data-dir path is refused too.
    let verbatim = std::fs::canonicalize(&dir.0).unwrap().join("v.csv");
    assert!(matches!(
        inner::export_csv(&state, &LedgerFilter::default(), verbatim.to_str().unwrap()),
        Err(WalletError::InvalidInput(_))
    ));
    assert_eq!(std::fs::read(&vault).unwrap(), vault_before, "vault intact");
    // No temp files were left in the data dir.
    assert!(
        std::fs::read_dir(&dir.0).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp"))
    );

    // Price import from the data dir is refused, also via `..`.
    let in_data = dir.0.join("prices.csv");
    std::fs::write(&in_data, "date,usd_price\n2024-01-01,1\n").unwrap();
    for p in [
        in_data.clone(),
        user.0.join("..").join(&dir_name).join("prices.csv"),
        vault.clone(),
    ] {
        assert!(
            matches!(
                inner::import_price_file(&state, p.to_str().unwrap()),
                Err(WalletError::InvalidInput(_))
            ),
            "{}",
            p.display()
        );
    }
    assert_eq!(state.app_db.get_price("2024-01-01").unwrap(), None);
}

#[test]
fn lock_events_fire_on_lock_and_observed_auto_lock() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let fired = Arc::new(AtomicUsize::new(0));
    let f = fired.clone();
    state.set_locked_hook(Box::new(move || {
        f.fetch_add(1, Ordering::SeqCst);
    }));
    inner::lock(&state);
    assert_eq!(fired.load(Ordering::SeqCst), 1, "lock command emits");

    // Auto-lock observed by a command.
    inner::unlock(&state, PASSWORD).unwrap();
    state.session().set_auto_lock(std::time::Duration::ZERO);
    assert_eq!(inner::list_wallets(&state), Err(WalletError::Locked));
    assert_eq!(fired.load(Ordering::SeqCst), 2, "require_unlocked emits");
    // Already locked: no further event.
    assert_eq!(inner::list_wallets(&state), Err(WalletError::Locked));
    assert!(!inner::app_status(&state).unlocked);
    assert_eq!(fired.load(Ordering::SeqCst), 2);

    // Auto-lock observed by app_status.
    inner::unlock(&state, PASSWORD).unwrap();
    assert!(!inner::app_status(&state).unlocked);
    assert_eq!(fired.load(Ordering::SeqCst), 3, "app_status emits");

    // ...and by the background timer's check.
    inner::unlock(&state, PASSWORD).unwrap();
    assert!(state.check_auto_lock());
    assert_eq!(fired.load(Ordering::SeqCst), 4, "timer check emits");
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_rollback_is_reported() {
    let dir = TempDir::new();
    let state = Arc::new(unlocked_state(&dir));
    // The node locks the session (as the auto-lock could mid-import), then
    // fails the request: discovery fails and the vault rollback cannot run.
    let mut server = Server::new_async().await;
    let st = state.clone();
    server
        .mock("POST", "/")
        .with_status(500)
        .with_body_from_request(move |_| {
            st.session().lock();
            b"{}".to_vec()
        })
        .create_async()
        .await;
    point_rpc(&state, Network::Mainnet, &server.url());
    let err = inner::import_wallet(&state, PHRASE, "Main", |_| {})
        .await
        .unwrap_err();
    match &err {
        WalletError::Io(m) => {
            assert!(m.contains("could not be rolled back"), "{m}");
            // No stray whitespace, and advice for "no DB row yet".
            assert!(!m.contains("  "), "{m}");
            assert!(
                m.ends_with("restart the app; if the wallet is not listed, import it again"),
                "{m}"
            );
        }
        other => panic!("expected a rollback error, got {other:?}"),
    }
    // Nothing was written to the DB, so nothing half-added is listed.
    inner::unlock(&state, PASSWORD).unwrap();
    assert!(inner::list_wallets(&state).unwrap().is_empty());
}

#[test]
fn rollback_marks_the_db_row_removed() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    // Make account inserts fail, so confirm fails after upsert_wallet wrote
    // the wallet row.
    let conn = rusqlite::Connection::open(dir.0.join("app.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_accounts BEFORE INSERT ON accounts
         BEGIN SELECT RAISE(ABORT, 'boom'); END;",
    )
    .unwrap();
    let err = inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap_err();
    assert!(matches!(err, WalletError::Db(_)), "{err:?}");
    // The DB row is marked removed...
    assert!(inner::list_wallets(&state).unwrap().is_empty());
    assert_eq!(state.app_db.removed_wallet_ids().unwrap().len(), 1);
    // ...and the vault entry is gone (the pending phrase was consumed and
    // removed, so confirming again finds nothing).
    assert_eq!(
        inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap_err(),
        WalletError::NotFound
    );
    conn.execute_batch("DROP TRIGGER fail_accounts;").unwrap();
    // A fresh attempt works.
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    assert_eq!(inner::list_wallets(&state).unwrap().len(), 1);
}

#[test]
fn ledger_query_serializes_camel_case() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let filter: LedgerFilter =
        serde_json::from_value(json!({"showHidden": true, "direction": "in", "limit": 10}))
            .unwrap();
    assert!(filter.show_hidden);
    let page = inner::query_ledger(&state, &filter).unwrap();
    let v = serde_json::to_value(&page).unwrap();
    assert_eq!(v["total"], 0);
    assert_eq!(v["network"], "mainnet");
    assert_eq!(v["totals"]["feesSol"], "0");
    assert!(v["totals"].get("inUsd").is_some());
    inner::add_label(&state, SIG, " tax ").unwrap();
    assert_eq!(inner::list_labels(&state).unwrap(), vec!["tax"]);
    inner::remove_label(&state, SIG, "tax").unwrap();
    assert!(inner::list_labels(&state).unwrap().is_empty());
    inner::set_note(&state, SIG, "hello").unwrap();
    assert!(matches!(
        inner::set_note(&state, "bad", "x"),
        Err(WalletError::InvalidInput(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn airdrop_is_devnet_only_and_own_accounts_only() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    assert_eq!(
        inner::request_airdrop(&state, OTHER).await.unwrap_err(),
        WalletError::NetworkMismatch
    );
    inner::set_network(&state, Network::Devnet).unwrap();
    assert_eq!(
        inner::request_airdrop(&state, OTHER).await.unwrap_err(),
        WalletError::NotFound
    );
}

#[test]
fn auto_lock_check_locks_and_reports() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    assert!(!state.check_auto_lock());
    state
        .session()
        .set_auto_lock(std::time::Duration::from_secs(0));
    assert!(state.check_auto_lock(), "locks once idle");
    assert!(!state.check_auto_lock(), "reports only the transition");
    assert!(!inner::app_status(&state).unlocked);
}

#[test]
fn reveal_phrase_rechecks_password() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    let words: Vec<String> = nw.words.to_vec();
    let w = inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    assert_eq!(
        inner::reveal_phrase(&state, &w.id, "wrong password").unwrap_err(),
        WalletError::WrongPassword
    );
    assert_eq!(
        inner::reveal_phrase(&state, &w.id, PASSWORD)
            .unwrap()
            .to_vec(),
        words
    );
    inner::change_password(&state, PASSWORD, "a new strong password").unwrap();
    inner::lock(&state);
    assert_eq!(
        inner::unlock(&state, PASSWORD).unwrap_err(),
        WalletError::WrongPassword
    );
    inner::unlock(&state, "a new strong password").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn test_rpc_returns_latency_and_stores_nothing() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let server = fake_rpc(calls.clone()).await;
    let before = inner::get_settings(&state).unwrap();

    // http:// is allowed for 127.0.0.1 (mockito), same as update_settings.
    let ms = inner::test_rpc(&state, Network::Mainnet, &server.url())
        .await
        .unwrap();
    assert!(ms < 10_000, "{ms}");
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            "getGenesisHash".to_string(),
            "getLatestBlockhash".to_string()
        ]
    );

    let after = inner::get_settings(&state).unwrap();
    assert_eq!(after.rpc_mainnet, before.rpc_mainnet);
    assert_eq!(after.rpc_devnet, before.rpc_devnet);
}

#[tokio::test(flavor = "multi_thread")]
async fn test_rpc_rejects_invalid_urls() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    for bad in [
        "",
        "   ",
        "http://example.com",
        "ftp://example.com",
        "https://user:pw@example.com",
        "not a url",
    ] {
        assert!(
            matches!(
                inner::test_rpc(&state, Network::Mainnet, bad).await,
                Err(WalletError::InvalidInput(_))
            ),
            "{bad:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn test_rpc_error_does_not_echo_url() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let mut server = Server::new_async().await;
    server
        .mock("POST", "/")
        .with_status(500)
        .create_async()
        .await;
    let url = format!("{}/?api-key=SECRET123", server.url());
    let err = inner::test_rpc(&state, Network::Mainnet, &url)
        .await
        .unwrap_err();
    assert!(matches!(err, WalletError::Rpc(_)), "{err:?}");
    assert!(!format!("{err:?} {err}").contains("SECRET123"));
}

#[tokio::test(flavor = "multi_thread")]
async fn test_rpc_requires_unlock() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    inner::lock(&state);
    assert_eq!(
        inner::test_rpc(&state, Network::Devnet, "https://api.devnet.solana.com").await,
        Err(WalletError::Locked)
    );
}

/// Polled, read-only commands must not count as activity,
/// or the Dashboard's refresh would keep the session open forever.
#[tokio::test(flavor = "multi_thread")]
async fn passive_commands_do_not_extend_the_session() {
    use std::time::{Duration, Instant};
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let server = fake_rpc(calls).await;
    point_rpc(&state, Network::Mainnet, &server.url());
    state.session().set_auto_lock(Duration::from_millis(400));
    let started = Instant::now();
    let mut last = Ok(());
    while started.elapsed() < Duration::from_millis(900) {
        last = (|| {
            inner::list_wallets(&state)?;
            inner::list_accounts(&state)?;
            inner::list_labels(&state)?;
            inner::get_settings(&state)?;
            inner::query_ledger(&state, &LedgerFilter::default())?;
            Ok::<(), WalletError>(())
        })();
        if last.is_ok() {
            last = inner::get_portfolio(&state).await.map(drop);
        }
        if last.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(last, Err(WalletError::Locked), "polling kept it open");
    assert!(!inner::app_status(&state).unlocked);
}

#[tokio::test(flavor = "multi_thread")]
async fn user_activity_extends_the_session() {
    use std::time::{Duration, Instant};
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    state.session().set_auto_lock(Duration::from_millis(400));
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(900) {
        inner::user_activity(&state);
        inner::list_wallets(&state).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(inner::app_status(&state).unlocked);
    // Once expired, activity does not revive it (and never errors).
    std::thread::sleep(Duration::from_millis(450));
    inner::user_activity(&state);
    assert!(!inner::app_status(&state).unlocked);
    inner::user_activity(&state);
}

/// A second process on the same data folder is refused
/// (it would overwrite the vault and drop the other's wallets).
#[test]
fn data_folder_is_locked_while_open() {
    let dir = TempDir::new();
    let first = AppState::open(&dir.0).unwrap();
    match AppState::open(&dir.0) {
        Err(e) => assert_eq!(
            e,
            WalletError::Io(crate::state::DATA_DIR_IN_USE.to_string())
        ),
        Ok(_) => panic!("second open must fail while the first is alive"),
    }
    drop(first);
    AppState::open(&dir.0).unwrap();
}

/// Sync returns right after the ledger sync; prices are
/// filled separately (in the background by the command wrapper).
#[tokio::test(flavor = "multi_thread")]
async fn sync_history_returns_before_the_price_fill() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let devnet = fake_rpc_on(Network::Devnet, calls).await;
    point_rpc(&state, Network::Devnet, &devnet.url());
    inner::set_network(&state, Network::Devnet).unwrap();
    let r = inner::sync_history(&state, |_| {}).await.unwrap();
    assert!(r.prices_updating);
    assert_eq!(r.network, Network::Devnet);
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["pricesUpdating"], true);
    assert!(v.get("prices").is_none() && v.get("priceError").is_none());
    // Nothing to price on an empty ledger: no CoinGecko call is made.
    inner::fill_prices_for(&state, Network::Devnet)
        .await
        .unwrap();
}

/// Each sync step is written to `sync.log` in the data folder, by account
/// name, so a sync that never finishes can be diagnosed afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn sync_steps_are_logged_by_account_name() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let devnet = fake_rpc_on(Network::Devnet, calls).await;
    point_rpc(&state, Network::Devnet, &devnet.url());
    inner::set_network(&state, Network::Devnet).unwrap();
    inner::import_private_key(&state, &key_of(PHRASE, 0), "Savings").unwrap();
    inner::sync_history(&state, |_| {}).await.unwrap();
    inner::fill_prices_for(&state, Network::Devnet)
        .await
        .unwrap();

    let log = std::fs::read_to_string(state.data_dir.join("sync.log")).unwrap();
    let steps: Vec<&str> = log
        .lines()
        .map(|l| l.splitn(3, ' ').nth(2).unwrap())
        .collect();
    assert_eq!(steps[0], "sync requested (Devnet)", "{log}");
    assert!(steps.contains(&"started: 1 accounts"), "{log}");
    assert!(steps.contains(&"network verified"), "{log}");
    assert!(steps.contains(&"syncing Savings (0 new so far)"), "{log}");
    assert!(
        steps.iter().any(|s| s.starts_with("finished: 0 new")),
        "{log}"
    );
    assert!(
        steps.iter().any(|s| s.starts_with("price update finished")),
        "{log}"
    );
    assert!(!log.contains(&key_of(PHRASE, 0)), "no secrets in the log");
}

// ------------------------------------------------------------- private keys

/// Canonical private key (base58 of the 64-byte keypair) of `Standard(i)` of `phrase`.
fn key_of(phrase: &str, i: u32) -> String {
    use wallet_core::derivation::{
        DerivationScheme, canonical_private_key, derive_keypair, phrase_to_seed,
    };
    let kp = derive_keypair(&phrase_to_seed(phrase), &DerivationScheme::Standard(i)).unwrap();
    canonical_private_key(&kp).to_string()
}

/// Address of `Standard(i)` of `phrase`.
fn addr_of(phrase: &str, i: u32) -> String {
    use wallet_core::derivation::{DerivationScheme, derive_address, phrase_to_seed};
    derive_address(&phrase_to_seed(phrase), &DerivationScheme::Standard(i)).unwrap()
}

/// The same key as a Solana CLI keypair file (JSON array of 64 numbers).
fn json_form(key: &str) -> String {
    let bytes = bs58_decode(key);
    assert_eq!(bytes.len(), 64);
    let nums: Vec<String> = bytes.iter().map(u8::to_string).collect();
    format!("[{}]", nums.join(", "))
}

/// Minimal base58 decoder (test only).
fn bs58_decode(s: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let mut out: Vec<u8> = Vec::new();
    for c in s.bytes() {
        let mut carry = ALPHABET.iter().position(|&a| a == c).unwrap() as u32;
        for b in out.iter_mut().rev() {
            carry += u32::from(*b) * 58;
            *b = (carry & 0xff) as u8;
            carry >>= 8;
        }
        while carry > 0 {
            out.insert(0, (carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    let zeros = s.bytes().take_while(|&c| c == b'1').count();
    let mut v = vec![0u8; zeros];
    v.extend(out);
    v
}

fn vault_bytes(dir: &TempDir) -> Vec<u8> {
    std::fs::read(dir.0.join("vault.bin")).unwrap()
}

#[test]
fn import_private_key_adds_one_account() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let key = key_of(PHRASE, 3);
    let r = inner::import_private_key(&state, &format!("  {key}\n"), "  Phantom  ").unwrap();
    assert_eq!(r.wallet.name, "Phantom");
    assert_eq!(r.wallet.kind, WalletKind::PrivateKey);
    assert_eq!(r.account.address, addr_of(PHRASE, 3));
    assert_eq!(r.account.wallet_id, r.wallet.id);
    assert_eq!(r.account.derivation_path, "imported-key");
    assert_eq!(r.account.name, "Phantom");
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["wallet"]["kind"], "privateKey");
    assert_eq!(v["account"]["derivationPath"], "imported-key");

    assert_eq!(
        inner::list_accounts(&state).unwrap(),
        vec![r.account.clone()]
    );
    let wallets = inner::list_wallets(&state).unwrap();
    assert_eq!(wallets.len(), 1);
    assert_eq!(wallets[0].kind, WalletKind::PrivateKey);

    // The same key again, in the CLI file form: refused, nothing added.
    assert_eq!(
        inner::import_private_key(&state, &json_form(&key), "Again").unwrap_err(),
        WalletError::DuplicateWallet
    );
    assert_eq!(inner::list_accounts(&state).unwrap().len(), 1);
    // Bad input keeps the core's constant errors.
    assert_eq!(
        inner::import_private_key(&state, "not a key", "X").unwrap_err(),
        WalletError::InvalidPrivateKey
    );
    assert_eq!(
        inner::import_private_key(&state, OTHER, "X").unwrap_err(),
        WalletError::LooksLikeAddress
    );
    // A phrase wallet lists as such.
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    let w = inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    assert_eq!(w.kind, WalletKind::Phrase);
    assert_eq!(serde_json::to_value(&w).unwrap()["kind"], "phrase");
    assert_eq!(
        inner::list_wallets(&state).unwrap()[1].kind,
        WalletKind::Phrase
    );
}

/// Review focus 3: the key of an address already in the app (index 0 of a
/// phrase wallet) is refused before the vault is written.
#[test]
fn import_key_for_existing_address_refused() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    let phrase = nw.words.join(" ");
    inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    let before = vault_bytes(&dir);
    let accounts = inner::list_accounts(&state).unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].address, addr_of(&phrase, 0));

    for input in [key_of(&phrase, 0), json_form(&key_of(&phrase, 0))] {
        assert_eq!(
            inner::import_private_key(&state, &input, "Key").unwrap_err(),
            WalletError::DuplicateWallet
        );
    }
    assert_eq!(vault_bytes(&dir), before, "vault unchanged");
    assert_eq!(inner::list_accounts(&state).unwrap(), accounts);
    assert_eq!(inner::list_wallets(&state).unwrap().len(), 1);
    // Another key of the same phrase is a different address: accepted.
    inner::import_private_key(&state, &key_of(&phrase, 1), "Key").unwrap();
}

/// Review focus 5.
#[tokio::test(flavor = "multi_thread")]
async fn phrase_only_actions_refused_for_key_wallets() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let r = inner::import_private_key(&state, &key_of(PHRASE, 0), "Key").unwrap();
    let invalid = |e: WalletError| matches!(e, WalletError::InvalidInput(_));
    assert!(invalid(
        inner::new_account(&state, &r.wallet.id, "A").unwrap_err()
    ));
    // Refused before any RPC (none is reachable here).
    point_rpc(&state, Network::Mainnet, "http://127.0.0.1:9");
    assert!(invalid(
        inner::rescan_wallet(&state, &r.wallet.id, |_| {})
            .await
            .unwrap_err()
    ));
    assert!(invalid(
        inner::reveal_phrase(&state, &r.wallet.id, PASSWORD).unwrap_err()
    ));
    assert_eq!(inner::list_accounts(&state).unwrap().len(), 1);

    // And the reverse: no private key to reveal for a phrase wallet.
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    let w = inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    assert!(invalid(
        inner::reveal_private_key(&state, &w.id, PASSWORD).unwrap_err()
    ));
}

#[test]
fn reveal_private_key_roundtrip() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let key = key_of(PHRASE, 2);
    // Imported from the CLI form; revealed canonical (base58).
    let r = inner::import_private_key(&state, &json_form(&key), "Key").unwrap();
    assert_eq!(
        inner::reveal_private_key(&state, &r.wallet.id, "wrong password").unwrap_err(),
        WalletError::WrongPassword
    );
    let shown = inner::reveal_private_key(&state, &r.wallet.id, PASSWORD).unwrap();
    assert_eq!(shown.as_str(), key);
    assert_eq!(
        inner::reveal_private_key(&state, "missing", PASSWORD).unwrap_err(),
        WalletError::NotFound
    );
}

#[test]
fn remove_then_reimport_key_restores_account() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let key = key_of(PHRASE, 4);
    let first = inner::import_private_key(&state, &key, "Key").unwrap();
    inner::rename_account(&state, &first.account.address, "Savings").unwrap();
    inner::remove_wallet(&state, &first.wallet.id, PASSWORD).unwrap();
    assert!(inner::list_accounts(&state).unwrap().is_empty());

    let again = inner::import_private_key(&state, &key, "Restored").unwrap();
    assert_ne!(again.wallet.id, first.wallet.id);
    assert_eq!(again.account.address, first.account.address);
    assert_eq!(again.account.name, "Savings", "the old name is kept");
    assert_eq!(again.account.wallet_id, again.wallet.id);
    assert_eq!(again.account.derivation_path, "imported-key");
    assert_eq!(inner::list_accounts(&state).unwrap(), vec![again.account]);
}

/// An address of a removed key wallet that comes back through a phrase gets
/// the phrase's derivation scheme (so it can sign), and vice versa; only
/// that one account moves.
#[test]
fn removed_account_returns_with_the_new_wallets_scheme() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    let phrase = nw.words.join(" ");
    let k = inner::import_private_key(&state, &key_of(&phrase, 0), "Key").unwrap();
    inner::remove_wallet(&state, &k.wallet.id, PASSWORD).unwrap();
    let w = inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    let accounts = inner::list_accounts(&state).unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].address, addr_of(&phrase, 0));
    assert_eq!(accounts[0].wallet_id, w.id);
    assert_eq!(accounts[0].derivation_path, "m/44'/501'/0'/0'");

    // A removed phrase wallet's index 0 re-added as a key: only that account
    // moves, as `imported-key`.
    inner::new_account(&state, &w.id, "Second").unwrap();
    inner::remove_wallet(&state, &w.id, PASSWORD).unwrap();
    let k2 = inner::import_private_key(&state, &key_of(&phrase, 0), "Key 2").unwrap();
    assert_eq!(k2.account.derivation_path, "imported-key");
    assert_eq!(k2.account.wallet_id, k2.wallet.id);
    assert_eq!(inner::list_accounts(&state).unwrap(), vec![k2.account]);
}

// ------------------------------------------------------------- edge cases

/// Case A: a key wallet holds the phrase's index 0, then the phrase is
/// imported. Discovery skips index 0 (reported in `skipped`); New account
/// steps past it to index 1 instead of failing forever.
#[tokio::test(flavor = "multi_thread")]
async fn new_account_steps_past_an_address_held_by_a_key_wallet() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let server = fake_rpc(calls).await;
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    point_rpc(&state, Network::Mainnet, &server.url());
    let k = inner::import_private_key(&state, &key_of(PHRASE, 0), "Key").unwrap();

    let imported = inner::import_wallet(&state, PHRASE, "Main", |_| {})
        .await
        .unwrap();
    assert!(imported.accounts.is_empty());
    assert_eq!(imported.skipped.len(), 1);
    assert_eq!(imported.skipped[0].address, addr_of(PHRASE, 0));
    assert_eq!(imported.skipped[0].derivation_path, "m/44'/501'/0'/0'");
    let v = serde_json::to_value(&imported).unwrap();
    assert_eq!(v["skipped"][0]["derivationPath"], "m/44'/501'/0'/0'");

    let a = inner::new_account(&state, &imported.wallet.id, "Next").unwrap();
    assert_eq!(a.derivation_path, "m/44'/501'/1'/0'");
    assert_eq!(a.address, addr_of(PHRASE, 1));
    assert_eq!(a.wallet_id, imported.wallet.id);
    // The key wallet's account is untouched.
    let accounts = inner::list_accounts(&state).unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0], k.account);
}

/// Case B: a key for a not-yet-added index of a live phrase; New account
/// reaches that index and steps over it.
#[test]
fn new_account_steps_past_a_later_index_held_by_a_key_wallet() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    let phrase = nw.words.join(" ");
    let w = inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    inner::import_private_key(&state, &key_of(&phrase, 1), "Key").unwrap();
    let a = inner::new_account(&state, &w.id, "Next").unwrap();
    assert_eq!(a.derivation_path, "m/44'/501'/2'/0'");
    assert_eq!(a.address, addr_of(&phrase, 2));
    let b = inner::new_account(&state, &w.id, "Next 2").unwrap();
    assert_eq!(b.derivation_path, "m/44'/501'/3'/0'");
}

/// A unique-constraint failure that still happens (a concurrent insert) is
/// a constant error, not raw SQLite text.
#[test]
fn new_account_unique_failure_is_a_constant_error() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    let w = inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    // Another row with the same address lands first (as a racing insert
    // would), so the command's own insert hits the primary key.
    let conn = rusqlite::Connection::open(dir.0.join("app.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER race BEFORE INSERT ON accounts WHEN NEW.name = 'Race'
         BEGIN INSERT INTO accounts(address, wallet_id, scheme, name, hidden, sort)
               VALUES(NEW.address, NEW.wallet_id, 'imported-key', 'other', 0, 999); END;",
    )
    .unwrap();
    let err = inner::new_account(&state, &w.id, "Race").unwrap_err();
    match &err {
        WalletError::InvalidInput(m) => {
            assert!(!m.contains("UNIQUE"), "{m}");
            assert!(!m.contains("constraint"), "{m}");
        }
        other => panic!("expected a constant InvalidInput, got {other:?}"),
    }
    conn.execute_batch("DROP TRIGGER race;").unwrap();
    inner::new_account(&state, &w.id, "Fine").unwrap();
}

/// Finding 2: a locked session cannot roll back the vault; a wallet whose DB
/// row exists gets the "remove it" advice even though its kind is unknown.
#[test]
fn rollback_advice_when_locked_uses_the_db_listing() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    let w = inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    state.session().lock();
    let err = inner::rollback_new_wallet(&state, &w.id, WalletError::Db("boom".into()));
    match &err {
        WalletError::Io(m) => {
            assert!(m.contains("could not be rolled back"), "{m}");
            assert!(
                m.ends_with("unlock, remove the wallet, and try again"),
                "{m}"
            );
        }
        other => panic!("expected a rollback error, got {other:?}"),
    }
    // No DB row: the kind-neutral advice.
    let err = inner::rollback_new_wallet(&state, "missing", WalletError::Db("boom".into()));
    match &err {
        WalletError::Io(m) => assert!(
            m.ends_with("restart the app; if the wallet is not listed, import it again"),
            "{m}"
        ),
        other => panic!("expected a rollback error, got {other:?}"),
    }
}

/// Finding 6: the DB step of a key import fails after the vault write; the
/// vault entry is removed again and a retry succeeds.
#[test]
fn failed_key_import_db_step_rolls_back_the_vault() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let key = key_of(PHRASE, 5);
    let conn = rusqlite::Connection::open(dir.0.join("app.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_accounts BEFORE INSERT ON accounts
         BEGIN SELECT RAISE(ABORT, 'boom'); END;",
    )
    .unwrap();
    let err = inner::import_private_key(&state, &key, "Key").unwrap_err();
    assert!(matches!(err, WalletError::Db(_)), "{err:?}");
    assert!(inner::list_wallets(&state).unwrap().is_empty());
    assert!(inner::list_accounts(&state).unwrap().is_empty());
    let removed = state.app_db.removed_wallet_ids().unwrap();
    assert_eq!(removed.len(), 1, "the half-added row is marked removed");
    // The vault no longer holds the key.
    assert_eq!(
        inner::reveal_private_key(&state, removed.iter().next().unwrap(), PASSWORD).unwrap_err(),
        WalletError::NotFound
    );
    conn.execute_batch("DROP TRIGGER fail_accounts;").unwrap();
    let again = inner::import_private_key(&state, &key, "Key").unwrap();
    assert_eq!(again.account.address, addr_of(PHRASE, 5));
    assert_eq!(inner::list_wallets(&state).unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn address_book_and_recent_recipients() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let devnet = fake_rpc_on(Network::Devnet, calls).await;
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    point_rpc(&state, Network::Devnet, &devnet.url());
    inner::set_network(&state, Network::Devnet).unwrap();

    // Contacts: validated, canonical, renamed in place, removable.
    assert_eq!(
        inner::save_contact(&state, "not an address", "Bob").unwrap_err(),
        WalletError::InvalidAddress
    );
    assert!(matches!(
        inner::save_contact(&state, OTHER, "  ").unwrap_err(),
        WalletError::InvalidInput(_)
    ));
    let c = inner::save_contact(&state, &format!("  {OTHER} "), " Bob ").unwrap();
    assert_eq!((c.address.as_str(), c.name.as_str()), (OTHER, "Bob"));
    inner::save_contact(&state, OTHER, "Robert").unwrap();
    let list = inner::list_contacts(&state).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "Robert");
    let v = serde_json::to_value(&list[0]).unwrap();
    assert!(v["createdAt"].is_i64());

    // A confirmed send lists its recipient; own accounts are left out.
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    let from = inner::list_accounts(&state).unwrap()[0].address.clone();
    assert!(inner::recent_recipients(&state).unwrap().is_empty());
    let preview = inner::prepare_send(
        &state,
        SendRequest {
            network: Network::Devnet,
            from: from.clone(),
            to: OTHER.into(),
            asset: "SOL".into(),
            amount: "1".into(),
            max: false,
        },
    )
    .await
    .unwrap();
    inner::confirm_send(&state, &preview.preview_id, PASSWORD)
        .await
        .unwrap();
    state
        .ledger(Network::Devnet)
        .touch_recipient(&from, 1)
        .unwrap();
    let recent = inner::recent_recipients(&state).unwrap();
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].address, OTHER);
    // Recents are per network.
    inner::set_network(&state, Network::Mainnet).unwrap();
    assert!(inner::recent_recipients(&state).unwrap().is_empty());

    inner::remove_contact(&state, OTHER).unwrap();
    assert_eq!(
        inner::remove_contact(&state, OTHER).unwrap_err(),
        WalletError::NotFound
    );

    inner::lock(&state);
    locked(inner::list_contacts(&state));
    locked(inner::save_contact(&state, OTHER, "Bob"));
    locked(inner::remove_contact(&state, OTHER));
    locked(inner::recent_recipients(&state));
    locked(inner::get_price_chart(&state).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn deposits_notify_after_the_baseline_and_respect_the_setting() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let lamports = Arc::new(AtomicU64::new(1_000_000_000));
    let l = lamports.clone();
    let mut server = Server::new_async().await;
    server
        .mock("POST", "/")
        .with_body_from_request(move |req| {
            let body: Value = serde_json::from_slice(req.body().unwrap()).unwrap();
            let result = match body["method"].as_str().unwrap() {
                "getGenesisHash" => json!(Network::Devnet.genesis_hash()),
                "getMultipleAccounts" => {
                    let n = body["params"][0].as_array().map_or(0, Vec::len);
                    let mut v = vec![Value::Null; n];
                    // The first address is the account itself; its token
                    // accounts do not exist.
                    v[0] = json!({"lamports": l.load(Ordering::SeqCst),
                        "owner": "11111111111111111111111111111111", "data": ["", "base64"]});
                    json!({"value": v})
                }
                other => panic!("unexpected rpc method {other}"),
            };
            json!({"jsonrpc": "2.0", "id": 1, "result": result})
                .to_string()
                .into_bytes()
        })
        .expect_at_least(0)
        .create_async()
        .await;
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    point_rpc(&state, Network::Devnet, &server.url());
    inner::set_network(&state, Network::Devnet).unwrap();
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    state.set_deposit_hook(Box::new(move |found| {
        s.lock()
            .unwrap()
            .extend(found.iter().map(crate::deposits::message));
    }));

    // First check: baseline. Locked: still checked.
    inner::check_deposits(&state).await.unwrap();
    inner::lock(&state);
    lamports.store(1_500_000_000, Ordering::SeqCst);
    inner::check_deposits(&state).await.unwrap();
    assert_eq!(
        seen.lock().unwrap().clone(),
        [(
            "Deposit received".to_string(),
            "+0.5 SOL to Main 1 (devnet)".to_string()
        )]
    );

    // Off: the baseline still moves, so turning it on never reports old ones.
    inner::unlock(&state, PASSWORD).unwrap();
    let s = inner::update_settings(
        &state,
        &SettingsPatch {
            deposit_notifications: Some(false),
            ..SettingsPatch::default()
        },
    )
    .await
    .unwrap();
    assert!(!s.deposit_notifications);
    lamports.store(2_000_000_000, Ordering::SeqCst);
    inner::get_portfolio(&state).await.unwrap();
    inner::update_settings(
        &state,
        &SettingsPatch {
            deposit_notifications: Some(true),
            ..SettingsPatch::default()
        },
    )
    .await
    .unwrap();
    inner::check_deposits(&state).await.unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
    // The UI's own refresh notifies too.
    lamports.store(2_250_000_000, Ordering::SeqCst);
    inner::get_portfolio(&state).await.unwrap();
    assert_eq!(seen.lock().unwrap()[1].1, "+0.25 SOL to Main 1 (devnet)");

    // Devnet has no price chart.
    let chart = inner::get_price_chart(&state).await.unwrap();
    assert!(chart.points.is_empty());
}

#[test]
fn deposit_notifications_default_on() {
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    let v = serde_json::to_value(inner::get_settings(&state).unwrap()).unwrap();
    assert_eq!(v["depositNotifications"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn pin_unlocks_and_authorizes_sends() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(Mutex::new(Vec::new()));
    let devnet = fake_rpc_on(Network::Devnet, calls).await;
    let dir = TempDir::new();
    let state = unlocked_state(&dir);
    point_rpc(&state, Network::Devnet, &devnet.url());
    inner::set_network(&state, Network::Devnet).unwrap();
    let nw = inner::begin_new_wallet(&state, 12).unwrap();
    inner::confirm_new_wallet(&state, &nw.pending_id, "Main").unwrap();
    let from = inner::list_accounts(&state).unwrap()[0].address.clone();
    let fired = Arc::new(AtomicUsize::new(0));
    let f = fired.clone();
    state.set_locked_hook(Box::new(move || {
        f.fetch_add(1, Ordering::SeqCst);
    }));

    let s = inner::app_status(&state);
    assert!(!s.pin_set && !s.pin_locked);
    assert_eq!(
        inner::set_pin(&state, "wrong password!", "4821"),
        Err(WalletError::WrongPassword)
    );
    inner::set_pin(&state, PASSWORD, "4821").unwrap();
    let v = serde_json::to_value(inner::app_status(&state)).unwrap();
    assert_eq!(v["pinSet"], true);
    assert_eq!(v["pinLocked"], false);

    // Lock -> PIN lock; the PIN unlocks.
    inner::lock(&state);
    let s = inner::app_status(&state);
    assert!(!s.unlocked && s.pin_locked && s.pin_set);
    locked(inner::list_accounts(&state));
    assert_eq!(
        inner::unlock_with_pin(&state, "0000"),
        Err(WalletError::WrongPin { remaining: 4 })
    );
    inner::unlock_with_pin(&state, "4821").unwrap();
    assert!(inner::app_status(&state).unlocked);

    // Sends take the PIN.
    let req = SendRequest {
        network: Network::Devnet,
        from,
        to: OTHER.into(),
        asset: "SOL".into(),
        amount: "1".into(),
        max: false,
    };
    let preview = inner::prepare_send(&state, req.clone()).await.unwrap();
    assert!(matches!(
        inner::confirm_send(&state, &preview.preview_id, PASSWORD).await,
        Err(WalletError::InvalidInput(_))
    ));
    inner::confirm_send(&state, &preview.preview_id, "4821")
        .await
        .unwrap();

    // Five wrong PINs on sends: fully locked, `locked` emitted, password needed.
    let preview = inner::prepare_send(&state, req).await.unwrap();
    for left in (0..5).rev() {
        assert_eq!(
            inner::confirm_send(&state, &preview.preview_id, "1111").await,
            Err(WalletError::WrongPin { remaining: left })
        );
    }
    let before = fired.load(Ordering::SeqCst);
    assert!(before >= 2);
    let s = inner::app_status(&state);
    assert!(!s.unlocked && !s.pin_locked);
    assert_eq!(
        inner::unlock_with_pin(&state, "4821"),
        Err(WalletError::Locked)
    );
    inner::unlock(&state, PASSWORD).unwrap();

    // Removing the PIN: lock needs the password again.
    inner::remove_pin(&state, PASSWORD).unwrap();
    inner::lock(&state);
    assert!(!inner::app_status(&state).pin_locked);
    locked(inner::set_pin(&state, PASSWORD, "4821"));
    locked(inner::remove_pin(&state, PASSWORD));
}
