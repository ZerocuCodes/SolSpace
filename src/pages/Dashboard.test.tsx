import { beforeEach, describe, expect, it, vi } from "vitest";
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as api from "../api";
import { renderApp } from "../test/renderApp";
import { formatAsset, formatExact, formatUnits, formatUsd } from "../lib/amount";
import { setBackupReminder } from "../lib/backupReminder";
import { solHeld, valueSeries } from "../components/BalanceChart";

vi.mock("../api", async (importOriginal) =>
  (await import("../test/mockApi")).apiMockFactory(importOriginal),
);

vi.mock("qrcode.react", () => ({
  QRCodeSVG: (props: { value: string }) => <svg data-testid="qr" data-value={props.value} />,
}));

const m = vi.mocked(api);

const ADDR1 = "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU";
const ADDR2 = "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM";
const ADDR3 = "4Nd1mBQtrMJVYVfKf2PJy9NZUZdTAsp7D4xWLs4gDB4T";
const PYUSD_MAINNET = "2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo";

const assets = (sol: string) => [
  { asset: "SOL", symbol: "SOL", decimals: 9, amount: sol, usdValue: 150 },
  { asset: "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v", symbol: "USDC", decimals: 6, amount: "2500000", usdValue: 2.5 },
  { asset: "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB", symbol: "USDT", decimals: 6, amount: "0", usdValue: 0 },
  { asset: PYUSD_MAINNET, symbol: "PYUSD", decimals: 6, amount: "0", usdValue: 0 },
];

function portfolio(totalUsd: number | null = 152.5, network: api.Network = "mainnet") {
  return {
    network,
    totalUsd,
    solUsd: totalUsd === null ? null : 150,
    accounts: [
      { address: ADDR1, name: "Account 1", hidden: false, assets: assets("1500000000") },
      { address: ADDR2, name: "Old stuff", hidden: true, assets: assets("0") },
    ],
  };
}

function setup(network: "devnet" | "mainnet", p = portfolio()) {
  m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network });
  m.onLocked.mockResolvedValue(() => {});
  m.getPortfolio.mockResolvedValue({ ...p, network });
  m.listWallets.mockResolvedValue([{ id: "w1", name: "Main wallet", createdAt: 1, kind: "phrase" }]);
  m.listAccounts.mockResolvedValue([
    { address: ADDR1, walletId: "w1", derivationPath: "m/44'/501'/0'/0'", name: "Account 1", hidden: false },
    { address: ADDR2, walletId: "w1", derivationPath: "m/44'/501'/1'/0'", name: "Old stuff", hidden: true },
  ]);
}

beforeEach(() => {
  vi.resetAllMocks();
  window.localStorage.clear();
});

describe("amount formatting", () => {
  it("formats_base_units_without_floats", () => {
    expect(formatUnits("1500000000", 9, 4)).toBe("1.5");
    expect(formatUnits("123456789012345678", 9, 4)).toBe("123,456,789.0123");
    expect(formatUnits("0", 9, 4)).toBe("0");
    expect(formatUnits("2500000", 6, 2, true)).toBe("2.50");
    expect(formatUnits("-1000000000", 9, 4)).toBe("-1");
    // truncation, not rounding
    expect(formatUnits("1999999999", 9, 4)).toBe("1.9999");
    expect(formatUnits("1", 9, 4)).toBe("<0.0001");
    expect(formatUnits("1999999", 6, 2, true)).toBe("1.99");
    // beyond 2^53
    expect(formatUnits("123456789012345678901234567890", 9, 4)).toBe(
      "123,456,789,012,345,678,901.2345",
    );
    expect(formatExact("1999999999", 9)).toBe("1.999999999");
    expect(formatExact("123456789012345678901234567890", 9)).toBe(
      "123,456,789,012,345,678,901.23456789",
    );
    expect(formatAsset({ asset: "SOL", symbol: "SOL", decimals: 9, amount: "1999999999" })).toBe(
      "1.9999 SOL",
    );
    // native detection is by asset id, not symbol
    expect(formatAsset({ asset: "mintX", symbol: "SOL", decimals: 6, amount: "1999999" })).toBe(
      "1.99 SOL",
    );
    expect(formatUsd(null)).toBe("—");
    expect(formatUsd(152.5)).toBe("$152.50");
  });
});

