//! Bookkeeping view over the ledger: filtered, paginated rows with USD values, notes and
//! labels, and CSV export for the owner's books.
//!
//! Conventions shared by [`query`] and [`export_csv`]:
//! - **Signs.** `amount` is the signed base-unit change of `account` (negative = out).
//!   `usd_value` carries the same sign as `amount` (`price × amount / 10^decimals`).
//! - **Direction.** Rows of internal movements (between two owned accounts) are
//!   [`Direction::Internal`] whatever their sign; otherwise `amount > 0` is `In` and
//!   anything else (including the zero-amount fee-only row) is `Out`.
//! - **Fees.** A transaction's fee is shown on exactly one row, and only when its fee payer
//!   is an owned account (one in [`AppDb`]): the payer's SOL row if it has one, else its
//!   first row, else the merged internal row it received on. If the payer has no movement
//!   at all (e.g. a failed transaction) a SOL row with amount 0 is added so the fee still
//!   reaches the books. Because each fee sits on one row, summing `fee_lamports` never
//!   double-counts.
//! - **Spam** (`TxKind::Spam`) is hidden unless `show_hidden`.
//! - **Names.** Unknown accounts show their address; accounts of a removed wallet are
//!   suffixed " (removed wallet)".

use std::collections::{HashMap, HashSet};
use std::io::Write;

use serde::{Deserialize, Serialize};

use crate::db::{AppDb, LedgerDb};
use crate::error::WalletError;
use crate::history::{Movement, TxKind, TxRecord};
use crate::network::{Network, SOL_ASSET};
use crate::{prices, tokens};

const SOL_DECIMALS: u8 = 9;

/// Exact CSV header written by [`export_csv`].
pub const CSV_HEADER: [&str; 15] = [
    "date_utc",
    "account_name",
    "account_address",
    "asset",
    "direction",
    "amount",
    "fee_sol",
    "counterparty",
    "usd_price",
    "usd_value",
    "price_source",
    "status",
    "signature",
    "labels",
    "note",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    In,
    Out,
    Internal,
}

/// Row order of [`query`]. Amount and USD orders compare magnitudes (an outflow of 5 is
/// "larger" than an inflow of 2); ties keep the newest-first order. Rows without a USD
/// value come last in both USD orders.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LedgerSort {
    #[default]
    DateDesc,
    DateAsc,
    AmountDesc,
    AmountAsc,
    UsdDesc,
    UsdAsc,
}

/// Deserialized from the UI (camelCase); every field is optional.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LedgerFilter {
    /// Owned addresses to show; empty = all accounts (internal pairs are then merged).
    pub accounts: Vec<String>,
    /// Asset ids ("SOL" or mint); empty = all.
    pub assets: Vec<String>,
    pub direction: Option<Direction>,
    /// Inclusive unix-seconds bounds; when either is set, rows without a block time are
    /// excluded.
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub label: Option<String>,
    /// Case-insensitive substring of the note, counterparty or signature.
    pub text: Option<String>,
    /// Show spam.
    pub show_hidden: bool,
    /// Page size; 0 = no limit. Ignored by [`export_csv`].
    pub limit: usize,
    /// Rows to skip. Ignored by [`export_csv`].
    pub offset: usize,
    /// Row order. Ignored by [`export_csv`] (always oldest first).
    pub sort: LedgerSort,
}

/// Serialized camelCase; `amount` and `feeLamports` are decimal strings.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerRow {
    pub signature: String,
    pub block_time: Option<i64>,
    pub account: String,
    pub account_name: String,
    /// Receiver of a merged internal pair (all-accounts view only); `account` is the sender.
    pub to_account: Option<String>,
    pub asset: String,
    /// Registry symbol, "SOL", or "UNVERIFIED:<mint>".
    pub symbol: String,
    pub decimals: u8,
    /// Signed base units; negative = out of `account`.
    #[serde(with = "crate::serde_util::i128_str")]
    pub amount: i128,
    pub direction: Direction,
    /// Only on the single row that carries the fee (see module docs).
    #[serde(with = "crate::serde_util::opt_u64_str")]
    pub fee_lamports: Option<u64>,
    pub counterparty: Option<String>,
    pub success: bool,
    pub kind: TxKind,
    /// USD per whole unit.
    pub usd_price: Option<f64>,
    /// `usd_price × amount / 10^decimals`: same sign as `amount`.
    pub usd_value: Option<f64>,
    /// coingecko | imported | assumed_peg | none | pending | unavailable.
    pub price_source: String,
    pub labels: Vec<String>,
    pub note: Option<String>,
    pub explorer_url: String,
}

/// Totals over every row matching the filter (not just the page).
/// Serialized camelCase; `feesSol` (lamports) is a decimal string.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerTotals {
    /// Sum of `usd_value` of `In` rows.
    pub in_usd: f64,
    /// Sum of `|usd_value|` of `Out` rows (a positive number).
    pub out_usd: f64,
    /// Fees in **lamports**, each signature counted once.
    #[serde(with = "crate::serde_util::i128_str")]
    pub fees_sol: i128,
    /// Non-internal rows with a non-zero amount but no USD value.
    pub unpriced_rows: usize,
}

