# SOL Wallet

Made by **Zerocu** · [GitHub](https://github.com/ZerocuCodes) · [zend.direct](https://zend.direct/)

A self-custody Solana desktop wallet for Windows built with Tauri 2 and React. It supports SOL, USDC, USDT and PYUSD, multiple accounts from one recovery phrase, wallets imported from a single private key, token swaps (mainnet, via Jupiter), a local ledger with CSV export, and devnet or mainnet.

> **Unaudited software.** This wallet has not had an independent security audit. Use it at your own risk and start with small amounts.

## Build and run

```
npm install
npm run tauri dev      # development
npm run tauri build    # installers; output is in the workspace root at target/release/bundle/ (nsis and msi)
```

Requires Node.js and the Rust toolchain. The app uses the system (evergreen) WebView2 runtime, which ships with Windows 11; if it is missing, the installer's bootstrapper downloads it. Installers are unsigned.

Checks: `cargo fmt --check`, `cargo clippy --workspace --all-targets`, `cargo test --workspace`, `npx vitest run`.

## Importing a wallet

Dashboard → Add wallet → Import an existing wallet (or the first-run setup) accepts:

- **Recovery phrase**: 12 or 24 BIP39 English words. Accounts are discovered on mainnet (standard and legacy derivation paths).
- **Private key**: one account, no derivation or discovery. Accepted forms:
  - base58 of the 64-byte keypair (secret and public key), as exported by Phantom or Solflare ("Export private key");
  - the contents of a Solana CLI keypair file (`id.json`): a JSON array of 64 numbers, e.g. `[12, 34, …]`.

  The public half must match the secret half, otherwise the key is refused. A bare 32-byte base58 value is refused: it cannot be told apart from an address. A key whose address is already in the app (for example the first account of an imported phrase) is refused. The key is stored canonically (base58) in the same encrypted vault; Settings → Wallets → Reveal private key shows it (password re-checked). Key wallets have no "New account" or "Scan for accounts".

## Where data is stored

`%APPDATA%\com.solwallet.app\`

- `vault.bin` - the encrypted vault
- `vault.lock` - held while the app runs, so only one copy uses the data folder
- `app.sqlite` - app settings and metadata
- `ledger-mainnet.sqlite`, `ledger-devnet.sqlite` - the transaction ledger of each network (all wallets)

## Security model

- Keys live only in the Rust core. The recovery phrase (or an imported private key) reaches the UI only when you explicitly reveal it in Settings (password re-checked) and during wallet creation/backup.
- The vault is encrypted with a password-derived key (Argon2id) and XChaCha20-Poly1305.
- The wallet auto-locks after a configurable idle time (keyboard or mouse input in the window counts as activity; background refreshes do not) and zeroes key material held in the Rust core on lock.
- Each RPC endpoint is checked to be the network it is configured for (its genesis hash) before balances, history, sends or airdrops use it; a mainnet URL in the devnet field (or the reverse) is refused. A local test validator therefore cannot be used as the devnet endpoint.
- The CoinGecko API key and any provider key embedded in a custom RPC URL are stored unencrypted in `app.sqlite` (they are not wallet secrets, but treat that file accordingly). The UI shows only the RPC host.
- No telemetry or analytics.
- The only hosts contacted are the configured Solana RPC endpoint, CoinGecko (prices) and, when you use the Swap page, Jupiter (`lite-api.jup.ag`: quotes and swap transactions; your address and the swap amount are sent to it). explorer.solana.com links open in your browser only when you click them.
- The recovery phrase (or, for an imported key wallet, the private key) is the only backup. If you lose it and your password, funds are unrecoverable.

## Before using with real funds

- Write the recovery phrase on paper and store it safely. Do not keep it only on a computer.
- Test with a small amount first (receive, then send a little to yourself).
- Verify the PYUSD (and other token) mint addresses in `crates/wallet-core/src/tokens.rs` against Paxos's official documentation.

## Security

See [SECURITY.md](SECURITY.md) to report a vulnerability.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
