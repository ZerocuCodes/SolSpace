//! SOL/USD prices for bookkeeping: CoinGecko history (keyless demo or keyed), CSV import, and
//! the per-date USD lookup used by ledger exports.
//!
//! Only the coin id `solana` and dates are ever sent to CoinGecko, never addresses. The API key
//! travels only in a request header and never appears in logs or error messages.

use std::io::Read;
use std::time::Duration;

use chrono::NaiveDate;
use serde_json::Value;

use crate::db::{AppDb, LedgerDb};
use crate::error::WalletError;
use crate::network::{Network, SOL_ASSET};
use crate::tokens;

const KEYLESS_BASE: &str = "https://api.coingecko.com/api/v3";
const PRO_BASE: &str = "https://pro-api.coingecko.com/api/v3";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Minimum spacing between requests on the keyless tier.
const KEYLESS_DELAY: Duration = Duration::from_millis(2500);

pub const SOURCE_COINGECKO: &str = "coingecko";
pub const SOURCE_IMPORTED: &str = "imported";
pub const SOURCE_ASSUMED_PEG: &str = "assumed_peg";
const STATUS_UNAVAILABLE: &str = "unavailable";
const STATUS_PENDING: &str = "pending";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PriceLookup {
    Found(f64),
    /// CoinGecko cannot supply this date with the current key (e.g. beyond the 365-day window).
    Unavailable,
    /// Rate limited or transient failure; try again later.
    RetryLater,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceFillReport {
    pub found: usize,
    pub unavailable: usize,
    /// Dates still without a price because the pass stopped on a retryable failure.
    pub pending: usize,
}

pub struct CoinGecko {
    http: reqwest::Client,
    api_key: Option<String>,
    pro: bool,
    base_url: String,
    request_delay: Duration,
}

impl CoinGecko {
    pub fn new(api_key: Option<String>, pro: bool) -> Self {
        let api_key = api_key.filter(|k| !k.trim().is_empty());
        let base_url = if pro { PRO_BASE } else { KEYLESS_BASE };
        let request_delay = if api_key.is_none() {
            KEYLESS_DELAY
        } else {
            Duration::ZERO
        };
        Self {
            http: reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .build()
                .expect("reqwest client with rustls builds"),
            api_key,
            pro,
            base_url: base_url.to_string(),
            request_delay,
        }
    }

    /// Overrides the API base URL (tests).
    pub fn with_base_url(mut self, url: &str) -> Self {
        self.base_url = url.trim_end_matches('/').to_string();
        self
    }

    /// Overrides the spacing between requests in `fill_missing_prices` (tests use zero).
    pub fn with_request_delay(mut self, delay: Duration) -> Self {
        self.request_delay = delay;
        self
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        let mut req = self.http.get(format!("{}{}", self.base_url, path));
        if let Some(key) = &self.api_key {
            let header = if self.pro {
                "x-cg-pro-api-key"
            } else {
                "x-cg-demo-api-key"
            };
            req = req.header(header, key);
        }
        req
    }

    pub async fn historical_sol_usd(&self, date: NaiveDate) -> Result<PriceLookup, WalletError> {
        let req = self.get("/coins/solana/history").query(&[
            ("date", date.format("%d-%m-%Y").to_string()),
            ("localization", "false".to_string()),
        ]);
        let Ok(resp) = req.send().await else {
            return Ok(PriceLookup::RetryLater);
        };
        let status = resp.status().as_u16();
        if status == 429 {
            return Ok(PriceLookup::RetryLater);
        }
        if status == 401 || status == 403 {
            return Ok(PriceLookup::Unavailable);
        }
        let body: Option<Value> = resp.json().await.ok();
        if body.as_ref().is_some_and(mentions_time_range) {
            return Ok(PriceLookup::Unavailable);
        }
        if status != 200 {
            return Ok(PriceLookup::RetryLater);
        }
        let Some(body) = body else {
            return Ok(PriceLookup::RetryLater);
        };
        Ok(
            match body
                .pointer("/market_data/current_price/usd")
                .and_then(Value::as_f64)
            {
                Some(p) if p.is_finite() && p > 0.0 => PriceLookup::Found(p),
                _ => PriceLookup::Unavailable,
            },
        )
    }

    pub async fn current_sol_usd(&self) -> Result<f64, WalletError> {
        let resp = self
            .get("/simple/price")
            .query(&[("ids", "solana"), ("vs_currencies", "usd")])
            .send()
            .await
            .map_err(|_| WalletError::Rpc("price request failed".into()))?;
        match resp.status().as_u16() {
            429 => return Err(WalletError::RateLimited),
            200 => {}
            _ => return Err(WalletError::Rpc("price request failed".into())),
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|_| WalletError::Rpc("invalid price response".into()))?;
        body.pointer("/solana/usd")
            .and_then(Value::as_f64)
            .filter(|p| p.is_finite() && *p > 0.0)
            .ok_or_else(|| WalletError::Rpc("invalid price response".into()))
    }

    /// SOL/USD over the last 24 hours (about one point per 5 minutes) as
    /// `(unix milliseconds, usd)`, oldest first. Invalid points are dropped;
    /// fewer than two valid points is an error.
    pub async fn sol_usd_24h(&self) -> Result<Vec<(i64, f64)>, WalletError> {
        let resp = self
            .get("/coins/solana/market_chart")
            .query(&[("vs_currency", "usd"), ("days", "1")])
            .send()
            .await
            .map_err(|_| WalletError::Rpc("price request failed".into()))?;
        match resp.status().as_u16() {
            429 => return Err(WalletError::RateLimited),
            200 => {}
            _ => return Err(WalletError::Rpc("price request failed".into())),
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|_| WalletError::Rpc("invalid price response".into()))?;
        let mut points: Vec<(i64, f64)> = body
            .get("prices")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|p| {
                        let t = p.get(0)?.as_f64()?;
                        let usd = p.get(1)?.as_f64()?;
                        (t.is_finite() && t > 0.0 && usd.is_finite() && usd > 0.0)
                            .then_some((t as i64, usd))
                    })
                    .collect()
            })
            .unwrap_or_default();
        points.sort_by_key(|p| p.0);
        points.dedup_by_key(|p| p.0);
        if points.len() < 2 {
            return Err(WalletError::Rpc("invalid price response".into()));
        }
        Ok(points)
    }
}

