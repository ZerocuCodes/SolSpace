//! Swaps via Jupiter's free lite API (no platform fee). Mainnet only.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use solana_keypair::{Keypair, Signer};
use solana_pubkey::Pubkey;

use crate::db::AppDb;
use crate::derivation::DerivationScheme;
use crate::network::{Network, SOL_ASSET};
use crate::rpc::RpcClient;
use crate::send::{parse_amount, BASE_FEE_LAMPORTS};
use crate::session::Session;
use crate::tokens::{lookup, TokenInfo};
use crate::WalletError;

type Result<T> = std::result::Result<T, WalletError>;

const JUPITER: &str = "https://lite-api.jup.ag/swap/v1";
const WSOL_MINT: &str = "So11111111111111111111111111111111111111112";
// fees + rent for a new token account
pub const SOL_RESERVE_LAMPORTS: u64 = 6_000_000;
const MAX_PRIORITY_LAMPORTS: u64 = 100_000;
pub const DEFAULT_SLIPPAGE_BPS: u16 = 50;
const MAX_SLIPPAGE_BPS: u16 = 500;
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const PREVIEW_TTL: Duration = Duration::from_secs(5 * 60);
const MS_PER_BLOCK: u64 = 400;

fn bad_amount(msg: &str) -> WalletError {
    WalletError::InvalidAmount(msg.to_string())
}

fn jup_err(msg: impl std::fmt::Display) -> WalletError {
    WalletError::Rpc(format!("swap service: {msg}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwapRequest {
    pub network: Network,
    pub from: String,
    pub input_asset: String,
    pub output_asset: String,
    pub amount: String,
    pub max: bool,
    pub slippage_bps: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwapPreview {
    pub preview_id: String,
    pub network: Network,
    pub from: String,
    pub input_asset: String,
    pub input_symbol: String,
    pub input_decimals: u8,
    #[serde(with = "crate::serde_util::u64_str")]
    pub in_amount_raw: u64,
    pub output_asset: String,
    pub output_symbol: String,
    pub output_decimals: u8,
    #[serde(with = "crate::serde_util::u64_str")]
    pub out_amount_raw: u64,
    // worst case after slippage
    #[serde(with = "crate::serde_util::u64_str")]
    pub min_out_raw: u64,
    pub slippage_bps: u16,
    pub price_impact_pct: f64,
    pub route: Vec<String>,
    #[serde(with = "crate::serde_util::u64_str")]
    pub fee_lamports: u64,
    pub expires_at: i64,
}

#[derive(Clone)]
struct PreparedSwap {
    preview: SwapPreview,
    tx: Vec<u8>,
    from: Pubkey,
    wallet_id: String,
    scheme: DerivationScheme,
    last_valid_height: u64,
    in_flight: bool,
    created: Instant,
}

#[derive(Default)]
pub struct SwapStore {
    inner: Mutex<HashMap<String, PreparedSwap>>,
}

impl SwapStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn map(&self) -> MutexGuard<'_, HashMap<String, PreparedSwap>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn insert(&self, prepared: PreparedSwap) {
        let mut map = self.map();
        map.retain(|_, v| v.in_flight || v.created.elapsed() < PREVIEW_TTL);
        map.insert(prepared.preview.preview_id.clone(), prepared);
    }

    fn claim(&self, id: &str) -> Result<Claim<'_>> {
        let mut map = self.map();
        let prepared = map.get_mut(id).ok_or(WalletError::NotFound)?;
        if prepared.in_flight {
            return Err(WalletError::SendInProgress);
        }
        prepared.in_flight = true;
        Ok(Claim {
            store: self,
            prepared: prepared.clone(),
            consumed: false,
        })
    }
}

// dropping without consume() frees the preview for a retry
struct Claim<'a> {
    store: &'a SwapStore,
    prepared: PreparedSwap,
    consumed: bool,
}

impl Claim<'_> {
    fn consume(mut self) {
        self.store.map().remove(&self.prepared.preview.preview_id);
        self.consumed = true;
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if self.consumed {
            return;
        }
        if let Some(prepared) = self.store.map().get_mut(&self.prepared.preview.preview_id) {
            prepared.in_flight = false;
        }
    }
}

// ---- tx bytes

fn read_compact_u16(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0usize;
    for i in 0..3 {
        let byte = *bytes.get(i)?;
        value |= usize::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((value, i + 1));
        }
    }
    None
}

