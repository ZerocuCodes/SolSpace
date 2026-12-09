import { useId } from "react";
import type { AccountInfo } from "../api";

export interface AccountPickerProps {
  accounts: AccountInfo[];
  /** Selected address. */
  value: string;
  onChange: (address: string) => void;
  label?: string;
}

const short = (a: string) => `${a.slice(0, 4)}…${a.slice(-4)}`;

/** Labeled select of accounts (name + shortened address). */
export function AccountPicker({ accounts, value, onChange, label = "Account" }: AccountPickerProps) {
  const id = useId();
  return (
    <div className="field">
      <label htmlFor={id} className="field-label">
        {label}
      </label>
      <select
        id={id}
        className="field-input"
        value={value}
        onChange={(e) => onChange(e.target.value)}
      >
        {accounts.map((a) => (
          <option key={a.address} value={a.address}>
            {a.name} ({short(a.address)})
          </option>
        ))}
      </select>
    </div>
  );
}
