//! History sync: pulls every transaction touching the owned addresses (and
//! their token accounts) into the ledger DB. Resumable after crashes and rate
//! limits; never inserts a transaction twice.

use std::collections::HashSet;
use std::future::Future;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::db::{LedgerDb, PendingReason, SyncState, TokenAccountRow};
use crate::history::parse_transaction;
use crate::network::Network;
use crate::rpc::{RpcClient, SignatureInfo, TokenAccount};
use crate::tokens::TokenProgram;
use crate::WalletError;

/// Signatures per `getSignaturesForAddress` page (the RPC maximum).
pub const PAGE_SIZE: usize = 1000;

/// The chain reads sync needs. Implemented by `RpcClient`; fakes in tests.
pub trait ChainSource {
    fn get_signatures_for_address(
        &self,
        addr: &str,
        before: Option<&str>,
        until: Option<&str>,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<SignatureInfo>, WalletError>> + Send;

    fn get_transaction(
        &self,
        sig: &str,
    ) -> impl Future<Output = Result<Option<Value>, WalletError>> + Send;

    fn get_token_accounts_by_owner(
        &self,
        owner: &str,
        program: TokenProgram,
    ) -> impl Future<Output = Result<Vec<TokenAccount>, WalletError>> + Send;
}

impl ChainSource for RpcClient {
    async fn get_signatures_for_address(
        &self,
        addr: &str,
        before: Option<&str>,
        until: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SignatureInfo>, WalletError> {
        RpcClient::get_signatures_for_address(self, addr, before, until, limit).await
    }

    async fn get_transaction(&self, sig: &str) -> Result<Option<Value>, WalletError> {
        RpcClient::get_transaction(self, sig).await
    }

    async fn get_token_accounts_by_owner(
        &self,
        owner: &str,
        program: TokenProgram,
    ) -> Result<Vec<TokenAccount>, WalletError> {
        RpcClient::get_token_accounts_by_owner(self, owner, program).await
    }
}

/// Emitted after every signature page.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncProgress {
    /// Address (owner or token account) whose page was just processed.
    pub address: String,
    /// Non-empty pages processed for this address in this run.
    pub pages: u32,
    /// Signatures of this address handled in this run (new, already stored
    /// or skipped). 0 when the address has just started.
    pub checked: usize,
    /// Transactions newly stored in this run so far (all addresses).
    pub new_transactions: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    /// Transactions newly inserted in this run.
    pub new_transactions: usize,
    /// Addresses (owners and token accounts) fully synced in this run.
    pub addresses_synced: usize,
    /// True when the run stopped early because the RPC rate-limited us.
    pub incomplete: bool,
    /// Fetch attempts in this run (new or retried signatures) whose
    /// transaction was unavailable (`None`) or failed to parse. Each such
    /// signature is kept in `pending_sigs` and retried on every later sync.
    pub skipped: usize,
    /// Rows left in `pending_sigs` when the run ended.
    pub pending: usize,
}

/// Syncs the history of every owned address and all its token accounts,
/// including closed ones.
pub async fn sync_all(
    chain: &(impl ChainSource + Sync),
    db: &LedgerDb,
    owned: &HashSet<String>,
    network: Network,
    progress: impl Fn(SyncProgress) + Send + Sync,
) -> Result<SyncReport, WalletError> {
    sync_with_page_size(chain, db, owned, network, progress, PAGE_SIZE).await
}

/// `sync_all` with a configurable page size (tests use tiny pages).
///
/// Order of a run:
/// 1. Retry every row of `pending_sigs`.
/// 2. Record each owner's current token accounts (both programs) in
///    `token_accounts`.
/// 3. Sync each owner, then every known token account of the owners
///    (current, or found in stored transactions' token balances, so closed
///    ones too), repeating until a pass discovers no new token account.
///
/// Checkpoint rules (see `SyncState`), chosen so a crash or rate limit
/// between any two calls never skips a signature:
/// - Every page's transactions are fetched and inserted (or recorded as
///   pending) *before* the checkpoint covering that page is written.
/// - Backfill (`before = oldest_sig`, toward the past) advances `oldest_sig`
///   after every page; an empty page sets `backfill_done`. On a first sync it
///   also sets `newest_sig` from the first page.
/// - The forward pass (`until = newest_sig`, newest-first, paged by `before`)
///   stops only on an empty page (providers may cap `limit`, so a short page
///   proves nothing) and only moves `newest_sig` once the whole gap down to
///   the old `newest_sig` has been stored. Interrupted, it is redone from the
///   top next run; already-stored signatures are skipped via
///   `has_transaction` without a `get_transaction` call.
pub(crate) async fn sync_with_page_size(
    chain: &(impl ChainSource + Sync),
    db: &LedgerDb,
    owned: &HashSet<String>,
    network: Network,
    progress: impl Fn(SyncProgress) + Send + Sync,
    page_size: usize,
) -> Result<SyncReport, WalletError> {
    let mut run = Run {
        chain,
        db,
        owned,
        network,
        progress: &progress,
        page_size: page_size.max(1),
        seen: HashSet::new(),
        reparsed: HashSet::new(),
        report: SyncReport::default(),
        checked: 0,
    };
    match run.run().await {
        Ok(()) => {}
        Err(WalletError::RateLimited) => run.report.incomplete = true,
        Err(e) => return Err(e),
    }
    run.report.pending = db.pending_count()?;
    Ok(run.report)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

struct Run<'a, C, F> {
    chain: &'a C,
    db: &'a LedgerDb,
    owned: &'a HashSet<String>,
    network: Network,
    progress: &'a F,
    page_size: usize,
    /// Signatures already handled in this run, across all addresses.
    seen: HashSet<String>,
    /// Stored signatures re-parsed in this run (see `refresh_if_missing`).
    reparsed: HashSet<String>,
    report: SyncReport,
    /// Signatures of the address being synced handled so far (for progress).
    checked: usize,
}

impl<C: ChainSource + Sync, F: Fn(SyncProgress) + Sync> Run<'_, C, F> {
    async fn run(&mut self) -> Result<(), WalletError> {
        self.retry_pending().await?;
        self.sync_owners().await
    }

