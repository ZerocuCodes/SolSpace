import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as api from "../api";
import { renderApp } from "../test/renderApp";
import { markLocked, markUnlocked, STATUS_KEY } from "../lib/queryClient";
import { getPendingSends, putPendingSend, resetPendingSends, type PendingSend } from "../lib/pendingSends";

vi.mock("../api", async (importOriginal) =>
  (await import("../test/mockApi")).apiMockFactory(importOriginal),
);

const m = vi.mocked(api);

const FROM = "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU";
const TO = "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM";
const USDC = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
const SIG = "5VERv8NMvzbJMEkV8xnrLkEaWRtSz9CosKDYjCJjBRnbJLgp8uirBgmQpjKhoR4tjF3ZpRzrFmBV6UjKdiSZkQUW";

const assets = [
  { asset: "SOL", symbol: "SOL", decimals: 9, amount: "2000000000", usdValue: null },
  { asset: USDC, symbol: "USDC", decimals: 6, amount: "5000000", usdValue: null },
];

function setup(network: api.Network = "mainnet") {
  m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network });
  m.onLocked.mockResolvedValue(() => {});
  m.listAccounts.mockResolvedValue([
    { address: FROM, walletId: "w1", derivationPath: "m/44'/501'/0'/0'", name: "Account 1", hidden: false },
  ]);
  m.getPortfolio.mockResolvedValue({
    network,
    totalUsd: null,
    solUsd: null,
    accounts: [{ address: FROM, name: "Account 1", hidden: false, assets }],
  });
  m.syncHistory.mockResolvedValue({
    newTransactions: 1, addressesSynced: 1, incomplete: false, skipped: 0, pending: 0,
    network, pricesUpdating: true,
  });
  m.openExplorer.mockResolvedValue(undefined);
  m.listContacts.mockResolvedValue([]);
  m.recentRecipients.mockResolvedValue([]);
  m.listWallets.mockResolvedValue([{ id: "w1", name: "Main wallet", createdAt: 1, kind: "phrase" }]);
}

function pendingEntry(over: Partial<PendingSend> = {}): PendingSend {
  return {
    previewId: "p1", signature: SIG, network: "mainnet", from: FROM, to: TO,
    amountDisplay: "1.5", symbol: "SOL", createdAt: 1, kind: "failed", ...over,
  };
}

const PANEL = "A previous send may still be pending";

function preview(over: Partial<api.SendPreview> = {}): api.SendPreview {
  return {
    previewId: "p1",
    network: "mainnet",
    from: FROM,
    to: TO,
    asset: "SOL",
    symbol: "SOL",
    amountRaw: "1500000000",
    decimals: 9,
    feeLamports: "5000",
    ataRentLamports: "0",
    warnings: [],
    expiresAt: 9_999_999_999,
    ...over,
  };
}

type User = ReturnType<typeof userEvent.setup>;

async function fillForm(user: User, amount = "1.5") {
  await user.type(await screen.findByLabelText("To"), TO);
  await user.type(screen.getByLabelText("Amount"), amount);
}

async function toConfirm(user: User, p = preview()) {
  m.prepareSend.mockResolvedValue(p);
  await fillForm(user);
  await user.click(screen.getByRole("button", { name: "Review" }));
  await screen.findByRole("heading", { name: "Confirm send" });
}

const confirmBtn = () => screen.getByRole("button", { name: "Confirm" });
const dialog = () => screen.getByRole("dialog");
const secretField = () => within(dialog()).getByLabelText(/^(Password|PIN)$/) as HTMLInputElement;

// opens the PIN/password dialog, types, hits Enter
async function sign(user: User, secret: string, opener = "Confirm") {
  await user.click(await screen.findByRole("button", { name: opener }));
  await waitFor(() => expect(secretField()).toHaveFocus());
  await user.keyboard(`${secret}{Enter}`);
}

