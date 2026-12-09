use serde::{Deserialize, Serialize};

/// Asset id used for native SOL in movements.
pub const SOL_ASSET: &str = "SOL";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    Mainnet,
    Devnet,
}

impl Network {
    pub fn default_rpc(&self) -> &'static str {
        match self {
            Network::Mainnet => "https://api.mainnet-beta.solana.com",
            Network::Devnet => "https://api.devnet.solana.com",
        }
    }

    /// Genesis hash of the cluster; an RPC endpoint is that cluster only if
    /// its `getGenesisHash` returns this.
    pub fn genesis_hash(&self) -> &'static str {
        match self {
            Network::Mainnet => "5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d",
            Network::Devnet => "EtWTRABZaYq6iMfeYKouRu166VU2xqa1wcaWoxPkrZBG",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Network::Mainnet => "mainnet",
            Network::Devnet => "devnet",
        }
    }

    pub fn explorer_tx_url(&self, sig: &str) -> String {
        let base = format!("https://explorer.solana.com/tx/{sig}");
        match self {
            Network::Mainnet => base,
            Network::Devnet => format!("{base}?cluster=devnet"),
        }
    }
}

impl std::fmt::Display for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genesis_hashes_and_display() {
        assert_eq!(
            Network::Mainnet.genesis_hash(),
            "5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d"
        );
        assert_eq!(
            Network::Devnet.genesis_hash(),
            "EtWTRABZaYq6iMfeYKouRu166VU2xqa1wcaWoxPkrZBG"
        );
        assert_eq!(Network::Devnet.to_string(), "devnet");
        assert_eq!(Network::Mainnet.to_string(), "mainnet");
    }

    #[test]
    fn explorer_url_devnet_has_cluster() {
        assert_eq!(
            Network::Devnet.explorer_tx_url("abc"),
            "https://explorer.solana.com/tx/abc?cluster=devnet"
        );
        assert_eq!(
            Network::Mainnet.explorer_tx_url("abc"),
            "https://explorer.solana.com/tx/abc"
        );
    }

    #[test]
    fn serde_lowercase_and_rpc() {
        assert_eq!(
            serde_json::to_string(&Network::Devnet).unwrap(),
            "\"devnet\""
        );
        assert_eq!(
            Network::Mainnet.default_rpc(),
            "https://api.mainnet-beta.solana.com"
        );
        assert_eq!(
            Network::Devnet.default_rpc(),
            "https://api.devnet.solana.com"
        );
    }
}
