import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as api from "../api";
import type { Settings } from "../api";
import { renderApp } from "../test/renderApp";
import { hasBackupReminder, setBackupReminder } from "../lib/backupReminder";
import { markLocked, STATUS_KEY } from "../lib/queryClient";
import { maskRpcUrl } from "./settings/mask";
import pkg from "../../package.json";

vi.mock("../api", async (importOriginal) =>
  (await import("../test/mockApi")).apiMockFactory(importOriginal),
);

const m = vi.mocked(api);

const WORDS = "abandon ability able about above absent absorb abstract absurd abuse access accident".split(" ");

function settings(over: Partial<Settings> = {}): Settings {
  return {
    autoLockMinutes: 15,
    rpcMainnet: "https://mainnet.helius-rpc.com/?api-key=SECRET-KEY-123",
    rpcDevnet: "https://api.devnet.solana.com",
    coingeckoKey: false,
    coingeckoPro: false,
    network: "devnet",
    depositNotifications: true,
    ...over,
  };
}

function setup(over: Partial<Settings> = {}) {
  m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: over.network ?? "devnet" });
  m.onLocked.mockResolvedValue(() => {});
  m.getSettings.mockResolvedValue(settings(over));
  m.listWallets.mockResolvedValue([{ id: "w1", name: "Main wallet", createdAt: 1, kind: "phrase" }]);
}

beforeEach(() => {
  vi.resetAllMocks();
  window.localStorage.clear();
});

async function revealWords(user: ReturnType<typeof userEvent.setup>) {
  m.revealPhrase.mockResolvedValue([...WORDS]);
  const wallet = await screen.findByRole("region", { name: "Main wallet" });
  await user.click(within(wallet).getByRole("button", { name: "Reveal recovery phrase" }));
  await user.type(within(wallet).getByLabelText("Password"), "hunter22hunter");
  await user.click(within(wallet).getByRole("button", { name: "Reveal" }));
  await within(wallet).findByRole("list", { name: "Recovery phrase" });
  return wallet;
}

describe("rpc masking", () => {
  it("masks_path_and_query", () => {
    expect(maskRpcUrl("https://mainnet.helius-rpc.com/?api-key=abc")).toBe("https://mainnet.helius-rpc.com/…");
    expect(maskRpcUrl("https://solana-mainnet.g.alchemy.com/v2/KEY")).toBe("https://solana-mainnet.g.alchemy.com/…");
    expect(maskRpcUrl("https://api.devnet.solana.com")).toBe("https://api.devnet.solana.com");
    expect(maskRpcUrl("https://api.devnet.solana.com/")).toBe("https://api.devnet.solana.com");
    expect(maskRpcUrl("https://user:pw@host.example/x")).toBe("https://host.example/…");
    expect(maskRpcUrl("not a url")).toBe("•••");
  });
});

