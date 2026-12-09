import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { updateSettings, type Settings } from "../../api";
import { Button, Card, TextField } from "../../components/ui";
import { errorMessage } from "../../lib/errors";
import { useAction } from "../../lib/useAction";
import { SETTINGS_KEY } from "./shared";

export function AutoLockSection({ minutes }: { minutes: number }) {
  const client = useQueryClient();
  const save = useAction(updateSettings);
  const [value, setValue] = useState(String(minutes));
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setSaved(false);
    const n = Number(value);
    if (!/^\d+$/.test(value.trim()) || n < 1 || n > 120) {
      setError("Enter a number from 1 to 120.");
      return;
    }
    const res = await save.run({ autoLockMinutes: n });
    if (res.ok) {
      client.setQueryData<Settings>(SETTINGS_KEY, res.value);
      setSaved(true);
    }
  };

  return (
    <Card title="Auto-lock" aria-label="Auto-lock">
      <form className="stack-sm" onSubmit={submit} noValidate>
        <TextField
          label="Lock after (minutes)"
          type="number"
          inputMode="numeric"
          min={1}
          max={120}
          value={value}
          hint="The wallet locks after this many minutes without activity (1–120)."
          error={error ?? (save.error ? errorMessage(save.error) : null)}
          onChange={(e) => {
            setValue(e.target.value);
            setError(null);
            setSaved(false);
          }}
        />
        <div className="row">
          <Button type="submit" variant="primary" busy={save.busy}>
            Save
          </Button>
          {saved && (
            <span className="muted text-sm" aria-live="polite">
              Saved.
            </span>
          )}
        </div>
      </form>
    </Card>
  );
}
