//! BIP39 + SLIP-0010 (ed25519) key derivation.
//!
//! Must restore the same addresses as Phantom/Solflare: BIP39 English, empty
//! passphrase, SLIP-0010 ed25519 (hardened only), standard path
//! `m/44'/501'/{i}'/0'`. Legacy schemes exist so older wallets can be found.
//!
//! Secret material (phrases, seeds, keys, chain codes) is held in
//! [`Zeroizing`] buffers and never appears in errors or `Debug` output.
//!
//! Imported private keys ([`parse_private_key`]) are not derived at all:
//! their accounts carry [`DerivationScheme::ImportedKey`], which every
//! seed-based function here refuses with `InvalidInput`.

use std::fmt::Write as _;

use bip39::{Language, Mnemonic};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha512;
use solana_keypair::{Keypair, Signer};
use zeroize::{Zeroize, Zeroizing};

use crate::WalletError;

const HARDENED: u32 = 0x8000_0000;
const PURPOSE: u32 = 44;
const SOLANA_COIN: u32 = 501;
const ROOT_PREFIX: &str = "m/44'/501'";
const BARE_SEED: &str = "bare-seed";
const IMPORTED_KEY: &str = "imported-key";
const ERR_NOT_SEED_SCHEME: &str = "an imported key is not derived from a recovery phrase";
const SECRET_LEN: usize = 32;
const KEYPAIR_LEN: usize = 64;
/// Longest base58 text of 64 bytes is 88 characters.
const MAX_B58_LEN: usize = 88;
const PBKDF2_ROUNDS: u32 = 2048;

/// How a 32-byte ed25519 secret is obtained from the 64-byte BIP39 seed.
///
/// Account indices must be `< 2^31` (they are always hardened). `parse`
/// enforces this. Constructing a variant with a larger index directly is a
/// bug: debug builds panic, release builds alias to `index - 2^31`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DerivationScheme {
    /// `m/44'/501'/{i}'/0'` (Phantom, Solflare, solana-cli default).
    Standard(u32),
    /// `m/44'/501'/{i}'` (older Solflare / Sollet style).
    Legacy(u32),
    /// `m/44'/501'`.
    Root,
    /// First 32 bytes of the BIP39 seed used directly as the secret.
    BareSeed,
    /// The single account of a private-key wallet: not derived from any
    /// seed. Seed-based derivation refuses it (`InvalidInput`); signing goes
    /// through `Session::with_keypair`.
    ImportedKey,
}

impl DerivationScheme {
    pub fn path_string(&self) -> String {
        match self {
            Self::Standard(i) => format!("{ROOT_PREFIX}/{i}'/0'"),
            Self::Legacy(i) => format!("{ROOT_PREFIX}/{i}'"),
            Self::Root => ROOT_PREFIX.to_string(),
            Self::BareSeed => BARE_SEED.to_string(),
            Self::ImportedKey => IMPORTED_KEY.to_string(),
        }
    }

    /// Parses exactly the strings produced by [`Self::path_string`].
    pub fn parse(s: &str) -> Result<Self, WalletError> {
        if s == BARE_SEED {
            return Ok(Self::BareSeed);
        }
        if s == IMPORTED_KEY {
            return Ok(Self::ImportedKey);
        }
        let rest = s
            .strip_prefix(ROOT_PREFIX)
            .ok_or(WalletError::InvalidDerivationPath)?;
        if rest.is_empty() {
            return Ok(Self::Root);
        }
        let rest = rest
            .strip_prefix('/')
            .ok_or(WalletError::InvalidDerivationPath)?;
        let parts: Vec<&str> = rest.split('/').collect();
        let idx = |c: &str| parse_hardened_index(c).ok_or(WalletError::InvalidDerivationPath);
        match parts.as_slice() {
            [a] => Ok(Self::Legacy(idx(a)?)),
            [a, b] if idx(b)? == 0 => Ok(Self::Standard(idx(a)?)),
            _ => Err(WalletError::InvalidDerivationPath),
        }
    }

    /// Path components (un-hardened values) for SLIP-0010; `None` for
    /// `BareSeed` and `ImportedKey`.
    fn components(&self) -> Option<Vec<u32>> {
        match *self {
            Self::Standard(i) => Some(vec![PURPOSE, SOLANA_COIN, i, 0]),
            Self::Legacy(i) => Some(vec![PURPOSE, SOLANA_COIN, i]),
            Self::Root => Some(vec![PURPOSE, SOLANA_COIN]),
            Self::BareSeed | Self::ImportedKey => None,
        }
    }
}