    async fn retry_pending(&mut self) -> Result<(), WalletError> {
        for p in self.db.pending_sigs()? {
            if !self.seen.insert(p.signature.clone()) {
                continue;
            }
            if self.db.has_transaction(&p.signature)? {
                self.db.remove_pending_sig(&p.signature)?;
                self.refresh_if_missing(&p.signature, &p.address).await?;
                continue;
            }
            self.fetch_and_store(&p.signature, &p.address).await?;
        }
        Ok(())
    }

    async fn sync_owners(&mut self) -> Result<(), WalletError> {
        let mut owners: Vec<String> = self.owned.iter().cloned().collect();
        owners.sort();
        for owner in &owners {
            for program in [TokenProgram::Classic, TokenProgram::Token2022] {
                let accounts = self
                    .chain
                    .get_token_accounts_by_owner(owner, program)
                    .await?;
                for a in accounts {
                    self.db.upsert_token_account(&TokenAccountRow {
                        address: a.address,
                        owner: owner.clone(),
                        mint: a.mint,
                        program: program.program_id().to_string(),
                    })?;
                }
            }
        }

        let mut synced: HashSet<String> = HashSet::new();
        let mut todo = owners.clone();
        // Syncing an address can reveal more token accounts (from stored
        // transactions' token balances); loop until none are new.
        while !todo.is_empty() {
            for addr in todo {
                if synced.insert(addr.clone()) {
                    self.sync_address(&addr).await?;
                    self.report.addresses_synced += 1;
                }
            }
            todo = Vec::new();
            for owner in &owners {
                for t in self.db.token_accounts_for(owner)? {
                    if !synced.contains(&t.address) && !todo.contains(&t.address) {
                        todo.push(t.address);
                    }
                }
            }
        }
        Ok(())
    }

    async fn sync_address(&mut self, addr: &str) -> Result<(), WalletError> {
        let mut state = self.db.sync_state(addr)?.unwrap_or(SyncState {
            newest_sig: None,
            oldest_sig: None,
            backfill_done: false,
        });
        let mut pages = 0u32;
        self.checked = 0;
        self.emit(addr, pages);

        // Forward: everything newer than `newest_sig`. Skipped on a first
        // sync, whose backfill starts at the top anyway.
        if state.newest_sig.is_some() || state.backfill_done {
            let until = state.newest_sig.clone();
            let mut before: Option<String> = None;
            let mut newest_seen: Option<String> = None;
            loop {
                let page = self
                    .chain
                    .get_signatures_for_address(
                        addr,
                        before.as_deref(),
                        until.as_deref(),
                        self.page_size,
                    )
                    .await?;
                let Some(last) = page.last() else { break };
                self.store_page(addr, pages, &page).await?;
                newest_seen.get_or_insert_with(|| page[0].signature.clone());
                pages += 1;
                self.emit(addr, pages);
                before = Some(last.signature.clone());
            }
            if let Some(newest) = newest_seen {
                state.newest_sig = Some(newest);
                self.db.set_sync_state(addr, &state)?;
            }
        }

        // Backfill: toward the past from `oldest_sig` until an empty page.
        while !state.backfill_done {
            let page = self
                .chain
                .get_signatures_for_address(addr, state.oldest_sig.as_deref(), None, self.page_size)
                .await?;
            match page.last() {
                None => state.backfill_done = true,
                Some(last) => {
                    self.store_page(addr, pages, &page).await?;
                    if state.newest_sig.is_none() {
                        state.newest_sig = Some(page[0].signature.clone());
                    }
                    state.oldest_sig = Some(last.signature.clone());
                    pages += 1;
                }
            }
            self.db.set_sync_state(addr, &state)?;
            if !state.backfill_done {
                self.emit(addr, pages);
            }
        }
        Ok(())
    }

    /// Stores every signature of a page not yet handled in this run or
    /// already in the DB. An already-stored one is re-parsed if it lacks
    /// the movements of `addr`'s owner (see `refresh_if_missing`).
    async fn store_page(
        &mut self,
        addr: &str,
        pages: u32,
        page: &[SignatureInfo],
    ) -> Result<(), WalletError> {
        for info in page {
            self.store_one(addr, &info.signature).await?;
            self.checked += 1;
            self.emit(addr, pages);
        }
        Ok(())
    }

