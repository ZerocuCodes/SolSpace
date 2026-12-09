import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { QueryClient } from "@tanstack/react-query";
import * as api from "./api";
import { renderApp } from "./test/renderApp";
import { STATUS_KEY } from "./lib/queryClient";

vi.mock("./api", async (importOriginal) =>
  (await import("./test/mockApi")).apiMockFactory(importOriginal),
);

const m = vi.mocked(api);
let lockedCb: (() => void) | null = null;

beforeEach(() => {
  vi.resetAllMocks();
  lockedCb = null;
  m.onLocked.mockImplementation(async (cb) => {
    lockedCb = cb;
    return () => {};
  });
  m.lock.mockResolvedValue(undefined);
  m.listWallets.mockResolvedValue([{ id: "w1", name: "Main", createdAt: 1, kind: "phrase" }]);
  m.listAccounts.mockResolvedValue([]);
  m.getPortfolio.mockImplementation(async () => ({
    network: (await m.appStatus()).network,
    accounts: [],
    totalUsd: 0,
    solUsd: null,
  }));
});

describe("app status routing", () => {
  it("uninitialized_goes_to_onboarding", async () => {
    m.appStatus.mockResolvedValue({ initialized: false, unlocked: false, network: "mainnet" });
    renderApp("/dashboard");
    expect(await screen.findByRole("heading", { name: "Create a password" })).toBeInTheDocument();
  });

  it("locked_goes_to_unlock", async () => {
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: false, network: "mainnet" });
    renderApp("/dashboard");
    expect(await screen.findByLabelText("Password")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Unlock" })).toBeInTheDocument();
  });

  it("unlocked_shows_shell_with_network_badge", async () => {
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "mainnet" });
    renderApp("/");
    expect(await screen.findByRole("heading", { name: "Dashboard" })).toBeInTheDocument();
    for (const name of ["Dashboard", "Receive", "Send", "Ledger", "Settings"]) {
      expect(screen.getByRole("link", { name })).toBeInTheDocument();
    }
    expect(screen.getByText("MAINNET")).toHaveClass("badge-mainnet");
  });

  it("devnet_badge_is_grey", async () => {
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "devnet" });
    renderApp("/dashboard");
    expect(await screen.findByText("DEVNET")).toHaveClass("badge-devnet");
  });
});

describe("activity reporting", () => {
  it("shell_reports_input_throttled_to_once_per_30s", async () => {
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "mainnet" });
    m.userActivity.mockResolvedValue(undefined);
    let now = 1_000_000;
    const spy = vi.spyOn(Date, "now").mockImplementation(() => now);
    try {
      renderApp("/dashboard");
      await screen.findByRole("heading", { name: "Dashboard" });
      expect(m.userActivity).not.toHaveBeenCalled();
      for (let i = 0; i < 5; i++) {
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "a" }));
        window.dispatchEvent(new Event("pointerdown"));
        window.dispatchEvent(new Event("wheel"));
        now += 1_000;
      }
      expect(m.userActivity).toHaveBeenCalledTimes(1);
      now += 30_000;
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "b" }));
      expect(m.userActivity).toHaveBeenCalledTimes(2);
    } finally {
      spy.mockRestore();
    }
  });
});

describe("unlock", () => {
  it("wrong_password_shows_generic_error", async () => {
    const user = userEvent.setup();
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: false, network: "mainnet" });
    m.unlock.mockRejectedValue({ kind: "WrongPassword", message: "wrong password" });
    renderApp("/unlock");
    await user.type(await screen.findByLabelText("Password"), "nope nope");
    await user.click(screen.getByRole("button", { name: "Unlock" }));
    expect(await screen.findByText("Incorrect password.")).toBeInTheDocument();
  });

  it("correct_password_opens_dashboard", async () => {
    const user = userEvent.setup();
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: false, network: "mainnet" });
    m.unlock.mockImplementation(async () => {
      m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "mainnet" });
    });
    renderApp("/unlock");
    await user.type(await screen.findByLabelText("Password"), "correct horse");
    await user.click(screen.getByRole("button", { name: "Unlock" }));
    expect(await screen.findByRole("heading", { name: "Dashboard" })).toBeInTheDocument();
  });

  it("unlock_without_wallets_resumes_onboarding", async () => {
    const user = userEvent.setup();
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: false, network: "mainnet" });
    m.unlock.mockImplementation(async () => {
      m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "mainnet" });
    });
    m.listWallets.mockResolvedValue([]);
    renderApp("/unlock");
    await user.type(await screen.findByLabelText("Password"), "correct horse");
    await user.click(screen.getByRole("button", { name: "Unlock" }));
    expect(await screen.findByRole("heading", { name: "Set up your wallet" })).toBeInTheDocument();
  });
});

