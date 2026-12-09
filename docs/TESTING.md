# Testing

## Automated

```
cargo fmt --check
cargo clippy --workspace --all-targets
cargo test --workspace
npx vitest run
```

`npm run build` must have run once before `cargo test` (src-tauri embeds `dist/`). CI runs all of these on Windows for every push and pull request.

Devnet integration test (needs a working devnet faucet or a funded devnet key; the public faucet is often rate-limited):

```
SOLWALLET_DEVNET_TESTS=1 cargo test -p wallet-core --test devnet -- --ignored
```

## Manual devnet run (`npm run tauri dev`, network = devnet)

1. Create a wallet (12 words) and pass the quiz.
2. Airdrop 1 SOL. Make account 2. Send 0.1 SOL from account 1 to 2. The ledger shows one merged internal row; filtering to account 2 shows +0.1.
3. Get devnet USDC from Circle's faucet and devnet PYUSD from Paxos's faucet. Receive both.
4. Send PYUSD to a fresh address (ATA cost shown) and USDC to an existing holder (no ATA cost).
5. Export CSV and open it in Excel. Check the columns and signs.
6. Lock, then auto-lock (set 1 min). Unlock with the wrong password, then the right one.
7. Remove and re-import the phrase. Accounts are rediscovered, and the duplicate import is rejected.
8. Kill the app mid-sync, restart, and sync completes with no duplicates.

## Before a release

1. `npm run tauri build`; installers are in `target/release/bundle/` (nsis and msi).
2. Install the NSIS or MSI build on a clean Windows machine and launch it.
3. Mainnet smoke test with a small amount: import a wallet, check balances and history, send to yourself, and do a small swap.
4. Publish SHA-256 checksums of the installers with the release.