describe("dashboard", () => {
  it("shows_dash_when_total_unavailable", async () => {
    setup("mainnet", portfolio(null));
    renderApp("/dashboard");
    const total = await screen.findByTestId("total-usd");
    expect(total).toHaveTextContent("—");
    expect(screen.getByText("price unavailable")).toBeInTheDocument();
  });

  it("shows_total_and_account_balances", async () => {
    setup("mainnet");
    renderApp("/dashboard");
    expect(await screen.findByTestId("total-usd")).toHaveTextContent("$152.50");
    const card = screen.getByText("Account 1").closest("article")!;
    expect(within(card).getByText("1.5 SOL")).toBeInTheDocument();
    expect(within(card).getByText("2.50 USDC")).toBeInTheDocument();
  });

  it("ignores_balances_of_another_network", async () => {
    setup("mainnet");
    // A set_network race: the backend answered with devnet balances.
    m.getPortfolio.mockResolvedValue({ ...portfolio(), network: "devnet" });
    renderApp("/dashboard");
    await waitFor(() => expect(m.getPortfolio).toHaveBeenCalled());
    expect(await screen.findByText(/The network changed/)).toBeInTheDocument();
    expect(screen.queryByText("Account 1")).not.toBeInTheDocument();
    expect(screen.queryByText("$152.50")).not.toBeInTheDocument();
  });

  it("airdrop_only_on_devnet", async () => {
    setup("mainnet");
    const first = renderApp("/dashboard");
    await screen.findByText("Account 1");
    expect(screen.queryByRole("button", { name: /Request airdrop/ })).not.toBeInTheDocument();
    first.unmount();

    setup("devnet");
    renderApp("/dashboard");
    expect(await screen.findByRole("button", { name: "Request airdrop (1 SOL) for Account 1" })).toBeInTheDocument();
  });

  it("airdrop_refusal_shows_friendly_message", async () => {
    setup("devnet");
    m.requestAirdrop.mockRejectedValue({ kind: "Rpc", message: "429" });
    const user = userEvent.setup();
    renderApp("/dashboard");
    await user.click(await screen.findByRole("button", { name: "Request airdrop (1 SOL) for Account 1" }));
    expect(
      await screen.findByText(
        "The devnet faucet refused the request. Try again later or use another devnet faucet.",
      ),
    ).toBeInTheDocument();
  });

  it("hide_buttons_have_per_account_names", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/dashboard");
    expect(await screen.findByRole("button", { name: "Hide Account 1" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Show hidden (1)" }));
    expect(screen.getByRole("button", { name: "Unhide Old stuff" })).toBeInTheDocument();
  });

  it("hide_takes_effect_without_waiting_for_balances", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/dashboard");
    await screen.findByRole("button", { name: "Hide Account 1" });
    // After Hide, the local account list says hidden, but the balance refresh
    // (network-bound, slow on public RPC) never returns.
    m.setAccountHidden.mockResolvedValue(undefined);
    m.listAccounts.mockResolvedValue([
      { address: ADDR1, walletId: "w1", derivationPath: "m/44'/501'/0'/0'", name: "Account 1", hidden: true },
      { address: ADDR2, walletId: "w1", derivationPath: "m/44'/501'/1'/0'", name: "Old stuff", hidden: true },
    ]);
    m.getPortfolio.mockReturnValue(new Promise(() => {}));
    await user.click(screen.getByRole("button", { name: "Hide Account 1" }));
    expect(m.setAccountHidden).toHaveBeenCalledWith(ADDR1, true);
    await waitFor(() => expect(screen.queryByText("Account 1")).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "Show hidden (2)" })).toBeInTheDocument();
  });

  it("hide_failure_is_shown", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/dashboard");
    await screen.findByRole("button", { name: "Hide Account 1" });
    m.setAccountHidden.mockRejectedValue({ kind: "Db", message: "database is locked" });
    await user.click(screen.getByRole("button", { name: "Hide Account 1" }));
    expect(await screen.findByText(/could not hide/i)).toBeInTheDocument();
  });

  it("hidden_accounts_are_collapsed", async () => {
    setup("mainnet");
    const user = userEvent.setup();
    renderApp("/dashboard");
    await screen.findByText("Account 1");
    expect(screen.queryByText("Old stuff")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Show hidden (1)" }));
    expect(screen.getByText("Old stuff")).toBeInTheDocument();
  });

  it("inline_rename_saves_on_enter_and_rejects_empty", async () => {
    setup("mainnet");
    m.renameAccount.mockResolvedValue(undefined);
    const user = userEvent.setup();
    renderApp("/dashboard");
    await user.click(await screen.findByRole("button", { name: "Rename Account 1" }));
    const input = screen.getByLabelText("Account name");
    await user.clear(input);
    await user.keyboard("{Enter}");
    expect(m.renameAccount).not.toHaveBeenCalled();
    expect(screen.getByText("Enter a name.")).toBeInTheDocument();
    await user.type(input, "Savings{Enter}");
    await waitFor(() => expect(m.renameAccount).toHaveBeenCalledWith(ADDR1, "Savings"));
  });

  it("wallet_nickname_can_be_renamed", async () => {
    setup("mainnet");
    m.renameWallet.mockResolvedValue(undefined);
    const user = userEvent.setup();
    renderApp("/dashboard");
    await user.click(await screen.findByRole("button", { name: "Rename Main wallet" }));
    const input = screen.getByLabelText("Wallet nickname");
    await user.clear(input);
    await user.keyboard("{Enter}");
    expect(m.renameWallet).not.toHaveBeenCalled();
    expect(screen.getByText("Enter a name.")).toBeInTheDocument();
    m.listWallets.mockResolvedValue([{ id: "w1", name: "Savings", createdAt: 1, kind: "phrase" }]);
    await user.type(input, "Savings{Enter}");
    await waitFor(() => expect(m.renameWallet).toHaveBeenCalledWith("w1", "Savings"));
    expect(await screen.findByRole("button", { name: "Rename Savings" })).toBeInTheDocument();
  });

  it("new_account_per_wallet", async () => {
    setup("mainnet");
    m.newAccount.mockResolvedValue({
      address: "x", walletId: "w1", derivationPath: "p", name: "Account 3", hidden: false,
    });
    const user = userEvent.setup();
    renderApp("/dashboard");
    await screen.findByText("Account 1");
    await user.click(screen.getByRole("button", { name: "New account" }));
    await waitFor(() => expect(m.newAccount).toHaveBeenCalledWith("w1", expect.any(String)));
  });

  it("key_wallet_has_no_new_account_button", async () => {
    setup("mainnet");
    m.listWallets.mockResolvedValue([
      { id: "w1", name: "Main wallet", createdAt: 1, kind: "phrase" },
      { id: "w2", name: "Phantom key", createdAt: 2, kind: "privateKey" },
    ]);
    m.listAccounts.mockResolvedValue([
      { address: ADDR1, walletId: "w1", derivationPath: "m/44'/501'/0'/0'", name: "Account 1", hidden: false },
      { address: ADDR3, walletId: "w2", derivationPath: "imported-key", name: "Phantom key", hidden: false },
    ]);
    m.getPortfolio.mockResolvedValue({
      ...portfolio(),
      accounts: [
        ...portfolio().accounts,
        { address: ADDR3, name: "Phantom key", hidden: false, assets: assets("0") },
      ],
    });
    renderApp("/dashboard");
    const keyWallet = await screen.findByRole("region", { name: "Phantom key" });
    expect(within(keyWallet).getByText("Imported key")).toBeInTheDocument();
    expect(within(keyWallet).queryByRole("button", { name: "New account" })).not.toBeInTheDocument();
    const phraseWallet = screen.getByRole("region", { name: "Main wallet" });
    expect(within(phraseWallet).queryByText("Imported key")).not.toBeInTheDocument();
    expect(within(phraseWallet).getByRole("button", { name: "New account" })).toBeInTheDocument();
  });

  it("token_icons_precede_the_token_names", async () => {
    setup("mainnet");
    renderApp("/dashboard");
    const card = (await screen.findByText("Account 1")).closest("article")!;
    for (const [text, symbol, file] of [
      ["1.5 SOL", "SOL", /sol/],
      ["2.50 USDC", "USDC", /usdc/],
      ["0.00 USDT", "USDT", /usdt/],
      ["0.00 PYUSD", "PYUSD", /pyusd/],
    ] as const) {
      const row = within(card).getByText(text);
      const img = row.querySelector("img");
      expect(img, symbol).not.toBeNull();
      expect(img).toHaveAttribute("alt", "");
      expect(img!.getAttribute("src")).toMatch(file);
      // DOM order: the emblem comes right before the name's text node.
      const nodes = Array.from(row.childNodes);
      const imgAt = nodes.indexOf(img!);
      const nameAt = nodes.findIndex((n) => n.nodeType === Node.TEXT_NODE && n.textContent === symbol);
      expect(imgAt).toBeGreaterThanOrEqual(0);
      expect(nameAt).toBe(imgAt + 1);
    }
  });

  it("shows_backup_reminder", async () => {
    setup("mainnet");
    setBackupReminder("w1");
    renderApp("/dashboard");
    expect(await screen.findByText(/Back up your recovery phrase/)).toBeInTheDocument();
  });
});

