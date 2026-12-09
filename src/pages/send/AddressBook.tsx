// Address book on the Send form: pick a saved, recent or own address for the
// "To" field, and save / rename / remove the address typed there.
//
// Saved addresses are the same on every network; recent ones are per network
// (from this network's sends and synced ledger).

import { useState, type SyntheticEvent } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  listContacts,
  recentRecipients,
  removeContact,
  saveContact,
  type AccountInfo,
  type Contact,
  type Network,
} from "../../api";
import { Button, TextField } from "../../components/ui";
import { errorMessage } from "../../lib/errors";
import { useAction } from "../../lib/useAction";
import { shortAddress } from "../ledger/format";

export const CONTACTS_KEY = ["contacts"] as const;
export const RECENT_PREFIX = ["recentRecipients"] as const;
export const recentKey = (network: Network | undefined) =>
  ["recentRecipients", network ?? null] as const;

/** A base58 string of wallet-address length (the backend validates for real). */
const looksLikeAddress = (s: string) => /^[1-9A-HJ-NP-Za-km-z]{32,44}$/.test(s);

/** Search box once the list gets long. */
const SEARCH_FROM = 7;

export function useContacts() {
  return useQuery({ queryKey: CONTACTS_KEY, queryFn: listContacts });
}

/** "3 days ago" style; `null` for unknown (0). */
export function ago(unixSeconds: number, now = Date.now()): string | null {
  if (!unixSeconds) return null;
  const s = Math.max(0, Math.floor(now / 1000 - unixSeconds));
  const steps: [number, string][] = [
    [86_400 * 365, "year"],
    [86_400 * 30, "month"],
    [86_400, "day"],
    [3_600, "hour"],
    [60, "minute"],
  ];
  for (const [size, unit] of steps) {
    const n = Math.floor(s / size);
    if (n >= 1) return `${n} ${unit}${n === 1 ? "" : "s"} ago`;
  }
  return "just now";
}

interface Entry {
  address: string;
  title: string;
  detail: string;
}

