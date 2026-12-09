import { isWalletError, type WalletErrorKind } from "../api";

/** A lock signal: `Locked`, or the last allowed wrong PIN (the backend then locked fully). */
export function isLockedError(e: unknown): boolean {
  return (
    isWalletError(e) && (e.kind === "Locked" || (e.kind === "WrongPin" && (e.remaining ?? 0) === 0))
  );
}

/** Keeps digits only, at most 8 (the PIN fields). */
export const pinDigits = (v: string) => v.replace(/\D/g, "").slice(0, 8);

export function errorKind(e: unknown): WalletErrorKind | null {
  return isWalletError(e) ? e.kind : null;
}

/** A user-facing sentence for any rejection (WalletError or otherwise). */
export function errorMessage(e: unknown): string {
  if (isWalletError(e)) {
    switch (e.kind) {
      case "WrongPassword":
        return "Incorrect password.";
      case "WrongPin": {
        const left = e.remaining ?? 0;
        return left > 0
          ? `Incorrect PIN. ${left} attempt${left === 1 ? "" : "s"} left.`
          : "Too many incorrect PINs. Unlock with your password.";
      }
      case "Locked":
        return "The wallet is locked.";
      case "InvalidPrivateKey":
        return "That doesn't look like a valid Solana private key.";
      case "LooksLikeAddress":
        return "That looks like a wallet address, not a private key.";
      case "RateLimited":
        return "The network is busy. Try again in a moment.";
      case "RpcNetworkMismatch": {
        const label = e.network === "devnet" ? "Devnet" : e.network === "mainnet" ? "Mainnet" : "this network";
        return `This RPC endpoint is not ${label}. Check the RPC URL in Settings.`;
      }
      default:
        return e.message || "Something went wrong.";
    }
  }
  if (e instanceof Error && e.message) return e.message;
  if (typeof e === "string" && e) return e;
  return "Something went wrong.";
}
