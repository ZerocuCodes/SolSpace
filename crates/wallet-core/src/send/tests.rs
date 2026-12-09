use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mockito::{Server, ServerGuard};
use serde_json::{json, Value};
use solana_keypair::Signer;
use solana_pubkey::Pubkey;

use super::instructions::{associated_token_address, COMPUTE_BUDGET_PROGRAM};
use super::*;
use crate::db::{AccountRow, AppDb};
use crate::derivation::{derive_address, derive_keypair, phrase_to_seed, DerivationScheme};
use crate::tokens::TokenProgram;

const PHRASE: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
const PASSWORD: &str = "correct horse battery staple";
const USDC: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
const PYUSD: &str = "2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo";
const TOKEN: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";
const TOKEN_2022: &str = "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb";
const SOL: u64 = 1_000_000_000;

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn unb64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(s).unwrap()
}

fn rent(len: u64) -> u64 {
    (len + 128) * 6960
}

// ---------------------------------------------------------------- fake RPC

#[derive(Default)]
struct Chain {
    sol: HashMap<String, u64>,
    /// address -> (owner program, data)
    accounts: HashMap<String, (String, Vec<u8>)>,
    /// (owner, token account address, mint, program, amount)
    token_accounts: Vec<(String, String, String, String, u64)>,
    prio_fees: Vec<u64>,
    units: u64,
    /// (err, logs) returned by every simulation.
    sim_err: Option<(Value, Vec<String>)>,
    /// Token-2022 `GetAccountDataSize` answer.
    ata_size: u64,
    block_height: u64,
    last_valid: u64,
    /// Number of upcoming sendTransaction calls that fail with a JSON-RPC error.
    send_failures: u32,
    /// Signature string the node echoes instead of the real one.
    send_echo: Option<String>,
    /// `getAccountInfo` answers for `encoding: jsonParsed` (the account
    /// `value`); absent = a Token-2022 mint without extensions.
    parsed_accounts: HashMap<String, Value>,
    epoch: u64,
}

#[derive(Default)]
struct Fake {
    chain: Mutex<Chain>,
    /// (method, params) of every request.
    calls: Mutex<Vec<(String, Value)>>,
    /// Base64 transactions accepted by sendTransaction.
    sent: Mutex<Vec<String>>,
    /// Every sendTransaction attempt, including failed ones.
    attempts: Mutex<Vec<String>>,
}

impl Fake {
    fn handle(&self, method: &str, p: &Value) -> Value {
        let c = self.chain.lock().unwrap();
        match method {
            "getBalance" => {
                json!({"value": c.sol.get(p[0].as_str().unwrap()).copied().unwrap_or(0)})
            }
            "getAccountInfo" if p[1]["encoding"] == "jsonParsed" => {
                let addr = p[0].as_str().unwrap();
                json!({"value": c.parsed_accounts.get(addr).cloned().unwrap_or_else(|| {
                    json!({"owner": TOKEN_2022, "data": {"program": "spl-token-2022",
                        "parsed": {"type": "mint", "info": {"decimals": 6, "extensions": []}}}})
                })})
            }
            "getEpochInfo" => json!({"epoch": c.epoch, "slotIndex": 0}),
            "getAccountInfo" => match c.accounts.get(p[0].as_str().unwrap()) {
                None => json!({"value": null}),
                Some((owner, data)) => {
                    json!({"value": {"owner": owner, "lamports": 1, "data": [b64(data), "base64"]}})
                }
            },
            "getTokenAccountsByOwner" => {
                let owner = p[0].as_str().unwrap();
                let program = p[1]["programId"].as_str().unwrap();
                let v: Vec<Value> = c
                    .token_accounts
                    .iter()
                    .filter(|t| t.0 == owner && t.3 == program)
                    .map(|t| {
                        json!({"pubkey": t.1, "account": {"data": {"parsed": {"info": {
                            "mint": t.2,
                            "tokenAmount": {"amount": t.4.to_string(), "decimals": 6}}}}}})
                    })
                    .collect();
                json!({"value": v})
            }
            "getRecentPrioritizationFees" => Value::Array(
                c.prio_fees
                    .iter()
                    .map(|f| json!({"slot": 1, "prioritizationFee": f}))
                    .collect(),
            ),
            "getLatestBlockhash" => json!({"value": {
                "blockhash": "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi",
                "lastValidBlockHeight": c.last_valid}}),
            "getBlockHeight" => json!(c.block_height),
            "getMinimumBalanceForRentExemption" => json!(rent(p[0].as_u64().unwrap())),
            "simulateTransaction" => match &c.sim_err {
                Some((err, logs)) => {
                    json!({"value": {"err": err, "logs": logs, "unitsConsumed": 0}})
                }
                None => json!({"value": {
                    "err": null,
                    "logs": ["Program log: ok"],
                    "unitsConsumed": c.units,
                    "returnData": {
                        "programId": TOKEN_2022,
                        "data": [b64(&c.ata_size.to_le_bytes()), "base64"]
                    }
                }}),
            },
            "sendTransaction" => {
                let tx = p[0].as_str().unwrap().to_string();
                let bytes = unb64(&tx);
                self.attempts.lock().unwrap().push(tx.clone());
                drop(c);
                let mut c = self.chain.lock().unwrap();
                if c.send_failures > 0 {
                    c.send_failures -= 1;
                    return json!({"__error": {"code": -32005, "message": "Node is behind"}});
                }
                self.sent.lock().unwrap().push(tx);
                match &c.send_echo {
                    Some(echo) => json!(echo),
                    None => json!(bs58_sig(&bytes[1..65])),
                }
            }
            "getSignatureStatuses" => json!({"value": [
                {"err": null, "confirmationStatus": "confirmed"}]}),
            other => panic!("unexpected rpc method {other}"),
        }
    }

    fn count(&self, method: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == method)
            .count()
    }
}

fn bs58_sig(bytes: &[u8]) -> String {
    let arr: [u8; 64] = bytes.try_into().unwrap();
    solana_keypair::Signature::from(arr).to_string()
}

