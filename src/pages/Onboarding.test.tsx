import { beforeEach, describe, expect, it, vi } from "vitest";
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as api from "../api";
import { renderApp } from "../test/renderApp";

vi.mock("../api", async (importOriginal) =>
  (await import("../test/mockApi")).apiMockFactory(importOriginal),
);

const m = vi.mocked(api);

const WORDS = [
  "abandon", "ability", "able", "about", "above", "absent",
  "absorb", "abstract", "absurd", "abuse", "access", "accident",
];

beforeEach(() => {
  vi.resetAllMocks();
  localStorage.clear();
  m.appStatus.mockResolvedValue({ initialized: false, unlocked: false, network: "mainnet" });
  m.initialize.mockResolvedValue(undefined);
  m.onLocked.mockResolvedValue(() => {});
  m.onDiscoveryProgress.mockResolvedValue(() => {});
  m.beginNewWallet.mockResolvedValue({ pendingId: "p1", words: [...WORDS] });
  m.confirmNewWallet.mockResolvedValue({ id: "w1", name: "Main wallet", createdAt: 1, kind: "phrase" });
  m.listWallets.mockResolvedValue([]);
});

async function passPasswordStep(user: ReturnType<typeof userEvent.setup>) {
  await user.type(await screen.findByLabelText("Password"), "correct horse");
  await user.type(screen.getByLabelText("Confirm password"), "correct horse");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  await screen.findByRole("heading", { name: "Set up your wallet" });
}

/** Reads the quiz positions from the field labels ("Word #4"). */
function quizFields() {
  return screen.getAllByLabelText(/^Word #\d+$/).map((el) => {
    const label = document.querySelector(`label[for="${el.id}"]`)!.textContent!;
    return { el, position: Number(label.replace("Word #", "")) };
  });
}

