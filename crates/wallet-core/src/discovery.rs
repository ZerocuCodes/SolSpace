//! Account discovery on import: finds every address under a recovery phrase
//! that has on-chain history.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Mutex;

use zeroize::Zeroizing;

use crate::derivation::{derive_address, DerivationScheme};
use crate::rpc::RpcClient;
use crate::session::Session;
use crate::WalletError;

/// Scanning a scheme stops after this many consecutive inactive indices.
pub const GAP_LIMIT: u32 = 5;

/// Account indices are hardened, so they must stay below 2^31.
const MAX_INDEX: u32 = 0x8000_0000;

/// Reports whether an address has any on-chain history.
pub trait ActivityProbe {
    fn has_activity(&self, addr: &str) -> impl Future<Output = Result<bool, WalletError>> + Send;
}

impl ActivityProbe for RpcClient {
    async fn has_activity(&self, addr: &str) -> Result<bool, WalletError> {
        Ok(!self
            .get_signatures_for_address(addr, None, None, 1)
            .await?
            .is_empty())
    }
}

/// Emitted after each probe.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryProgress {
    /// "standard" | "legacy" | "root" | "bare-seed"
    pub scheme_label: &'static str,
    pub index: Option<u32>,
    pub checked: u32,
    pub found: u32,
}

/// Discovers active accounts. `Standard(0)` is always included. Order:
/// Standard ascending, Legacy ascending, Root, BareSeed; deduplicated by
/// address (first occurrence wins).
pub async fn discover(
    seed: &[u8; 64],
    probe: &impl ActivityProbe,
    progress: impl Fn(DiscoveryProgress),
) -> Result<Vec<(DerivationScheme, String)>, WalletError> {
    let mut out: Vec<(DerivationScheme, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut checked = 0u32;
    let mut found = 0u32;

    // One probe + progress event; returns whether the address is active.
    let check = |scheme: DerivationScheme, label: &'static str, index: Option<u32>| {
        derive_address(seed, &scheme).map(|addr| (scheme, label, index, addr))
    };

    for (label, make, always_first) in [
        (
            "standard",
            DerivationScheme::Standard as fn(u32) -> DerivationScheme,
            true,
        ),
        ("legacy", DerivationScheme::Legacy, false),
    ] {
        let mut gap = 0u32;
        let mut i = 0u32;
        while gap < GAP_LIMIT && i < MAX_INDEX {
            let (scheme, label, index, addr) = check(make(i), label, Some(i))?;
            let active = probe.has_activity(&addr).await?;
            checked += 1;
            if active {
                found += 1;
                gap = 0;
            } else {
                gap += 1;
            }
            if (active || (always_first && i == 0)) && seen.insert(addr.clone()) {
                out.push((scheme, addr));
            }
            progress(DiscoveryProgress {
                scheme_label: label,
                index,
                checked,
                found,
            });
            i += 1;
        }
    }

    for (scheme, label) in [
        (DerivationScheme::Root, "root"),
        (DerivationScheme::BareSeed, "bare-seed"),
    ] {
        let (scheme, label, index, addr) = check(scheme, label, None)?;
        let active = probe.has_activity(&addr).await?;
        checked += 1;
        if active {
            found += 1;
            if seen.insert(addr.clone()) {
                out.push((scheme, addr));
            }
        }
        progress(DiscoveryProgress {
            scheme_label: label,
            index,
            checked,
            found,
        });
    }

    Ok(out)
}

