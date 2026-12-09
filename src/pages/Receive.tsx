import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { QRCodeSVG } from "qrcode.react";
import { listAccounts } from "../api";
import { AccountPicker } from "../components/AccountPicker";
import { CopyButton } from "../components/CopyButton";
import { Banner, Button, Card, PageSpinner } from "../components/ui";
import { errorMessage } from "../lib/errors";
import { useAppStatus } from "../lib/useAppStatus";

export function ReceivePage() {
  const { data: status } = useAppStatus();
  const accounts = useQuery({ queryKey: ["accounts"], queryFn: listAccounts });
  const [picked, setPicked] = useState<string | null>(null);

  if (accounts.isPending) return <PageSpinner />;
  if (!accounts.data) {
    return (
      <div className="page stack">
        <h1>Receive</h1>
        <Banner tone="danger" title="Could not load accounts.">
          {errorMessage(accounts.error)}
        </Banner>
        <Button onClick={() => accounts.refetch()}>Try again</Button>
      </div>
    );
  }

  const visible = accounts.data.filter((a) => !a.hidden);
  const selectable = visible.length > 0 ? visible : accounts.data;
  const account = selectable.find((a) => a.address === picked) ?? selectable[0];

  return (
    <div className="page stack">
      <h1>Receive</h1>
      {!account ? (
        <p className="muted">No accounts yet.</p>
      ) : (
        <Card>
          <div className="stack">
            <AccountPicker accounts={selectable} value={account.address} onChange={setPicked} />
            <div className="receive-body">
              <h2 className="section-title">{account.name}</h2>
              <div className="receive-qr">
                <QRCodeSVG value={account.address} size={220} marginSize={4} title="Address QR code" />
              </div>
              {status && (
                <span className="muted text-sm">
                  on {status.network === "mainnet" ? "Mainnet" : "Devnet"}
                </span>
              )}
              <p className="mono receive-address" data-testid="receive-address">
                {account.address}
              </p>
              <CopyButton text={account.address} />
            </div>
            <p className="muted receive-note">This address receives SOL and all supported tokens.</p>
          </div>
        </Card>
      )}
    </div>
  );
}
