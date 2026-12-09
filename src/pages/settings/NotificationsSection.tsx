import { useQueryClient } from "@tanstack/react-query";
import { updateSettings, type Settings } from "../../api";
import { Card, Checkbox } from "../../components/ui";
import { errorMessage } from "../../lib/errors";
import { useAction } from "../../lib/useAction";
import { SETTINGS_KEY } from "./shared";

/** Deposit notifications on/off; saved as soon as it is toggled. */
export function NotificationsSection({ enabled }: { enabled: boolean }) {
  const client = useQueryClient();
  const save = useAction(updateSettings);

  const toggle = async (on: boolean) => {
    const res = await save.run({ depositNotifications: on });
    if (res.ok) client.setQueryData<Settings>(SETTINGS_KEY, res.value);
  };

  return (
    <Card title="Notifications" aria-label="Notifications">
      <div className="stack-sm">
        <Checkbox
          label="Show a desktop notification when a deposit arrives"
          checked={enabled}
          disabled={save.busy}
          onChange={(e) => void toggle(e.target.checked)}
        />
        <p className="field-hint">
          Balances are checked about once a minute while SOL Wallet is open, including when it is
          locked or minimized. Notifications show the amount and the account name.
        </p>
        {save.error != null && (
          <p className="field-error" role="alert">
            {errorMessage(save.error)}
          </p>
        )}
      </div>
    </Card>
  );
}