const UNLOCKED = { initialized: true, unlocked: true, network: "mainnet" } as const;
const LOCKED = { initialized: true, unlocked: false, network: "mainnet" } as const;

/** Refetch app_status from the (mocked) backend, as a remount or focus would. */
async function refetchStatus(client: QueryClient) {
  await act(async () => {
    await client.refetchQueries({ queryKey: STATUS_KEY }).catch(() => {});
    // react-query batches observer notifications on a timer; let them render.
    await new Promise((r) => setTimeout(r, 20));
  });
}

describe("lock handling", () => {
  beforeEach(() => {
    m.appStatus.mockResolvedValue({ ...UNLOCKED });
  });

  it("locked_event_shows_unlock", async () => {
    const { client } = renderApp("/dashboard");
    await screen.findByRole("heading", { name: "Dashboard" });
    await waitFor(() => expect(lockedCb).not.toBeNull());
    m.appStatus.mockResolvedValue({ ...LOCKED });
    act(() => lockedCb!());
    expect(await screen.findByRole("button", { name: "Unlock" })).toBeInTheDocument();
    await refetchStatus(client);
    expect(screen.getByRole("button", { name: "Unlock" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Dashboard" })).not.toBeInTheDocument();
  });

  it("locked_error_shows_unlock", async () => {
    const { client } = renderApp("/dashboard");
    await screen.findByRole("heading", { name: "Dashboard" });
    m.appStatus.mockResolvedValue({ ...LOCKED });
    await act(async () => {
      await client
        .fetchQuery({
          queryKey: ["portfolio"],
          queryFn: () => Promise.reject({ kind: "Locked", message: "locked" }),
        })
        .catch(() => {});
    });
    expect(await screen.findByRole("button", { name: "Unlock" })).toBeInTheDocument();
    await refetchStatus(client);
    expect(screen.getByRole("button", { name: "Unlock" })).toBeInTheDocument();
  });

  it("lock_button_locks", async () => {
    const user = userEvent.setup();
    m.lock.mockImplementation(async () => {
      m.appStatus.mockResolvedValue({ ...LOCKED });
    });
    const { client } = renderApp("/dashboard");
    await user.click(await screen.findByRole("button", { name: "Lock" }));
    expect(m.lock).toHaveBeenCalled();
    expect(await screen.findByRole("button", { name: "Unlock" })).toBeInTheDocument();
    await refetchStatus(client);
    expect(screen.getByRole("button", { name: "Unlock" })).toBeInTheDocument();
  });

  it("failed_lock_keeps_shell_and_shows_error", async () => {
    const user = userEvent.setup();
    m.lock.mockRejectedValue({ kind: "Db", message: "disk unavailable" });
    renderApp("/dashboard");
    await user.click(await screen.findByRole("button", { name: "Lock" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not lock: disk unavailable");
    expect(screen.getByRole("heading", { name: "Dashboard" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Unlock" })).not.toBeInTheDocument();
  });

  it("transient_status_refetch_failure_keeps_shell", async () => {
    const { client } = renderApp("/dashboard");
    await screen.findByRole("heading", { name: "Dashboard" });
    m.appStatus.mockRejectedValue(new Error("ipc hiccup"));
    await refetchStatus(client);
    expect(client.getQueryState(STATUS_KEY)?.status).toBe("error");
    expect(screen.getByRole("heading", { name: "Dashboard" })).toBeInTheDocument();
    expect(screen.queryByText("The wallet could not start.")).not.toBeInTheDocument();
  });

  it("unlock_with_failing_list_wallets_still_enters_app", async () => {
    const user = userEvent.setup();
    m.appStatus.mockResolvedValue({ ...LOCKED });
    m.unlock.mockImplementation(async () => {
      m.appStatus.mockResolvedValue({ ...UNLOCKED });
    });
    m.listWallets.mockRejectedValue({ kind: "Db", message: "db busy" });
    renderApp("/unlock");
    await user.type(await screen.findByLabelText("Password"), "correct horse");
    await user.click(screen.getByRole("button", { name: "Unlock" }));
    expect(await screen.findByRole("heading", { name: "Dashboard" })).toBeInTheDocument();
  });
});

describe("app logo", () => {
  function logoBeside(text: string, minPx: number, maxPx: number) {
    const name = screen.getByText(text, { selector: ".shell-brand-name, .app-mark" });
    const box = name.closest(".shell-brand, .app-hero")!;
    const img = box.querySelector("img")!;
    expect(img).not.toBeNull();
    // Decorative: the app name is right next to it.
    expect(img).toHaveAttribute("alt", "");
    expect(img.getAttribute("src")).toMatch(/app-logo/);
    const size = Number(img.getAttribute("width"));
    expect(size).toBeGreaterThanOrEqual(minPx);
    expect(size).toBeLessThanOrEqual(maxPx);
    // The logo comes first.
    expect(img.compareDocumentPosition(name) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  }

  it("sidebar_brand_mark", async () => {
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "mainnet" });
    renderApp("/dashboard");
    await screen.findByRole("heading", { name: "Dashboard" });
    logoBeside("SOL Wallet", 28, 32);
  });

  it("unlock_and_onboarding_show_the_large_logo", async () => {
    m.appStatus.mockResolvedValue({ initialized: true, unlocked: false, network: "mainnet" });
    const first = renderApp("/dashboard");
    await screen.findByRole("button", { name: "Unlock" });
    logoBeside("SOL Wallet", 64, 96);
    first.unmount();

    m.appStatus.mockResolvedValue({ initialized: false, unlocked: false, network: "mainnet" });
    renderApp("/onboarding");
    await screen.findByRole("heading", { name: "Create a password" });
    logoBeside("SOL Wallet", 64, 96);
  });
});

describe("pin unlock", () => {
  const PIN_LOCKED = { initialized: true, unlocked: false, network: "mainnet", pinLocked: true, pinSet: true } as const;

  it("pin_unlocks_and_accepts_digits_only", async () => {
    const user = userEvent.setup();
    m.appStatus.mockResolvedValue(PIN_LOCKED);
    m.unlockWithPin.mockImplementation(async () => {
      m.appStatus.mockResolvedValue({ ...UNLOCKED, pinSet: true });
    });
    renderApp("/unlock");
    const field = await screen.findByLabelText("PIN");
    expect(screen.getByRole("button", { name: "Unlock" })).toBeDisabled();
    await user.type(field, "48a2-1");
    expect(field).toHaveValue("4821");
    await user.click(screen.getByRole("button", { name: "Unlock" }));
    expect(m.unlockWithPin).toHaveBeenCalledWith("4821");
    expect(await screen.findByRole("heading", { name: "Dashboard" })).toBeInTheDocument();
    expect(m.unlock).not.toHaveBeenCalled();
  });

  it("wrong_pin_shows_attempts_left", async () => {
    const user = userEvent.setup();
    m.appStatus.mockResolvedValue(PIN_LOCKED);
    m.unlockWithPin.mockRejectedValue({ kind: "WrongPin", message: "wrong PIN", remaining: 3 });
    renderApp("/unlock");
    await user.type(await screen.findByLabelText("PIN"), "1111");
    await user.click(screen.getByRole("button", { name: "Unlock" }));
    expect(await screen.findByText("Incorrect PIN. 3 attempts left.")).toBeInTheDocument();
    expect(screen.getByLabelText("PIN")).toHaveValue("");
  });

  it("last_wrong_pin_switches_to_password", async () => {
    const user = userEvent.setup();
    m.appStatus.mockResolvedValue(PIN_LOCKED);
    m.unlockWithPin.mockImplementation(async () => {
      m.appStatus.mockResolvedValue(LOCKED);
      throw { kind: "WrongPin", message: "wrong PIN", remaining: 0 };
    });
    renderApp("/unlock");
    await user.type(await screen.findByLabelText("PIN"), "1111");
    await user.click(screen.getByRole("button", { name: "Unlock" }));
    expect(await screen.findByText("Too many incorrect PINs. Unlock with your password.")).toBeInTheDocument();
    expect(screen.getByLabelText("Password")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("button", { name: "Use PIN instead" })).not.toBeInTheDocument());
  });

  it("password_fallback_from_pin_lock", async () => {
    const user = userEvent.setup();
    m.appStatus.mockResolvedValue(PIN_LOCKED);
    m.unlock.mockImplementation(async () => {
      m.appStatus.mockResolvedValue(UNLOCKED);
    });
    renderApp("/unlock");
    await user.click(await screen.findByRole("button", { name: "Use password instead" }));
    await user.type(screen.getByLabelText("Password"), "correct horse");
    await user.click(screen.getByRole("button", { name: "Unlock" }));
    expect(await screen.findByRole("heading", { name: "Dashboard" })).toBeInTheDocument();
  });

  it("fresh_start_asks_for_the_password", async () => {
    m.appStatus.mockResolvedValue(LOCKED);
    renderApp("/unlock");
    expect(await screen.findByLabelText("Password")).toBeInTheDocument();
    expect(screen.queryByLabelText("PIN")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Use PIN instead" })).not.toBeInTheDocument();
  });
});
