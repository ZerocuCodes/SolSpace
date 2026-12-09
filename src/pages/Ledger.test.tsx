import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as api from "../api";
import type { LedgerRow, LedgerPage, SyncProgress, SyncResult } from "../api";
import { renderApp } from "../test/renderApp";
import { dateRangeToUnix, priceSourceText } from "./ledger/format";

vi.mock("../api", async (importOriginal) =>
  (await import("../test/mockApi")).apiMockFactory(importOriginal),
);

const m = vi.mocked(api);

const ADDR1 = "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU";
const ADDR2 = "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM";
const USDC = "4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU";

function row(over: Partial<LedgerRow> = {}): LedgerRow {
  return {
    signature: "sig1",
    blockTime: 1_700_000_000,
    account: ADDR1,
    accountName: "Account 1",
    toAccount: null,
    asset: "SOL",
    symbol: "SOL",
    decimals: 9,
    amount: "1500000000",
    direction: "in",
    feeLamports: null,
    counterparty: null,
    success: true,
    kind: "transfer",
    usdPrice: 100,
    usdValue: 150,
    priceSource: "coingecko",
    labels: [],
    note: null,
    explorerUrl: "https://explorer.solana.com/tx/sig1?cluster=devnet",
    ...over,
  };
}

function page(rows: LedgerRow[], over: Partial<LedgerPage> = {}): LedgerPage {
  return {
    network: "devnet",
    rows,
    total: rows.length,
    totals: { inUsd: 150, outUsd: 20, feesSol: "5000", unpricedRows: 0 },
    ...over,
  };
}

const syncOk: SyncResult = {
  newTransactions: 0,
  addressesSynced: 2,
  incomplete: false,
  skipped: 0,
  pending: 0,
  network: "devnet",
  pricesUpdating: true,
};

function setup(rows: LedgerRow[] = [row()], over: Partial<LedgerPage> = {}) {
  m.appStatus.mockResolvedValue({ initialized: true, unlocked: true, network: "devnet" });
  m.onLocked.mockResolvedValue(() => {});
  m.onSyncProgress.mockResolvedValue(() => {});
  m.syncHistory.mockResolvedValue(syncOk);
  m.queryLedger.mockResolvedValue(page(rows, over));
  m.listLabels.mockResolvedValue(["business", "rent"]);
  m.listAccounts.mockResolvedValue([
    { address: ADDR1, walletId: "w1", derivationPath: "m/44'/501'/0'/0'", name: "Account 1", hidden: false },
    { address: ADDR2, walletId: "w1", derivationPath: "m/44'/501'/1'/0'", name: "Savings", hidden: false },
  ]);
  m.getPortfolio.mockResolvedValue({
    network: "devnet",
    totalUsd: 0,
    solUsd: 100,
    accounts: [
      {
        address: ADDR1,
        name: "Account 1",
        hidden: false,
        assets: [
          { asset: "SOL", symbol: "SOL", decimals: 9, amount: "0", usdValue: 0 },
          { asset: USDC, symbol: "USDC", decimals: 6, amount: "0", usdValue: 0 },
        ],
      },
    ],
  });
}

beforeEach(() => {
  vi.resetAllMocks();
  window.localStorage.clear();
});

describe("background prices", () => {
  it("prices_updated_event_refetches_the_ledger", async () => {
    setup();
    let fire: (() => void) | null = null;
    m.onPricesUpdated.mockImplementation(async (cb) => {
      fire = cb;
      return () => {};
    });
    renderApp("/ledger");
    await screen.findByRole("table");
    await waitFor(() => expect(fire).not.toBeNull());
    const before = m.queryLedger.mock.calls.length;
    fire!();
    await waitFor(() => expect(m.queryLedger.mock.calls.length).toBeGreaterThan(before));
  });
});

describe("ledger helpers", () => {
  it("date_range_is_local_and_inclusive_of_end_day", () => {
    const { from, to } = dateRangeToUnix("2026-03-01", "2026-03-31");
    expect(from).toBe(new Date(2026, 2, 1, 0, 0, 0).getTime() / 1000);
    expect(to).toBe(new Date(2026, 3, 1, 0, 0, 0).getTime() / 1000 - 1);
    expect(dateRangeToUnix("", "")).toEqual({ from: null, to: null });
  });

  it("price_source_texts", () => {
    expect(priceSourceText("coingecko")).toBe("Daily price from CoinGecko");
    expect(priceSourceText("imported")).toBe("Imported price");
    expect(priceSourceText("assumed_peg")).toBe("Stablecoin valued at $1.00 (assumed)");
    expect(priceSourceText("unavailable")).toBe("Price unavailable");
    expect(priceSourceText("none")).toBe("Price unavailable");
    expect(priceSourceText("pending")).toBe("Price pending");
  });
});

