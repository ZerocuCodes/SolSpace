//! SQLite persistence: the app database (wallets, accounts, settings, prices) and the
//! per-network ledger database (transactions, movements, notes, labels, sync state).
//!
//! `WalletError::Db` messages carry only SQLite's own error text, never row contents.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension};

use crate::derivation::DerivationScheme;
use crate::error::WalletError;
use crate::history::{Movement, TxKind, TxRecord};

fn db_err(e: rusqlite::Error) -> WalletError {
    WalletError::Db(e.to_string())
}

fn lock(m: &Mutex<Connection>) -> Result<MutexGuard<'_, Connection>, WalletError> {
    m.lock()
        .map_err(|_| WalletError::Db("database lock poisoned".into()))
}

/// Ordered migrations; `PRAGMA user_version` holds the number already applied.
fn migrate(conn: &Connection, migrations: &[&str]) -> Result<(), WalletError> {
    let current = conn
        .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .map_err(db_err)? as usize;
    if current > migrations.len() {
        return Err(WalletError::Db(
            "database schema is newer than this app".into(),
        ));
    }
    for (i, sql) in migrations.iter().enumerate().skip(current) {
        let tx = conn.unchecked_transaction().map_err(db_err)?;
        tx.execute_batch(sql).map_err(db_err)?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
    }
    Ok(())
}

fn open_file(path: &Path, migrations: &[&str]) -> Result<Connection, WalletError> {
    let conn = Connection::open(path).map_err(db_err)?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(db_err)?;
    init(conn, migrations)
}

fn init(conn: Connection, migrations: &[&str]) -> Result<Connection, WalletError> {
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(db_err)?;
    migrate(&conn, migrations)?;
    Ok(conn)
}

const APP_MIGRATIONS: &[&str] = &[
    "
CREATE TABLE wallets(
    id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL,
    removed INTEGER NOT NULL DEFAULT 0);
CREATE TABLE accounts(
    address TEXT PRIMARY KEY, wallet_id TEXT NOT NULL, scheme TEXT NOT NULL,
    name TEXT NOT NULL, hidden INTEGER NOT NULL DEFAULT 0, sort INTEGER NOT NULL);
CREATE INDEX accounts_wallet ON accounts(wallet_id);
CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE prices(date TEXT PRIMARY KEY, usd REAL NOT NULL, source TEXT NOT NULL);
",
    "
CREATE TABLE contacts(
    address TEXT PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL);
",
];

const LEDGER_MIGRATIONS: &[&str] = &[
    "
CREATE TABLE transactions(
    signature TEXT PRIMARY KEY, slot INTEGER NOT NULL, block_time INTEGER,
    fee_lamports INTEGER NOT NULL, fee_payer TEXT NOT NULL, success INTEGER NOT NULL,
    kind TEXT NOT NULL);
CREATE TABLE movements(
    id INTEGER PRIMARY KEY,
    signature TEXT NOT NULL REFERENCES transactions(signature),
    account TEXT NOT NULL, asset TEXT NOT NULL, decimals INTEGER NOT NULL,
    amount TEXT NOT NULL, counterparty TEXT, internal INTEGER NOT NULL,
    UNIQUE(signature, account, asset));
CREATE INDEX movements_account ON movements(account);
CREATE TABLE notes(signature TEXT PRIMARY KEY, note TEXT NOT NULL);
CREATE TABLE labels(signature TEXT NOT NULL, label TEXT NOT NULL, PRIMARY KEY(signature, label));
CREATE TABLE sync_state(
    address TEXT PRIMARY KEY, newest_sig TEXT, oldest_sig TEXT,
    backfill_done INTEGER NOT NULL DEFAULT 0);
CREATE TABLE price_status(date TEXT PRIMARY KEY, status TEXT NOT NULL);
",
    "
CREATE TABLE pending_sigs(
    signature TEXT PRIMARY KEY, address TEXT NOT NULL, reason TEXT NOT NULL,
    attempts INTEGER NOT NULL, first_seen INTEGER NOT NULL);
",
    "
CREATE TABLE token_accounts(
    address TEXT PRIMARY KEY, owner TEXT NOT NULL, mint TEXT NOT NULL, program TEXT NOT NULL);
CREATE INDEX token_accounts_owner ON token_accounts(owner);
",
    "
CREATE TABLE recent_recipients(address TEXT PRIMARY KEY, last_used INTEGER NOT NULL);
",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRow {
    pub address: String,
    pub wallet_id: String,
    pub scheme: DerivationScheme,
    pub name: String,
    pub hidden: bool,
}

/// An address-book entry (the same address on every network).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactRow {
    pub address: String,
    pub name: String,
    /// Unix seconds.
    pub created_at: i64,
}

/// A wallet row that is not marked removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletRow {
    pub id: String,
    pub name: String,
    /// Unix seconds.
    pub created_at: i64,
}

pub struct AppDb(Mutex<Connection>);