beforeEach(() => {
  vi.resetAllMocks();
  resetPendingSends();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("send form", () => {
  it("review_sends_prepare_request", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(user);
    expect(m.prepareSend).toHaveBeenCalledWith({
      network: "mainnet", from: FROM, to: TO, asset: "SOL", amount: "1.5", max: false,
    });
  });

  it("max_sets_max_flag_and_shows_max", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.prepareSend.mockResolvedValue(preview({ asset: USDC, symbol: "USDC", decimals: 6, amountRaw: "5000000" }));
    renderApp("/send");
    await user.selectOptions(await screen.findByLabelText("Asset"), USDC);
    await user.type(screen.getByLabelText("To"), TO);
    await user.click(screen.getByRole("button", { name: "Max" }));
    expect(screen.getByLabelText("Amount")).toHaveValue("Max");
    await user.click(screen.getByRole("button", { name: "Review" }));
    await waitFor(() =>
      expect(m.prepareSend).toHaveBeenCalledWith(
        expect.objectContaining({ asset: USDC, max: true }),
      ),
    );
    expect(await screen.findByText("5 USDC")).toBeInTheDocument();
  });

  it("obviously_bad_amount_is_rejected_client_side", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await fillForm(user, "1.2.3");
    await user.click(screen.getByRole("button", { name: "Review" }));
    expect(await screen.findByText("Enter an amount like 1.5.")).toBeInTheDocument();
    expect(m.prepareSend).not.toHaveBeenCalled();
  });

  it("invalid_address_shown_inline", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.prepareSend.mockRejectedValue({ kind: "InvalidAddress", message: "not a valid address" });
    renderApp("/send");
    await fillForm(user);
    await user.click(screen.getByRole("button", { name: "Review" }));
    expect(await screen.findByText("not a valid address")).toBeInTheDocument();
    expect(screen.getByLabelText("To")).toHaveAttribute("aria-invalid", "true");
  });

  it("simulation_failure_shown_inline", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.prepareSend.mockRejectedValue({ kind: "SimulationFailed", message: "insufficient funds" });
    renderApp("/send");
    await fillForm(user);
    await user.click(screen.getByRole("button", { name: "Review" }));
    expect(await screen.findByText(/insufficient funds/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Review" })).toBeInTheDocument();
  });
});

describe("confirmation screen", () => {
  it("ata_cost_shown_when_nonzero", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(user, preview({ ataRentLamports: "2039280" }));
    expect(
      screen.getByText("Creates recipient's token account: 0.00203928 SOL (one-time)"),
    ).toBeInTheDocument();
  });

  it("ata_cost_hidden_when_zero", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(user);
    expect(screen.queryByText(/Creates recipient's token account/)).not.toBeInTheDocument();
    expect(screen.getByText("0.000005 SOL")).toBeInTheDocument();
    expect(screen.getByText("1.5 SOL")).toBeInTheDocument();
    expect(screen.getByText(TO)).toBeInTheDocument();
  });

  it("mainnet_banner_on_confirm", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(user);
    expect(screen.getByText("MAINNET — real funds")).toBeInTheDocument();
  });

  it("no_mainnet_banner_on_devnet", async () => {
    setup("devnet");
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(user, preview({ network: "devnet" }));
    expect(screen.queryByText("MAINNET — real funds")).not.toBeInTheDocument();
  });

  it("warnings_shown_as_callouts", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(
      user,
      preview({ warnings: ["OffCurveRecipient", "RecipientIsTokenAccount", "RecipientIsMint", "SendingToSelf"] }),
    );
    expect(screen.getByText(/This address isn't a regular wallet \(it's a program-derived address\)/)).toBeInTheDocument();
    expect(screen.getByText(/This address is a token account, not a wallet/)).toBeInTheDocument();
    expect(screen.getByText("This address is a token mint. Funds sent here are likely lost.")).toBeInTheDocument();
    expect(screen.getByText("You're sending to your own address.")).toBeInTheDocument();
  });

  it("max_rent_reserve_is_explained", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(user, preview({ warnings: ["KeepsRentReserve"] }));
    expect(
      screen.getByText("Max leaves a small SOL reserve so your token accounts stay usable."),
    ).toBeInTheDocument();
  });

  it("insufficient_sol_for_fees_disables_confirm", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(user, preview({ warnings: ["InsufficientSolForFees"] }));
    expect(screen.getByText("Not enough SOL to pay the network fee.")).toBeInTheDocument();
    expect(confirmBtn()).toBeDisabled();
  });

  it("back_returns_to_form_with_fields_kept", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(user);
    await user.click(screen.getByRole("button", { name: "Back" }));
    expect(screen.getByLabelText("To")).toHaveValue(TO);
    expect(screen.getByLabelText("Amount")).toHaveValue("1.5");
  });

  it("confirm_opens_focused_password_dialog", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(user);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await user.click(confirmBtn());
    expect(secretField()).toHaveAttribute("type", "password");
    expect(secretField()).toHaveAttribute("autocomplete", "current-password");
    await waitFor(() => expect(secretField()).toHaveFocus());
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(m.confirmSend).not.toHaveBeenCalled();
  });

  it("network_change_discards_preview", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    const { client } = renderApp("/send");
    await toConfirm(user);
    act(() => {
      client.setQueryData(STATUS_KEY, { initialized: true, unlocked: true, network: "devnet" });
    });
    expect(await screen.findByText("The network changed. Review the transaction again.")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Confirm send" })).not.toBeInTheDocument();
    expect(screen.getByLabelText("To")).toHaveValue(TO);
  });
});

