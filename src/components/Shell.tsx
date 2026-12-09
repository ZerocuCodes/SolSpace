import { NavLink, Outlet } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { lock } from "../api";
import { errorMessage } from "../lib/errors";
import { markLocked } from "../lib/queryClient";
import { useAction } from "../lib/useAction";
import { useActivityReporter } from "../lib/useActivityReporter";
import { useAppStatus } from "../lib/useAppStatus";
import { NetworkBadge } from "./NetworkBadge";
import { Button } from "./ui";
import { AppLogo } from "./AppLogo";

const NAV = [
  { to: "/dashboard", label: "Dashboard" },
  { to: "/receive", label: "Receive" },
  { to: "/send", label: "Send" },
  { to: "/swap", label: "Swap" },
  { to: "/ledger", label: "Ledger" },
  { to: "/settings", label: "Settings" },
];

/** Unlocked app frame: sidebar nav, top bar (network + lock), page outlet. */
export function Shell() {
  const client = useQueryClient();
  const { data: status } = useAppStatus();
  const lockAction = useAction(lock);
  useActivityReporter();

  const onLock = async () => {
    const res = await lockAction.run();
    // Only show Unlock once the backend really locked; otherwise the user
    // would believe they are locked while the session is still open.
    if (res.ok) markLocked(client);
  };

  return (
    <div className="shell">
      <header className="shell-topbar">
        {lockAction.error != null && (
          <span className="topbar-error" role="alert">
            Could not lock: {errorMessage(lockAction.error)}
          </span>
        )}
        {status && <NetworkBadge network={status.network} />}
        <Button variant="secondary" onClick={onLock} busy={lockAction.busy}>
          Lock
        </Button>
      </header>
      <div className="shell-sidebar">
        <div className="shell-brand">
          <AppLogo size={30} />
          <span className="shell-brand-name">SOL Wallet</span>
        </div>
        <nav className="shell-nav" aria-label="Main">
          {NAV.map((n) => (
            <NavLink key={n.to} to={n.to} className="nav-link">
              {n.label}
            </NavLink>
          ))}
        </nav>
      </div>
      <main className="shell-main">
        <Outlet />
      </main>
    </div>
  );
}