/// Canonical decimal followed by `'`, value `< 2^31`, no leading zeros.
fn parse_hardened_index(c: &str) -> Option<u32> {
    let digits = c.strip_suffix('\'')?;
    if digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || (digits.len() > 1 && digits.starts_with('0'))
    {
        return None;
    }
    let v: u32 = digits.parse().ok()?;
    (v < HARDENED).then_some(v)
}

/// Generates a new BIP39 English phrase of 12 or 24 words from OS randomness.
pub fn generate_phrase(word_count: usize) -> Result<Zeroizing<String>, WalletError> {
    let entropy_len = match word_count {
        12 => 16,
        24 => 32,
        _ => return Err(WalletError::InvalidPhrase),
    };
    let mut entropy = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut entropy[..entropy_len])
        .map_err(|_| WalletError::Io("system random number generator unavailable".into()))?;
    // Mnemonic is ZeroizeOnDrop (bip39 "zeroize" feature).
    let mnemonic = Mnemonic::from_entropy_in(Language::English, &entropy[..entropy_len])
        .map_err(|_| WalletError::InvalidPhrase)?;
    // Pre-size so the buffer never reallocates (which would leave stale copies).
    let mut out = Zeroizing::new(String::with_capacity(256));
    write!(out, "{mnemonic}").map_err(|_| WalletError::InvalidPhrase)?;
    Ok(out)
}