export function AddressBook({
  to,
  network,
  accounts,
  from,
  disabled,
  onPick,
}: {
  /** The trimmed "To" value. */
  to: string;
  network: Network;
  accounts: AccountInfo[];
  /** The sending account (left out of "My accounts"). */
  from: string | undefined;
  disabled?: boolean;
  onPick: (address: string) => void;
}) {
  const client = useQueryClient();
  const contacts = useContacts();
  const recent = useQuery({ queryKey: recentKey(network), queryFn: recentRecipients });
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState("");
  const [nameError, setNameError] = useState<string | null>(null);
  const save = useAction(saveContact);
  const remove = useAction(removeContact);

  const saved = contacts.data ?? [];
  const byAddress = new Map<string, Contact>(saved.map((c) => [c.address, c]));
  const own = new Map(accounts.map((a) => [a.address, a]));
  const match = byAddress.get(to);
  const ownMatch = own.get(to);

  const refreshContacts = () => client.invalidateQueries({ queryKey: CONTACTS_KEY });

  const startEdit = () => {
    setName(match?.name ?? "");
    setNameError(null);
    setEditing(true);
  };

  const onSave = async (e?: SyntheticEvent) => {
    // Never submit the Send form around this.
    e?.preventDefault();
    e?.stopPropagation();
    if (save.busy) return;
    const n = name.trim();
    if (!n) {
      setNameError("Enter a name.");
      return;
    }
    const res = await save.run(to, n);
    if (res.ok) {
      setEditing(false);
      await refreshContacts();
    } else {
      setNameError(errorMessage(res.error));
    }
  };

  const onRemove = async () => {
    const res = await remove.run(to);
    if (res.ok) await refreshContacts();
  };

  const q = search.trim().toLowerCase();
  const filter = (e: Entry) =>
    !q || e.title.toLowerCase().includes(q) || e.address.toLowerCase().includes(q);
  const savedEntries: Entry[] = saved.map((c) => ({
    address: c.address,
    title: c.name,
    detail: shortAddress(c.address),
  }));
  const recentEntries: Entry[] = (recent.data ?? []).map((r) => {
    const c = byAddress.get(r.address);
    const when = ago(r.lastUsed);
    return {
      address: r.address,
      title: c ? c.name : shortAddress(r.address),
      detail: [c ? shortAddress(r.address) : null, when].filter(Boolean).join(" · "),
    };
  });
  const ownEntries: Entry[] = accounts
    .filter((a) => a.address !== from)
    .map((a) => ({ address: a.address, title: a.name, detail: shortAddress(a.address) }));
  const total = savedEntries.length + recentEntries.length + ownEntries.length;

  const pick = (address: string) => {
    onPick(address);
    setOpen(false);
    setSearch("");
    setEditing(false);
  };

  return (
    <div className="stack-sm address-book">
      <div className="row address-book-status">
        {match && !editing && (
          <>
            <span className="text-sm">
              <span className="muted">Saved as </span>
              <strong>{match.name}</strong>
            </span>
            <Button variant="ghost" onClick={startEdit} disabled={disabled}>
              Rename
            </Button>
            <Button variant="ghost" onClick={onRemove} busy={remove.busy} disabled={disabled}>
              Remove
            </Button>
          </>
        )}
        {!match && ownMatch && (
          <span className="text-sm">
            <span className="muted">Your account </span>
            <strong>{ownMatch.name}</strong>
          </span>
        )}
        {!match && !ownMatch && looksLikeAddress(to) && !editing && (
          <Button variant="ghost" onClick={startEdit} disabled={disabled}>
            Save to address book
          </Button>
        )}
        <span className="spacer" />
        <Button
          variant="ghost"
          aria-expanded={open}
          aria-controls="address-book-panel"
          onClick={() => setOpen((v) => !v)}
          disabled={disabled}
        >
          {open ? "Close address book" : "Address book"}
        </Button>
      </div>
      {remove.error != null && (
        <p className="field-error" role="alert">
          {errorMessage(remove.error)}
        </p>
      )}

      {editing && (
        // Not a nested <form>: the Send form wraps this. Enter saves via onKeyDown.
        <div className="row address-book-edit" role="group" aria-label="Save address">
          <TextField
            label={match ? "New name" : "Name for this address"}
            value={name}
            maxLength={64}
            autoFocus
            error={nameError}
            onChange={(e) => {
              setName(e.target.value);
              setNameError(null);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") void onSave(e);
              if (e.key === "Escape") setEditing(false);
            }}
          />
          <Button variant="primary" onClick={onSave} busy={save.busy}>
            Save
          </Button>
          <Button variant="ghost" onClick={() => setEditing(false)}>
            Cancel
          </Button>
        </div>
      )}

      {open && (
        <div id="address-book-panel" className="address-book-panel stack-sm">
          {total >= SEARCH_FROM && (
            <TextField
              label="Search address book"
              value={search}
              autoComplete="off"
              spellCheck={false}
              onChange={(e) => setSearch(e.target.value)}
            />
          )}
          {contacts.isError && (
            <p className="field-error">Saved addresses could not be loaded.</p>
          )}
          {total === 0 && !contacts.isPending && (
            <p className="muted text-sm">
              No saved or recent addresses yet. Type an address above and choose “Save to address
              book”.
            </p>
          )}
          <EntryList title="Saved" entries={savedEntries.filter(filter)} onPick={pick} />
          <EntryList title="Recent" entries={recentEntries.filter(filter)} onPick={pick} />
          <EntryList title="My accounts" entries={ownEntries.filter(filter)} onPick={pick} />
        </div>
      )}
    </div>
  );
}

function EntryList({
  title,
  entries,
  onPick,
}: {
  title: string;
  entries: Entry[];
  onPick: (address: string) => void;
}) {
  if (entries.length === 0) return null;
  return (
    <section aria-label={title} className="stack-tight">
      <h3 className="address-book-heading">{title}</h3>
      <ul className="address-book-list">
        {entries.map((e) => (
          <li key={e.address}>
            <button
              type="button"
              className="address-book-item"
              title={e.address}
              onClick={() => onPick(e.address)}
            >
              <span className="address-book-name">{e.title}</span>
              <span className="muted text-xs mono">{e.detail}</span>
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}
