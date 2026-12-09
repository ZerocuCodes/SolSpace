//! JSON-RPC 2.0 client for Solana nodes, with exponential backoff on throttling.
//!
//! Error messages never include request bodies (they may carry signed transactions)
//! or the endpoint URL (it may embed an API key).

use crate::error::WalletError;
use crate::network::Network;
use crate::tokens::TokenProgram;
use serde_json::{json, Value};
use solana_hash::Hash;
use std::str::FromStr;
use std::time::Duration;

const COMMITMENT: &str = "confirmed";
const MAX_WAIT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct RpcClient {
    pub url: String,
    http: reqwest::Client,
    pub max_retries: u32,
    pub base_delay: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureInfo {
    pub signature: String,
    pub slot: u64,
    pub block_time: Option<i64>,
    pub err: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenAccount {
    pub address: String,
    pub mint: String,
    pub amount: u64,
    pub decimals: u8,
}

/// Most addresses one `getMultipleAccounts` request may ask for.
pub const MAX_MULTIPLE_ACCOUNTS: usize = 100;

/// An existing account as returned by `getMultipleAccounts` (jsonParsed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountState {
    pub lamports: u64,
    /// Owning program (base58); for a token account, its token program.
    pub program: String,
    /// Set when the account parsed as a token account.
    pub token: Option<ParsedToken>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedToken {
    /// Wallet that owns the token account.
    pub owner: String,
    pub mint: String,
    pub amount: u64,
}

fn parse_account_state(v: &Value) -> Result<Option<AccountState>, WalletError> {
    if v.is_null() {
        return Ok(None);
    }
    let parsed = &v["data"]["parsed"];
    let info = &parsed["info"];
    let token = match (
        parsed["type"].as_str(),
        info["owner"].as_str(),
        info["mint"].as_str(),
        info["tokenAmount"]["amount"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok()),
    ) {
        (Some("account"), Some(owner), Some(mint), Some(amount)) => Some(ParsedToken {
            owner: owner.to_string(),
            mint: mint.to_string(),
            amount,
        }),
        _ => None,
    };
    Ok(Some(AccountState {
        lamports: v["lamports"].as_u64().ok_or_else(|| bad("lamports"))?,
        program: v["owner"].as_str().ok_or_else(|| bad("owner"))?.to_string(),
        token,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimResult {
    pub err: Option<String>,
    pub logs: Vec<String>,
    pub units_consumed: Option<u64>,
    /// `(program id, data)` set via `set_return_data`, if any.
    pub return_data: Option<(String, Vec<u8>)>,
}

/// Serialized as `{"status": "confirmed"}` or `{"status": "failed", "error": "..."}`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "status", content = "error", rename_all = "lowercase")]
pub enum TxStatus {
    Processed,
    Confirmed,
    Finalized,
    Failed(String),
}

fn bad(what: &str) -> WalletError {
    WalletError::Rpc(format!("unexpected response: {what}"))
}

fn decode_b64(s: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

impl RpcClient {
    pub fn new(url: &str) -> Self {
        Self {
            url: url.to_string(),
            http: Self::build_http(REQUEST_TIMEOUT),
            max_retries: 5,
            base_delay: Duration::from_millis(500),
        }
    }

    fn build_http(timeout: Duration) -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(CONNECT_TIMEOUT.min(timeout))
            .build()
            .expect("reqwest client with rustls builds")
    }

    /// Overrides the total per-request timeout (default 30 s). Timeouts surface as
    /// transport errors and are retried.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.http = Self::build_http(timeout);
        self
    }

    fn backoff(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        let exp = self
            .base_delay
            .saturating_mul(2u32.saturating_pow(attempt.min(16)));
        retry_after.unwrap_or(exp).min(MAX_WAIT)
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, WalletError> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut attempt = 0u32;
        loop {
            let (retry_after, last) = match self.http.post(&self.url).json(&body).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                        || status == reqwest::StatusCode::SERVICE_UNAVAILABLE
                    {
                        let ra = resp
                            .headers()
                            .get(reqwest::header::RETRY_AFTER)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|v| v.trim().parse::<u64>().ok())
                            .map(Duration::from_secs);
                        (ra, WalletError::RateLimited)
                    } else if !status.is_success() {
                        return Err(WalletError::Rpc(format!("http status {status}")));
                    } else {
                        match resp.bytes().await {
                            Err(e) => (
                                None,
                                WalletError::Rpc(format!("transport error: {}", e.without_url())),
                            ),
                            Ok(bytes) => {
                                let v: Value = serde_json::from_slice(&bytes).map_err(|_| {
                                    WalletError::Rpc("invalid json response".into())
                                })?;
                                if let Some(e) = v.get("error") {
                                    let code = e.get("code").and_then(Value::as_i64).unwrap_or(0);
                                    let msg =
                                        e.get("message").and_then(Value::as_str).unwrap_or("");
                                    return Err(WalletError::Rpc(format!("{msg} (code {code})")));
                                }
                                return v.get("result").cloned().ok_or_else(|| bad("no result"));
                            }
                        }
                    }
                }
                Err(e) => (
                    None,
                    WalletError::Rpc(format!("transport error: {}", e.without_url())),
                ),
            };
            if attempt >= self.max_retries {
                return Err(last);
            }
            tokio::time::sleep(self.backoff(attempt, retry_after)).await;
            attempt += 1;
        }
    }

    pub async fn get_balance(&self, addr: &str) -> Result<u64, WalletError> {
        let r = self
            .call("getBalance", json!([addr, {"commitment": COMMITMENT}]))
            .await?;
        r["value"].as_u64().ok_or_else(|| bad("balance"))
    }

    /// Accounts of `addrs`, in order (`None` = does not exist): one request per
    /// [`MAX_MULTIPLE_ACCOUNTS`] addresses.
    pub async fn get_multiple_accounts(
        &self,
        addrs: &[String],
    ) -> Result<Vec<Option<AccountState>>, WalletError> {
        let mut out = Vec::with_capacity(addrs.len());
        for chunk in addrs.chunks(MAX_MULTIPLE_ACCOUNTS) {
            let r = self
                .call(
                    "getMultipleAccounts",
                    json!([chunk, {"encoding": "jsonParsed", "commitment": COMMITMENT}]),
                )
                .await?;
            let vals = r["value"].as_array().ok_or_else(|| bad("accounts"))?;
            if vals.len() != chunk.len() {
                return Err(bad("accounts"));
            }
            for v in vals {
                out.push(parse_account_state(v)?);
            }
        }
        Ok(out)
    }

    pub async fn get_signatures_for_address(
        &self,
        addr: &str,
        before: Option<&str>,
        until: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SignatureInfo>, WalletError> {
        let mut cfg = json!({"limit": limit, "commitment": COMMITMENT});
        if let Some(b) = before {
            cfg["before"] = json!(b);
        }
        if let Some(u) = until {
            cfg["until"] = json!(u);
        }
        let r = self
            .call("getSignaturesForAddress", json!([addr, cfg]))
            .await?;
        r.as_array()
            .ok_or_else(|| bad("signatures"))?
            .iter()
            .map(|e| {
                Ok(SignatureInfo {
                    signature: e["signature"]
                        .as_str()
                        .ok_or_else(|| bad("signature"))?
                        .to_string(),
                    slot: e["slot"].as_u64().ok_or_else(|| bad("slot"))?,
                    block_time: e["blockTime"].as_i64(),
                    err: !e["err"].is_null(),
                })
            })
            .collect()
    }

    pub async fn get_transaction(&self, sig: &str) -> Result<Option<Value>, WalletError> {
        let r = self
            .call(
                "getTransaction",
                json!([sig, {
                    "encoding": "jsonParsed",
                    "maxSupportedTransactionVersion": 1,
                    "commitment": COMMITMENT
                }]),
            )
            .await?;
        Ok(if r.is_null() { None } else { Some(r) })
    }

    pub async fn get_token_accounts_by_owner(
        &self,
        owner: &str,
        program: TokenProgram,
    ) -> Result<Vec<TokenAccount>, WalletError> {
        let r = self
            .call(
                "getTokenAccountsByOwner",
                json!([
                    owner,
                    {"programId": program.program_id().to_string()},
                    {"encoding": "jsonParsed", "commitment": COMMITMENT}
                ]),
            )
            .await?;
        r["value"]
            .as_array()
            .ok_or_else(|| bad("token accounts"))?
            .iter()
            .map(|e| {
                let info = &e["account"]["data"]["parsed"]["info"];
                let ta = &info["tokenAmount"];
                Ok(TokenAccount {
                    address: e["pubkey"]
                        .as_str()
                        .ok_or_else(|| bad("pubkey"))?
                        .to_string(),
                    mint: info["mint"]
                        .as_str()
                        .ok_or_else(|| bad("mint"))?
                        .to_string(),
                    amount: ta["amount"]
                        .as_str()
                        .and_then(|s| s.parse::<u64>().ok())
                        .ok_or_else(|| bad("amount"))?,
                    decimals: ta["decimals"]
                        .as_u64()
                        .and_then(|d| u8::try_from(d).ok())
                        .ok_or_else(|| bad("decimals"))?,
                })
            })
            .collect()
    }

    /// Returns `(owner program, data length in bytes)`, or `None` if the account does not exist.
    pub async fn get_account_owner_and_len(
        &self,
        addr: &str,
    ) -> Result<Option<(String, usize)>, WalletError> {
        let r = self
            .call(
                "getAccountInfo",
                json!([addr, {"encoding": "base64", "commitment": COMMITMENT}]),
            )
            .await?;
        let v = &r["value"];
        if v.is_null() {
            return Ok(None);
        }
        let owner = v["owner"].as_str().ok_or_else(|| bad("owner"))?.to_string();
        let data = v["data"][0].as_str().ok_or_else(|| bad("data"))?;
        let pad = data.bytes().rev().take_while(|b| *b == b'=').count();
        let len = (data.len() / 4 * 3).saturating_sub(pad);
        Ok(Some((owner, len)))
    }

    pub async fn get_latest_blockhash(&self) -> Result<(Hash, u64), WalletError> {
        let r = self
            .call("getLatestBlockhash", json!([{"commitment": COMMITMENT}]))
            .await?;
        let v = &r["value"];
        let hash = Hash::from_str(v["blockhash"].as_str().ok_or_else(|| bad("blockhash"))?)
            .map_err(|_| bad("blockhash"))?;
        let height = v["lastValidBlockHeight"]
            .as_u64()
            .ok_or_else(|| bad("lastValidBlockHeight"))?;
        Ok((hash, height))
    }

    pub async fn get_recent_prioritization_fees(
        &self,
        accounts: &[String],
    ) -> Result<Vec<u64>, WalletError> {
        let r = self
            .call("getRecentPrioritizationFees", json!([accounts]))
            .await?;
        r.as_array()
            .ok_or_else(|| bad("fees"))?
            .iter()
            .map(|e| e["prioritizationFee"].as_u64().ok_or_else(|| bad("fee")))
            .collect()
    }

    pub async fn simulate_transaction(&self, tx_base64: &str) -> Result<SimResult, WalletError> {
        let r = self
            .call(
                "simulateTransaction",
                json!([tx_base64, {
                    "encoding": "base64",
                    "sigVerify": false,
                    "replaceRecentBlockhash": false,
                    "commitment": COMMITMENT
                }]),
            )
            .await?;
        let v = &r["value"];
        let err = match &v["err"] {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            other => Some(other.to_string()),
        };
        let logs = v["logs"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|l| l.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        Ok(SimResult {
            err,
            logs,
            units_consumed: v["unitsConsumed"].as_u64(),
            return_data: match &v["returnData"] {
                Value::Null => None,
                rd => Some((
                    rd["programId"]
                        .as_str()
                        .ok_or_else(|| bad("returnData"))?
                        .to_string(),
                    rd["data"][0]
                        .as_str()
                        .and_then(decode_b64)
                        .ok_or_else(|| bad("returnData"))?,
                )),
            },
        })
    }

    pub async fn send_transaction(&self, tx_base64: &str) -> Result<String, WalletError> {
        let r = self
            .call(
                "sendTransaction",
                json!([tx_base64, {
                    "encoding": "base64",
                    "skipPreflight": false,
                    "preflightCommitment": COMMITMENT
                }]),
            )
            .await?;
        r.as_str().map(String::from).ok_or_else(|| bad("signature"))
    }

    pub async fn get_signature_status(&self, sig: &str) -> Result<Option<TxStatus>, WalletError> {
        let r = self
            .call(
                "getSignatureStatuses",
                json!([[sig], {"searchTransactionHistory": true}]),
            )
            .await?;
        let s = &r["value"][0];
        if s.is_null() {
            return Ok(None);
        }
        if !s["err"].is_null() {
            return Ok(Some(TxStatus::Failed(s["err"].to_string())));
        }
        Ok(Some(match s["confirmationStatus"].as_str() {
            Some("finalized") => TxStatus::Finalized,
            Some("confirmed") => TxStatus::Confirmed,
            _ => TxStatus::Processed,
        }))
    }

    pub async fn get_minimum_balance_for_rent_exemption(
        &self,
        len: usize,
    ) -> Result<u64, WalletError> {
        let r = self
            .call(
                "getMinimumBalanceForRentExemption",
                json!([len, {"commitment": COMMITMENT}]),
            )
            .await?;
        r.as_u64().ok_or_else(|| bad("rent"))
    }

    /// Current block height (compare with a blockhash's `lastValidBlockHeight`).
    pub async fn get_block_height(&self) -> Result<u64, WalletError> {
        let r = self
            .call("getBlockHeight", json!([{"commitment": COMMITMENT}]))
            .await?;
        r.as_u64().ok_or_else(|| bad("block height"))
    }

    /// Returns `(owner program, raw data)`, or `None` if the account does not exist.
    pub async fn get_account_data(
        &self,
        addr: &str,
    ) -> Result<Option<(String, Vec<u8>)>, WalletError> {
        let r = self
            .call(
                "getAccountInfo",
                json!([addr, {"encoding": "base64", "commitment": COMMITMENT}]),
            )
            .await?;
        let v = &r["value"];
        if v.is_null() {
            return Ok(None);
        }
        let owner = v["owner"].as_str().ok_or_else(|| bad("owner"))?.to_string();
        let data = decode_b64(v["data"][0].as_str().ok_or_else(|| bad("data"))?)
            .ok_or_else(|| bad("data"))?;
        Ok(Some((owner, data)))
    }

    /// The account's `value` with `encoding: jsonParsed`, or `None` if it
    /// does not exist.
    pub async fn get_account_json_parsed(&self, addr: &str) -> Result<Option<Value>, WalletError> {
        let r = self
            .call(
                "getAccountInfo",
                json!([addr, {"encoding": "jsonParsed", "commitment": COMMITMENT}]),
            )
            .await?;
        let v = &r["value"];
        Ok(if v.is_null() { None } else { Some(v.clone()) })
    }

    pub async fn get_epoch(&self) -> Result<u64, WalletError> {
        let r = self
            .call("getEpochInfo", json!([{"commitment": COMMITMENT}]))
            .await?;
        r["epoch"].as_u64().ok_or_else(|| bad("epoch"))
    }

    pub async fn get_genesis_hash(&self) -> Result<String, WalletError> {
        let r = self.call("getGenesisHash", json!([])).await?;
        r.as_str()
            .map(String::from)
            .ok_or_else(|| bad("genesis hash"))
    }

    /// `RpcNetworkMismatch(network)` unless this endpoint serves `network`
    /// (its genesis hash is that cluster's).
    pub async fn verify_network(&self, network: Network) -> Result<(), WalletError> {
        if self.get_genesis_hash().await? == network.genesis_hash() {
            Ok(())
        } else {
            Err(WalletError::RpcNetworkMismatch(network))
        }
    }

    pub async fn request_airdrop(&self, addr: &str, lamports: u64) -> Result<String, WalletError> {
        let r = self
            .call(
                "requestAirdrop",
                json!([addr, lamports, {"commitment": COMMITMENT}]),
            )
            .await?;
        r.as_str().map(String::from).ok_or_else(|| bad("signature"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::TokenProgram;
    use mockito::Server;
    use serde_json::json;

    fn client(url: &str) -> RpcClient {
        let mut c = RpcClient::new(url);
        c.base_delay = std::time::Duration::from_millis(1);
        c
    }

    fn genesis_server_body(hash: &str) -> String {
        json!({"jsonrpc":"2.0","id":1,"result":hash}).to_string()
    }

    #[tokio::test]
    async fn verify_network_checks_genesis_hash() {
        use crate::network::Network;
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/")
            .match_body(mockito::Matcher::PartialJson(
                json!({"method": "getGenesisHash"}),
            ))
            .with_body(genesis_server_body(Network::Mainnet.genesis_hash()))
            .expect(3)
            .create_async()
            .await;
        let c = client(&s.url());
        assert_eq!(
            c.get_genesis_hash().await.unwrap(),
            Network::Mainnet.genesis_hash()
        );
        c.verify_network(Network::Mainnet).await.unwrap();
        assert_eq!(
            c.verify_network(Network::Devnet).await.unwrap_err(),
            WalletError::RpcNetworkMismatch(Network::Devnet)
        );
        m.assert_async().await;
    }

    #[tokio::test]
    async fn parses_balance() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/")
            .with_body(
                json!({"jsonrpc":"2.0","id":1,"result":{"context":{"slot":1},"value":42}})
                    .to_string(),
            )
            .create_async()
            .await;
        assert_eq!(client(&s.url()).get_balance("addr").await.unwrap(), 42);
        m.assert_async().await;
    }

    #[tokio::test]
    async fn retries_429_then_succeeds() {
        let mut s = Server::new_async().await;
        let bad = s
            .mock("POST", "/")
            .with_status(429)
            .expect(2)
            .create_async()
            .await;
        let ok = s
            .mock("POST", "/")
            .with_body(json!({"jsonrpc":"2.0","id":1,"result":{"value":7}}).to_string())
            .expect(1)
            .create_async()
            .await;
        assert_eq!(client(&s.url()).get_balance("a").await.unwrap(), 7);
        bad.assert_async().await;
        ok.assert_async().await;
    }

    #[tokio::test]
    async fn gives_up_after_max_retries() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/")
            .with_status(429)
            .expect(6)
            .create_async()
            .await;
        let err = client(&s.url()).get_balance("a").await.unwrap_err();
        assert_eq!(err, WalletError::RateLimited);
        m.assert_async().await;
    }

    #[tokio::test]
    async fn jsonrpc_error_not_retried() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/")
            .with_body(
                json!({"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"bad params"}})
                    .to_string(),
            )
            .expect(1)
            .create_async()
            .await;
        let err = client(&s.url()).get_balance("a").await.unwrap_err();
        assert!(matches!(err, WalletError::Rpc(ref m) if m.contains("bad params")));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn multiple_accounts_parses_and_chunks() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/")
            .match_body(mockito::Matcher::PartialJson(
                json!({"method":"getMultipleAccounts"}),
            ))
            .with_body_from_request(|req| {
                let body: Value = serde_json::from_slice(req.body().unwrap()).unwrap();
                let addrs = body["params"][0].as_array().unwrap();
                let vals: Vec<Value> = addrs
                    .iter()
                    .map(|a| match a.as_str().unwrap() {
                        "missing" => Value::Null,
                        "tok" => json!({"lamports": 2039280, "owner": "TokenProgramX",
                            "data": {"program": "spl-token", "parsed": {"type": "account",
                            "info": {"owner": "Wallet1", "mint": "MintA",
                            "tokenAmount": {"amount": "1500000", "decimals": 6}}}}}),
                        _ => json!({"lamports": 5, "owner": "11111111111111111111111111111111",
                            "data": ["", "base64"]}),
                    })
                    .collect();
                json!({"jsonrpc":"2.0","id":1,"result":{"context":{"slot":1},"value":vals}})
                    .to_string()
                    .into()
            })
            .expect(2)
            .create_async()
            .await;
        let mut addrs: Vec<String> = vec!["missing".into(), "tok".into()];
        addrs.extend((0..148).map(|i| format!("sys{i}")));
        let v = client(&s.url())
            .get_multiple_accounts(&addrs)
            .await
            .unwrap();
        assert_eq!(v.len(), 150);
        assert_eq!(v[0], None);
        let tok = v[1].as_ref().unwrap();
        assert_eq!(tok.program, "TokenProgramX");
        assert_eq!(
            tok.token,
            Some(ParsedToken {
                owner: "Wallet1".into(),
                mint: "MintA".into(),
                amount: 1_500_000
            })
        );
        let sys = v[149].as_ref().unwrap();
        assert_eq!((sys.lamports, sys.token.as_ref()), (5, None));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn token_accounts_parses_jsonparsed() {
        let mut s = Server::new_async().await;
        let body = json!({"jsonrpc":"2.0","id":1,"result":{"context":{"slot":1},"value":[
            {"pubkey":"TokAcct1","account":{"data":{"parsed":{"info":{
                "mint":"MintA","tokenAmount":{"amount":"1500000","decimals":6,"uiAmount":1.5}}}}}}
        ]}});
        let m = s
            .mock("POST", "/")
            .match_body(mockito::Matcher::PartialJson(
                json!({"method":"getTokenAccountsByOwner"}),
            ))
            .with_body(body.to_string())
            .create_async()
            .await;
        let v = client(&s.url())
            .get_token_accounts_by_owner("owner", TokenProgram::Classic)
            .await
            .unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].address, "TokAcct1");
        assert_eq!(v[0].mint, "MintA");
        assert_eq!(v[0].amount, 1_500_000);
        assert_eq!(v[0].decimals, 6);
        m.assert_async().await;
    }

    #[tokio::test]
    async fn parses_latest_blockhash() {
        let mut s = Server::new_async().await;
        s.mock("POST", "/")
            .with_body(
                json!({"jsonrpc":"2.0","id":1,"result":{"value":{
                "blockhash":"11111111111111111111111111111111","lastValidBlockHeight":99}}})
                .to_string(),
            )
            .create_async()
            .await;
        let (h, height) = client(&s.url()).get_latest_blockhash().await.unwrap();
        assert_eq!(h, solana_hash::Hash::default());
        assert_eq!(height, 99);
    }

    fn ok_body(result: serde_json::Value) -> String {
        json!({"jsonrpc":"2.0","id":1,"result":result}).to_string()
    }

    #[tokio::test]
    async fn slow_response_times_out_as_transport_error() {
        let mut s = Server::new_async().await;
        s.mock("POST", "/")
            .with_body_from_request(|_| {
                std::thread::sleep(std::time::Duration::from_millis(700));
                b"{}".to_vec()
            })
            .expect_at_least(1)
            .create_async()
            .await;
        let mut c = client(&s.url()).with_timeout(std::time::Duration::from_millis(200));
        c.max_retries = 1;
        let err = c.get_balance("a").await.unwrap_err();
        assert!(
            matches!(err, WalletError::Rpc(ref m) if m.contains("transport error")),
            "{err:?}"
        );
    }

    #[test]
    fn backoff_doubles_caps_and_never_panics() {
        let c = RpcClient::new("http://x");
        assert_eq!(c.backoff(0, None), Duration::from_millis(500));
        assert_eq!(c.backoff(1, None), Duration::from_millis(1000));
        assert_eq!(c.backoff(2, None), Duration::from_millis(2000));
        assert_eq!(c.backoff(10, None), MAX_WAIT);
        assert_eq!(c.backoff(u32::MAX, None), MAX_WAIT);
        assert_eq!(
            c.backoff(0, Some(Duration::from_secs(5))),
            Duration::from_secs(5)
        );
        assert_eq!(c.backoff(0, Some(Duration::from_secs(999))), MAX_WAIT);
        assert_eq!(c.backoff(0, Some(Duration::ZERO)), Duration::ZERO);
    }

    #[tokio::test]
    async fn exhausted_503_is_rate_limited() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/")
            .with_status(503)
            .expect(6)
            .create_async()
            .await;
        let err = client(&s.url()).get_balance("a").await.unwrap_err();
        assert_eq!(err, WalletError::RateLimited);
        m.assert_async().await;
    }

    #[tokio::test]
    async fn retry_after_zero_is_honored() {
        let mut s = Server::new_async().await;
        let bad = s
            .mock("POST", "/")
            .with_status(429)
            .with_header("retry-after", "0")
            .expect(1)
            .create_async()
            .await;
        let ok = s
            .mock("POST", "/")
            .with_body(ok_body(json!({"value": 3})))
            .expect(1)
            .create_async()
            .await;
        // Large base_delay: if Retry-After: 0 were ignored this would take 20 s.
        let mut c = client(&s.url());
        c.base_delay = std::time::Duration::from_secs(20);
        let t = std::time::Instant::now();
        assert_eq!(c.get_balance("a").await.unwrap(), 3);
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
        bad.assert_async().await;
        ok.assert_async().await;
    }

    #[tokio::test]
    async fn account_owner_and_len_decodes_base64_length() {
        let mut s = Server::new_async().await;
        let c = client(&s.url());
        // 165 bytes is a multiple of 3 -> 220 base64 chars, no padding.
        // 166 bytes -> 222 data chars + "==".
        let cases = [
            (
                json!({"value":{"owner":"Own","data":["A".repeat(220),"base64"]}}),
                Some(("Own".to_string(), 165)),
            ),
            (
                json!({"value":{"owner":"Own","data":[format!("{}==", "A".repeat(222)),"base64"]}}),
                Some(("Own".to_string(), 166)),
            ),
            (
                json!({"value":{"owner":"Own","data":["","base64"]}}),
                Some(("Own".to_string(), 0)),
            ),
            (json!({"value":null}), None),
        ];
        for (body, expected) in cases {
            let m = s
                .mock("POST", "/")
                .with_body(ok_body(body))
                .create_async()
                .await;
            assert_eq!(c.get_account_owner_and_len("a").await.unwrap(), expected);
            m.remove_async().await;
        }
    }

    #[tokio::test]
    async fn signature_status_mapping() {
        let mut s = Server::new_async().await;
        let c = client(&s.url());
        let cases = [
            (json!(null), None),
            (
                json!({"err":null,"confirmationStatus":"processed"}),
                Some(TxStatus::Processed),
            ),
            (
                json!({"err":null,"confirmationStatus":"confirmed"}),
                Some(TxStatus::Confirmed),
            ),
            (
                json!({"err":null,"confirmationStatus":"finalized"}),
                Some(TxStatus::Finalized),
            ),
            (
                json!({"err":"BlockhashNotFound","confirmationStatus":"confirmed"}),
                Some(TxStatus::Failed("\"BlockhashNotFound\"".to_string())),
            ),
        ];
        for (entry, expected) in cases {
            let m = s
                .mock("POST", "/")
                .with_body(ok_body(json!({"value":[entry]})))
                .create_async()
                .await;
            assert_eq!(c.get_signature_status("sig").await.unwrap(), expected);
            m.remove_async().await;
        }
    }

    #[tokio::test]
    async fn simulate_transaction_parses_err_logs_units() {
        let mut s = Server::new_async().await;
        s.mock("POST", "/")
            .with_body(ok_body(json!({"value":{
                "err":{"InstructionError":[0,"Custom"]},
                "logs":["log a","log b"],
                "unitsConsumed": 1234}})))
            .create_async()
            .await;
        let r = client(&s.url()).simulate_transaction("dHg=").await.unwrap();
        assert_eq!(
            r.err.as_deref(),
            Some("{\"InstructionError\":[0,\"Custom\"]}")
        );
        assert_eq!(r.logs, vec!["log a", "log b"]);
        assert_eq!(r.units_consumed, Some(1234));
    }

    #[tokio::test]
    async fn rent_exemption_and_block_height() {
        let mut s = Server::new_async().await;
        let c = client(&s.url());
        let m = s
            .mock("POST", "/")
            .match_body(mockito::Matcher::PartialJson(json!({
                "method": "getMinimumBalanceForRentExemption",
                "params": [165]
            })))
            .with_body(ok_body(json!(2_039_280)))
            .create_async()
            .await;
        assert_eq!(
            c.get_minimum_balance_for_rent_exemption(165).await.unwrap(),
            2_039_280
        );
        m.assert_async().await;
        let m = s
            .mock("POST", "/")
            .match_body(mockito::Matcher::PartialJson(
                json!({"method": "getBlockHeight"}),
            ))
            .with_body(ok_body(json!(123_456)))
            .create_async()
            .await;
        assert_eq!(c.get_block_height().await.unwrap(), 123_456);
        m.assert_async().await;
    }

    #[tokio::test]
    async fn account_data_decodes_base64() {
        let mut s = Server::new_async().await;
        let c = client(&s.url());
        let m = s
            .mock("POST", "/")
            .with_body(ok_body(
                json!({"value":{"owner":"Own","data":["AQID","base64"]}}),
            ))
            .create_async()
            .await;
        assert_eq!(
            c.get_account_data("a").await.unwrap(),
            Some(("Own".to_string(), vec![1, 2, 3]))
        );
        m.remove_async().await;
        s.mock("POST", "/")
            .with_body(ok_body(json!({"value": null})))
            .create_async()
            .await;
        assert_eq!(c.get_account_data("a").await.unwrap(), None);
    }

    #[tokio::test]
    async fn simulate_parses_return_data() {
        let mut s = Server::new_async().await;
        s.mock("POST", "/")
            .with_body(ok_body(json!({"value":{
                "err": null, "logs": [], "unitsConsumed": 10,
                "returnData": {"programId": "Prog", "data": ["uwAAAAAAAAA=", "base64"]}}})))
            .create_async()
            .await;
        let r = client(&s.url()).simulate_transaction("dHg=").await.unwrap();
        assert_eq!(
            r.return_data,
            Some(("Prog".to_string(), 187u64.to_le_bytes().to_vec()))
        );
    }

    #[tokio::test]
    async fn get_transaction_null_is_none() {
        let mut s = Server::new_async().await;
        s.mock("POST", "/")
            .with_body(ok_body(json!(null)))
            .create_async()
            .await;
        assert_eq!(client(&s.url()).get_transaction("sig").await.unwrap(), None);
    }

    #[tokio::test]
    async fn get_transaction_requests_jsonparsed_v1() {
        // Version-1 transactions are rejected (-32015) unless the client
        // opts in with maxSupportedTransactionVersion >= 1.
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/")
            .match_body(mockito::Matcher::PartialJson(json!({
                "method": "getTransaction",
                "params": ["sig", {
                    "encoding": "jsonParsed",
                    "maxSupportedTransactionVersion": 1,
                    "commitment": "confirmed"
                }]
            })))
            .with_body(ok_body(json!({"slot": 7})))
            .expect(1)
            .create_async()
            .await;
        let v = client(&s.url()).get_transaction("sig").await.unwrap();
        assert_eq!(v, Some(json!({"slot": 7})));
        m.assert_async().await;
    }
}