async fn fake_server(fake: Arc<Fake>) -> ServerGuard {
    let mut server = Server::new_async().await;
    server
        .mock("POST", "/")
        .with_body_from_request(move |req| {
            let body: Value = serde_json::from_slice(req.body().unwrap()).unwrap();
            let method = body["method"].as_str().unwrap().to_string();
            let params = body["params"].clone();
            let result = fake.handle(&method, &params);
            fake.calls.lock().unwrap().push((method, params));
            match result.get("__error") {
                Some(err) => json!({"jsonrpc": "2.0", "id": 1, "error": err}),
                None => json!({"jsonrpc": "2.0", "id": 1, "result": result}),
            }
            .to_string()
            .into_bytes()
        })
        .expect_at_least(0)
        .create_async()
        .await;
    server
}

// ------------------------------------------------------------------ fixture

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("wallet-send-{}", uuid::Uuid::new_v4())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Env {
    _dir: TempDir,
    _server: ServerGuard,
    fake: Arc<Fake>,
    rpc: RpcClient,
    db: AppDb,
    session: Mutex<Session>,
    store: PreviewStore,
    from: String,
    /// An on-curve address that is not ours.
    other: String,
}

async fn env() -> Env {
    let dir = TempDir::new();
    let mut session = Session::new(dir.0.join("vault.bin"), Duration::from_secs(3600));
    session.initialize(PASSWORD).unwrap();
    let wallet_id = session.import_wallet(PHRASE).unwrap();
    let seed = phrase_to_seed(PHRASE);
    let from = derive_address(&seed, &DerivationScheme::Standard(0)).unwrap();
    let other = derive_address(&seed, &DerivationScheme::Standard(7)).unwrap();
    let db = AppDb::open_in_memory().unwrap();
    db.upsert_wallet(&wallet_id, "Main", 0).unwrap();
    db.insert_account(&AccountRow {
        address: from.clone(),
        wallet_id,
        scheme: DerivationScheme::Standard(0),
        name: "Account 1".into(),
        hidden: false,
    })
    .unwrap();

    let fake = Arc::new(Fake::default());
    {
        let mut c = fake.chain.lock().unwrap();
        c.sol.insert(from.clone(), SOL);
        c.units = 450;
        c.ata_size = 187;
        c.block_height = 1_000;
        c.last_valid = 1_150;
    }
    let server = fake_server(fake.clone()).await;
    let mut rpc = RpcClient::new(&server.url());
    rpc.base_delay = Duration::from_millis(1);
    Env {
        _dir: dir,
        _server: server,
        fake,
        rpc,
        db,
        session: Mutex::new(session),
        store: PreviewStore::new(),
        from,
        other,
    }
}

impl Env {
    fn req(&self, network: Network, to: &str, asset: &str, amount: &str) -> SendRequest {
        SendRequest {
            network,
            from: self.from.clone(),
            to: to.to_string(),
            asset: asset.to_string(),
            amount: amount.to_string(),
            max: false,
        }
    }

    async fn prepare(&self, req: SendRequest) -> Result<SendPreview> {
        prepare_send(&self.rpc, &self.db, &self.session, &self.store, req).await
    }

    async fn confirm(&self, network: Network, id: &str, password: &str) -> Result<String> {
        confirm_send(&self.rpc, &self.session, &self.store, network, id, password).await
    }

    fn chain(&self) -> std::sync::MutexGuard<'_, Chain> {
        self.fake.chain.lock().unwrap()
    }

    /// Gives `from` a token balance in its ATA for `mint`.
    fn fund_token(&self, mint: &str, program: TokenProgram, amount: u64) {
        let ata = ata_of(&self.from, mint, program);
        self.chain().token_accounts.push((
            self.from.clone(),
            ata,
            mint.to_string(),
            program.program_id().to_string(),
            amount,
        ));
    }

    /// Marks `owner`'s ATA for `mint` as existing on chain.
    fn create_ata(&self, owner: &str, mint: &str, program: TokenProgram) {
        let ata = ata_of(owner, mint, program);
        self.chain()
            .accounts
            .insert(ata, (program.program_id().to_string(), vec![0; 165]));
    }

    fn stored(&self, id: &str) -> PreparedSend {
        self.store.inner.lock().unwrap().get(id).cloned().unwrap()
    }

    /// (program id, data) of every non-compute-budget instruction.
    fn body(&self, id: &str) -> Vec<(Pubkey, Vec<u8>)> {
        let msg = self.stored(id).message;
        msg.instructions
            .iter()
            .map(|ix| {
                (
                    msg.account_keys[ix.program_id_index as usize],
                    ix.data.clone(),
                )
            })
            .filter(|(p, _)| *p != COMPUTE_BUDGET_PROGRAM)
            .collect()
    }

    /// (limit, price) from the compute-budget instructions.
    fn budget(&self, id: &str) -> (u32, u64) {
        let msg = self.stored(id).message;
        let datas: Vec<Vec<u8>> = msg
            .instructions
            .iter()
            .filter(|ix| msg.account_keys[ix.program_id_index as usize] == COMPUTE_BUDGET_PROGRAM)
            .map(|ix| ix.data.clone())
            .collect();
        assert_eq!(datas.len(), 2);
        assert_eq!(datas[0][0], 2);
        assert_eq!(datas[1][0], 3);
        (
            u32::from_le_bytes(datas[0][1..5].try_into().unwrap()),
            u64::from_le_bytes(datas[1][1..9].try_into().unwrap()),
        )
    }
}

fn ata_of(owner: &str, mint: &str, program: TokenProgram) -> String {
    associated_token_address(
        &owner.parse().unwrap(),
        &mint.parse().unwrap(),
        &program.program_id(),
    )
    .to_string()
}

fn invalid_amount(r: Result<u64>) -> bool {
    matches!(r, Err(WalletError::InvalidAmount(ref m)) if !m.is_empty())
}

// ------------------------------------------------------------ parse_amount

#[test]
fn parse_amount_accepts_valid() {
    assert_eq!(parse_amount("1.5", 9).unwrap(), 1_500_000_000);
    assert_eq!(parse_amount(".25", 6).unwrap(), 250_000);
    assert_eq!(parse_amount(" 2 ", 6).unwrap(), 2_000_000);
    assert_eq!(parse_amount("1", 9).unwrap(), 1_000_000_000);
    assert_eq!(parse_amount("0.000000001", 9).unwrap(), 1);
    assert_eq!(parse_amount("007.10", 6).unwrap(), 7_100_000);
    assert_eq!(parse_amount("18446744073.709551615", 9).unwrap(), u64::MAX);
}

