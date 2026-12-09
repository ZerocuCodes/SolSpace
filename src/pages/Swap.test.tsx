import { beforeEach, describe, expect, it, vi } from "vitest";
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as api from "../api";
import { renderApp } from "../test/renderApp";

vi.mock("../api", async (importOriginal) =>
  (await import("../test/mockApi")).apiMockFactory(importOriginal),
);

const m = vi.mocked(api);

const FROM = "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU";
const USDC = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
const USDT = "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB";
const SIG = "5VERv8NMvzbJMEkV8xnrLkEaWRtSz9CosKDYjCJjBRnbJLgp8uirBgmQpjKhoR4tjF3ZpRzrFmBV6UjKdiSZkQUW";

function setup(network: api.Network = "mainnet") {
  m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network, pinSet: true });
  m.onLocked.mockResolvedValue(() => {});
  m.listAccounts.mockResolvedValue([
    { address: FROM, walletId: "w1", derivationPath: "m/44'/501'/0'/0'", name: "Account 1", hidden: false },
  ]);
  m.getPortfolio.mockResolvedValue({
    network,
    totalUsd: null,
    solUsd: null,
    accounts: [
      {
        address: FROM,
        name: "Account 1",
        hidden: false,
        assets: [
          { asset: "SOL", symbol: "SOL", decimals: 9, amount: "2000000000", usdValue: null },
          { asset: USDC, symbol: "USDC", decimals: 6, amount: "5000000", usdValue: null },
          { asset: USDT, symbol: "USDT", decimals: 6, amount: "0", usdValue: null },
        ],
      },
    ],
  });
  m.syncHistory.mockResolvedValue({
    newTransactions: 1, addressesSynced: 1, incomplete: false, skipped: 0, pending: 0,
    network, pricesUpdating: false,
  });
  m.sendStatus.mockResolvedValue({ status: "confirmed" });
}

function quote(over: Partial<api.SwapPreview> = {}): api.SwapPreview {
  return {
    previewId: "s1", network: "mainnet", from: FROM,
    inputAsset: "SOL", inputSymbol: "SOL", inputDecimals: 9, inAmountRaw: "500000000",
    outputAsset: USDC, outputSymbol: "USDC", outputDecimals: 6, outAmountRaw: "30429600",
    minOutRaw: "30277452", slippageBps: 50, priceImpactPct: 0.004,
    route: ["BisonFi", "Raydium CLMM"], feeLamports: "5020", expiresAt: 9_999_999_999,
    ...over,
  };
}

type User = ReturnType<typeof userEvent.setup>;

async function toQuote(user: User, q = quote()) {
  m.prepareSwap.mockResolvedValue(q);
  await user.type(await screen.findByLabelText("Amount"), "0.5");
  await user.click(screen.getByRole("button", { name: "Get quote" }));
  await screen.findByRole("heading", { name: "Review swap" });
}

const pinField = () => within(screen.getByRole("dialog")).getByLabelText("PIN");

beforeEach(() => {
  vi.resetAllMocks();
});

