//! Transaction history types and the parser that produces them.

use crate::error::WalletError;
use crate::network::{Network, SOL_ASSET};
use crate::tokens;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TxKind {
    Transfer,
    Other,
    Spam,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxRecord {
    pub signature: String,
    pub slot: u64,
    pub block_time: Option<i64>,
    pub fee_lamports: u64,
    pub fee_payer: String,
    pub success: bool,
    pub kind: TxKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Movement {
    pub signature: String,
    /// Owner wallet address.
    pub account: String,
    /// "SOL" or a mint address.
    pub asset: String,
    pub decimals: u8,
    pub amount: i128,
    pub counterparty: Option<String>,
    pub internal: bool,
}

const SOL_DECIMALS: u8 = 9;

/// Wrapped SOL. Not in the token registry, but real value: never Spam.
const WSOL_MINT: &str = "So11111111111111111111111111111111111111112";

/// Top-level programs a plain transfer may use. Anything else (DEXes,
/// aggregators, custom programs) makes the transaction `Other`.
const TRANSFER_PROGRAMS: [&str; 7] = [
    "11111111111111111111111111111111",
    "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA",
    "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb",
    "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL",
    "ComputeBudget111111111111111111111111111111",
    "MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr",
    "Memo1UhkJRfHyvLMcVucJwxXeuD728EqVDDwQDxFMNo",
];

fn malformed() -> WalletError {
    WalletError::Rpc("malformed transaction".into())
}

/// One entry of `transaction.message.accountKeys` (jsonParsed form).
struct AccountKey {
    pubkey: String,
    signer: bool,
}

/// Net balance change of one holder for one asset, before ownership filtering.
struct Delta {
    holder: String,
    asset: String,
    decimals: u8,
    amount: i128,
}

/// Parses one `getTransaction` (jsonParsed) result into a record plus the
/// per-asset movements of the `owned` addresses.
///
/// SOL deltas come from pre/post lamport balances, with the fee added back
/// for the fee payer (the fee lives in `TxRecord`). Token deltas are grouped
/// by (owner, mint), so transfers that only touch an owner's ATA still count.
/// Failed transactions produce no movements.
pub fn parse_transaction(
    tx: &Value,
    owned: &HashSet<String>,
    network: Network,
) -> Result<(TxRecord, Vec<Movement>), WalletError> {
    let meta = tx
        .get("meta")
        .filter(|m| m.is_object())
        .ok_or_else(malformed)?;
    let message = tx.pointer("/transaction/message").ok_or_else(malformed)?;
    let keys = account_keys(message)?;
    let fee_payer = keys.first().ok_or_else(malformed)?.pubkey.clone();
    let fee = meta
        .get("fee")
        .and_then(Value::as_u64)
        .ok_or_else(malformed)?;
    let success = meta.get("err").is_none_or(Value::is_null);

    let mut record = TxRecord {
        signature: str_at(tx, "/transaction/signatures/0")?,
        slot: tx
            .get("slot")
            .and_then(Value::as_u64)
            .ok_or_else(malformed)?,
        block_time: tx.get("blockTime").and_then(Value::as_i64),
        fee_lamports: fee,
        fee_payer,
        success,
        kind: TxKind::Other,
    };

    let movements = if success {
        let mut deltas = sol_deltas(meta, &keys, fee)?;
        deltas.extend(token_deltas(meta)?);
        owned_movements(&record.signature, &deltas, owned)
    } else {
        Vec::new()
    };
    record.kind = classify(message, &keys, &movements, owned, network);
    Ok((record, movements))
}

fn str_at(v: &Value, pointer: &str) -> Result<String, WalletError> {
    v.pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(malformed)
}

fn account_keys(message: &Value) -> Result<Vec<AccountKey>, WalletError> {
    let arr = message
        .get("accountKeys")
        .and_then(Value::as_array)
        .ok_or_else(malformed)?;
    arr.iter()
        .map(|k| {
            Ok(AccountKey {
                pubkey: str_at(k, "/pubkey")?,
                signer: k.get("signer").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect()
}

fn lamports(meta: &Value, field: &str, len: usize) -> Result<Vec<u64>, WalletError> {
    let arr = meta
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(malformed)?;
    if arr.len() != len {
        return Err(malformed());
    }
    arr.iter()
        .map(|v| v.as_u64().ok_or_else(malformed))
        .collect()
}

/// Non-zero SOL deltas for every account key, fee added back for the payer
/// (index 0).
fn sol_deltas(meta: &Value, keys: &[AccountKey], fee: u64) -> Result<Vec<Delta>, WalletError> {
    let pre = lamports(meta, "preBalances", keys.len())?;
    let post = lamports(meta, "postBalances", keys.len())?;
    let deltas = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            let mut amount = i128::from(post[i]) - i128::from(pre[i]);
            if i == 0 {
                amount += i128::from(fee);
            }
            Delta {
                holder: key.pubkey.clone(),
                asset: SOL_ASSET.to_owned(),
                decimals: SOL_DECIMALS,
                amount,
            }
        })
        .filter(|d| d.amount != 0)
        .collect();
    Ok(deltas)
}

/// Non-zero token deltas grouped by (owner, mint), in first-seen order.
/// Entries without an `owner` can't be attributed and are skipped.
fn token_deltas(meta: &Value) -> Result<Vec<Delta>, WalletError> {
    let mut deltas: Vec<Delta> = Vec::new();
    for (field, sign) in [("preTokenBalances", -1i128), ("postTokenBalances", 1)] {
        let entries = meta
            .get(field)
            .and_then(Value::as_array)
            .ok_or_else(malformed)?;
        for entry in entries {
            let Some(owner) = entry.get("owner").and_then(Value::as_str) else {
                continue;
            };
            let mint = str_at(entry, "/mint")?;
            let (raw, decimals) = token_amount(entry)?;
            match deltas
                .iter_mut()
                .find(|d| d.holder == owner && d.asset == mint)
            {
                Some(d) => d.amount += sign * raw,
                None => deltas.push(Delta {
                    holder: owner.to_owned(),
                    asset: mint,
                    decimals,
                    amount: sign * raw,
                }),
            }
        }
    }
    deltas.retain(|d| d.amount != 0);
    Ok(deltas)
}

fn token_amount(entry: &Value) -> Result<(i128, u8), WalletError> {
    let raw = entry
        .pointer("/uiTokenAmount/amount")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(malformed)?;
    let decimals = entry
        .pointer("/uiTokenAmount/decimals")
        .and_then(Value::as_u64)
        .and_then(|d| u8::try_from(d).ok())
        .ok_or_else(malformed)?;
    Ok((i128::from(raw), decimals))
}

fn owned_movements(signature: &str, deltas: &[Delta], owned: &HashSet<String>) -> Vec<Movement> {
    deltas
        .iter()
        .filter(|d| owned.contains(&d.holder))
        .map(|d| {
            let counterparty = counterparty(d, deltas);
            Movement {
                signature: signature.to_owned(),
                account: d.holder.clone(),
                asset: d.asset.clone(),
                decimals: d.decimals,
                amount: d.amount,
                internal: counterparty.as_ref().is_some_and(|c| owned.contains(c)),
                counterparty,
            }
        })
        .collect()
}

/// The other holder with the largest opposite-sign delta of the same asset.
/// Ties go to the first one seen.
fn counterparty(this: &Delta, all: &[Delta]) -> Option<String> {
    let mut best: Option<&Delta> = None;
    for d in all {
        let opposite = d.amount.signum() == -this.amount.signum();
        if d.asset != this.asset || d.holder == this.holder || !opposite {
            continue;
        }
        if best.is_none_or(|b| d.amount.abs() > b.amount.abs()) {
            best = Some(d);
        }
    }
    best.map(|d| d.holder.clone())
}

fn classify(
    message: &Value,
    keys: &[AccountKey],
    movements: &[Movement],
    owned: &HashSet<String>,
    network: Network,
) -> TxKind {
    if is_spam(keys, movements, owned, network) {
        TxKind::Spam
    } else if uses_only_transfer_programs(message) && one_asset_per_account(movements) {
        TxKind::Transfer
    } else {
        TxKind::Other
    }
}

/// Unsolicited: only incoming unregistered tokens (WSOL excepted), no SOL,
/// and no owned address signed.
fn is_spam(
    keys: &[AccountKey],
    movements: &[Movement],
    owned: &HashSet<String>,
    network: Network,
) -> bool {
    let owner_signed = keys.iter().any(|k| k.signer && owned.contains(&k.pubkey));
    !owner_signed
        && !movements.is_empty()
        && movements.iter().all(|m| {
            m.asset != SOL_ASSET
                && m.asset != WSOL_MINT
                && m.amount > 0
                && tokens::lookup(network, &m.asset).is_none()
        })
}

fn uses_only_transfer_programs(message: &Value) -> bool {
    let Some(instructions) = message.get("instructions").and_then(Value::as_array) else {
        return false;
    };
    instructions.iter().all(|ix| {
        ix.get("programId")
            .and_then(Value::as_str)
            .is_some_and(|p| TRANSFER_PROGRAMS.contains(&p))
    })
}

/// At most one asset per owned account. SOL moving in the same direction as
/// a token (e.g. rent paid for the recipient's new ATA on a send) is
/// ancillary and doesn't count as a second asset; SOL and a token moving in
/// opposite directions looks like a trade.
fn one_asset_per_account(movements: &[Movement]) -> bool {
    movements.iter().all(|m| {
        let mut mine = movements.iter().filter(|o| o.account == m.account);
        let tokens: Vec<&Movement> = mine.clone().filter(|o| o.asset != SOL_ASSET).collect();
        let sol = mine.find(|o| o.asset == SOL_ASSET);
        match (tokens.as_slice(), sol) {
            ([], _) | ([_], None) => true,
            ([t], Some(s)) => t.amount.signum() == s.amount.signum(),
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const COINBASE: &str = "GJRs4FwHtemZ5ZE9x3FNvJ8TMwitKTh21yxdRPqn7npE";
    const USDC: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
    const PYUSD: &str = "2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo";
    const SPAM_MINT: &str = "FQpUncwU3oVvQibnmQMFWcpnX7Y8vmBtBcmNqaGipump";

    fn fixture(json: &str) -> serde_json::Value {
        serde_json::from_str(json).expect("fixture parses")
    }

    fn owned(addrs: &[&str]) -> HashSet<String> {
        addrs.iter().map(|a| a.to_string()).collect()
    }

    fn parse(json: &str, addrs: &[&str]) -> (TxRecord, Vec<Movement>) {
        parse_transaction(&fixture(json), &owned(addrs), Network::Mainnet).expect("parses")
    }

    fn find<'a>(ms: &'a [Movement], account: &str, asset: &str) -> &'a Movement {
        ms.iter()
            .find(|m| m.account == account && m.asset == asset)
            .unwrap_or_else(|| panic!("no movement for {account}/{asset} in {ms:?}"))
    }

    #[test]
    fn sol_out_excludes_fee() {
        let (rec, ms) = parse(include_str!("../tests/fixtures/sol_out.json"), &[COINBASE]);
        assert_eq!(
            rec.signature,
            "2PwpLx8zADJBUsDLEry8Qm7M5BvMNi1YjHodWcDoUgru5RJsR9hHJwHYrbYH4KtTaJW3ihkHxfr6nFL4rMnFBdNY"
        );
        assert_eq!(rec.slot, 470475813);
        assert_eq!(rec.block_time, Some(1794906051));
        assert_eq!(rec.fee_lamports, 8000);
        assert_eq!(rec.fee_payer, COINBASE);
        assert!(rec.success);
        assert_eq!(rec.kind, TxKind::Transfer);
        assert_eq!(ms.len(), 1);
        let m = &ms[0];
        assert_eq!(m.signature, rec.signature);
        assert_eq!(m.account, COINBASE);
        assert_eq!(m.asset, SOL_ASSET);
        assert_eq!(m.decimals, 9);
        // post - pre = -1_519_764_839; the 8000 fee is added back.
        assert_eq!(m.amount, -1_519_756_839);
        assert_eq!(
            m.counterparty.as_deref(),
            Some("8THpcZy3CdqW9QNwaLExNXMfVPRNn8MH9kT3WdAdPmqf")
        );
        assert!(!m.internal);
    }

    #[test]
    fn sol_in_credits_receiver() {
        let receiver = "DMis5TJMREvFUtNVbxrQSZW4NnMy3eLe97vLtEwCG45m";
        let (rec, ms) = parse(include_str!("../tests/fixtures/sol_in.json"), &[receiver]);
        assert_eq!(rec.fee_payer, COINBASE);
        assert_eq!(rec.kind, TxKind::Transfer);
        assert_eq!(ms.len(), 1);
        let m = find(&ms, receiver, SOL_ASSET);
        assert_eq!(m.amount, 262_721_239);
        assert_eq!(m.counterparty.as_deref(), Some(COINBASE));
        assert!(!m.internal);
    }

    #[test]
    fn usdc_in_ata_only() {
        // The receiver wallet is not in accountKeys at all; only its ATA is.
        let receiver = "C9kMf9mkLvEkgi24UoecgxfgdRbMrb3rqBTfbBrXAp31";
        let (rec, ms) = parse(
            include_str!("../tests/fixtures/usdc_in_ata_only.json"),
            &[receiver],
        );
        assert_eq!(rec.kind, TxKind::Transfer);
        assert_eq!(ms.len(), 1);
        let m = &ms[0];
        assert_eq!(m.account, receiver);
        assert_eq!(m.asset, USDC);
        assert_eq!(m.decimals, 6);
        assert_eq!(m.amount, 4_900_000);
        assert_eq!(m.counterparty.as_deref(), Some(COINBASE));
        assert!(!m.internal);
    }

    #[test]
    fn pyusd_out_create_ata() {
        let (rec, ms) = parse(
            include_str!("../tests/fixtures/pyusd_out_create_ata.json"),
            &[COINBASE],
        );
        assert_eq!(rec.fee_lamports, 206_500);
        assert_eq!(rec.kind, TxKind::Transfer);
        assert_eq!(ms.len(), 2);
        let token = find(&ms, COINBASE, PYUSD);
        assert_eq!(token.amount, -7_538_697);
        assert_eq!(token.decimals, 6);
        assert_eq!(
            token.counterparty.as_deref(),
            Some("BRVnkLCFqiPgxpePag8hHgFfBkZg7hJoPH4Gr7Pn2hi7")
        );
        // Rent for the recipient's new ATA, fee excluded.
        let rent = find(&ms, COINBASE, SOL_ASSET);
        assert_eq!(rent.amount, -1_600_200);
        assert_eq!(rent.decimals, 9);
        assert_eq!(
            rent.counterparty.as_deref(),
            Some("DasoUbszhxEjxzLFs1mBA4rUTBVfL6mqSZ6dc8J5mZht")
        );
    }

    #[test]
    fn internal_sol() {
        let other = "3HjXpBeynDK21YyD4fQETZsA9o3nrwSnFRxPk3aZF7yz";
        let (rec, ms) = parse(
            include_str!("../tests/fixtures/internal_sol.json"),
            &[COINBASE, other],
        );
        assert_eq!(rec.kind, TxKind::Transfer);
        assert_eq!(ms.len(), 2);
        let out = find(&ms, COINBASE, SOL_ASSET);
        let inc = find(&ms, other, SOL_ASSET);
        assert_eq!(out.amount, -690_607_735);
        assert_eq!(inc.amount, 690_607_735);
        assert_eq!(out.counterparty.as_deref(), Some(other));
        assert_eq!(inc.counterparty.as_deref(), Some(COINBASE));
        assert!(out.internal && inc.internal);
    }

    #[test]
    fn swap_unlisted() {
        let trader = "42EPHdqYV7ZWN694VFcm93NMj1nHCyNFkLqYJVcUTiLY";
        let mint = "3ghMZsrHkWKzigd2pxvuLMGMcVYJt1JjDcatsfMhpump";
        let (rec, ms) = parse(
            include_str!("../tests/fixtures/swap_unlisted.json"),
            &[trader],
        );
        assert_eq!(rec.kind, TxKind::Other);
        assert_eq!(ms.len(), 2);
        let sol = find(&ms, trader, SOL_ASSET);
        assert_eq!(sol.amount, -250_000_000);
        assert_eq!(
            sol.counterparty.as_deref(),
            Some("22Skfhw5hsDVQubYFCVWaMLX18caFNatZCuLA9tR6K3j")
        );
        let token = find(&ms, trader, mint);
        assert_eq!(token.amount, 236_452_443_180);
        assert_eq!(token.decimals, 6);
        assert_eq!(
            token.counterparty.as_deref(),
            Some("8n4pMSzCW5Y9LTJfs2DLZhpYaDhv7AgYhSeQcWQCQ7ZY")
        );
    }

    #[test]
    fn sol_against_token_is_other_even_with_plain_programs() {
        // Hide the aggregator: SOL out + token in is still a trade, not a transfer.
        let trader = "42EPHdqYV7ZWN694VFcm93NMj1nHCyNFkLqYJVcUTiLY";
        let mut tx = fixture(include_str!("../tests/fixtures/swap_unlisted.json"));
        tx["transaction"]["message"]["instructions"] =
            serde_json::json!([{"programId": "11111111111111111111111111111111"}]);
        let (rec, _) = parse_transaction(&tx, &owned(&[trader]), Network::Mainnet).unwrap();
        assert_eq!(rec.kind, TxKind::Other);
    }

    #[test]
    fn spam_airdrop() {
        let victim = "86xCnPeV69n6t3DnyGvkKobf9FdN2H9oiVDdaMpo2MMY";
        let (rec, ms) = parse(
            include_str!("../tests/fixtures/spam_airdrop.json"),
            &[victim],
        );
        assert_eq!(rec.kind, TxKind::Spam);
        assert_eq!(ms.len(), 1);
        let m = &ms[0];
        assert_eq!(m.asset, SPAM_MINT);
        assert_eq!(m.amount, 11);
        assert_eq!(
            m.counterparty.as_deref(),
            Some("7CoRuGatf8u3uyvbMSYkfbTqE2e9QqaAG5sb6PUY635u")
        );
    }

    #[test]
    fn incoming_wsol_is_not_spam() {
        // Synthetic: the spam fixture with its mint swapped for wrapped SOL.
        let victim = "86xCnPeV69n6t3DnyGvkKobf9FdN2H9oiVDdaMpo2MMY";
        let mut tx = fixture(include_str!("../tests/fixtures/spam_airdrop.json"));
        for field in ["preTokenBalances", "postTokenBalances"] {
            for entry in tx["meta"][field].as_array_mut().unwrap() {
                entry["mint"] = serde_json::json!(WSOL_MINT);
            }
        }
        let (rec, ms) = parse_transaction(&tx, &owned(&[victim]), Network::Mainnet).unwrap();
        assert_eq!(rec.kind, TxKind::Transfer);
        assert_eq!(find(&ms, victim, WSOL_MINT).amount, 11);
    }

    #[test]
    fn token_accounts_of_one_owner_and_mint_are_summed() {
        // Synthetic: give the USDC receiver a second USDC account that
        // goes 1_000 -> 3_000 in the same tx.
        let receiver = "C9kMf9mkLvEkgi24UoecgxfgdRbMrb3rqBTfbBrXAp31";
        let mut tx = fixture(include_str!("../tests/fixtures/usdc_in_ata_only.json"));
        let extra = |amount: &str| {
            serde_json::json!({
                "accountIndex": 6,
                "mint": USDC,
                "owner": receiver,
                "programId": "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA",
                "uiTokenAmount": {"amount": amount, "decimals": 6}
            })
        };
        tx["meta"]["preTokenBalances"]
            .as_array_mut()
            .unwrap()
            .push(extra("1000"));
        tx["meta"]["postTokenBalances"]
            .as_array_mut()
            .unwrap()
            .push(extra("3000"));
        let (_, ms) = parse_transaction(&tx, &owned(&[receiver]), Network::Mainnet).unwrap();
        assert_eq!(ms.len(), 1);
        assert_eq!(find(&ms, receiver, USDC).amount, 4_900_000 + 2_000);
    }

    #[test]
    fn v1_swap() {
        // Real version-1 tx (transactionConfig, no lookup tables): Jupiter
        // swap of a token for USDC plus a small SOL payment, fee 5000.
        let trader = "8C4LPXn8hkC9WeYA4xMX5sXp6jutw1LsPyXtSvNGs1b";
        let token = "2zMMhcVQEXDtdE6vsFS7S7D5oUodfJHE8vd1gnBouauv";
        let (rec, ms) = parse(include_str!("../tests/fixtures/v1_swap.json"), &[trader]);
        assert_eq!(
            rec.signature,
            "4zsjjCBzGs18ZtPR9JPYEh5c1LRii4G3MAaq3isCGAzjVhL5cDbSwEU1tfokxmSjd3spkFEkudiWZttAhNCEABi1"
        );
        assert_eq!(rec.slot, 470481630);
        assert_eq!(rec.fee_lamports, 5000);
        assert_eq!(rec.fee_payer, trader);
        assert!(rec.success);
        assert_eq!(rec.kind, TxKind::Other);
        assert_eq!(ms.len(), 3);
        // 535_842_173 - 535_859_588 + 5000 fee
        let sol = find(&ms, trader, SOL_ASSET);
        assert_eq!(sol.amount, -12_415);
        assert_eq!(
            sol.counterparty.as_deref(),
            Some("ADuUkR4vqLUMWXxW9gh6D6L8pMSawimctcNZ5pGwDcEt")
        );
        // 4_906_676_524 - 4_764_411_314
        let usdc = find(&ms, trader, USDC);
        assert_eq!(usdc.amount, 142_265_210);
        assert_eq!(
            usdc.counterparty.as_deref(),
            Some("GRceqsC9bgmRXbMuziiWzGxgkEnxbTtvPGRvuv7SLLAU")
        );
        // 682_817 - 30_061_402_817
        let sold = find(&ms, trader, token);
        assert_eq!(sold.amount, -30_060_720_000);
        assert_eq!(sold.decimals, 6);
        assert_eq!(
            sold.counterparty.as_deref(),
            Some("EyCeh2ZhqvtbHDjktsV4m4eU74G2mYUH3Wa55nHLPM5A")
        );
    }

    #[test]
    fn spam_needs_unsigned_owner() {
        // The same tx seen from the sender's side: it signed, so not spam.
        let sender = "7CoRuGatf8u3uyvbMSYkfbTqE2e9QqaAG5sb6PUY635u";
        let (rec, ms) = parse(
            include_str!("../tests/fixtures/spam_airdrop.json"),
            &[sender],
        );
        assert_eq!(rec.kind, TxKind::Transfer);
        assert_eq!(find(&ms, sender, SPAM_MINT).amount, -11);
    }

    #[test]
    fn failed_tx() {
        let payer = "EMc1eifddQ1wCCpPye1kkbEwziDYugHxPDaWeiBHaH4x";
        let (rec, ms) = parse(include_str!("../tests/fixtures/failed_tx.json"), &[payer]);
        assert!(!rec.success);
        assert!(ms.is_empty());
        assert_eq!(rec.fee_lamports, 5001);
        assert_eq!(rec.fee_payer, payer);
    }

    #[test]
    fn unowned_tx_has_no_movements() {
        let (_, ms) = parse(include_str!("../tests/fixtures/sol_out.json"), &[]);
        assert!(ms.is_empty());
    }

    #[test]
    fn malformed_shapes_are_errors_not_panics() {
        let base = fixture(include_str!("../tests/fixtures/sol_out.json"));
        let mut no_meta = base.clone();
        no_meta.as_object_mut().unwrap().remove("meta");
        let mut no_keys = base.clone();
        no_keys["transaction"]["message"]
            .as_object_mut()
            .unwrap()
            .remove("accountKeys");
        let mut short_balances = base.clone();
        short_balances["meta"]["postBalances"] = serde_json::json!([1]);
        let mut bad_amount = fixture(include_str!("../tests/fixtures/usdc_in_ata_only.json"));
        bad_amount["meta"]["postTokenBalances"][0]["uiTokenAmount"]["amount"] =
            serde_json::json!("abc");
        for v in [
            no_meta,
            no_keys,
            short_balances,
            bad_amount,
            serde_json::Value::Null,
            serde_json::json!([]),
            serde_json::json!({"meta": 5, "transaction": "x"}),
        ] {
            assert_eq!(
                parse_transaction(&v, &owned(&[COINBASE]), Network::Mainnet),
                Err(WalletError::Rpc("malformed transaction".into()))
            );
        }
    }
}