#[test]
fn parse_amount_rejects_invalid() {
    for bad in [
        "1,000", "1.2.3", "", "   ", "-1", "+1", "1e3", ".", "abc", "1 000", "١", "0x10",
    ] {
        assert!(invalid_amount(parse_amount(bad, 9)), "{bad:?} accepted");
    }
    // Overflow.
    assert!(invalid_amount(parse_amount("18446744073.709551616", 9)));
    assert!(invalid_amount(parse_amount("99999999999999999999999", 0)));
}

#[test]
fn parse_amount_rejects_excess_decimals() {
    assert!(invalid_amount(parse_amount("0.0000001", 6)));
    assert!(invalid_amount(parse_amount("1.5", 0)));
    assert_eq!(parse_amount("0.000001", 6).unwrap(), 1);
}

#[test]
fn parse_amount_rejects_zero() {
    for zero in ["0", "0.0", "000", ".000", "0."] {
        assert!(invalid_amount(parse_amount(zero, 9)), "{zero:?} accepted");
    }
}

// ------------------------------------------------------------- fee helpers

#[test]
fn priority_price_is_clamped_median_of_nonzero() {
    assert_eq!(priority_price(&[]), 1_000);
    assert_eq!(priority_price(&[0, 0]), 1_000);
    assert_eq!(priority_price(&[0, 5_000, 10_000, 20_000]), 10_000);
    assert_eq!(priority_price(&[30, 10, 20, 40]), 30);
    assert_eq!(priority_price(&[5_000_000]), 100_000);
}

#[test]
fn cu_limit_is_padded_with_floor_and_cap() {
    assert_eq!(cu_limit(Some(450)), 1_000);
    assert_eq!(cu_limit(Some(10_000)), 12_000);
    assert_eq!(cu_limit(Some(10_001)), 12_002);
    assert_eq!(cu_limit(Some(5_000_000)), 1_400_000);
    assert_eq!(cu_limit(None), 200_000);
    assert_eq!(priority_fee(1_000, 10_000), 10);
    assert_eq!(priority_fee(1_000, 1), 1); // rounds up
    assert_eq!(priority_fee(1_400_000, 100_000), 140_000);
}

// ------------------------------------------------------------ prepare (SOL)

#[tokio::test]
async fn sol_send_builds_budgeted_transfer() {
    let e = env().await;
    e.chain().prio_fees = vec![0, 5_000, 10_000, 20_000];
    e.chain().units = 10_000;
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.25"))
        .await
        .unwrap();
    assert_eq!(p.amount_raw, 250_000_000);
    assert_eq!(p.decimals, 9);
    assert_eq!(p.symbol, "SOL");
    assert_eq!(p.ata_rent_lamports, 0);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    assert_eq!(e.budget(&p.preview_id), (12_000, 10_000));
    assert_eq!(p.fee_lamports, 5_000 + 120);
    let body = e.body(&p.preview_id);
    assert_eq!(body.len(), 1);
    assert_eq!(body[0].0, instructions::SYSTEM_PROGRAM);
    assert_eq!(&body[0].1[4..], &250_000_000u64.to_le_bytes());
    // Fee payer is `from`, the only signer.
    let msg = e.stored(&p.preview_id).message;
    assert_eq!(msg.account_keys[0].to_string(), e.from);
    assert_eq!(msg.header.num_required_signatures, 1);
    // Priority fees were requested for the writable accounts.
    let calls = e.fake.calls.lock().unwrap();
    let (_, params) = calls
        .iter()
        .find(|(m, _)| m == "getRecentPrioritizationFees")
        .unwrap();
    let accts: Vec<&str> = params[0]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(accts.contains(&e.from.as_str()) && accts.contains(&e.other.as_str()));
    // ~150 blocks * 0.4 s from now.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!(
        (now + 55..=now + 65).contains(&p.expires_at),
        "{}",
        p.expires_at
    );
}

#[tokio::test]
async fn max_sol_leaves_fee() {
    let e = env().await;
    e.chain().prio_fees = vec![0, 0, 5_000, 10_000, 20_000];
    let mut req = e.req(Network::Devnet, &e.other, "SOL", "");
    req.max = true;
    let p = e.prepare(req).await.unwrap();
    // 450 units -> 1,000 limit at 10,000 micro-lamports = 10 lamports.
    assert_eq!(p.fee_lamports, 5_010);
    assert_eq!(p.amount_raw, SOL - 5_010);
    assert_eq!(p.amount_raw + p.fee_lamports, SOL);
}

/// Max SOL never drains a sender that holds token
/// accounts (they would be stuck without SOL for fees).
#[tokio::test]
async fn max_sol_keeps_rent_reserve_when_holding_token_accounts() {
    let e = env().await;
    e.chain().prio_fees = vec![0, 0, 5_000, 10_000, 20_000];
    // Any token account counts, registry or not, even an empty one.
    e.chain().token_accounts.push((
        e.from.clone(),
        "Ata11111111111111111111111111111111111111".into(),
        "Mint1111111111111111111111111111111111111".into(),
        TOKEN.into(),
        0,
    ));
    let mut req = e.req(Network::Devnet, &e.other, "SOL", "");
    req.max = true;
    let p = e.prepare(req.clone()).await.unwrap();
    assert_eq!(p.fee_lamports, 5_010);
    assert_eq!(p.amount_raw, SOL - 5_010 - rent(0));
    assert_eq!(p.warnings, vec![SendWarning::KeepsRentReserve]);
    // A typed amount is not changed.
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.5"))
        .await
        .unwrap();
    assert_eq!(p.amount_raw, SOL / 2);
    assert!(p.warnings.is_empty());
    // Without token accounts, Max still sends everything but the fee.
    e.chain().token_accounts.clear();
    let p = e.prepare(req).await.unwrap();
    assert_eq!(p.amount_raw, SOL - 5_010);
    assert!(p.warnings.is_empty());
}