    async fn store_one(&mut self, addr: &str, sig: &str) -> Result<(), WalletError> {
        if self.db.has_transaction(sig)? {
            self.seen.insert(sig.to_string());
            return self.refresh_if_missing(sig, addr).await;
        }
        if !self.seen.insert(sig.to_string()) {
            return Ok(());
        }
        self.fetch_and_store(sig, addr).await
    }

    /// `sig` is stored and appears in `addr`'s signature list, so it touched
    /// `addr`'s owner. If it has no movement of that owner, it was parsed
    /// before the owner was ours: fetch and parse it again with the current
    /// owned set and replace its movements (this also marks the other
    /// side's movement internal). Notes and labels are kept. At most once
    /// per signature per run; an unavailable or unparseable re-fetch leaves
    /// the stored version.
    async fn refresh_if_missing(&mut self, sig: &str, addr: &str) -> Result<(), WalletError> {
        let owner = if self.owned.contains(addr) {
            Some(addr.to_string())
        } else {
            self.db.token_account_owner(addr)?
        };
        let Some(owner) = owner.filter(|o| self.owned.contains(o)) else {
            return Ok(());
        };
        if self.reparsed.contains(sig) || self.db.has_movement_for(sig, &owner)? {
            return Ok(());
        }
        self.reparsed.insert(sig.to_string());
        let Some(tx) = self.chain.get_transaction(sig).await? else {
            return Ok(());
        };
        if let Ok((record, movements)) = parse_transaction(&tx, self.owned, self.network) {
            if record.signature == sig {
                self.db.replace_movements(sig, &record, &movements)?;
                self.record_token_accounts(&tx)?;
            }
        }
        Ok(())
    }

    /// Fetches, parses and stores one transaction. An unavailable or
    /// unparseable one goes to `pending_sigs` (never fatal); a stored one
    /// leaves it.
    async fn fetch_and_store(&mut self, sig: &str, addr: &str) -> Result<(), WalletError> {
        let Some(tx) = self.chain.get_transaction(sig).await? else {
            return self.mark_pending(sig, addr, PendingReason::Unavailable);
        };
        match parse_transaction(&tx, self.owned, self.network) {
            // A record under another signature would never satisfy
            // `has_transaction(sig)`; treat it as unparseable.
            Ok((record, movements)) if record.signature == sig => {
                if self.db.insert_transaction(&record, &movements)? {
                    self.report.new_transactions += 1;
                }
                self.record_token_accounts(&tx)?;
                self.db.remove_pending_sig(sig)
            }
            _ => self.mark_pending(sig, addr, PendingReason::ParseError),
        }
    }

    fn mark_pending(
        &mut self,
        sig: &str,
        addr: &str,
        reason: PendingReason,
    ) -> Result<(), WalletError> {
        self.report.skipped += 1;
        self.db.upsert_pending_sig(sig, addr, reason, unix_now())
    }

