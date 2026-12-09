import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { testRpc, updateSettings, type Network, type Settings, type SettingsPatch } from "../../api";
import { Banner, Button, Card, TextField } from "../../components/ui";
import { errorMessage } from "../../lib/errors";
import { PORTFOLIO_PREFIX } from "../../lib/queryClient";
import { useAction } from "../../lib/useAction";
import { isValidRpcUrl, maskRpcUrl } from "./mask";
import { SETTINGS_KEY } from "./shared";

const LABEL: Record<Network, string> = { mainnet: "Mainnet", devnet: "Devnet" };

function RpcRow({ network, url }: { network: Network; url: string }) {
  const client = useQueryClient();
  const save = useAction(updateSettings);
  const [editing, setEditing] = useState(false);
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const tester = useAction(testRpc);
  const [latency, setLatency] = useState<number | null>(null);

  const clearTest = () => {
    setLatency(null);
    tester.reset();
  };

  /** Tests the URL being edited, or the saved one. Saves nothing. */
  const runTest = async () => {
    clearTest();
    const target = editing ? value.trim() || url : url;
    if (editing && !isValidRpcUrl(target)) {
      setError("Use an https:// URL.");
      return;
    }
    const res = await tester.run(network, target);
    if (res.ok) setLatency(res.value);
  };

  const testButton = (
    <Button onClick={runTest} busy={tester.busy} aria-label={`Test ${network} RPC URL`}>
      Test
    </Button>
  );
  const testResult = (
    <>
      {latency !== null && (
        <span className="tag tag-success" aria-live="polite">
          Connected ({latency} ms)
        </span>
      )}
      {tester.error != null && (
        <p className="field-error" role="alert">
          Connection failed: {errorMessage(tester.error)}
        </p>
      )}
    </>
  );

  const start = () => {
    setValue(url);
    setError(null);
    save.reset();
    clearTest();
    setEditing(true);
  };
  const stop = () => {
    clearTest();
    setEditing(false);
    setValue(""); // do not keep the unmasked URL around
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const next = value.trim();
    if (next && !isValidRpcUrl(next)) {
      setError("Use an https:// URL.");
      return;
    }
    const patch: SettingsPatch = network === "mainnet" ? { rpcMainnet: next } : { rpcDevnet: next };
    const res = await save.run(patch);
    if (res.ok) {
      client.setQueryData<Settings>(SETTINGS_KEY, res.value);
      stop();
      await client.invalidateQueries({ queryKey: PORTFOLIO_PREFIX });
    }
  };

  if (!editing) {
    return (
      <div className="stack-tight">
        <div className="row row-between">
          <div className="stack-tight">
            <span className="field-label">{LABEL[network]}</span>
            <span className="mono text-sm break-all">{maskRpcUrl(url)}</span>
          </div>
          <div className="row">
            {testButton}
            <Button onClick={start} aria-label={`Edit ${network} RPC URL`}>
              Edit
            </Button>
          </div>
        </div>
        {testResult}
      </div>
    );
  }
  return (
    <form className="stack-sm" onSubmit={submit} noValidate>
      <TextField
        label={`${LABEL[network]} RPC URL`}
        type="url"
        value={value}
        autoComplete="off"
        spellCheck={false}
        hint="Must start with https:// (http:// only for localhost). Leave empty to use the default."
        error={error ?? (save.error ? errorMessage(save.error) : null)}
        onChange={(e) => {
          setValue(e.target.value);
          setError(null);
          clearTest();
        }}
        autoFocus
      />
      <div className="row">
        <Button type="submit" variant="primary" busy={save.busy}>
          Save
        </Button>
        {testButton}
        <Button onClick={stop} disabled={save.busy}>
          Cancel
        </Button>
      </div>
      {testResult}
    </form>
  );
}

export function RpcSection({ settings }: { settings: Settings }) {
  return (
    <Card title="RPC endpoints" aria-label="RPC endpoints">
      <div className="stack">
        <RpcRow network="mainnet" url={settings.rpcMainnet} />
        <RpcRow network="devnet" url={settings.rpcDevnet} />
        <Banner tone="info" alert={false}>
          Provider URLs often contain an API key, so only the host is shown.
        </Banner>
      </div>
    </Card>
  );
}