fn transfer_fee_mint(older_bps: u64, newer_bps: u64, newer_epoch: u64) -> Value {
    let fee = |epoch: u64, bps: u64| json!({"epoch": epoch, "maximumFee": 1_000_000u64, "transferFeeBasisPoints": bps});
    json!({"owner": TOKEN_2022, "data": {"program": "spl-token-2022", "parsed": {
        "type": "mint",
        "info": {"decimals": 6, "extensions": [
            {"extension": "transferFeeConfig", "state": {
                "olderTransferFee": fee(0, older_bps),
                "newerTransferFee": fee(newer_epoch, newer_bps),
                "transferFeeConfigAuthority": null,
                "withdrawWithheldAuthority": null,
                "withheldAmount": 0
            }}
        ]}
    }}})
}

/// Token-2022 mints charging a transfer fee are refused.
#[tokio::test]
async fn token2022_transfer_fee_is_refused() {
    let e = env().await;
    e.fund_token(PYUSD, TokenProgram::Token2022, 5_000_000);
    e.create_ata(&e.other, PYUSD, TokenProgram::Token2022);
    e.chain().epoch = 700;
    let refused = WalletError::InvalidAmount(
        "this token currently charges a transfer fee, which this wallet does not support yet"
            .into(),
    );
    for (older, newer, newer_epoch, ok) in [
        (0, 0, 600, true),    // config present, 0 bps
        (50, 50, 600, false), // 50 bps now
        (0, 50, 800, true),   // 50 bps only from a future epoch
        (50, 0, 650, true),   // was 50 bps, 0 since epoch 650
        (50, 0, 800, false),  // 0 bps only from a future epoch: still 50
    ] {
        e.chain()
            .parsed_accounts
            .insert(PYUSD.into(), transfer_fee_mint(older, newer, newer_epoch));
        let r = e
            .prepare(e.req(Network::Mainnet, &e.other, PYUSD, "1"))
            .await;
        if ok {
            r.unwrap();
        } else {
            assert_eq!(r.unwrap_err(), refused, "{older}/{newer}@{newer_epoch}");
        }
    }
    // Classic SPL mints have no extensions: never read.
    let parsed_reads = || {
        e.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, p)| m == "getAccountInfo" && p[1]["encoding"] == "jsonParsed")
            .count()
    };
    let before = parsed_reads();
    e.fund_token(USDC, TokenProgram::Classic, 5_000_000);
    e.create_ata(&e.other, USDC, TokenProgram::Classic);
    e.prepare(e.req(Network::Mainnet, &e.other, USDC, "1"))
        .await
        .unwrap();
    assert_eq!(parsed_reads(), before);
}

#[tokio::test]
async fn insufficient_sol_balance_is_rejected() {
    let e = env().await;
    let r = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "1"))
        .await;
    assert_eq!(
        r.unwrap_err(),
        WalletError::InvalidAmount("insufficient balance".into())
    );
    let r = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "2"))
        .await;
    assert_eq!(
        r.unwrap_err(),
        WalletError::InvalidAmount("insufficient balance".into())
    );
    e.chain().sol.insert(e.from.clone(), 0);
    let mut req = e.req(Network::Devnet, &e.other, "SOL", "");
    req.max = true;
    assert_eq!(
        e.prepare(req).await.unwrap_err(),
        WalletError::InvalidAmount("insufficient balance".into())
    );
}

#[tokio::test]
async fn warns_off_curve_and_self() {
    let e = env().await;
    let p = e
        .prepare(e.req(Network::Devnet, &e.from, "SOL", "0.1"))
        .await
        .unwrap();
    assert_eq!(p.warnings, vec![SendWarning::SendingToSelf]);

    let pda = ata_of(&e.other, USDC, TokenProgram::Classic);
    let p = e
        .prepare(e.req(Network::Devnet, &pda, "SOL", "0.1"))
        .await
        .unwrap();
    assert!(
        p.warnings.contains(&SendWarning::OffCurveRecipient),
        "{:?}",
        p.warnings
    );
    assert!(!p.warnings.contains(&SendWarning::SendingToSelf));
}

#[tokio::test]
async fn warns_token_account_and_mint_recipients() {
    let e = env().await;
    let cases = [
        (TOKEN, vec![0u8; 165], SendWarning::RecipientIsTokenAccount),
        (TOKEN, vec![0u8; 82], SendWarning::RecipientIsMint),
        // Token-2022 with extensions: account type byte at offset 165.
        (
            TOKEN_2022,
            ext_data(2),
            SendWarning::RecipientIsTokenAccount,
        ),
        (TOKEN_2022, ext_data(1), SendWarning::RecipientIsMint),
    ];
    for (owner, data, expected) in cases {
        let addr = Pubkey::new_unique().to_string();
        e.chain()
            .accounts
            .insert(addr.clone(), (owner.to_string(), data));
        let p = e
            .prepare(e.req(Network::Devnet, &addr, "SOL", "0.1"))
            .await
            .unwrap();
        assert!(
            p.warnings.contains(&expected),
            "{owner} {expected:?} {:?}",
            p.warnings
        );
    }
    // A system-owned recipient with no data gets no warning.
    e.chain().accounts.insert(
        e.other.clone(),
        (instructions::SYSTEM_PROGRAM.to_string(), vec![]),
    );
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
}

fn ext_data(account_type: u8) -> Vec<u8> {
    let mut d = vec![0u8; 200];
    d[165] = account_type;
    d
}

#[tokio::test]
async fn rejects_bad_address_unknown_sender_and_asset() {
    let e = env().await;
    for bad in [
        "",
        "not-base58-0OIl",
        "1111",
        "3J98t1WpEZ73CNmQviecrnyiWrnqRhWNLy3J98t1WpEZ73CNmQ",
    ] {
        let r = e.prepare(e.req(Network::Devnet, bad, "SOL", "1")).await;
        assert_eq!(r.unwrap_err(), WalletError::InvalidAddress, "{bad:?}");
    }
    let mut req = e.req(Network::Devnet, &e.other, "SOL", "0.1");
    req.from = e.other.clone();
    assert_eq!(e.prepare(req).await.unwrap_err(), WalletError::NotFound);

    // USDT is not in the devnet registry; symbols are not accepted.
    for asset in [
        "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB",
        "USDC",
        "sol",
        "",
    ] {
        let r = e
            .prepare(e.req(Network::Devnet, &e.other, asset, "1"))
            .await;
        assert_eq!(
            r.unwrap_err(),
            WalletError::InvalidAmount("unsupported asset".into()),
            "{asset:?}"
        );
    }
    assert!(e.store.inner.lock().unwrap().is_empty());
}

