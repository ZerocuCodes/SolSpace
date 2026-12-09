// The "back up your recovery phrase" reminder, keyed `backup_reminder:<wallet_id>`.
//
// The backend has no generic key/value setting command, so the flag lives in
// the webview's localStorage. It holds no secret: only the fact that a
// wallet's phrase backup was skipped. The dashboard reads it to show
// its banner; completing a backup later clears it.

const key = (walletId: string) => `backup_reminder:${walletId}`;

function store(): Storage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

export function setBackupReminder(walletId: string) {
  store()?.setItem(key(walletId), "1");
}

export function clearBackupReminder(walletId: string) {
  store()?.removeItem(key(walletId));
}

export function hasBackupReminder(walletId: string): boolean {
  return store()?.getItem(key(walletId)) === "1";
}
