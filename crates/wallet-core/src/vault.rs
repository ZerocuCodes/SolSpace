//! Encrypted vault file holding every wallet secret: recovery phrases and
//! imported private keys.
//!
//! File layout (all integers little-endian):
//!
//! ```text
//! b"SOLV" | version: u8 (1 or 2) | m_kib: u32 | t: u32 | p: u32 | salt[16] | nonce[24] | ciphertext || tag[16]
//! ```
//!
//! Version 1: phrases only (the original format). Version 2: at least one
//! private-key wallet. A file holding a private key is always written as v2,
//! so a binary that predates private-key import (and accepts only v1)
//! refuses it instead of misreading the key as a phrase. Phrase-only vaults
//! stay v1, readable by older binaries. Both versions read; a v1 file that
//! contains a private key is rejected as malformed.
//!
//! The key is Argon2id(password, salt) with the header's parameters; the
//! payload is XChaCha20-Poly1305 over the JSON of [`VaultContents`], with the
//! whole 57-byte header as associated data, so any header change (including
//! the KDF parameters) fails authentication. Writes are atomic: the new file
//! is written to a fresh `<name>.<random>.tmp` (never shared with another
//! writer), synced, closed, then renamed over the vault; on failure the temp
//! file is removed.
//!
//! The derived key and every plaintext buffer are [`Zeroizing`]; errors carry
//! constant messages only.
//!
//! Payload JSON (one entry per wallet):
//!
//! ```text
//! {"wallets":[{"id":"<uuid>","kind":"phrase"|"privateKey","phrase":"<secret>","created_at":<secs>}]}
//! ```
//!
//! `kind` was added with private-key import; entries without it (every file
//! written before) decode as `phrase`. The secret keeps the JSON name
//! `phrase` for both kinds so old files decode unchanged.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{AeadInOut, KeyInit, Tag, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::WalletError;

const MAGIC: &[u8; 4] = b"SOLV";
/// Phrase-only vaults.
const VERSION_PHRASES: u8 = 1;
/// Vaults holding at least one private-key wallet.
const VERSION_KEYS: u8 = 2;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const KEY_LEN: usize = 32;
const HEADER_LEN: usize = 4 + 1 + 4 * 3 + SALT_LEN + NONCE_LEN;

/// Argon2id parameters used for every new write.
const M_KIB: u32 = 65536;
const T_COST: u32 = 3;
const P_COST: u32 = 1;

/// Upper bounds accepted when reading, so a tampered header cannot make us
/// allocate absurd memory or spin for hours before the AEAD check fails.
const MAX_M_KIB: u32 = 1024 * 1024; // 1 GiB
const MAX_T_COST: u32 = 16;
const MAX_P_COST: u32 = 16;

const ERR_READ: &str = "failed to read vault";
const ERR_WRITE: &str = "failed to write vault";
const ERR_FORMAT: &str = "vault file is malformed or unsupported";
const ERR_CRYPTO: &str = "vault encryption failed";
const ERR_RNG: &str = "system random number generator unavailable";

/// What a wallet's secret is.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum WalletKind {
    /// A normalized BIP39 English phrase (accounts are derived from it).
    #[default]
    Phrase,
    /// A single ed25519 key, stored as base58 of secret ‖ public (64 bytes).
    PrivateKey,
}

/// One stored wallet. `Debug` redacts the secret.
#[derive(Serialize, Deserialize, Clone)]
pub struct VaultWallet {
    /// UUID v4.
    pub id: String,
    /// Absent in files written before private-key import: `Phrase`.
    #[serde(default)]
    pub kind: WalletKind,
    /// The phrase or the canonical private key, per `kind`. Serialized as
    /// `phrase` (the original field name) for backward compatibility.
    #[serde(rename = "phrase")]
    pub secret: Zeroizing<String>,
    /// Unix seconds.
    pub created_at: i64,
}

impl VaultWallet {
    /// New entry with a fresh UUID v4 id and the current time.
    pub fn new(kind: WalletKind, secret: Zeroizing<String>) -> Self {
        let created_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            kind,
            secret,
            created_at,
        }
    }
}

impl std::fmt::Debug for VaultWallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultWallet")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("secret", &"<redacted>")
            .field("created_at", &self.created_at)
            .finish()
    }
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct VaultContents {
    pub wallets: Vec<VaultWallet>,
    /// Verifier of the unlock/send PIN (see [`crate::pin`]). Only ever stored
    /// inside the encrypted payload; older binaries ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<crate::pin::PinRecord>,
}

