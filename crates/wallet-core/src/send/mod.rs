//! Sending SOL and registry tokens.
//!
//! [`prepare_send`] validates the request, builds an unsigned legacy message
//! (fee payer = sender), simulates it and keeps it in a [`PreviewStore`];
//! the UI shows the returned [`SendPreview`]. [`confirm_send`] re-checks the
//! password, signs exactly the stored message and submits it.
//!
//! Signing happens only inside [`Session::with_keypair`] (derived from the
//! seed for phrase wallets, the stored key for private-key wallets); the
//! keypair never outlives that closure. Nothing here logs.

pub mod instructions;
mod store;

use store::PreparedSend;
pub use store::PreviewStore;

use std::sync::{Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use solana_hash::Hash;
use solana_instruction::Instruction;
use solana_keypair::{Keypair, Signer};
use solana_message::Message;
use solana_pubkey::Pubkey;
use solana_transaction::Transaction;

use crate::db::AppDb;
use crate::network::{Network, SOL_ASSET};
use crate::rpc::{RpcClient, SimResult, TxStatus};
use crate::session::Session;
use crate::tokens::{lookup, TokenInfo, TokenProgram};
use crate::WalletError;

use instructions as ix;

type Result<T> = std::result::Result<T, WalletError>;

/// Lamports per signature.
pub const BASE_FEE_LAMPORTS: u64 = 5_000;
const SOL_DECIMALS: u8 = 9;
const MIN_CU_LIMIT: u32 = 1_000;
const MAX_CU_LIMIT: u32 = 1_400_000;
/// Used when simulation reports no units, or is skipped.
const FALLBACK_CU_LIMIT: u32 = 200_000;
const DEFAULT_CU_PRICE: u64 = 1_000;
const MAX_CU_PRICE: u64 = 100_000;
/// Classic SPL token account size.
const TOKEN_ACCOUNT_LEN: usize = 165;
const MINT_LEN: usize = 82;
/// Token-2022 accounts with extensions store the account type at this offset.
const ACCOUNT_TYPE_OFFSET: usize = 165;
const ACCOUNT_TYPE_MINT: u8 = 1;
const ACCOUNT_TYPE_ACCOUNT: u8 = 2;
/// Approximate slot time, for the preview's expiry estimate.
const MS_PER_BLOCK: u64 = 400;

const ERR_INSUFFICIENT: &str = "insufficient balance";
const ERR_SOL_FOR_FEES: &str = "insufficient SOL for fees";
const ERR_UNSUPPORTED_ASSET: &str = "unsupported asset";
const ERR_DUST: &str = "would leave less than the minimum balance";
const ERR_TRANSFER_FEE: &str =
    "this token currently charges a transfer fee, which this wallet does not support yet";

fn invalid(msg: &str) -> WalletError {
    WalletError::InvalidAmount(msg.to_string())
}

/// Parses a plain decimal amount (`"1"`, `"1.5"`, `".25"`) into base units.
/// Rejects signs, exponents, separators, more than `decimals` fraction
/// digits, zero, and values that do not fit in a u64.
pub fn parse_amount(input: &str, decimals: u8) -> Result<u64> {
    let s = input.trim();
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    if (int.is_empty() && frac.is_empty()) || !digits(int) || !digits(frac) {
        return Err(invalid("not a valid number"));
    }
    if frac.len() > usize::from(decimals) {
        return Err(invalid("too many decimal places"));
    }
    let too_large = || invalid("amount too large");
    let scale = 10u64
        .checked_pow(u32::from(decimals))
        .ok_or_else(too_large)?;
    let int_part = int
        .trim_start_matches('0')
        .parse::<u64>()
        .or_else(|e| match e.kind() {
            std::num::IntErrorKind::Empty => Ok(0),
            _ => Err(too_large()),
        })?;
    let mut frac_part = 0u64;
    for (i, b) in frac.bytes().enumerate() {
        let place = 10u64.pow(u32::from(decimals) - 1 - i as u32);
        frac_part += u64::from(b - b'0') * place;
    }
    let total = int_part
        .checked_mul(scale)
        .and_then(|v| v.checked_add(frac_part))
        .ok_or_else(too_large)?;
    if total == 0 {
        return Err(invalid("amount must be greater than zero"));
    }
    Ok(total)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendRequest {
    pub network: Network,
    pub from: String,
    pub to: String,
    /// "SOL" or a registry mint address.
    pub asset: String,
    /// Ignored when `max` is set.
    pub amount: String,
    pub max: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendWarning {
    OffCurveRecipient,
    RecipientIsTokenAccount,
    RecipientIsMint,
    SendingToSelf,
    /// The sender's SOL cannot cover the fee plus the recipient account
    /// rent. Such a preview cannot be confirmed.
    InsufficientSolForFees,
    /// Max SOL left the rent-exempt minimum behind because the sender holds
    /// token accounts (they need SOL for fees to stay usable).
    KeepsRentReserve,
}

/// Serialized camelCase; lamport/base-unit amounts are decimal strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendPreview {
    pub preview_id: String,
    pub network: Network,
    pub from: String,
    pub to: String,
    pub asset: String,
    pub symbol: String,
    #[serde(with = "crate::serde_util::u64_str")]
    pub amount_raw: u64,
    pub decimals: u8,
    #[serde(with = "crate::serde_util::u64_str")]
    pub fee_lamports: u64,
    /// 0 if the recipient's token account already exists (and for SOL).
    #[serde(with = "crate::serde_util::u64_str")]
    pub ata_rent_lamports: u64,
    pub warnings: Vec<SendWarning>,
    /// Estimated unix time (seconds) at which the blockhash expires.
    pub expires_at: i64,
}

fn lock_session(s: &Mutex<Session>) -> MutexGuard<'_, Session> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

fn parse_address(s: &str) -> Result<Pubkey> {
    s.trim().parse().map_err(|_| WalletError::InvalidAddress)
}

/// `s` (trimmed) as a canonical base58 address; `InvalidAddress` if it is
/// not a 32-byte public key.
pub fn canonical_address(s: &str) -> Result<String> {
    parse_address(s).map(|p| p.to_string())
}

#[derive(Clone, Copy)]
enum Asset {
    Sol,
    Token(&'static TokenInfo),
}

fn resolve_asset(network: Network, asset: &str) -> Result<Asset> {
    if asset == SOL_ASSET {
        return Ok(Asset::Sol);
    }
    lookup(network, asset)
        .map(Asset::Token)
        .ok_or_else(|| invalid(ERR_UNSUPPORTED_ASSET))
}

/// Median of the nonzero recent fees, clamped to 1..=100,000 micro-lamports;
/// 1,000 when there are none.
fn priority_price(fees: &[u64]) -> u64 {
    let mut nz: Vec<u64> = fees.iter().copied().filter(|f| *f > 0).collect();
    if nz.is_empty() {
        return DEFAULT_CU_PRICE;
    }
    nz.sort_unstable();
    nz[nz.len() / 2].clamp(1, MAX_CU_PRICE)
}

/// Simulated units + 20%, at least 1,000, at most 1.4M.
fn cu_limit(units: Option<u64>) -> u32 {
    match units {
        None => FALLBACK_CU_LIMIT,
        Some(u) => {
            let padded = u.saturating_mul(6).div_ceil(5);
            padded.clamp(u64::from(MIN_CU_LIMIT), u64::from(MAX_CU_LIMIT)) as u32
        }
    }
}

/// Priority fee in lamports (rounded up).
fn priority_fee(limit: u32, price: u64) -> u64 {
    let micro = u128::from(limit) * u128::from(price);
    micro.div_ceil(1_000_000) as u64
}

fn build_message(
    limit: u32,
    price: u64,
    body: &[Instruction],
    payer: &Pubkey,
    blockhash: &Hash,
) -> Message {
    let mut ixs: Vec<Instruction> = ix::compute_budget(limit, price).into();
    ixs.extend_from_slice(body);
    Message::new_with_blockhash(&ixs, Some(payer), blockhash)
}

fn total_fee(msg: &Message, limit: u32, price: u64) -> u64 {
    BASE_FEE_LAMPORTS * u64::from(msg.header.num_required_signatures) + priority_fee(limit, price)
}

fn encode_tx(tx: &Transaction) -> Result<String> {
    let bytes = wincode::serialize(tx)
        .map_err(|_| WalletError::Rpc("failed to encode transaction".into()))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// The message with all-zero placeholder signatures (for simulation with
/// `sigVerify: false`).
fn encode_unsigned(msg: &Message) -> Result<String> {
    encode_tx(&Transaction::new_unsigned(msg.clone()))
}

/// First program-error log line, else the error itself.
fn sim_error(sim: &SimResult, err: &str) -> WalletError {
    let line = sim
        .logs
        .iter()
        .find(|l| l.contains("Program log: Error"))
        .or_else(|| sim.logs.iter().find(|l| l.contains("failed")));
    WalletError::SimulationFailed(line.cloned().unwrap_or_else(|| err.to_string()))
}

async fn simulate(rpc: &RpcClient, msg: &Message) -> Result<SimResult> {
    let sim = rpc.simulate_transaction(&encode_unsigned(msg)?).await?;
    match &sim.err {
        Some(err) => Err(sim_error(&sim, err)),
        None => Ok(sim),
    }
}

/// Simulates the message and returns its padded compute-unit limit.
async fn simulate_for_limit(rpc: &RpcClient, body: &[Instruction], ctx: &Ctx) -> Result<u32> {
    let msg = build_message(MAX_CU_LIMIT, 0, body, &ctx.from, &ctx.blockhash);
    Ok(cu_limit(simulate(rpc, &msg).await?.units_consumed))
}

/// Size the ATA program will allocate for a Token-2022 account of `mint`
/// (depends on the mint's extensions), via a simulated `GetAccountDataSize`.
async fn token2022_ata_len(
    rpc: &RpcClient,
    payer: &Pubkey,
    mint: &Pubkey,
    bh: &Hash,
) -> Result<usize> {
    let program = TokenProgram::Token2022.program_id();
    let msg =
        Message::new_with_blockhash(&[ix::get_ata_data_size(&program, mint)], Some(payer), bh);
    let sim = simulate(rpc, &msg).await?;
    let bad = || WalletError::Rpc("unexpected response: account data size".into());
    let (pid, data) = sim.return_data.ok_or_else(bad)?;
    if pid != program.to_string() {
        return Err(bad());
    }
    let arr: [u8; 8] = data.as_slice().try_into().map_err(|_| bad())?;
    usize::try_from(u64::from_le_bytes(arr)).map_err(|_| bad())
}

async fn recipient_warnings(
    rpc: &RpcClient,
    from: &Pubkey,
    to: &Pubkey,
) -> Result<(Vec<SendWarning>, bool)> {
    let mut w = Vec::new();
    let account = rpc.get_account_data(&to.to_string()).await?;
    let exists = account.is_some();
    if !to.is_on_curve() {
        w.push(SendWarning::OffCurveRecipient);
    }
    if to == from {
        w.push(SendWarning::SendingToSelf);
    }
    if let Some((owner, data)) = account {
        let classic = TokenProgram::Classic.program_id().to_string();
        let t22 = TokenProgram::Token2022.program_id().to_string();
        if owner == classic || owner == t22 {
            let kind = match data.len() {
                MINT_LEN => Some(SendWarning::RecipientIsMint),
                TOKEN_ACCOUNT_LEN => Some(SendWarning::RecipientIsTokenAccount),
                n if n > ACCOUNT_TYPE_OFFSET => match data[ACCOUNT_TYPE_OFFSET] {
                    ACCOUNT_TYPE_MINT => Some(SendWarning::RecipientIsMint),
                    ACCOUNT_TYPE_ACCOUNT => Some(SendWarning::RecipientIsTokenAccount),
                    _ => None,
                },
                _ => None,
            };
            w.extend(kind);
        }
    }
    Ok((w, exists))
}

/// Shared state for building one send.
struct Ctx {
    from: Pubkey,
    blockhash: Hash,
}

/// The asset-specific result of planning.
struct Plan {
    message: Message,
    amount: u64,
    fee: u64,
    ata_rent: u64,
    blocked: bool,
    warnings: Vec<SendWarning>,
}

/// True if `owner` has any token account (either program, any mint, any
/// balance).
async fn has_token_accounts(rpc: &RpcClient, owner: &Pubkey) -> Result<bool> {
    let owner = owner.to_string();
    for program in [TokenProgram::Classic, TokenProgram::Token2022] {
        if !rpc
            .get_token_accounts_by_owner(&owner, program)
            .await?
            .is_empty()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The transfer fee (basis points) a Token-2022 mint charges in the current
/// epoch: 0 without a `transferFeeConfig` extension. The newer fee applies
/// from its epoch on, the older one before. An unreadable mint or config is
/// an error (never assumed fee-free).
async fn token2022_transfer_fee_bps(rpc: &RpcClient, mint: &Pubkey) -> Result<u64> {
    let bad = || WalletError::Rpc("unexpected response: mint".into());
    let account = rpc
        .get_account_json_parsed(&mint.to_string())
        .await?
        .ok_or_else(bad)?;
    let info = &account["data"]["parsed"]["info"];
    if !info.is_object() {
        return Err(bad());
    }
    let Some(config) = info["extensions"].as_array().and_then(|exts| {
        exts.iter()
            .find(|e| e["extension"].as_str() == Some("transferFeeConfig"))
    }) else {
        return Ok(0);
    };
    let state = &config["state"];
    let newer = &state["newerTransferFee"];
    let newer_from = newer["epoch"].as_u64().ok_or_else(bad)?;
    let fee = if rpc.get_epoch().await? >= newer_from {
        newer
    } else {
        &state["olderTransferFee"]
    };
    fee["transferFeeBasisPoints"].as_u64().ok_or_else(bad)
}

async fn plan_sol(
    rpc: &RpcClient,
    ctx: &Ctx,
    to: &Pubkey,
    requested: Option<u64>,
    price: u64,
    recipient_exists: bool,
) -> Result<Plan> {
    let balance = rpc.get_balance(&ctx.from.to_string()).await?;
    let rent_min = rpc.get_minimum_balance_for_rent_exemption(0).await?;
    // Max must not drain a sender holding token accounts: they would be
    // left without SOL for fees. Keep the rent-exempt minimum.
    let reserve =
        if requested.is_none() && *to != ctx.from && has_token_accounts(rpc, &ctx.from).await? {
            rent_min
        } else {
            0
        };
    let insufficient = || invalid(ERR_INSUFFICIENT);
    // The runtime rejects leaving either account between 0 and the
    // rent-exempt minimum; say so before simulation does it cryptically.
    // Callers have already checked `amount + fee <= balance`.
    let check_rent = |amount: u64, fee: u64| -> Result<()> {
        let remaining = if *to == ctx.from {
            balance - fee
        } else {
            balance - amount - fee
        };
        if remaining > 0 && remaining < rent_min {
            return Err(invalid(ERR_DUST));
        }
        if !recipient_exists && amount < rent_min {
            return Err(WalletError::InvalidAmount(format!(
                "recipient needs at least {} SOL to activate",
                format_sol(rent_min)
            )));
        }
        Ok(())
    };
    // Amount to simulate with (the final max amount depends on the fee).
    let sim_amount = match requested {
        Some(a) => {
            if a.checked_add(BASE_FEE_LAMPORTS).is_none_or(|n| n > balance) {
                return Err(insufficient());
            }
            a
        }
        None => balance
            .checked_sub(BASE_FEE_LAMPORTS)
            .and_then(|a| a.checked_sub(reserve))
            .filter(|a| *a > 0)
            .ok_or_else(insufficient)?,
    };
    check_rent(sim_amount, BASE_FEE_LAMPORTS)?;
    let limit =
        simulate_for_limit(rpc, &[ix::sol_transfer(&ctx.from, to, sim_amount)], ctx).await?;
    let probe = build_message(
        limit,
        price,
        &[ix::sol_transfer(&ctx.from, to, 1)],
        &ctx.from,
        &ctx.blockhash,
    );
    let fee = total_fee(&probe, limit, price);
    let amount = match requested {
        Some(a) if a.checked_add(fee).is_some_and(|n| n <= balance) => a,
        Some(_) => return Err(insufficient()),
        None => balance
            .checked_sub(fee)
            .and_then(|a| a.checked_sub(reserve))
            .filter(|a| *a > 0)
            .ok_or_else(insufficient)?,
    };
    check_rent(amount, fee)?;
    let message = build_message(
        limit,
        price,
        &[ix::sol_transfer(&ctx.from, to, amount)],
        &ctx.from,
        &ctx.blockhash,
    );
    simulate(rpc, &message).await?;
    Ok(Plan {
        message,
        amount,
        fee,
        ata_rent: 0,
        blocked: false,
        warnings: if reserve > 0 {
            vec![SendWarning::KeepsRentReserve]
        } else {
            Vec::new()
        },
    })
}

async fn plan_token(
    rpc: &RpcClient,
    ctx: &Ctx,
    to: &Pubkey,
    token: &TokenInfo,
    requested: Option<u64>,
    price: u64,
) -> Result<Plan> {
    let program = token.program.program_id();
    let mint: Pubkey = token
        .mint
        .parse()
        .map_err(|_| invalid(ERR_UNSUPPORTED_ASSET))?;
    if token.program == TokenProgram::Token2022 && token2022_transfer_fee_bps(rpc, &mint).await? > 0
    {
        return Err(invalid(ERR_TRANSFER_FEE));
    }
    let source = ix::associated_token_address(&ctx.from, &mint, &program);
    let dest = ix::associated_token_address(to, &mint, &program);

    let source_str = source.to_string();
    let held = rpc
        .get_token_accounts_by_owner(&ctx.from.to_string(), token.program)
        .await?
        .into_iter()
        .find(|a| a.address == source_str && a.mint == token.mint)
        .map_or(0, |a| a.amount);
    let amount = requested.unwrap_or(held);
    if amount == 0 || amount > held {
        return Err(invalid(ERR_INSUFFICIENT));
    }

    let sol = rpc.get_balance(&ctx.from.to_string()).await?;
    // Only a real token account counts. Anything else at the ATA address
    // (e.g. a prefunded system account) still needs CreateIdempotent, which
    // handles prefunded accounts.
    let program_str = program.to_string();
    let dest_exists = rpc
        .get_account_owner_and_len(&dest.to_string())
        .await?
        .is_some_and(|(owner, _)| owner == program_str);
    let ata_rent = if dest_exists {
        0
    } else {
        let len = match token.program {
            TokenProgram::Classic => TOKEN_ACCOUNT_LEN,
            // The sizing simulation needs a fee payer able to pay the base
            // fee; without one, fall back to the classic size (a lower
            // bound — the send is blocked anyway in that case).
            TokenProgram::Token2022 if sol >= BASE_FEE_LAMPORTS => {
                token2022_ata_len(rpc, &ctx.from, &mint, &ctx.blockhash).await?
            }
            TokenProgram::Token2022 => TOKEN_ACCOUNT_LEN,
        };
        rpc.get_minimum_balance_for_rent_exemption(len).await?
    };

    let mut body = Vec::with_capacity(2);
    if !dest_exists {
        body.push(ix::create_ata_idempotent(&ctx.from, to, &mint, &program));
    }
    body.push(ix::transfer_checked(
        &program,
        &source,
        &mint,
        &dest,
        &ctx.from,
        amount,
        token.decimals,
    ));

    let min_needed = BASE_FEE_LAMPORTS.saturating_add(ata_rent);
    let limit = if sol < min_needed {
        // Simulation would only fail on the missing SOL.
        FALLBACK_CU_LIMIT
    } else {
        simulate_for_limit(rpc, &body, ctx).await?
    };
    let message = build_message(limit, price, &body, &ctx.from, &ctx.blockhash);
    let fee = total_fee(&message, limit, price);
    let blocked = sol < fee.saturating_add(ata_rent);
    if !blocked {
        simulate(rpc, &message).await?;
    }
    Ok(Plan {
        message,
        amount,
        fee,
        ata_rent,
        blocked,
        warnings: Vec::new(),
    })
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Builds, simulates and stores a send; returns its preview.
///
/// Errors: `Locked`, `NotFound` (sender is not one of our accounts),
/// `InvalidAddress`, `InvalidAmount` (bad amount, unsupported asset,
/// insufficient balance), `SimulationFailed`, RPC errors.
pub async fn prepare_send(
    rpc: &RpcClient,
    app_db: &AppDb,
    session: &Mutex<Session>,
    store: &PreviewStore,
    req: SendRequest,
) -> Result<SendPreview> {
    if !lock_session(session).is_unlocked() {
        return Err(WalletError::Locked);
    }
    let account = app_db
        .list_accounts()?
        .into_iter()
        .find(|a| a.address == req.from)
        .ok_or(WalletError::NotFound)?;
    let from = parse_address(&account.address)?;
    let to = parse_address(&req.to)?;
    let asset = resolve_asset(req.network, &req.asset)?;
    let (symbol, decimals) = match asset {
        Asset::Sol => (SOL_ASSET, SOL_DECIMALS),
        Asset::Token(t) => (t.symbol, t.decimals),
    };
    let requested = if req.max {
        None
    } else {
        Some(parse_amount(&req.amount, decimals)?)
    };

    let (mut warnings, recipient_exists) = recipient_warnings(rpc, &from, &to).await?;
    let (blockhash, last_valid_block_height) = rpc.get_latest_blockhash().await?;
    let ctx = Ctx { from, blockhash };

    let writable: Vec<Pubkey> = match asset {
        Asset::Sol => vec![from, to],
        Asset::Token(t) => {
            let mint: Pubkey = t.mint.parse().map_err(|_| invalid(ERR_UNSUPPORTED_ASSET))?;
            let p = t.program.program_id();
            vec![
                from,
                ix::associated_token_address(&from, &mint, &p),
                ix::associated_token_address(&to, &mint, &p),
            ]
        }
    };
    let writable: Vec<String> = writable.iter().map(Pubkey::to_string).collect();
    let price = priority_price(&rpc.get_recent_prioritization_fees(&writable).await?);

    let plan = match asset {
        Asset::Sol => plan_sol(rpc, &ctx, &to, requested, price, recipient_exists).await?,
        Asset::Token(t) => plan_token(rpc, &ctx, &to, t, requested, price).await?,
    };
    warnings.extend(plan.warnings.iter().copied());
    if plan.blocked {
        warnings.push(SendWarning::InsufficientSolForFees);
    }

    let height = rpc.get_block_height().await?;
    let secs = last_valid_block_height.saturating_sub(height) * MS_PER_BLOCK / 1000;
    let preview = SendPreview {
        preview_id: uuid::Uuid::new_v4().to_string(),
        network: req.network,
        from: account.address.clone(),
        to: to.to_string(),
        asset: req.asset.clone(),
        symbol: symbol.to_string(),
        amount_raw: plan.amount,
        decimals,
        fee_lamports: plan.fee,
        ata_rent_lamports: plan.ata_rent,
        warnings,
        expires_at: unix_now().saturating_add(i64::try_from(secs).unwrap_or(i64::MAX)),
    };
    store.insert(PreparedSend {
        preview: preview.clone(),
        message: plan.message,
        from,
        wallet_id: account.wallet_id,
        scheme: account.scheme,
        last_valid_block_height,
        blocked: plan.blocked,
        in_flight: false,
        created: Instant::now(),
    });
    Ok(preview)
}

/// Signs the stored message with `kp` (lent by [`Session::with_keypair`],
/// which drops it afterwards); returns (base64 transaction, signature).
/// `SignerMismatch` unless `kp` is the preview's sender.
fn sign_prepared(kp: &Keypair, p: &PreparedSend) -> Result<(String, String)> {
    if kp.pubkey() != p.from {
        return Err(WalletError::SignerMismatch);
    }
    let mut tx = Transaction::new_unsigned(p.message.clone());
    tx.try_sign(&[kp], p.message.recent_blockhash.clone())
        .map_err(|_| WalletError::SignerMismatch)?;
    let sig = tx.signatures[0].to_string();
    Ok((encode_tx(&tx)?, sig))
}

/// Signs and submits a prepared send; returns its signature.
///
/// Errors:
/// - `NotFound`: unknown preview, or its blockhash expired ("preview
///   expired, review again"). An expired preview is discarded.
/// - `SendInProgress`: another confirmation of this preview is running.
/// - `NetworkMismatch`, `WrongPassword` (no PIN set), `WrongPin` /
///   `InvalidInput` (PIN set: `password` must be the PIN), `Locked`.
/// - `InvalidAmount`: the preview is flagged `InsufficientSolForFees`.
/// - `SignerMismatch`: the signing key does not match the sender.
/// - `InvalidInput`: the account's scheme does not fit its wallet's kind.
/// - RPC errors before signing.
/// - `SendFailed { signature, .. }`: submission failed **or its outcome is
///   unknown**. The transaction may still land.
///
/// Every error except a successful submission or an expired blockhash leaves
/// the preview in place.
///
/// **UI contract after `SendFailed`:** retry with the *same* `preview_id`,
/// or poll `signature` with [`send_status`]. Never re-prepare the send.
/// A retry signs the identical message with a deterministic signature, so it
/// produces byte-identical bytes and cannot pay twice. A fresh preview gets a
/// new blockhash, so it is a second, independent payment. If the retry
/// returns `NotFound` (expired), poll the signature from `SendFailed` until
/// it is found or the cluster has passed the blockhash's validity.
pub async fn confirm_send(
    rpc: &RpcClient,
    session: &Mutex<Session>,
    store: &PreviewStore,
    current_network: Network,
    preview_id: &str,
    password: &str,
) -> Result<String> {
    // Exclusive for the rest of this call. Dropping `claim` on any early
    // return (or cancellation) releases the preview again.
    let claim = store.claim(preview_id)?;
    let prepared = claim.prepared.clone();
    if prepared.preview.network != current_network {
        return Err(WalletError::NetworkMismatch);
    }
    if prepared.blocked {
        return Err(invalid(ERR_SOL_FOR_FEES));
    }
    // Expiry first: cheaper than the password check, and nothing is signed
    // for a blockhash that can no longer land.
    if rpc.get_block_height().await? > prepared.last_valid_block_height {
        claim.consume();
        return Err(WalletError::NotFound);
    }
    let (tx_b64, sig) = {
        let mut s = lock_session(session);
        s.verify_send_auth(password)?;
        s.with_keypair(&prepared.wallet_id, &prepared.scheme, |kp| {
            sign_prepared(kp, &prepared)
        })??
    };
    match rpc.send_transaction(&tx_b64).await {
        // The node's echo is advisory: once broadcast, the locally computed
        // signature is the transaction's identity.
        Ok(_echo) => {
            claim.consume();
            Ok(sig)
        }
        Err(e) => Err(WalletError::SendFailed {
            signature: sig,
            message: e.to_string(),
        }),
    }
}

/// Status of a submitted transaction; `NotFound` while the cluster does
/// not know it (yet).
pub async fn send_status(rpc: &RpcClient, sig: &str) -> Result<TxStatus> {
    rpc.get_signature_status(sig)
        .await?
        .ok_or(WalletError::NotFound)
}

#[cfg(test)]
mod tests;

/// Lamports as a decimal SOL string without trailing zeros.
fn format_sol(lamports: u64) -> String {
    let whole = lamports / 1_000_000_000;
    let frac = lamports % 1_000_000_000;
    if frac == 0 {
        return whole.to_string();
    }
    let frac = format!("{frac:09}");
    format!("{whole}.{}", frac.trim_end_matches('0'))
}
