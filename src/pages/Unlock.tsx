import { useState, type FormEvent } from "react";
import { Navigate } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { appStatus, listWallets, unlock, unlockWithPin } from "../api";
import { Button, Card, TextField } from "../components/ui";
import { errorKind, errorMessage, isLockedError, pinDigits } from "../lib/errors";
import { markLocked, markUnlocked } from "../lib/queryClient";
import { useAction } from "../lib/useAction";
import { useAppStatus } from "../lib/useAppStatus";
import { AppLogo } from "../components/AppLogo";

/**
 * Unlock screen. A PIN lock (PIN set, locked after the password was entered
 * in this run of the app) offers the PIN, with the password as a fallback;
 * otherwise (first start, or too many wrong PINs) only the password.
 */
export function Unlock() {
  const client = useQueryClient();
  const status = useAppStatus();
  const [password, setPassword] = useState("");
  const [pin, setPin] = useState("");
  const [usePassword, setUsePassword] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [dest, setDest] = useState<string | null>(null);
  // True between a successful unlock and knowing where to go next.
  const [routing, setRouting] = useState(false);
  const action = useAction(unlock);
  const pinAction = useAction(unlockWithPin);

  // The cached status may predate the lock: ask the backend whether the PIN
  // can unlock (a separate query, so the route gate's status is untouched).
  const mode = useQuery({ queryKey: ["unlockMode"], queryFn: appStatus, gcTime: 0 });
  const pinLocked = !!(mode.data ?? status.data)?.pinLocked;

  if (status.data?.unlocked && !routing) return <Navigate to={dest ?? "/dashboard"} replace />;

  const pinMode = pinLocked && !usePassword;

  const enter = async () => {
    // The backend is unlocked now; reflect that before anything else can fail.
    markUnlocked(client);
    let next = "/dashboard";
    try {
      // No wallet yet (setup was interrupted after the password step): resume onboarding.
      if ((await listWallets()).length === 0) next = "/onboarding";
    } catch (err) {
      // Non-blocking: enter the app anyway; its own queries surface errors.
      if (isLockedError(err)) markLocked(client);
    }
    setDest(next);
    setRouting(false);
  };

  const submitPassword = async (e: FormEvent) => {
    e.preventDefault();
    if (!password || action.busy || routing) return;
    setRouting(true);
    const res = await action.run(password);
    if (!res.ok) {
      setRouting(false);
      return;
    }
    setPassword("");
    setNotice(null);
    await enter();
  };

  const submitPin = async (e: FormEvent) => {
    e.preventDefault();
    if (pin.length < 4 || pinAction.busy || routing) return;
    setRouting(true);
    const entered = pin;
    setPin("");
    const res = await pinAction.run(entered);
    if (!res.ok) {
      setRouting(false);
      // Out of attempts, or the PIN lock is gone: the password is needed now.
      if (errorKind(res.error) === "WrongPin" && !isLockedError(res.error)) return;
      setNotice(
        errorKind(res.error) === "WrongPin"
          ? errorMessage(res.error)
          : "Enter your password to unlock.",
      );
      setUsePassword(true);
      void mode.refetch();
      return;
    }
    await enter();
  };

  return (
    <div className="center-screen">
      <div className="center-panel narrow">
        <div className="app-hero">
          <AppLogo size={80} />
          <p className="app-mark">SOL Wallet</p>
        </div>
        <Card>
          {pinMode ? (
            <form className="stack" onSubmit={submitPin}>
              <div className="stack-tight">
                <h1>Welcome back</h1>
                <p className="muted">Enter your PIN to unlock your wallet.</p>
              </div>
              <TextField
                label="PIN"
                type="password"
                inputMode="numeric"
                autoComplete="off"
                maxLength={8}
                autoFocus
                className="pin-input"
                value={pin}
                onChange={(e) => {
                  setPin(pinDigits(e.target.value));
                  pinAction.reset();
                }}
                error={pinAction.error ? errorMessage(pinAction.error) : null}
              />
              <Button
                type="submit"
                variant="primary"
                block
                busy={pinAction.busy || routing}
                disabled={pin.length < 4}
              >
                Unlock
              </Button>
              <Button variant="ghost" onClick={() => setUsePassword(true)}>
                Use password instead
              </Button>
            </form>
          ) : (
            <form className="stack" onSubmit={submitPassword}>
              <div className="stack-tight">
                <h1>Welcome back</h1>
                <p className="muted">{notice ?? "Enter your password to unlock your wallet."}</p>
              </div>
              <TextField
                label="Password"
                type="password"
                autoComplete="current-password"
                autoFocus
                value={password}
                onChange={(e) => {
                  setPassword(e.target.value);
                  action.reset();
                }}
                error={action.error ? errorMessage(action.error) : null}
              />
              <Button type="submit" variant="primary" block busy={action.busy || routing} disabled={!password}>
                Unlock
              </Button>
              {pinLocked && (
                <Button
                  variant="ghost"
                  onClick={() => {
                    setUsePassword(false);
                    setNotice(null);
                  }}
                >
                  Use PIN instead
                </Button>
              )}
            </form>
          )}
        </Card>
      </div>
    </div>
  );
}