describe("confirm errors", () => {
  it("password_cleared_after_failed_confirm", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.confirmSend.mockRejectedValue({ kind: "WrongPassword", message: "wrong" });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "bad-password");
    expect(await screen.findByText("Incorrect password.")).toBeInTheDocument();
    expect(secretField()).toHaveValue("");
    await waitFor(() => expect(secretField()).toHaveFocus());
    expect(m.confirmSend).toHaveBeenCalledWith("p1", "bad-password");
    expect(screen.getByRole("heading", { name: "Confirm send" })).toBeInTheDocument();
  });

  it("network_mismatch_error_returns_to_form", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.confirmSend.mockRejectedValue({ kind: "NetworkMismatch", message: "network changed" });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "pw");
    expect(await screen.findByText("The network changed. Review the transaction again.")).toBeInTheDocument();
    expect(screen.getByLabelText("To")).toHaveValue(TO);
    expect(screen.getByLabelText("Amount")).toHaveValue("1.5");
  });

  it("not_found_returns_to_form_with_fields_kept", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.confirmSend.mockRejectedValue({ kind: "NotFound", message: "no preview" });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "pw");
    expect(await screen.findByText("This preview expired. Review the transaction again.")).toBeInTheDocument();
    expect(screen.getByLabelText("To")).toHaveValue(TO);
    expect(screen.getByLabelText("Amount")).toHaveValue("1.5");
    expect(m.prepareSend).toHaveBeenCalledTimes(1);
  });

  it("signer_mismatch_stays_and_blocks_retry", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.confirmSend.mockRejectedValue({ kind: "SignerMismatch", message: "x" });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "pw");
    expect(await screen.findByText("This account's key doesn't match. The send was not signed.")).toBeInTheDocument();
    await user.type(secretField(), "pw");
    expect(within(dialog()).getByRole("button", { name: "Send" })).toBeDisabled();
  });

  it("send_in_progress_message", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.confirmSend.mockRejectedValue({ kind: "SendInProgress", message: "x" });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "pw");
    expect(await screen.findByText("This transaction is already being sent.")).toBeInTheDocument();
  });

  it("confirm_disabled_while_running", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.confirmSend.mockReturnValue(new Promise(() => {}));
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "pw");
    expect(within(dialog()).getByRole("button", { name: "Send" })).toBeDisabled();
    expect(secretField()).toBeDisabled();
    expect(confirmBtn()).toBeDisabled();
    expect(m.confirmSend).toHaveBeenCalledTimes(1);
  });

  it("send_failed_shows_signature_and_retry_uses_same_preview", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.confirmSend.mockRejectedValueOnce({ kind: "SendFailed", message: "timeout", signature: SIG });
    m.confirmSend.mockResolvedValueOnce(SIG);
    m.sendStatus.mockResolvedValue({ status: "confirmed" });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "pw1");

    expect(
      await screen.findByText("We couldn't confirm the network received this transaction."),
    ).toBeInTheDocument();
    expect(screen.getByText(SIG)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Back" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Review" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "View in explorer" }));
    expect(m.openExplorer).toHaveBeenCalledWith("mainnet", SIG);

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await sign(user, "pw2", "Try sending again");
    await waitFor(() => expect(m.confirmSend).toHaveBeenLastCalledWith("p1", "pw2"));
    expect(m.confirmSend).toHaveBeenCalledTimes(2);
    expect(m.prepareSend).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("Confirmed")).toBeInTheDocument();
  });

  it("send_failed_check_status_polls_signature", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.confirmSend.mockRejectedValue({ kind: "SendFailed", message: "timeout", signature: SIG });
    m.sendStatus.mockResolvedValue({ status: "confirmed" });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "pw1");
    await user.click(await screen.findByRole("button", { name: "Check status" }));
    await waitFor(() => expect(m.sendStatus).toHaveBeenCalledWith(SIG));
    expect(await screen.findByText("Confirmed")).toBeInTheDocument();
    expect(m.prepareSend).toHaveBeenCalledTimes(1);
    expect(m.confirmSend).toHaveBeenCalledTimes(1);
  });
});

