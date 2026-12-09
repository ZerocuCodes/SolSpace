use crate::network::Network;
use solana_pubkey::Pubkey;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenProgram {
    Classic,
    Token2022,
}

impl TokenProgram {
    pub fn program_id(&self) -> Pubkey {
        match self {
            TokenProgram::Classic => {
                Pubkey::from_str_const("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA")
            }
            TokenProgram::Token2022 => {
                Pubkey::from_str_const("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenInfo {
    pub symbol: &'static str,
    pub mint: &'static str,
    pub program: TokenProgram,
    pub decimals: u8,
}

// Mints verified 2026-11-17:
// - USDC (mainnet + devnet): Circle, developers.circle.com/stablecoins/usdc-contract-addresses
// - USDT (mainnet): Tether, tether.to/en/supported-protocols
// - PYUSD (mainnet + devnet): Solana Foundation page solana.com/pyusd (Paxos docs returned 403;
//   matches brief and secondary sources)
static MAINNET: [TokenInfo; 3] = [
    TokenInfo {
        symbol: "USDC",
        mint: "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
        program: TokenProgram::Classic,
        decimals: 6,
    },
    TokenInfo {
        symbol: "USDT",
        mint: "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB",
        program: TokenProgram::Classic,
        decimals: 6,
    },
    TokenInfo {
        symbol: "PYUSD",
        mint: "2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo",
        program: TokenProgram::Token2022,
        decimals: 6,
    },
];

static DEVNET: [TokenInfo; 2] = [
    TokenInfo {
        symbol: "USDC",
        mint: "4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU",
        program: TokenProgram::Classic,
        decimals: 6,
    },
    TokenInfo {
        symbol: "PYUSD",
        mint: "CXk2AMBfi3TwaEL2468s6zP8xq9NxTXjp9gjMgzeUynM",
        program: TokenProgram::Token2022,
        decimals: 6,
    },
];

pub fn registry(network: Network) -> &'static [TokenInfo] {
    match network {
        Network::Mainnet => &MAINNET,
        Network::Devnet => &DEVNET,
    }
}

/// Lookup by mint address only; symbols never match.
pub fn lookup(network: Network, mint: &str) -> Option<&'static TokenInfo> {
    registry(network).iter().find(|t| t.mint == mint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mainnet_has_three_tokens() {
        assert_eq!(registry(Network::Mainnet).len(), 3);
    }

    #[test]
    fn devnet_has_no_usdt() {
        assert!(registry(Network::Devnet).iter().all(|t| t.symbol != "USDT"));
        assert_eq!(registry(Network::Devnet).len(), 2);
    }

    #[test]
    fn pyusd_is_token2022() {
        for n in [Network::Mainnet, Network::Devnet] {
            let t = registry(n).iter().find(|t| t.symbol == "PYUSD").unwrap();
            assert_eq!(t.program, TokenProgram::Token2022);
            assert_eq!(
                t.program.program_id().to_string(),
                "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb"
            );
        }
        assert_eq!(
            TokenProgram::Classic.program_id().to_string(),
            "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA"
        );
    }

    #[test]
    fn lookup_by_mint_only() {
        assert!(lookup(Network::Mainnet, "USDC").is_none());
        let t = lookup(
            Network::Mainnet,
            "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
        )
        .unwrap();
        assert_eq!(t.symbol, "USDC");
        assert!(lookup(
            Network::Devnet,
            "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB"
        )
        .is_none());
    }

    #[test]
    fn all_mints_are_valid_pubkeys() {
        for n in [Network::Mainnet, Network::Devnet] {
            for t in registry(n) {
                assert!(t.mint.parse::<Pubkey>().is_ok(), "{}", t.symbol);
            }
        }
    }
}