/// True when an error body (`error` string/object or `status.error_message`) talks about the
/// historical time range / 365-day limit.
fn mentions_time_range(body: &Value) -> bool {
    let texts = [
        body.get("error"),
        body.pointer("/error/status/error_message"),
        body.pointer("/status/error_message"),
    ];
    texts.iter().flatten().any(|v| {
        let s = v.to_string().to_lowercase();
        s.contains("time range") || s.contains("365")
    })
}

/// Imports a `date,usd_price` CSV into the price cache (source `imported`). The whole file is
/// validated before anything is written. Returns the number of rows imported.
///
/// Callers should `LedgerDb::clear_price_status` afterwards (and after an API key change) so
/// dates previously marked unavailable are retried.
pub fn import_price_csv(db: &AppDb, reader: impl Read) -> Result<usize, WalletError> {
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(reader);
    let bad = |line: u64, msg: &str| WalletError::Io(format!("price file line {line}: {msg}"));
    let mut rows: Vec<(String, f64)> = Vec::new();
    let mut seen_header = false;
    for rec in rdr.records() {
        let rec = rec.map_err(|e| {
            let line = e.position().map(|p| p.line()).unwrap_or(0);
            bad(line, "unreadable row")
        })?;
        let line = rec.position().map(|p| p.line()).unwrap_or(0);
        if !seen_header {
            seen_header = true;
            let h0 = rec
                .get(0)
                .unwrap_or("")
                .trim_start_matches('\u{feff}')
                .trim();
            let h1 = rec.get(1).unwrap_or("").trim();
            if rec.len() != 2 || h0 != "date" || h1 != "usd_price" {
                return Err(bad(line, "header must be date,usd_price"));
            }
            continue;
        }
        if rec.len() != 2 {
            return Err(bad(line, "expected 2 columns"));
        }
        let date = NaiveDate::parse_from_str(&rec[0], "%Y-%m-%d")
            .map_err(|_| bad(line, "date must be YYYY-MM-DD"))?;
        let usd: f64 = rec[1]
            .parse()
            .map_err(|_| bad(line, "price is not a number"))?;
        if !usd.is_finite() || usd <= 0.0 {
            return Err(bad(line, "price must be greater than zero"));
        }
        rows.push((date.format("%Y-%m-%d").to_string(), usd));
    }
    if !seen_header {
        return Err(bad(1, "header must be date,usd_price"));
    }
    for (date, usd) in &rows {
        db.put_price(date, *usd, SOURCE_IMPORTED)?;
    }
    Ok(rows.len())
}

