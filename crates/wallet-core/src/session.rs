//! In-memory session: the only holder of decrypted wallet secrets (recovery
//! phrases and imported private keys).
//!
//! While unlocked, the session keeps the vault password and the decrypted
//! [`VaultContents`] (every secret is [`Zeroizing`]). Locking, explicitly or
//! through the inactivity timer, drops all of it, which zeroizes the buffers.
//!
//! Secrets leave the session only through [`Session::begin_new_wallet`] (the
//! words of a freshly generated phrase, to show the user once),
//! [`Session::reveal_phrase`] / [`Session::reveal_private_key`] (password
//! re-checked against the vault file), [`Session::with_seed`] (a phrase
//! wallet's seed is lent to a closure, then zeroized) and
//! [`Session::with_keypair`] (a signing keypair of either kind is lent to a
//! closure, then dropped, which zeroizes it).
//!
//! Phrase-only operations (`with_seed`, `reveal_phrase`, seed derivation
//! schemes) refuse private-key wallets with `InvalidInput`, and vice versa.
//!
//! Every mutation is applied to a copy of the contents, written to disk, and
//! only then swapped in, so a failed write leaves memory matching the file.
//!
//! **PIN lock.** With a PIN set (see [`crate::pin`]), [`Session::lock`] and
//! the auto-lock are a *PIN lock*: the decrypted state is set aside (still in
//! this process's memory, as while unlocked) and every operation returns
//! `Locked` until [`Session::unlock_with_pin`] or [`Session::unlock`]. It
//! guards against someone using the computer, not against malware that can
//! read the app's memory. After [`MAX_PIN_ATTEMPTS`] wrong PINs in a row
//! (unlock and send together), or when the process ends, the state is
//! dropped (zeroized) and only the password unlocks. Sends ask for the PIN
//! instead of the password ([`Session::verify_send_auth`]); everything else
//! (reveal, remove, change password, PIN changes) still needs the password.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use solana_keypair::{Keypair, Signer};
use zeroize::Zeroizing;

use crate::derivation::{
    canonical_private_key, derive_keypair, generate_phrase, parse_private_keypair, phrase_to_seed,
    validate_phrase, DerivationScheme,
};
use crate::pin::{validate_pin, PinRecord, MAX_PIN_ATTEMPTS};
use crate::vault::{read_vault, vault_exists, write_vault, VaultContents, VaultWallet, WalletKind};
use crate::WalletError;

type Result<T> = std::result::Result<T, WalletError>;

/// Default inactivity period before the session locks itself.
pub const DEFAULT_AUTO_LOCK: Duration = Duration::from_secs(15 * 60);

const MIN_PASSWORD_CHARS: usize = 8;
const ERR_CREATE_DIR: &str = "failed to create vault directory";
const ERR_KEY_WALLET: &str = "not available for a wallet imported from a private key";
const ERR_PHRASE_WALLET: &str = "not available for a wallet with a recovery phrase";

/// Decrypted state; dropping it zeroizes the password and every wallet
/// secret (phrases and private keys).
struct Unlocked {
    password: Zeroizing<String>,
    contents: VaultContents,
}

/// Wallet session.
///
/// **Caller contract:** the session never refreshes its inactivity timer on
/// its own (only `initialize`/`unlock` start it). The caller (the Tauri
/// layer) must call [`Session::touch`] on every user activity, otherwise the
/// session auto-locks `auto_lock` after unlock regardless of use.
///
/// Idle time is measured on both the monotonic clock ([`Instant`], which may
/// not advance while the machine is suspended) and the wall clock
/// ([`SystemTime`]); the session locks when either reaches `auto_lock`. A
/// wall clock that went backwards counts as zero elapsed.
pub struct Session {
    vault_path: PathBuf,
    auto_lock: Duration,
    inner: Option<Unlocked>,
    last_activity: Instant,
    /// Wall-clock twin of `last_activity`, so time spent suspended counts.
    last_activity_wall: SystemTime,
    /// Generated phrase awaiting user confirmation: (pending id, phrase).
    pending_new: Option<(String, Zeroizing<String>)>,
    /// PIN-locked: the unlocked state, set aside until the PIN is entered.
    pin_locked: Option<Unlocked>,
    /// Wrong PINs in a row (unlock and send together).
    pin_failures: u32,
}

impl Session {
    pub fn new(vault_path: PathBuf, auto_lock: Duration) -> Session {
        Session {
            vault_path,
            auto_lock,
            inner: None,
            last_activity: Instant::now(),
            last_activity_wall: SystemTime::now(),
            pending_new: None,
            pin_locked: None,
            pin_failures: 0,
        }
    }

    pub fn is_initialized(&self) -> bool {
        vault_exists(&self.vault_path)
    }

    /// Applies the auto-lock timer first.
    pub fn is_unlocked(&mut self) -> bool {
        self.check_auto_lock();
        self.inner.is_some()
    }

    /// Creates an empty vault encrypted under `password` and leaves the
    /// session unlocked. Fails if a vault already exists.
    pub fn initialize(&mut self, password: &str) -> Result<()> {
        if self.is_initialized() {
            return Err(WalletError::AlreadyInitialized);
        }
        check_strength(password)?;
        if let Some(parent) = self.vault_path.parent() {
            std::fs::create_dir_all(parent).map_err(|_| WalletError::Io(ERR_CREATE_DIR.into()))?;
        }
        let contents = VaultContents::default();
        write_vault(&self.vault_path, password, &contents)?;
        self.hard_lock();
        self.inner = Some(Unlocked {
            password: Zeroizing::new(password.to_owned()),
            contents,
        });
        self.mark_activity();
        Ok(())
    }