describe("after confirm", () => {
  it("success_polls_status_and_syncs", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.confirmSend.mockResolvedValue(SIG);
    m.sendStatus
      .mockRejectedValueOnce({ kind: "NotFound", message: "unknown" })
      .mockResolvedValue({ status: "finalized" });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "pw");
    expect(await screen.findByText("Waiting for confirmation…")).toBeInTheDocument();
    expect(await screen.findByText("Confirmed", {}, { timeout: 4000 })).toBeInTheDocument();
    expect(m.sendStatus).toHaveBeenCalledWith(SIG);
    await waitFor(() => expect(m.syncHistory).toHaveBeenCalledTimes(1));
    expect(getPendingSends()).toHaveLength(0);
    await user.click(screen.getByRole("button", { name: "View in explorer" }));
    expect(m.openExplorer).toHaveBeenCalledWith("mainnet", SIG);
  });

  it("failed_status_shown", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    m.confirmSend.mockResolvedValue(SIG);
    m.sendStatus.mockResolvedValue({ status: "failed", error: "custom program error" });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "pw");
    expect(await screen.findByText("Failed")).toBeInTheDocument();
    expect(screen.getByText(/custom program error/)).toBeInTheDocument();
  });

  it("still_pending_after_60s", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    setup("mainnet");
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    m.confirmSend.mockResolvedValue(SIG);
    m.sendStatus.mockResolvedValue({ status: "processed" });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "pw");
    await screen.findByText("Waiting for confirmation…");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(62_000);
    });
    expect(screen.getByText("Still pending — check the explorer")).toBeInTheDocument();
    const calls = m.sendStatus.mock.calls.length;
    expect(calls).toBeGreaterThanOrEqual(25);
    expect(calls).toBeLessThanOrEqual(32);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(m.sendStatus.mock.calls.length).toBe(calls);
  });
});