describe("ledger", () => {
  it("merged_internal_row_shows_arrow", async () => {
    setup([
      row({ direction: "internal", toAccount: ADDR2, amount: "-1000000000", priceSource: "coingecko" }),
    ]);
    renderApp("/ledger");
    expect(await screen.findByText("Account 1 → Savings")).toBeInTheDocument();
    // direction has a text cue, not only color
    const table = screen.getByRole("table");
    expect(within(table).getByText(/Internal/)).toBeInTheDocument();
  });

  it("unpriced_tooltip_text", async () => {
    setup([
      row({ signature: "a", usdValue: null, usdPrice: null, priceSource: "unavailable" }),
      row({ signature: "b", usdValue: null, usdPrice: null, priceSource: "pending" }),
      row({ signature: "c", priceSource: "assumed_peg", asset: USDC, symbol: "USDC", decimals: 6, amount: "-20000000", direction: "out", usdValue: 20 }),
      row({ signature: "d", priceSource: "imported" }),
      row({ signature: "e", priceSource: "coingecko" }),
    ], { totals: { inUsd: 300, outUsd: 20, feesSol: "5000", unpricedRows: 2 } });
    renderApp("/ledger");
    const unavailable = await screen.findByText("Price unavailable");
    expect(unavailable).toHaveAttribute("title", "Price unavailable");
    expect(screen.getByText("Price pending")).toHaveAttribute("title", "Price pending");
    expect(screen.getByTitle("Stablecoin valued at $1.00 (assumed)")).toHaveTextContent("$20.00");
    expect(screen.getByTitle("Imported price")).toBeInTheDocument();
    expect(screen.getByTitle("Daily price from CoinGecko")).toBeInTheDocument();
    expect(screen.getByText("2 rows without USD value")).toBeInTheDocument();
  });

  it("export_uses_current_filter", async () => {
    const user = userEvent.setup();
    setup();
    m.chooseCsvSavePath.mockResolvedValue("C:\\Users\\me\\ledger.csv");
    m.exportCsv.mockResolvedValue(3);
    renderApp("/ledger");
    await screen.findByRole("table");

    await user.selectOptions(screen.getByLabelText("Direction"), "out");
    await user.type(screen.getByLabelText("Search"), "march");
    await user.click(screen.getByRole("checkbox", { name: "Show hidden" }));
    await waitFor(() =>
      expect(m.queryLedger).toHaveBeenLastCalledWith(
        expect.objectContaining({ direction: "out", text: "march", showHidden: true }),
      ),
    );

    await user.click(screen.getByRole("button", { name: "Export CSV" }));
    await waitFor(() => expect(m.exportCsv).toHaveBeenCalledTimes(1));
    expect(m.chooseCsvSavePath).toHaveBeenCalledWith("sol-wallet-ledger.csv");
    const [filter, path] = m.exportCsv.mock.calls[0];
    expect(path).toBe("C:\\Users\\me\\ledger.csv");
    expect(filter).toMatchObject({ direction: "out", text: "march", showHidden: true });
    expect(filter.limit).toBeUndefined();
    expect(filter.offset).toBeUndefined();
    expect(await screen.findByText(/Exported 3 rows/)).toBeInTheDocument();
  });

  it("export_error_is_shown", async () => {
    const user = userEvent.setup();
    setup();
    m.chooseCsvSavePath.mockResolvedValue("C:\\x\\ledger.txt");
    m.exportCsv.mockRejectedValue({ kind: "InvalidInput", message: "Export path must end in .csv" });
    renderApp("/ledger");
    await screen.findByRole("table");
    await user.click(screen.getByRole("button", { name: "Export CSV" }));
    expect(await screen.findByText(/Export path must end in \.csv/)).toBeInTheDocument();
  });

  it("auto_syncs_once_and_reports_partial_and_pending", async () => {
    setup();
    let resolve!: (r: SyncResult) => void;
    m.syncHistory.mockReturnValue(new Promise((r) => (resolve = r)));
    renderApp("/ledger");
    await screen.findByRole("table");
    const before = m.queryLedger.mock.calls.length;
    resolve({
      ...syncOk,
      incomplete: true,
      pending: 3,
    });
    expect(await screen.findByText("Partially synced — try again later")).toBeInTheDocument();
    expect(
      screen.getByText("3 transactions couldn't be loaded yet; they'll be retried on the next sync."),
    ).toBeInTheDocument();
    expect(screen.getByText("Prices updating in the background…")).toBeInTheDocument();
    expect(m.syncHistory).toHaveBeenCalledTimes(1);
    // ledger refetched after sync
    await waitFor(() => expect(m.queryLedger.mock.calls.length).toBeGreaterThan(before));
  });

  it("sync_shows_live_progress_by_account_name", async () => {
    setup();
    let emit!: (p: SyncProgress) => void;
    m.onSyncProgress.mockImplementation((cb: (p: SyncProgress) => void) => {
      emit = cb;
      return Promise.resolve(() => {});
    });
    m.syncHistory.mockReturnValue(new Promise(() => {}));
    renderApp("/ledger");
    expect(await screen.findByText("Checking for new transactions…")).toBeInTheDocument();
    await waitFor(() => expect(emit).toBeDefined());
    act(() => emit({ address: ADDR2, pages: 0, checked: 0, newTransactions: 4 }));
    expect(await screen.findByText("Savings: starting… (4 new so far)")).toBeInTheDocument();
    act(() => emit({ address: ADDR2, pages: 0, checked: 57, newTransactions: 31 }));
    expect(await screen.findByText("Savings: 57 checked, 31 new so far")).toBeInTheDocument();
  });

  it("sync_button_disabled_while_running", async () => {
    const user = userEvent.setup();
    setup();
    let resolve!: (r: SyncResult) => void;
    m.syncHistory.mockReturnValueOnce(new Promise((r) => (resolve = r)));
    renderApp("/ledger");
    const btn = await screen.findByRole("button", { name: /Sync/ });
    expect(btn).toBeDisabled();
    resolve(syncOk);
    await waitFor(() => expect(btn).toBeEnabled());
    await user.click(btn);
    await waitFor(() => expect(m.syncHistory).toHaveBeenCalledTimes(2));
  });

  it("marks_failed_and_spam_rows", async () => {
    setup([
      row({ signature: "f", success: false }),
      row({ signature: "s", kind: "spam", accountName: "Account 1" }),
    ]);
    renderApp("/ledger");
    expect(await screen.findByText("Failed")).toBeInTheDocument();
    expect(screen.getByText("Possible spam")).toBeInTheDocument();
  });

  it("note_enter_saves_and_escape_cancels", async () => {
    const user = userEvent.setup();
    setup([row({ note: null })]);
    m.setNote.mockResolvedValue(undefined);
    renderApp("/ledger");
    await user.click(await screen.findByRole("button", { name: "Add note" }));
    await user.type(screen.getByLabelText("Note"), "rent march{Escape}");
    expect(m.setNote).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Add note" }));
    await user.type(screen.getByLabelText("Note"), "rent march{Enter}");
    await waitFor(() => expect(m.setNote).toHaveBeenCalledWith("sig1", "rent march"));
    expect(m.setNote).toHaveBeenCalledTimes(1);
  });

  it("labels_add_and_remove", async () => {
    const user = userEvent.setup();
    setup([row({ labels: ["rent"] })]);
    m.addLabel.mockResolvedValue(undefined);
    m.removeLabel.mockResolvedValue(undefined);
    renderApp("/ledger");
    await user.type(await screen.findByLabelText("Add label"), "business{Enter}");
    await waitFor(() => expect(m.addLabel).toHaveBeenCalledWith("sig1", "business"));
    await user.click(screen.getByRole("button", { name: "Remove label rent" }));
    await waitFor(() => expect(m.removeLabel).toHaveBeenCalledWith("sig1", "rent"));
  });

  it("paginates_50_per_page", async () => {
    const user = userEvent.setup();
    setup([row()], { total: 120 });
    renderApp("/ledger");
    await screen.findByText(/Page 1 of 3/);
    expect(m.queryLedger).toHaveBeenLastCalledWith(expect.objectContaining({ limit: 50, offset: 0 }));
    await user.click(screen.getByRole("button", { name: "Next page" }));
    await waitFor(() =>
      expect(m.queryLedger).toHaveBeenLastCalledWith(expect.objectContaining({ limit: 50, offset: 50 })),
    );
  });

  it("column_headers_sort_by_date_amount_and_usd", async () => {
    const user = userEvent.setup();
    setup([row()], { total: 120 });
    renderApp("/ledger");
    await screen.findByText(/Page 1 of 3/);
    expect(m.queryLedger).toHaveBeenLastCalledWith(expect.objectContaining({ sort: "dateDesc" }));
    const header = (name: string) => screen.getByRole("columnheader", { name: new RegExp(name) });
    const click = (name: string) => user.click(within(header(name)).getByRole("button"));
    const lastSort = (sort: string, more = {}) =>
      waitFor(() =>
        expect(m.queryLedger).toHaveBeenLastCalledWith(expect.objectContaining({ sort, ...more })),
      );
    expect(header("Date")).toHaveAttribute("aria-sort", "descending");
    expect(header("Amount")).toHaveAttribute("aria-sort", "none");

    // From page 2, a new sort goes back to page 1.
    await user.click(screen.getByRole("button", { name: "Next page" }));
    await lastSort("dateDesc", { offset: 50 });
    await click("Amount");
    await lastSort("amountDesc", { offset: 0 });
    expect(header("Amount")).toHaveAttribute("aria-sort", "descending");
    expect(header("Date")).toHaveAttribute("aria-sort", "none");

    await click("Amount");
    await lastSort("amountAsc");
    expect(header("Amount")).toHaveAttribute("aria-sort", "ascending");

    await click("USD");
    await lastSort("usdDesc");
    await click("Date");
    await lastSort("dateDesc");
    await click("Date");
    await lastSort("dateAsc");
  });

  it("explorer_button_opens_transaction", async () => {
    const user = userEvent.setup();
    setup();
    m.openExplorer.mockResolvedValue(undefined);
    renderApp("/ledger");
    await user.click(await screen.findByRole("button", { name: "Open transaction sig1 in explorer" }));
    expect(m.openExplorer).toHaveBeenCalledWith("devnet", "sig1");
  });
});

