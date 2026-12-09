import { useId, type ReactNode } from "react";
import type { Network } from "../api";
import { TokenIcon } from "./TokenIcon";
import { Button } from "./ui";

export interface AmountInputProps {
  /** Decimal text as typed (ignored while `max`). */
  value: string;
  max: boolean;
  onChange: (value: string) => void;
  onMaxChange: (max: boolean) => void;
  symbol?: string;
  /** "SOL" or the mint, for the token's emblem beside `symbol`. */
  asset?: string;
  network?: Network;
  /** Optional hint under the field (e.g. available balance). */
  hint?: ReactNode;
  error?: string | null;
  disabled?: boolean;
  label?: string;
  /**
   * Offers a [symbol | USD] switch when set: `usd` true means the typed
   * value is US dollars.
   */
  usdMode?: { usd: boolean; onChange: (usd: boolean) => void };
}

const DECIMAL = /^\d*\.?\d*$/;

/**
 * Client-side sanity check only: the backend's `parse_amount` is
 * authoritative (decimals, balance, dust). Returns an error sentence or null.
 */
export function checkAmount(value: string, max: boolean): string | null {
  if (max) return null;
  const v = value.trim();
  if (!v) return "Enter an amount.";
  if (!DECIMAL.test(v) || !/\d/.test(v)) return "Enter an amount like 1.5.";
  if (/^0*\.?0*$/.test(v)) return "Enter an amount greater than zero.";
  return null;
}

/**
 * Amount text field (not type=number: no float coercion, no locale or
 * scroll-wheel surprises) with a "Max" toggle. While `max` is on the field
 * shows "Max"; typing replaces it with a normal amount.
 */
export function AmountInput({
  value,
  max,
  onChange,
  onMaxChange,
  symbol,
  asset,
  network,
  hint,
  error,
  disabled,
  label = "Amount",
  usdMode,
}: AmountInputProps) {
  const inUsd = !!usdMode?.usd;
  const id = useId();
  const hintId = hint ? `${id}-hint` : undefined;
  const errorId = `${id}-error`;
  const describedBy = [hintId, error ? errorId : undefined].filter(Boolean).join(" ") || undefined;

  return (
    <div className="field">
      <label htmlFor={id} className="field-label">
        {label}
      </label>
      <div className="amount-input">
        <input
          id={id}
          type="text"
          inputMode="decimal"
          autoComplete="off"
          spellCheck={false}
          className="field-input num"
          value={max ? "Max" : value}
          disabled={disabled}
          aria-invalid={error ? true : undefined}
          aria-describedby={describedBy}
          placeholder={inUsd ? "0.00" : "0.0"}
          onFocus={(e) => {
            if (max) e.currentTarget.select();
          }}
          onChange={(e) => {
            let next = e.target.value;
            if (max) {
              onMaxChange(false);
              next = next.replace(/^Max|Max$/, "");
            }
            // No separator rewriting: "1,000" must not silently become 1.000.
            onChange(next);
          }}
        />
        {symbol && !usdMode && (
          <span className="amount-symbol muted">
            <TokenIcon asset={asset} symbol={symbol} network={network} />
            {symbol}
          </span>
        )}
        {symbol && usdMode && (
          <div className="segmented amount-unit" role="group" aria-label="Amount in">
            <button
              type="button"
              aria-pressed={!inUsd}
              disabled={disabled}
              onClick={() => inUsd && usdMode.onChange(false)}
            >
              <TokenIcon asset={asset} symbol={symbol} network={network} />
              {symbol}
            </button>
            <button
              type="button"
              aria-pressed={inUsd}
              disabled={disabled}
              onClick={() => !inUsd && usdMode.onChange(true)}
            >
              USD
            </button>
          </div>
        )}
        <Button
          variant={max ? "primary" : "secondary"}
          aria-pressed={max}
          disabled={disabled}
          onClick={() => onMaxChange(!max)}
        >
          Max
        </Button>
      </div>
      {hint && (
        <p id={hintId} className="field-hint">
          {hint}
        </p>
      )}
      <p id={errorId} className="field-error" aria-live="polite">
        {error ?? ""}
      </p>
    </div>
  );
}