/// Rows for the ledger view in `f.sort` order (default newest first: `block_time DESC`,
/// NULL last, then signature; movement order within a transaction), with totals over all
/// matching rows and the matching row count. Sorting and pagination apply after merging.
pub fn query(
    app: &AppDb,
    ledger: &LedgerDb,
    network: Network,
    f: &LedgerFilter,
) -> Result<(Vec<LedgerRow>, LedgerTotals, usize), WalletError> {
    let mut groups = build_rows(app, ledger, network, f, f.accounts.is_empty())?;
    if f.sort == LedgerSort::DateAsc {
        groups.reverse();
    }
    let mut rows: Vec<LedgerRow> = groups.into_iter().flatten().collect();
    sort_rows(&mut rows, f.sort);
    let totals = totals(&rows);
    let total = rows.len();
    let limit = if f.limit == 0 { usize::MAX } else { f.limit };
    let page = rows.into_iter().skip(f.offset).take(limit).collect();
    Ok((page, totals, total))
}

/// Whole-unit magnitude of a row's amount, for ordering rows of different assets.
fn magnitude(r: &LedgerRow) -> f64 {
    r.amount.unsigned_abs() as f64 / 10f64.powi(i32::from(r.decimals))
}

/// Stable sort by amount or USD value; date orders are already in place.
fn sort_rows(rows: &mut [LedgerRow], sort: LedgerSort) {
    use std::cmp::Ordering;
    let usd = |r: &LedgerRow| r.usd_value.map(f64::abs);
    match sort {
        LedgerSort::DateDesc | LedgerSort::DateAsc => {}
        LedgerSort::AmountDesc => rows.sort_by(|a, b| magnitude(b).total_cmp(&magnitude(a))),
        LedgerSort::AmountAsc => rows.sort_by(|a, b| magnitude(a).total_cmp(&magnitude(b))),
        LedgerSort::UsdDesc | LedgerSort::UsdAsc => rows.sort_by(|a, b| match (usd(a), usd(b)) {
            (Some(x), Some(y)) if sort == LedgerSort::UsdDesc => y.total_cmp(&x),
            (Some(x), Some(y)) => x.total_cmp(&y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }),
    }
}

/// Sets a transaction's note; an empty (or whitespace-only) note deletes it.
pub fn set_note(ledger: &LedgerDb, sig: &str, note: &str) -> Result<(), WalletError> {
    ledger.set_note(sig, note)
}

pub fn add_label(ledger: &LedgerDb, sig: &str, label: &str) -> Result<(), WalletError> {
    ledger.add_label(sig, label)
}

pub fn remove_label(ledger: &LedgerDb, sig: &str, label: &str) -> Result<(), WalletError> {
    ledger.remove_label(sig, label)
}

/// Distinct labels in use, sorted.
pub fn all_labels(ledger: &LedgerDb) -> Result<Vec<String>, WalletError> {
    ledger.all_labels()
}

/// Writes every row matching `f` as CSV (header [`CSV_HEADER`]) and returns the number of
/// data rows. Always unmerged (one row per account and asset) and unpaginated. Rows are
/// **oldest first**, the natural order for books (the reverse of [`query`]'s transaction
/// order; rows without a block time come first with a blank date).
///
/// `amount` and `fee_sol` are exact decimals built from integers; `usd_value` is rounded
/// to cents and has the same sign as `amount`; `fee_sol` is filled only on the fee row.
pub fn export_csv(
    app: &AppDb,
    ledger: &LedgerDb,
    network: Network,
    f: &LedgerFilter,
    out: impl Write,
) -> Result<usize, WalletError> {
    let groups = build_rows(app, ledger, network, f, false)?;
    let mut w = csv::Writer::from_writer(out);
    w.write_record(CSV_HEADER).map_err(csv_err)?;
    let mut n = 0;
    for r in groups.iter().rev().flatten() {
        let direction = match r.direction {
            Direction::In => "in",
            Direction::Out => "out",
            Direction::Internal => "internal",
        };
        w.write_record([
            r.block_time.map(iso_utc).unwrap_or_default(),
            r.account_name.clone(),
            r.account.clone(),
            r.symbol.clone(),
            direction.to_string(),
            format_amount(r.amount, r.decimals),
            r.fee_lamports
                .map(|l| format_amount(l.into(), SOL_DECIMALS))
                .unwrap_or_default(),
            r.counterparty.clone().unwrap_or_default(),
            r.usd_price.map(|p| p.to_string()).unwrap_or_default(),
            r.usd_value.map(format_usd).unwrap_or_default(),
            r.price_source.clone(),
            if r.success { "success" } else { "failed" }.to_string(),
            r.signature.clone(),
            r.labels.join(";"),
            r.note.clone().unwrap_or_default(),
        ])
        .map_err(csv_err)?;
        n += 1;
    }
    w.flush().map_err(|e| WalletError::Io(e.to_string()))?;
    Ok(n)
}

fn csv_err(e: csv::Error) -> WalletError {
    WalletError::Io(e.to_string())
}

/// One working entry: a movement, plus the receiver once merged.
struct Entry {
    m: Movement,
    to: Option<String>,
}

/// Per-transaction context shared by its rows.
struct TxCtx<'a> {
    tx: &'a TxRecord,
    labels: Vec<String>,
    note: Option<String>,
}