describe("ledger fix round 1", () => {
  it("note_editor_survives_prepended_rows", async () => {
    const user = userEvent.setup();
    setup([row({ signature: "sig1" })]);
    m.setNote.mockResolvedValue(undefined);
    const { client } = renderApp("/ledger");
    await user.click(await screen.findByRole("button", { name: "Add note" }));
    await user.type(screen.getByLabelText("Note"), "draft");

    m.queryLedger.mockResolvedValue(
      page([row({ signature: "newer", blockTime: 1_800_000_000 }), row({ signature: "sig1" })]),
    );
    await act(async () => {
      await client.invalidateQueries({ queryKey: ["ledger"] });
    });
    await screen.findByRole("button", { name: "Open transaction newer in explorer" });

    const input = screen.getByLabelText("Note");
    expect(input).toHaveValue("draft");
    expect(
      within(input.closest("tr")!).getByRole("button", { name: "Open transaction sig1 in explorer" }),
    ).toBeInTheDocument();
    expect(m.setNote).not.toHaveBeenCalled();
  });

  it("page_is_clamped_when_total_shrinks", async () => {
    const user = userEvent.setup();
    setup([row()], { total: 120 });
    const { client } = renderApp("/ledger");
    await screen.findByText(/Page 1 of 3/);
    await user.click(screen.getByRole("button", { name: "Next page" }));
    await user.click(screen.getByRole("button", { name: "Next page" }));
    await screen.findByText(/Page 3 of 3/);
    m.queryLedger.mockResolvedValue(page([row()], { total: 30 }));
    await act(async () => {
      await client.invalidateQueries({ queryKey: ["ledger"] });
    });
    expect(await screen.findByText(/Page 1 of 1/)).toBeInTheDocument();
    await waitFor(() =>
      expect(m.queryLedger).toHaveBeenLastCalledWith(expect.objectContaining({ offset: 0 })),
    );
  });

  it("export_uses_undebounced_search_text", async () => {
    const user = userEvent.setup();
    setup();
    m.chooseCsvSavePath.mockResolvedValue("D:/out/ledger.csv");
    m.exportCsv.mockResolvedValue(1);
    renderApp("/ledger");
    await screen.findByRole("table");
    await user.type(screen.getByLabelText("Search"), "rent");
    await user.click(screen.getByRole("button", { name: "Export CSV" }));
    await waitFor(() => expect(m.exportCsv).toHaveBeenCalledTimes(1));
    expect(m.exportCsv.mock.calls[0][0]).toMatchObject({ text: "rent" });
  });

  it("note_input_refocused_after_failed_save", async () => {
    const user = userEvent.setup();
    setup([row({ note: null })]);
    m.setNote.mockRejectedValue({ kind: "Db", message: "disk full" });
    renderApp("/ledger");
    await user.click(await screen.findByRole("button", { name: "Add note" }));
    await user.type(screen.getByLabelText("Note"), "x{Enter}");
    expect(await screen.findByText("disk full")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByLabelText("Note")).toHaveFocus());
    expect(screen.getByLabelText("Note")).toHaveValue("x");
  });
});

describe("token icons", () => {
  it("asset_cell_and_filter_show_the_emblem_before_the_name", async () => {
    setup([row({ signature: "c", asset: USDC, symbol: "USDC", decimals: 6, amount: "-20000000", direction: "out" })]);
    renderApp("/ledger");
    const table = await screen.findByRole("table");
    const cell = within(table).getByText("USDC");
    const img = cell.querySelector("img");
    expect(img).not.toBeNull();
    expect(img!.getAttribute("src")).toMatch(/usdc/);
    expect(Array.from(cell.childNodes).indexOf(img!)).toBe(0);
    // Filter checkbox labels too.
    const filters = await screen.findByRole("search", { name: "Ledger filters" });
    const usdcBox = await within(filters).findByRole("checkbox", { name: "USDC" });
    const label = filters.querySelector(`label[for="${usdcBox.id}"]`)!;
    expect(label.firstElementChild?.tagName).toBe("IMG");
  });
});
