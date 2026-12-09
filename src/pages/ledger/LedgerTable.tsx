import { useRef, useState, type KeyboardEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  addLabel,
  openExplorer,
  removeLabel,
  setNote,
  type Direction,
  type LedgerRow,
  type LedgerSort,
  type Network,
} from "../../api";
import { TokenIcon } from "../../components/TokenIcon";
import { Button } from "../../components/ui";
import { formatExact, formatUsd } from "../../lib/amount";
import { errorMessage } from "../../lib/errors";
import { useAction } from "../../lib/useAction";
import { displaySymbol, formatBlockTime, priceSourceText, shortAddress } from "./format";

export const LEDGER_PREFIX = ["ledger"] as const;
export const LABELS_KEY = ["labels"] as const;

const DIRECTION_CUE: Record<Direction, string> = {
  in: "↓ In",
  out: "↑ Out",
  internal: "⇄ Internal",
};

function useRefreshLedger() {
  const client = useQueryClient();
  return () =>
    Promise.all([
      client.invalidateQueries({ queryKey: LEDGER_PREFIX }),
      client.invalidateQueries({ queryKey: LABELS_KEY }),
    ]);
}

/** Inline note: Enter or blur saves, Esc cancels. */
function NoteCell({ signature, note }: { signature: string; note: string | null }) {
  const refresh = useRefreshLedger();
  const save = useAction(setNote);
  const [editing, setEditing] = useState(false);
  const [value, setValue] = useState("");
  // Set once the edit is resolved (saved or cancelled) so a later blur does nothing.
  const done = useRef(false);
  const inputRef = useRef<HTMLInputElement>(null);

  const start = () => {
    done.current = false;
    setValue(note ?? "");
    save.reset();
    setEditing(true);
  };
  const cancel = () => {
    done.current = true;
    setEditing(false);
  };
  const commit = async () => {
    if (done.current) return;
    done.current = true;
    const next = value.trim();
    if (next === (note ?? "")) {
      setEditing(false);
      return;
    }
    const res = await save.run(signature, next);
    if (res.ok) {
      setEditing(false);
      await refresh();
    } else {
      done.current = false; // keep the editor open so the user can retry
      // The input was disabled while saving (which can drop focus): give it back.
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  };
  const onKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") {
      e.preventDefault();
      void commit();
    } else if (e.key === "Escape") {
      e.preventDefault();
      cancel();
    }
  };

  if (!editing) {
    return (
      <button
        type="button"
        className={note ? "name-button note-text" : "name-button muted"}
        onClick={start}
        title={note ? "Edit note" : undefined}
      >
        {note || "Add note"}
      </button>
    );
  }
  return (
    <div className="stack-tight">
      <input
        ref={inputRef}
        className="field-input"
        aria-label="Note"
        value={value}
        maxLength={500}
        disabled={save.busy}
        autoFocus
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={onKey}
        onBlur={() => void commit()}
      />
      {save.error != null && (
        <p className="field-error" role="alert">
          {errorMessage(save.error)}
        </p>
      )}
    </div>
  );
}

/** Label chips: × removes, Enter in the field adds. */
function LabelCell({
  signature,
  labels,
  suggestionsId,
}: {
  signature: string;
  labels: string[];
  suggestionsId: string;
}) {
  const refresh = useRefreshLedger();
  const add = useAction(addLabel);
  const remove = useAction(removeLabel);
  const [value, setValue] = useState("");

  const onKey = async (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key !== "Enter") return;
    e.preventDefault();
    const label = value.trim();
    if (!label) return;
    if (labels.includes(label)) {
      setValue("");
      return;
    }
    const res = await add.run(signature, label);
    if (res.ok) {
      setValue("");
      await refresh();
    }
  };
  const onRemove = async (label: string) => {
    const res = await remove.run(signature, label);
    if (res.ok) await refresh();
  };
  const error = add.error ?? remove.error;

  return (
    <div className="stack-tight">
      {labels.length > 0 && (
        <ul className="chip-list" aria-label="Labels">
          {labels.map((l) => (
            <li key={l} className="chip">
              <span>{l}</span>
              <button
                type="button"
                className="chip-remove"
                aria-label={`Remove label ${l}`}
                onClick={() => onRemove(l)}
                disabled={remove.busy}
              >
                ×
              </button>
            </li>
          ))}
        </ul>
      )}
      <input
        className="field-input chip-input"
        aria-label="Add label"
        placeholder="Add label"
        list={suggestionsId}
        value={value}
        maxLength={64}
        disabled={add.busy}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={onKey}
      />
      {error != null && (
        <p className="field-error" role="alert">
          {errorMessage(error)}
        </p>
      )}
    </div>
  );
}

function ExplorerButton({ network, signature }: { network: Network; signature: string }) {
  const open = useAction(openExplorer);
  return (
    <div className="stack-tight">
      <Button
        variant="ghost"
        onClick={() => open.run(network, signature)}
        aria-label={`Open transaction ${shortAddress(signature)} in explorer`}
        title={signature}
      >
        Explorer ↗
      </Button>
      {open.error != null && (
        <p className="field-error" role="alert">
          {errorMessage(open.error)}
        </p>
      )}
    </div>
  );
}