/// Trims, collapses whitespace runs to single spaces, ASCII-lowercases.
fn normalize(phrase: &str) -> Zeroizing<String> {
    // Output is never longer than the input, so this never reallocates.
    let mut out = Zeroizing::new(String::with_capacity(phrase.len()));
    for word in phrase.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        for ch in word.chars() {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

/// Normalizes `phrase` and checks it is a 12- or 24-word BIP39 English phrase
/// with a valid checksum. Returns the normalized phrase.
pub fn validate_phrase(phrase: &str) -> Result<Zeroizing<String>, WalletError> {
    let normalized = normalize(phrase);
    if !normalized.is_ascii() {
        return Err(WalletError::InvalidPhrase);
    }
    let words = normalized.split(' ').count();
    if normalized.is_empty() || !(words == 12 || words == 24) {
        return Err(WalletError::InvalidPhrase);
    }
    Mnemonic::parse_in_normalized(Language::English, &normalized)
        .map_err(|_| WalletError::InvalidPhrase)?;
    Ok(normalized)
}

/// BIP39 seed (PBKDF2-HMAC-SHA512, 2048 rounds, salt "mnemonic", empty
/// passphrase) of the normalized phrase.
///
/// **ASCII only.** BIP39 requires NFKD normalization; it is not applied here
/// because every valid English phrase is ASCII, for which NFKD is the
/// identity. Callers must pass a phrase that passed [`validate_phrase`]
/// (which rejects non-ASCII); non-ASCII input would yield a seed that differs
/// from other BIP39 implementations (debug builds assert on it).
pub fn phrase_to_seed(phrase: &str) -> Zeroizing<[u8; 64]> {
    let normalized = normalize(phrase);
    debug_assert!(
        normalized.is_ascii(),
        "phrase_to_seed requires an ASCII (validated) phrase"
    );
    let mut seed = Zeroizing::new([0u8; 64]);
    pbkdf2::pbkdf2_hmac::<Sha512>(
        normalized.as_bytes(),
        b"mnemonic",
        PBKDF2_ROUNDS,
        &mut seed[..],
    );
    seed
}

fn hmac_sha512(key: &[u8], parts: &[&[u8]]) -> Zeroizing<[u8; 64]> {
    let mut mac =
        <Hmac<Sha512> as KeyInit>::new_from_slice(key).expect("HMAC accepts keys of any length");
    for p in parts {
        mac.update(p);
    }
    let mut tmp = mac.finalize().into_bytes();
    let mut out = Zeroizing::new([0u8; 64]);
    out.copy_from_slice(&tmp);
    tmp[..].zeroize();
    out
}

/// SLIP-0010 ed25519 derivation. `path` holds un-hardened indices; every
/// level is hardened. Returns (private key, chain code).
fn slip10_derive(seed: &[u8], path: &[u32]) -> (Zeroizing<[u8; 32]>, Zeroizing<[u8; 32]>) {
    let mut key = Zeroizing::new([0u8; 32]);
    let mut chain = Zeroizing::new([0u8; 32]);
    let i = hmac_sha512(b"ed25519 seed", &[seed]);
    key.copy_from_slice(&i[..32]);
    chain.copy_from_slice(&i[32..]);
    for &index in path {
        debug_assert!(index < HARDENED, "SLIP-0010 index must be < 2^31");
        let be = (index | HARDENED).to_be_bytes();
        let i = hmac_sha512(&chain[..], &[&[0u8], &key[..], &be]);
        key.copy_from_slice(&i[..32]);
        chain.copy_from_slice(&i[32..]);
    }
    (key, chain)
}

/// The 32-byte ed25519 secret for `scheme`. `InvalidInput` for
/// [`DerivationScheme::ImportedKey`], which has no seed derivation.
pub fn derive_secret(
    seed: &[u8; 64],
    scheme: &DerivationScheme,
) -> Result<Zeroizing<[u8; 32]>, WalletError> {
    if *scheme == DerivationScheme::ImportedKey {
        return Err(WalletError::InvalidInput(ERR_NOT_SEED_SCHEME.into()));
    }
    Ok(match scheme.components() {
        Some(path) => slip10_derive(seed, &path).0,
        None => {
            let mut out = Zeroizing::new([0u8; 32]);
            out.copy_from_slice(&seed[..32]);
            out
        }
    })
}

/// Keypair for `scheme` (`InvalidInput` for `ImportedKey`). (`Keypair`'s
/// `Debug` prints only the public key, and its inner ed25519-dalek
/// `SigningKey` zeroizes on drop.)
pub fn derive_keypair(seed: &[u8; 64], scheme: &DerivationScheme) -> Result<Keypair, WalletError> {
    Ok(keypair_from_secret(&*derive_secret(seed, scheme)?))
}

/// Base58 address for `scheme` (`InvalidInput` for `ImportedKey`).
pub fn derive_address(seed: &[u8; 64], scheme: &DerivationScheme) -> Result<String, WalletError> {
    Ok(derive_keypair(seed, scheme)?.pubkey().to_string())
}

/// Keypair for a raw 32-byte ed25519 secret.
pub(crate) fn keypair_from_secret(secret: &[u8; 32]) -> Keypair {
    // `new_from_array` takes the array by value, so `*secret` makes one
    // unavoidable, non-zeroized stack copy of the secret for the call. The
    // resulting dalek `SigningKey` zeroizes its own copy on drop.
    Keypair::new_from_array(*secret)
}

/// Parses a Solana private key as exported by wallets and the CLI, after
/// trimming surrounding whitespace:
///
/// - base58 of the 64-byte keypair (secret ‖ public; Phantom/Solflare export),
/// - a JSON array of 64 integers 0..=255 (Solana CLI keypair file).
///
/// The public half must equal the key derived from the secret half (a
/// corrupted or tampered paste is rejected). A bare 32-byte base58 value is
/// refused with `LooksLikeAddress`: it cannot be told apart from an address
/// (also 32 bytes of base58), and importing a pasted address as a "secret"
/// would silently create an unrelated wallet. Every other failure is
/// `InvalidPrivateKey`. Messages never echo the input; every intermediate
/// buffer is zeroized. The keypair is built once and returned.
pub fn parse_private_keypair(input: &str) -> Result<Keypair, WalletError> {
    let s = input.trim();
    let mut buf = Zeroizing::new([0u8; KEYPAIR_LEN]);
    if s.starts_with('[') {
        parse_json_bytes(s, &mut buf)?;
    } else {
        decode_base58(s, &mut buf)?;
    }
    let mut secret = Zeroizing::new([0u8; SECRET_LEN]);
    secret.copy_from_slice(&buf[..SECRET_LEN]);
    let keypair = keypair_from_secret(&secret);
    if keypair.pubkey().as_ref() != &buf[SECRET_LEN..] {
        return Err(WalletError::InvalidPrivateKey);
    }
    Ok(keypair)
}

/// The address of a private key (see [`parse_private_keypair`] for the
/// accepted forms and errors), without storing anything. The keypair is
/// dropped (zeroized) before returning.
pub fn private_key_address(input: &str) -> Result<String, WalletError> {
    Ok(parse_private_keypair(input)?.pubkey().to_string())
}

/// [`parse_private_keypair`], returning only the 32-byte secret.
pub fn parse_private_key(input: &str) -> Result<Zeroizing<[u8; 32]>, WalletError> {
    let keypair = parse_private_keypair(input)?;
    let mut secret = Zeroizing::new([0u8; SECRET_LEN]);
    secret.copy_from_slice(keypair.secret_bytes());
    Ok(secret)
}

/// Base58 of the 64-byte keypair (secret ‖ public) of `keypair`: the form
/// stored in the vault and shown on reveal.
pub fn canonical_private_key(keypair: &Keypair) -> Zeroizing<String> {
    let mut bytes = Zeroizing::new([0u8; KEYPAIR_LEN]);
    bytes[..SECRET_LEN].copy_from_slice(keypair.secret_bytes());
    bytes[SECRET_LEN..].copy_from_slice(keypair.pubkey().as_ref());
    let mut text = Zeroizing::new([0u8; MAX_B58_LEN]);
    // In place on a fixed buffer (no heap copy).
    let n = bs58::encode(&bytes[..])
        .onto(&mut text[..])
        .expect("88 bytes hold the base58 of any 64 bytes");
    // Pre-sized: the String never reallocates. Base58 output is ASCII.
    let mut out = Zeroizing::new(String::with_capacity(MAX_B58_LEN));
    for &b in &text[..n] {
        out.push(char::from(b));
    }
    out
}

/// Base58-decodes into `out` (in place, no heap); the decoded value must be
/// exactly 64 bytes. 32 bytes is `LooksLikeAddress`.
fn decode_base58(s: &str, out: &mut [u8; KEYPAIR_LEN]) -> Result<(), WalletError> {
    if s.is_empty() || s.len() > MAX_B58_LEN {
        return Err(WalletError::InvalidPrivateKey);
    }
    let n = bs58::decode(s)
        .onto(&mut out[..])
        .map_err(|_| WalletError::InvalidPrivateKey)?;
    match n {
        KEYPAIR_LEN => Ok(()),
        SECRET_LEN => Err(WalletError::LooksLikeAddress),
        _ => Err(WalletError::InvalidPrivateKey),
    }
}

/// Parses `[n, n, ...]` with exactly 64 decimal integers 0..=255 (JSON
/// number syntax: no sign, fraction, exponent or leading zeros) into `out`.
/// Hand-written so no unzeroized heap copy of the key is ever made.
fn parse_json_bytes(s: &str, out: &mut [u8; KEYPAIR_LEN]) -> Result<(), WalletError> {
    let bad = || WalletError::InvalidPrivateKey;
    let inner = s
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .ok_or_else(bad)?;
    let mut n = 0usize;
    for item in inner.split(',') {
        let digits = item.trim_matches(|c: char| c.is_ascii_whitespace());
        if digits.is_empty()
            || digits.len() > 3
            || !digits.bytes().all(|b| b.is_ascii_digit())
            || (digits.len() > 1 && digits.starts_with('0'))
        {
            return Err(bad());
        }
        let v = digits
            .bytes()
            .fold(0u16, |acc, b| acc * 10 + u16::from(b - b'0'));
        let slot = out.get_mut(n).ok_or_else(bad)?;
        *slot = u8::try_from(v).map_err(|_| bad())?;
        n += 1;
    }
    if n != KEYPAIR_LEN {
        return Err(bad());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WalletError;
    use solana_keypair::Signer;

    const ABANDON_ABOUT: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    #[test]
    fn bip39_seed_vector() {
        let seed = phrase_to_seed(ABANDON_ABOUT);
        assert_eq!(
            hex::encode(&seed[..]),
            "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc19a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4"
        );
    }

    #[test]
    fn slip10_vector1() {
        // SLIP-0010 ed25519 test vector 1 (values checked against slip-0010.md).
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let (k, c) = slip10_derive(&seed, &[]);
        assert_eq!(
            hex::encode(&k[..]),
            "2b4be7f19ee27bbf30c667b642d5f4aa69fd169872f8fc3059c08ebae2eb19e7"
        );
        assert_eq!(
            hex::encode(&c[..]),
            "90046a93de5380a72b5e45010748567d5ea02bbf6522f979e05c0d8d8ca9fffb"
        );
        let (k, c) = slip10_derive(&seed, &[0]);
        assert_eq!(
            hex::encode(&k[..]),
            "68e0fe46dfb67e368c75379acec591dad19df3cde26e63b93a8e704f1dade7a3"
        );
        assert_eq!(
            hex::encode(&c[..]),
            "8b59aa11380b624e81507a27fedda59fea6d0b779a778918a2fd3590e16e9c69"
        );
    }

    #[test]
    fn addresses_match_reference_vectors() {
        let json: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/derivation_vectors.json"))
                .unwrap();
        let phrase = json["phrase"].as_str().unwrap();
        let seed = phrase_to_seed(phrase);
        assert_eq!(hex::encode(&seed[..]), json["seed_hex"].as_str().unwrap());
        let vectors = json["vectors"].as_array().unwrap();
        assert_eq!(vectors.len(), 5);
        for v in vectors {
            let scheme = DerivationScheme::parse(v["scheme"].as_str().unwrap()).unwrap();
            let expected = v["address"].as_str().unwrap();
            assert_eq!(
                derive_address(&seed, &scheme).unwrap(),
                expected,
                "scheme {scheme:?}"
            );
            assert_eq!(
                derive_keypair(&seed, &scheme).unwrap().pubkey().to_string(),
                expected
            );
        }
    }

    #[test]
    fn known_standard_index0_address() {
        // Widely published Phantom/Solflare address for the abandon..about phrase.
        let seed = phrase_to_seed(ABANDON_ABOUT);
        assert_eq!(
            derive_address(&seed, &DerivationScheme::Standard(0)).unwrap(),
            "HAgk14JpMQLgt6rVgv7cBQFJWFto5Dqxi472uT3DKpqk"
        );
    }

    #[test]
    fn validate_phrase_normalizes_and_rejects_bad_checksum() {
        let messy = "  ABANDON abandon\tabandon  abandon abandon abandon\nabandon abandon abandon abandon abandon About ";
        let normalized = validate_phrase(messy).unwrap();
        assert_eq!(normalized.as_str(), ABANDON_ABOUT);
        let bad = ["abandon"; 12].join(" ");
        assert!(matches!(
            validate_phrase(&bad),
            Err(WalletError::InvalidPhrase)
        ));
        assert!(matches!(
            validate_phrase("not a phrase"),
            Err(WalletError::InvalidPhrase)
        ));
        assert!(matches!(
            validate_phrase(""),
            Err(WalletError::InvalidPhrase)
        ));
        // Valid 15-word phrase is still rejected: only 12 or 24 words are supported.
        let fifteen = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon address";
        assert!(matches!(
            validate_phrase(fifteen),
            Err(WalletError::InvalidPhrase)
        ));
        // Messy input yields the same seed as the normalized phrase.
        assert_eq!(phrase_to_seed(messy)[..], phrase_to_seed(ABANDON_ABOUT)[..]);
    }

    #[test]
    fn generate_phrase_word_counts() {
        for n in [12usize, 24] {
            let p = generate_phrase(n).unwrap();
            assert_eq!(p.split(' ').count(), n);
            let v = validate_phrase(&p).unwrap();
            assert_eq!(v.as_str(), p.as_str());
            // Our seed matches the bip39 crate's for a freshly generated phrase.
            let m = bip39::Mnemonic::parse_normalized(&p).unwrap();
            assert_eq!(phrase_to_seed(&p)[..], m.to_seed("")[..]);
        }
        assert_ne!(*generate_phrase(12).unwrap(), *generate_phrase(12).unwrap());
        for n in [0usize, 11, 15, 18, 21, 25] {
            assert!(generate_phrase(n).is_err());
        }
    }

    #[test]
    fn scheme_path_roundtrip() {
        let all = [
            DerivationScheme::Standard(0),
            DerivationScheme::Standard(7),
            DerivationScheme::Legacy(0),
            DerivationScheme::Legacy(3),
            DerivationScheme::Root,
            DerivationScheme::BareSeed,
            DerivationScheme::ImportedKey,
        ];
        for s in all {
            assert_eq!(DerivationScheme::parse(&s.path_string()).unwrap(), s);
        }
        assert_eq!(
            DerivationScheme::Standard(2).path_string(),
            "m/44'/501'/2'/0'"
        );
        assert_eq!(DerivationScheme::Legacy(2).path_string(), "m/44'/501'/2'");
        assert_eq!(DerivationScheme::Root.path_string(), "m/44'/501'");
        assert_eq!(DerivationScheme::BareSeed.path_string(), "bare-seed");
        for bad in [
            "",
            "m",
            "m/44'/501'/0'/1'",
            "m/44'/501'/0/0'",
            "m/44'/60'/0'/0'",
            "m/44'/501'/x'",
            "m/44'/501'/2147483648'",
        ] {
            assert!(DerivationScheme::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sha512_state_zeroizes_on_drop() {
        // Compile-time guard: fails to build if sha2's `zeroize` feature is
        // dropped, which would leave HMAC/PBKDF2 midstates in memory.
        fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        assert_zeroize_on_drop::<sha2::block_api::Sha512VarCore>();
    }

    // --- private keys ---

    /// Reference keypair (via solana-keypair's own encoders, not ours).
    fn reference() -> Keypair {
        let mut secret = [0u8; 32];
        for (i, b) in secret.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(13).wrapping_add(5);
        }
        Keypair::new_from_array(secret)
    }

    #[test]
    fn parses_base58_64() {
        let kp = reference();
        let b58 = kp.to_base58_string();
        let secret = parse_private_key(&b58).unwrap();
        assert_eq!(&secret[..], kp.secret_bytes());
        // Whitespace (e.g. a trailing newline from a paste) is trimmed.
        let secret = parse_private_key(&format!("  {b58}\n")).unwrap();
        assert_eq!(&secret[..], kp.secret_bytes());
        // The canonical form is the 64-byte base58 (Phantom export format).
        let parsed = parse_private_keypair(&b58).unwrap();
        assert_eq!(parsed.pubkey(), kp.pubkey());
        assert_eq!(canonical_private_key(&parsed).as_str(), b58);
    }

    #[test]
    fn parses_cli_json_array() {
        let kp = reference();
        // Exactly what `solana-keygen` writes to id.json.
        let mut json = Vec::new();
        solana_keypair::write_keypair(&kp, &mut json).unwrap();
        let json = String::from_utf8(json).unwrap();
        assert!(json.starts_with('['));
        let secret = parse_private_key(&json).unwrap();
        assert_eq!(&secret[..], kp.secret_bytes());
        // Pretty-printed / spaced variant.
        let bytes = kp.to_bytes();
        let spaced = format!(
            "\n[ {} ]\n",
            bytes
                .iter()
                .map(|b| b.to_string())
                .collect::<Vec<_>>()
                .join(",\n  ")
        );
        assert_eq!(&parse_private_key(&spaced).unwrap()[..], kp.secret_bytes());
    }

    #[test]
    fn private_key_address_matches_the_keypair() {
        let kp = reference();
        let b58 = bs58::encode(kp.to_bytes()).into_string();
        assert_eq!(
            private_key_address(&format!(" {b58}\n")).unwrap(),
            kp.pubkey().to_string()
        );
        let address = kp.pubkey().to_string();
        assert_eq!(
            private_key_address(&address).err(),
            Some(WalletError::LooksLikeAddress)
        );
        assert_eq!(
            private_key_address("nope").err(),
            Some(WalletError::InvalidPrivateKey)
        );
    }

    /// Ruling (fix round 1): a bare 32-byte base58 value is refused, since
    /// it is indistinguishable from an address.
    #[test]
    fn parses_base58_32() {
        let kp = reference();
        let secret_only = bs58::encode(kp.secret_bytes()).into_string();
        let address = kp.pubkey().to_string();
        for input in [secret_only, address.clone(), format!(" {address}\n")] {
            assert_eq!(
                parse_private_key(&input).err(),
                Some(WalletError::LooksLikeAddress),
                "{input}"
            );
        }
        assert_eq!(
            WalletError::LooksLikeAddress.to_string(),
            "that looks like an address, not a private key"
        );
        assert_eq!(WalletError::LooksLikeAddress.kind(), "LooksLikeAddress");
    }

    #[test]
    fn rejects_mismatched_public_half() {
        let kp = reference();
        let other = Keypair::new_from_array([9u8; 32]);
        let mut bytes = kp.to_bytes();
        bytes[32..].copy_from_slice(&other.pubkey().to_bytes());
        let b58 = bs58::encode(&bytes[..]).into_string();
        assert_eq!(
            parse_private_key(&b58).err(),
            Some(WalletError::InvalidPrivateKey)
        );
        let json = format!(
            "[{}]",
            bytes
                .iter()
                .map(|b| b.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        assert_eq!(
            parse_private_key(&json).err(),
            Some(WalletError::InvalidPrivateKey)
        );
        // A single flipped bit in the public half is caught too.
        let mut bytes = kp.to_bytes();
        bytes[63] ^= 1;
        assert_eq!(
            parse_private_key(&bs58::encode(&bytes[..]).into_string()).err(),
            Some(WalletError::InvalidPrivateKey)
        );
    }

    #[test]
    fn rejects_garbage() {
        let kp = reference();
        let bytes = kp.to_bytes();
        let nums = |b: &[u8]| {
            b.iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join(",")
        };
        let bad: Vec<String> = vec![
            String::new(),
            "   ".into(),
            // Wrong decoded lengths (32 is LooksLikeAddress, tested apart).
            bs58::encode(&bytes[..31]).into_string(),
            bs58::encode(&bytes[..33]).into_string(),
            bs58::encode(&bytes[..63]).into_string(),
            bs58::encode([bytes.as_slice(), &[1u8]].concat()).into_string(),
            bs58::encode([0u8; 128]).into_string(),
            // Not base58 (0, O, I, l are outside the alphabet).
            format!("0{}", &kp.to_base58_string()[1..]),
            "this is not a key".into(),
            "IOl0".repeat(22),
            // JSON arrays of the wrong shape.
            format!("[{}]", nums(&bytes[..63])),
            format!("[{}]", nums(&[bytes.as_slice(), &[1u8]].concat())),
            format!("[{}]", nums(&bytes[..32])),
            format!("[{},256]", nums(&bytes[..63])),
            format!("[{},-1]", nums(&bytes[..63])),
            format!("[{},1.5]", nums(&bytes[..63])),
            format!("[{},]", nums(&bytes)),
            format!("[,{}]", nums(&bytes)),
            format!("[{}", nums(&bytes)),
            format!("{}]", nums(&bytes)),
            format!("[{},\"1\"]", nums(&bytes[..63])),
            format!("[{},01]", nums(&bytes[..63])),
            format!("[{},99999999999999999999]", nums(&bytes[..63])),
            "[]".into(),
            // A phrase is not a key.
            ABANDON_ABOUT.into(),
        ];
        for b in &bad {
            assert_eq!(
                parse_private_key(b).err(),
                Some(WalletError::InvalidPrivateKey),
                "accepted {b:?}"
            );
        }
        // Constant message: never echoes the input.
        assert_eq!(
            WalletError::InvalidPrivateKey.to_string(),
            "invalid private key"
        );
        assert_eq!(WalletError::InvalidPrivateKey.kind(), "InvalidPrivateKey");
    }

    #[test]
    fn imported_key_scheme_roundtrip() {
        let s = DerivationScheme::ImportedKey;
        assert_eq!(s.path_string(), "imported-key");
        assert_eq!(DerivationScheme::parse("imported-key").unwrap(), s);
        assert!(DerivationScheme::parse("imported-key/0").is_err());
        assert!(DerivationScheme::parse("Imported-Key").is_err());
        // Seed derivation refuses it instead of producing some key.
        let seed = phrase_to_seed(ABANDON_ABOUT);
        assert!(matches!(
            derive_secret(&seed, &s),
            Err(WalletError::InvalidInput(_))
        ));
        assert!(matches!(
            derive_keypair(&seed, &s),
            Err(WalletError::InvalidInput(_))
        ));
        assert!(matches!(
            derive_address(&seed, &s),
            Err(WalletError::InvalidInput(_))
        ));
    }

    #[test]
    fn standard_and_legacy_differ() {
        let seed = phrase_to_seed(ABANDON_ABOUT);
        let a = derive_secret(&seed, &DerivationScheme::Standard(0)).unwrap();
        let b = derive_secret(&seed, &DerivationScheme::Legacy(0)).unwrap();
        assert_ne!(a[..], b[..]);
        let bare = derive_secret(&seed, &DerivationScheme::BareSeed).unwrap();
        assert_eq!(bare[..], seed[..32]);
    }
}