impl AppDb {
    fn conn(&self) -> Result<MutexGuard<'_, Connection>, WalletError> {
        lock(&self.0)
    }

    pub fn open(path: &Path) -> Result<Self, WalletError> {
        open_file(path, APP_MIGRATIONS).map(|c| Self(Mutex::new(c)))
    }

    pub fn open_in_memory() -> Result<Self, WalletError> {
        let conn = Connection::open_in_memory().map_err(db_err)?;
        init(conn, APP_MIGRATIONS).map(|c| Self(Mutex::new(c)))
    }

    pub fn upsert_wallet(&self, id: &str, name: &str, created_at: i64) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT INTO wallets(id, name, created_at) VALUES(?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name",
                params![id, name, created_at],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Changes a live wallet's nickname. `NotFound` for unknown or removed wallets.
    pub fn rename_wallet(&self, id: &str, name: &str) -> Result<(), WalletError> {
        let n = self
            .conn()?
            .execute(
                "UPDATE wallets SET name = ?2 WHERE id = ?1 AND removed = 0",
                params![id, name],
            )
            .map_err(db_err)?;
        if n == 0 {
            return Err(WalletError::NotFound);
        }
        Ok(())
    }

    pub fn mark_wallet_removed(&self, id: &str) -> Result<(), WalletError> {
        let n = self
            .conn()?
            .execute("UPDATE wallets SET removed = 1 WHERE id = ?1", params![id])
            .map_err(db_err)?;
        if n == 0 {
            return Err(WalletError::NotFound);
        }
        Ok(())
    }

    pub fn insert_account(&self, a: &AccountRow) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT INTO accounts(address, wallet_id, scheme, name, hidden, sort)
                 VALUES(?1, ?2, ?3, ?4, ?5, (SELECT COALESCE(MAX(sort), -1) + 1 FROM accounts))",
                params![
                    a.address,
                    a.wallet_id,
                    a.scheme.path_string(),
                    a.name,
                    a.hidden
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Ordered by `sort` (insertion order).
    pub fn list_accounts(&self) -> Result<Vec<AccountRow>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare(
                "SELECT address, wallet_id, scheme, name, hidden FROM accounts
                 ORDER BY sort, rowid",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            })
            .map_err(db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (address, wallet_id, scheme, name, hidden) = row.map_err(db_err)?;
            out.push(AccountRow {
                address,
                wallet_id,
                scheme: DerivationScheme::parse(&scheme)?,
                name,
                hidden,
            });
        }
        Ok(out)
    }

    pub fn rename_account(&self, address: &str, name: &str) -> Result<(), WalletError> {
        let n = self
            .conn()?
            .execute(
                "UPDATE accounts SET name = ?2 WHERE address = ?1",
                params![address, name],
            )
            .map_err(db_err)?;
        if n == 0 {
            return Err(WalletError::NotFound);
        }
        Ok(())
    }

    pub fn set_hidden(&self, address: &str, hidden: bool) -> Result<(), WalletError> {
        let n = self
            .conn()?
            .execute(
                "UPDATE accounts SET hidden = ?2 WHERE address = ?1",
                params![address, hidden],
            )
            .map_err(db_err)?;
        if n == 0 {
            return Err(WalletError::NotFound);
        }
        Ok(())
    }

    /// Highest existing `Standard(i)` index of the wallet plus one, or 0 when it has none.
    /// Legacy, root and bare-seed accounts are ignored.
    pub fn next_standard_index(&self, wallet_id: &str) -> Result<u32, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare("SELECT scheme FROM accounts WHERE wallet_id = ?1")
            .map_err(db_err)?;
        let schemes = st
            .query_map(params![wallet_id], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        let mut next = 0u32;
        for s in schemes {
            if let DerivationScheme::Standard(i) = DerivationScheme::parse(&s.map_err(db_err)?)? {
                next = next.max(
                    i.checked_add(1)
                        .ok_or_else(|| WalletError::Db("account index overflow".into()))?,
                );
            }
        }
        Ok(next)
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>, WalletError> {
        self.conn()?
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT INTO settings(key, value) VALUES(?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Address-book entries, sorted by name (case-insensitive).
    pub fn list_contacts(&self) -> Result<Vec<ContactRow>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare(
                "SELECT address, name, created_at FROM contacts
                 ORDER BY name COLLATE NOCASE, address",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map([], |r| {
                Ok(ContactRow {
                    address: r.get(0)?,
                    name: r.get(1)?,
                    created_at: r.get(2)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// Adds a contact, or renames it if the address is already saved
    /// (keeping its creation time).
    pub fn upsert_contact(
        &self,
        address: &str,
        name: &str,
        created_at: i64,
    ) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT INTO contacts(address, name, created_at) VALUES(?1, ?2, ?3)
                 ON CONFLICT(address) DO UPDATE SET name = excluded.name",
                params![address, name, created_at],
            )
            .map(|_| ())
            .map_err(db_err)
    }

    /// Removes a contact; `NotFound` if it is not saved.
    pub fn remove_contact(&self, address: &str) -> Result<(), WalletError> {
        let n = self
            .conn()?
            .execute("DELETE FROM contacts WHERE address = ?1", params![address])
            .map_err(db_err)?;
        if n == 0 {
            return Err(WalletError::NotFound);
        }
        Ok(())
    }

    /// `date` is `YYYY-MM-DD` (UTC); `source` is `coingecko` or `imported`.
    pub fn put_price(&self, date: &str, usd: f64, source: &str) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT INTO prices(date, usd, source) VALUES(?1, ?2, ?3)
                 ON CONFLICT(date) DO UPDATE SET usd = excluded.usd, source = excluded.source",
                params![date, usd, source],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Wallets not marked removed, oldest first.
    pub fn list_wallets(&self) -> Result<Vec<WalletRow>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare(
                "SELECT id, name, created_at FROM wallets WHERE removed = 0
                 ORDER BY created_at, rowid",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map([], |r| {
                Ok(WalletRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    created_at: r.get(2)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// Wallet id owning `address`, if the account exists.
    pub fn account_wallet(&self, address: &str) -> Result<Option<String>, WalletError> {
        self.conn()?
            .query_row(
                "SELECT wallet_id FROM accounts WHERE address = ?1",
                params![address],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    /// Moves every account of wallet `from` to wallet `to` (re-import of a removed
    /// wallet's phrase under a new wallet id). Names, hidden flags and order are kept.
    /// Returns the number of accounts moved.
    pub fn reassign_accounts(&self, from: &str, to: &str) -> Result<usize, WalletError> {
        self.conn()?
            .execute(
                "UPDATE accounts SET wallet_id = ?2 WHERE wallet_id = ?1",
                params![from, to],
            )
            .map_err(db_err)
    }

    /// Moves one account to wallet `to` with derivation `scheme` (an address
    /// of a removed wallet coming back through a wallet of another kind, e.g.
    /// a phrase's first account re-imported as a private key). Name, hidden
    /// flag and order are kept. `NotFound` if the account does not exist.
    pub fn move_account(
        &self,
        address: &str,
        to: &str,
        scheme: DerivationScheme,
    ) -> Result<(), WalletError> {
        let n = self
            .conn()?
            .execute(
                "UPDATE accounts SET wallet_id = ?2, scheme = ?3 WHERE address = ?1",
                params![address, to, scheme.path_string()],
            )
            .map_err(db_err)?;
        if n == 0 {
            return Err(WalletError::NotFound);
        }
        Ok(())
    }

    /// Ids of wallets marked removed.
    pub fn removed_wallet_ids(&self) -> Result<HashSet<String>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare("SELECT id FROM wallets WHERE removed = 1")
            .map_err(db_err)?;
        let rows = st
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    pub fn get_price(&self, date: &str) -> Result<Option<(f64, String)>, WalletError> {
        self.conn()?
            .query_row(
                "SELECT usd, source FROM prices WHERE date = ?1",
                params![date],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncState {
    pub newest_sig: Option<String>,
    pub oldest_sig: Option<String>,
    pub backfill_done: bool,
}

/// Why a signature could not be stored yet; it is retried on every sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingReason {
    /// `getTransaction` returned null (not yet served by the node).
    Unavailable,
    /// The transaction JSON could not be parsed.
    ParseError,
}

impl PendingReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::ParseError => "parse_error",
        }
    }

    fn parse(s: &str) -> Result<Self, WalletError> {
        match s {
            "unavailable" => Ok(Self::Unavailable),
            "parse_error" => Ok(Self::ParseError),
            _ => Err(WalletError::Db("corrupt pending reason".into())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSig {
    pub signature: String,
    /// Address whose signature list produced it.
    pub address: String,
    pub reason: PendingReason,
    pub attempts: u32,
    /// Unix seconds.
    pub first_seen: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenAccountRow {
    pub address: String,
    pub owner: String,
    pub mint: String,
    /// Token program id (base58), or "" when unknown.
    pub program: String,
}

fn kind_str(k: TxKind) -> &'static str {
    match k {
        TxKind::Transfer => "transfer",
        TxKind::Other => "other",
        TxKind::Spam => "spam",
    }
}

fn kind_from_str(s: &str) -> Result<TxKind, WalletError> {
    match s {
        "transfer" => Ok(TxKind::Transfer),
        "other" => Ok(TxKind::Other),
        "spam" => Ok(TxKind::Spam),
        _ => Err(WalletError::Db("corrupt transaction kind".into())),
    }
}

pub struct LedgerDb(Mutex<Connection>);

impl LedgerDb {
    fn conn(&self) -> Result<MutexGuard<'_, Connection>, WalletError> {
        lock(&self.0)
    }

    pub fn open(path: &Path) -> Result<Self, WalletError> {
        open_file(path, LEDGER_MIGRATIONS).map(|c| Self(Mutex::new(c)))
    }

    pub fn open_in_memory() -> Result<Self, WalletError> {
        let conn = Connection::open_in_memory().map_err(db_err)?;
        init(conn, LEDGER_MIGRATIONS).map(|c| Self(Mutex::new(c)))
    }

    /// Inserts the transaction and all its movements atomically. Returns `Ok(false)`, leaving
    /// movements untouched, when the signature is already stored.
    pub fn insert_transaction(&self, t: &TxRecord, ms: &[Movement]) -> Result<bool, WalletError> {
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction().map_err(db_err)?;
        let n = tx
            .execute(
                "INSERT OR IGNORE INTO transactions
                 (signature, slot, block_time, fee_lamports, fee_payer, success, kind)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    t.signature,
                    t.slot as i64,
                    t.block_time,
                    t.fee_lamports as i64,
                    t.fee_payer,
                    t.success,
                    kind_str(t.kind)
                ],
            )
            .map_err(db_err)?;
        if n == 0 {
            return Ok(false);
        }
        for m in ms {
            tx.execute(
                "INSERT INTO movements
                 (signature, account, asset, decimals, amount, counterparty, internal)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    m.signature,
                    m.account,
                    m.asset,
                    m.decimals,
                    m.amount.to_string(),
                    m.counterparty,
                    m.internal
                ],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(true)
    }

    /// Replaces the stored transaction `sig` (its record and all of its movements)
    /// atomically, e.g. after re-parsing with a larger owned set. Notes and labels are keyed
    /// by signature and kept. `NotFound` if `sig` is not stored.
    pub fn replace_movements(
        &self,
        sig: &str,
        t: &TxRecord,
        ms: &[Movement],
    ) -> Result<(), WalletError> {
        if t.signature != sig || ms.iter().any(|m| m.signature != sig) {
            return Err(WalletError::Db("movement of another transaction".into()));
        }
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction().map_err(db_err)?;
        let n = tx
            .execute(
                "UPDATE transactions SET slot = ?2, block_time = ?3, fee_lamports = ?4,
                 fee_payer = ?5, success = ?6, kind = ?7 WHERE signature = ?1",
                params![
                    sig,
                    t.slot as i64,
                    t.block_time,
                    t.fee_lamports as i64,
                    t.fee_payer,
                    t.success,
                    kind_str(t.kind)
                ],
            )
            .map_err(db_err)?;
        if n == 0 {
            return Err(WalletError::NotFound);
        }
        tx.execute("DELETE FROM movements WHERE signature = ?1", params![sig])
            .map_err(db_err)?;
        for m in ms {
            tx.execute(
                "INSERT INTO movements
                 (signature, account, asset, decimals, amount, counterparty, internal)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    m.signature,
                    m.account,
                    m.asset,
                    m.decimals,
                    m.amount.to_string(),
                    m.counterparty,
                    m.internal
                ],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }

    /// True if transaction `sig` has a movement of `account`.
    pub fn has_movement_for(&self, sig: &str, account: &str) -> Result<bool, WalletError> {
        self.conn()?
            .query_row(
                "SELECT 1 FROM movements WHERE signature = ?1 AND account = ?2 LIMIT 1",
                params![sig, account],
                |_| Ok(()),
            )
            .optional()
            .map(|o| o.is_some())
            .map_err(db_err)
    }

    /// Owner of a known token account.
    pub fn token_account_owner(&self, address: &str) -> Result<Option<String>, WalletError> {
        self.conn()?
            .query_row(
                "SELECT owner FROM token_accounts WHERE address = ?1",
                params![address],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    pub fn has_transaction(&self, sig: &str) -> Result<bool, WalletError> {
        self.conn()?
            .query_row(
                "SELECT 1 FROM transactions WHERE signature = ?1",
                params![sig],
                |_| Ok(()),
            )
            .optional()
            .map(|o| o.is_some())
            .map_err(db_err)
    }

    /// Distinct UTC dates (`YYYY-MM-DD`) of SOL movements, oldest first. Transactions with no
    /// block time are skipped.
    pub fn sol_movement_dates(&self) -> Result<Vec<String>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare(
                "SELECT DISTINCT date(t.block_time, 'unixepoch') AS d
                 FROM movements m JOIN transactions t ON t.signature = m.signature
                 WHERE m.asset = 'SOL' AND t.block_time IS NOT NULL
                 ORDER BY d",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    pub fn get_price_status(&self, date: &str) -> Result<Option<String>, WalletError> {
        self.conn()?
            .query_row(
                "SELECT status FROM price_status WHERE date = ?1",
                params![date],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    pub fn set_price_status(&self, date: &str, status: &str) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT INTO price_status(date, status) VALUES(?1, ?2)
                 ON CONFLICT(date) DO UPDATE SET status = excluded.status",
                params![date, status],
            )
            .map(|_| ())
            .map_err(db_err)
    }

    pub fn clear_price_status_for(&self, date: &str) -> Result<(), WalletError> {
        self.conn()?
            .execute("DELETE FROM price_status WHERE date = ?1", params![date])
            .map(|_| ())
            .map_err(db_err)
    }

    /// Removes the status of every date (call after a key change or a price-file import).
    pub fn clear_price_status(&self) -> Result<(), WalletError> {
        self.conn()?
            .execute("DELETE FROM price_status", [])
            .map(|_| ())
            .map_err(db_err)
    }

    pub fn movement_count(&self) -> Result<u64, WalletError> {
        self.conn()?
            .query_row("SELECT COUNT(*) FROM movements", [], |r| r.get::<_, i64>(0))
            .map(|n| n as u64)
            .map_err(db_err)
    }

    /// Movements of one transaction in insertion order.
    pub fn movements_for(&self, sig: &str) -> Result<Vec<Movement>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare(
                "SELECT signature, account, asset, decimals, amount, counterparty, internal
                 FROM movements WHERE signature = ?1 ORDER BY id",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map(params![sig], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u8>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, bool>(6)?,
                ))
            })
            .map_err(db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (signature, account, asset, decimals, amount, counterparty, internal) =
                row.map_err(db_err)?;
            out.push(Movement {
                signature,
                account,
                asset,
                decimals,
                amount: amount
                    .parse()
                    .map_err(|_| WalletError::Db("corrupt movement amount".into()))?,
                counterparty,
                internal,
            });
        }
        Ok(out)
    }

    pub fn sync_state(&self, addr: &str) -> Result<Option<SyncState>, WalletError> {
        self.conn()?
            .query_row(
                "SELECT newest_sig, oldest_sig, backfill_done FROM sync_state WHERE address = ?1",
                params![addr],
                |r| {
                    Ok(SyncState {
                        newest_sig: r.get(0)?,
                        oldest_sig: r.get(1)?,
                        backfill_done: r.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(db_err)
    }

    pub fn set_sync_state(&self, addr: &str, s: &SyncState) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT INTO sync_state(address, newest_sig, oldest_sig, backfill_done)
                 VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(address) DO UPDATE SET newest_sig = excluded.newest_sig,
                 oldest_sig = excluded.oldest_sig, backfill_done = excluded.backfill_done",
                params![addr, s.newest_sig, s.oldest_sig, s.backfill_done],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Records a signature that could not be stored. A repeat bumps `attempts`
    /// and updates the reason; `first_seen` and `address` keep their first values.
    pub fn upsert_pending_sig(
        &self,
        sig: &str,
        address: &str,
        reason: PendingReason,
        now: i64,
    ) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT INTO pending_sigs(signature, address, reason, attempts, first_seen)
                 VALUES(?1, ?2, ?3, 1, ?4)
                 ON CONFLICT(signature) DO UPDATE SET attempts = attempts + 1,
                 reason = excluded.reason",
                params![sig, address, reason.as_str(), now],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn remove_pending_sig(&self, sig: &str) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "DELETE FROM pending_sigs WHERE signature = ?1",
                params![sig],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Oldest first.
    pub fn pending_sigs(&self) -> Result<Vec<PendingSig>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare(
                "SELECT signature, address, reason, attempts, first_seen FROM pending_sigs
                 ORDER BY first_seen, signature",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u32>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
            .map_err(db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (signature, address, reason, attempts, first_seen) = row.map_err(db_err)?;
            out.push(PendingSig {
                signature,
                address,
                reason: PendingReason::parse(&reason)?,
                attempts,
                first_seen,
            });
        }
        Ok(out)
    }

    pub fn pending_count(&self) -> Result<usize, WalletError> {
        self.conn()?
            .query_row("SELECT COUNT(*) FROM pending_sigs", [], |r| {
                r.get::<_, i64>(0)
            })
            .map(|n| n as usize)
            .map_err(db_err)
    }

    /// Inserts or refreshes a token account. An empty `program` never
    /// overwrites a known one.
    pub fn upsert_token_account(&self, t: &TokenAccountRow) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT INTO token_accounts(address, owner, mint, program) VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(address) DO UPDATE SET owner = excluded.owner, mint = excluded.mint,
                 program = CASE WHEN excluded.program = '' THEN program ELSE excluded.program END",
                params![t.address, t.owner, t.mint, t.program],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Every known token account of `owner`, open or closed, by address.
    pub fn token_accounts_for(&self, owner: &str) -> Result<Vec<TokenAccountRow>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare(
                "SELECT address, owner, mint, program FROM token_accounts
                 WHERE owner = ?1 ORDER BY address",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map(params![owner], |r| {
                Ok(TokenAccountRow {
                    address: r.get(0)?,
                    owner: r.get(1)?,
                    mint: r.get(2)?,
                    program: r.get(3)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// Every stored transaction with its movements (insertion order), newest first:
    /// `block_time DESC` (NULL last), then signature.
    pub fn all_transactions(&self) -> Result<Vec<(TxRecord, Vec<Movement>)>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare(
                "SELECT signature, slot, block_time, fee_lamports, fee_payer, success, kind
                 FROM transactions
                 ORDER BY block_time IS NULL, block_time DESC, signature",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })
            .map_err(db_err)?;
        let mut txs = Vec::new();
        for row in rows {
            let (signature, slot, block_time, fee, fee_payer, success, kind) =
                row.map_err(db_err)?;
            txs.push(TxRecord {
                signature,
                slot: slot as u64,
                block_time,
                fee_lamports: fee as u64,
                fee_payer,
                success,
                kind: kind_from_str(&kind)?,
            });
        }
        drop(st);
        drop(conn);
        txs.into_iter()
            .map(|t| {
                let ms = self.movements_for(&t.signature)?;
                Ok((t, ms))
            })
            .collect()
    }

    /// Sets the note of a transaction; an empty (or all-whitespace) note deletes it.
    pub fn set_note(&self, sig: &str, note: &str) -> Result<(), WalletError> {
        let conn = self.conn()?;
        if note.trim().is_empty() {
            conn.execute("DELETE FROM notes WHERE signature = ?1", params![sig])
        } else {
            conn.execute(
                "INSERT INTO notes(signature, note) VALUES(?1, ?2)
                 ON CONFLICT(signature) DO UPDATE SET note = excluded.note",
                params![sig, note],
            )
        }
        .map(|_| ())
        .map_err(db_err)
    }

    /// All notes keyed by signature.
    pub fn notes(&self) -> Result<HashMap<String, String>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare("SELECT signature, note FROM notes")
            .map_err(db_err)?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// Adds a label; adding an existing one is a no-op.
    pub fn add_label(&self, sig: &str, label: &str) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT OR IGNORE INTO labels(signature, label) VALUES(?1, ?2)",
                params![sig, label],
            )
            .map(|_| ())
            .map_err(db_err)
    }

    /// Removes a label; removing a missing one is a no-op.
    pub fn remove_label(&self, sig: &str, label: &str) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "DELETE FROM labels WHERE signature = ?1 AND label = ?2",
                params![sig, label],
            )
            .map(|_| ())
            .map_err(db_err)
    }

    /// Labels of every labelled transaction, keyed by signature, each list sorted.
    pub fn labels(&self) -> Result<HashMap<String, Vec<String>>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare("SELECT signature, label FROM labels ORDER BY signature, label")
            .map_err(db_err)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(db_err)?;
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            let (sig, label) = row.map_err(db_err)?;
            out.entry(sig).or_default().push(label);
        }
        Ok(out)
    }

    /// Records a send to `address` at `at` (unix seconds), so it is listed by
    /// [`Self::recent_recipients`] before the next sync has stored it.
    pub fn touch_recipient(&self, address: &str, at: i64) -> Result<(), WalletError> {
        self.conn()?
            .execute(
                "INSERT INTO recent_recipients(address, last_used) VALUES(?1, ?2)
                 ON CONFLICT(address) DO UPDATE
                 SET last_used = MAX(last_used, excluded.last_used)",
                params![address, at],
            )
            .map(|_| ())
            .map_err(db_err)
    }

    /// Up to `limit` addresses we sent to, newest first, with the time of the
    /// last send (unix seconds): sends recorded by [`Self::touch_recipient`]
    /// plus successful outgoing transfers in the ledger (not between our own
    /// accounts, not swaps or other program calls).
    pub fn recent_recipients(&self, limit: usize) -> Result<Vec<(String, i64)>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare(
                "SELECT address, MAX(at) AS last FROM (
                     SELECT address, last_used AS at FROM recent_recipients
                     UNION ALL
                     SELECT m.counterparty, COALESCE(t.block_time, 0)
                     FROM movements m JOIN transactions t ON t.signature = m.signature
                     WHERE m.counterparty IS NOT NULL AND m.internal = 0
                       AND m.amount LIKE '-%' AND t.success = 1 AND t.kind = 'transfer'
                 )
                 GROUP BY address ORDER BY last DESC, address LIMIT ?1",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map(params![limit as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// Distinct labels in use, sorted.
    pub fn all_labels(&self) -> Result<Vec<String>, WalletError> {
        let conn = self.conn()?;
        let mut st = conn
            .prepare("SELECT DISTINCT label FROM labels ORDER BY label")
            .map_err(db_err)?;
        let rows = st
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::derivation::DerivationScheme;
    use crate::history::{Movement, TxKind, TxRecord};

    fn acct(addr: &str, scheme: DerivationScheme) -> AccountRow {
        AccountRow {
            address: addr.into(),
            wallet_id: "w1".into(),
            scheme,
            name: format!("n-{addr}"),
            hidden: false,
        }
    }

    fn tx(sig: &str) -> TxRecord {
        TxRecord {
            signature: sig.into(),
            slot: 5,
            block_time: Some(100),
            fee_lamports: 5000,
            fee_payer: "payer".into(),
            success: true,
            kind: TxKind::Transfer,
        }
    }

    fn mv(sig: &str, asset: &str, amount: i128) -> Movement {
        Movement {
            signature: sig.into(),
            account: "me".into(),
            asset: asset.into(),
            decimals: 9,
            amount,
            counterparty: Some("other".into()),
            internal: false,
        }
    }

    #[test]
    fn list_wallets_skips_removed_and_accounts_can_be_reassigned() {
        let db = AppDb::open_in_memory().unwrap();
        db.upsert_wallet("w1", "Old", 1).unwrap();
        db.upsert_wallet("w2", "Other", 2).unwrap();
        db.insert_account(&acct("a1", DerivationScheme::Standard(0)))
            .unwrap();
        db.insert_account(&acct("a2", DerivationScheme::Standard(1)))
            .unwrap();
        assert_eq!(db.list_wallets().unwrap().len(), 2);
        db.mark_wallet_removed("w1").unwrap();
        let ws = db.list_wallets().unwrap();
        assert_eq!(
            ws,
            vec![WalletRow {
                id: "w2".into(),
                name: "Other".into(),
                created_at: 2
            }]
        );
        assert_eq!(db.account_wallet("a1").unwrap().as_deref(), Some("w1"));
        assert_eq!(db.account_wallet("zz").unwrap(), None);
        db.upsert_wallet("w3", "New", 3).unwrap();
        assert_eq!(db.reassign_accounts("w1", "w3").unwrap(), 2);
        let accts = db.list_accounts().unwrap();
        assert!(accts.iter().all(|a| a.wallet_id == "w3"));
        assert_eq!(accts[0].address, "a1");
        assert_eq!(accts[0].name, "n-a1");
    }

    #[test]
    fn migrations_idempotent() {
        let dir = std::env::temp_dir().join(format!("walletdb-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("app.sqlite");
        AppDb::open(&p).unwrap().set_setting("a", "1").unwrap();
        let db = AppDb::open(&p).unwrap();
        assert_eq!(db.get_setting("a").unwrap().as_deref(), Some("1"));
        let lp = dir.join("l.sqlite");
        LedgerDb::open(&lp).unwrap();
        LedgerDb::open(&lp).unwrap();
        AppDb::open_in_memory().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn move_account_changes_owner_and_scheme_only() {
        let db = AppDb::open_in_memory().unwrap();
        db.insert_account(&acct("a", DerivationScheme::Standard(0)))
            .unwrap();
        db.insert_account(&acct("b", DerivationScheme::Standard(1)))
            .unwrap();
        db.rename_account("a", "Savings").unwrap();
        db.set_hidden("a", true).unwrap();
        db.move_account("a", "w2", DerivationScheme::ImportedKey)
            .unwrap();
        let l = db.list_accounts().unwrap();
        assert_eq!(l[0].address, "a");
        assert_eq!(l[0].wallet_id, "w2");
        assert_eq!(l[0].scheme, DerivationScheme::ImportedKey);
        assert_eq!(l[0].name, "Savings");
        assert!(l[0].hidden);
        assert_eq!(l[1].wallet_id, "w1", "other accounts stay");
        assert_eq!(
            db.move_account("zz", "w2", DerivationScheme::ImportedKey),
            Err(WalletError::NotFound)
        );
    }

    #[test]
    fn next_standard_index_skips_existing() {
        let db = AppDb::open_in_memory().unwrap();
        assert_eq!(db.next_standard_index("w1").unwrap(), 0);
        db.insert_account(&acct("a", DerivationScheme::Standard(0)))
            .unwrap();
        db.insert_account(&acct("b", DerivationScheme::Standard(1)))
            .unwrap();
        db.insert_account(&acct("c", DerivationScheme::Legacy(7)))
            .unwrap();
        db.insert_account(&acct("d", DerivationScheme::Root))
            .unwrap();
        db.insert_account(&acct("e", DerivationScheme::BareSeed))
            .unwrap();
        assert_eq!(db.next_standard_index("w1").unwrap(), 2);
        assert_eq!(db.next_standard_index("other").unwrap(), 0);
    }

    #[test]
    fn accounts_crud_and_order() {
        let db = AppDb::open_in_memory().unwrap();
        db.upsert_wallet("w1", "Main", 1).unwrap();
        db.insert_account(&acct("b", DerivationScheme::Standard(0)))
            .unwrap();
        db.insert_account(&acct("a", DerivationScheme::BareSeed))
            .unwrap();
        db.rename_account("a", "Renamed").unwrap();
        db.set_hidden("b", true).unwrap();
        let l = db.list_accounts().unwrap();
        assert_eq!(l[0].address, "b");
        assert!(l[0].hidden);
        assert_eq!(l[1].name, "Renamed");
        assert_eq!(l[1].scheme, DerivationScheme::BareSeed);
        assert_eq!(db.rename_account("zz", "x"), Err(WalletError::NotFound));
        db.mark_wallet_removed("w1").unwrap();
    }

    #[test]
    fn settings_roundtrip() {
        let db = AppDb::open_in_memory().unwrap();
        assert_eq!(db.get_setting("k").unwrap(), None);
        db.set_setting("k", "v1").unwrap();
        db.set_setting("k", "v2").unwrap();
        assert_eq!(db.get_setting("k").unwrap().as_deref(), Some("v2"));
    }

    #[test]
    fn prices_roundtrip() {
        let db = AppDb::open_in_memory().unwrap();
        assert_eq!(db.get_price("2026-01-01").unwrap(), None);
        db.put_price("2026-01-01", 123.5, "coingecko").unwrap();
        db.put_price("2026-01-01", 130.25, "imported").unwrap();
        assert_eq!(
            db.get_price("2026-01-01").unwrap(),
            Some((130.25, "imported".to_string()))
        );
    }

    #[test]
    fn insert_transaction_is_idempotent() {
        let db = LedgerDb::open_in_memory().unwrap();
        let ms = [mv("s1", "SOL", -5), mv("s1", "mint", i128::MIN)];
        assert!(db.insert_transaction(&tx("s1"), &ms).unwrap());
        assert!(!db.insert_transaction(&tx("s1"), &ms).unwrap());
        assert_eq!(db.movement_count().unwrap(), 2);
        assert!(db.has_transaction("s1").unwrap());
        assert!(!db.has_transaction("nope").unwrap());
    }

    #[test]
    fn amount_roundtrips_extremes() {
        let db = LedgerDb::open_in_memory().unwrap();
        let ms = [mv("s1", "A", i128::MAX), mv("s1", "B", i128::MIN)];
        db.insert_transaction(&tx("s1"), &ms).unwrap();
        let got = db.movements_for("s1").unwrap();
        assert_eq!(got, ms.to_vec());
    }

    #[test]
    fn insert_transaction_is_atomic() {
        let db = LedgerDb::open_in_memory().unwrap();
        // duplicate (signature, account, asset) violates UNIQUE -> whole insert rolls back
        let ms = [mv("s1", "SOL", 1), mv("s1", "SOL", 2)];
        assert!(db.insert_transaction(&tx("s1"), &ms).is_err());
        assert!(!db.has_transaction("s1").unwrap());
        assert_eq!(db.movement_count().unwrap(), 0);
    }

    #[test]
    fn sync_state_upsert() {
        let db = LedgerDb::open_in_memory().unwrap();
        assert_eq!(db.sync_state("a").unwrap(), None);
        let s = SyncState {
            newest_sig: Some("n".into()),
            oldest_sig: None,
            backfill_done: false,
        };
        db.set_sync_state("a", &s).unwrap();
        assert_eq!(db.sync_state("a").unwrap(), Some(s));
        let s2 = SyncState {
            newest_sig: Some("n2".into()),
            oldest_sig: Some("o".into()),
            backfill_done: true,
        };
        db.set_sync_state("a", &s2).unwrap();
        assert_eq!(db.sync_state("a").unwrap(), Some(s2));
    }

    #[test]
    fn pending_sigs_upsert_and_remove() {
        let db = LedgerDb::open_in_memory().unwrap();
        assert_eq!(db.pending_count().unwrap(), 0);
        db.upsert_pending_sig("s1", "a", PendingReason::Unavailable, 10)
            .unwrap();
        db.upsert_pending_sig("s1", "b", PendingReason::ParseError, 20)
            .unwrap();
        db.upsert_pending_sig("s0", "a", PendingReason::Unavailable, 15)
            .unwrap();
        let p = db.pending_sigs().unwrap();
        assert_eq!(
            p[0],
            PendingSig {
                signature: "s1".into(),
                address: "a".into(),
                reason: PendingReason::ParseError,
                attempts: 2,
                first_seen: 10,
            }
        );
        assert_eq!(p[1].signature, "s0");
        db.remove_pending_sig("s1").unwrap();
        assert_eq!(db.pending_count().unwrap(), 1);
    }

    #[test]
    fn token_accounts_upsert_keeps_known_program() {
        let db = LedgerDb::open_in_memory().unwrap();
        let row = |addr: &str, program: &str| TokenAccountRow {
            address: addr.into(),
            owner: "me".into(),
            mint: "m".into(),
            program: program.into(),
        };
        db.upsert_token_account(&row("t2", "Tokenkeg")).unwrap();
        db.upsert_token_account(&row("t2", "")).unwrap();
        db.upsert_token_account(&row("t1", "")).unwrap();
        assert_eq!(
            db.token_accounts_for("me").unwrap(),
            vec![row("t1", ""), row("t2", "Tokenkeg")]
        );
        assert!(db.token_accounts_for("other").unwrap().is_empty());
    }

    #[test]
    fn poisoned_lock_is_db_error() {
        let db = LedgerDb::open_in_memory().unwrap();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = db.0.lock().unwrap();
            panic!("poison");
        }));
        assert_eq!(
            db.has_transaction("x"),
            Err(WalletError::Db("database lock poisoned".into()))
        );
    }

    #[test]
    fn rename_wallet_updates_live_wallets_only() {
        let db = AppDb::open_in_memory().unwrap();
        db.upsert_wallet("w1", "Main", 1).unwrap();
        db.rename_wallet("w1", "Savings").unwrap();
        assert_eq!(db.list_wallets().unwrap()[0].name, "Savings");
        assert_eq!(db.rename_wallet("nope", "X"), Err(WalletError::NotFound));
        db.mark_wallet_removed("w1").unwrap();
        assert_eq!(db.rename_wallet("w1", "Gone"), Err(WalletError::NotFound));
    }

    #[test]
    fn contacts_upsert_rename_and_remove() {
        let db = AppDb::open_in_memory().unwrap();
        db.upsert_contact("b2", "bob", 10).unwrap();
        db.upsert_contact("a1", "Alice", 11).unwrap();
        let names: Vec<_> = db
            .list_contacts()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["Alice", "bob"]);
        db.upsert_contact("b2", "Bob", 99).unwrap();
        let bob = db
            .list_contacts()
            .unwrap()
            .into_iter()
            .find(|c| c.address == "b2")
            .unwrap();
        assert_eq!((bob.name.as_str(), bob.created_at), ("Bob", 10));
        db.remove_contact("a1").unwrap();
        assert_eq!(db.remove_contact("a1"), Err(WalletError::NotFound));
        assert_eq!(db.list_contacts().unwrap().len(), 1);
    }

    #[test]
    fn recent_recipients_merge_sends_and_outgoing_transfers() {
        let db = LedgerDb::open_in_memory().unwrap();
        let at = |sig: &str, time: i64| TxRecord {
            block_time: Some(time),
            ..tx(sig)
        };
        let to = |sig: &str, cp: &str, amount: i128, internal: bool| Movement {
            counterparty: Some(cp.into()),
            internal,
            ..mv(sig, "SOL", amount)
        };
        // Outgoing transfer: listed.
        db.insert_transaction(&at("s1", 100), &[to("s1", "carol", -5, false)])
            .unwrap();
        // Incoming, internal, failed and swap transactions: not listed.
        db.insert_transaction(&at("s2", 200), &[to("s2", "payer", 5, false)])
            .unwrap();
        db.insert_transaction(&at("s3", 300), &[to("s3", "mine", -5, true)])
            .unwrap();
        let failed = TxRecord {
            success: false,
            ..at("s4", 400)
        };
        db.insert_transaction(&failed, &[to("s4", "nope", -5, false)])
            .unwrap();
        let swap = TxRecord {
            kind: TxKind::Other,
            ..at("s5", 500)
        };
        db.insert_transaction(&swap, &[to("s5", "pool", -5, false)])
            .unwrap();
        // A send not synced yet, and a newer send to carol.
        db.touch_recipient("dave", 150).unwrap();
        db.touch_recipient("carol", 600).unwrap();
        db.touch_recipient("carol", 50).unwrap();
        assert_eq!(
            db.recent_recipients(10).unwrap(),
            [("carol".to_string(), 600), ("dave".to_string(), 150)]
        );
        assert_eq!(db.recent_recipients(1).unwrap().len(), 1);
    }

    #[test]
    fn handles_are_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<AppDb>();
        check::<LedgerDb>();
    }
}
