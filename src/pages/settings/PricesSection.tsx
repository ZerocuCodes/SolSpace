import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { choosePriceFile, importPriceFile, setCoingeckoKey, type Settings } from "../../api";
import { Banner, Button, Card, Checkbox, TextField } from "../../components/ui";
import { errorMessage } from "../../lib/errors";
import { PORTFOLIO_PREFIX } from "../../lib/queryClient";
import { useAction } from "../../lib/useAction";
import { LEDGER_PREFIX } from "../ledger/LedgerTable";
import { SETTINGS_KEY } from "./shared";

/** CoinGecko key (write-only: the backend never returns it) and price-file import. */
export function PricesSection({ settings }: { settings: Settings }) {
  const client = useQueryClient();
  const saveKey = useAction(setCoingeckoKey);
  const importer = useAction(async () => {
    const picked = await choosePriceFile();
    const path = Array.isArray(picked) ? picked[0] : picked;
    if (!path) return null;
    return importPriceFile(path);
  });
  const [key, setKey] = useState("");
  const [pro, setPro] = useState(settings.coingeckoPro);
  const [imported, setImported] = useState<number | null>(null);

  const refreshPrices = () =>
    Promise.all([
      client.invalidateQueries({ queryKey: SETTINGS_KEY }),
      client.invalidateQueries({ queryKey: PORTFOLIO_PREFIX }),
      client.invalidateQueries({ queryKey: LEDGER_PREFIX }),
    ]);

  const onSave = async (e: FormEvent) => {
    e.preventDefault();
    const k = key.trim();
    if (!k) return;
    const res = await saveKey.run(k, pro);
    setKey(""); // never keep the key around longer than needed
    if (res.ok) await refreshPrices();
  };
  const onRemove = async () => {
    const res = await saveKey.run(null, false);
    if (res.ok) {
      setPro(false);
      await refreshPrices();
    }
  };
  const onImport = async () => {
    setImported(null);
    const res = await importer.run();
    if (res.ok && res.value !== null) {
      setImported(res.value);
      await refreshPrices();
    }
  };

  return (
    <Card title="Prices" aria-label="Prices">
      <div className="stack">
        <form className="stack-sm" onSubmit={onSave}>
          {settings.coingeckoKey && (
            <div className="row">
              <span className="tag tag-success">Key saved</span>
              {settings.coingeckoPro && <span className="muted text-sm">Pro plan</span>}
              <Button variant="ghost" onClick={onRemove} busy={saveKey.busy}>
                Remove key
              </Button>
            </div>
          )}
          <TextField
            label="CoinGecko API key"
            type="password"
            autoComplete="off"
            spellCheck={false}
            value={key}
            placeholder={settings.coingeckoKey ? "Enter a new key to replace it" : ""}
            hint="Optional. Without a key, the free public API is used and may be rate-limited."
            error={saveKey.error ? errorMessage(saveKey.error) : null}
            onChange={(e) => setKey(e.target.value)}
          />
          <Checkbox label="Pro plan key" checked={pro} onChange={(e) => setPro(e.target.checked)} />
          <div className="row">
            <Button type="submit" variant="primary" disabled={!key.trim()} busy={saveKey.busy}>
              Save key
            </Button>
          </div>
        </form>

        <div className="stack-sm">
          <p className="muted text-sm">
            Import daily SOL prices from a CSV file with <span className="mono">date,usd_price</span>{" "}
            rows.
          </p>
          <div className="row">
            <Button onClick={onImport} busy={importer.busy}>
              Import price file
            </Button>
          </div>
          {imported !== null && (
            <Banner tone="success" alert={false}>
              Imported {imported} price{imported === 1 ? "" : "s"}.
            </Banner>
          )}
          {importer.error != null && (
            <Banner tone="danger" title="Import failed.">
              {errorMessage(importer.error)}
            </Banner>
          )}
        </div>
      </div>
    </Card>
  );
}