    /// Decrypts the vault (also ends a PIN lock). On failure the current
    /// state is left untouched.
    pub fn unlock(&mut self, password: &str) -> Result<()> {
        let contents = read_vault(&self.vault_path, password)?;
        self.hard_lock();
        self.inner = Some(Unlocked {
            password: Zeroizing::new(password.to_owned()),
            contents,
        });
        self.pin_failures = 0;
        self.mark_activity();
        Ok(())
    }

    /// Locks: a PIN lock when a PIN is set (see the module docs), else a
    /// full lock. Any pending new wallet is dropped either way.
    pub fn lock(&mut self) {
        let keep = self.inner.take().filter(|u| u.contents.pin.is_some());
        self.hard_lock();
        self.pin_locked = keep;
    }

    /// Full lock: drops (and thereby zeroizes) the password, every secret
    /// and any pending new wallet; only the password unlocks.
    pub fn hard_lock(&mut self) {
        self.inner = None;
        self.pending_new = None;
        self.pin_locked = None;
    }

    /// True while PIN-locked (the PIN can unlock).
    pub fn is_pin_locked(&self) -> bool {
        self.pin_locked.is_some()
    }

    /// Ends a PIN lock. Wrong PIN: `WrongPin` with the attempts left; the
    /// last allowed failure locks fully (`remaining: 0`), after which only
    /// the password unlocks. `Locked` if not PIN-locked; a malformed PIN is
    /// `InvalidInput` and not counted.
    pub fn unlock_with_pin(&mut self, pin: &str) -> Result<()> {
        validate_pin(pin)?;
        let record = match &self.pin_locked {
            Some(u) => u.contents.pin.clone().ok_or(WalletError::Locked)?,
            None => return Err(WalletError::Locked),
        };
        if !record.matches(pin)? {
            return Err(self.pin_failed());
        }
        self.inner = self.pin_locked.take();
        self.pin_failures = 0;
        self.mark_activity();
        Ok(())
    }

    /// Whether a PIN is set (requires an unlocked session).
    pub fn has_pin(&mut self) -> Result<bool> {
        Ok(self.unlocked()?.contents.pin.is_some())
    }

    /// Sets (or replaces) the PIN after checking `password`.
    pub fn set_pin(&mut self, password: &str, pin: &str) -> Result<()> {
        validate_pin(pin)?;
        self.verify_password(password)?;
        let record = PinRecord::new(pin)?;
        let mut next = self.unlocked()?.contents.clone();
        next.pin = Some(record);
        self.commit(next)?;
        self.pin_failures = 0;
        Ok(())
    }

    /// Removes the PIN after checking `password`: locking then needs the
    /// password again, and sends ask for it.
    pub fn remove_pin(&mut self, password: &str) -> Result<()> {
        self.verify_password(password)?;
        let mut next = self.unlocked()?.contents.clone();
        next.pin = None;
        self.commit(next)
    }

    /// Authorizes a send: the PIN when one is set, else the password. A
    /// wrong PIN counts towards [`MAX_PIN_ATTEMPTS`]; the last allowed
    /// failure locks the session fully (`WrongPin { remaining: 0 }`).
    pub fn verify_send_auth(&mut self, secret: &str) -> Result<()> {
        let Some(record) = self.unlocked()?.contents.pin.clone() else {
            return self.verify_password(secret);
        };
        if validate_pin(secret).is_err() {
            return Err(WalletError::InvalidInput("enter your 4-8 digit PIN".into()));
        }
        if record.matches(secret)? {
            self.pin_failures = 0;
            return Ok(());
        }
        let e = self.pin_failed();
        if e == (WalletError::WrongPin { remaining: 0 }) {
            self.hard_lock();
        }
        Err(e)
    }

    /// Changes the inactivity period. Takes effect on the next check.
    pub fn set_auto_lock(&mut self, auto_lock: Duration) {
        self.auto_lock = auto_lock;
    }

    pub fn auto_lock(&self) -> Duration {
        self.auto_lock
    }

    /// Records user activity; no effect while locked.
    pub fn touch(&mut self) {
        if self.inner.is_some() {
            self.mark_activity();
        }
    }

    /// Locks if unlocked and idle for at least `auto_lock` on either the
    /// monotonic or the wall clock. Returns true if it just locked.
    pub fn check_auto_lock(&mut self) -> bool {
        if self.inner.is_some() && self.idle_expired() {
            self.lock();
            true
        } else {
            false
        }
    }

    /// Generates a phrase and holds it as pending (replacing any previous
    /// pending one). Nothing is written until [`Self::confirm_new_wallet`].
    /// Returns the pending id and the words to show the user.
    pub fn begin_new_wallet(
        &mut self,
        word_count: usize,
    ) -> Result<(String, Zeroizing<Vec<String>>)> {
        self.unlocked()?;
        self.pending_new = None;
        let phrase = generate_phrase(word_count)?;
        let words = split_words(&phrase);
        let pending_id = uuid::Uuid::new_v4().to_string();
        self.pending_new = Some((pending_id.clone(), phrase));
        Ok((pending_id, words))
    }

    /// Persists the pending wallet. The pending phrase is kept if the write
    /// fails, so the user can retry.
    pub fn confirm_new_wallet(&mut self, pending_id: &str) -> Result<String> {
        self.unlocked()?;
        let phrase = match &self.pending_new {
            Some((id, phrase)) if id == pending_id => Zeroizing::new(phrase.as_str().to_owned()),
            _ => return Err(WalletError::NotFound),
        };
        let wallet_id = self.add_wallet(WalletKind::Phrase, phrase)?;
        self.pending_new = None;
        Ok(wallet_id)
    }