/// Fetches a price for every UTC date with SOL movements that has none cached and is not marked
/// `unavailable`. Stops at the first retryable failure so a rate limit is not hammered.
pub async fn fill_missing_prices(
    cg: &CoinGecko,
    app: &AppDb,
    ledger: &LedgerDb,
) -> Result<PriceFillReport, WalletError> {
    let mut todo = Vec::new();
    for date in ledger.sol_movement_dates()? {
        if app.get_price(&date)?.is_some() {
            continue;
        }
        if ledger.get_price_status(&date)?.as_deref() == Some(STATUS_UNAVAILABLE) {
            continue;
        }
        if let Ok(d) = NaiveDate::parse_from_str(&date, "%Y-%m-%d") {
            todo.push((date, d));
        }
    }
    let mut report = PriceFillReport::default();
    for (i, (date, d)) in todo.iter().enumerate() {
        if i > 0 && !cg.request_delay.is_zero() {
            tokio::time::sleep(cg.request_delay).await;
        }
        match cg.historical_sol_usd(*d).await? {
            PriceLookup::Found(p) => {
                app.put_price(date, p, SOURCE_COINGECKO)?;
                ledger.clear_price_status_for(date)?;
                report.found += 1;
            }
            PriceLookup::Unavailable => {
                ledger.set_price_status(date, STATUS_UNAVAILABLE)?;
                report.unavailable += 1;
            }
            PriceLookup::RetryLater => {
                ledger.set_price_status(date, STATUS_PENDING)?;
                report.pending = todo.len() - i;
                break;
            }
        }
    }
    Ok(report)
}

