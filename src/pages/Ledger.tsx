import { useEffect, useMemo, useState } from "react";
import { keepPreviousData, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  chooseCsvSavePath,
  exportCsv,
  getPortfolio,
  listAccounts,
  listLabels,
  onPricesUpdated,
  queryLedger,
  type LedgerFilter,
  type LedgerSort,
} from "../api";
import { Banner, Button, Card, PageSpinner, Spinner } from "../components/ui";
import { formatUnits, formatUsd } from "../lib/amount";
import { errorMessage } from "../lib/errors";
import { forNetwork, portfolioKey } from "../lib/queryClient";
import { useAction } from "../lib/useAction";
import { useAppStatus } from "../lib/useAppStatus";
import { dateRangeToUnix } from "./ledger/format";
import { EMPTY_FILTER, LedgerFilters, type AssetOption, type FilterState } from "./ledger/LedgerFilters";
import { LABELS_KEY, LEDGER_PREFIX, LedgerTable } from "./ledger/LedgerTable";
import { SyncPanel } from "./ledger/SyncPanel";

export const PAGE_SIZE = 50;
const SEARCH_DEBOUNCE_MS = 300;
const EXPORT_DEFAULT_NAME = "sol-wallet-ledger.csv";

function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

/** The backend filter for the UI state (no pagination). */
function toLedgerFilter(f: FilterState, text: string, sort: LedgerSort = "dateDesc"): LedgerFilter {
  const { from, to } = dateRangeToUnix(f.fromDate, f.toDate);
  return {
    accounts: f.accounts,
    assets: f.assets,
    direction: f.direction || null,
    from,
    to,
    label: f.label || null,
    text: text.trim() || null,
    showHidden: f.showHidden,
    sort,
  };
}

