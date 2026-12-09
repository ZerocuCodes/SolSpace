//! Deposit detection for desktop notifications.
//!
//! Every computed portfolio (the UI's refreshes and the background check in
//! `lib.rs`) is compared with the previous one of the same network: any
//! asset balance that went up is a deposit. The first portfolio an account
//! appears in only sets its baseline, so starting the app, unlocking or
//! adding an account never notifies. Only SOL and registry tokens are
//! tracked (the portfolio ignores other tokens), so spam airdrops never
//! notify.

use std::collections::HashMap;
use std::sync::Mutex;

use wallet_core::balances::Portfolio;
use wallet_core::network::Network;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deposit {
    pub network: Network,
    pub account_name: String,
    pub symbol: String,
    /// The increase, in base units.
    pub amount: u64,
    pub decimals: u8,
}

/// Last seen balances: (network, account address) → asset → amount.
#[derive(Default)]
pub struct DepositWatcher {
    seen: Mutex<HashMap<(Network, String), HashMap<String, u64>>>,
}

impl DepositWatcher {
    /// Records `p` as the latest balances and returns every increase since
    /// the previous portfolio of its network.
    pub fn observe(&self, p: &Portfolio) -> Vec<Deposit> {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for a in &p.accounts {
            let now: HashMap<String, u64> = a
                .assets
                .iter()
                .map(|b| (b.asset.clone(), b.amount))
                .collect();
            let key = (p.network, a.address.clone());
            if let Some(prev) = seen.get(&key) {
                for b in &a.assets {
                    let old = prev.get(&b.asset).copied().unwrap_or(0);
                    if b.amount > old {
                        out.push(Deposit {
                            network: p.network,
                            account_name: a.name.clone(),
                            symbol: b.symbol.clone(),
                            amount: b.amount - old,
                            decimals: b.decimals,
                        });
                    }
                }
            }
            seen.insert(key, now);
        }
        out
    }
}

/// `amount` base units as a decimal without trailing zeros, e.g. `1.5`.
pub fn format_amount(amount: u64, decimals: u8) -> String {
    let scale = 10u128.pow(u32::from(decimals));
    let (int, frac) = (u128::from(amount) / scale, u128::from(amount) % scale);
    if frac == 0 {
        return int.to_string();
    }
    let frac = format!("{frac:0width$}", width = usize::from(decimals));
    format!("{int}.{}", frac.trim_end_matches('0'))
}

/// Notification title and body.
pub fn message(d: &Deposit) -> (String, String) {
    let net = match d.network {
        Network::Mainnet => "",
        Network::Devnet => " (devnet)",
    };
    (
        "Deposit received".to_string(),
        format!(
            "+{} {} to {}{net}",
            format_amount(d.amount, d.decimals),
            d.symbol,
            d.account_name
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wallet_core::balances::{AccountBalances, AssetBalance};

    fn asset(asset: &str, amount: u64) -> AssetBalance {
        AssetBalance {
            asset: asset.into(),
            symbol: if asset == "SOL" {
                "SOL".into()
            } else {
                "USDC".into()
            },
            decimals: if asset == "SOL" { 9 } else { 6 },
            amount,
            usd_value: None,
        }
    }

    fn portfolio(network: Network, accounts: &[(&str, &[(&str, u64)])]) -> Portfolio {
        Portfolio {
            network,
            accounts: accounts
                .iter()
                .map(|(addr, assets)| AccountBalances {
                    address: (*addr).into(),
                    name: format!("Acct {addr}"),
                    hidden: false,
                    assets: assets.iter().map(|(a, n)| asset(a, *n)).collect(),
                })
                .collect(),
            total_usd: None,
            sol_usd: None,
        }
    }

    #[test]
    fn first_sight_is_a_baseline_then_increases_are_deposits() {
        let w = DepositWatcher::default();
        let m = Network::Mainnet;
        assert!(
            w.observe(&portfolio(m, &[("a", &[("SOL", 100), ("USDC", 0)])]))
                .is_empty()
        );
        // Unchanged, and a decrease: nothing.
        assert!(
            w.observe(&portfolio(m, &[("a", &[("SOL", 100), ("USDC", 0)])]))
                .is_empty()
        );
        assert!(
            w.observe(&portfolio(m, &[("a", &[("SOL", 40), ("USDC", 0)])]))
                .is_empty()
        );
        // An increase after the decrease, a new account (baseline only).
        let got = w.observe(&portfolio(
            m,
            &[
                ("a", &[("SOL", 40), ("USDC", 2_500_000)]),
                ("b", &[("SOL", 9)]),
            ],
        ));
        assert_eq!(
            got,
            [Deposit {
                network: m,
                account_name: "Acct a".into(),
                symbol: "USDC".into(),
                amount: 2_500_000,
                decimals: 6,
            }]
        );
        let got = w.observe(&portfolio(m, &[("b", &[("SOL", 19)])]));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].amount, 10);
    }

    #[test]
    fn networks_have_separate_baselines() {
        let w = DepositWatcher::default();
        w.observe(&portfolio(Network::Mainnet, &[("a", &[("SOL", 100)])]));
        // Same address on devnet: first sight there.
        assert!(
            w.observe(&portfolio(Network::Devnet, &[("a", &[("SOL", 500)])]))
                .is_empty()
        );
        assert!(
            w.observe(&portfolio(Network::Mainnet, &[("a", &[("SOL", 100)])]))
                .is_empty()
        );
    }

    #[test]
    fn amounts_and_messages() {
        assert_eq!(format_amount(1_500_000_000, 9), "1.5");
        assert_eq!(format_amount(2_000_000_000, 9), "2");
        assert_eq!(format_amount(1, 9), "0.000000001");
        assert_eq!(format_amount(42, 0), "42");
        let d = Deposit {
            network: Network::Devnet,
            account_name: "Main".into(),
            symbol: "SOL".into(),
            amount: 250_000_000,
            decimals: 9,
        };
        assert_eq!(
            message(&d),
            (
                "Deposit received".to_string(),
                "+0.25 SOL to Main (devnet)".to_string()
            )
        );
    }
}