describe("pending sends survive the page", () => {
  async function failOnce(user: User) {
    m.confirmSend.mockRejectedValueOnce({ kind: "SendFailed", message: "timeout", signature: SIG });
    await toConfirm(user);
    await sign(user, "pw1");
    await screen.findByText("We couldn't confirm the network received this transaction.");
  }

  it("send_failed_survives_lock_and_unlock", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    const { client } = renderApp("/send");
    await failOnce(user);
    expect(getPendingSends()).toHaveLength(1);

    act(() => markLocked(client));
    expect(await screen.findByRole("heading", { name: "Welcome back" })).toBeInTheDocument();
    expect(getPendingSends()).toHaveLength(1);
    act(() => markUnlocked(client));

    expect(await screen.findByText("A previous send may still be pending.")).toBeInTheDocument();
    await user.click(screen.getByRole("link", { name: "Review pending send" }));
    expect(await screen.findByRole("heading", { name: PANEL })).toBeInTheDocument();
    expect(screen.getByText(SIG)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Check status" })).toBeInTheDocument();
    expect(m.prepareSend).toHaveBeenCalledTimes(1);

    m.confirmSend.mockResolvedValueOnce(SIG);
    m.sendStatus.mockReturnValue(new Promise(() => {}));
    await sign(user, "pw2", "Try sending again");
    await waitFor(() => expect(m.confirmSend).toHaveBeenLastCalledWith("p1", "pw2"));
    expect(m.prepareSend).toHaveBeenCalledTimes(1);
    expect(getPendingSends()[0]).toMatchObject({ kind: "sent", signature: SIG });
  });

  it("send_failed_survives_remount", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    const first = renderApp("/send");
    await failOnce(user);
    first.unmount();
    renderApp("/send");
    expect(await screen.findByRole("heading", { name: PANEL })).toBeInTheDocument();
    expect(screen.getByText(SIG)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Try sending again" })).toBeInTheDocument();
    expect(m.prepareSend).toHaveBeenCalledTimes(1);
  });

  it("pending_entry_cleared_when_confirmed", async () => {
    setup("mainnet");
    putPendingSend(pendingEntry());
    m.sendStatus.mockResolvedValue({ status: "confirmed" });
    const user = userEvent.setup();
    renderApp("/send");
    await user.click(await screen.findByRole("button", { name: "Check status" }));
    expect(await screen.findByText("Previous send confirmed.")).toBeInTheDocument();
    expect(getPendingSends()).toHaveLength(0);
    expect(screen.queryByRole("heading", { name: PANEL })).not.toBeInTheDocument();
    await waitFor(() => expect(m.syncHistory).toHaveBeenCalledTimes(1));
  });

  it("dismiss_clears_pending_entry", async () => {
    setup("mainnet");
    putPendingSend(pendingEntry());
    const user = userEvent.setup();
    renderApp("/send");
    await user.click(await screen.findByRole("button", { name: "I've checked — dismiss" }));
    expect(getPendingSends()).toHaveLength(0);
    expect(screen.queryByRole("heading", { name: PANEL })).not.toBeInTheDocument();
  });

  it("pending_retry_not_found_offers_only_status_and_explorer", async () => {
    setup("mainnet");
    putPendingSend(pendingEntry());
    m.confirmSend.mockRejectedValue({ kind: "NotFound", message: "gone" });
    const user = userEvent.setup();
    renderApp("/send");
    await sign(user, "pw", "Try sending again");
    expect(
      await screen.findByText(/This preview expired, so it can't be sent again/),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Try sending again" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Check status" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "View in explorer" })).toBeEnabled();
    expect(m.prepareSend).not.toHaveBeenCalled();
  });

  it("pending_explorer_disabled_on_other_network", async () => {
    setup("mainnet");
    putPendingSend(pendingEntry({ network: "devnet" }));
    renderApp("/send");
    expect(await screen.findByRole("heading", { name: PANEL })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "View in explorer" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Check status" })).toBeDisabled();
    expect(screen.getByText(/Switch back to Devnet to check it/)).toBeInTheDocument();
  });

  it("try_again_disabled_while_checking_status", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await failOnce(user);
    m.sendStatus.mockReturnValue(new Promise(() => {}));
    await user.click(screen.getByRole("button", { name: "Check status" }));
    expect(screen.getByRole("button", { name: "Try sending again" })).toBeDisabled();
  });
});

describe("asset list per network", () => {
  it("unavailable_asset_resets_with_notice", async () => {
    setup("mainnet");
    let net: api.Network = "mainnet";
    m.getPortfolio.mockImplementation(async () => ({
      network: net,
      totalUsd: null,
      solUsd: null,
      accounts: [
        {
          address: FROM, name: "Account 1", hidden: false,
          assets: net === "mainnet" ? assets : [{ ...assets[0], amount: "1000000000" }],
        },
      ],
    }));
    const user = userEvent.setup();
    const { client } = renderApp("/send");
    await user.selectOptions(await screen.findByLabelText("Asset"), USDC);
    await user.type(screen.getByLabelText("Amount"), "3");
    net = "devnet";
    act(() => {
      client.setQueryData(STATUS_KEY, { initialized: true, unlocked: true, network: "devnet" });
    });
    expect(
      await screen.findByText("The selected asset isn't available for this account/network."),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("Asset")).toHaveValue("SOL");
    expect(screen.getByLabelText("Amount")).toHaveValue("");
    expect(screen.getByTestId("asset-balance")).toHaveTextContent("Balance: 1 SOL");
  });
});

describe("address book", () => {
  const CAROL = "4Nd1mBQtrMJVYVfKf2PJy9NZUZdTAsp7D4xWLs4gDB4T";

  it("picks_a_saved_address_and_names_it_on_confirm", async () => {
    setup("mainnet");
    m.listContacts.mockResolvedValue([{ address: TO, name: "Bob", createdAt: 1 }]);
    const user = userEvent.setup();
    renderApp("/send");
    await user.click(await screen.findByRole("button", { name: "Address book" }));
    const saved = await screen.findByRole("region", { name: "Saved" });
    await user.click(within(saved).getByRole("button", { name: /Bob/ }));
    expect(screen.getByLabelText("To")).toHaveValue(TO);
    expect(screen.getByText("Bob")).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Saved" })).not.toBeInTheDocument();

    m.prepareSend.mockResolvedValue(preview());
    await user.type(screen.getByLabelText("Amount"), "1");
    await user.click(screen.getByRole("button", { name: "Review" }));
    await screen.findByRole("heading", { name: "Confirm send" });
    expect(screen.getByText("Bob")).toBeInTheDocument();
  });

  it("lists_recent_recipients_and_own_accounts", async () => {
    setup("mainnet");
    m.listAccounts.mockResolvedValue([
      { address: FROM, walletId: "w1", derivationPath: "p0", name: "Account 1", hidden: false },
      { address: CAROL, walletId: "w1", derivationPath: "p1", name: "Savings", hidden: false },
    ]);
    m.recentRecipients.mockResolvedValue([
      { address: TO, lastUsed: Math.floor(Date.now() / 1000) - 3 * 86_400 },
    ]);
    const user = userEvent.setup();
    renderApp("/send");
    await user.click(await screen.findByRole("button", { name: "Address book" }));
    const recent = await screen.findByRole("region", { name: "Recent" });
    expect(within(recent).getByText(/3 days ago/)).toBeInTheDocument();
    const mine = screen.getByRole("region", { name: "My accounts" });
    // The sending account is not offered.
    expect(within(mine).queryByText("Account 1")).not.toBeInTheDocument();
    await user.click(within(mine).getByRole("button", { name: /Savings/ }));
    expect(screen.getByLabelText("To")).toHaveValue(CAROL);
    expect(screen.getByText("Savings")).toBeInTheDocument();
  });

  it("saves_a_typed_address_without_submitting_the_form", async () => {
    setup("mainnet");
    m.saveContact.mockResolvedValue({ address: TO, name: "Carol", createdAt: 2 });
    const user = userEvent.setup();
    renderApp("/send");
    await user.type(await screen.findByLabelText("To"), TO);
    await user.click(screen.getByRole("button", { name: "Save to address book" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Enter a name.")).toBeInTheDocument();
    m.listContacts.mockResolvedValue([{ address: TO, name: "Carol", createdAt: 2 }]);
    await user.type(screen.getByLabelText("Name for this address"), "Carol{Enter}");
    expect(m.saveContact).toHaveBeenCalledWith(TO, "Carol");
    expect(m.prepareSend).not.toHaveBeenCalled();
    expect(await screen.findByText("Carol")).toBeInTheDocument();
  });

  it("removes_a_saved_address", async () => {
    setup("mainnet");
    m.listContacts.mockResolvedValue([{ address: TO, name: "Bob", createdAt: 1 }]);
    m.removeContact.mockResolvedValue(undefined);
    const user = userEvent.setup();
    renderApp("/send");
    await user.type(await screen.findByLabelText("To"), TO);
    await screen.findByText("Bob");
    m.listContacts.mockResolvedValue([]);
    await user.click(screen.getByRole("button", { name: "Remove" }));
    expect(m.removeContact).toHaveBeenCalledWith(TO);
    expect(await screen.findByRole("button", { name: "Save to address book" })).toBeInTheDocument();
  });

  it("no_save_offer_for_partial_text", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/send");
    await user.type(await screen.findByLabelText("To"), "abc");
    expect(screen.queryByRole("button", { name: "Save to address book" })).not.toBeInTheDocument();
  });
});

describe("balances and USD amounts", () => {
  function priced() {
    setup("mainnet");
    m.getPortfolio.mockResolvedValue({
      network: "mainnet",
      totalUsd: 305,
      solUsd: 150,
      accounts: [
        {
          address: FROM, name: "Account 1", hidden: false,
          assets: [
            { ...assets[0], usdValue: 300 },
            { ...assets[1], usdValue: 5 },
          ],
        },
      ],
    });
  }

  it("asset_picker_shows_balances", async () => {
    priced();
    renderApp("/send");
    expect(await screen.findByRole("option", { name: "SOL — 2" })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "USDC — 5.00" })).toBeInTheDocument();
    expect(screen.getByTestId("asset-balance")).toHaveTextContent("Balance: 2 SOL ≈ $300.00");
  });

  it("usd_amount_is_converted_before_sending", async () => {
    priced();
    const user = userEvent.setup();
    m.prepareSend.mockResolvedValue(preview({ amountRaw: "100000000" }));
    renderApp("/send");
    await user.type(await screen.findByLabelText("To"), TO);
    await user.type(screen.getByLabelText("Amount"), "1.5");
    expect(screen.getByText("≈ $225.00")).toBeInTheDocument();
    // Switching converts what was typed.
    await user.click(screen.getByRole("button", { name: "USD" }));
    expect(screen.getByLabelText("Amount")).toHaveValue("225.00");
    await user.clear(screen.getByLabelText("Amount"));
    await user.type(screen.getByLabelText("Amount"), "15");
    expect(screen.getByText("≈ 0.1 SOL")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Review" }));
    expect(m.prepareSend).toHaveBeenCalledWith(
      expect.objectContaining({ asset: "SOL", amount: "0.1", max: false }),
    );
    await screen.findByRole("heading", { name: "Confirm send" });
    expect(screen.getByTestId("confirm-usd")).toHaveTextContent("≈ $15.00");
  });

  it("back_to_token_units_converts", async () => {
    priced();
    const user = userEvent.setup();
    renderApp("/send");
    await user.click(await screen.findByRole("button", { name: "USD" }));
    await user.type(screen.getByLabelText("Amount"), "100");
    await user.click(screen.getByRole("button", { name: /SOL/, pressed: false }));
    expect(screen.getByLabelText("Amount")).toHaveValue("0.666666666");
  });

  it("tiny_usd_amount_is_refused", async () => {
    priced();
    const user = userEvent.setup();
    renderApp("/send");
    await user.type(await screen.findByLabelText("To"), TO);
    await user.click(screen.getByRole("button", { name: "USD" }));
    await user.type(screen.getByLabelText("Amount"), "0.000001");
    await user.click(screen.getByRole("button", { name: "Review" }));
    expect(await screen.findByText(/less than the smallest amount of SOL/)).toBeInTheDocument();
    expect(m.prepareSend).not.toHaveBeenCalled();
  });

  it("no_usd_switch_without_a_price", async () => {
    setup("devnet");
    renderApp("/send");
    await screen.findByLabelText("Amount");
    expect(screen.queryByRole("button", { name: "USD" })).not.toBeInTheDocument();
  });
});

describe("pin confirmation", () => {
  function withPin() {
    setup("mainnet");
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "mainnet", pinSet: true });
  }

  it("asks_for_the_pin_when_set", async () => {
    withPin();
    const user = userEvent.setup();
    m.confirmSend.mockResolvedValue(SIG);
    m.sendStatus.mockResolvedValue("Confirmed" as never);
    renderApp("/send");
    await toConfirm(user);
    expect(screen.queryByLabelText("PIN")).not.toBeInTheDocument();
    await user.click(confirmBtn());
    expect(within(dialog()).queryByLabelText("Password")).not.toBeInTheDocument();
    await waitFor(() => expect(secretField()).toHaveFocus());
    await user.keyboard("4821x");
    expect(secretField()).toHaveValue("4821");
    await user.keyboard("{Enter}");
    expect(m.confirmSend).toHaveBeenCalledWith("p1", "4821");
  });

  it("keypad_enters_pin", async () => {
    withPin();
    const user = userEvent.setup();
    m.confirmSend.mockReturnValue(new Promise(() => {}));
    renderApp("/send");
    await toConfirm(user);
    await user.click(confirmBtn());
    const keypad = within(dialog()).getByRole("group", { name: "Keypad" });
    for (const k of ["1", "2", "9", "9", "0"]) {
      await user.click(within(keypad).getByRole("button", { name: k }));
    }
    await user.click(within(keypad).getByRole("button", { name: "Delete" }));
    expect(secretField()).toHaveValue("1299");
    expect(secretField()).toHaveFocus();
    await user.click(within(keypad).getByRole("button", { name: "Send" }));
    expect(m.confirmSend).toHaveBeenCalledWith("p1", "1299");
  });

  it("short_pin_does_not_submit", async () => {
    withPin();
    const user = userEvent.setup();
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "12");
    expect(m.confirmSend).not.toHaveBeenCalled();
  });

  it("wrong_pin_shows_attempts_left", async () => {
    withPin();
    const user = userEvent.setup();
    m.confirmSend.mockRejectedValue({ kind: "WrongPin", message: "wrong PIN", remaining: 2 });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "1111");
    expect(await screen.findByText("Incorrect PIN. 2 attempts left.")).toBeInTheDocument();
    expect(secretField()).toHaveValue("");
    await waitFor(() => expect(secretField()).toHaveFocus());
  });

  it("last_wrong_pin_locks_the_app", async () => {
    withPin();
    const user = userEvent.setup();
    m.confirmSend.mockImplementation(async () => {
      m.appStatus.mockResolvedValue({ initialized: true, unlocked: false, network: "mainnet" });
      throw { kind: "WrongPin", message: "wrong PIN", remaining: 0 };
    });
    renderApp("/send");
    await toConfirm(user);
    await sign(user, "1111");
    expect(await screen.findByRole("heading", { name: "Welcome back" })).toBeInTheDocument();
    expect(await screen.findByLabelText("Password")).toBeInTheDocument();
  });
});