struct TxParts {
    sigs_at: usize,
    sig_count: usize,
    msg_at: usize,
    required_sigs: u8,
    fee_payer: Pubkey,
}

fn tx_parts(tx: &[u8]) -> Result<TxParts> {
    let bad = || jup_err("unexpected transaction");
    let (sig_count, sig_len) = read_compact_u16(tx).ok_or_else(bad)?;
    let msg_at = sig_len + sig_count * 64;
    let msg = tx.get(msg_at..).ok_or_else(bad)?;
    // v0 messages start with 0x80, legacy goes straight into the header
    let mut header_at = 0;
    if msg.first().ok_or_else(bad)? & 0x80 != 0 {
        header_at = 1;
    }
    let header = msg.get(header_at..header_at + 3).ok_or_else(bad)?;
    let (key_count, key_len) = read_compact_u16(&msg[header_at + 3..]).ok_or_else(bad)?;
    if key_count == 0 {
        return Err(bad());
    }
    let keys_at = header_at + 3 + key_len;
    let payer: [u8; 32] = msg
        .get(keys_at..keys_at + 32)
        .ok_or_else(bad)?
        .try_into()
        .map_err(|_| bad())?;
    Ok(TxParts {
        sigs_at: sig_len,
        sig_count,
        msg_at,
        required_sigs: header[0],
        fee_payer: Pubkey::new_from_array(payer),
    })
}

fn sign_tx(keypair: &Keypair, tx: &mut [u8], expected: &Pubkey) -> Result<String> {
    let parts = tx_parts(tx)?;
    if keypair.pubkey() != *expected {
        return Err(WalletError::SignerMismatch);
    }
    if parts.fee_payer != *expected {
        return Err(WalletError::SignerMismatch);
    }
    let sig = keypair.sign_message(&tx[parts.msg_at..]);
    let sig_bytes: &[u8] = sig.as_ref();
    tx[parts.sigs_at..parts.sigs_at + 64].copy_from_slice(sig_bytes);
    Ok(sig.to_string())
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

// ---- assets

#[derive(Clone, Copy)]
enum Asset {
    Sol,
    Token(&'static TokenInfo),
}

impl Asset {
    fn resolve(network: Network, id: &str) -> Result<Self> {
        if id == SOL_ASSET {
            return Ok(Asset::Sol);
        }
        match lookup(network, id) {
            Some(token) => Ok(Asset::Token(token)),
            None => Err(bad_amount("unsupported asset")),
        }
    }
    fn mint(&self) -> &'static str {
        match self {
            Asset::Sol => WSOL_MINT,
            Asset::Token(t) => t.mint,
        }
    }
    fn symbol(&self) -> &'static str {
        match self {
            Asset::Sol => SOL_ASSET,
            Asset::Token(t) => t.symbol,
        }
    }
    fn decimals(&self) -> u8 {
        match self {
            Asset::Sol => 9,
            Asset::Token(t) => t.decimals,
        }
    }
}

async fn spendable(rpc: &RpcClient, owner: &Pubkey, asset: Asset) -> Result<u64> {
    let owner = owner.to_string();
    match asset {
        Asset::Sol => {
            let balance = rpc.get_balance(&owner).await?;
            Ok(balance.saturating_sub(SOL_RESERVE_LAMPORTS))
        }
        Asset::Token(token) => {
            let accounts = rpc
                .get_token_accounts_by_owner(&owner, token.program)
                .await?;
            let mut total = 0u64;
            for acct in accounts {
                if acct.mint == token.mint {
                    total += acct.amount;
                }
            }
            Ok(total)
        }
    }
}

// ---- jupiter

async fn jup_json(resp: reqwest::Response) -> Result<Value> {
    let status = resp.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(WalletError::RateLimited);
    }
    let body: Value = resp.json().await.map_err(|_| jup_err("bad response"))?;
    if status.is_success() {
        return Ok(body);
    }
    let code = body["errorCode"].as_str().unwrap_or("");
    if code == "COULD_NOT_FIND_ANY_ROUTE" {
        return Err(bad_amount("no swap route found for this pair and amount"));
    }
    let msg: String = body["error"]
        .as_str()
        .unwrap_or("request failed")
        .chars()
        .take(200)
        .collect();
    Err(jup_err(msg))
}

