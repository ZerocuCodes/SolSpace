//! The unlock/send PIN: 4-8 digits.
//!
//! Only a salted Argon2id verifier is stored, and only inside the encrypted
//! vault payload ([`crate::vault::VaultContents::pin`]): a copy of the vault
//! file reveals nothing about the PIN without the password. A PIN is short,
//! so it is never used to decrypt the file itself; it only unlocks a
//! PIN-locked session (see [`crate::session`]) and authorizes sends, with a
//! limited number of attempts.

use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::WalletError;

pub const MIN_PIN_DIGITS: usize = 4;
pub const MAX_PIN_DIGITS: usize = 8;
/// Wrong PINs in a row (unlock and send together) before the password is
/// required.
pub const MAX_PIN_ATTEMPTS: u32 = 5;

const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;
/// Verifier cost (OWASP's Argon2id minimum): a check takes a fraction of a
/// second. Offline guessing needs the decrypted vault anyway.
const M_KIB: u32 = 19_456;
const T_COST: u32 = 2;

/// Salted Argon2id hash of the PIN.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinRecord {
    salt: Vec<u8>,
    hash: Vec<u8>,
}

impl std::fmt::Debug for PinRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PinRecord(<redacted>)")
    }
}

/// `InvalidInput` unless `pin` is 4-8 ASCII digits.
pub fn validate_pin(pin: &str) -> Result<(), WalletError> {
    if !(MIN_PIN_DIGITS..=MAX_PIN_DIGITS).contains(&pin.len())
        || !pin.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(WalletError::InvalidInput("PIN must be 4-8 digits".into()));
    }
    Ok(())
}

impl PinRecord {
    /// A verifier for `pin` with a fresh salt (validates `pin` first).
    pub fn new(pin: &str) -> Result<Self, WalletError> {
        validate_pin(pin)?;
        let mut salt = vec![0u8; SALT_LEN];
        getrandom::fill(&mut salt)
            .map_err(|_| WalletError::Io("system random number generator unavailable".into()))?;
        let hash = hash(pin, &salt)?;
        Ok(Self {
            salt,
            hash: hash.to_vec(),
        })
    }

    /// Constant-time check of `pin` against the verifier.
    pub fn matches(&self, pin: &str) -> Result<bool, WalletError> {
        if validate_pin(pin).is_err() {
            return Ok(false);
        }
        let got = hash(pin, &self.salt)?;
        if got.len() != self.hash.len() {
            return Ok(false);
        }
        let diff = got
            .iter()
            .zip(&self.hash)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b));
        Ok(diff == 0)
    }
}

fn hash(pin: &str, salt: &[u8]) -> Result<Zeroizing<[u8; HASH_LEN]>, WalletError> {
    let params = Params::new(M_KIB, T_COST, 1, Some(HASH_LEN))
        .map_err(|_| WalletError::Io("PIN hashing failed".into()))?;
    let mut out = Zeroizing::new([0u8; HASH_LEN]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(pin.as_bytes(), salt, &mut out[..])
        .map_err(|_| WalletError::Io("PIN hashing failed".into()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_length_and_digits() {
        for ok in ["1234", "00000000", "987654"] {
            assert!(validate_pin(ok).is_ok(), "{ok}");
        }
        for bad in ["123", "123456789", "12a4", " 1234", "１２３４", ""] {
            assert!(validate_pin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn record_matches_only_its_pin_and_is_salted() {
        let r = PinRecord::new("4821").unwrap();
        assert!(r.matches("4821").unwrap());
        assert!(!r.matches("4822").unwrap());
        assert!(!r.matches("48210").unwrap());
        assert!(!r.matches("abc").unwrap());
        let r2 = PinRecord::new("4821").unwrap();
        assert_ne!(r, r2, "fresh salt each time");
        assert_eq!(format!("{r:?}"), "PinRecord(<redacted>)");
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("4821"));
        let back: PinRecord = serde_json::from_str(&json).unwrap();
        assert!(back.matches("4821").unwrap());
    }
}