describe("swap", () => {
  it("devnet_says_mainnet_only", async () => {
    setup("devnet");
    renderApp("/swap");
    expect(await screen.findByText(/Swaps run on Mainnet through Jupiter/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Get quote" })).not.toBeInTheDocument();
  });

  it("quote_request_uses_form_values", async () => {
    setup();
    const user = userEvent.setup();
    renderApp("/swap");
    await user.click(await screen.findByRole("button", { name: "1%" }));
    await toQuote(user);
    expect(m.prepareSwap).toHaveBeenCalledWith({
      network: "mainnet", from: FROM, inputAsset: "SOL", outputAsset: USDC,
      amount: "0.5", max: false, slippageBps: 100,
    });
    expect(screen.getByText(/At least 30.277452 USDC/)).toBeInTheDocument();
    expect(screen.getByText("BisonFi → Raydium CLMM")).toBeInTheDocument();
    expect(screen.getByText("None")).toBeInTheDocument();
  });

  it("output_list_excludes_input_and_switch_flips", async () => {
    setup();
    const user = userEvent.setup();
    renderApp("/swap");
    const pay = (await screen.findByLabelText("You pay")) as HTMLSelectElement;
    const get = screen.getByLabelText("You get") as HTMLSelectElement;
    expect([...get.options].map((o) => o.value)).toEqual([USDC, USDT]);
    await user.click(screen.getByRole("button", { name: "Switch assets" }));
    expect(pay).toHaveValue(USDC);
    expect(screen.getByLabelText("You get")).toHaveValue("SOL");
  });

  it("no_route_shows_on_amount", async () => {
    setup();
    const user = userEvent.setup();
    m.prepareSwap.mockRejectedValue({ kind: "InvalidAmount", message: "no swap route found for this pair and amount" });
    renderApp("/swap");
    await user.type(await screen.findByLabelText("Amount"), "0.5");
    await user.click(screen.getByRole("button", { name: "Get quote" }));
    expect(await screen.findByText("no swap route found for this pair and amount")).toBeInTheDocument();
  });

  it("pin_dialog_signs_and_confirms", async () => {
    setup();
    const user = userEvent.setup();
    m.confirmSwap.mockResolvedValue(SIG);
    renderApp("/swap");
    await toQuote(user);
    await user.click(screen.getByRole("button", { name: "Swap" }));
    await waitFor(() => expect(pinField()).toHaveFocus());
    await user.keyboard("4821{Enter}");
    expect(m.confirmSwap).toHaveBeenCalledWith("s1", "4821");
    expect(await screen.findByText("Confirmed")).toBeInTheDocument();
    await waitFor(() => expect(m.syncHistory).toHaveBeenCalledTimes(1));
  });

  it("wrong_pin_keeps_dialog_open", async () => {
    setup();
    const user = userEvent.setup();
    m.confirmSwap.mockRejectedValue({ kind: "WrongPin", message: "wrong PIN", remaining: 1 });
    renderApp("/swap");
    await toQuote(user);
    await user.click(screen.getByRole("button", { name: "Swap" }));
    await waitFor(() => expect(pinField()).toHaveFocus());
    await user.keyboard("1111{Enter}");
    expect(await screen.findByText("Incorrect PIN. 1 attempt left.")).toBeInTheDocument();
    expect(pinField()).toHaveValue("");
  });

  it("expired_quote_returns_to_form", async () => {
    setup();
    const user = userEvent.setup();
    m.confirmSwap.mockRejectedValue({ kind: "NotFound", message: "gone" });
    renderApp("/swap");
    await toQuote(user);
    await user.click(screen.getByRole("button", { name: "Swap" }));
    await waitFor(() => expect(pinField()).toHaveFocus());
    await user.keyboard("4821{Enter}");
    expect(await screen.findByText("That quote expired. Get a new one.")).toBeInTheDocument();
    expect(screen.getByLabelText("Amount")).toHaveValue("0.5");
  });

  it("send_failed_retries_same_preview", async () => {
    setup();
    const user = userEvent.setup();
    m.confirmSwap.mockRejectedValueOnce({ kind: "SendFailed", message: "timeout", signature: SIG });
    m.confirmSwap.mockResolvedValueOnce(SIG);
    renderApp("/swap");
    await toQuote(user);
    await user.click(screen.getByRole("button", { name: "Swap" }));
    await waitFor(() => expect(pinField()).toHaveFocus());
    await user.keyboard("4821{Enter}");
    expect(await screen.findByRole("heading", { name: "Swap not confirmed" })).toBeInTheDocument();
    expect(screen.getByText(SIG)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(pinField()).toHaveFocus());
    await user.keyboard("4821{Enter}");
    await waitFor(() => expect(m.confirmSwap).toHaveBeenCalledTimes(2));
    expect(m.confirmSwap).toHaveBeenLastCalledWith("s1", "4821");
    expect(m.prepareSwap).toHaveBeenCalledTimes(1);
  });
});