// jupiter sends amounts as strings
fn amount_field(quote: &Value, key: &str) -> Result<u64> {
    quote[key]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| jup_err(format!("missing {key}")))
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub async fn prepare_swap(
    rpc: &RpcClient,
    app_db: &AppDb,
    session: &Mutex<Session>,
    store: &SwapStore,
    req: SwapRequest,
) -> Result<SwapPreview> {
    if req.network != Network::Mainnet {
        return Err(WalletError::NetworkMismatch);
    }
    if !session
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_unlocked()
    {
        return Err(WalletError::Locked);
    }
    let account = app_db
        .list_accounts()?
        .into_iter()
        .find(|a| a.address == req.from)
        .ok_or(WalletError::NotFound)?;
    let from: Pubkey = account
        .address
        .parse()
        .map_err(|_| WalletError::InvalidAddress)?;
    let input = Asset::resolve(req.network, &req.input_asset)?;
    let output = Asset::resolve(req.network, &req.output_asset)?;
    if input.mint() == output.mint() {
        return Err(bad_amount("choose two different assets"));
    }
    let slippage = req.slippage_bps.unwrap_or(DEFAULT_SLIPPAGE_BPS);
    if slippage == 0 || slippage > MAX_SLIPPAGE_BPS {
        return Err(WalletError::InvalidInput(
            "slippage must be 0.01%-5%".into(),
        ));
    }

    let available = spendable(rpc, &from, input).await?;
    let amount = if req.max {
        available
    } else {
        parse_amount(&req.amount, input.decimals())?
    };
    if amount == 0 || amount > available {
        if let Asset::Sol = input {
            return Err(bad_amount(
                "insufficient balance (about 0.006 SOL is kept for fees)",
            ));
        }
        return Err(bad_amount("insufficient balance"));
    }

    let http = reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .build()
        .expect("reqwest client with rustls builds");
    let unreachable = |_| jup_err("could not reach the swap service");

    let quote = jup_json(
        http.get(format!("{JUPITER}/quote"))
            .query(&[
                ("inputMint", input.mint()),
                ("outputMint", output.mint()),
                ("amount", &amount.to_string()),
                ("slippageBps", &slippage.to_string()),
                ("restrictIntermediateTokens", "true"),
            ])
            .send()
            .await
            .map_err(unreachable)?,
    )
    .await?;
    let out_amount = amount_field(&quote, "outAmount")?;
    let min_out = amount_field(&quote, "otherAmountThreshold")?;
    // comes back as a fraction ("0.0012" = 0.12%)
    let impact = quote["priceImpactPct"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0)
        * 100.0;
    let mut route: Vec<String> = Vec::new();
    for step in quote["routePlan"].as_array().into_iter().flatten() {
        let Some(label) = step["swapInfo"]["label"].as_str() else {
            continue;
        };
        if !route.iter().any(|r| r == label) {
            route.push(label.to_string());
        }
    }

    let built = jup_json(
        http.post(format!("{JUPITER}/swap"))
            .json(&json!({
                "quoteResponse": quote,
                "userPublicKey": from.to_string(),
                "wrapAndUnwrapSol": true,
                "dynamicComputeUnitLimit": true,
                "prioritizationFeeLamports": {
                    "priorityLevelWithMaxLamports": {
                        "maxLamports": MAX_PRIORITY_LAMPORTS,
                        "priorityLevel": "medium"
                    }
                }
            }))
            .send()
            .await
            .map_err(unreachable)?,
    )
    .await?;
    let tx = built["swapTransaction"]
        .as_str()
        .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
        .ok_or_else(|| jup_err("missing transaction"))?;
    let last_valid_height = built["lastValidBlockHeight"]
        .as_u64()
        .ok_or_else(|| jup_err("missing lastValidBlockHeight"))?;
    let priority = built["prioritizationFeeLamports"].as_u64().unwrap_or(0);

    // never sign something another key also signs or pays for
    let parts = tx_parts(&tx)?;
    if parts.fee_payer != from {
        return Err(jup_err("unexpected fee payer"));
    }
    if parts.required_sigs != 1 || parts.sig_count != 1 {
        return Err(jup_err("unexpected signers"));
    }

    let sim = rpc.simulate_transaction(&b64(&tx)).await?;
    if let Some(err) = &sim.err {
        let line = sim
            .logs
            .iter()
            .find(|l| l.contains("Error") || l.contains("insufficient"))
            .cloned()
            .unwrap_or_else(|| err.clone());
        return Err(WalletError::SimulationFailed(line));
    }

    let height = rpc.get_block_height().await?;
    let secs = last_valid_height.saturating_sub(height) * MS_PER_BLOCK / 1000;
    let preview = SwapPreview {
        preview_id: uuid::Uuid::new_v4().to_string(),
        network: req.network,
        from: account.address.clone(),
        input_asset: req.input_asset.clone(),
        input_symbol: input.symbol().to_string(),
        input_decimals: input.decimals(),
        in_amount_raw: amount,
        output_asset: req.output_asset.clone(),
        output_symbol: output.symbol().to_string(),
        output_decimals: output.decimals(),
        out_amount_raw: out_amount,
        min_out_raw: min_out,
        slippage_bps: slippage,
        price_impact_pct: impact,
        route,
        fee_lamports: BASE_FEE_LAMPORTS + priority,
        expires_at: unix_now().saturating_add(i64::try_from(secs).unwrap_or(i64::MAX)),
    };
    store.insert(PreparedSwap {
        preview: preview.clone(),
        tx,
        from,
        wallet_id: account.wallet_id,
        scheme: account.scheme,
        last_valid_height,
        in_flight: false,
        created: Instant::now(),
    });
    Ok(preview)
}