pub fn vault_exists(path: &Path) -> bool {
    path.is_file()
}

/// Encrypts `contents` under `password` with a fresh salt and nonce and
/// atomically replaces the file at `path`.
pub fn write_vault(
    path: &Path,
    password: &str,
    contents: &VaultContents,
) -> Result<(), WalletError> {
    // Serialize straight into a zeroizing buffer (reallocation-safe).
    let mut writer = ZeroizingWriter::with_capacity(estimate_json_len(contents));
    serde_json::to_writer(&mut writer, contents).map_err(|_| crypto_err())?;
    write_plaintext(path, password, version_for(contents), writer.0)
}

/// The format version `contents` must be written with.
fn version_for(contents: &VaultContents) -> u8 {
    if contents
        .wallets
        .iter()
        .any(|w| w.kind == WalletKind::PrivateKey)
    {
        VERSION_KEYS
    } else {
        VERSION_PHRASES
    }
}

/// Encrypts an already-serialized payload under header `version` and
/// atomically replaces `path`.
fn write_plaintext(
    path: &Path,
    password: &str,
    version: u8,
    mut buf: Zeroizing<Vec<u8>>,
) -> Result<(), WalletError> {
    let mut salt = [0u8; SALT_LEN];
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut salt).map_err(|_| WalletError::Io(ERR_RNG.into()))?;
    getrandom::fill(&mut nonce).map_err(|_| WalletError::Io(ERR_RNG.into()))?;

    let header = encode_header(version, M_KIB, T_COST, P_COST, &salt, &nonce);
    let params = Params::new(M_KIB, T_COST, P_COST, Some(KEY_LEN)).map_err(|_| crypto_err())?;
    let key = derive_key(password, &salt, params)?;

    let cipher = XChaCha20Poly1305::new_from_slice(&key[..]).map_err(|_| crypto_err())?;
    let tag = cipher
        .encrypt_inout_detached(&XNonce::from(nonce), &header, buf.as_mut_slice().into())
        .map_err(|_| crypto_err())?;
    // `buf` now holds ciphertext only.

    let mut out = Vec::with_capacity(HEADER_LEN + buf.len() + TAG_LEN);
    out.extend_from_slice(&header);
    out.extend_from_slice(&buf);
    out.extend_from_slice(tag.as_slice());

    atomic_write(path, &out).map_err(|_| WalletError::Io(ERR_WRITE.into()))
}

/// Decrypts the vault at `path`. `WrongPassword` on authentication failure
/// (wrong password or any tampering of header/ciphertext).
pub fn read_vault(path: &Path, password: &str) -> Result<VaultContents, WalletError> {
    let bytes = fs::read(path).map_err(|_| WalletError::Io(ERR_READ.into()))?;
    if bytes.len() < HEADER_LEN + TAG_LEN
        || &bytes[0..4] != MAGIC
        || !matches!(bytes[4], VERSION_PHRASES | VERSION_KEYS)
    {
        return Err(WalletError::Io(ERR_FORMAT.into()));
    }
    let version = bytes[4];
    let header = &bytes[..HEADER_LEN];
    let m = read_u32(header, 5);
    let t = read_u32(header, 9);
    let p = read_u32(header, 13);
    let salt = &header[17..17 + SALT_LEN];
    let nonce = XNonce::try_from(&header[17 + SALT_LEN..HEADER_LEN])
        .map_err(|_| WalletError::Io(ERR_FORMAT.into()))?;

    // The header is only authenticated after the KDF runs, so out-of-range
    // params are treated as tampering without running Argon2.
    if !(1..=MAX_T_COST).contains(&t) || !(1..=MAX_P_COST).contains(&p) || m > MAX_M_KIB {
        return Err(WalletError::WrongPassword);
    }
    let params = Params::new(m, t, p, Some(KEY_LEN)).map_err(|_| WalletError::WrongPassword)?;
    let key = derive_key(password, salt, params)?;

    let body = &bytes[HEADER_LEN..];
    let (ct, tag) = body.split_at(body.len() - TAG_LEN);
    let tag = Tag::try_from(tag).map_err(|_| WalletError::Io(ERR_FORMAT.into()))?;
    let mut buf = Zeroizing::new(ct.to_vec());

    let cipher = XChaCha20Poly1305::new_from_slice(&key[..]).map_err(|_| crypto_err())?;
    cipher
        .decrypt_inout_detached(&nonce, header, buf.as_mut_slice().into(), &tag)
        .map_err(|_| WalletError::WrongPassword)?;

    // Authenticated, so a parse failure means a writer bug, not tampering.
    let contents: VaultContents =
        serde_json::from_slice(&buf).map_err(|_| WalletError::Io(ERR_FORMAT.into()))?;
    // A v1 file never holds a private key (older binaries could not read it
    // safely); refuse the inconsistency rather than guess.
    if version == VERSION_PHRASES && version_for(&contents) != VERSION_PHRASES {
        return Err(WalletError::Io(ERR_FORMAT.into()));
    }
    Ok(contents)
}

