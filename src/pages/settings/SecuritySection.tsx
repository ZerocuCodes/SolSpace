import { useState, type FormEvent } from "react";
import { changePassword } from "../../api";
import { Button, Card, TextField } from "../../components/ui";
import { errorKind, errorMessage } from "../../lib/errors";
import { useAction } from "../../lib/useAction";

const MIN_PASSWORD = 8;

export function SecuritySection() {
  const change = useAction(changePassword);
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<{ field: "next" | "confirm"; text: string } | null>(null);
  const [done, setDone] = useState(false);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setDone(false);
    if (next.length < MIN_PASSWORD) {
      setError({ field: "next", text: `Use at least ${MIN_PASSWORD} characters.` });
      return;
    }
    if (next !== confirm) {
      setError({ field: "confirm", text: "The passwords don't match." });
      return;
    }
    setError(null);
    const res = await change.run(current, next);
    // Never leave passwords in the form, whatever the outcome.
    setCurrent("");
    setNext("");
    setConfirm("");
    if (res.ok) setDone(true);
  };

  const backendError = change.error ? errorMessage(change.error) : null;
  const wrongOld = errorKind(change.error) === "WrongPassword";

  return (
    <Card title="Security" aria-label="Security">
      <form className="stack-sm" onSubmit={submit} noValidate>
        <TextField
          label="Current password"
          type="password"
          autoComplete="current-password"
          value={current}
          error={wrongOld ? backendError : null}
          onChange={(e) => {
            setCurrent(e.target.value);
            setDone(false);
          }}
        />
        <TextField
          label="New password"
          type="password"
          autoComplete="new-password"
          value={next}
          hint={`At least ${MIN_PASSWORD} characters.`}
          error={error?.field === "next" ? error.text : !wrongOld ? backendError : null}
          onChange={(e) => {
            setNext(e.target.value);
            setError(null);
            setDone(false);
          }}
        />
        <TextField
          label="Confirm new password"
          type="password"
          autoComplete="new-password"
          value={confirm}
          error={error?.field === "confirm" ? error.text : null}
          onChange={(e) => {
            setConfirm(e.target.value);
            setError(null);
            setDone(false);
          }}
        />
        <div className="row">
          <Button
            type="submit"
            variant="primary"
            busy={change.busy}
            disabled={!current || !next || !confirm}
          >
            Change password
          </Button>
          {done && (
            <span className="muted text-sm" aria-live="polite">
              Password changed.
            </span>
          )}
        </div>
      </form>
    </Card>
  );
}