/// [`discover`] for a stored wallet. The seed is copied out of the session
/// (into a zeroizing buffer) so the session lock is not held across the RPC
/// scan; the copy is dropped, and zeroized, when the scan ends.
/// `InvalidInput` for a private-key wallet: it has one address and nothing
/// to discover.
pub async fn discover_for_wallet(
    session: &Mutex<Session>,
    wallet_id: &str,
    probe: &(impl ActivityProbe + Sync),
    progress: impl Fn(DiscoveryProgress) + Send + Sync,
) -> Result<Vec<(DerivationScheme, String)>, WalletError> {
    let seed: Zeroizing<[u8; 64]> = {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        s.with_seed(wallet_id, |seed| Zeroizing::new(*seed))?
    };
    discover(&seed, probe, progress).await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProbe {
        active: HashSet<String>,
        fail: bool,
    }

    impl ActivityProbe for FakeProbe {
        async fn has_activity(&self, addr: &str) -> Result<bool, WalletError> {
            if self.fail {
                return Err(WalletError::Rpc("boom".into()));
            }
            Ok(self.active.contains(addr))
        }
    }

    fn seed() -> [u8; 64] {
        let mut s = [0u8; 64];
        for (i, b) in s.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(7).wrapping_add(3);
        }
        s
    }

    fn probe_for(seed: &[u8; 64], active: &[DerivationScheme]) -> FakeProbe {
        FakeProbe {
            active: active
                .iter()
                .map(|s| derive_address(seed, s).unwrap())
                .collect(),
            fail: false,
        }
    }

    #[tokio::test]
    async fn discover_for_wallet_uses_session_seed_and_needs_unlock() {
        use crate::derivation::phrase_to_seed;
        use std::time::Duration;
        const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let dir = std::env::temp_dir().join(format!("disc-{}", uuid::Uuid::new_v4()));
        let mut s = Session::new(dir.join("vault.bin"), Duration::from_secs(3600));
        s.initialize("correct horse battery").unwrap();
        let id = s.import_wallet(PHRASE).unwrap();
        let session = Mutex::new(s);
        let seed = phrase_to_seed(PHRASE);
        let probe = probe_for(&seed, &[DerivationScheme::Standard(0)]);
        let out = discover_for_wallet(&session, &id, &probe, |_| {})
            .await
            .unwrap();
        assert_eq!(
            out[0].1,
            derive_address(&seed, &DerivationScheme::Standard(0)).unwrap()
        );
        assert_eq!(
            discover_for_wallet(&session, "nope", &probe, |_| {}).await,
            Err(WalletError::NotFound)
        );
        // A private-key wallet has exactly one address: nothing to discover.
        let (kid, _) = session
            .lock()
            .unwrap()
            .import_private_key(
                &solana_keypair::Keypair::new_from_array([5u8; 32]).to_base58_string(),
            )
            .unwrap();
        assert!(matches!(
            discover_for_wallet(&session, &kid, &probe, |_| {}).await,
            Err(WalletError::InvalidInput(_))
        ));
        session.lock().unwrap().lock();
        assert_eq!(
            discover_for_wallet(&session, &id, &probe, |_| {}).await,
            Err(WalletError::Locked)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn fresh_phrase_returns_only_index0() {
        let seed = seed();
        let probe = probe_for(&seed, &[]);
        let out = discover(&seed, &probe, |_| {}).await.unwrap();
        assert_eq!(
            out,
            vec![(
                DerivationScheme::Standard(0),
                derive_address(&seed, &DerivationScheme::Standard(0)).unwrap()
            )]
        );
    }

    #[tokio::test]
    async fn finds_gap_within_limit() {
        let seed = seed();
        let probe = probe_for(
            &seed,
            &[
                DerivationScheme::Standard(0),
                DerivationScheme::Standard(3),
                DerivationScheme::Standard(9),
            ],
        );
        let out = discover(&seed, &probe, |_| {}).await.unwrap();
        let schemes: Vec<_> = out.iter().map(|(s, _)| *s).collect();
        assert_eq!(
            schemes,
            vec![DerivationScheme::Standard(0), DerivationScheme::Standard(3)]
        );
    }

    #[tokio::test]
    async fn gap_of_exactly_limit_stops_scan() {
        let seed = seed();
        // 1..=5 inactive stops the scan; 6 is never reached.
        let probe = probe_for(
            &seed,
            &[DerivationScheme::Standard(0), DerivationScheme::Standard(6)],
        );
        let out = discover(&seed, &probe, |_| {}).await.unwrap();
        assert_eq!(out.len(), 1);
        // 1..=4 inactive (gap 4) still reaches 5.
        let probe = probe_for(
            &seed,
            &[DerivationScheme::Standard(0), DerivationScheme::Standard(5)],
        );
        let out = discover(&seed, &probe, |_| {}).await.unwrap();
        assert_eq!(out.len(), 2);
    }

    #[tokio::test]
    async fn legacy_and_bare_seed_found_when_active() {
        let seed = seed();
        let active = [
            DerivationScheme::Legacy(0),
            DerivationScheme::Legacy(2),
            DerivationScheme::Root,
            DerivationScheme::BareSeed,
        ];
        let probe = probe_for(&seed, &active);
        let out = discover(&seed, &probe, |_| {}).await.unwrap();
        let schemes: Vec<_> = out.iter().map(|(s, _)| *s).collect();
        assert_eq!(
            schemes,
            vec![
                DerivationScheme::Standard(0),
                DerivationScheme::Legacy(0),
                DerivationScheme::Legacy(2),
                DerivationScheme::Root,
                DerivationScheme::BareSeed,
            ]
        );
        for (s, a) in &out {
            assert_eq!(a, &derive_address(&seed, s).unwrap());
        }
    }

    #[tokio::test]
    async fn probe_error_propagates() {
        let seed = seed();
        let probe = FakeProbe {
            active: HashSet::new(),
            fail: true,
        };
        let err = discover(&seed, &probe, |_| {}).await.unwrap_err();
        assert!(matches!(err, WalletError::Rpc(_)));
    }

    #[tokio::test]
    async fn progress_emitted_after_each_probe() {
        use std::cell::RefCell;
        let seed = seed();
        let probe = probe_for(&seed, &[DerivationScheme::Standard(0)]);
        let events = RefCell::new(Vec::new());
        discover(&seed, &probe, |p| events.borrow_mut().push(p))
            .await
            .unwrap();
        let events = events.into_inner();
        // standard 0..=5 (6) + legacy 0..=4 (5) + root + bare-seed
        assert_eq!(events.len(), 13);
        assert_eq!(events[0].scheme_label, "standard");
        assert_eq!(events[0].index, Some(0));
        assert_eq!(events[0].checked, 1);
        assert_eq!(events[0].found, 1);
        let last = events.last().unwrap();
        assert_eq!(last.scheme_label, "bare-seed");
        assert_eq!(last.index, None);
        assert_eq!(last.checked, 13);
        assert_eq!(last.found, 1);
    }
}