// same contract as send::confirm_send: on SendFailed retry this id or poll the sig
pub async fn confirm_swap(
    rpc: &RpcClient,
    session: &Mutex<Session>,
    store: &SwapStore,
    current_network: Network,
    preview_id: &str,
    secret: &str,
) -> Result<String> {
    let claim = store.claim(preview_id)?;
    let prepared = claim.prepared.clone();
    if prepared.preview.network != current_network {
        return Err(WalletError::NetworkMismatch);
    }
    if rpc.get_block_height().await? > prepared.last_valid_height {
        claim.consume();
        return Err(WalletError::NotFound);
    }
    let (tx_b64, sig) = {
        let mut guard = session.lock().unwrap_or_else(|e| e.into_inner());
        guard.verify_send_auth(secret)?;
        let mut tmp = prepared.tx.clone();
        let sig = guard.with_keypair(&prepared.wallet_id, &prepared.scheme, |keypair| {
            sign_tx(keypair, &mut tmp, &prepared.from)
        })??;
        (b64(&tmp), sig)
    };
    match rpc.send_transaction(&tx_b64).await {
        Ok(_) => {
            claim.consume();
            Ok(sig)
        }
        Err(e) => Err(WalletError::SendFailed {
            signature: sig,
            message: e.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // v0: 1 empty sig, header [1,0,1], payer + 1 key, blockhash, no ixs/lookups
    fn sample(payer: &Pubkey) -> Vec<u8> {
        let mut tx = vec![1u8];
        tx.extend([0u8; 64]);
        tx.push(0x80);
        tx.extend([1, 0, 1]);
        tx.push(2);
        tx.extend(payer.to_bytes());
        tx.extend([7u8; 32]);
        tx.extend([9u8; 32]);
        tx.extend([0, 0]);
        tx
    }

    #[test]
    fn compact_u16() {
        assert_eq!(read_compact_u16(&[0x05]), Some((5, 1)));
        assert_eq!(read_compact_u16(&[0x80, 0x01]), Some((128, 2)));
        assert_eq!(read_compact_u16(&[0xff, 0xff, 0x03]), Some((0xffff, 3)));
        assert_eq!(read_compact_u16(&[0x80]), None);
    }

    #[test]
    fn reads_fee_payer() {
        let keypair = Keypair::new();
        let parts = tx_parts(&sample(&keypair.pubkey())).unwrap();
        assert_eq!(parts.sig_count, 1);
        assert_eq!(parts.msg_at, 65);
        assert_eq!(parts.required_sigs, 1);
        assert_eq!(parts.fee_payer, keypair.pubkey());
    }

    #[test]
    fn signs_in_place() {
        let keypair = Keypair::new();
        let mut tx = sample(&keypair.pubkey());
        let sig = sign_tx(&keypair, &mut tx, &keypair.pubkey()).unwrap();
        let expected = keypair.sign_message(&tx[65..]);
        assert_eq!(sig, expected.to_string());
        assert_eq!(&tx[1..65], expected.as_ref());
    }

    #[test]
    fn refuses_other_fee_payer() {
        let keypair = Keypair::new();
        let other = Keypair::new();
        let mut tx = sample(&other.pubkey());
        assert_eq!(
            sign_tx(&keypair, &mut tx, &keypair.pubkey()),
            Err(WalletError::SignerMismatch)
        );
    }

    #[test]
    fn truncated_tx_errors() {
        assert!(tx_parts(&[1, 0, 0]).is_err());
    }
}