#[tokio::test]
async fn prepare_requires_unlocked_session() {
    let e = env().await;
    e.session.lock().unwrap().lock();
    let r = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await;
    assert_eq!(r.unwrap_err(), WalletError::Locked);
}

#[tokio::test]
async fn simulation_failure_reports_error_log() {
    let e = env().await;
    e.chain().sim_err = Some((
        json!({"InstructionError": [2, {"Custom": 1}]}),
        vec![
            "Program 11111111111111111111111111111111 invoke [1]".into(),
            "Transfer: insufficient lamports 1, need 2".into(),
            "Program 11111111111111111111111111111111 failed: custom program error: 0x1".into(),
        ],
    ));
    let r = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await;
    assert_eq!(
        r.unwrap_err(),
        WalletError::SimulationFailed(
            "Program 11111111111111111111111111111111 failed: custom program error: 0x1".into()
        )
    );
    e.chain().sim_err = Some((json!("AccountNotFound"), vec![]));
    let r = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await;
    assert_eq!(
        r.unwrap_err(),
        WalletError::SimulationFailed("AccountNotFound".into())
    );
    e.chain().sim_err = Some((
        json!({"InstructionError": [2, {"Custom": 1}]}),
        vec![
            "Program log: Instruction: TransferChecked".into(),
            "Program log: Error: insufficient funds".into(),
            "Program Tokenkeg failed: custom program error: 0x1".into(),
        ],
    ));
    let r = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await;
    assert_eq!(
        r.unwrap_err(),
        WalletError::SimulationFailed("Program log: Error: insufficient funds".into())
    );
    assert!(e.store.inner.lock().unwrap().is_empty());
}

// ---------------------------------------------------------- prepare (token)

#[tokio::test]
async fn token_transfer_uses_mint_program() {
    let e = env().await;
    for (mint, program) in [
        (USDC, TokenProgram::Classic),
        (PYUSD, TokenProgram::Token2022),
    ] {
        e.fund_token(mint, program, 5_000_000);
        e.create_ata(&e.other, mint, program);
        let p = e
            .prepare(e.req(Network::Mainnet, &e.other, mint, "1.5"))
            .await
            .unwrap();
        let body = e.body(&p.preview_id);
        assert_eq!(body.len(), 1);
        assert_eq!(body[0].0, program.program_id(), "{mint}");
        let mut data = vec![12];
        data.extend_from_slice(&1_500_000u64.to_le_bytes());
        data.push(6);
        assert_eq!(body[0].1, data);
        assert_eq!(p.amount_raw, 1_500_000);
        assert_eq!(p.decimals, 6);
        assert_eq!(p.asset, mint);

        // Accounts: source ATA, mint, destination ATA, owner (signer).
        let msg = e.stored(&p.preview_id).message;
        let ix = msg
            .instructions
            .iter()
            .find(|ix| msg.account_keys[ix.program_id_index as usize] == program.program_id())
            .unwrap();
        let keys: Vec<String> = ix
            .accounts
            .iter()
            .map(|i| msg.account_keys[*i as usize].to_string())
            .collect();
        assert_eq!(
            keys,
            vec![
                ata_of(&e.from, mint, program),
                mint.to_string(),
                ata_of(&e.other, mint, program),
                e.from.clone(),
            ]
        );
    }
    let usdc = e
        .prepare(e.req(Network::Mainnet, &e.other, USDC, "1"))
        .await
        .unwrap();
    assert_eq!(usdc.symbol, "USDC");
}

#[tokio::test]
async fn ata_created_only_when_missing() {
    let e = env().await;
    e.fund_token(USDC, TokenProgram::Classic, 5_000_000);
    let p = e
        .prepare(e.req(Network::Mainnet, &e.other, USDC, "1"))
        .await
        .unwrap();
    let body = e.body(&p.preview_id);
    assert_eq!(body.len(), 2);
    assert_eq!(body[0].0, instructions::ASSOCIATED_TOKEN_PROGRAM);
    assert_eq!(body[0].1, vec![1]);
    assert_eq!(body[1].0, TokenProgram::Classic.program_id());
    assert_eq!(p.ata_rent_lamports, 2_039_280);

    e.create_ata(&e.other, USDC, TokenProgram::Classic);
    let p = e
        .prepare(e.req(Network::Mainnet, &e.other, USDC, "1"))
        .await
        .unwrap();
    let body = e.body(&p.preview_id);
    assert_eq!(body.len(), 1);
    assert_eq!(body[0].0, TokenProgram::Classic.program_id());
    assert_eq!(p.ata_rent_lamports, 0);
}

#[tokio::test]
async fn token2022_ata_rent_uses_ata_program_size() {
    let e = env().await;
    e.fund_token(PYUSD, TokenProgram::Token2022, 5_000_000);
    e.chain().ata_size = 187;
    let p = e
        .prepare(e.req(Network::Mainnet, &e.other, PYUSD, "1"))
        .await
        .unwrap();
    assert_eq!(p.ata_rent_lamports, rent(187));
    let calls = e.fake.calls.lock().unwrap();
    assert!(calls
        .iter()
        .any(|(m, p)| m == "getMinimumBalanceForRentExemption" && p[0] == json!(187)));
    assert!(!calls
        .iter()
        .any(|(m, p)| m == "getMinimumBalanceForRentExemption" && p[0] == json!(165)));
}

#[tokio::test]
async fn token_balance_checks_and_max() {
    let e = env().await;
    e.fund_token(USDC, TokenProgram::Classic, 2_500_000);
    e.create_ata(&e.other, USDC, TokenProgram::Classic);
    let r = e
        .prepare(e.req(Network::Mainnet, &e.other, USDC, "2.6"))
        .await;
    assert_eq!(
        r.unwrap_err(),
        WalletError::InvalidAmount("insufficient balance".into())
    );
    let mut req = e.req(Network::Mainnet, &e.other, USDC, "");
    req.max = true;
    let p = e.prepare(req).await.unwrap();
    assert_eq!(p.amount_raw, 2_500_000);
    // No balance at all.
    let r = e
        .prepare(e.req(Network::Mainnet, &e.other, PYUSD, "1"))
        .await;
    assert_eq!(
        r.unwrap_err(),
        WalletError::InvalidAmount("insufficient balance".into())
    );
}