/// USD price for one unit of `asset` on `date` (`YYYY-MM-DD`) with its source.
pub fn usd_for(
    asset: &str,
    network: Network,
    date: &str,
    app: &AppDb,
) -> Option<(f64, &'static str)> {
    if asset == SOL_ASSET {
        let (usd, source) = app.get_price(date).ok().flatten()?;
        let source = match source.as_str() {
            SOURCE_COINGECKO => SOURCE_COINGECKO,
            SOURCE_IMPORTED => SOURCE_IMPORTED,
            _ => return None,
        };
        return Some((usd, source));
    }
    tokens::lookup(network, asset).map(|_| (1.0, SOURCE_ASSUMED_PEG))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Movement, TxKind, TxRecord};

    const USDC: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";

    fn cg(server: &mockito::Server, key: Option<&str>, pro: bool) -> CoinGecko {
        CoinGecko::new(key.map(String::from), pro)
            .with_base_url(&server.url())
            .with_request_delay(Duration::ZERO)
    }

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn history_body(usd: f64) -> String {
        format!(r#"{{"id":"solana","market_data":{{"current_price":{{"usd":{usd}}}}}}}"#)
    }

    #[tokio::test]
    async fn parses_history_price() {
        let mut s = mockito::Server::new_async().await;
        let m = s
            .mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("date".into(), "05-03-2026".into()),
                mockito::Matcher::UrlEncoded("localization".into(), "false".into()),
            ]))
            .with_body(history_body(142.5))
            .create_async()
            .await;
        let r = cg(&s, None, false)
            .historical_sol_usd(day("2026-03-05"))
            .await
            .unwrap();
        assert_eq!(r, PriceLookup::Found(142.5));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn out_of_range_is_unavailable() {
        let mut s = mockito::Server::new_async().await;
        s.mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::Any)
            .with_status(401)
            .with_body(r#"{"error":{"status":{"error_code":10012}}}"#)
            .create_async()
            .await;
        let c = cg(&s, None, false);
        assert_eq!(
            c.historical_sol_usd(day("2020-01-01")).await.unwrap(),
            PriceLookup::Unavailable
        );
        s.reset();
        s.mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::Any)
            .with_status(200)
            .with_body(r#"{"status":{"error_message":"exceeds the allowed time range 365 days"}}"#)
            .create_async()
            .await;
        assert_eq!(
            c.historical_sol_usd(day("2020-01-01")).await.unwrap(),
            PriceLookup::Unavailable
        );
        s.reset();
        s.mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::Any)
            .with_body(r#"{"id":"solana"}"#)
            .create_async()
            .await;
        assert_eq!(
            c.historical_sol_usd(day("2020-01-01")).await.unwrap(),
            PriceLookup::Unavailable
        );
    }

    #[tokio::test]
    async fn rate_limit_is_retry_later() {
        let mut s = mockito::Server::new_async().await;
        s.mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::Any)
            .with_status(429)
            .create_async()
            .await;
        assert_eq!(
            cg(&s, None, false)
                .historical_sol_usd(day("2026-03-05"))
                .await
                .unwrap(),
            PriceLookup::RetryLater
        );
    }

    #[tokio::test]
    async fn demo_key_sends_header() {
        let mut s = mockito::Server::new_async().await;
        let m = s
            .mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::Any)
            .match_header("x-cg-demo-api-key", "k123")
            .with_body(history_body(100.0))
            .create_async()
            .await;
        cg(&s, Some("k123"), false)
            .historical_sol_usd(day("2026-03-05"))
            .await
            .unwrap();
        m.assert_async().await;
        let m = s
            .mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::Any)
            .match_header("x-cg-pro-api-key", "pk")
            .with_body(history_body(100.0))
            .create_async()
            .await;
        cg(&s, Some("pk"), true)
            .historical_sol_usd(day("2026-03-05"))
            .await
            .unwrap();
        m.assert_async().await;
    }

    #[tokio::test]
    async fn current_price_parses() {
        let mut s = mockito::Server::new_async().await;
        s.mock("GET", "/simple/price")
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("ids".into(), "solana".into()),
                mockito::Matcher::UrlEncoded("vs_currencies".into(), "usd".into()),
            ]))
            .with_body(r#"{"solana":{"usd":150.25}}"#)
            .create_async()
            .await;
        assert_eq!(cg(&s, None, false).current_sol_usd().await.unwrap(), 150.25);
    }

    #[tokio::test]
    async fn day_chart_parses_sorts_and_drops_bad_points() {
        let mut s = mockito::Server::new_async().await;
        s.mock("GET", "/coins/solana/market_chart")
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("vs_currency".into(), "usd".into()),
                mockito::Matcher::UrlEncoded("days".into(), "1".into()),
            ]))
            .with_body(
                r#"{"prices":[[2000,151.5],[1000,150.0],[1500,-1],[1700,"x"],[2000,151.5]],
                    "market_caps":[],"total_volumes":[]}"#,
            )
            .create_async()
            .await;
        assert_eq!(
            cg(&s, None, false).sol_usd_24h().await.unwrap(),
            [(1000, 150.0), (2000, 151.5)]
        );
    }

    #[tokio::test]
    async fn day_chart_errors() {
        let mut s = mockito::Server::new_async().await;
        s.mock("GET", "/coins/solana/market_chart")
            .match_query(mockito::Matcher::Any)
            .with_body(r#"{"prices":[[1000,150.0]]}"#)
            .create_async()
            .await;
        assert!(cg(&s, None, false).sol_usd_24h().await.is_err());
        let mut s = mockito::Server::new_async().await;
        s.mock("GET", "/coins/solana/market_chart")
            .match_query(mockito::Matcher::Any)
            .with_status(429)
            .create_async()
            .await;
        assert_eq!(
            cg(&s, None, false).sol_usd_24h().await,
            Err(WalletError::RateLimited)
        );
    }

    #[test]
    fn import_csv_rows_and_bad_line_error() {
        let db = AppDb::open_in_memory().unwrap();
        let ok = "\u{feff}date , usd_price\n2026-01-01,100.5\n2026-01-02, 101\n";
        assert_eq!(import_price_csv(&db, ok.as_bytes()).unwrap(), 2);
        assert_eq!(
            db.get_price("2026-01-02").unwrap(),
            Some((101.0, "imported".into()))
        );
        let bad = "date,usd_price\n2026-02-01,50\n2026-02-30,60\n2026-02-03,70\n";
        let err = import_price_csv(&db, bad.as_bytes()).unwrap_err();
        assert!(err.to_string().contains("line 3"), "{err}");
        // validated up front: nothing from the bad file was written
        assert_eq!(db.get_price("2026-02-01").unwrap(), None);
        for (txt, line) in [
            ("date,usd_price\n2026-02-01,0\n", "line 2"),
            ("date,usd_price\n2026-02-01,NaN\n", "line 2"),
            ("date,usd_price\n2026-02-01,-4\n", "line 2"),
            ("date,price\n2026-02-01,4\n", "line 1"),
        ] {
            let e = import_price_csv(&db, txt.as_bytes()).unwrap_err();
            assert!(e.to_string().contains(line), "{txt}: {e}");
        }
    }

    #[test]
    fn stablecoin_assumed_peg() {
        let db = AppDb::open_in_memory().unwrap();
        assert_eq!(
            usd_for(USDC, Network::Mainnet, "2026-01-01", &db),
            Some((1.0, "assumed_peg"))
        );
    }

    #[test]
    fn unlisted_token_has_no_price() {
        let db = AppDb::open_in_memory().unwrap();
        assert_eq!(
            usd_for("SomeUnknownMint111", Network::Mainnet, "2026-01-01", &db),
            None
        );
        assert_eq!(
            usd_for(SOL_ASSET, Network::Mainnet, "2026-01-01", &db),
            None
        );
        db.put_price("2026-01-01", 99.0, "imported").unwrap();
        assert_eq!(
            usd_for(SOL_ASSET, Network::Mainnet, "2026-01-01", &db),
            Some((99.0, "imported"))
        );
    }

    fn ledger_with_dates(times: &[i64]) -> LedgerDb {
        let l = LedgerDb::open_in_memory().unwrap();
        for (i, t) in times.iter().enumerate() {
            let sig = format!("sig{i}");
            let rec = TxRecord {
                signature: sig.clone(),
                slot: i as u64,
                block_time: Some(*t),
                fee_lamports: 5000,
                fee_payer: "a".into(),
                success: true,
                kind: TxKind::Transfer,
            };
            let mv = Movement {
                signature: sig,
                account: "a".into(),
                asset: SOL_ASSET.into(),
                decimals: 9,
                amount: 1,
                counterparty: None,
                internal: false,
            };
            l.insert_transaction(&rec, &[mv]).unwrap();
        }
        l
    }

    // 2026-01-01, 2026-01-02, 2026-01-03 (UTC noon)
    const T: [i64; 3] = [1767268800, 1767355200, 1767441600];

    #[tokio::test]
    async fn fill_found_unavailable_and_stops_on_retry() {
        let app = AppDb::open_in_memory().unwrap();
        let ledger = ledger_with_dates(&T);
        assert_eq!(
            ledger.sol_movement_dates().unwrap(),
            ["2026-01-01", "2026-01-02", "2026-01-03"]
        );
        app.put_price("2026-01-01", 1.0, "imported").unwrap(); // cached: skipped
        let mut s = mockito::Server::new_async().await;
        let m2 = s
            .mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::UrlEncoded(
                "date".into(),
                "02-01-2026".into(),
            ))
            .with_body(history_body(120.0))
            .expect(1)
            .create_async()
            .await;
        let m3 = s
            .mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::UrlEncoded(
                "date".into(),
                "03-01-2026".into(),
            ))
            .with_status(429)
            .expect(1)
            .create_async()
            .await;
        let r = fill_missing_prices(&cg(&s, None, false), &app, &ledger)
            .await
            .unwrap();
        assert_eq!(
            r,
            PriceFillReport {
                found: 1,
                unavailable: 0,
                pending: 1
            }
        );
        m2.assert_async().await;
        m3.assert_async().await;
        assert_eq!(app.get_price("2026-01-02").unwrap().unwrap().1, "coingecko");
        assert_eq!(
            ledger.get_price_status("2026-01-03").unwrap().as_deref(),
            Some("pending")
        );

        // pending is retried and cleared on success
        s.reset();
        s.mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::Any)
            .with_body(history_body(130.0))
            .expect(1)
            .create_async()
            .await;
        let r = fill_missing_prices(&cg(&s, None, false), &app, &ledger)
            .await
            .unwrap();
        assert_eq!(
            r,
            PriceFillReport {
                found: 1,
                unavailable: 0,
                pending: 0
            }
        );
        assert_eq!(ledger.get_price_status("2026-01-03").unwrap(), None);
    }

    #[tokio::test]
    async fn fill_marks_unavailable_and_skips_it_until_cleared() {
        let app = AppDb::open_in_memory().unwrap();
        let ledger = ledger_with_dates(&T[..1]);
        let mut s = mockito::Server::new_async().await;
        let m = s
            .mock("GET", "/coins/solana/history")
            .match_query(mockito::Matcher::Any)
            .with_status(403)
            .expect(1)
            .create_async()
            .await;
        let c = cg(&s, None, false);
        let r = fill_missing_prices(&c, &app, &ledger).await.unwrap();
        assert_eq!(
            r,
            PriceFillReport {
                found: 0,
                unavailable: 1,
                pending: 0
            }
        );
        assert_eq!(
            ledger.get_price_status("2026-01-01").unwrap().as_deref(),
            Some("unavailable")
        );
        // second pass makes no request
        let r = fill_missing_prices(&c, &app, &ledger).await.unwrap();
        assert_eq!(r, PriceFillReport::default());
        m.assert_async().await;
        ledger.clear_price_status().unwrap();
        assert_eq!(ledger.get_price_status("2026-01-01").unwrap(), None);
    }
}
