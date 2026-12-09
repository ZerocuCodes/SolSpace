pub mod balances;
pub mod db;
pub mod derivation;
pub mod discovery;
pub mod error;
pub mod history;
pub mod ledger;
pub mod network;
pub mod pin;
pub mod prices;
pub mod rpc;
pub mod send;
pub mod serde_util;
pub mod session;
pub mod swap;
pub mod sync;
pub mod tokens;
pub mod vault;

pub use error::WalletError;
/// Re-exported so the app crate uses the same `Zeroizing` (with serde support).
pub use zeroize;