#[tokio::test]
async fn insufficient_sol_for_fees_warns_and_blocks_confirm() {
    let e = env().await;
    e.fund_token(USDC, TokenProgram::Classic, 5_000_000);
    // Enough for the fee, not for the ATA rent.
    e.chain().sol.insert(e.from.clone(), 1_000_000);
    let p = e
        .prepare(e.req(Network::Mainnet, &e.other, USDC, "1"))
        .await
        .unwrap();
    assert!(p.warnings.contains(&SendWarning::InsufficientSolForFees));
    assert_eq!(p.ata_rent_lamports, 2_039_280);
    let r = e.confirm(Network::Mainnet, &p.preview_id, PASSWORD).await;
    assert_eq!(
        r.unwrap_err(),
        WalletError::InvalidAmount("insufficient SOL for fees".into())
    );
    assert!(e.fake.sent.lock().unwrap().is_empty());

    // Plenty of SOL: no warning.
    e.chain().sol.insert(e.from.clone(), SOL);
    let p = e
        .prepare(e.req(Network::Mainnet, &e.other, USDC, "1"))
        .await
        .unwrap();
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
}

// ------------------------------------------------------------------ confirm

#[tokio::test]
async fn confirm_signs_and_sends() {
    let e = env().await;
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    let msg_bytes = e.stored(&p.preview_id).message.serialize();
    let sig = e
        .confirm(Network::Devnet, &p.preview_id, PASSWORD)
        .await
        .unwrap();

    let sent = e.fake.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    let tx = unb64(&sent[0]);
    assert_eq!(tx[0], 1, "one signature");
    assert_eq!(
        &tx[65..],
        &msg_bytes[..],
        "signed exactly the previewed message"
    );
    let kp = derive_keypair(&phrase_to_seed(PHRASE), &DerivationScheme::Standard(0)).unwrap();
    let expected = kp.sign_message(&msg_bytes);
    assert_eq!(&tx[1..65], expected.as_ref());
    assert_eq!(sig, expected.to_string());

    // The preview is consumed.
    assert!(e.store.inner.lock().unwrap().is_empty());
    let r = e.confirm(Network::Devnet, &p.preview_id, PASSWORD).await;
    assert_eq!(r.unwrap_err(), WalletError::NotFound);

    assert_eq!(
        send_status(&e.rpc, &sig).await.unwrap(),
        TxStatus::Confirmed
    );
}