describe("Onboarding", () => {
  it("password_mismatch_blocks_continue", async () => {
    const user = userEvent.setup();
    renderApp("/onboarding");

    await user.type(await screen.findByLabelText("Password"), "correct horse");
    await user.type(screen.getByLabelText("Confirm password"), "correct horsf");

    expect(screen.getByText("Passwords do not match.")).toBeInTheDocument();
    const cont = screen.getByRole("button", { name: "Continue" });
    expect(cont).toBeDisabled();
    await user.click(cont);
    expect(m.initialize).not.toHaveBeenCalled();
  });

  it("short_password_blocks_continue", async () => {
    const user = userEvent.setup();
    renderApp("/onboarding");
    await user.type(await screen.findByLabelText("Password"), "short");
    await user.type(screen.getByLabelText("Confirm password"), "short");
    expect(screen.getByRole("button", { name: "Continue" })).toBeDisabled();
  });

  it("quiz_blocks_wrong_words", async () => {
    const user = userEvent.setup();
    renderApp("/onboarding");
    await passPasswordStep(user);
    expect(m.initialize).toHaveBeenCalledWith("correct horse");

    await user.click(screen.getByRole("button", { name: "Create a new wallet" }));
    const grid = await screen.findByRole("list", { name: "Recovery phrase" });
    expect(within(grid).getAllByRole("listitem")).toHaveLength(12);
    expect(
      screen.getByText(
        "Write these down. Anyone with them controls your funds. They are the only way to recover this wallet.",
      ),
    ).toBeInTheDocument();

    const next = screen.getByRole("button", { name: "Continue to check" });
    expect(next).toBeDisabled();
    await user.click(screen.getByLabelText("I have written these down"));
    await user.click(next);

    const fields = quizFields();
    expect(fields).toHaveLength(3);
    expect(new Set(fields.map((f) => f.position)).size).toBe(3);

    // Wrong words: blocked.
    for (const f of fields) await user.type(f.el, "wrong");
    await user.click(screen.getByRole("button", { name: "Confirm" }));
    expect(await screen.findByText(/don't match/)).toBeInTheDocument();
    expect(m.confirmNewWallet).not.toHaveBeenCalled();

    // Correct words (case/whitespace-insensitive): confirmed.
    for (const f of fields) {
      await user.clear(f.el);
      await user.type(f.el, `  ${WORDS[f.position - 1].toUpperCase()} `);
    }
    await user.click(screen.getByRole("button", { name: "Confirm" }));
    await waitFor(() => expect(m.confirmNewWallet).toHaveBeenCalledWith("p1", "Main wallet"));
    expect(localStorage.getItem("backup_reminder:w1")).toBeNull();
  });

  it("skip_sets_backup_reminder", async () => {
    const user = userEvent.setup();
    renderApp("/onboarding");
    await passPasswordStep(user);
    await user.click(screen.getByRole("button", { name: "Create a new wallet" }));
    await screen.findByRole("list", { name: "Recovery phrase" });
    await user.click(screen.getByRole("button", { name: "Skip for now" }));
    await waitFor(() => expect(m.confirmNewWallet).toHaveBeenCalled());
    await waitFor(() => expect(localStorage.getItem("backup_reminder:w1")).toBe("1"));
  });

  it("import_shows_found_accounts", async () => {
    const user = userEvent.setup();
    m.importWallet.mockResolvedValue({
      wallet: { id: "w2", name: "Imported", createdAt: 1, kind: "phrase" },
      accounts: [
        {
          address: "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU",
          walletId: "w2",
          derivationPath: "m/44'/501'/0'/0'",
          name: "Imported 1",
          hidden: false,
        },
        {
          address: "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM",
          walletId: "w2",
          derivationPath: "m/44'/501'/1'/0'",
          name: "Imported 2",
          hidden: false,
        },
      ],
      skipped: [],
    });
    renderApp("/onboarding");
    await passPasswordStep(user);

    await user.click(screen.getByRole("button", { name: "Import an existing wallet" }));
    const name = screen.getByLabelText("Wallet name");
    await user.clear(name);
    await user.type(name, "Imported");
    await user.type(screen.getByLabelText("Recovery phrase"), `  ${WORDS.join("   ").toUpperCase()} `);
    await user.click(screen.getByRole("button", { name: "Import" }));

    expect(await screen.findByText("Imported 1")).toBeInTheDocument();
    expect(screen.getByText("Imported 2")).toBeInTheDocument();
    expect(screen.getByText("7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU")).toBeInTheDocument();
    expect(screen.getByText(/2 accounts found/)).toBeInTheDocument();
    expect(m.importWallet).toHaveBeenCalledWith(WORDS.join(" "), "Imported");
    expect(screen.queryByText(/already in the app as an imported key/)).not.toBeInTheDocument();
  });

  it("import_reports_accounts_held_by_imported_keys", async () => {
    const user = userEvent.setup();
    m.importWallet.mockResolvedValue({
      wallet: { id: "w2", name: "Imported", createdAt: 1, kind: "phrase" },
      accounts: [],
      skipped: [{ address: "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU", derivationPath: "m/44'/501'/0'/0'" }],
    });
    renderApp("/onboarding");
    await passPasswordStep(user);
    await user.click(screen.getByRole("button", { name: "Import an existing wallet" }));
    await user.type(screen.getByLabelText("Recovery phrase"), WORDS.join(" "));
    await user.click(screen.getByRole("button", { name: "Import" }));

    expect(await screen.findByText(/0 accounts found/)).toBeInTheDocument();
    expect(
      screen.getByText("Account 1 (m/44'/501'/0'/0') is already in the app as an imported key."),
    ).toBeInTheDocument();
  });

  it("import_failure_and_back_clear_phrase", async () => {
    const user = userEvent.setup();
    m.importWallet.mockRejectedValue({ kind: "InvalidPhrase", message: "Invalid recovery phrase." });
    renderApp("/onboarding");
    await passPasswordStep(user);
    await user.click(screen.getByRole("button", { name: "Import an existing wallet" }));

    await user.type(screen.getByLabelText("Recovery phrase"), WORDS.join(" "));
    await user.click(screen.getByRole("button", { name: "Import" }));
    expect(await screen.findByText("Invalid recovery phrase.")).toBeInTheDocument();
    expect(screen.getByLabelText("Recovery phrase")).toHaveValue("");

    await user.type(screen.getByLabelText("Recovery phrase"), WORDS.join(" "));
    await user.click(screen.getByRole("button", { name: "Back" }));
    await user.click(screen.getByRole("button", { name: "Import an existing wallet" }));
    expect(screen.getByLabelText("Recovery phrase")).toHaveValue("");
  });

  it("import_copy_says_mainnet_on_devnet", async () => {
    const user = userEvent.setup();
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "devnet" });
    renderApp("/onboarding");
    await user.click(await screen.findByRole("button", { name: "Import an existing wallet" }));
    expect(
      screen.getByText(
        "Accounts are discovered on Solana mainnet, whichever network the app is using. This can take a minute.",
      ),
    ).toBeInTheDocument();
  });
});

const KEY =
  "4Z7cXSyeFR8wNGMVXUE1TwtKn5D5Vu7FzEv69dokLv7KrQk7h6pu4LF8ZRR9yQBhc7uSM6RTTZtU1fmaxiNrxXrs";
