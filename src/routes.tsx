import { useEffect } from "react";
import { Navigate, Outlet, Route, Routes, useLocation } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { onDeposit, onLocked } from "./api";
import { Shell } from "./components/Shell";
import { Banner, Button, PageSpinner } from "./components/ui";
import { errorMessage } from "./lib/errors";
import { markLocked, PORTFOLIO_PREFIX } from "./lib/queryClient";
import { useAppStatus } from "./lib/useAppStatus";
import { DashboardPage } from "./pages/Dashboard";
import { LedgerPage } from "./pages/Ledger";
import { Onboarding } from "./pages/Onboarding";
import { ReceivePage } from "./pages/Receive";
import { SendPage } from "./pages/Send";
import { SettingsPage } from "./pages/Settings";
import { SwapPage } from "./pages/Swap";
import { Unlock } from "./pages/Unlock";

/**
 * Routes every screen by `app_status`:
 * not initialized → /onboarding, locked → /unlock, otherwise the shell.
 * Also turns the backend `locked` event into the same lock handling as a
 * `Locked` error (see lib/queryClient.ts).
 */
function StatusGate() {
  const client = useQueryClient();
  const { pathname } = useLocation();
  const status = useAppStatus();

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    Promise.resolve(onLocked(() => markLocked(client)))
      .then((un) => {
        if (cancelled) un?.();
        else unlisten = un;
      })
      .catch(() => {
        // Event bridge unavailable: `Locked` errors still lock the UI.
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [client]);

  // A deposit was noticed in the background: show the new balances.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    Promise.resolve(onDeposit(() => void client.invalidateQueries({ queryKey: PORTFOLIO_PREFIX })))
      .then((un) => {
        if (cancelled) un?.();
        else unlisten = un;
      })
      .catch(() => {
        // Event bridge unavailable: the regular refresh picks it up.
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [client]);

  if (status.isPending) return <PageSpinner />;
  // Only a failed first load is fatal; a failed background refetch keeps the last good status.
  if (status.isError && !status.data) {
    return (
      <div className="center-screen">
        <div className="center-panel narrow">
          <Banner tone="danger" title="The wallet could not start.">
            {errorMessage(status.error)}
          </Banner>
          <Button onClick={() => status.refetch()}>Try again</Button>
        </div>
      </div>
    );
  }

  const { initialized, unlocked } = status.data;
  if (!initialized) {
    return pathname === "/onboarding" ? <Outlet /> : <Navigate to="/onboarding" replace />;
  }
  if (!unlocked) {
    return pathname === "/unlock" ? <Outlet /> : <Navigate to="/unlock" replace />;
  }
  // Unlocked: /onboarding stays reachable (wallet setup after the password
  // step, or after unlocking with no wallet); /unlock redirects itself.
  return <Outlet />;
}

export function AppRoutes() {
  return (
    <Routes>
      <Route element={<StatusGate />}>
        <Route path="/onboarding" element={<Onboarding />} />
        <Route path="/unlock" element={<Unlock />} />
        <Route element={<Shell />}>
          <Route path="/dashboard" element={<DashboardPage />} />
          <Route path="/receive" element={<ReceivePage />} />
          <Route path="/send" element={<SendPage />} />
          <Route path="/swap" element={<SwapPage />} />
          <Route path="/ledger" element={<LedgerPage />} />
          <Route path="/settings" element={<SettingsPage />} />
        </Route>
        <Route path="*" element={<Navigate to="/dashboard" replace />} />
      </Route>
    </Routes>
  );
}
