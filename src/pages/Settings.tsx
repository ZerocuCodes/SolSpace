import { useQuery } from "@tanstack/react-query";
import { listWallets, openCreditLink } from "../api";
import { Banner, Button, Card, PageSpinner } from "../components/ui";
import { errorMessage } from "../lib/errors";
import { useAppStatus } from "../lib/useAppStatus";
import { AutoLockSection } from "./settings/AutoLockSection";
import { NetworkSection } from "./settings/NetworkSection";
import { NotificationsSection } from "./settings/NotificationsSection";
import { PinSection } from "./settings/PinSection";
import { PricesSection } from "./settings/PricesSection";
import { RpcSection } from "./settings/RpcSection";
import { SecuritySection } from "./settings/SecuritySection";
import { useSettings } from "./settings/shared";
import { WalletsSection } from "./settings/WalletsSection";

// Injected at build time from package.json (vite.config.ts / vitest.config.ts
// `define`), so no extra Tauri capability is needed for `getVersion`.
const APP_VERSION: string = import.meta.env.VITE_APP_VERSION ?? "unknown";

export function SettingsPage() {
  const { data: status } = useAppStatus();
  const settings = useSettings();
  const wallets = useQuery({ queryKey: ["wallets"], queryFn: listWallets });

  if (!status || !settings.data || !wallets.data) {
    const err = settings.error ?? wallets.error;
    return (
      <div className="page stack">
        <h1>Settings</h1>
        {err ? (
          <>
            <Banner tone="danger" title="Could not load settings.">
              {errorMessage(err)}
            </Banner>
            <Button
              onClick={() => {
                settings.refetch();
                wallets.refetch();
              }}
            >
              Try again
            </Button>
          </>
        ) : (
          <PageSpinner />
        )}
      </div>
    );
  }

  const s = settings.data;
  return (
    <div className="page stack-lg">
      <h1>Settings</h1>
      <NetworkSection network={status.network} />
      <RpcSection settings={s} />
      <AutoLockSection minutes={s.autoLockMinutes} />
      <NotificationsSection enabled={s.depositNotifications} />
      <PricesSection settings={s} />
      <WalletsSection wallets={wallets.data} />
      <SecuritySection />
      <PinSection pinSet={!!status.pinSet} />
      <Card title="About" aria-label="About">
        <div className="stack-tight">
          <p className="text-sm">SOL Wallet · Version {APP_VERSION}</p>
          <p className="text-sm row">
            <span>Made by Zerocu</span>
            <Button variant="ghost" onClick={() => void openCreditLink("github")} title="https://github.com/ZerocuCodes">
              GitHub ↗
            </Button>
            <Button variant="ghost" onClick={() => void openCreditLink("website")} title="https://zend.direct/">
              zend.direct ↗
            </Button>
          </p>
        </div>
      </Card>
    </div>
  );
}