const KEY_ADDR = "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU";

async function openKeyImport(user: ReturnType<typeof userEvent.setup>) {
  m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "mainnet" });
  renderApp("/onboarding");
  await user.click(await screen.findByRole("button", { name: "Import an existing wallet" }));
  await user.click(screen.getByRole("button", { name: "Private key" }));
  return screen.getByLabelText("Private key") as HTMLInputElement;
}

describe("Onboarding: private key", () => {
  it("import_private_key_flow", async () => {
    const user = userEvent.setup();
    m.importPrivateKey.mockResolvedValue({
      wallet: { id: "w3", name: "Phantom", createdAt: 1, kind: "privateKey" },
      account: {
        address: KEY_ADDR,
        walletId: "w3",
        derivationPath: "imported-key",
        name: "Phantom",
        hidden: false,
      },
    });
    const field = await openKeyImport(user);
    expect(screen.getByRole("button", { name: "Private key" })).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.getByText(
        "Paste a private key exported from Phantom or Solflare, or the contents of a Solana CLI keypair file ([12, 34, …]).",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText("Recovery phrase")).not.toBeInTheDocument();
    // Hidden by default, never autocompleted or spell-checked.
    expect(field).toHaveAttribute("type", "password");
    expect(field).toHaveAttribute("autocomplete", "off");
    expect(field).toHaveAttribute("spellcheck", "false");
    await user.click(screen.getByRole("button", { name: "Show" }));
    expect(field).toHaveAttribute("type", "text");
    await user.click(screen.getByRole("button", { name: "Hide" }));
    expect(field).toHaveAttribute("type", "password");

    const name = screen.getByLabelText("Wallet name");
    await user.clear(name);
    await user.type(name, "Phantom");
    await user.click(field);
    await user.paste(`  ${KEY}\n`);
    await user.click(screen.getByRole("button", { name: "Import" }));

    expect(await screen.findByRole("heading", { name: "Wallet imported" })).toBeInTheDocument();
    expect(m.importPrivateKey).toHaveBeenCalledWith(KEY, "Phantom");
    expect(m.importWallet).not.toHaveBeenCalled();
    const list = screen.getByRole("list", { name: "Accounts found" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(1);
    expect(within(list).getByText(KEY_ADDR)).toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain(KEY);
  });

  it("private_key_cleared_after_attempt_and_back", async () => {
    const user = userEvent.setup();
    m.importPrivateKey.mockRejectedValue({ kind: "InvalidPrivateKey", message: "invalid private key" });
    const field = await openKeyImport(user);
    await user.click(field);
    await user.paste("[12, 34, 56]");
    await user.click(screen.getByRole("button", { name: "Show" }));
    await user.click(screen.getByRole("button", { name: "Import" }));
    expect(
      await screen.findByText("That doesn't look like a valid Solana private key."),
    ).toBeInTheDocument();
    // Cleared after the attempt, and hidden again.
    expect(screen.getByLabelText("Private key")).toHaveValue("");
    expect(screen.getByLabelText("Private key")).toHaveAttribute("type", "password");

    // Switching to the phrase tab clears it too.
    await user.click(screen.getByLabelText("Private key"));
    await user.paste(KEY);
    await user.click(screen.getByRole("button", { name: "Recovery phrase" }));
    await user.click(screen.getByRole("button", { name: "Private key" }));
    expect(screen.getByLabelText("Private key")).toHaveValue("");

    // And Back.
    await user.click(screen.getByLabelText("Private key"));
    await user.paste(KEY);
    await user.click(screen.getByRole("button", { name: "Back" }));
    expect(document.body.innerHTML).not.toContain(KEY);
    await user.click(screen.getByRole("button", { name: "Import an existing wallet" }));
    await user.click(screen.getByRole("button", { name: "Private key" }));
    expect(screen.getByLabelText("Private key")).toHaveValue("");
  });

  it("invalid_key_message", async () => {
    const user = userEvent.setup();
    const field = await openKeyImport(user);
    const cases: [string, string][] = [
      ["LooksLikeAddress", "That looks like a wallet address, not a private key."],
      ["DuplicateWallet", "This address is already in the app."],
      ["InvalidPrivateKey", "That doesn't look like a valid Solana private key."],
    ];
    for (const [kind, text] of cases) {
      m.importPrivateKey.mockRejectedValueOnce({ kind, message: "x" });
      await user.click(field);
      await user.paste(KEY);
      await user.click(screen.getByRole("button", { name: "Import" }));
      expect(await screen.findByText(text)).toBeInTheDocument();
    }
  });
});
