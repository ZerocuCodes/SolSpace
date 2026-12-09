import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { removePin, setPin } from "../../api";
import { Button, Card, TextField } from "../../components/ui";
import { errorKind, errorMessage, pinDigits } from "../../lib/errors";
import { STATUS_KEY } from "../../lib/queryClient";
import { useAction } from "../../lib/useAction";

/**
 * Set, change or remove the PIN. With a PIN, locking (and the auto-lock)
 * can be undone with the PIN, and sends ask for the PIN. The password is
 * still needed when the app starts and after 5 wrong PINs.
 */
export function PinSection({ pinSet }: { pinSet: boolean }) {
  const client = useQueryClient();
  const save = useAction(setPin);
  const remove = useAction(removePin);
  const [mode, setMode] = useState<"idle" | "set" | "remove">("idle");
  const [password, setPassword] = useState("");
  const [pin, setPinValue] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<{ field: "pin" | "confirm"; text: string } | null>(null);
  const [done, setDone] = useState<string | null>(null);

  const reset = () => {
    setPassword("");
    setPinValue("");
    setConfirm("");
    setError(null);
    save.reset();
    remove.reset();
  };

  const finish = async (message: string) => {
    reset();
    setMode("idle");
    setDone(message);
    await client.invalidateQueries({ queryKey: STATUS_KEY });
  };

  const submitSet = async (e: FormEvent) => {
    e.preventDefault();
    setDone(null);
    if (pin.length < 4) {
      setError({ field: "pin", text: "Use 4 to 8 digits." });
      return;
    }
    if (pin !== confirm) {
      setError({ field: "confirm", text: "The PINs don't match." });
      return;
    }
    setError(null);
    const res = await save.run(password, pin);
    setPassword("");
    if (res.ok) await finish(pinSet ? "PIN changed." : "PIN set.");
  };

  const submitRemove = async (e: FormEvent) => {
    e.preventDefault();
    setDone(null);
    const res = await remove.run(password);
    setPassword("");
    if (res.ok) await finish("PIN removed.");
  };

  const failure = mode === "set" ? save.error : remove.error;
  const wrongPassword = errorKind(failure) === "WrongPassword";

  const passwordField = (
    <TextField
      label="Password"
      type="password"
      autoComplete="current-password"
      value={password}
      error={wrongPassword ? errorMessage(failure) : null}
      onChange={(e) => setPassword(e.target.value)}
    />
  );

  return (
    <Card title="PIN" aria-label="PIN">
      <div className="stack-sm">
        <p className="text-sm muted">
          {pinSet
            ? "A PIN is set. Use it to unlock after the wallet locks and to confirm sends. Starting the app, revealing secrets and other security changes still need your password."
            : "Set a 4–8 digit PIN to unlock after the wallet locks and to confirm sends. Starting the app still needs your password."}
        </p>
        {mode === "idle" && (
          <div className="row">
            <Button
              variant="primary"
              onClick={() => {
                reset();
                setDone(null);
                setMode("set");
              }}
            >
              {pinSet ? "Change PIN" : "Set PIN"}
            </Button>
            {pinSet && (
              <Button
                variant="danger"
                onClick={() => {
                  reset();
                  setDone(null);
                  setMode("remove");
                }}
              >
                Remove PIN
              </Button>
            )}
            {done && (
              <span className="muted text-sm" aria-live="polite">
                {done}
              </span>
            )}
          </div>
        )}
        {mode === "set" && (
          <form className="stack-sm" onSubmit={submitSet} noValidate>
            {passwordField}
            <TextField
              label={pinSet ? "New PIN" : "PIN"}
              type="password"
              inputMode="numeric"
              autoComplete="off"
              maxLength={8}
              value={pin}
              hint="4 to 8 digits. Avoid easy ones like 1234 or your birthday."
              error={error?.field === "pin" ? error.text : !wrongPassword && failure ? errorMessage(failure) : null}
              onChange={(e) => {
                setPinValue(pinDigits(e.target.value));
                setError(null);
              }}
            />
            <TextField
              label="Confirm PIN"
              type="password"
              inputMode="numeric"
              autoComplete="off"
              maxLength={8}
              value={confirm}
              error={error?.field === "confirm" ? error.text : null}
              onChange={(e) => {
                setConfirm(pinDigits(e.target.value));
                setError(null);
              }}
            />
            <div className="row">
              <Button type="submit" variant="primary" busy={save.busy} disabled={!password}>
                Save PIN
              </Button>
              <Button onClick={() => (reset(), setMode("idle"))} disabled={save.busy}>
                Cancel
              </Button>
            </div>
          </form>
        )}
        {mode === "remove" && (
          <form className="stack-sm" onSubmit={submitRemove} noValidate>
            {passwordField}
            {!wrongPassword && remove.error != null && (
              <p className="field-error" role="alert">
                {errorMessage(remove.error)}
              </p>
            )}
            <div className="row">
              <Button type="submit" variant="danger" busy={remove.busy} disabled={!password}>
                Remove PIN
              </Button>
              <Button onClick={() => (reset(), setMode("idle"))} disabled={remove.busy}>
                Cancel
              </Button>
            </div>
          </form>
        )}
      </div>
    </Card>
  );
}