#[tokio::test]
async fn confirm_rejects_preview_from_other_network() {
    let e = env().await;
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    let r = e.confirm(Network::Mainnet, &p.preview_id, PASSWORD).await;
    assert_eq!(r.unwrap_err(), WalletError::NetworkMismatch);
    assert!(e.fake.sent.lock().unwrap().is_empty());
    assert_eq!(e.store.inner.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn confirm_rejects_wrong_password() {
    let e = env().await;
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    let r = e
        .confirm(Network::Devnet, &p.preview_id, "wrong password!")
        .await;
    assert_eq!(r.unwrap_err(), WalletError::WrongPassword);
    assert!(e.fake.sent.lock().unwrap().is_empty());
    // Still confirmable with the right password.
    e.confirm(Network::Devnet, &p.preview_id, PASSWORD)
        .await
        .unwrap();
    assert_eq!(e.fake.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn confirm_rejects_expired_preview() {
    let e = env().await;
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    e.chain().block_height = 1_151;
    let r = e.confirm(Network::Devnet, &p.preview_id, PASSWORD).await;
    assert_eq!(r.unwrap_err(), WalletError::NotFound);
    assert!(e.fake.sent.lock().unwrap().is_empty());
    assert!(e.store.inner.lock().unwrap().is_empty());
    assert_eq!(e.fake.count("sendTransaction"), 0);
}

#[tokio::test]
async fn confirm_unknown_preview_and_locked_session() {
    let e = env().await;
    let r = e.confirm(Network::Devnet, "nope", PASSWORD).await;
    assert_eq!(r.unwrap_err(), WalletError::NotFound);
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    e.session.lock().unwrap().lock();
    let r = e.confirm(Network::Devnet, &p.preview_id, PASSWORD).await;
    assert_eq!(r.unwrap_err(), WalletError::Locked);
    assert!(e.fake.sent.lock().unwrap().is_empty());
}

#[test]
fn unsigned_wire_format_is_placeholder_signature_plus_message() {
    let from = Pubkey::new_unique();
    let ix = instructions::sol_transfer(&from, &Pubkey::new_unique(), 5);
    let msg = Message::new_with_blockhash(&[ix], Some(&from), &solana_hash::Hash::default());
    let bytes = unb64(&encode_unsigned(&msg).unwrap());
    assert_eq!(bytes[0], 1);
    assert!(bytes[1..65].iter().all(|b| *b == 0));
    assert_eq!(&bytes[65..], &msg.serialize()[..]);
}

#[test]
fn futures_are_send() {
    fn assert_send<T: Send>(_: T) {}
    let rpc = RpcClient::new("http://localhost:1");
    let db = AppDb::open_in_memory().unwrap();
    let session = Mutex::new(Session::new(PathBuf::from("x"), Duration::from_secs(1)));
    let store = PreviewStore::new();
    let req = SendRequest {
        network: Network::Devnet,
        from: String::new(),
        to: String::new(),
        asset: "SOL".into(),
        amount: "1".into(),
        max: false,
    };
    assert_send(prepare_send(&rpc, &db, &session, &store, req));
    assert_send(confirm_send(
        &rpc,
        &session,
        &store,
        Network::Devnet,
        "id",
        "pw",
    ));
    assert_send(send_status(&rpc, "sig"));
}

/// Read-only live check (simulation only, nothing is signed or sent): the
/// mainnet ATA program size for PYUSD matches the 187-byte account created
/// in `tests/fixtures/pyusd_out_create_ata.json`, which also proves the
/// cluster accepts our wire format. The fee payer only needs to exist and be
/// funded because `sigVerify` is off.
#[tokio::test]
#[ignore]
async fn live_mainnet_token2022_ata_len() {
    if std::env::var("SOLWALLET_DEVNET_TESTS").as_deref() != Ok("1") {
        return;
    }
    let rpc = RpcClient::new(Network::Mainnet.default_rpc());
    let payer: Pubkey = "GJRs4FwHtemZ5ZE9x3FNvJ8TMwitKTh21yxdRPqn7npE"
        .parse()
        .unwrap();
    let (bh, _) = rpc.get_latest_blockhash().await.unwrap();
    let len = token2022_ata_len(&rpc, &payer, &PYUSD.parse().unwrap(), &bh)
        .await
        .unwrap();
    assert_eq!(len, 187);
}

/// Read-only live check: full SOL and token transfer messages (compute
/// budget, system transfer, CreateIdempotent, TransferChecked) simulate
/// successfully on mainnet from a funded wallet (`sigVerify` off; nothing
/// is signed or sent).
#[tokio::test]
#[ignore]
async fn live_mainnet_transfer_messages_simulate() {
    if std::env::var("SOLWALLET_DEVNET_TESTS").as_deref() != Ok("1") {
        return;
    }
    let rpc = RpcClient::new(Network::Mainnet.default_rpc());
    let payer: Pubkey = "GJRs4FwHtemZ5ZE9x3FNvJ8TMwitKTh21yxdRPqn7npE"
        .parse()
        .unwrap();
    let (bh, _) = rpc.get_latest_blockhash().await.unwrap();
    let ctx = Ctx {
        from: payer,
        blockhash: bh,
    };
    let to = Pubkey::new_unique();
    let sol = simulate_for_limit(&rpc, &[instructions::sol_transfer(&payer, &to, SOL)], &ctx)
        .await
        .unwrap();
    assert!(sol >= 1_000);
    for (mint, program) in [
        (USDC, TokenProgram::Classic),
        (PYUSD, TokenProgram::Token2022),
    ] {
        let mint: Pubkey = mint.parse().unwrap();
        let p = program.program_id();
        let body = [
            instructions::create_ata_idempotent(&payer, &to, &mint, &p),
            instructions::transfer_checked(
                &p,
                &associated_token_address(&payer, &mint, &p),
                &mint,
                &associated_token_address(&to, &mint, &p),
                &payer,
                1,
                6,
            ),
        ];
        let limit = simulate_for_limit(&rpc, &body, &ctx).await.unwrap();
        eprintln!("{program:?}: limit {limit}");
        assert!(limit > 1_000);
    }
}

// ------------------------------------------------------- hardening round

#[tokio::test]
async fn send_failure_carries_signature_and_retry_is_identical() {
    let e = env().await;
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    e.chain().send_failures = 1;
    let err = e
        .confirm(Network::Devnet, &p.preview_id, PASSWORD)
        .await
        .unwrap_err();
    let WalletError::SendFailed { signature, message } = err else {
        panic!("expected SendFailed, got {err:?}");
    };
    assert!(message.contains("Node is behind"), "{message}");
    // The signature is known even though submission failed.
    let msg_bytes = e.stored(&p.preview_id).message.serialize();
    let kp = derive_keypair(&phrase_to_seed(PHRASE), &DerivationScheme::Standard(0)).unwrap();
    assert_eq!(signature, kp.sign_message(&msg_bytes).to_string());
    // The preview survives, and retrying it sends byte-identical bytes.
    assert_eq!(e.store.inner.lock().unwrap().len(), 1);
    let sig = e
        .confirm(Network::Devnet, &p.preview_id, PASSWORD)
        .await
        .unwrap();
    assert_eq!(sig, signature);
    let attempts = e.fake.attempts.lock().unwrap().clone();
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        attempts[0], attempts[1],
        "retry must resend identical bytes"
    );
    assert!(e.store.inner.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rpc_signature_echo_is_advisory() {
    let e = env().await;
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    let msg_bytes = e.stored(&p.preview_id).message.serialize();
    e.chain().send_echo = Some("SomethingElse".into());
    let sig = e
        .confirm(Network::Devnet, &p.preview_id, PASSWORD)
        .await
        .unwrap();
    let kp = derive_keypair(&phrase_to_seed(PHRASE), &DerivationScheme::Standard(0)).unwrap();
    assert_eq!(sig, kp.sign_message(&msg_bytes).to_string());
    assert!(e.store.inner.lock().unwrap().is_empty());
}

#[tokio::test]
async fn foreign_account_at_ata_address_still_creates_ata() {
    let e = env().await;
    e.fund_token(USDC, TokenProgram::Classic, 5_000_000);
    // Prefunded system account sitting at the recipient's ATA address.
    let ata = ata_of(&e.other, USDC, TokenProgram::Classic);
    e.chain()
        .accounts
        .insert(ata, (instructions::SYSTEM_PROGRAM.to_string(), vec![]));
    let sims_before = e.fake.count("simulateTransaction");
    let p = e
        .prepare(e.req(Network::Mainnet, &e.other, USDC, "1"))
        .await
        .unwrap();
    let body = e.body(&p.preview_id);
    assert_eq!(body.len(), 2);
    assert_eq!(body[0].0, instructions::ASSOCIATED_TOKEN_PROGRAM);
    assert_eq!(body[1].0, TokenProgram::Classic.program_id());
    assert_eq!(p.ata_rent_lamports, 2_039_280);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    // Limit simulation + final simulation, as planned.
    assert_eq!(e.fake.count("simulateTransaction") - sims_before, 2);

    // An account with the wrong token program also counts as missing.
    let ata = ata_of(&e.other, PYUSD, TokenProgram::Token2022);
    e.fund_token(PYUSD, TokenProgram::Token2022, 5_000_000);
    e.chain()
        .accounts
        .insert(ata, (TOKEN.to_string(), vec![0; 165]));
    let p = e
        .prepare(e.req(Network::Mainnet, &e.other, PYUSD, "1"))
        .await
        .unwrap();
    assert_eq!(e.body(&p.preview_id).len(), 2);
    assert_eq!(p.ata_rent_lamports, rent(187));
}

#[tokio::test]
async fn concurrent_confirm_of_same_preview_is_rejected() {
    let e = env().await;
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        e.confirm(Network::Devnet, &p.preview_id, PASSWORD),
        e.confirm(Network::Devnet, &p.preview_id, PASSWORD),
    );
    assert!(a.is_ok(), "{a:?}");
    assert_eq!(b.unwrap_err(), WalletError::SendInProgress);
    assert_eq!(e.fake.attempts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn retryable_failures_release_the_claim() {
    let e = env().await;
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    assert_eq!(
        e.confirm(Network::Mainnet, &p.preview_id, PASSWORD)
            .await
            .unwrap_err(),
        WalletError::NetworkMismatch
    );
    assert_eq!(
        e.confirm(Network::Devnet, &p.preview_id, "bad password!")
            .await
            .unwrap_err(),
        WalletError::WrongPassword
    );
    e.chain().send_failures = 1;
    assert!(matches!(
        e.confirm(Network::Devnet, &p.preview_id, PASSWORD).await,
        Err(WalletError::SendFailed { .. })
    ));
    // Not stuck "in progress" after any of those.
    e.confirm(Network::Devnet, &p.preview_id, PASSWORD)
        .await
        .unwrap();
}

#[tokio::test]
async fn sol_send_respects_rent_exempt_minimum() {
    let e = env().await;
    // Leaves dust (< 890,880 lamports) behind.
    let r = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.99999"))
        .await;
    assert_eq!(
        r.unwrap_err(),
        WalletError::InvalidAmount("would leave less than the minimum balance".into())
    );
    // New recipient below the minimum.
    let r = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.0001"))
        .await;
    assert_eq!(
        r.unwrap_err(),
        WalletError::InvalidAmount("recipient needs at least 0.00089088 SOL to activate".into())
    );
    // An existing recipient can receive a small amount.
    e.chain().accounts.insert(
        e.other.clone(),
        (instructions::SYSTEM_PROGRAM.to_string(), vec![]),
    );
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.0001"))
        .await
        .unwrap();
    assert_eq!(p.amount_raw, 100_000);
    // Max (remaining = 0) stays allowed.
    let mut req = e.req(Network::Devnet, &e.other, "SOL", "");
    req.max = true;
    let p = e.prepare(req).await.unwrap();
    assert_eq!(p.amount_raw + p.fee_lamports, SOL);
}

#[tokio::test]
async fn signer_mismatch_is_distinct_and_sends_nothing() {
    let e = env().await;
    let p = e
        .prepare(e.req(Network::Devnet, &e.other, "SOL", "0.1"))
        .await
        .unwrap();
    e.store
        .inner
        .lock()
        .unwrap()
        .get_mut(&p.preview_id)
        .unwrap()
        .scheme = DerivationScheme::Standard(1);
    let r = e.confirm(Network::Devnet, &p.preview_id, PASSWORD).await;
    assert_eq!(r.unwrap_err(), WalletError::SignerMismatch);
    assert!(e.fake.attempts.lock().unwrap().is_empty());
}

/// Review focus 4: a key-wallet account signs with the imported key; the
/// signer check still applies.
#[tokio::test]
async fn send_from_imported_key_wallet_signs_with_that_key() {
    let e = env().await;
    let kp = solana_keypair::Keypair::new_from_array([77u8; 32]);
    let (wallet_id, from) = e
        .session
        .lock()
        .unwrap()
        .import_private_key(&kp.to_base58_string())
        .unwrap();
    assert_eq!(from, kp.pubkey().to_string());
    e.db.upsert_wallet(&wallet_id, "Imported", 0).unwrap();
    e.db.insert_account(&AccountRow {
        address: from.clone(),
        wallet_id,
        scheme: DerivationScheme::ImportedKey,
        name: "Imported".into(),
        hidden: false,
    })
    .unwrap();
    e.chain().sol.insert(from.clone(), SOL);

    let mut req = e.req(Network::Devnet, &e.other, "SOL", "0.1");
    req.from = from.clone();
    let p = e.prepare(req).await.unwrap();
    assert_eq!(p.from, from);
    let msg_bytes = e.stored(&p.preview_id).message.serialize();
    let sig = e
        .confirm(Network::Devnet, &p.preview_id, PASSWORD)
        .await
        .unwrap();
    let sent = e.fake.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    let tx = unb64(&sent[0]);
    assert_eq!(&tx[65..], &msg_bytes[..]);
    let expected = kp.sign_message(&msg_bytes);
    assert_eq!(&tx[1..65], expected.as_ref());
    assert_eq!(sig, expected.to_string());

    // A stored preview whose scheme no longer fits the wallet kind is refused
    // before anything is signed or sent.
    let mut req = e.req(Network::Devnet, &e.other, "SOL", "0.1");
    req.from = from.clone();
    let p = e.prepare(req).await.unwrap();
    e.store
        .inner
        .lock()
        .unwrap()
        .get_mut(&p.preview_id)
        .unwrap()
        .scheme = DerivationScheme::Standard(0);
    let r = e.confirm(Network::Devnet, &p.preview_id, PASSWORD).await;
    assert!(matches!(r, Err(WalletError::InvalidInput(_))), "{r:?}");
    assert_eq!(e.fake.sent.lock().unwrap().len(), 1);

    // Signer check: preview's `from` differs from the key's address.
    let mut req = e.req(Network::Devnet, &e.other, "SOL", "0.1");
    req.from = from;
    let p = e.prepare(req).await.unwrap();
    e.store
        .inner
        .lock()
        .unwrap()
        .get_mut(&p.preview_id)
        .unwrap()
        .from = e.from.parse().unwrap();
    let r = e.confirm(Network::Devnet, &p.preview_id, PASSWORD).await;
    assert_eq!(r.unwrap_err(), WalletError::SignerMismatch);
    assert_eq!(e.fake.sent.lock().unwrap().len(), 1);
}

#[test]
fn format_sol_trims_zeros() {
    assert_eq!(format_sol(890_880), "0.00089088");
    assert_eq!(format_sol(1_000_000_000), "1");
    assert_eq!(format_sol(1_500_000_000), "1.5");
    assert_eq!(format_sol(1), "0.000000001");
}