describe("receive", () => {
  it("shows_address_copy_qr_and_note", async () => {
    setup("devnet");
    const writeText = vi.fn().mockResolvedValue(undefined);
    const user = userEvent.setup();
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    renderApp("/receive");
    expect(await screen.findByText(ADDR1)).toBeInTheDocument();
    expect(screen.getByText("This address receives SOL and all supported tokens.")).toBeInTheDocument();
    expect(screen.getByText("on Devnet")).toBeInTheDocument();
    expect(screen.getByTestId("qr")).toHaveAttribute("data-value", ADDR1);
    await user.click(screen.getByRole("button", { name: "Copy" }));
    expect(writeText).toHaveBeenCalledWith(ADDR1);
    expect(await screen.findByRole("button", { name: "Copied" })).toBeInTheDocument();
  });
  it("qr_value_follows_picker_selection", async () => {
    setup("devnet");
    m.listAccounts.mockResolvedValue([
      { address: ADDR1, walletId: "w1", derivationPath: "p0", name: "Account 1", hidden: false },
      { address: ADDR2, walletId: "w1", derivationPath: "p1", name: "Account 2", hidden: false },
    ]);
    const user = userEvent.setup();
    renderApp("/receive");
    expect(await screen.findByTestId("qr")).toHaveAttribute("data-value", ADDR1);
    await user.selectOptions(screen.getByLabelText("Account"), ADDR2);
    expect(screen.getByTestId("qr")).toHaveAttribute("data-value", ADDR2);
    expect(screen.getByTestId("receive-address")).toHaveTextContent(ADDR2);
  });
});