fn crypto_err() -> WalletError {
    WalletError::Io(ERR_CRYPTO.into())
}

fn read_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn encode_header(
    version: u8,
    m: u32,
    t: u32,
    p: u32,
    salt: &[u8; SALT_LEN],
    nonce: &[u8; NONCE_LEN],
) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[0..4].copy_from_slice(MAGIC);
    h[4] = version;
    h[5..9].copy_from_slice(&m.to_le_bytes());
    h[9..13].copy_from_slice(&t.to_le_bytes());
    h[13..17].copy_from_slice(&p.to_le_bytes());
    h[17..17 + SALT_LEN].copy_from_slice(salt);
    h[17 + SALT_LEN..].copy_from_slice(nonce);
    h
}

fn derive_key(
    password: &str,
    salt: &[u8],
    params: Params,
) -> Result<Zeroizing<[u8; KEY_LEN]>, WalletError> {
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key[..])
        .map_err(|_| crypto_err())?;
    Ok(key)
}

fn estimate_json_len(c: &VaultContents) -> usize {
    16 + c
        .wallets
        .iter()
        .map(|w| w.secret.len() + w.id.len() + 96)
        .sum::<usize>()
}

/// `io::Write` into a `Zeroizing<Vec<u8>>` that never lets `Vec` reallocate
/// on its own: growth copies into a new zeroizing buffer and the old one is
/// wiped on drop, so no stale plaintext is left in freed memory.
struct ZeroizingWriter(Zeroizing<Vec<u8>>);

impl ZeroizingWriter {
    fn with_capacity(cap: usize) -> Self {
        Self(Zeroizing::new(Vec::with_capacity(cap)))
    }
}

impl Write for ZeroizingWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let need = self.0.len() + data.len();
        if need > self.0.capacity() {
            let mut grown = Zeroizing::new(Vec::with_capacity(need.max(self.0.capacity() * 2)));
            grown.extend_from_slice(&self.0);
            self.0 = grown; // old buffer zeroized on drop
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    /// Test hook: forces the random part of the next temp names.
    static FIXED_TMP_TAG: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Test hook: makes this thread's next vault temp names
/// `<name>.<tag>.tmp` (`None` restores random names).
#[cfg(test)]
pub(crate) fn set_fixed_tmp_tag(tag: Option<&str>) {
    FIXED_TMP_TAG.with(|t| *t.borrow_mut() = tag.map(String::from));
}

fn tmp_tag() -> String {
    #[cfg(test)]
    if let Some(tag) = FIXED_TMP_TAG.with(|t| t.borrow().clone()) {
        return tag;
    }
    uuid::Uuid::new_v4().simple().to_string()
}

/// `<name>.<random>.tmp` next to `path`.
fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", tmp_tag()));
    path.with_file_name(name)
}

fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = tmp_path(path);
    // `create_new`: never truncate or reuse a file this call did not create.
    let file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let result = write_then_rename(file, &tmp, path, data);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn write_then_rename(mut f: fs::File, tmp: &Path, path: &Path, data: &[u8]) -> io::Result<()> {
    f.write_all(data)?;
    f.sync_all()?;
    drop(f); // handle closed before rename (required on Windows)
    fs::rename(tmp, path)?;
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    const PASSWORD: &str = "correct horse battery staple";

    /// Unique temp directory removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let p =
                std::env::temp_dir().join(format!("wallet-core-vault-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn vault(&self) -> PathBuf {
            self.0.join("vault.bin")
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn wallet(phrase: &str, created_at: i64) -> VaultWallet {
        VaultWallet {
            id: uuid::Uuid::new_v4().to_string(),
            kind: WalletKind::Phrase,
            secret: Zeroizing::new(phrase.to_string()),
            created_at,
        }
    }

    fn contents(phrases: &[&str]) -> VaultContents {
        VaultContents {
            pin: None,
            wallets: phrases
                .iter()
                .enumerate()
                .map(|(i, p)| wallet(p, 1_700_000_000 + i as i64))
                .collect(),
        }
    }

    fn assert_same(a: &VaultContents, b: &VaultContents) {
        assert_eq!(a.wallets.len(), b.wallets.len());
        for (x, y) in a.wallets.iter().zip(&b.wallets) {
            assert_eq!(x.id, y.id);
            assert_eq!(*x.secret, *y.secret);
            assert_eq!(x.kind, y.kind);
            assert_eq!(x.created_at, y.created_at);
        }
    }

    #[test]
    fn roundtrip() {
        let dir = TempDir::new();
        let path = dir.vault();
        assert!(!vault_exists(&path));
        let c = contents(&[
            PHRASE,
            "legal winner thank year wave sausage worth useful legal winner thank yellow",
        ]);
        write_vault(&path, PASSWORD, &c).unwrap();
        assert!(vault_exists(&path));
        let back = read_vault(&path, PASSWORD).unwrap();
        assert_same(&c, &back);
        assert_eq!(tmp_files(&dir), Vec::<String>::new());
    }

    fn tmp_files(dir: &TempDir) -> Vec<String> {
        std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect()
    }

    /// Concurrent writers never share a temp file.
    #[test]
    fn temp_names_are_unique_and_never_reused() {
        let dir = TempDir::new();
        let path = dir.vault();
        let (a, b) = (tmp_path(&path), tmp_path(&path));
        assert_ne!(a, b);
        let name = a.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("vault.bin.") && name.ends_with(".tmp"),
            "{name}"
        );
        // Another writer's temp file in progress (the old fixed name, and a
        // random one) is left alone, and both writes succeed.
        let other = dir.0.join("vault.bin.tmp");
        std::fs::write(&other, b"other writer").unwrap();
        std::fs::write(&a, b"other writer").unwrap();
        write_vault(&path, PASSWORD, &contents(&[PHRASE])).unwrap();
        write_vault(&path, PASSWORD, &contents(&[PHRASE, PHRASE])).unwrap();
        assert_eq!(std::fs::read(&other).unwrap(), b"other writer");
        assert_eq!(std::fs::read(&a).unwrap(), b"other writer");
        assert_eq!(read_vault(&path, PASSWORD).unwrap().wallets.len(), 2);
        let mut left = tmp_files(&dir);
        left.sort();
        assert_eq!(left.len(), 2, "{left:?}");
    }

    #[test]
    fn wrong_password() {
        let dir = TempDir::new();
        let path = dir.vault();
        write_vault(&path, PASSWORD, &contents(&[PHRASE])).unwrap();
        assert_eq!(
            read_vault(&path, "wrong").err(),
            Some(WalletError::WrongPassword)
        );
    }

    #[test]
    fn tampered_header_rejected() {
        let dir = TempDir::new();
        let path = dir.vault();
        write_vault(&path, PASSWORD, &contents(&[PHRASE])).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        // Header: magic[0..4] version[4] m[5..9] t[9..13] p[13..17]. Flip low bit of t (3 -> 2).
        bytes[9] ^= 0x01;
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            read_vault(&path, PASSWORD).err(),
            Some(WalletError::WrongPassword)
        );
    }

    #[test]
    fn tampered_ciphertext_and_salt_rejected() {
        let dir = TempDir::new();
        let path = dir.vault();
        write_vault(&path, PASSWORD, &contents(&[PHRASE])).unwrap();
        let orig = std::fs::read(&path).unwrap();
        for idx in [17usize, 17 + 16, orig.len() - 1] {
            let mut bytes = orig.clone();
            bytes[idx] ^= 0x80;
            std::fs::write(&path, &bytes).unwrap();
            assert_eq!(
                read_vault(&path, PASSWORD).err(),
                Some(WalletError::WrongPassword),
                "byte {idx}"
            );
        }
    }

    #[test]
    fn absurd_params_rejected_without_running_kdf() {
        let dir = TempDir::new();
        let path = dir.vault();
        write_vault(&path, PASSWORD, &contents(&[PHRASE])).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        // m = 0xFFFF_FFFF KiB (~4 TiB) must not be attempted.
        bytes[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            read_vault(&path, PASSWORD).err(),
            Some(WalletError::WrongPassword)
        );
    }

    #[test]
    fn malformed_file_is_io_error() {
        let dir = TempDir::new();
        let path = dir.vault();
        std::fs::write(&path, b"SOLV").unwrap();
        assert!(matches!(
            read_vault(&path, PASSWORD),
            Err(WalletError::Io(_))
        ));
        std::fs::write(&path, vec![0u8; 200]).unwrap();
        assert!(matches!(
            read_vault(&path, PASSWORD),
            Err(WalletError::Io(_))
        ));
        let missing = dir.0.join("nope.bin");
        assert!(matches!(
            read_vault(&missing, PASSWORD),
            Err(WalletError::Io(_))
        ));
    }

    #[test]
    fn header_layout_and_fresh_salt_nonce() {
        let dir = TempDir::new();
        let path = dir.vault();
        let c = contents(&[PHRASE]);
        write_vault(&path, PASSWORD, &c).unwrap();
        let a = std::fs::read(&path).unwrap();
        assert_eq!(&a[0..4], b"SOLV");
        assert_eq!(a[4], 1);
        assert_eq!(u32::from_le_bytes(a[5..9].try_into().unwrap()), 65536);
        assert_eq!(u32::from_le_bytes(a[9..13].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(a[13..17].try_into().unwrap()), 1);
        write_vault(&path, PASSWORD, &c).unwrap();
        let b = std::fs::read(&path).unwrap();
        assert_ne!(&a[17..33], &b[17..33], "salt must be fresh per write");
        assert_ne!(&a[33..57], &b[33..57], "nonce must be fresh per write");
    }

    #[test]
    fn plaintext_not_in_file() {
        let dir = TempDir::new();
        let path = dir.vault();
        write_vault(&path, PASSWORD, &contents(&[PHRASE])).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes.windows(b"abandon".len()).any(|w| w == b"abandon"));
        assert!(!bytes.windows(b"wallets".len()).any(|w| w == b"wallets"));
    }

    #[test]
    fn failed_write_leaves_previous_vault_intact() {
        let dir = TempDir::new();
        let path = dir.vault();
        let v1 = contents(&[PHRASE]);
        write_vault(&path, PASSWORD, &v1).unwrap();
        // The temp path is taken (here by a directory): the write fails.
        set_fixed_tmp_tag(Some("fixed"));
        std::fs::create_dir(dir.0.join("vault.bin.fixed.tmp")).unwrap();
        let v2 = contents(&[PHRASE, PHRASE]);
        let r = write_vault(&path, PASSWORD, &v2);
        set_fixed_tmp_tag(None);
        assert!(matches!(r, Err(WalletError::Io(_))));
        let back = read_vault(&path, PASSWORD).unwrap();
        assert_same(&v1, &back);
        std::fs::remove_dir(dir.0.join("vault.bin.fixed.tmp")).unwrap();
        // The rename fails (target is a directory): the temp file is removed.
        let blocked = dir.0.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        std::fs::write(blocked.join("x"), b"x").unwrap();
        assert!(matches!(
            write_vault(&blocked, PASSWORD, &v2),
            Err(WalletError::Io(_))
        ));
        assert_eq!(tmp_files(&dir), Vec::<String>::new());
    }

    /// Review focus 2: a vault written before wallet kinds existed (entries
    /// `{id, phrase, created_at}` only) still decodes, as phrase wallets.
    #[test]
    fn legacy_vault_entries_decode_as_phrase() {
        let dir = TempDir::new();
        let path = dir.vault();
        // Byte-for-byte the JSON the previous release wrote.
        let legacy = format!(
            r#"{{"wallets":[{{"id":"11111111-2222-4333-8444-555555555555","phrase":"{PHRASE}","created_at":1700000000}}]}}"#
        );
        write_plaintext(&path, PASSWORD, 1, Zeroizing::new(legacy.into_bytes())).unwrap();
        let back = read_vault(&path, PASSWORD).unwrap();
        assert_eq!(back.wallets.len(), 1);
        let w = &back.wallets[0];
        assert_eq!(w.id, "11111111-2222-4333-8444-555555555555");
        assert_eq!(w.secret.as_str(), PHRASE);
        assert_eq!(w.created_at, 1_700_000_000);
        assert_eq!(w.kind, WalletKind::Phrase);
        // Re-written, it keeps the "phrase" field name and gains "kind".
        write_vault(&path, PASSWORD, &back).unwrap();
        assert_eq!(
            read_vault(&path, PASSWORD).unwrap().wallets[0].kind,
            WalletKind::Phrase
        );
        let json = serde_json::to_value(&back).unwrap();
        assert_eq!(json["wallets"][0]["phrase"], PHRASE);
        assert_eq!(json["wallets"][0]["kind"], "phrase");
    }

    #[test]
    fn private_key_kind_roundtrips() {
        let dir = TempDir::new();
        let path = dir.vault();
        let key = "4wBqpZM9xaSheZzJSMawUKKwhdpChKbZ5eu5ky4Vigw3TFEDDRpw9MhPsyLRBSGbyAGPkHYh9cMUFjmeXzYTdFyn";
        let c = VaultContents {
            pin: None,
            wallets: vec![
                wallet(PHRASE, 1),
                VaultWallet::new(WalletKind::PrivateKey, Zeroizing::new(key.to_string())),
            ],
        };
        write_vault(&path, PASSWORD, &c).unwrap();
        let back = read_vault(&path, PASSWORD).unwrap();
        assert_same(&c, &back);
        assert_eq!(back.wallets[0].kind, WalletKind::Phrase);
        assert_eq!(back.wallets[1].kind, WalletKind::PrivateKey);
        let json = serde_json::to_value(&back).unwrap();
        assert_eq!(json["wallets"][1]["kind"], "privateKey");
        assert_eq!(json["wallets"][1]["phrase"], key);
        // Unknown kinds are a format error, never silently a phrase.
        let bad = r#"{"wallets":[{"id":"x","phrase":"y","created_at":1,"kind":"other"}]}"#;
        write_plaintext(&path, PASSWORD, 2, Zeroizing::new(bad.as_bytes().to_vec())).unwrap();
        assert!(matches!(
            read_vault(&path, PASSWORD),
            Err(WalletError::Io(_))
        ));
        // Debug never prints the key.
        let s = format!("{c:?}");
        assert!(!s.contains(key) && !s.contains(&key[..10]), "{s}");
        assert!(s.contains("PrivateKey"));
    }

    /// Fix round 1 (downgrade hazard): a vault holding a private key is v2,
    /// so pre-import binaries (v1 only) refuse it; phrase-only stays v1.
    #[test]
    fn version_is_2_only_when_a_private_key_is_stored() {
        let dir = TempDir::new();
        let path = dir.vault();
        let version = |path: &Path| std::fs::read(path).unwrap()[4];
        let phrases = contents(&[PHRASE, PHRASE]);
        write_vault(&path, PASSWORD, &phrases).unwrap();
        assert_eq!(version(&path), 1);
        assert_same(&phrases, &read_vault(&path, PASSWORD).unwrap());

        let mut with_key = phrases.clone();
        with_key.wallets.push(VaultWallet::new(
            WalletKind::PrivateKey,
            Zeroizing::new("key".to_string()),
        ));
        write_vault(&path, PASSWORD, &with_key).unwrap();
        assert_eq!(version(&path), 2);
        assert_same(&with_key, &read_vault(&path, PASSWORD).unwrap());

        // Removing the last key goes back to v1.
        write_vault(&path, PASSWORD, &phrases).unwrap();
        assert_eq!(version(&path), 1);

        // Empty vault: v1.
        write_vault(&path, PASSWORD, &VaultContents::default()).unwrap();
        assert_eq!(version(&path), 1);

        // An older reader accepted exactly version 1: a v2 file fails its
        // check (simulated here as the byte it tested).
        write_vault(&path, PASSWORD, &with_key).unwrap();
        assert_ne!(version(&path), 1);

        // A v1 file that (inconsistently) holds a key is refused.
        let json = serde_json::to_vec(&with_key).unwrap();
        write_plaintext(&path, PASSWORD, 1, Zeroizing::new(json)).unwrap();
        assert!(matches!(
            read_vault(&path, PASSWORD),
            Err(WalletError::Io(_))
        ));

        // Unknown versions are refused before any KDF work.
        write_vault(&path, PASSWORD, &phrases).unwrap();
        for v in [0u8, 3, 255] {
            let mut bytes = std::fs::read(&path).unwrap();
            bytes[4] = v;
            std::fs::write(&path, &bytes).unwrap();
            assert!(
                matches!(read_vault(&path, PASSWORD), Err(WalletError::Io(_))),
                "{v}"
            );
        }
        // Flipping a valid version (1 <-> 2) breaks the AEAD (header is AAD).
        write_vault(&path, PASSWORD, &phrases).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[4] = 2;
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            read_vault(&path, PASSWORD).err(),
            Some(WalletError::WrongPassword)
        );
    }

    #[test]
    fn debug_redacts_phrase() {
        let c = contents(&[PHRASE]);
        let s = format!("{:?}", c);
        assert!(!s.contains("abandon"));
        assert!(s.contains("redacted"));
    }
}