    /// Validates, normalizes and stores `phrase`. `DuplicateWallet` if the
    /// normalized phrase is already stored.
    pub fn import_wallet(&mut self, phrase: &str) -> Result<String> {
        self.unlocked()?;
        let normalized = validate_phrase(phrase)?;
        self.add_wallet(WalletKind::Phrase, normalized)
    }

    /// Parses `input` (see [`parse_private_keypair`]) and stores it in canonical
    /// form as a private-key wallet. Returns (wallet id, address).
    /// `InvalidPrivateKey` for bad input; `DuplicateWallet` if the same key
    /// (in any accepted form) is already stored.
    pub fn import_private_key(&mut self, input: &str) -> Result<(String, String)> {
        self.unlocked()?;
        let keypair = parse_private_keypair(input)?;
        let address = keypair.pubkey().to_string();
        let canonical = canonical_private_key(&keypair);
        drop(keypair);
        let id = self.add_wallet(WalletKind::PrivateKey, canonical)?;
        Ok((id, address))
    }

    pub fn wallet_kind(&mut self, wallet_id: &str) -> Result<WalletKind> {
        Ok(self.wallet(wallet_id)?.kind)
    }

    pub fn remove_wallet(&mut self, wallet_id: &str) -> Result<()> {
        let u = self.unlocked()?;
        if !u.contents.wallets.iter().any(|w| w.id == wallet_id) {
            return Err(WalletError::NotFound);
        }
        let mut next = u.contents.clone();
        next.wallets.retain(|w| w.id != wallet_id);
        self.commit(next)
    }

    /// Returns the wallet's words after re-checking `password` against the
    /// vault file. The words are zeroized when the returned value is dropped.
    pub fn reveal_phrase(
        &mut self,
        wallet_id: &str,
        password: &str,
    ) -> Result<Zeroizing<Vec<String>>> {
        self.verify_password(password)?;
        let wallet = self.wallet_of_kind(wallet_id, WalletKind::Phrase)?;
        Ok(split_words(&wallet.secret))
    }

    /// Returns the wallet's private key (canonical base58 of the 64-byte
    /// keypair) after re-checking `password` against the vault file.
    /// `InvalidInput` for phrase wallets. Zeroized when dropped.
    pub fn reveal_private_key(
        &mut self,
        wallet_id: &str,
        password: &str,
    ) -> Result<Zeroizing<String>> {
        self.verify_password(password)?;
        let wallet = self.wallet_of_kind(wallet_id, WalletKind::PrivateKey)?;
        // Exact-size copy into a fresh zeroizing buffer.
        let mut out = Zeroizing::new(String::with_capacity(wallet.secret.len()));
        out.push_str(&wallet.secret);
        Ok(out)
    }

    /// Re-encrypts the vault under `new` after checking `old` against the
    /// vault file.
    pub fn change_password(&mut self, old: &str, new: &str) -> Result<()> {
        self.verify_password(old)?;
        check_strength(new)?;
        self.check_auto_lock();
        let u = self.inner.as_mut().ok_or(WalletError::Locked)?;
        write_vault(&self.vault_path, new, &u.contents)?;
        u.password = Zeroizing::new(new.to_owned());
        Ok(())
    }

    /// Lends the wallet's BIP39 seed to `f`; the seed is zeroized afterwards.
    /// `InvalidInput` for private-key wallets (they have no seed).
    pub fn with_seed<R>(&mut self, wallet_id: &str, f: impl FnOnce(&[u8; 64]) -> R) -> Result<R> {
        let wallet = self.wallet_of_kind(wallet_id, WalletKind::Phrase)?;
        let seed = phrase_to_seed(&wallet.secret);
        Ok(f(&seed))
    }

    /// Lends the signing keypair of the account `(wallet_id, scheme)` to `f`;
    /// the keypair is dropped (its secret zeroized) when `f` returns.
    ///
    /// - Phrase wallet: derived from the seed with `scheme`;
    ///   `ImportedKey` is `InvalidInput`.
    /// - Private-key wallet: `scheme` must be `ImportedKey`, else
    ///   `InvalidInput`.
    ///
    /// Callers still compare the keypair's public key with the account they
    /// expect (the send path's `SignerMismatch` check).
    pub fn with_keypair<R>(
        &mut self,
        wallet_id: &str,
        scheme: &DerivationScheme,
        f: impl FnOnce(&Keypair) -> R,
    ) -> Result<R> {
        let wallet = self.wallet(wallet_id)?;
        let keypair = match (wallet.kind, scheme) {
            (WalletKind::Phrase, DerivationScheme::ImportedKey) => {
                return Err(WalletError::InvalidInput(ERR_PHRASE_WALLET.into()))
            }
            (WalletKind::Phrase, _) => derive_keypair(&phrase_to_seed(&wallet.secret), scheme)?,
            (WalletKind::PrivateKey, DerivationScheme::ImportedKey) => {
                // Stored canonical; re-parsing re-checks the public half.
                parse_private_keypair(&wallet.secret)?
            }
            (WalletKind::PrivateKey, _) => {
                return Err(WalletError::InvalidInput(ERR_KEY_WALLET.into()))
            }
        };
        let out = f(&keypair);
        drop(keypair);
        Ok(out)
    }

    /// Checks `password` by decrypting the vault file (full Argon2 cost).
    /// Requires an unlocked session.
    pub fn verify_password(&mut self, password: &str) -> Result<()> {
        self.unlocked()?;
        // The decrypted copy is dropped (zeroized) immediately.
        read_vault(&self.vault_path, password).map(drop)
    }

    // --- internals ---

    /// Counts a wrong PIN; at the limit the PIN-locked state is dropped.
    fn pin_failed(&mut self) -> WalletError {
        self.pin_failures += 1;
        let remaining = MAX_PIN_ATTEMPTS.saturating_sub(self.pin_failures);
        if remaining == 0 {
            self.pin_locked = None;
            self.pin_failures = 0;
        }
        WalletError::WrongPin { remaining }
    }