/// Matching rows grouped per transaction, newest transaction first.
fn build_rows(
    app: &AppDb,
    ledger: &LedgerDb,
    network: Network,
    f: &LedgerFilter,
    merge: bool,
) -> Result<Vec<Vec<LedgerRow>>, WalletError> {
    let removed = app.removed_wallet_ids()?;
    let names: HashMap<String, String> = app
        .list_accounts()?
        .into_iter()
        .map(|a| {
            let name = if removed.contains(&a.wallet_id) {
                format!("{} (removed wallet)", a.name)
            } else {
                a.name
            };
            (a.address, name)
        })
        .collect();
    let notes = ledger.notes()?;
    let labels = ledger.labels()?;
    let wanted: HashSet<&str> = f.accounts.iter().map(String::as_str).collect();
    let needle = f
        .text
        .as_deref()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty());
    let mut prices = PriceCache::new(app, ledger, network);

    let mut out = Vec::new();
    for (tx, ms) in ledger.all_transactions()? {
        if tx.kind == TxKind::Spam && !f.show_hidden {
            continue;
        }
        if !in_range(tx.block_time, f) {
            continue;
        }
        let ctx = TxCtx {
            tx: &tx,
            labels: labels.get(&tx.signature).cloned().unwrap_or_default(),
            note: notes.get(&tx.signature).cloned(),
        };
        if f.label.as_ref().is_some_and(|l| !ctx.labels.contains(l)) {
            continue;
        }

        let mut entries: Vec<Entry> = ms
            .into_iter()
            .filter(|m| wanted.is_empty() || wanted.contains(m.account.as_str()))
            .map(|m| Entry { m, to: None })
            .collect();
        if merge {
            merge_internal(&mut entries);
        }
        let fee_at = place_fee(&tx, &mut entries, &names, &wanted);

        let mut rows = Vec::new();
        for (i, e) in entries.into_iter().enumerate() {
            let fee = (Some(i) == fee_at).then_some(tx.fee_lamports);
            let row = make_row(&ctx, e, fee, &names, &mut prices, network)?;
            if keep(&row, f, needle.as_deref()) {
                rows.push(row);
            }
        }
        if !rows.is_empty() {
            out.push(rows);
        }
    }
    Ok(out)
}

fn in_range(t: Option<i64>, f: &LedgerFilter) -> bool {
    if f.from.is_none() && f.to.is_none() {
        return true;
    }
    t.is_some_and(|t| f.from.is_none_or(|a| t >= a) && f.to.is_none_or(|b| t <= b))
}

/// Merges each internal out/in pair of one asset whose amounts cancel into the sender's
/// entry, with `to` = receiver. Pairs that do not cancel stay as two rows.
fn merge_internal(entries: &mut Vec<Entry>) {
    let mut i = 0;
    while i < entries.len() {
        let s = &entries[i];
        if s.m.internal && s.m.amount < 0 && s.to.is_none() {
            let found = entries.iter().position(|r| {
                r.to.is_none()
                    && r.m.internal
                    && r.m.asset == s.m.asset
                    && r.m.account != s.m.account
                    && r.m.amount.checked_add(s.m.amount) == Some(0)
            });
            if let Some(j) = found {
                let receiver = entries.remove(j);
                if j < i {
                    i -= 1;
                }
                entries[i].to = Some(receiver.m.account);
            }
        }
        i += 1;
    }
}

/// Picks the entry carrying the fee (adding a zero SOL entry if needed); `None` when the
/// fee payer is not owned or is filtered out.
fn place_fee(
    tx: &TxRecord,
    entries: &mut Vec<Entry>,
    owned: &HashMap<String, String>,
    wanted: &HashSet<&str>,
) -> Option<usize> {
    let payer = tx.fee_payer.as_str();
    if !owned.contains_key(payer) || !(wanted.is_empty() || wanted.contains(payer)) {
        return None;
    }
    let own = |e: &Entry| e.m.account == payer;
    let found = entries
        .iter()
        .position(|e| own(e) && e.m.asset == SOL_ASSET)
        .or_else(|| entries.iter().position(own))
        .or_else(|| entries.iter().position(|e| e.to.as_deref() == Some(payer)));
    Some(found.unwrap_or_else(|| {
        entries.push(Entry {
            m: Movement {
                signature: tx.signature.clone(),
                account: payer.to_string(),
                asset: SOL_ASSET.to_string(),
                decimals: SOL_DECIMALS,
                amount: 0,
                counterparty: None,
                internal: false,
            },
            to: None,
        });
        entries.len() - 1
    }))
}

fn make_row(
    ctx: &TxCtx,
    e: Entry,
    fee_lamports: Option<u64>,
    names: &HashMap<String, String>,
    prices: &mut PriceCache,
    network: Network,
) -> Result<LedgerRow, WalletError> {
    let tx = ctx.tx;
    let m = e.m;
    let direction = if m.internal {
        Direction::Internal
    } else if m.amount > 0 {
        Direction::In
    } else {
        Direction::Out
    };
    let symbol = if m.asset == SOL_ASSET {
        SOL_ASSET.to_string()
    } else {
        match tokens::lookup(network, &m.asset) {
            Some(t) => t.symbol.to_string(),
            None => format!("UNVERIFIED:{}", m.asset),
        }
    };
    let (usd_price, price_source) = prices.get(&m.asset, tx.block_time)?;
    let usd_value = usd_price.map(|p| p * (m.amount as f64) / 10f64.powi(i32::from(m.decimals)));
    Ok(LedgerRow {
        signature: tx.signature.clone(),
        block_time: tx.block_time,
        account_name: names
            .get(&m.account)
            .cloned()
            .unwrap_or_else(|| m.account.clone()),
        account: m.account,
        to_account: e.to,
        asset: m.asset,
        symbol,
        decimals: m.decimals,
        amount: m.amount,
        direction,
        fee_lamports,
        counterparty: m.counterparty,
        success: tx.success,
        kind: tx.kind,
        usd_price,
        usd_value,
        price_source: price_source.to_string(),
        labels: ctx.labels.clone(),
        note: ctx.note.clone(),
        explorer_url: network.explorer_tx_url(&tx.signature),
    })
}

