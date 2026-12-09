# Security

SOL Wallet holds private keys and signs transactions, so security reports are taken seriously.

## Reporting a vulnerability

Please **do not open a public issue** for a vulnerability.

Report it privately through GitHub: the repository's **Security** tab → **Report a vulnerability** (private vulnerability reporting). Include:

- the version (Settings or `package.json`) and Windows version
- what an attacker can do, and what they need first (local access, a malicious RPC endpoint, a crafted transaction, ...)
- steps or a proof of concept

You should get a first reply within a week. Fixes are released as a new version, and the advisory is published once users have had time to update.

## Supported versions

Only the latest release gets security fixes.

## Scope

In scope:

- key and recovery phrase handling, the encrypted vault, PIN and auto-lock
- transaction building and signing (sends and swaps)
- the Tauri command surface and the webview (CSP, capabilities)
- anything that sends wallet data somewhere the README does not say it goes

Out of scope:

- an attacker who already runs code as your Windows user (they can read memory and log keystrokes)
- third-party services: Solana RPC providers, CoinGecko, Jupiter
- unsigned installers triggering SmartScreen

## Disclaimer

This software has not had an independent security audit. It is provided "as is", without warranty of any kind (see the license files). You are responsible for your funds and your backups.