    fn mark_activity(&mut self) {
        self.last_activity = Instant::now();
        self.last_activity_wall = SystemTime::now();
    }

    /// True if either clock says `auto_lock` has passed since the last
    /// activity. A wall clock set backwards yields zero, never extra time.
    fn idle_expired(&self) -> bool {
        let mono = self.last_activity.elapsed();
        let wall = SystemTime::now()
            .duration_since(self.last_activity_wall)
            .unwrap_or(Duration::ZERO);
        mono >= self.auto_lock || wall >= self.auto_lock
    }

    /// Test hook: shift the recorded wall-clock activity time (simulates a
    /// suspend, or a clock change) without sleeping.
    #[cfg(test)]
    fn shift_wall_clock_activity(&mut self, by: Duration, into_past: bool) {
        self.last_activity_wall = if into_past {
            self.last_activity_wall - by
        } else {
            self.last_activity_wall + by
        };
    }

    /// Applies auto-lock, then returns the unlocked state or `Locked`.
    fn unlocked(&mut self) -> Result<&mut Unlocked> {
        self.check_auto_lock();
        self.inner.as_mut().ok_or(WalletError::Locked)
    }

    /// The stored wallet `wallet_id` (`Locked`, `NotFound`).
    fn wallet(&mut self, wallet_id: &str) -> Result<&VaultWallet> {
        let u = self.unlocked()?;
        u.contents
            .wallets
            .iter()
            .find(|w| w.id == wallet_id)
            .ok_or(WalletError::NotFound)
    }

    /// [`Self::wallet`], `InvalidInput` unless it is of `kind`.
    fn wallet_of_kind(&mut self, wallet_id: &str, kind: WalletKind) -> Result<&VaultWallet> {
        let wallet = self.wallet(wallet_id)?;
        match (wallet.kind, kind) {
            (a, b) if a == b => Ok(wallet),
            (WalletKind::PrivateKey, _) => Err(WalletError::InvalidInput(ERR_KEY_WALLET.into())),
            (WalletKind::Phrase, _) => Err(WalletError::InvalidInput(ERR_PHRASE_WALLET.into())),
        }
    }

    /// Adds a canonical secret (normalized phrase or canonical private key)
    /// as a new wallet of `kind`; rejects duplicates.
    fn add_wallet(&mut self, kind: WalletKind, secret: Zeroizing<String>) -> Result<String> {
        let u = self.unlocked()?;
        if u.contents
            .wallets
            .iter()
            .any(|w| w.kind == kind && w.secret.as_str() == secret.as_str())
        {
            return Err(WalletError::DuplicateWallet);
        }
        let wallet = VaultWallet::new(kind, secret);
        let id = wallet.id.clone();
        let mut next = u.contents.clone();
        next.wallets.push(wallet);
        self.commit(next)?;
        Ok(id)
    }

    /// Writes `next` under the session password, then swaps it in. On a
    /// failed write, memory keeps the old contents (matching the file).
    fn commit(&mut self, next: VaultContents) -> Result<()> {
        self.check_auto_lock();
        let u = self.inner.as_mut().ok_or(WalletError::Locked)?;
        write_vault(&self.vault_path, &u.password, &next)?;
        // The old contents are dropped here, zeroizing their phrases.
        u.contents = next;
        Ok(())
    }
}

fn check_strength(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(WalletError::WeakPassword);
    }
    Ok(())
}