fn keep(r: &LedgerRow, f: &LedgerFilter, needle: Option<&str>) -> bool {
    if !f.assets.is_empty() && !f.assets.contains(&r.asset) {
        return false;
    }
    if f.direction.is_some_and(|d| d != r.direction) {
        return false;
    }
    if let Some(n) = needle {
        let hit = |s: &str| s.to_lowercase().contains(n);
        let matched = r.note.as_deref().is_some_and(hit)
            || r.counterparty.as_deref().is_some_and(hit)
            || hit(&r.signature);
        if !matched {
            return false;
        }
    }
    true
}

fn totals(rows: &[LedgerRow]) -> LedgerTotals {
    let mut t = LedgerTotals::default();
    for r in rows {
        t.fees_sol += r.fee_lamports.map_or(0, i128::from);
        if r.direction == Direction::Internal || r.amount == 0 {
            continue;
        }
        match r.usd_value {
            Some(v) if r.direction == Direction::In => t.in_usd += v,
            Some(v) => t.out_usd -= v,
            None => t.unpriced_rows += 1,
        }
    }
    t
}

/// A row's USD price and its source.
type Priced = (Option<f64>, &'static str);

/// Per-call memo of (asset, date) → (price, source).
struct PriceCache<'a> {
    app: &'a AppDb,
    ledger: &'a LedgerDb,
    network: Network,
    memo: HashMap<(String, Option<String>), Priced>,
}

impl<'a> PriceCache<'a> {
    fn new(app: &'a AppDb, ledger: &'a LedgerDb, network: Network) -> Self {
        Self {
            app,
            ledger,
            network,
            memo: HashMap::new(),
        }
    }

    /// `usd_for`'s price and source; otherwise for SOL "unavailable" (marked so, or no block
    /// time to price by) or "pending", and "none" for tokens outside the registry.
    fn get(&mut self, asset: &str, block_time: Option<i64>) -> Result<Priced, WalletError> {
        let date = block_time.and_then(|t| {
            chrono::DateTime::from_timestamp(t, 0).map(|d| d.format("%Y-%m-%d").to_string())
        });
        let key = (asset.to_string(), date);
        if let Some(v) = self.memo.get(&key) {
            return Ok(*v);
        }
        let date = key.1.as_deref();
        let v = match prices::usd_for(asset, self.network, date.unwrap_or(""), self.app) {
            Some((p, src)) => (Some(p), src),
            None if asset == SOL_ASSET => match date {
                None => (None, "unavailable"),
                Some(d) => match self.ledger.get_price_status(d)?.as_deref() {
                    Some("unavailable") => (None, "unavailable"),
                    _ => (None, "pending"),
                },
            },
            None => (None, "none"),
        };
        self.memo.insert(key, v);
        Ok(v)
    }
}

/// `2026-11-17T08:30:00Z`.
fn iso_utc(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0)
        .map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}

/// USD rounded to cents, never "-0.00".
fn format_usd(v: f64) -> String {
    let s = format!("{v:.2}");
    if s == "-0.00" {
        "0.00".into()
    } else {
        s
    }
}

