// PIN (or password) dialog for signing

import {
  useEffect,
  useRef,
  useState,
  type FormEvent,
  type MouseEvent,
  type ReactNode,
} from "react";
import { pinDigits } from "../lib/errors";
import { useAppStatus } from "../lib/useAppStatus";
import { Button, Modal } from "./ui";

const PIN_MIN = 4;
const PIN_MAX = 8;
const KEYS = ["1", "2", "3", "4", "5", "6", "7", "8", "9"] as const;

export interface AuthModalProps {
  open: boolean;
  title: string;
  children?: ReactNode;
  confirmLabel?: string;
  tone?: "primary" | "danger";
  busy: boolean;
  error: string | null;
  blocked?: boolean;
  onSubmit: (secret: string) => void;
  onCancel: () => void;
}

export function AuthModal({
  open,
  title,
  children,
  confirmLabel = "Confirm",
  tone = "primary",
  busy,
  error,
  blocked = false,
  onSubmit,
  onCancel,
}: AuthModalProps) {
  const { data: status } = useAppStatus();
  const pin = !!status?.pinSet;
  const [secret, setSecret] = useState("");
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (open) setSecret("");
  }, [open]);
  // refocus after a wrong PIN so they can just retype
  useEffect(() => {
    if (open && !busy) input.current?.focus();
  }, [open, busy, error]);

  let ready = secret.length > 0;
  if (pin) ready = secret.length >= PIN_MIN;
  if (busy || blocked) ready = false;
  const submit = (e?: FormEvent) => {
    e?.preventDefault();
    if (!ready) return;
    const s = secret;
    setSecret("");
    onSubmit(s);
  };
  const press = (digit: string) => setSecret((s) => pinDigits(s + digit));
  const back = () => setSecret((s) => s.slice(0, -1));
  // keypad clicks shouldn't steal focus from the input
  const keep = (e: MouseEvent) => e.preventDefault();

  return (
    <Modal
      open={open}
      title={title}
      onClose={() => {
        if (busy) return;
        setSecret("");
        onCancel();
      }}
    >
      <form className="stack auth-modal" onSubmit={submit}>
        {children}
        <div className="field">
          <label htmlFor="auth-secret" className="field-label">
            {pin ? "PIN" : "Password"}
          </label>
          <input
            ref={input}
            id="auth-secret"
            className={pin ? "field-input pin-input" : "field-input"}
            type="password"
            inputMode={pin ? "numeric" : undefined}
            autoComplete={pin ? "off" : "current-password"}
            maxLength={pin ? PIN_MAX : undefined}
            value={secret}
            disabled={busy}
            aria-invalid={error ? true : undefined}
            aria-describedby="auth-error"
            onChange={(e) => setSecret(pin ? pinDigits(e.target.value) : e.target.value)}
          />
          {pin && (
            <div className="pin-dots" aria-hidden="true">
              {Array.from({ length: Math.max(PIN_MIN, secret.length) }, (_, i) => (
                <span key={i} className={i < secret.length ? "pin-dot filled" : "pin-dot"} />
              ))}
            </div>
          )}
          <p id="auth-error" className="field-error" role="alert">
            {error ?? ""}
          </p>
        </div>
        {pin && (
          <div className="pin-keypad" role="group" aria-label="Keypad">
            {KEYS.map((k) => (
              <button
                key={k}
                type="button"
                className="pin-key"
                tabIndex={-1}
                disabled={busy || secret.length >= PIN_MAX}
                onMouseDown={keep}
                onClick={() => press(k)}
              >
                {k}
              </button>
            ))}
            <button
              type="button"
              className="pin-key pin-key-muted"
              tabIndex={-1}
              disabled={busy || secret.length === 0}
              onMouseDown={keep}
              onClick={back}
              aria-label="Delete"
            >
              ⌫
            </button>
            <button
              type="button"
              className="pin-key"
              tabIndex={-1}
              disabled={busy || secret.length >= PIN_MAX}
              onMouseDown={keep}
              onClick={() => press("0")}
            >
              0
            </button>
            <button
              type="submit"
              className="pin-key pin-key-go"
              tabIndex={-1}
              disabled={!ready}
              onMouseDown={keep}
              aria-label={confirmLabel}
            >
              ↵
            </button>
          </div>
        )}
        <div className="row row-end">
          <Button
            onClick={() => {
              setSecret("");
              onCancel();
            }}
            disabled={busy}
          >
            Cancel
          </Button>
          <Button type="submit" variant={tone} busy={busy} disabled={!ready}>
            {confirmLabel}
          </Button>
        </div>
      </form>
    </Modal>
  );
}
