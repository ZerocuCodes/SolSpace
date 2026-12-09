import { useId } from "react";
import type { AccountInfo, Direction, Network } from "../../api";
import { TokenIcon } from "../../components/TokenIcon";
import { Button, Checkbox } from "../../components/ui";

export interface FilterState {
  accounts: string[];
  assets: string[];
  direction: Direction | "";
  /** `<input type="date">` values (local days). */
  fromDate: string;
  toDate: string;
  label: string;
  text: string;
  showHidden: boolean;
}

export const EMPTY_FILTER: FilterState = {
  accounts: [],
  assets: [],
  direction: "",
  fromDate: "",
  toDate: "",
  label: "",
  text: "",
  showHidden: false,
};

export interface AssetOption {
  asset: string;
  symbol: string;
}

function toggle(list: string[], v: string): string[] {
  return list.includes(v) ? list.filter((x) => x !== v) : [...list, v];
}

export function LedgerFilters({
  value,
  onChange,
  accounts,
  assets,
  labels,
  network,
}: {
  value: FilterState;
  onChange: (next: FilterState) => void;
  accounts: AccountInfo[];
  assets: AssetOption[];
  labels: string[];
  /** For the assets' emblems. */
  network?: Network;
}) {
  const id = useId();
  const set = <K extends keyof FilterState>(k: K, v: FilterState[K]) => onChange({ ...value, [k]: v });
  const dirty = JSON.stringify(value) !== JSON.stringify(EMPTY_FILTER);

  return (
    <div className="ledger-filters" role="search" aria-label="Ledger filters">
      {accounts.length > 1 && (
        <fieldset className="filter-group">
          <legend className="field-label">Accounts</legend>
          {accounts.map((a) => (
            <Checkbox
              key={a.address}
              label={a.name}
              checked={value.accounts.includes(a.address)}
              onChange={() => set("accounts", toggle(value.accounts, a.address))}
            />
          ))}
        </fieldset>
      )}
      <fieldset className="filter-group">
        <legend className="field-label">Assets</legend>
        {assets.map((a) => (
          <Checkbox
            key={a.asset}
            label={
              <>
                <TokenIcon asset={a.asset} symbol={a.symbol} network={network} />
                {a.symbol}
              </>
            }
            checked={value.assets.includes(a.asset)}
            onChange={() => set("assets", toggle(value.assets, a.asset))}
          />
        ))}
      </fieldset>
      <div className="field">
        <label className="field-label" htmlFor={`${id}-dir`}>
          Direction
        </label>
        <select
          id={`${id}-dir`}
          className="field-input"
          value={value.direction}
          onChange={(e) => set("direction", e.target.value as FilterState["direction"])}
        >
          <option value="">All</option>
          <option value="in">In</option>
          <option value="out">Out</option>
          <option value="internal">Internal</option>
        </select>
      </div>
      <div className="field">
        <label className="field-label" htmlFor={`${id}-from`}>
          From
        </label>
        <input
          id={`${id}-from`}
          type="date"
          className="field-input"
          value={value.fromDate}
          max={value.toDate || undefined}
          onChange={(e) => set("fromDate", e.target.value)}
        />
      </div>
      <div className="field">
        <label className="field-label" htmlFor={`${id}-to`}>
          To
        </label>
        <input
          id={`${id}-to`}
          type="date"
          className="field-input"
          value={value.toDate}
          min={value.fromDate || undefined}
          onChange={(e) => set("toDate", e.target.value)}
        />
      </div>
      <div className="field">
        <label className="field-label" htmlFor={`${id}-label`}>
          Label
        </label>
        <select
          id={`${id}-label`}
          className="field-input"
          value={value.label}
          onChange={(e) => set("label", e.target.value)}
        >
          <option value="">Any</option>
          {labels.map((l) => (
            <option key={l} value={l}>
              {l}
            </option>
          ))}
        </select>
      </div>
      <div className="field filter-search">
        <label className="field-label" htmlFor={`${id}-q`}>
          Search
        </label>
        <input
          id={`${id}-q`}
          type="search"
          className="field-input"
          placeholder="Note, counterparty or signature"
          value={value.text}
          onChange={(e) => set("text", e.target.value)}
        />
      </div>
      <div className="row filter-actions">
        <Checkbox
          label="Show hidden"
          checked={value.showHidden}
          onChange={(e) => set("showHidden", e.target.checked)}
        />
        {dirty && (
          <Button variant="ghost" onClick={() => onChange(EMPTY_FILTER)}>
            Clear filters
          </Button>
        )}
      </div>
    </div>
  );
}