/// Exact signed decimal of `amount / 10^decimals`, always with `decimals` fraction digits
/// (`1, 9` → `0.000000001`; `-2_500_000, 6` → `-2.500000`).
fn format_amount(amount: i128, decimals: u8) -> String {
    let sign = if amount < 0 { "-" } else { "" };
    let digits = amount.unsigned_abs().to_string();
    let d = usize::from(decimals);
    if d == 0 {
        return format!("{sign}{digits}");
    }
    let padded = format!("{digits:0>width$}", width = d + 1);
    let (int, frac) = padded.split_at(padded.len() - d);
    format!("{sign}{int}.{frac}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::AccountRow;
    use crate::derivation::DerivationScheme;
    use crate::history::{parse_transaction, Movement, TxRecord};
    use crate::network::SOL_ASSET;
    use std::collections::HashSet;

    const COINBASE: &str = "GJRs4FwHtemZ5ZE9x3FNvJ8TMwitKTh21yxdRPqn7npE";
    const OTHER: &str = "3HjXpBeynDK21YyD4fQETZsA9o3nrwSnFRxPk3aZF7yz";
    const TRADER: &str = "42EPHdqYV7ZWN694VFcm93NMj1nHCyNFkLqYJVcUTiLY";
    const V1_TRADER: &str = "8C4LPXn8hkC9WeYA4xMX5sXp6jutw1LsPyXtSvNGs1b";
    const VICTIM: &str = "86xCnPeV69n6t3DnyGvkKobf9FdN2H9oiVDdaMpo2MMY";
    const FAILED_PAYER: &str = "EMc1eifddQ1wCCpPye1kkbEwziDYugHxPDaWeiBHaH4x";
    const USDC: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
    const UNLISTED: &str = "3ghMZsrHkWKzigd2pxvuLMGMcVYJt1JjDcatsfMhpump";
    const SOL_OUT_SIG: &str =
        "2PwpLx8zADJBUsDLEry8Qm7M5BvMNi1YjHodWcDoUgru5RJsR9hHJwHYrbYH4KtTaJW3ihkHxfr6nFL4rMnFBdNY";
    const HEADER: &str = "date_utc,account_name,account_address,asset,direction,amount,fee_sol,counterparty,usd_price,usd_value,price_source,status,signature,labels,note";

    const SOL_OUT: &str = include_str!("../tests/fixtures/sol_out.json");
    const INTERNAL: &str = include_str!("../tests/fixtures/internal_sol.json");
    const SWAP: &str = include_str!("../tests/fixtures/swap_unlisted.json");
    const V1_SWAP: &str = include_str!("../tests/fixtures/v1_swap.json");
    const SPAM: &str = include_str!("../tests/fixtures/spam_airdrop.json");
    const FAILED: &str = include_str!("../tests/fixtures/failed_tx.json");

    /// Accounts (address, name, wallet id).
    const ACCOUNTS: &[(&str, &str, &str)] = &[
        (COINBASE, "Main", "w1"),
        (OTHER, "Savings", "w1"),
        (TRADER, "Trader", "w2"),
        (V1_TRADER, "Jup", "w2"),
        (VICTIM, "Victim", "w3"),
        (FAILED_PAYER, "Payer", "w3"),
    ];

    struct Env {
        app: AppDb,
        ledger: LedgerDb,
    }

    fn env(fixtures: &[&str]) -> Env {
        let app = AppDb::open_in_memory().unwrap();
        for (i, (addr, name, wallet)) in ACCOUNTS.iter().enumerate() {
            app.upsert_wallet(wallet, wallet, 0).unwrap();
            app.insert_account(&AccountRow {
                address: addr.to_string(),
                wallet_id: wallet.to_string(),
                scheme: DerivationScheme::Standard(i as u32),
                name: name.to_string(),
                hidden: false,
            })
            .unwrap();
        }
        let owned: HashSet<String> = ACCOUNTS.iter().map(|a| a.0.to_string()).collect();
        let ledger = LedgerDb::open_in_memory().unwrap();
        for f in fixtures {
            let v: serde_json::Value = serde_json::from_str(f).unwrap();
            let (rec, ms) = parse_transaction(&v, &owned, Network::Mainnet).unwrap();
            ledger.insert_transaction(&rec, &ms).unwrap();
        }
        Env { app, ledger }
    }

    fn all() -> LedgerFilter {
        LedgerFilter {
            limit: 100,
            ..Default::default()
        }
    }

    fn run(e: &Env, f: &LedgerFilter) -> (Vec<LedgerRow>, LedgerTotals, usize) {
        query(&e.app, &e.ledger, Network::Mainnet, f).unwrap()
    }

    fn csv_of(e: &Env, f: &LedgerFilter) -> (String, usize) {
        let mut buf = Vec::new();
        let n = export_csv(&e.app, &e.ledger, Network::Mainnet, f, &mut buf).unwrap();
        (String::from_utf8(buf).unwrap(), n)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn all_view_merges_internal_pair() {
        let e = env(&[INTERNAL]);
        let (rows, _, total) = run(&e, &all());
        assert_eq!(total, 1);
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(r.account, COINBASE);
        assert_eq!(r.account_name, "Main");
        assert_eq!(r.to_account.as_deref(), Some(OTHER));
        assert_eq!(r.direction, Direction::Internal);
        assert_eq!(r.amount, -690_607_735);
        assert_eq!(r.asset, SOL_ASSET);
        assert_eq!(r.symbol, "SOL");
        assert_eq!(r.fee_lamports, Some(8000));
        assert!(r.success);
        assert_eq!(
            r.explorer_url,
            format!("https://explorer.solana.com/tx/{}", r.signature)
        );
    }

    #[test]
    fn account_filter_shows_receiving_side() {
        let e = env(&[INTERNAL]);
        let f = LedgerFilter {
            accounts: vec![OTHER.into()],
            ..all()
        };
        let (rows, _, total) = run(&e, &f);
        assert_eq!(total, 1);
        let r = &rows[0];
        assert_eq!(r.account, OTHER);
        assert_eq!(r.account_name, "Savings");
        assert_eq!(r.to_account, None);
        assert_eq!(r.direction, Direction::Internal);
        assert_eq!(r.amount, 690_607_735);
        assert_eq!(r.counterparty.as_deref(), Some(COINBASE));
        // The receiver did not pay the fee.
        assert_eq!(r.fee_lamports, None);

        // The sender's own view shows its side, with the fee.
        let f = LedgerFilter {
            accounts: vec![COINBASE.into()],
            ..all()
        };
        let (rows, _, _) = run(&e, &f);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].amount, -690_607_735);
        assert_eq!(rows[0].fee_lamports, Some(8000));
        assert_eq!(rows[0].to_account, None);
    }

    #[test]
    fn spam_hidden_by_default() {
        let e = env(&[SPAM, SOL_OUT]);
        let (rows, _, total) = run(&e, &all());
        assert_eq!(total, 1);
        assert_eq!(rows[0].signature, SOL_OUT_SIG);
        let f = LedgerFilter {
            show_hidden: true,
            ..all()
        };
        let (rows, _, total) = run(&e, &f);
        assert_eq!(total, 2);
        let spam = rows.iter().find(|r| r.kind == TxKind::Spam).unwrap();
        assert_eq!(spam.account, VICTIM);
        assert_eq!(spam.amount, 11);
        // Newest first: sol_out (2026-11-17) before the spam (2026-11-16).
        assert_eq!(rows[0].signature, SOL_OUT_SIG);
    }

    #[test]
    fn totals_exclude_internal_and_count_unpriced() {
        let e = env(&[SOL_OUT, INTERNAL, SWAP, V1_SWAP]);
        e.app.put_price("2026-11-17", 100.0, "coingecko").unwrap();
        let (rows, t, total) = run(&e, &all());
        // sol_out 1 + internal merged 1 + swap 2 + v1 swap 3
        assert_eq!(total, 7);
        assert_eq!(rows.len(), 7);
        // In: v1 swap USDC +142.26521 at the assumed $1 peg.
        assert!(close(t.in_usd, 142.265_21), "in_usd {}", t.in_usd);
        // Out: 1.519756839 SOL + 0.25 SOL + 0.000012415 SOL at $100.
        assert!(close(t.out_usd, 176.976_925_4), "out_usd {}", t.out_usd);
        // The two unlisted-token rows have no price.
        assert_eq!(t.unpriced_rows, 2);
        // Each signature's fee once: 8000 + 8000 + 27432 + 5000.
        assert_eq!(t.fees_sol, 48_432);

        let internal = rows
            .iter()
            .find(|r| r.direction == Direction::Internal)
            .unwrap();
        assert_eq!(internal.price_source, "coingecko");
        assert!(close(internal.usd_value.unwrap(), -69.060_773_5));
        let usdc = rows.iter().find(|r| r.asset == USDC).unwrap();
        assert_eq!(usdc.price_source, "assumed_peg");
        assert_eq!(usdc.usd_price, Some(1.0));
        assert!(close(usdc.usd_value.unwrap(), 142.265_21));
        let out = rows.iter().find(|r| r.signature == SOL_OUT_SIG).unwrap();
        assert_eq!(out.direction, Direction::Out);
        assert!(close(out.usd_value.unwrap(), -151.975_683_9));

        // Direction filter drives the totals too.
        let f = LedgerFilter {
            direction: Some(Direction::In),
            ..all()
        };
        let (rows, t, total) = run(&e, &f);
        assert!(rows.iter().all(|r| r.direction == Direction::In));
        assert_eq!(total, 2); // USDC in + unlisted token in (swap)
        assert!(close(t.out_usd, 0.0));
        assert_eq!(t.unpriced_rows, 1);
    }

    #[test]
    fn price_source_pending_unavailable_none() {
        let e = env(&[SOL_OUT, SWAP]);
        let (rows, t, _) = run(&e, &all());
        let sol = rows.iter().find(|r| r.signature == SOL_OUT_SIG).unwrap();
        assert_eq!(sol.price_source, "pending");
        assert_eq!(sol.usd_value, None);
        let token = rows.iter().find(|r| r.asset == UNLISTED).unwrap();
        assert_eq!(token.price_source, "none");
        assert_eq!(t.unpriced_rows, 3);
        e.ledger
            .set_price_status("2026-11-17", "unavailable")
            .unwrap();
        let (rows, _, _) = run(&e, &all());
        let sol = rows.iter().find(|r| r.signature == SOL_OUT_SIG).unwrap();
        assert_eq!(sol.price_source, "unavailable");
        e.app.put_price("2026-11-17", 50.0, "imported").unwrap();
        let (rows, _, _) = run(&e, &all());
        let sol = rows.iter().find(|r| r.signature == SOL_OUT_SIG).unwrap();
        assert_eq!(sol.price_source, "imported");
        assert_eq!(sol.usd_price, Some(50.0));
    }

    #[test]
    fn text_search_matches_note() {
        let e = env(&[SOL_OUT, INTERNAL, SWAP]);
        set_note(&e.ledger, SOL_OUT_SIG, "Rent for March").unwrap();
        let f = LedgerFilter {
            text: Some("march".into()),
            ..all()
        };
        let (rows, _, total) = run(&e, &f);
        assert_eq!(total, 1);
        assert_eq!(rows[0].signature, SOL_OUT_SIG);
        assert_eq!(rows[0].note.as_deref(), Some("Rent for March"));

        // Counterparty and signature also match.
        let f = LedgerFilter {
            text: Some("8thpcZy3".into()),
            ..all()
        };
        assert_eq!(run(&e, &f).2, 1);
        let f = LedgerFilter {
            text: Some(SOL_OUT_SIG[..10].into()),
            ..all()
        };
        assert_eq!(run(&e, &f).2, 1);

        // An empty note deletes it.
        set_note(&e.ledger, SOL_OUT_SIG, "").unwrap();
        let f = LedgerFilter {
            text: Some("march".into()),
            ..all()
        };
        assert_eq!(run(&e, &f).2, 0);
    }

    #[test]
    fn labels_filter_and_list() {
        let e = env(&[SOL_OUT, SWAP]);
        add_label(&e.ledger, SOL_OUT_SIG, "rent").unwrap();
        add_label(&e.ledger, SOL_OUT_SIG, "business").unwrap();
        add_label(&e.ledger, SOL_OUT_SIG, "rent").unwrap();
        assert_eq!(all_labels(&e.ledger).unwrap(), vec!["business", "rent"]);
        let f = LedgerFilter {
            label: Some("rent".into()),
            ..all()
        };
        let (rows, _, total) = run(&e, &f);
        assert_eq!(total, 1);
        assert_eq!(rows[0].labels, vec!["business", "rent"]);
        remove_label(&e.ledger, SOL_OUT_SIG, "rent").unwrap();
        assert_eq!(run(&e, &f).2, 0);
        assert_eq!(all_labels(&e.ledger).unwrap(), vec!["business"]);
    }

    #[test]
    fn filters_assets_time_and_pagination() {
        let e = env(&[SOL_OUT, INTERNAL, SWAP, V1_SWAP]);
        let f = LedgerFilter {
            assets: vec![USDC.into()],
            ..all()
        };
        assert_eq!(run(&e, &f).2, 1);
        // internal_sol is the oldest (08:52:51 = 1794905571).
        let f = LedgerFilter {
            to: Some(1_794_905_571),
            ..all()
        };
        let (rows, _, total) = run(&e, &f);
        assert_eq!(total, 1);
        assert_eq!(rows[0].direction, Direction::Internal);
        let f = LedgerFilter {
            from: Some(1_794_905_572),
            ..all()
        };
        assert_eq!(run(&e, &f).2, 6);

        let (every, full_totals, _) = run(&e, &all());
        let f = LedgerFilter {
            limit: 3,
            offset: 2,
            ..all()
        };
        let (page, t, total) = run(&e, &f);
        assert_eq!(total, 7);
        assert_eq!(page, every[2..5].to_vec());
        // Totals cover the whole filtered set, not just the page.
        assert_eq!(t, full_totals);
        // Newest first.
        let times: Vec<_> = every.iter().map(|r| r.block_time.unwrap()).collect();
        assert!(times.windows(2).all(|w| w[0] >= w[1]));
    }

    #[test]
    fn sorts_by_date_amount_and_usd() {
        let e = env(&[SOL_OUT, INTERNAL, SWAP, V1_SWAP]);
        let by = |sort| run(&e, &LedgerFilter { sort, ..all() }).0;
        let newest = by(LedgerSort::DateDesc);
        assert_eq!(newest, run(&e, &all()).0);

        let mut oldest = by(LedgerSort::DateAsc);
        let times: Vec<_> = oldest.iter().map(|r| r.block_time.unwrap()).collect();
        assert!(times.windows(2).all(|w| w[0] <= w[1]));
        oldest.sort_by_key(rowkey);
        let mut same = newest.clone();
        same.sort_by_key(rowkey);
        assert_eq!(oldest, same, "same rows, other order");

        let big = by(LedgerSort::AmountDesc);
        let mags: Vec<f64> = big.iter().map(magnitude).collect();
        assert!(mags.windows(2).all(|w| w[0] >= w[1]), "{mags:?}");
        let small = by(LedgerSort::AmountAsc);
        let mags: Vec<f64> = small.iter().map(magnitude).collect();
        assert!(mags.windows(2).all(|w| w[0] <= w[1]), "{mags:?}");

        for (sort, desc) in [(LedgerSort::UsdDesc, true), (LedgerSort::UsdAsc, false)] {
            let rows = by(sort);
            let usd: Vec<Option<f64>> = rows.iter().map(|r| r.usd_value.map(f64::abs)).collect();
            let priced = usd.iter().take_while(|u| u.is_some()).count();
            assert!(
                usd[priced..].iter().all(Option::is_none),
                "unpriced last: {usd:?}"
            );
            let vals: Vec<f64> = usd[..priced].iter().map(|u| u.unwrap()).collect();
            assert!(vals
                .windows(2)
                .all(|w| if desc { w[0] >= w[1] } else { w[0] <= w[1] }));
        }

        // Paging cuts the sorted list.
        let f = LedgerFilter {
            sort: LedgerSort::AmountDesc,
            limit: 2,
            offset: 1,
            ..all()
        };
        assert_eq!(run(&e, &f).0, big[1..3].to_vec());
    }

    fn rowkey(r: &LedgerRow) -> (String, String, String) {
        (r.signature.clone(), r.account.clone(), r.asset.clone())
    }

    #[test]
    fn sort_parses_from_camel_case() {
        let f: LedgerFilter = serde_json::from_str(r#"{"sort":"amountDesc"}"#).unwrap();
        assert_eq!(f.sort, LedgerSort::AmountDesc);
        let f: LedgerFilter = serde_json::from_str("{}").unwrap();
        assert_eq!(f.sort, LedgerSort::DateDesc);
    }

    #[test]
    fn failed_tx_keeps_fee_row() {
        let e = env(&[FAILED]);
        let (rows, t, total) = run(&e, &all());
        assert_eq!(total, 1);
        let r = &rows[0];
        assert!(!r.success);
        assert_eq!(r.account, FAILED_PAYER);
        assert_eq!(r.asset, SOL_ASSET);
        assert_eq!(r.amount, 0);
        assert_eq!(r.fee_lamports, Some(5001));
        assert_eq!(t.fees_sol, 5001);
        assert_eq!(t.unpriced_rows, 0);
        let (csv, n) = csv_of(&e, &all());
        assert_eq!(n, 1);
        let line = csv.lines().nth(1).unwrap();
        assert!(
            line.starts_with("2026-11-17T09:10:37Z,Payer,EMc1eifddQ1wCCpPye1kkbEwziDYugHxPDaWeiBHaH4x,SOL,out,0.000000000,0.000005001,"),
            "{line}"
        );
        assert!(line.contains(",failed,"), "{line}");
    }

    #[test]
    fn removed_wallet_and_unknown_account_names() {
        let e = env(&[SWAP]);
        e.app.mark_wallet_removed("w2").unwrap();
        let (rows, _, _) = run(&e, &all());
        assert!(rows
            .iter()
            .all(|r| r.account_name == "Trader (removed wallet)"));

        // A movement for an address the app does not know: name falls back to the address.
        let stranger = "Stranger1111111111111111111111111111111111";
        let rec = TxRecord {
            signature: "sigX".into(),
            slot: 1,
            block_time: Some(0),
            fee_lamports: 5000,
            fee_payer: stranger.into(),
            success: true,
            kind: TxKind::Transfer,
        };
        let m = Movement {
            signature: "sigX".into(),
            account: stranger.into(),
            asset: SOL_ASSET.into(),
            decimals: 9,
            amount: 5,
            counterparty: None,
            internal: false,
        };
        e.ledger.insert_transaction(&rec, &[m]).unwrap();
        let (rows, _, _) = run(&e, &all());
        let r = rows.iter().find(|r| r.signature == "sigX").unwrap();
        assert_eq!(r.account_name, stranger);
        // Fee payer is not an owned account: no fee shown.
        assert_eq!(r.fee_lamports, None);
    }

    #[test]
    fn unlisted_symbol_prefixed() {
        let e = env(&[SWAP]);
        let (rows, _, _) = run(&e, &all());
        let token = rows.iter().find(|r| r.asset == UNLISTED).unwrap();
        assert_eq!(token.symbol, format!("UNVERIFIED:{UNLISTED}"));
        assert_eq!(token.direction, Direction::In);
        let sol = rows.iter().find(|r| r.asset == SOL_ASSET).unwrap();
        assert_eq!(sol.symbol, "SOL");
        // The trader paid: the fee sits on its SOL row only.
        assert_eq!(sol.fee_lamports, Some(27_432));
        assert_eq!(token.fee_lamports, None);
    }

    #[test]
    fn csv_header_exact() {
        let e = env(&[]);
        let (csv, n) = csv_of(&e, &all());
        assert_eq!(n, 0);
        assert_eq!(csv, format!("{HEADER}\n"));
    }

    #[test]
    fn csv_amount_precision() {
        let e = env(&[]);
        let rec = |sig: &str, t: i64| TxRecord {
            signature: sig.into(),
            slot: 1,
            block_time: Some(t),
            fee_lamports: 5000,
            fee_payer: COINBASE.into(),
            success: true,
            kind: TxKind::Transfer,
        };
        let mv = |sig: &str, asset: &str, decimals: u8, amount: i128| Movement {
            signature: sig.into(),
            account: COINBASE.into(),
            asset: asset.into(),
            decimals,
            amount,
            counterparty: Some(OTHER.into()),
            internal: false,
        };
        e.ledger
            .insert_transaction(&rec("s1", 1_794_904_200), &[mv("s1", SOL_ASSET, 9, 1)])
            .unwrap();
        e.ledger
            .insert_transaction(&rec("s2", 1_794_904_300), &[mv("s2", USDC, 6, -2_500_000)])
            .unwrap();
        let (csv, n) = csv_of(&e, &all());
        assert_eq!(n, 2);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], HEADER);
        // Oldest first.
        assert_eq!(
            lines[1],
            format!("2026-11-17T08:30:00Z,Main,{COINBASE},SOL,in,0.000000001,0.000005000,{OTHER},,,pending,success,s1,,")
        );
        assert_eq!(
            lines[2],
            format!("2026-11-17T08:31:40Z,Main,{COINBASE},USDC,out,-2.500000,0.000005000,{OTHER},1,-2.50,assumed_peg,success,s2,,")
        );
    }

    #[test]
    fn csv_unmerged_quoted_and_all_pages() {
        let e = env(&[SOL_OUT, INTERNAL, SWAP, V1_SWAP]);
        e.app.put_price("2026-11-17", 100.0, "coingecko").unwrap();
        set_note(&e.ledger, SOL_OUT_SIG, "paid \"Bob\", rent").unwrap();
        add_label(&e.ledger, SOL_OUT_SIG, "rent").unwrap();
        add_label(&e.ledger, SOL_OUT_SIG, "business").unwrap();
        let f = LedgerFilter { limit: 1, ..all() };
        let (csv, n) = csv_of(&e, &f);
        println!("{csv}");
        // Internal pair unmerged (2 rows) and no pagination: 1 + 2 + 2 + 3.
        assert_eq!(n, 8);
        let mut rdr = csv::Reader::from_reader(csv.as_bytes());
        let recs: Vec<csv::StringRecord> = rdr.records().map(|r| r.unwrap()).collect();
        assert_eq!(recs.len(), 8);
        let internal: Vec<_> = recs.iter().filter(|r| &r[4] == "internal").collect();
        assert_eq!(internal.len(), 2);
        assert_eq!(&internal[0][1], "Main");
        assert_eq!(&internal[0][5], "-0.690607735");
        assert_eq!(&internal[0][6], "0.000008000");
        assert_eq!(&internal[1][1], "Savings");
        assert_eq!(&internal[1][5], "0.690607735");
        assert_eq!(&internal[1][6], "");
        let out = recs.iter().find(|r| &r[12] == SOL_OUT_SIG).unwrap();
        assert_eq!(&out[0], "2026-11-17T09:00:51Z");
        assert_eq!(&out[5], "-1.519756839");
        assert_eq!(&out[8], "100");
        assert_eq!(&out[9], "-151.98");
        assert_eq!(&out[10], "coingecko");
        assert_eq!(&out[13], "business;rent");
        assert_eq!(&out[14], "paid \"Bob\", rent");
        let token = recs.iter().find(|r| &r[5] == "236452.443180").unwrap();
        assert_eq!(&token[3], &format!("UNVERIFIED:{UNLISTED}"));
        assert_eq!(&token[10], "none");
        // Oldest first.
        let dates: Vec<&str> = recs.iter().map(|r| r.get(0).unwrap()).collect();
        assert!(dates.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn decimal_formatting() {
        assert_eq!(format_amount(1, 9), "0.000000001");
        assert_eq!(format_amount(-2_500_000, 6), "-2.500000");
        assert_eq!(format_amount(0, 9), "0.000000000");
        assert_eq!(format_amount(-7, 0), "-7");
        assert_eq!(format_amount(12_345_678_901, 9), "12.345678901");
        assert_eq!(format_amount(i128::MIN, 0), i128::MIN.to_string());
    }
}
