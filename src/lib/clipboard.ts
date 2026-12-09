/**
 * Clipboard writes for the app, with an auto-clear for secrets.
 *
 * A secret (a revealed private key) is overwritten with "" after
 * `SECRET_CLEAR_MS`, unless the app copied something else since. The clear
 * cannot check what the clipboard holds: reading it needs a clipboard-read
 * permission the webview would prompt for, so the app only tracks its own
 * last copy. If the user copied something else outside the app in the
 * meantime, that is overwritten too (an empty clipboard, never a leak).
 *
 * The timer is module-level on purpose: hiding the key or leaving the page
 * must not cancel the clear.
 */

export const SECRET_CLEAR_MS = 60_000;

let lastCopied: string | null = null;
let clearTimer: ReturnType<typeof setTimeout> | undefined;

export async function copyText(text: string, { secret = false }: { secret?: boolean } = {}) {
  await navigator.clipboard.writeText(text);
  lastCopied = text;
  if (!secret) return;
  clearTimeout(clearTimer);
  clearTimer = setTimeout(() => {
    clearTimer = undefined;
    if (lastCopied !== text) return;
    lastCopied = null;
    navigator.clipboard.writeText("").catch(() => {});
  }, SECRET_CLEAR_MS);
}
