//! Per-account balances (SOL + registry stablecoins) and the USD portfolio total.
//!
//! One refresh is one `getMultipleAccounts` request (per 100 addresses) for every
//! account, its associated token account of each registry token, and any other token
//! accounts the caller already knows (found by sync). The public RPC allows only about
//! ten `getTokenAccountsByOwner` calls per ten seconds, so asking per account and
//! program kept a refresh waiting on rate limits for minutes.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::str::FromStr;

use serde::Serialize;
use solana_pubkey::Pubkey;

use crate::db::AccountRow;
use crate::error::WalletError;
use crate::network::{Network, SOL_ASSET};
use crate::rpc::{AccountState, RpcClient};
use crate::send::instructions::associated_token_address;
use crate::tokens::registry;

const SOL_DECIMALS: u8 = 9;
const LAMPORTS_PER_SOL: f64 = 1_000_000_000.0;

/// Where balances come from. Implemented for `RpcClient`; tests use fakes.
pub trait BalanceSource {
    /// The accounts at `addrs`, in order; `None` = does not exist.
    fn accounts(
        &self,
        addrs: &[String],
    ) -> impl Future<Output = Result<Vec<Option<AccountState>>, WalletError>> + Send;
}

impl BalanceSource for RpcClient {
    async fn accounts(&self, addrs: &[String]) -> Result<Vec<Option<AccountState>>, WalletError> {
        self.get_multiple_accounts(addrs).await
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetBalance {
    pub asset: String,
    pub symbol: String,
    pub decimals: u8,
    #[serde(serialize_with = "crate::serde_util::u64_str::serialize")]
    pub amount: u64,
    pub usd_value: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountBalances {
    pub address: String,
    pub name: String,
    pub hidden: bool,
    /// SOL first, then registry order; zero balances included.
    pub assets: Vec<AssetBalance>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Portfolio {
    /// The network these balances are from (the UI drops data of another).
    pub network: Network,
    pub accounts: Vec<AccountBalances>,
    pub total_usd: Option<f64>,
    pub sol_usd: Option<f64>,
}

fn to_ui(amount: u64, decimals: u8) -> f64 {
    amount as f64 / 10f64.powi(decimals as i32)
}

/// Balances of `accounts`. `known_token_accounts` are extra token-account addresses to
/// count (besides the associated ones); each fetched token account counts only for the
/// wallet the chain says owns it, and only for a registry mint under its own registry
/// program (others, incl. wrong-program, are ignored).
pub async fn portfolio(
    rpc: &(impl BalanceSource + Sync),
    network: Network,
    accounts: &[AccountRow],
    known_token_accounts: &[String],
    sol_usd: Option<f64>,
) -> Result<Portfolio, WalletError> {
    let tokens = registry(network);
    let mut addrs: Vec<String> = accounts.iter().map(|a| a.address.clone()).collect();
    for acct in accounts {
        let Ok(owner) = Pubkey::from_str(&acct.address) else {
            continue;
        };
        for info in tokens {
            if let Ok(mint) = Pubkey::from_str(info.mint) {
                let ata = associated_token_address(&owner, &mint, &info.program.program_id());
                addrs.push(ata.to_string());
            }
        }
    }
    addrs.extend(known_token_accounts.iter().cloned());
    let mut seen = HashSet::new();
    addrs.retain(|a| seen.insert(a.clone()));

    let states = rpc.accounts(&addrs).await?;
    let mut lamports_of: HashMap<&str, u64> = HashMap::new();
    let mut held: HashMap<(&str, &str), u64> = HashMap::new();
    for (addr, state) in addrs.iter().zip(&states) {
        let Some(state) = state else { continue };
        lamports_of.insert(addr, state.lamports);
        let Some(t) = &state.token else { continue };
        let listed = tokens
            .iter()
            .find(|i| i.mint == t.mint && i.program.program_id().to_string() == state.program);
        if let Some(info) = listed {
            let sum = held.entry((t.owner.as_str(), info.mint)).or_default();
            *sum = sum.saturating_add(t.amount);
        }
    }

    let mut out = Vec::with_capacity(accounts.len());
    let mut total = 0.0f64;
    let mut total_known = true;
    for acct in accounts {
        let lamports = lamports_of.get(acct.address.as_str()).copied().unwrap_or(0);
        let mut assets = vec![AssetBalance {
            asset: SOL_ASSET.to_string(),
            symbol: "SOL".to_string(),
            decimals: SOL_DECIMALS,
            amount: lamports,
            usd_value: sol_usd.map(|p| lamports as f64 / LAMPORTS_PER_SOL * p),
        }];
        for info in tokens {
            let amount = held
                .get(&(acct.address.as_str(), info.mint))
                .copied()
                .unwrap_or(0);
            // Display uses the registry's decimals (verified against issuers).
            assets.push(AssetBalance {
                asset: info.mint.to_string(),
                symbol: info.symbol.to_string(),
                decimals: info.decimals,
                amount,
                usd_value: Some(to_ui(amount, info.decimals)),
            });
        }
        if !acct.hidden {
            if sol_usd.is_none() && lamports > 0 {
                total_known = false;
            }
            total += assets.iter().filter_map(|a| a.usd_value).sum::<f64>();
        }
        out.push(AccountBalances {
            address: acct.address.clone(),
            name: acct.name.clone(),
            hidden: acct.hidden,
            assets,
        });
    }

    Ok(Portfolio {
        network,
        accounts: out,
        total_usd: total_known.then_some(total),
        sol_usd,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::derivation::DerivationScheme;
    use crate::rpc::ParsedToken;
    use crate::tokens::TokenProgram;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    const A: &str = "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU";
    const H: &str = "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM";
    const USDC: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
    const PYUSD: &str = "2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo";
    const OTHER_TOKEN_ACCT: &str = "Fh9ozX4twtHxUnJ8qPUHk6PHXqJmLbmLEWoEhAzXtycm";
    const RANDOM_MINT: &str = "SomeRandomMint1111111111111111111111111111";

    #[derive(Default)]
    struct Fake {
        accounts: HashMap<String, AccountState>,
        calls: AtomicUsize,
        asked: Mutex<Vec<String>>,
    }

    impl Fake {
        fn sol(&mut self, addr: &str, lamports: u64) {
            self.accounts.insert(
                addr.into(),
                AccountState {
                    lamports,
                    program: "11111111111111111111111111111111".into(),
                    token: None,
                },
            );
        }
        fn token(&mut self, at: &str, owner: &str, mint: &str, program: TokenProgram, amount: u64) {
            self.accounts.insert(
                at.into(),
                AccountState {
                    lamports: 2_039_280,
                    program: program.program_id().to_string(),
                    token: Some(ParsedToken {
                        owner: owner.into(),
                        mint: mint.into(),
                        amount,
                    }),
                },
            );
        }
    }

    impl BalanceSource for Fake {
        async fn accounts(
            &self,
            addrs: &[String],
        ) -> Result<Vec<Option<AccountState>>, WalletError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.asked.lock().unwrap().extend(addrs.iter().cloned());
            Ok(addrs
                .iter()
                .map(|a| self.accounts.get(a).cloned())
                .collect())
        }
    }

    fn ata(owner: &str, mint: &str, program: TokenProgram) -> String {
        associated_token_address(
            &Pubkey::from_str(owner).unwrap(),
            &Pubkey::from_str(mint).unwrap(),
            &program.program_id(),
        )
        .to_string()
    }

    fn row(addr: &str, hidden: bool) -> AccountRow {
        AccountRow {
            address: addr.into(),
            wallet_id: "w".into(),
            scheme: DerivationScheme::Standard(0),
            name: addr.into(),
            hidden,
        }
    }

    fn amount_of(a: &AccountBalances, sym: &str) -> u64 {
        a.assets.iter().find(|x| x.symbol == sym).unwrap().amount
    }

    #[tokio::test]
    async fn one_request_for_every_account() {
        let f = Fake::default();
        let accts = [row(A, false), row(H, false)];
        let known = [OTHER_TOKEN_ACCT.to_string(), A.to_string()];
        portfolio(&f, Network::Mainnet, &accts, &known, None)
            .await
            .unwrap();
        assert_eq!(f.calls.load(Ordering::SeqCst), 1);
        let asked = f.asked.lock().unwrap().clone();
        // 2 wallets + 3 registry ATAs each + the extra known account; no duplicates.
        assert_eq!(asked.len(), 2 + 2 * 3 + 1);
        assert_eq!(&asked[..2], &[A.to_string(), H.to_string()]);
        assert!(asked.contains(&ata(A, USDC, TokenProgram::Classic)));
        assert!(asked.contains(&ata(H, PYUSD, TokenProgram::Token2022)));
    }

    #[tokio::test]
    async fn sums_ata_and_known_token_accounts_of_same_mint() {
        let mut f = Fake::default();
        let usdc_ata = ata(A, USDC, TokenProgram::Classic);
        f.token(&usdc_ata, A, USDC, TokenProgram::Classic, 1_500_000);
        f.token(OTHER_TOKEN_ACCT, A, USDC, TokenProgram::Classic, 2_500_000);
        let known = [OTHER_TOKEN_ACCT.to_string()];
        let p = portfolio(&f, Network::Mainnet, &[row(A, false)], &known, Some(100.0))
            .await
            .unwrap();
        let acc = &p.accounts[0];
        assert_eq!(amount_of(acc, "USDC"), 4_000_000);
        assert_eq!(acc.assets[0].symbol, "SOL");
        assert_eq!(acc.assets.len(), 4); // SOL + 3 registry, zeros included
    }

    #[tokio::test]
    async fn ignores_unlisted_wrong_program_and_foreign_owner() {
        let mut f = Fake::default();
        // Unlisted mint, PYUSD under the wrong program (Classic), and a USDC
        // account that belongs to someone else.
        f.token(OTHER_TOKEN_ACCT, A, RANDOM_MINT, TokenProgram::Classic, 999);
        let pyusd_ata = ata(A, PYUSD, TokenProgram::Token2022);
        f.token(&pyusd_ata, A, PYUSD, TokenProgram::Classic, 5);
        let usdc_ata = ata(A, USDC, TokenProgram::Classic);
        f.token(&usdc_ata, H, USDC, TokenProgram::Classic, 7);
        let known = [OTHER_TOKEN_ACCT.to_string()];
        let p = portfolio(&f, Network::Mainnet, &[row(A, false)], &known, Some(100.0))
            .await
            .unwrap();
        assert!(p.accounts[0].assets.iter().skip(1).all(|a| a.amount == 0));
    }

    #[tokio::test]
    async fn total_none_when_price_missing_but_sol_nonzero() {
        let mut f = Fake::default();
        f.sol(A, 1_000_000_000);
        let p = portfolio(&f, Network::Mainnet, &[row(A, false)], &[], None)
            .await
            .unwrap();
        assert_eq!(p.total_usd, None);
        assert_eq!(p.accounts[0].assets[0].usd_value, None);
        // zero SOL and no price: total is defined
        let p = portfolio(
            &Fake::default(),
            Network::Mainnet,
            &[row(A, false)],
            &[],
            None,
        )
        .await
        .unwrap();
        assert_eq!(p.total_usd, Some(0.0));
    }

    #[tokio::test]
    async fn stablecoins_count_at_one_dollar() {
        let mut f = Fake::default();
        f.sol(A, 2_000_000_000);
        f.sol(H, 50_000_000_000);
        let usdc_ata = ata(A, USDC, TokenProgram::Classic);
        let pyusd_ata = ata(A, PYUSD, TokenProgram::Token2022);
        f.token(&usdc_ata, A, USDC, TokenProgram::Classic, 3_000_000);
        f.token(&pyusd_ata, A, PYUSD, TokenProgram::Token2022, 1_500_000);
        let accts = [row(A, false), row(H, true)];
        let p = portfolio(&f, Network::Mainnet, &accts, &[], Some(100.0))
            .await
            .unwrap();
        // 2 SOL * 100 + 3 + 1.5; hidden account excluded but listed
        assert_eq!(p.total_usd, Some(204.5));
        assert_eq!(p.accounts[1].assets[0].amount, 50_000_000_000);
        assert_eq!(
            serde_json::to_value(&p).unwrap()["network"],
            serde_json::json!(p.network)
        );
        assert!(p.accounts[1].hidden);
        // missing price with stablecoins only: still Some
        let mut g = Fake::default();
        g.token(&usdc_ata, A, USDC, TokenProgram::Classic, 3_000_000);
        let p = portfolio(&g, Network::Mainnet, &[row(A, false)], &[], None)
            .await
            .unwrap();
        assert_eq!(p.total_usd, Some(3.0));
    }

    #[test]
    fn amounts_serialize_as_strings() {
        let a = AssetBalance {
            asset: "SOL".into(),
            symbol: "SOL".into(),
            decimals: 9,
            amount: u64::MAX,
            usd_value: None,
        };
        let v = serde_json::to_value(&a).unwrap();
        assert_eq!(v["amount"], "18446744073709551615");
    }
}
