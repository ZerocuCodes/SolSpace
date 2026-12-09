//! Serde helpers for integer amounts sent to the UI.
//!
//! JSON numbers lose precision above 2^53 in JavaScript, so `u64`/`i128` amounts are
//! serialized as decimal strings. Deserializers accept a string or a JSON integer.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serializer};

#[derive(Deserialize)]
#[serde(untagged)]
enum StrOrNum<N> {
    Str(String),
    Num(N),
}

fn parse<'de, D, N>(d: D) -> Result<N, D::Error>
where
    D: Deserializer<'de>,
    N: std::str::FromStr + Deserialize<'de>,
{
    match StrOrNum::<N>::deserialize(d)? {
        StrOrNum::Str(s) => s
            .trim()
            .parse()
            .map_err(|_| D::Error::custom("invalid integer string")),
        StrOrNum::Num(n) => Ok(n),
    }
}

/// `u64` as a decimal string.
pub mod u64_str {
    use super::*;

    pub fn serialize<S: Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        parse(d)
    }
}

/// `Option<u64>` as a decimal string or `null`.
pub mod opt_u64_str {
    use super::*;

    pub fn serialize<S: Serializer>(v: &Option<u64>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(v) => s.serialize_str(&v.to_string()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
        match Option::<StrOrNum<u64>>::deserialize(d)? {
            None => Ok(None),
            Some(StrOrNum::Num(n)) => Ok(Some(n)),
            Some(StrOrNum::Str(s)) => s
                .trim()
                .parse()
                .map(Some)
                .map_err(|_| D::Error::custom("invalid integer string")),
        }
    }
}

/// `i128` as a decimal string.
pub mod i128_str {
    use super::*;

    pub fn serialize<S: Serializer>(v: &i128, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<i128, D::Error> {
        parse(d)
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct T {
        #[serde(with = "super::u64_str")]
        a: u64,
        #[serde(with = "super::i128_str")]
        b: i128,
        #[serde(with = "super::opt_u64_str")]
        c: Option<u64>,
    }

    #[test]
    fn round_trips_as_strings() {
        let t = T {
            a: u64::MAX,
            b: i128::MIN,
            c: Some(7),
        };
        let v = serde_json::to_value(&t).unwrap();
        assert_eq!(v["a"], "18446744073709551615");
        assert_eq!(v["b"], i128::MIN.to_string());
        assert_eq!(v["c"], "7");
        assert_eq!(serde_json::from_value::<T>(v).unwrap(), t);
        let n: T = serde_json::from_str(r#"{"a":1,"b":"-2","c":null}"#).unwrap();
        assert_eq!(
            n,
            T {
                a: 1,
                b: -2,
                c: None
            }
        );
    }
}