export function LedgerPage() {
  const client = useQueryClient();
  const { data: status } = useAppStatus();
  const network = status?.network;

  // A background price fill (after Sync) finished: refresh USD values.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    Promise.resolve(onPricesUpdated(() => void client.invalidateQueries({ queryKey: LEDGER_PREFIX })))
      .then((un) => {
        if (cancelled) un?.();
        else unlisten = un;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [client]);
  const [filterState, setFilterState] = useState<FilterState>(EMPTY_FILTER);
  const text = useDebounced(filterState.text, SEARCH_DEBOUNCE_MS);
  const [sort, setSort] = useState<LedgerSort>("dateDesc");
  const filter = useMemo(() => toLedgerFilter(filterState, text, sort), [filterState, text, sort]);
  const filterKey = JSON.stringify(filter);
  // The page resets to the first whenever the filter changes.
  const [pageState, setPageState] = useState({ key: filterKey, page: 0 });
  const page = pageState.key === filterKey ? pageState.page : 0;
  const goTo = (p: number) => setPageState({ key: filterKey, page: p });

  const accounts = useQuery({ queryKey: ["accounts"], queryFn: listAccounts });
  const labels = useQuery({ queryKey: LABELS_KEY, queryFn: listLabels });
  const portfolio = useQuery({
    queryKey: portfolioKey(network),
    queryFn: () => forNetwork(network, getPortfolio),
    enabled: !!network,
  });
  const ledger = useQuery({
    queryKey: [...LEDGER_PREFIX, network ?? null, filter, page],
    queryFn: () =>
      forNetwork(network, () => queryLedger({ ...filter, limit: PAGE_SIZE, offset: page * PAGE_SIZE })),
    enabled: !!network,
    placeholderData: keepPreviousData,
  });

  const accountNames = useMemo(
    () => new Map((accounts.data ?? []).map((a) => [a.address, a.name])),
    [accounts.data],
  );
  const assetOptions: AssetOption[] = useMemo(() => {
    const first = portfolio.data?.accounts[0];
    return first ? first.assets.map((a) => ({ asset: a.asset, symbol: a.symbol })) : [{ asset: "SOL", symbol: "SOL" }];
  }, [portfolio.data]);

  const exporter = useAction(async (f: LedgerFilter) => {
    const path = await chooseCsvSavePath(EXPORT_DEFAULT_NAME);
    if (!path) return null;
    const rows = await exportCsv(f, path);
    return { rows, path };
  });
  const [exported, setExported] = useState<{ rows: number; path: string } | null>(null);
  const onExport = async () => {
    setExported(null);
    // The filter as typed: a search typed just before clicking is not lost to the debounce.
    const res = await exporter.run(toLedgerFilter(filterState, filterState.text, sort));
    if (res.ok && res.value) setExported(res.value);
  };

  const data = ledger.data;
  const pages = data ? Math.max(1, Math.ceil(data.total / PAGE_SIZE)) : 1;
  // The total can shrink under us (filter-independent refetch, removed wallet):
  // fall back to the last page that still exists.
  const lastPage = pages - 1;
  const outOfRange = !!data && !ledger.isPlaceholderData && page > lastPage;
  useEffect(() => {
    if (outOfRange) setPageState({ key: filterKey, page: lastPage });
  }, [outOfRange, lastPage, filterKey]);

  return (
    <div className="page stack-lg">
      <div className="row row-between">
        <h1>Ledger</h1>
        <Button onClick={onExport} busy={exporter.busy}>
          Export CSV
        </Button>
      </div>
      {exported && (
        <Banner tone="success" alert={false}>
          Exported {exported.rows} row{exported.rows === 1 ? "" : "s"} to {exported.path}
        </Banner>
      )}
      {exporter.error != null && (
        <Banner tone="danger" title="Export failed.">
          {errorMessage(exporter.error)}
        </Banner>
      )}

      <SyncPanel accountNames={accountNames} />

      <Card>
        <LedgerFilters
          value={filterState}
          onChange={setFilterState}
          accounts={accounts.data ?? []}
          assets={assetOptions}
          labels={labels.data ?? []}
          network={network}
        />
      </Card>

      {!data && !ledger.error && <PageSpinner />}
      {ledger.error != null && (
        <Banner tone="danger" title="Could not load the ledger.">
          {errorMessage(ledger.error)}{" "}
          <Button variant="ghost" onClick={() => ledger.refetch()}>
            Try again
          </Button>
        </Banner>
      )}

      {data && (
        <>
          <div className="totals-bar surface-chrome surface-flat" aria-label="Totals for this view" role="group">
            <span>
              <span className="muted text-sm">In </span>
              <span className="num amount-in">{formatUsd(data.totals.inUsd)}</span>
            </span>
            <span>
              <span className="muted text-sm">Out </span>
              <span className="num amount-out">{formatUsd(data.totals.outUsd)}</span>
            </span>
            <span>
              <span className="muted text-sm">Fees </span>
              <span className="num">{formatUnits(data.totals.feesSol, 9, 9)} SOL</span>
            </span>
            {data.totals.unpricedRows > 0 && (
              <span className="muted text-sm">
                {data.totals.unpricedRows} row{data.totals.unpricedRows === 1 ? "" : "s"} without USD value
              </span>
            )}
            {ledger.isFetching && <Spinner size="sm" label="Refreshing" />}
          </div>

          {data.rows.length === 0 ? (
            <p className="muted">No transactions match these filters.</p>
          ) : (
            <LedgerTable
              network={data.network}
              rows={data.rows}
              accountNames={accountNames}
              labelSuggestions={labels.data ?? []}
              sort={sort}
              onSort={setSort}
            />
          )}

          <div className="row row-between">
            <span className="muted text-sm">
              Page {Math.min(page, lastPage) + 1} of {pages} · {data.total} row{data.total === 1 ? "" : "s"}
            </span>
            <div className="row">
              <Button aria-label="Previous page" disabled={page === 0} onClick={() => goTo(page - 1)}>
                ← Previous
              </Button>
              <Button aria-label="Next page" disabled={page + 1 >= pages} onClick={() => goTo(page + 1)}>
                Next →
              </Button>
            </div>
          </div>
        </>
      )}
    </div>
  );
}