/**
 * Stable React key from row content, never position: new rows prepended by a
 * sync must not remount (and drop) an open note/label editor. Unique because
 * the backend stores one movement per (signature, account, asset), adds the
 * zero SOL fee row only when the payer has no row, and a merge keeps the
 * sender's entry (receiver in `toAccount`).
 */
export function rowKey(r: LedgerRow): string {
  return [r.signature, r.account, r.asset, r.direction, r.toAccount ?? ""].join("|");
}

function signedAmount(r: LedgerRow): string {
  const exact = formatExact(r.amount, r.decimals);
  return r.amount.startsWith("-") || r.amount === "0" ? exact : `+${exact}`;
}

function UsdCell({ row }: { row: LedgerRow }) {
  const text = priceSourceText(row.priceSource);
  if (row.usdValue === null) {
    const label = row.priceSource === "pending" ? "Price pending" : "Price unavailable";
    return (
      <span className="muted text-sm" title={label}>
        {label}
      </span>
    );
  }
  return (
    <span className="num" title={text}>
      {formatUsd(Math.abs(row.usdValue))}
    </span>
  );
}

type SortColumn = "date" | "amount" | "usd";

/** Header button: the first click sorts newest/largest first, the next flips it. */
function SortHeader({
  column,
  label,
  sort,
  onSort,
  className,
}: {
  column: SortColumn;
  label: string;
  sort: LedgerSort;
  onSort: (next: LedgerSort) => void;
  className?: string;
}) {
  const active = sort.startsWith(column);
  const desc = sort.endsWith("Desc");
  const next: LedgerSort = active && desc ? `${column}Asc` : `${column}Desc`;
  const flipping = active && desc;
  const hint =
    column === "date"
      ? flipping
        ? "oldest first"
        : "newest first"
      : flipping
        ? "smallest first"
        : "largest first";
  return (
    <th scope="col" className={className} aria-sort={active ? (desc ? "descending" : "ascending") : "none"}>
      <button
        type="button"
        className={active ? "sort-button sort-active" : "sort-button"}
        onClick={() => onSort(next)}
        title={`Sort ${hint}`}
      >
        {label}
        <span aria-hidden="true" className="sort-arrow">
          {active ? (desc ? "▼" : "▲") : "↕"}
        </span>
      </button>
    </th>
  );
}

export function LedgerTable({
  network,
  rows,
  accountNames,
  labelSuggestions,
  sort = "dateDesc",
  onSort = () => {},
}: {
  /** The network the rows are from (explorer links use it). */
  network: Network;
  rows: LedgerRow[];
  accountNames: Map<string, string>;
  labelSuggestions: string[];
  sort?: LedgerSort;
  onSort?: (next: LedgerSort) => void;
}) {
  const suggestionsId = "ledger-label-suggestions";
  const nameOf = (addr: string) => accountNames.get(addr) ?? shortAddress(addr);

  return (
    <div className="table-wrap surface-chrome surface-flat">
      <datalist id={suggestionsId}>
        {labelSuggestions.map((l) => (
          <option key={l} value={l} />
        ))}
      </datalist>
      <table className="ledger-table">
        <thead>
          <tr>
            <SortHeader column="date" label="Date" sort={sort} onSort={onSort} />
            <th scope="col">Account</th>
            <th scope="col">Asset</th>
            <SortHeader column="amount" label="Amount" sort={sort} onSort={onSort} className="num" />
            <SortHeader column="usd" label="USD" sort={sort} onSort={onSort} className="num" />
            <th scope="col">Note</th>
            <th scope="col">Labels</th>
            <th scope="col">
              <span className="visually-hidden">Explorer</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr
              key={rowKey(r)}
              className={r.success ? undefined : "row-failed"}
            >
              <td>
                <div className="stack-tight">
                  <span className="nowrap">{formatBlockTime(r.blockTime)}</span>
                  <div className="row-tags">
                    {!r.success && <span className="tag tag-danger">Failed</span>}
                    {r.kind === "spam" && <span className="tag tag-warn">Possible spam</span>}
                  </div>
                </div>
              </td>
              <td>
                {r.toAccount ? `${r.accountName} → ${nameOf(r.toAccount)}` : r.accountName}
                {r.counterparty && !r.toAccount && (
                  <div className="mono muted text-xs" title={r.counterparty}>
                    {r.direction === "in" ? "from " : "to "}
                    {shortAddress(r.counterparty)}
                  </div>
                )}
              </td>
              <td title={r.symbol.startsWith("UNVERIFIED:") ? r.asset : undefined}>
                <TokenIcon asset={r.asset} symbol={r.symbol} network={network} />
                {displaySymbol(r.symbol)}
              </td>
              <td className={`num amount-${r.direction}`}>
                <div className="stack-tight amount-cell">
                  <span className="num">{signedAmount(r)}</span>
                  <span className="text-xs direction-cue">{DIRECTION_CUE[r.direction]}</span>
                </div>
              </td>
              <td className="num">
                <UsdCell row={r} />
              </td>
              <td>
                <NoteCell signature={r.signature} note={r.note} />
              </td>
              <td>
                <LabelCell signature={r.signature} labels={r.labels} suggestionsId={suggestionsId} />
              </td>
              <td>
                <ExplorerButton network={network} signature={r.signature} />
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
