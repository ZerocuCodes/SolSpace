//! Live devnet send. Ignored by default and additionally gated on
//! `SOLWALLET_DEVNET_TESTS=1`:
//!
//! `SOLWALLET_DEVNET_TESTS=1 cargo test -p wallet-core --test devnet -- --ignored`
//!
//! Public devnet airdrops are often rate-limited; an airdrop failure is
//! reported as a panic with the RPC error.

use std::sync::Mutex;
use std::time::Duration;

use wallet_core::db::{AccountRow, AppDb};
use wallet_core::derivation::{derive_address, generate_phrase, phrase_to_seed, DerivationScheme};
use wallet_core::network::Network;
use wallet_core::rpc::{RpcClient, TxStatus};
use wallet_core::send::{confirm_send, prepare_send, send_status, PreviewStore, SendRequest};
use wallet_core::session::Session;

const PASSWORD: &str = "devnet test password";

async fn wait_confirmed(rpc: &RpcClient, sig: &str) -> TxStatus {
    for _ in 0..60 {
        match rpc.get_signature_status(sig).await {
            Ok(Some(s @ (TxStatus::Confirmed | TxStatus::Finalized | TxStatus::Failed(_)))) => {
                return s
            }
            _ => tokio::time::sleep(Duration::from_secs(1)).await,
        }
    }
    panic!("transaction not confirmed within 60 s");
}

#[tokio::test]
#[ignore]
async fn devnet_send_sol() {
    if std::env::var("SOLWALLET_DEVNET_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: set SOLWALLET_DEVNET_TESTS=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("wallet-devnet-{}", uuid::Uuid::new_v4()));
    let mut session = Session::new(dir.join("vault.bin"), Duration::from_secs(3600));
    session.initialize(PASSWORD).unwrap();
    let phrase = generate_phrase(12).unwrap();
    let wallet_id = session.import_wallet(&phrase).unwrap();
    let seed = phrase_to_seed(&phrase);
    let from = derive_address(&seed, &DerivationScheme::Standard(0)).unwrap();
    let to = derive_address(&seed, &DerivationScheme::Standard(1)).unwrap();
    drop(seed);

    let db = AppDb::open_in_memory().unwrap();
    db.upsert_wallet(&wallet_id, "Devnet", 0).unwrap();
    db.insert_account(&AccountRow {
        address: from.clone(),
        wallet_id,
        scheme: DerivationScheme::Standard(0),
        name: "Devnet 1".into(),
        hidden: false,
    })
    .unwrap();

    let rpc = RpcClient::new(Network::Devnet.default_rpc());
    let airdrop = rpc
        .request_airdrop(&from, 100_000_000)
        .await
        .unwrap_or_else(|e| panic!("airdrop failed (devnet faucet is often rate-limited): {e}"));
    let st = wait_confirmed(&rpc, &airdrop).await;
    assert!(
        matches!(st, TxStatus::Confirmed | TxStatus::Finalized),
        "airdrop {st:?}"
    );

    let session = Mutex::new(session);
    let store = PreviewStore::new();
    let preview = prepare_send(
        &rpc,
        &db,
        &session,
        &store,
        SendRequest {
            network: Network::Devnet,
            from: from.clone(),
            to: to.clone(),
            asset: "SOL".into(),
            amount: "0.01".into(),
            max: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(preview.amount_raw, 10_000_000);
    assert!(preview.warnings.is_empty(), "{:?}", preview.warnings);

    let sig = confirm_send(
        &rpc,
        &session,
        &store,
        Network::Devnet,
        &preview.preview_id,
        PASSWORD,
    )
    .await
    .unwrap();
    let status = wait_confirmed(&rpc, &sig).await;
    assert!(
        matches!(status, TxStatus::Confirmed | TxStatus::Finalized),
        "{status:?}"
    );
    assert!(matches!(
        send_status(&rpc, &sig).await.unwrap(),
        TxStatus::Confirmed | TxStatus::Finalized
    ));
    assert_eq!(rpc.get_balance(&to).await.unwrap(), 10_000_000);
    let _ = std::fs::remove_dir_all(&dir);
}