/// Splits into words held in a zeroizing buffer. Capacity is reserved up
/// front so the Vec never reallocates; each word is an exact-size copy.
fn split_words(phrase: &str) -> Zeroizing<Vec<String>> {
    let mut words = Zeroizing::new(Vec::with_capacity(phrase.split(' ').count()));
    words.extend(phrase.split(' ').map(str::to_owned));
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::derivation::{derive_address, DerivationScheme};
    use crate::vault::{read_vault, WalletKind};

    const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    const PHRASE2: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";
    const PASSWORD: &str = "correct horse battery staple";
    const LONG: Duration = Duration::from_secs(3600);

    /// Unique temp directory removed on drop. Not created up front, so
    /// `initialize` has to create the vault's parent directories.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("wallet-core-session-{}", uuid::Uuid::new_v4())))
        }
        fn vault(&self) -> PathBuf {
            self.0.join("nested").join("vault.bin")
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn file_wallet_count(path: &std::path::Path, password: &str) -> usize {
        read_vault(path, password).unwrap().wallets.len()
    }

    fn unlocked_session(dir: &TempDir) -> Session {
        let mut s = Session::new(dir.vault(), LONG);
        s.initialize(PASSWORD).unwrap();
        s
    }

    #[test]
    fn initialize_then_unlock() {
        let dir = TempDir::new();
        let mut s = Session::new(dir.vault(), LONG);
        assert!(!s.is_initialized());
        assert!(!s.is_unlocked());
        s.initialize(PASSWORD).unwrap();
        assert!(s.is_initialized());
        assert!(s.is_unlocked());
        assert_eq!(file_wallet_count(&dir.vault(), PASSWORD), 0);
        // A second initialize must not clobber the existing vault.
        assert_eq!(s.initialize(PASSWORD), Err(WalletError::AlreadyInitialized));

        s.lock();
        assert!(!s.is_unlocked());
        assert_eq!(s.unlock("wrong password!"), Err(WalletError::WrongPassword));
        assert!(!s.is_unlocked());
        s.unlock(PASSWORD).unwrap();
        assert!(s.is_unlocked());

        // A fresh session over the same file sees it as initialized.
        let mut s2 = Session::new(dir.vault(), LONG);
        assert!(s2.is_initialized());
        assert!(!s2.is_unlocked());
        s2.unlock(PASSWORD).unwrap();
        assert!(s2.is_unlocked());
    }

    #[test]
    fn locked_session_refuses_seed_access() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        let id = s.import_wallet(PHRASE).unwrap();
        let first = s.with_seed(&id, |seed| seed[0]).unwrap();
        assert_eq!(first, crate::derivation::phrase_to_seed(PHRASE)[0]);
        assert_eq!(s.with_seed("nope", |_| ()), Err(WalletError::NotFound));

        s.lock();
        assert_eq!(s.with_seed(&id, |_| ()), Err(WalletError::Locked));
        assert_eq!(s.import_wallet(PHRASE2), Err(WalletError::Locked));
        assert_eq!(s.remove_wallet(&id), Err(WalletError::Locked));
        assert_eq!(s.begin_new_wallet(12).map(|_| ()), Err(WalletError::Locked));
        assert_eq!(s.confirm_new_wallet("x"), Err(WalletError::Locked));
        assert_eq!(s.reveal_phrase(&id, PASSWORD), Err(WalletError::Locked));
        assert_eq!(s.verify_password(PASSWORD), Err(WalletError::Locked));
        assert_eq!(
            s.change_password(PASSWORD, "another password"),
            Err(WalletError::Locked)
        );
    }

    #[test]
    fn auto_lock_after_inactivity() {
        let dir = TempDir::new();
        let mut s = Session::new(dir.vault(), Duration::from_millis(50));
        s.initialize(PASSWORD).unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert!(s.check_auto_lock());
        assert!(!s.is_unlocked());
        // Already locked: nothing more to do.
        assert!(!s.check_auto_lock());
    }

    #[test]
    fn touch_extends_session() {
        // Wide margins (>= 300 ms either side) so OS sleep granularity
        // cannot cause flakes.
        let dir = TempDir::new();
        let mut s = Session::new(dir.vault(), Duration::from_millis(600));
        s.initialize(PASSWORD).unwrap();
        s.lock();
        s.touch(); // no effect while locked
        assert!(!s.is_unlocked());
        s.unlock(PASSWORD).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        s.touch();
        std::thread::sleep(Duration::from_millis(300));
        assert!(s.is_unlocked()); // 700 ms since unlock, 300 since touch
        std::thread::sleep(Duration::from_millis(700));
        assert!(!s.is_unlocked());
    }

    #[test]
    fn auto_lock_applies_before_operations() {
        let dir = TempDir::new();
        let mut s = Session::new(dir.vault(), Duration::from_millis(300));
        s.initialize(PASSWORD).unwrap();
        let id = s.import_wallet(PHRASE).unwrap();
        std::thread::sleep(Duration::from_millis(450));
        assert_eq!(s.with_seed(&id, |_| ()), Err(WalletError::Locked));
    }

    #[test]
    fn auto_lock_counts_wall_clock_time_while_suspended() {
        // Monotonic clock barely moved, but the wall clock says 8 hours
        // passed (e.g. lid closed): must lock.
        let dir = TempDir::new();
        let mut s = Session::new(dir.vault(), DEFAULT_AUTO_LOCK);
        s.initialize(PASSWORD).unwrap();
        assert!(s.is_unlocked());
        s.shift_wall_clock_activity(Duration::from_secs(8 * 3600), true);
        assert!(s.check_auto_lock());
        assert!(!s.is_unlocked());

        // touch resets the wall-clock reference too.
        s.unlock(PASSWORD).unwrap();
        s.shift_wall_clock_activity(Duration::from_secs(10 * 60), true);
        s.touch();
        s.shift_wall_clock_activity(Duration::from_secs(10 * 60), true);
        assert!(s.is_unlocked()); // only 10 of 15 minutes since touch
    }

    #[test]
    fn wall_clock_going_backwards_counts_as_zero() {
        // Recorded activity is in the "future" (clock was set back): treated
        // as zero elapsed, not as a huge or negative duration.
        let dir = TempDir::new();
        let mut s = Session::new(dir.vault(), DEFAULT_AUTO_LOCK);
        s.initialize(PASSWORD).unwrap();
        s.shift_wall_clock_activity(Duration::from_secs(24 * 3600), false);
        assert!(!s.check_auto_lock());
        assert!(s.is_unlocked());
    }

    #[test]
    fn default_auto_lock_is_fifteen_minutes() {
        assert_eq!(DEFAULT_AUTO_LOCK, Duration::from_secs(900));
    }

    #[test]
    fn new_wallet_needs_confirm() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        let (pending, words) = s.begin_new_wallet(12).unwrap();
        assert_eq!(words.len(), 12);
        assert_eq!(file_wallet_count(&dir.vault(), PASSWORD), 0);
        assert_eq!(s.confirm_new_wallet("wrong-id"), Err(WalletError::NotFound));
        let id = s.confirm_new_wallet(&pending).unwrap();
        assert_eq!(file_wallet_count(&dir.vault(), PASSWORD), 1);
        // Pending is consumed.
        assert_eq!(s.confirm_new_wallet(&pending), Err(WalletError::NotFound));
        assert_eq!(*s.reveal_phrase(&id, PASSWORD).unwrap(), *words);

        // A new begin replaces the old pending.
        let (p1, _) = s.begin_new_wallet(24).unwrap();
        let (p2, w2) = s.begin_new_wallet(12).unwrap();
        assert_eq!(w2.len(), 12);
        assert_eq!(s.confirm_new_wallet(&p1), Err(WalletError::NotFound));
        // Lock clears pending.
        s.lock();
        s.unlock(PASSWORD).unwrap();
        assert_eq!(s.confirm_new_wallet(&p2), Err(WalletError::NotFound));
        assert_eq!(file_wallet_count(&dir.vault(), PASSWORD), 1);
        assert_eq!(
            s.begin_new_wallet(13).map(|_| ()),
            Err(WalletError::InvalidPhrase)
        );
    }

    #[test]
    fn import_duplicate_phrase_rejected() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        s.import_wallet(PHRASE).unwrap();
        let messy = format!("  {}  ", PHRASE.to_uppercase().replace(' ', "   "));
        assert_eq!(s.import_wallet(&messy), Err(WalletError::DuplicateWallet));
        assert_eq!(file_wallet_count(&dir.vault(), PASSWORD), 1);
        assert_eq!(
            s.import_wallet("abandon abandon abandon"),
            Err(WalletError::InvalidPhrase)
        );
        let id2 = s.import_wallet(PHRASE2).unwrap();
        assert_eq!(file_wallet_count(&dir.vault(), PASSWORD), 2);

        assert_eq!(s.remove_wallet("nope"), Err(WalletError::NotFound));
        s.remove_wallet(&id2).unwrap();
        assert_eq!(file_wallet_count(&dir.vault(), PASSWORD), 1);
        assert_eq!(s.with_seed(&id2, |_| ()), Err(WalletError::NotFound));
    }

    #[test]
    fn reveal_requires_correct_password() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        let id = s
            .import_wallet(&format!(" {} ", PHRASE.to_uppercase()))
            .unwrap();
        assert_eq!(
            s.reveal_phrase(&id, "wrong password!"),
            Err(WalletError::WrongPassword)
        );
        assert_eq!(
            s.reveal_phrase("nope", PASSWORD),
            Err(WalletError::NotFound)
        );
        let words = s.reveal_phrase(&id, PASSWORD).unwrap();
        assert_eq!(words.join(" "), PHRASE);
        assert_eq!(
            s.verify_password("wrong password!"),
            Err(WalletError::WrongPassword)
        );
        s.verify_password(PASSWORD).unwrap();
    }

    #[test]
    fn change_password_rewrites_vault() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        s.import_wallet(PHRASE).unwrap();
        const NEW: &str = "a brand new password";
        assert_eq!(
            s.change_password("wrong password!", NEW),
            Err(WalletError::WrongPassword)
        );
        assert_eq!(
            s.change_password(PASSWORD, "short"),
            Err(WalletError::WeakPassword)
        );
        s.verify_password(PASSWORD).unwrap();
        s.change_password(PASSWORD, NEW).unwrap();
        // In-memory password follows: later writes use the new one.
        s.import_wallet(PHRASE2).unwrap();
        assert_eq!(file_wallet_count(&dir.vault(), NEW), 2);

        let mut s2 = Session::new(dir.vault(), LONG);
        assert_eq!(s2.unlock(PASSWORD), Err(WalletError::WrongPassword));
        s2.unlock(NEW).unwrap();
        s2.verify_password(NEW).unwrap();
    }

    #[test]
    fn weak_password_rejected() {
        let dir = TempDir::new();
        let mut s = Session::new(dir.vault(), LONG);
        assert_eq!(s.initialize("1234567"), Err(WalletError::WeakPassword));
        assert!(!s.is_initialized());
        assert!(!s.is_unlocked());
        s.initialize("12345678").unwrap();
    }

    // --- private-key wallets ---

    fn key_pair() -> solana_keypair::Keypair {
        solana_keypair::Keypair::new_from_array([42u8; 32])
    }

    #[test]
    fn import_private_key_duplicate_rejected() {
        use solana_keypair::Signer;
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        let kp = key_pair();
        let b58 = kp.to_base58_string();
        let (id, address) = s.import_private_key(&b58).unwrap();
        assert_eq!(address, kp.pubkey().to_string());
        assert_eq!(s.wallet_kind(&id).unwrap(), WalletKind::PrivateKey);
        assert_eq!(file_wallet_count(&dir.vault(), PASSWORD), 1);
        // Stored canonicalized, under the private-key kind.
        let file = read_vault(&dir.vault(), PASSWORD).unwrap();
        assert_eq!(file.wallets[0].kind, WalletKind::PrivateKey);
        assert_eq!(file.wallets[0].secret.as_str(), b58);

        // The same key in any accepted form is a duplicate.
        let mut json = Vec::new();
        solana_keypair::write_keypair(&kp, &mut json).unwrap();
        let json = String::from_utf8(json).unwrap();
        for again in [b58.clone(), format!(" {b58}\n"), json] {
            assert_eq!(
                s.import_private_key(&again),
                Err(WalletError::DuplicateWallet)
            );
        }
        // The bare 32-byte secret (or the address) is refused outright.
        let short = bs58::encode(kp.secret_bytes()).into_string();
        assert_eq!(
            s.import_private_key(&short),
            Err(WalletError::LooksLikeAddress)
        );
        assert_eq!(
            s.import_private_key(&address),
            Err(WalletError::LooksLikeAddress)
        );
        assert_eq!(file_wallet_count(&dir.vault(), PASSWORD), 1);
        assert_eq!(
            s.import_private_key("garbage"),
            Err(WalletError::InvalidPrivateKey)
        );
        // Phrase wallets and key wallets coexist.
        let pid = s.import_wallet(PHRASE).unwrap();
        assert_eq!(s.wallet_kind(&pid).unwrap(), WalletKind::Phrase);
        assert_eq!(s.wallet_kind("nope"), Err(WalletError::NotFound));
        // Survives lock/unlock (read back from disk).
        s.lock();
        assert_eq!(s.import_private_key(&b58), Err(WalletError::Locked));
        assert_eq!(s.wallet_kind(&id), Err(WalletError::Locked));
        s.unlock(PASSWORD).unwrap();
        assert_eq!(s.wallet_kind(&id).unwrap(), WalletKind::PrivateKey);
        // Removable; then importable again.
        s.remove_wallet(&id).unwrap();
        let (id2, address2) = s.import_private_key(&b58).unwrap();
        assert_ne!(id2, id);
        assert_eq!(address2, address);
    }

    #[test]
    fn with_keypair_for_imported_key_signs() {
        use solana_keypair::Signer;
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        let kp = key_pair();
        let (id, address) = s.import_private_key(&kp.to_base58_string()).unwrap();
        let (pubkey, sig) = s
            .with_keypair(&id, &DerivationScheme::ImportedKey, |k| {
                (k.pubkey().to_string(), k.sign_message(b"hello"))
            })
            .unwrap();
        assert_eq!(pubkey, address);
        assert_eq!(sig, kp.sign_message(b"hello"));
        // Phrase wallets derive with the given scheme, as before.
        let pid = s.import_wallet(PHRASE).unwrap();
        let seed = crate::derivation::phrase_to_seed(PHRASE);
        for scheme in [DerivationScheme::Standard(0), DerivationScheme::Legacy(3)] {
            let got = s
                .with_keypair(&pid, &scheme, |k| k.pubkey().to_string())
                .unwrap();
            assert_eq!(got, derive_address(&seed, &scheme).unwrap());
        }
        assert_eq!(
            s.with_keypair("nope", &DerivationScheme::ImportedKey, |_| ()),
            Err(WalletError::NotFound)
        );
        s.lock();
        assert_eq!(
            s.with_keypair(&id, &DerivationScheme::ImportedKey, |_| ()),
            Err(WalletError::Locked)
        );
    }

    #[test]
    fn phrase_and_key_kind_mismatch_is_invalid_input() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        let (kid, _) = s
            .import_private_key(&key_pair().to_base58_string())
            .unwrap();
        let pid = s.import_wallet(PHRASE).unwrap();
        let invalid = |r: Result<()>| matches!(r, Err(WalletError::InvalidInput(_)));
        // Key wallet: only the imported-key scheme; no seed.
        for scheme in [
            DerivationScheme::Standard(0),
            DerivationScheme::Legacy(0),
            DerivationScheme::Root,
            DerivationScheme::BareSeed,
        ] {
            assert!(invalid(s.with_keypair(&kid, &scheme, |_| ())), "{scheme:?}");
        }
        assert!(invalid(s.with_seed(&kid, |_| ())));
        // Phrase wallet: never the imported-key scheme.
        assert!(invalid(s.with_keypair(
            &pid,
            &DerivationScheme::ImportedKey,
            |_| ()
        )));
        assert!(s.with_seed(&pid, |_| ()).is_ok());
        // Constant messages (no secret, no id).
        let Err(WalletError::InvalidInput(m)) = s.with_seed(&kid, |_| ()) else {
            panic!()
        };
        assert!(!m.contains(&kid));
    }

    #[test]
    fn reveal_private_key_requires_password_and_kind() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        let kp = key_pair();
        let mut json = Vec::new();
        solana_keypair::write_keypair(&kp, &mut json).unwrap();
        // Imported from the CLI format, revealed in the canonical base58.
        let (kid, _) = s
            .import_private_key(std::str::from_utf8(&json).unwrap())
            .unwrap();
        let pid = s.import_wallet(PHRASE).unwrap();
        assert_eq!(
            s.reveal_private_key(&kid, "wrong password!"),
            Err(WalletError::WrongPassword)
        );
        assert_eq!(
            s.reveal_private_key("nope", PASSWORD),
            Err(WalletError::NotFound)
        );
        assert!(matches!(
            s.reveal_private_key(&pid, PASSWORD),
            Err(WalletError::InvalidInput(_))
        ));
        assert!(matches!(
            s.reveal_phrase(&kid, PASSWORD),
            Err(WalletError::InvalidInput(_))
        ));
        let key = s.reveal_private_key(&kid, PASSWORD).unwrap();
        assert_eq!(key.as_str(), kp.to_base58_string());
        // Phrase reveal unchanged.
        assert_eq!(s.reveal_phrase(&pid, PASSWORD).unwrap().join(" "), PHRASE);
        s.lock();
        assert_eq!(
            s.reveal_private_key(&kid, PASSWORD),
            Err(WalletError::Locked)
        );
    }

    #[test]
    fn failed_write_keeps_memory_consistent_with_disk() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        let id = s.import_wallet(PHRASE).unwrap();
        // Pin the atomic write's temp name and occupy it with a directory
        // so every write fails.
        crate::vault::set_fixed_tmp_tag(Some("fixed"));
        let tmp = dir.vault().with_file_name("vault.bin.fixed.tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        assert!(matches!(s.import_wallet(PHRASE2), Err(WalletError::Io(_))));
        assert!(matches!(s.remove_wallet(&id), Err(WalletError::Io(_))));
        let (pending, _) = s.begin_new_wallet(12).unwrap();
        assert!(matches!(
            s.confirm_new_wallet(&pending),
            Err(WalletError::Io(_))
        ));
        assert!(matches!(
            s.change_password(PASSWORD, "another password"),
            Err(WalletError::Io(_))
        ));
        std::fs::remove_dir_all(&tmp).unwrap();
        crate::vault::set_fixed_tmp_tag(None);

        // Memory still matches the file: id present, PHRASE2 not, old password.
        assert!(s.with_seed(&id, |_| ()).is_ok());
        s.verify_password(PASSWORD).unwrap();
        // Pending survives a failed confirm so the user can retry.
        s.confirm_new_wallet(&pending).unwrap();
        s.import_wallet(PHRASE2).unwrap();
        assert_eq!(file_wallet_count(&dir.vault(), PASSWORD), 3);
    }

    const PIN: &str = "4821";

    #[test]
    fn without_a_pin_lock_is_a_full_lock() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        assert!(!s.has_pin().unwrap());
        s.lock();
        assert!(!s.is_pin_locked());
        assert_eq!(s.unlock_with_pin(PIN), Err(WalletError::Locked));
        // Sends ask for the password.
        s.unlock(PASSWORD).unwrap();
        s.verify_send_auth(PASSWORD).unwrap();
        assert_eq!(
            s.verify_send_auth("wrong password!"),
            Err(WalletError::WrongPassword)
        );
    }

    #[test]
    fn pin_needs_the_password_and_is_stored_encrypted() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        assert_eq!(
            s.set_pin("wrong password!", PIN),
            Err(WalletError::WrongPassword)
        );
        assert!(matches!(
            s.set_pin(PASSWORD, "12"),
            Err(WalletError::InvalidInput(_))
        ));
        s.set_pin(PASSWORD, PIN).unwrap();
        assert!(s.has_pin().unwrap());
        // In the file, inside the encrypted payload only.
        assert!(read_vault(&dir.vault(), PASSWORD).unwrap().pin.is_some());
        let raw = std::fs::read(dir.vault()).unwrap();
        assert!(!raw.windows(4).any(|w| w == PIN.as_bytes()));
        // A fresh session (app restart) needs the password, then knows the PIN.
        let mut s2 = Session::new(dir.vault(), LONG);
        assert!(!s2.is_pin_locked());
        assert_eq!(s2.unlock_with_pin(PIN), Err(WalletError::Locked));
        s2.unlock(PASSWORD).unwrap();
        assert!(s2.has_pin().unwrap());
        // Survives a password change.
        s2.change_password(PASSWORD, "another password").unwrap();
        assert!(s2.has_pin().unwrap());
    }

    #[test]
    fn pin_lock_and_unlock() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        let id = s.import_wallet(PHRASE).unwrap();
        s.set_pin(PASSWORD, PIN).unwrap();
        s.lock();
        assert!(s.is_pin_locked());
        assert!(!s.is_unlocked());
        assert_eq!(s.with_seed(&id, |_| ()), Err(WalletError::Locked));
        assert!(matches!(
            s.unlock_with_pin("12"),
            Err(WalletError::InvalidInput(_))
        ));
        assert_eq!(
            s.unlock_with_pin("0000"),
            Err(WalletError::WrongPin { remaining: 4 })
        );
        s.unlock_with_pin(PIN).unwrap();
        assert!(s.is_unlocked() && !s.is_pin_locked());
        assert!(s.with_seed(&id, |_| ()).is_ok());
        // The password also ends a PIN lock.
        s.lock();
        s.unlock(PASSWORD).unwrap();
        assert!(!s.is_pin_locked());
    }

    #[test]
    fn auto_lock_is_a_pin_lock() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        s.set_pin(PASSWORD, PIN).unwrap();
        s.set_auto_lock(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(80));
        assert!(s.check_auto_lock());
        assert!(s.is_pin_locked());
        s.unlock_with_pin(PIN).unwrap();
        assert!(s.is_unlocked());
    }

    #[test]
    fn five_wrong_pins_require_the_password() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        s.set_pin(PASSWORD, PIN).unwrap();
        s.lock();
        for left in (1..MAX_PIN_ATTEMPTS).rev() {
            assert_eq!(
                s.unlock_with_pin("1111"),
                Err(WalletError::WrongPin { remaining: left })
            );
        }
        assert_eq!(
            s.unlock_with_pin("1111"),
            Err(WalletError::WrongPin { remaining: 0 })
        );
        assert!(!s.is_pin_locked());
        // Even the right PIN no longer works.
        assert_eq!(s.unlock_with_pin(PIN), Err(WalletError::Locked));
        s.unlock(PASSWORD).unwrap();
        assert!(s.is_unlocked());
    }

    #[test]
    fn sends_use_the_pin_and_wrong_pins_lock_fully() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        s.set_pin(PASSWORD, PIN).unwrap();
        s.verify_send_auth(PIN).unwrap();
        // The password is not the send secret any more.
        assert!(matches!(
            s.verify_send_auth(PASSWORD),
            Err(WalletError::InvalidInput(_))
        ));
        // Failures count across unlock and send; success resets the count.
        assert_eq!(
            s.verify_send_auth("1111"),
            Err(WalletError::WrongPin { remaining: 4 })
        );
        s.lock();
        assert_eq!(
            s.unlock_with_pin("1111"),
            Err(WalletError::WrongPin { remaining: 3 })
        );
        s.unlock_with_pin(PIN).unwrap();
        for left in (1..MAX_PIN_ATTEMPTS).rev() {
            assert_eq!(
                s.verify_send_auth("1111"),
                Err(WalletError::WrongPin { remaining: left })
            );
        }
        assert_eq!(
            s.verify_send_auth("1111"),
            Err(WalletError::WrongPin { remaining: 0 })
        );
        assert!(!s.is_unlocked() && !s.is_pin_locked());
    }

    #[test]
    fn remove_pin_needs_the_password() {
        let dir = TempDir::new();
        let mut s = unlocked_session(&dir);
        s.set_pin(PASSWORD, PIN).unwrap();
        assert_eq!(
            s.remove_pin("wrong password!"),
            Err(WalletError::WrongPassword)
        );
        s.remove_pin(PASSWORD).unwrap();
        assert!(!s.has_pin().unwrap());
        assert!(read_vault(&dir.vault(), PASSWORD).unwrap().pin.is_none());
        s.lock();
        assert!(!s.is_pin_locked());
    }
}
