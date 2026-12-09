use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

use crate::network::Network;

/// Errors surfaced to the UI. Messages must never contain secret material.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WalletError {
    #[error("wrong password")]
    WrongPassword,
    /// Wrong PIN; `remaining` attempts are left before the password is
    /// required (0: the session was fully locked).
    #[error("wrong PIN ({remaining} attempts left)")]
    WrongPin { remaining: u32 },
    #[error("password must be at least 8 characters")]
    WeakPassword,
    #[error("vault already exists")]
    AlreadyInitialized,
    #[error("wallet is locked")]
    Locked,
    #[error("invalid recovery phrase")]
    InvalidPhrase,
    /// Not an accepted Solana private key (constant message: never echoes
    /// the input).
    #[error("invalid private key")]
    InvalidPrivateKey,
    /// A 32-byte base58 value was given as a private key: indistinguishable
    /// from an address, so refused (constant message).
    #[error("that looks like an address, not a private key")]
    LooksLikeAddress,
    #[error("invalid derivation path")]
    InvalidDerivationPath,
    #[error("wallet already exists")]
    DuplicateWallet,
    #[error("rpc error: {0}")]
    Rpc(String),
    #[error("rate limited")]
    RateLimited,
    #[error("database error: {0}")]
    Db(String),
    #[error("invalid address")]
    InvalidAddress,
    #[error("invalid amount: {0}")]
    InvalidAmount(String),
    #[error("network mismatch")]
    NetworkMismatch,
    #[error("simulation failed: {0}")]
    SimulationFailed(String),
    #[error("not found")]
    NotFound,
    #[error("io error: {0}")]
    Io(String),
    /// Submission failed or its outcome is unknown. The transaction may still
    /// land: retry the same preview or poll `signature`; never re-prepare.
    #[error("transaction submission failed: {message}")]
    SendFailed { signature: String, message: String },
    /// Another confirmation of the same preview is in progress.
    #[error("send already in progress")]
    SendInProgress,
    /// The derived key does not match the account being sent from.
    #[error("signer mismatch")]
    SignerMismatch,
    /// A command argument failed validation (name, path, URL, setting...).
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// The RPC endpoint configured for this network serves another cluster
    /// (its genesis hash differs).
    #[error("this RPC endpoint is not {0}")]
    RpcNetworkMismatch(Network),
}

impl WalletError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::WrongPassword => "WrongPassword",
            Self::WrongPin { .. } => "WrongPin",
            Self::WeakPassword => "WeakPassword",
            Self::AlreadyInitialized => "AlreadyInitialized",
            Self::Locked => "Locked",
            Self::InvalidPhrase => "InvalidPhrase",
            Self::InvalidPrivateKey => "InvalidPrivateKey",
            Self::LooksLikeAddress => "LooksLikeAddress",
            Self::InvalidDerivationPath => "InvalidDerivationPath",
            Self::DuplicateWallet => "DuplicateWallet",
            Self::Rpc(_) => "Rpc",
            Self::RateLimited => "RateLimited",
            Self::Db(_) => "Db",
            Self::InvalidAddress => "InvalidAddress",
            Self::InvalidAmount(_) => "InvalidAmount",
            Self::NetworkMismatch => "NetworkMismatch",
            Self::SimulationFailed(_) => "SimulationFailed",
            Self::NotFound => "NotFound",
            Self::Io(_) => "Io",
            Self::SendFailed { .. } => "SendFailed",
            Self::SendInProgress => "SendInProgress",
            Self::SignerMismatch => "SignerMismatch",
            Self::InvalidInput(_) => "InvalidInput",
            Self::RpcNetworkMismatch(_) => "RpcNetworkMismatch",
        }
    }
}

impl Serialize for WalletError {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let signature = match self {
            Self::SendFailed { signature, .. } => Some(signature),
            _ => None,
        };
        let network = match self {
            Self::RpcNetworkMismatch(n) => Some(n),
            _ => None,
        };
        let remaining = match self {
            Self::WrongPin { remaining } => Some(remaining),
            _ => None,
        };
        let fields = 2
            + usize::from(signature.is_some())
            + usize::from(network.is_some())
            + usize::from(remaining.is_some());
        let mut st = s.serialize_struct("WalletError", fields)?;
        st.serialize_field("kind", self.kind())?;
        st.serialize_field("message", &self.to_string())?;
        if let Some(sig) = signature {
            st.serialize_field("signature", sig)?;
        }
        if let Some(n) = network {
            st.serialize_field("network", n)?;
        }
        if let Some(r) = remaining {
            st.serialize_field("remaining", r)?;
        }
        st.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_as_kind_and_message() {
        let v = serde_json::to_value(WalletError::Rpc("boom".into())).unwrap();
        assert_eq!(v["kind"], "Rpc");
        assert_eq!(v["message"], "rpc error: boom");
        let v = serde_json::to_value(WalletError::InvalidPrivateKey).unwrap();
        assert_eq!(v["kind"], "InvalidPrivateKey");
        assert_eq!(v["message"], "invalid private key");
        let v = serde_json::to_value(WalletError::LooksLikeAddress).unwrap();
        assert_eq!(v["kind"], "LooksLikeAddress");
        assert_eq!(
            v["message"],
            "that looks like an address, not a private key"
        );
        let v = serde_json::to_value(WalletError::Locked).unwrap();
        assert_eq!(v["kind"], "Locked");
        assert!(v.get("signature").is_none());
        let v = serde_json::to_value(WalletError::InvalidInput("name".into())).unwrap();
        assert_eq!(v["kind"], "InvalidInput");
        assert_eq!(v["message"], "invalid input: name");
        let v = serde_json::to_value(WalletError::SendFailed {
            signature: "Sig".into(),
            message: "rate limited".into(),
        })
        .unwrap();
        assert_eq!(v["kind"], "SendFailed");
        assert_eq!(v["message"], "transaction submission failed: rate limited");
        assert_eq!(v["signature"], "Sig");
        let v = serde_json::to_value(WalletError::RpcNetworkMismatch(Network::Devnet)).unwrap();
        assert_eq!(v["kind"], "RpcNetworkMismatch");
        assert_eq!(v["message"], "this RPC endpoint is not devnet");
        assert_eq!(v["network"], "devnet");
        let v = serde_json::to_value(WalletError::WrongPin { remaining: 3 }).unwrap();
        assert_eq!(v["kind"], "WrongPin");
        assert_eq!(v["remaining"], 3);
    }
}