    /// Remembers every token account of an owned owner that appears in the
    /// transaction's token balances (so closed accounts stay known).
    fn record_token_accounts(&self, tx: &Value) -> Result<(), WalletError> {
        let Some(keys) = tx
            .pointer("/transaction/message/accountKeys")
            .and_then(Value::as_array)
        else {
            return Ok(());
        };
        for field in ["/meta/preTokenBalances", "/meta/postTokenBalances"] {
            let Some(entries) = tx.pointer(field).and_then(Value::as_array) else {
                continue;
            };
            for e in entries {
                let owner = e.get("owner").and_then(Value::as_str);
                let Some(owner) = owner.filter(|o| self.owned.contains(*o)) else {
                    continue;
                };
                let address = e
                    .get("accountIndex")
                    .and_then(Value::as_u64)
                    .and_then(|i| keys.get(usize::try_from(i).ok()?))
                    .and_then(|k| k.get("pubkey"))
                    .and_then(Value::as_str);
                let mint = e.get("mint").and_then(Value::as_str);
                let (Some(address), Some(mint)) = (address, mint) else {
                    continue;
                };
                if address == owner {
                    continue;
                }
                self.db.upsert_token_account(&TokenAccountRow {
                    address: address.to_owned(),
                    owner: owner.to_owned(),
                    mint: mint.to_owned(),
                    program: e
                        .get("programId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                })?;
            }
        }
        Ok(())
    }

    fn emit(&self, addr: &str, pages: u32) {
        (self.progress)(SyncProgress {
            address: addr.to_string(),
            pages,
            checked: self.checked,
            new_transactions: self.report.new_transactions,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Mutex;

    const OWNER: &str = "Owner1111111111111111111111111111111111111";
    const PAYER: &str = "Payer1111111111111111111111111111111111111";
    const ATA: &str = "Ata11111111111111111111111111111111111111";
    const MINT: &str = "Mint1111111111111111111111111111111111111";

    /// In-memory chain. Signature lists are newest-first, like the RPC.
    #[derive(Default)]
    struct FakeChain {
        sigs: Mutex<HashMap<String, Vec<SignatureInfo>>>,
        txs: Mutex<HashMap<String, Value>>,
        token_accounts: HashMap<String, Vec<TokenAccount>>,
        /// 1-based index of the `getSignaturesForAddress` call that returns
        /// `RateLimited` (once).
        rate_limit_on_call: Mutex<Option<u32>>,
        /// 1-based index of the `getTransaction` call that returns
        /// `RateLimited` (once).
        tx_rate_limit_on_call: Mutex<Option<u32>>,
        /// Like providers that cap `limit`: pages hold at most `limit - 1`.
        cap_pages: bool,
        sig_calls: Mutex<u32>,
        tx_calls: Mutex<u32>,
    }

    impl FakeChain {
        /// Adds a transaction on `addrs`, newer than everything already there.
        fn push_tx(&self, sig: &str, addrs: &[&str], tx: Value) {
            let mut sigs = self.sigs.lock().unwrap();
            for a in addrs {
                sigs.entry(a.to_string()).or_default().insert(
                    0,
                    SignatureInfo {
                        signature: sig.to_string(),
                        slot: 0,
                        block_time: None,
                        err: false,
                    },
                );
            }
            self.txs.lock().unwrap().insert(sig.to_string(), tx);
        }

        fn tx_calls(&self) -> u32 {
            *self.tx_calls.lock().unwrap()
        }
    }

    impl ChainSource for FakeChain {
        async fn get_signatures_for_address(
            &self,
            addr: &str,
            before: Option<&str>,
            until: Option<&str>,
            limit: usize,
        ) -> Result<Vec<SignatureInfo>, WalletError> {
            let n = {
                let mut c = self.sig_calls.lock().unwrap();
                *c += 1;
                *c
            };
            {
                let mut rl = self.rate_limit_on_call.lock().unwrap();
                if *rl == Some(n) {
                    *rl = None;
                    return Err(WalletError::RateLimited);
                }
            }
            let sigs = self.sigs.lock().unwrap();
            let list = sigs.get(addr).cloned().unwrap_or_default();
            let pos = |s: &str| list.iter().position(|i| i.signature == s);
            let start = match before {
                Some(b) => pos(b).map(|p| p + 1).unwrap_or(list.len()),
                None => 0,
            };
            let end = until.and_then(pos).unwrap_or(list.len());
            let take = if self.cap_pages {
                limit.saturating_sub(1).max(1)
            } else {
                limit
            };
            Ok(list[start..end.max(start)]
                .iter()
                .take(take)
                .cloned()
                .collect())
        }

        async fn get_transaction(&self, sig: &str) -> Result<Option<Value>, WalletError> {
            let n = {
                let mut c = self.tx_calls.lock().unwrap();
                *c += 1;
                *c
            };
            {
                let mut rl = self.tx_rate_limit_on_call.lock().unwrap();
                if *rl == Some(n) {
                    *rl = None;
                    return Err(WalletError::RateLimited);
                }
            }
            Ok(self.txs.lock().unwrap().get(sig).cloned())
        }

        async fn get_token_accounts_by_owner(
            &self,
            owner: &str,
            program: TokenProgram,
        ) -> Result<Vec<TokenAccount>, WalletError> {
            Ok(match program {
                TokenProgram::Classic => {
                    self.token_accounts.get(owner).cloned().unwrap_or_default()
                }
                TokenProgram::Token2022 => Vec::new(),
            })
        }
    }

    /// PAYER sends `amount` lamports to OWNER.
    fn sol_tx(sig: &str, amount: u64) -> Value {
        json!({
            "slot": 1,
            "blockTime": 1_700_000_000,
            "meta": {
                "err": null,
                "fee": 5000,
                "preBalances": [10_000_000_000u64, 0],
                "postBalances": [10_000_000_000u64 - 5000 - amount, amount],
                "preTokenBalances": [],
                "postTokenBalances": []
            },
            "transaction": {
                "signatures": [sig],
                "message": {
                    "accountKeys": [
                        {"pubkey": PAYER, "signer": true},
                        {"pubkey": OWNER, "signer": false}
                    ],
                    "instructions": [{"programId": "11111111111111111111111111111111"}]
                }
            }
        })
    }

    /// PAYER sends 100 units of MINT into OWNER's token account `ata`; OWNER
    /// itself is not in the account keys.
    fn token_tx(sig: &str) -> Value {
        token_tx_to(sig, ATA)
    }

    fn token_tx_to(sig: &str, ata: &str) -> Value {
        let bal = |amount: &str| {
            json!([{
                "accountIndex": 1,
                "mint": MINT,
                "owner": OWNER,
                "uiTokenAmount": {"amount": amount, "decimals": 6}
            }])
        };
        json!({
            "slot": 2,
            "blockTime": 1_700_000_100,
            "meta": {
                "err": null,
                "fee": 5000,
                "preBalances": [10_000_000_000u64, 2_039_280],
                "postBalances": [10_000_000_000u64 - 5000, 2_039_280],
                "preTokenBalances": bal("0"),
                "postTokenBalances": bal("100")
            },
            "transaction": {
                "signatures": [sig],
                "message": {
                    "accountKeys": [
                        {"pubkey": PAYER, "signer": true},
                        {"pubkey": ata, "signer": false}
                    ],
                    "instructions": [{"programId": "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA"}]
                }
            }
        })
    }

    fn owned() -> HashSet<String> {
        HashSet::from([OWNER.to_string()])
    }

    /// Adds `n` SOL transfers to OWNER, oldest first; returns their sigs.
    fn seed(chain: &FakeChain, prefix: &str, n: usize) -> Vec<String> {
        (0..n)
            .map(|i| {
                let sig = format!("{prefix}{i:05}");
                chain.push_tx(&sig, &[OWNER], sol_tx(&sig, 1000 + i as u64));
                sig
            })
            .collect()
    }

    fn count_stored(db: &LedgerDb, sigs: &[String]) -> usize {
        sigs.iter()
            .filter(|s| db.has_transaction(s).unwrap())
            .count()
    }

    /// An account added after a sync gets its side of the
    /// already-stored transactions, and the pair becomes internal.
    #[tokio::test]
    async fn account_added_later_gets_its_side_of_stored_transactions() {
        use crate::db::{AccountRow, AppDb};
        use crate::derivation::DerivationScheme;
        use crate::ledger::{self, Direction, LedgerFilter};

        const A: &str = "GJRs4FwHtemZ5ZE9x3FNvJ8TMwitKTh21yxdRPqn7npE";
        const B: &str = "3HjXpBeynDK21YyD4fQETZsA9o3nrwSnFRxPk3aZF7yz";
        let tx: Value =
            serde_json::from_str(include_str!("../tests/fixtures/internal_sol.json")).unwrap();
        let sig = tx["transaction"]["signatures"][0]
            .as_str()
            .unwrap()
            .to_string();
        let chain = FakeChain::default();
        chain.push_tx(&sig, &[A, B], tx);
        let db = LedgerDb::open_in_memory().unwrap();

        // Only A is owned: A's side is an external "out".
        let only_a = HashSet::from([A.to_string()]);
        sync_all(&chain, &db, &only_a, Network::Mainnet, |_| {})
            .await
            .unwrap();
        let ms = db.movements_for(&sig).unwrap();
        assert_eq!(ms.len(), 1);
        assert!(ms[0].account == A && !ms[0].internal && ms[0].amount < 0);
        db.set_note(&sig, "rent money").unwrap();
        db.add_label(&sig, "family").unwrap();

        // B is added: syncing B re-parses the stored transaction.
        let both = HashSet::from([A.to_string(), B.to_string()]);
        let report = sync_all(&chain, &db, &both, Network::Mainnet, |_| {})
            .await
            .unwrap();
        assert_eq!(report.new_transactions, 0);
        let ms = db.movements_for(&sig).unwrap();
        assert_eq!(ms.len(), 2, "{ms:?}");
        assert!(ms.iter().all(|m| m.internal), "{ms:?}");
        assert!(ms.iter().any(|m| m.account == A && m.amount < 0));
        assert!(ms.iter().any(|m| m.account == B && m.amount > 0));

        // The all-accounts ledger shows one merged internal row, with the
        // note and label kept.
        let app = AppDb::open_in_memory().unwrap();
        app.upsert_wallet("w", "w", 0).unwrap();
        for (i, addr) in [A, B].iter().enumerate() {
            app.insert_account(&AccountRow {
                address: addr.to_string(),
                wallet_id: "w".into(),
                scheme: DerivationScheme::Standard(i as u32),
                name: format!("Acct {i}"),
                hidden: false,
            })
            .unwrap();
        }
        let filter = LedgerFilter {
            limit: 100,
            ..Default::default()
        };
        let (rows, _, total) = ledger::query(&app, &db, Network::Mainnet, &filter).unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows[0].direction, Direction::Internal);
        assert_eq!(rows[0].to_account.as_deref(), Some(B));
        assert_eq!(rows[0].note.as_deref(), Some("rent money"));
        assert_eq!(rows[0].labels, vec!["family".to_string()]);

        // A third sync changes nothing and fetches nothing.
        let calls = chain.tx_calls();
        sync_all(&chain, &db, &both, Network::Mainnet, |_| {})
            .await
            .unwrap();
        assert_eq!(chain.tx_calls(), calls);
        assert_eq!(db.movements_for(&sig).unwrap().len(), 2);
    }

    #[tokio::test]
    async fn first_sync_backfills_all_pages() {
        let chain = FakeChain::default();
        let sigs = seed(&chain, "s", 2500);
        let db = LedgerDb::open_in_memory().unwrap();
        let events = Mutex::new(Vec::new());

        let report = sync_all(&chain, &db, &owned(), Network::Devnet, |p| {
            events.lock().unwrap().push(p)
        })
        .await
        .unwrap();

        assert_eq!(report.new_transactions, 2500);
        assert!(!report.incomplete);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.addresses_synced, 1);
        assert_eq!(count_stored(&db, &sigs), 2500);
        assert_eq!(db.movement_count().unwrap(), 2500);
        let events = events.into_inner().unwrap();
        assert_eq!(events.last().unwrap().pages, 3, "2,500 sigs = 3 pages");
        assert_eq!(events.last().unwrap().new_transactions, 2500);
        let state = db.sync_state(OWNER).unwrap().unwrap();
        assert!(state.backfill_done);
        assert_eq!(state.newest_sig.as_deref(), Some("s02499"));
        assert_eq!(state.oldest_sig.as_deref(), Some("s00000"));
    }

    /// Progress is reported while a page is being fetched (a 1,000-signature
    /// page on a throttled RPC can take many minutes), not only after it.
    #[tokio::test]
    async fn progress_is_reported_for_every_signature() {
        let chain = FakeChain::default();
        seed(&chain, "s", 5);
        let db = LedgerDb::open_in_memory().unwrap();
        let events = Mutex::new(Vec::new());

        sync_all(&chain, &db, &owned(), Network::Devnet, |p| {
            events.lock().unwrap().push(p)
        })
        .await
        .unwrap();

        let events = events.into_inner().unwrap();
        // First: the address starts, nothing checked yet.
        assert_eq!(events[0].address, OWNER);
        assert_eq!((events[0].checked, events[0].new_transactions), (0, 0));
        // Then one event per signature, with running counts.
        let checked: Vec<usize> = events.iter().map(|e| e.checked).collect();
        for n in 1..=5 {
            assert!(
                checked.contains(&n),
                "no event after {n} signatures: {checked:?}"
            );
        }
        let after_three = events.iter().find(|e| e.checked == 3).unwrap();
        assert_eq!(after_three.new_transactions, 3);
    }

    #[tokio::test]
    async fn incremental_sync_fetches_only_new() {
        let chain = FakeChain::default();
        let old = seed(&chain, "a", 5);
        let db = LedgerDb::open_in_memory().unwrap();
        sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 2)
            .await
            .unwrap();
        assert_eq!(chain.tx_calls(), 5);

        let new = seed(&chain, "b", 3);
        let report = sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 2)
            .await
            .unwrap();

        assert_eq!(report.new_transactions, 3);
        assert!(!report.incomplete);
        assert_eq!(chain.tx_calls(), 8, "only the 3 new txs are fetched");
        assert_eq!(count_stored(&db, &old) + count_stored(&db, &new), 8);
        assert_eq!(db.movement_count().unwrap(), 8);
        let state = db.sync_state(OWNER).unwrap().unwrap();
        assert_eq!(state.newest_sig.as_deref(), Some("b00002"));

        // Nothing new: no transaction fetches at all.
        let report = sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 2)
            .await
            .unwrap();
        assert_eq!(report.new_transactions, 0);
        assert_eq!(chain.tx_calls(), 8);
    }

    #[tokio::test]
    async fn token_account_signatures_included() {
        let mut chain = FakeChain::default();
        chain.token_accounts.insert(
            OWNER.to_string(),
            vec![TokenAccount {
                address: ATA.to_string(),
                mint: MINT.to_string(),
                amount: 100,
                decimals: 6,
            }],
        );
        seed(&chain, "s", 2);
        chain.push_tx("ata-only", &[ATA], token_tx("ata-only"));
        // A signature on both the owner and the ATA is fetched once.
        chain.push_tx("both", &[OWNER, ATA], sol_tx("both", 777));
        let db = LedgerDb::open_in_memory().unwrap();

        let report = sync_all(&chain, &db, &owned(), Network::Devnet, |_| {})
            .await
            .unwrap();

        assert_eq!(report.new_transactions, 4);
        assert_eq!(report.addresses_synced, 2);
        assert_eq!(chain.tx_calls(), 4, "shared signature fetched once");
        assert!(db.has_transaction("ata-only").unwrap());
        let ms = db.movements_for("ata-only").unwrap();
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0].account, OWNER);
        assert_eq!(ms[0].asset, MINT);
        assert_eq!(ms[0].amount, 100);
        assert!(db.sync_state(ATA).unwrap().unwrap().backfill_done);
    }

    #[tokio::test]
    async fn sync_resumes_after_rate_limit_without_duplicates() {
        let chain = FakeChain::default();
        let sigs = seed(&chain, "s", 7);
        *chain.rate_limit_on_call.lock().unwrap() = Some(2);
        let db = LedgerDb::open_in_memory().unwrap();

        let first = sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 3)
            .await
            .unwrap();
        assert!(first.incomplete);
        assert_eq!(first.new_transactions, 3, "page 1 kept");
        assert_eq!(first.addresses_synced, 0);
        let state = db.sync_state(OWNER).unwrap().unwrap();
        assert!(!state.backfill_done);

        let second = sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 3)
            .await
            .unwrap();
        assert!(!second.incomplete);
        assert_eq!(first.new_transactions + second.new_transactions, 7);
        assert_eq!(count_stored(&db, &sigs), 7);
        assert_eq!(db.movement_count().unwrap(), 7, "no duplicate movements");
        assert_eq!(chain.tx_calls(), 7, "nothing fetched twice");
        assert!(db.sync_state(OWNER).unwrap().unwrap().backfill_done);
    }

    #[tokio::test]
    async fn rate_limit_mid_forward_pass_skips_nothing() {
        let chain = FakeChain::default();
        let old = seed(&chain, "a", 2);
        let db = LedgerDb::open_in_memory().unwrap();
        sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 2)
            .await
            .unwrap();
        let calls = *chain.sig_calls.lock().unwrap();

        // 5 new sigs = 3 forward pages; fail the second one.
        let new = seed(&chain, "b", 5);
        *chain.rate_limit_on_call.lock().unwrap() = Some(calls + 2);
        let first = sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 2)
            .await
            .unwrap();
        assert!(first.incomplete);
        assert_eq!(
            db.sync_state(OWNER).unwrap().unwrap().newest_sig.as_deref(),
            Some("a00001"),
            "newest_sig only advances once the forward pass completes"
        );

        let second = sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 2)
            .await
            .unwrap();
        assert!(!second.incomplete);
        assert_eq!(count_stored(&db, &old) + count_stored(&db, &new), 7);
        assert_eq!(db.movement_count().unwrap(), 7);
        assert_eq!(chain.tx_calls(), 7);
        assert_eq!(
            db.sync_state(OWNER).unwrap().unwrap().newest_sig.as_deref(),
            Some("b00004")
        );
    }

    #[tokio::test]
    async fn unavailable_or_malformed_tx_is_skipped_not_fatal() {
        let chain = FakeChain::default();
        seed(&chain, "s", 2);
        chain.push_tx("bad", &[OWNER], json!({"meta": 5}));
        chain.push_tx("gone", &[OWNER], Value::Null);
        chain.txs.lock().unwrap().remove("gone");
        let db = LedgerDb::open_in_memory().unwrap();

        let report = sync_all(&chain, &db, &owned(), Network::Devnet, |_| {})
            .await
            .unwrap();

        assert_eq!(report.new_transactions, 2);
        assert_eq!(report.skipped, 2);
        assert_eq!(report.pending, 2);
        assert!(!report.incomplete);
        assert!(!db.has_transaction("bad").unwrap());
        assert!(!db.has_transaction("gone").unwrap());
        assert!(db.sync_state(OWNER).unwrap().unwrap().backfill_done);
        let reasons: HashMap<String, PendingReason> = db
            .pending_sigs()
            .unwrap()
            .into_iter()
            .map(|p| (p.signature, p.reason))
            .collect();
        assert_eq!(reasons["bad"], PendingReason::ParseError);
        assert_eq!(reasons["gone"], PendingReason::Unavailable);
    }

    #[tokio::test]
    async fn pending_sig_is_retried_and_stored_next_run() {
        let chain = FakeChain::default();
        seed(&chain, "s", 2);
        chain.push_tx("late", &[OWNER], Value::Null);
        let late_tx = sol_tx("late", 4242);
        chain.txs.lock().unwrap().remove("late");
        chain.push_tx("bad", &[OWNER], json!({"meta": 5}));
        let db = LedgerDb::open_in_memory().unwrap();

        let first = sync_all(&chain, &db, &owned(), Network::Devnet, |_| {})
            .await
            .unwrap();
        assert_eq!(first.pending, 2);
        assert!(!db.has_transaction("late").unwrap());

        // The node now serves it; the checkpoint already passed it.
        chain.txs.lock().unwrap().insert("late".into(), late_tx);
        let second = sync_all(&chain, &db, &owned(), Network::Devnet, |_| {})
            .await
            .unwrap();

        assert_eq!(second.new_transactions, 1);
        assert!(db.has_transaction("late").unwrap());
        assert_eq!(db.movements_for("late").unwrap()[0].amount, 4242);
        // parse_error rows are retried too: still bad, so attempts grows.
        let pending = db.pending_sigs().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].signature, "bad");
        assert_eq!(pending[0].attempts, 2);
        assert_eq!(second.pending, 1);

        // Fixed upstream: the last pending row clears.
        chain
            .txs
            .lock()
            .unwrap()
            .insert("bad".into(), sol_tx("bad", 1));
        let third = sync_all(&chain, &db, &owned(), Network::Devnet, |_| {})
            .await
            .unwrap();
        assert_eq!(third.pending, 0);
        assert_eq!(db.pending_count().unwrap(), 0);
        assert!(db.has_transaction("bad").unwrap());
    }

    #[tokio::test]
    async fn capped_short_pages_do_not_end_forward_pass() {
        let chain = FakeChain {
            cap_pages: true,
            ..Default::default()
        };
        let old = seed(&chain, "a", 3);
        let db = LedgerDb::open_in_memory().unwrap();
        sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 3)
            .await
            .unwrap();
        assert_eq!(count_stored(&db, &old), 3);

        // 7 new sigs, every page holds at most 2 though 3 were asked for.
        let new = seed(&chain, "b", 7);
        sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 3)
            .await
            .unwrap();
        assert_eq!(count_stored(&db, &new), 7, "every new sig stored");
        assert_eq!(db.movement_count().unwrap(), 10);
        assert_eq!(
            db.sync_state(OWNER).unwrap().unwrap().newest_sig.as_deref(),
            Some("b00006")
        );
    }

    #[tokio::test]
    async fn rate_limit_on_get_transaction_mid_page_resumes() {
        let chain = FakeChain::default();
        let sigs = seed(&chain, "s", 5);
        *chain.tx_rate_limit_on_call.lock().unwrap() = Some(2);
        let db = LedgerDb::open_in_memory().unwrap();

        let first = sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 3)
            .await
            .unwrap();
        assert!(first.incomplete);
        assert_eq!(first.new_transactions, 1, "partial page kept");
        assert!(db.has_transaction("s00004").unwrap());
        assert_eq!(
            db.sync_state(OWNER).unwrap(),
            None,
            "checkpoint not advanced past the partial page"
        );

        let second = sync_with_page_size(&chain, &db, &owned(), Network::Devnet, |_| {}, 3)
            .await
            .unwrap();
        assert!(!second.incomplete);
        assert_eq!(second.new_transactions, 4);
        assert_eq!(count_stored(&db, &sigs), 5);
        assert_eq!(db.movement_count().unwrap(), 5, "no duplicate movements");
        // 1 ok + 1 rate-limited, then the 4 missing ones; s00004 not refetched.
        assert_eq!(chain.tx_calls(), 6);
        assert!(db.sync_state(OWNER).unwrap().unwrap().backfill_done);
    }

    #[tokio::test]
    async fn closed_token_account_history_is_synced() {
        const CLOSED: &str = "Closed1111111111111111111111111111111111111";
        // getTokenAccountsByOwner returns nothing: the account is closed.
        let chain = FakeChain::default();
        // OWNER creates CLOSED (it shows in the token balances) ...
        let mut open = sol_tx("open", 0);
        open["transaction"]["message"]["accountKeys"] = json!([
            {"pubkey": OWNER, "signer": true},
            {"pubkey": CLOSED, "signer": false}
        ]);
        open["meta"]["preBalances"] = json!([10_000_000_000u64, 0]);
        open["meta"]["postBalances"] = json!([10_000_000_000u64 - 5000 - 2_039_280, 2_039_280]);
        open["meta"]["postTokenBalances"] = json!([{
            "accountIndex": 1,
            "mint": MINT,
            "owner": OWNER,
            "programId": "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA",
            "uiTokenAmount": {"amount": "0", "decimals": 6}
        }]);
        chain.push_tx("open", &[OWNER, CLOSED], open);
        // ... later a deposit touches only CLOSED, then it gets closed.
        chain.push_tx("deposit", &[CLOSED], token_tx_to("deposit", CLOSED));
        let db = LedgerDb::open_in_memory().unwrap();

        let report = sync_all(&chain, &db, &owned(), Network::Devnet, |_| {})
            .await
            .unwrap();

        assert!(db.has_transaction("deposit").unwrap());
        let ms = db.movements_for("deposit").unwrap();
        assert_eq!((ms[0].account.as_str(), ms[0].amount), (OWNER, 100));
        assert_eq!(report.new_transactions, 2);
        assert_eq!(report.addresses_synced, 2);
        let known = db.token_accounts_for(OWNER).unwrap();
        assert_eq!(known.len(), 1);
        assert_eq!(known[0].address, CLOSED);
        assert_eq!(
            known[0].program,
            "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA"
        );

        // Later runs still sync it although no RPC lists it.
        chain.push_tx("late", &[CLOSED], token_tx_to("late", CLOSED));
        sync_all(&chain, &db, &owned(), Network::Devnet, |_| {})
            .await
            .unwrap();
        assert!(db.has_transaction("late").unwrap());
    }

    #[test]
    fn sync_all_future_is_send() {
        fn assert_send<T: Send>(_: T) {}
        let rpc = RpcClient::new("http://127.0.0.1:1");
        let db = LedgerDb::open_in_memory().unwrap();
        let owned = owned();
        // Built, never polled: this is a compile-time check.
        assert_send(sync_all(&rpc, &db, &owned, Network::Devnet, |_| {}));
    }

    #[tokio::test]
    async fn failed_transactions_are_stored() {
        let chain = FakeChain::default();
        let mut tx = sol_tx("failed", 1000);
        tx["meta"]["err"] = json!({"InstructionError": [0, "Custom"]});
        chain.push_tx("failed", &[OWNER], tx);
        chain.sigs.lock().unwrap().get_mut(OWNER).unwrap()[0].err = true;
        let db = LedgerDb::open_in_memory().unwrap();

        let report = sync_all(&chain, &db, &owned(), Network::Devnet, |_| {})
            .await
            .unwrap();

        assert_eq!(report.new_transactions, 1);
        assert!(db.has_transaction("failed").unwrap());
    }

    #[tokio::test]
    async fn non_rate_limit_errors_propagate() {
        struct Broken;
        impl ChainSource for Broken {
            async fn get_signatures_for_address(
                &self,
                _: &str,
                _: Option<&str>,
                _: Option<&str>,
                _: usize,
            ) -> Result<Vec<SignatureInfo>, WalletError> {
                Err(WalletError::Rpc("boom".into()))
            }
            async fn get_transaction(&self, _: &str) -> Result<Option<Value>, WalletError> {
                unreachable!()
            }
            async fn get_token_accounts_by_owner(
                &self,
                _: &str,
                _: TokenProgram,
            ) -> Result<Vec<TokenAccount>, WalletError> {
                Ok(Vec::new())
            }
        }
        let db = LedgerDb::open_in_memory().unwrap();
        let err = sync_all(&Broken, &db, &owned(), Network::Devnet, |_| {})
            .await
            .unwrap_err();
        assert_eq!(err, WalletError::Rpc("boom".into()));
    }
}