describe("settings", () => {
  it("rpc_url_masked", async () => {
    setup();
    const { container } = renderApp("/settings");
    expect(await screen.findByText("https://mainnet.helius-rpc.com/…")).toBeInTheDocument();
    expect(container.innerHTML).not.toContain("SECRET-KEY-123");
  });

  it("rpc_edit_validates_https_and_saves", async () => {
    const user = userEvent.setup();
    setup();
    m.updateSettings.mockResolvedValue(settings({ rpcDevnet: "https://my.rpc.example/k" }));
    renderApp("/settings");
    const section = await screen.findByRole("region", { name: "RPC endpoints" });
    await user.click(within(section).getByRole("button", { name: "Edit devnet RPC URL" }));
    const input = within(section).getByLabelText("Devnet RPC URL");
    await user.clear(input);
    await user.type(input, "http://insecure.example");
    await user.click(within(section).getByRole("button", { name: "Save" }));
    expect(within(section).getByText("Use an https:// URL.")).toBeInTheDocument();
    expect(m.updateSettings).not.toHaveBeenCalled();
    await user.clear(input);
    await user.type(input, "https://my.rpc.example/k");
    await user.click(within(section).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(m.updateSettings).toHaveBeenCalledWith({ rpcDevnet: "https://my.rpc.example/k" }),
    );
  });

  it("mainnet_switch_requires_confirmation", async () => {
    const user = userEvent.setup();
    setup();
    m.setNetwork.mockResolvedValue(undefined);
    const { client } = renderApp("/settings");
    await user.click(await screen.findByRole("radio", { name: "Mainnet" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("Switch to mainnet? Transactions there use real funds.");
    expect(m.setNetwork).not.toHaveBeenCalled();

    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(m.setNetwork).not.toHaveBeenCalled();

    await user.click(screen.getByRole("radio", { name: "Mainnet" }));
    const spy = vi.spyOn(client, "invalidateQueries");
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "mainnet" });
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Switch to mainnet" }));
    await waitFor(() => expect(m.setNetwork).toHaveBeenCalledWith("mainnet"));
    await waitFor(() =>
      expect(spy.mock.calls.some(([f]) => !f || JSON.stringify(f?.queryKey) === JSON.stringify(STATUS_KEY))).toBe(true),
    );
  });

  it("devnet_switch_needs_no_confirmation", async () => {
    const user = userEvent.setup();
    setup({ network: "mainnet" });
    m.setNetwork.mockResolvedValue(undefined);
    renderApp("/settings");
    await user.click(await screen.findByRole("radio", { name: "Devnet" }));
    await waitFor(() => expect(m.setNetwork).toHaveBeenCalledWith("devnet"));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("auto_lock_range", async () => {
    const user = userEvent.setup();
    setup();
    m.updateSettings.mockResolvedValue(settings({ autoLockMinutes: 30 }));
    renderApp("/settings");
    const section = await screen.findByRole("region", { name: "Auto-lock" });
    const input = within(section).getByLabelText("Lock after (minutes)");
    await user.clear(input);
    await user.type(input, "121");
    await user.click(within(section).getByRole("button", { name: "Save" }));
    expect(within(section).getByText("Enter a number from 1 to 120.")).toBeInTheDocument();
    await user.clear(input);
    await user.type(input, "30");
    await user.click(within(section).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(m.updateSettings).toHaveBeenCalledWith({ autoLockMinutes: 30 }));
  });

  it("coingecko_key_never_rendered", async () => {
    const user = userEvent.setup();
    setup();
    m.setCoingeckoKey.mockResolvedValue(undefined);
    const { container } = renderApp("/settings");
    const section = await screen.findByRole("region", { name: "Prices" });
    const input = within(section).getByLabelText("CoinGecko API key");
    expect(input).toHaveAttribute("type", "password");
    await user.type(input, "CG-supersecret");
    await user.click(within(section).getByRole("checkbox", { name: "Pro plan key" }));
    m.getSettings.mockResolvedValue(settings({ coingeckoKey: true, coingeckoPro: true }));
    await user.click(within(section).getByRole("button", { name: "Save key" }));
    await waitFor(() => expect(m.setCoingeckoKey).toHaveBeenCalledWith("CG-supersecret", true));
    expect(await within(section).findByText("Key saved")).toBeInTheDocument();
    expect(input).toHaveValue("");
    expect(container.innerHTML).not.toContain("CG-supersecret");
  });

  it("coingecko_remove_key", async () => {
    const user = userEvent.setup();
    setup({ coingeckoKey: true });
    m.setCoingeckoKey.mockResolvedValue(undefined);
    renderApp("/settings");
    const section = await screen.findByRole("region", { name: "Prices" });
    await user.click(await within(section).findByRole("button", { name: "Remove key" }));
    await waitFor(() => expect(m.setCoingeckoKey).toHaveBeenCalledWith(null, false));
  });

  it("import_price_file", async () => {
    const user = userEvent.setup();
    setup();
    m.choosePriceFile.mockResolvedValue("C:\\prices.csv");
    m.importPriceFile.mockResolvedValue(42);
    renderApp("/settings");
    await user.click(await screen.findByRole("button", { name: "Import price file" }));
    await waitFor(() => expect(m.importPriceFile).toHaveBeenCalledWith("C:\\prices.csv"));
    expect(await screen.findByText(/Imported 42 prices/)).toBeInTheDocument();
  });

  it("reveal_words_cleared_on_hide_and_after_remount", async () => {
    const user = userEvent.setup();
    setup();
    const first = renderApp("/settings");
    const wallet = await revealWords(user);
    expect(within(wallet).getByText("abandon")).toBeInTheDocument();
    expect(within(wallet).getAllByRole("listitem")).toHaveLength(12);
    // the password form is gone once the words are shown
    expect(within(wallet).queryByLabelText("Password")).not.toBeInTheDocument();

    await user.click(within(wallet).getByRole("button", { name: "Hide" }));
    expect(screen.queryByText("abandon")).not.toBeInTheDocument();

    // reveal again, then unmount and remount: nothing survives
    await user.click(within(wallet).getByRole("button", { name: "Reveal recovery phrase" }));
    await user.type(within(wallet).getByLabelText("Password"), "hunter22hunter");
    await user.click(within(wallet).getByRole("button", { name: "Reveal" }));
    await within(wallet).findByText("abandon");
    first.unmount();

    const second = renderApp("/settings");
    await screen.findByRole("region", { name: "Main wallet" });
    expect(screen.queryByText("abandon")).not.toBeInTheDocument();
    expect(second.container.innerHTML).not.toContain("abandon");
    // never cached in react-query
    const cached = JSON.stringify(first.client.getQueryCache().getAll().map((q) => q.state.data));
    expect(cached).not.toContain("abandon");
    expect(m.revealPhrase).toHaveBeenCalledTimes(2);
  });

  it("reveal_words_cleared_on_lock", async () => {
    const user = userEvent.setup();
    setup();
    const { client } = renderApp("/settings");
    await revealWords(user);
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: false, network: "devnet" });
    await act(async () => markLocked(client));
    await waitFor(() => expect(screen.queryByText("abandon")).not.toBeInTheDocument());
    expect(document.body.innerHTML).not.toContain("abandon");
  });

  it("mark_as_backed_up_clears_reminder", async () => {
    const user = userEvent.setup();
    setup();
    setBackupReminder("w1");
    renderApp("/settings");
    const wallet = await screen.findByRole("region", { name: "Main wallet" });
    expect(within(wallet).queryByRole("button", { name: "Mark as backed up" })).not.toBeInTheDocument();
    await revealWords(user);
    await user.click(within(wallet).getByRole("button", { name: "Mark as backed up" }));
    expect(hasBackupReminder("w1")).toBe(false);
    expect(within(wallet).queryByRole("button", { name: "Mark as backed up" })).not.toBeInTheDocument();
  });

  it("no_mark_button_without_reminder", async () => {
    const user = userEvent.setup();
    setup();
    renderApp("/settings");
    const wallet = await revealWords(user);
    expect(within(wallet).queryByRole("button", { name: "Mark as backed up" })).not.toBeInTheDocument();
  });

  it("reveal_wrong_password_shows_error", async () => {
    const user = userEvent.setup();
    setup();
    m.revealPhrase.mockRejectedValue({ kind: "WrongPassword", message: "wrong" });
    renderApp("/settings");
    const wallet = await screen.findByRole("region", { name: "Main wallet" });
    await user.click(within(wallet).getByRole("button", { name: "Reveal recovery phrase" }));
    await user.type(within(wallet).getByLabelText("Password"), "nope");
    await user.click(within(wallet).getByRole("button", { name: "Reveal" }));
    expect(await within(wallet).findByText("Incorrect password.")).toBeInTheDocument();
  });

  it("scan_for_accounts_shows_results", async () => {
    const user = userEvent.setup();
    setup();
    m.rescanWallet.mockResolvedValue([
      { address: "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU", walletId: "w1", derivationPath: "m/44'/501'/0'/0'", name: "Account 1", hidden: false },
    ]);
    renderApp("/settings");
    const wallet = await screen.findByRole("region", { name: "Main wallet" });
    await user.click(within(wallet).getByRole("button", { name: "Scan for accounts" }));
    expect(m.rescanWallet).toHaveBeenCalledWith("w1");
    expect(await within(wallet).findByText(/Found 1 account/)).toBeInTheDocument();
  });

  it("scan_results_name_imported_keys", async () => {
    const user = userEvent.setup();
    setup();
    m.rescanWallet.mockResolvedValue([
      { address: "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU", walletId: "w1", derivationPath: "imported-key", name: "Account 1", hidden: false },
    ]);
    renderApp("/settings");
    const wallet = await screen.findByRole("region", { name: "Main wallet" });
    await user.click(within(wallet).getByRole("button", { name: "Scan for accounts" }));
    expect(await within(wallet).findByText("Imported key")).toBeInTheDocument();
    expect(within(wallet).queryByText("imported-key")).not.toBeInTheDocument();
  });

  it("remove_wallet_requires_REMOVE_and_password", async () => {
    const user = userEvent.setup();
    setup();
    m.removeWallet.mockResolvedValue(undefined);
    renderApp("/settings");
    const wallet = await screen.findByRole("region", { name: "Main wallet" });
    await user.click(within(wallet).getByRole("button", { name: "Remove wallet" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent(
      "Make sure you have this wallet's recovery phrase. Without it, funds in this wallet cannot be recovered.",
    );
    const confirm = within(dialog).getByRole("button", { name: "Remove wallet" });
    expect(confirm).toBeDisabled();
    await user.type(within(dialog).getByLabelText("Type REMOVE to confirm"), "remove");
    await user.type(within(dialog).getByLabelText("Password"), "hunter22hunter");
    expect(confirm).toBeDisabled();
    await user.clear(within(dialog).getByLabelText("Type REMOVE to confirm"));
    await user.type(within(dialog).getByLabelText("Type REMOVE to confirm"), "REMOVE");
    expect(confirm).toBeEnabled();
    await user.click(confirm);
    await waitFor(() => expect(m.removeWallet).toHaveBeenCalledWith("w1", "hunter22hunter"));
  });

  it("change_password_validates", async () => {
    const user = userEvent.setup();
    setup();
    m.changePassword.mockResolvedValue(undefined);
    renderApp("/settings");
    const section = await screen.findByRole("region", { name: "Security" });
    await user.type(within(section).getByLabelText("Current password"), "oldpassword");
    await user.type(within(section).getByLabelText("New password"), "short");
    await user.type(within(section).getByLabelText("Confirm new password"), "short");
    await user.click(within(section).getByRole("button", { name: "Change password" }));
    expect(within(section).getByText("Use at least 8 characters.")).toBeInTheDocument();
    await user.clear(within(section).getByLabelText("New password"));
    await user.type(within(section).getByLabelText("New password"), "newpassword1");
    await user.clear(within(section).getByLabelText("Confirm new password"));
    await user.type(within(section).getByLabelText("Confirm new password"), "newpassword2");
    await user.click(within(section).getByRole("button", { name: "Change password" }));
    expect(within(section).getByText("The passwords don't match.")).toBeInTheDocument();
    expect(m.changePassword).not.toHaveBeenCalled();
    await user.clear(within(section).getByLabelText("Confirm new password"));
    await user.type(within(section).getByLabelText("Confirm new password"), "newpassword1");
    await user.click(within(section).getByRole("button", { name: "Change password" }));
    await waitFor(() => expect(m.changePassword).toHaveBeenCalledWith("oldpassword", "newpassword1"));
    expect(await within(section).findByText("Password changed.")).toBeInTheDocument();
    expect(within(section).getByLabelText("Current password")).toHaveValue("");
  });

  it("shows_app_version", async () => {
    setup();
    renderApp("/settings");
    const section = await screen.findByRole("region", { name: "About" });
    expect(within(section).getByText(`SOL Wallet · Version ${pkg.version}`)).toBeInTheDocument();
  });

  it("credits_the_author_with_links", async () => {
    const user = userEvent.setup();
    setup();
    m.openCreditLink.mockResolvedValue(undefined);
    renderApp("/settings");
    const section = await screen.findByRole("region", { name: "About" });
    expect(within(section).getByText("Made by Zerocu")).toBeInTheDocument();
    await user.click(within(section).getByRole("button", { name: "GitHub ↗" }));
    expect(m.openCreditLink).toHaveBeenLastCalledWith("github");
    await user.click(within(section).getByRole("button", { name: "zend.direct ↗" }));
    expect(m.openCreditLink).toHaveBeenLastCalledWith("website");
  });
});

describe("settings fix round 1", () => {
  it("rpc_test_saved_url", async () => {
    const user = userEvent.setup();
    setup();
    m.testRpc.mockResolvedValue(123);
    const { container } = renderApp("/settings");
    const section = await screen.findByRole("region", { name: "RPC endpoints" });
    await user.click(within(section).getByRole("button", { name: "Test mainnet RPC URL" }));
    expect(m.testRpc).toHaveBeenCalledWith(
      "mainnet",
      "https://mainnet.helius-rpc.com/?api-key=SECRET-KEY-123",
    );
    expect(await within(section).findByText("Connected (123 ms)")).toBeInTheDocument();
    expect(container.innerHTML).not.toContain("SECRET-KEY-123");
  });

  it("rpc_test_edited_url_and_error", async () => {
    const user = userEvent.setup();
    setup();
    m.testRpc.mockRejectedValue({ kind: "Rpc", message: "http status 401" });
    renderApp("/settings");
    const section = await screen.findByRole("region", { name: "RPC endpoints" });
    await user.click(within(section).getByRole("button", { name: "Edit devnet RPC URL" }));
    const input = within(section).getByLabelText("Devnet RPC URL");
    await user.clear(input);
    await user.type(input, "ftp://nope");
    await user.click(within(section).getByRole("button", { name: "Test devnet RPC URL" }));
    expect(within(section).getByText("Use an https:// URL.")).toBeInTheDocument();
    expect(m.testRpc).not.toHaveBeenCalled();
    await user.clear(input);
    await user.type(input, "https://new.rpc.example/k");
    await user.click(within(section).getByRole("button", { name: "Test devnet RPC URL" }));
    expect(m.testRpc).toHaveBeenCalledWith("devnet", "https://new.rpc.example/k");
    expect(await within(section).findByText(/http status 401/)).toBeInTheDocument();
    expect(m.updateSettings).not.toHaveBeenCalled();
  });

  it("rpc_network_mismatch_is_explained", async () => {
    const user = userEvent.setup();
    setup();
    m.updateSettings.mockRejectedValue({
      kind: "RpcNetworkMismatch",
      message: "this RPC endpoint is not devnet",
      network: "devnet",
    });
    renderApp("/settings");
    const section = await screen.findByRole("region", { name: "RPC endpoints" });
    await user.click(within(section).getByRole("button", { name: "Edit devnet RPC URL" }));
    const input = within(section).getByLabelText("Devnet RPC URL");
    await user.clear(input);
    await user.type(input, "https://mainnet.example/k");
    await user.click(within(section).getByRole("button", { name: "Save" }));
    expect(
      await within(section).findByText(
        "This RPC endpoint is not Devnet. Check the RPC URL in Settings.",
      ),
    ).toBeInTheDocument();
  });

  it("change_password_failure_clears_all_fields", async () => {
    const user = userEvent.setup();
    setup();
    m.changePassword.mockRejectedValue({ kind: "WrongPassword", message: "wrong" });
    renderApp("/settings");
    const section = await screen.findByRole("region", { name: "Security" });
    await user.type(within(section).getByLabelText("Current password"), "oldpassword");
    await user.type(within(section).getByLabelText("New password"), "newpassword1");
    await user.type(within(section).getByLabelText("Confirm new password"), "newpassword1");
    await user.click(within(section).getByRole("button", { name: "Change password" }));
    expect(await within(section).findByText("Incorrect password.")).toBeInTheDocument();
    expect(within(section).getByLabelText("Current password")).toHaveValue("");
    expect(within(section).getByLabelText("New password")).toHaveValue("");
    expect(within(section).getByLabelText("Confirm new password")).toHaveValue("");
  });
});

const SECRET_KEY =
  "4Z7cXSyeFR8wNGMVXUE1TwtKn5D5Vu7FzEv69dokLv7KrQk7h6pu4LF8ZRR9yQBhc7uSM6RTTZtU1fmaxiNrxXrs";

function setupKeyWallet() {
  setup();
  m.listWallets.mockResolvedValue([
    { id: "w2", name: "Phantom key", createdAt: 2, kind: "privateKey" },
  ]);
}

describe("settings: private-key wallets", () => {
  it("key_wallet_controls", async () => {
    const user = userEvent.setup();
    setupKeyWallet();
    renderApp("/settings");
    const wallet = await screen.findByRole("region", { name: "Phantom key" });
    expect(within(wallet).getByRole("button", { name: "Reveal private key" })).toBeInTheDocument();
    expect(within(wallet).queryByRole("button", { name: "Reveal recovery phrase" })).not.toBeInTheDocument();
    expect(within(wallet).queryByRole("button", { name: "Scan for accounts" })).not.toBeInTheDocument();

    await user.click(within(wallet).getByRole("button", { name: "Remove wallet" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent(
      "Make sure you have this wallet's private key. Without it, funds in this wallet cannot be recovered.",
    );
    expect(dialog).not.toHaveTextContent("recovery phrase");
  });

  it("reveal_private_key_hide_clears", async () => {
    const user = userEvent.setup();
    setupKeyWallet();
    m.revealPrivateKey.mockResolvedValue(SECRET_KEY);
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    const first = renderApp("/settings");
    const wallet = await screen.findByRole("region", { name: "Phantom key" });

    await user.click(within(wallet).getByRole("button", { name: "Reveal private key" }));
    const pw = within(wallet).getByLabelText("Password");
    await user.type(pw, "hunter22hunter");
    await user.click(within(wallet).getByRole("button", { name: "Reveal" }));
    const shown = await within(wallet).findByText(SECRET_KEY);
    expect(m.revealPrivateKey).toHaveBeenCalledWith("w2", "hunter22hunter");
    expect(shown).toHaveClass("mono");
    expect(shown).toHaveClass("break-all");
    expect(
      within(wallet).getByText(
        "Anyone with this key controls this wallet's funds. Windows clipboard history may keep a copy.",
      ),
    ).toBeInTheDocument();
    expect(within(wallet).getByText(/cleared from the clipboard after 60 seconds/)).toBeInTheDocument();
    expect(within(wallet).queryByLabelText("Password")).not.toBeInTheDocument();

    await user.click(within(wallet).getByRole("button", { name: "Copy" }));
    expect(writeText).toHaveBeenCalledWith(SECRET_KEY);

    await user.click(within(wallet).getByRole("button", { name: "Hide" }));
    expect(document.body.innerHTML).not.toContain(SECRET_KEY);

    // Reveal again, then lock: gone, and never in the query cache.
    await user.click(within(wallet).getByRole("button", { name: "Reveal private key" }));
    await user.type(within(wallet).getByLabelText("Password"), "hunter22hunter");
    await user.click(within(wallet).getByRole("button", { name: "Reveal" }));
    await within(wallet).findByText(SECRET_KEY);
    const cached = JSON.stringify(first.client.getQueryCache().getAll().map((q) => q.state.data));
    expect(cached).not.toContain(SECRET_KEY);
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: false, network: "devnet" });
    await act(async () => markLocked(first.client));
    await waitFor(() => expect(document.body.innerHTML).not.toContain(SECRET_KEY));
  });
});

describe("settings: notifications", () => {
  it("deposit_notifications_toggle_saves", async () => {
    setup();
    m.updateSettings.mockResolvedValue(settings({ depositNotifications: false }));
    const user = userEvent.setup();
    renderApp("/settings");
    const box = await screen.findByLabelText("Show a desktop notification when a deposit arrives");
    expect(box).toBeChecked();
    await user.click(box);
    expect(m.updateSettings).toHaveBeenCalledWith({ depositNotifications: false });
    await waitFor(() => expect(box).not.toBeChecked());
  });
});

describe("settings: pin", () => {
  it("set_pin_validates_and_saves", async () => {
    setup();
    m.setPin.mockResolvedValue(undefined);
    const user = userEvent.setup();
    renderApp("/settings");
    const card = await screen.findByRole("region", { name: "PIN" });
    await user.click(within(card).getByRole("button", { name: "Set PIN" }));
    await user.type(within(card).getByLabelText("Password"), "hunter22hunter");
    await user.type(within(card).getByLabelText("PIN"), "12");
    await user.click(within(card).getByRole("button", { name: "Save PIN" }));
    expect(await within(card).findByText("Use 4 to 8 digits.")).toBeInTheDocument();
    await user.type(within(card).getByLabelText("PIN"), "34");
    await user.type(within(card).getByLabelText("Confirm PIN"), "1235");
    await user.click(within(card).getByRole("button", { name: "Save PIN" }));
    expect(await within(card).findByText("The PINs don't match.")).toBeInTheDocument();
    await user.clear(within(card).getByLabelText("Confirm PIN"));
    await user.type(within(card).getByLabelText("Confirm PIN"), "1234");
    await user.click(within(card).getByRole("button", { name: "Save PIN" }));
    expect(m.setPin).toHaveBeenCalledWith("hunter22hunter", "1234");
    expect(await within(card).findByText("PIN set.")).toBeInTheDocument();
  });

  it("remove_pin_needs_the_password", async () => {
    setup();
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "devnet", pinSet: true });
    m.removePin.mockRejectedValueOnce({ kind: "WrongPassword", message: "wrong password" });
    m.removePin.mockResolvedValueOnce(undefined);
    const user = userEvent.setup();
    renderApp("/settings");
    const card = await screen.findByRole("region", { name: "PIN" });
    await user.click(within(card).getByRole("button", { name: "Remove PIN" }));
    await user.type(within(card).getByLabelText("Password"), "nope nope");
    await user.click(within(card).getByRole("button", { name: "Remove PIN" }));
    expect(await within(card).findByText("Incorrect password.")).toBeInTheDocument();
    await user.type(within(card).getByLabelText("Password"), "hunter22hunter");
    await user.click(within(card).getByRole("button", { name: "Remove PIN" }));
    expect(m.removePin).toHaveBeenLastCalledWith("hunter22hunter");
    expect(await within(card).findByText("PIN removed.")).toBeInTheDocument();
  });
});