describe("24h balance chart", () => {
  // 1.5 SOL at $150 + 2.5 USDC.
  const consistent = () => ({ ...portfolio(), totalUsd: 227.5, solUsd: 150 });
  const now = Date.now();
  const points = [
    { time: now - 24 * 3_600_000, usd: 100 },
    { time: now - 3_600_000, usd: 140 },
  ];

  it("values_current_holdings_at_past_prices", () => {
    const p = { ...consistent(), network: "mainnet" as const };
    expect(solHeld(p)).toBe(1.5);
    const s = valueSeries(p, points, now)!;
    expect(s.map((x) => x.value)).toEqual([152.5, 212.5, 227.5]);
    expect(s[s.length - 1]).toEqual({ time: now, sol: 150, value: 227.5 });
    expect(valueSeries({ ...p, solUsd: null }, points, now)).toBeNull();
    expect(valueSeries(p, points.slice(0, 1), now)).toBeNull();
  });

  it("shows_24h_change_on_mainnet", async () => {
    setup("mainnet", consistent());
    m.getPriceChart.mockResolvedValue({ network: "mainnet", points });
    renderApp("/");
    expect(await screen.findByTestId("balance-change")).toHaveTextContent("+$75.00 (+49.18%)");
    expect(screen.getByRole("img", { name: /went from \$152\.50 to \$227\.50/ })).toBeInTheDocument();
  });

  it("shows_drop_in_red", async () => {
    setup("mainnet", consistent());
    m.getPriceChart.mockResolvedValue({
      network: "mainnet",
      points: [{ time: now - 86_400_000, usd: 200 }, { time: now - 60_000, usd: 160 }],
    });
    renderApp("/");
    expect(await screen.findByTestId("balance-change")).toHaveTextContent("−$75.00");
    expect(screen.getByTestId("balance-chart")).toHaveClass("balance-chart-down");
  });

  it("no_chart_on_devnet", async () => {
    setup("devnet", consistent());
    renderApp("/");
    await screen.findByTestId("total-usd");
    expect(screen.queryByTestId("balance-chart")).not.toBeInTheDocument();
    expect(m.getPriceChart).not.toHaveBeenCalled();
  });

  it("chart_failure_is_quiet", async () => {
    setup("mainnet", consistent());
    m.getPriceChart.mockRejectedValue({ kind: "RateLimited", message: "slow down" });
    renderApp("/");
    expect(await screen.findByText("24-hour price changes are unavailable right now.")).toBeInTheDocument();
  });
});
