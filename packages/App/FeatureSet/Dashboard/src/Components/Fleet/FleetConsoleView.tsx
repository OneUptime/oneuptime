import AgentVersion from "../AgentVersion/AgentVersion";
import AppLink from "../AppLink/AppLink";
import ProbeVersionElement from "../Probe/ProbeVersion";
import { FleetLoadResult, loadProjectFleet } from "./FleetDataLoader";
import FleetTroubleshootModal from "./FleetTroubleshootModal";
import {
  FLEET_CATEGORY_LABELS,
  FLEET_CONSOLE_COPY,
  FLEET_STATUS_LABELS,
  FLEET_STATUS_TONES,
  FleetCategory,
  FleetConnectionStatus,
  FleetFilterState,
  FleetItem,
  FleetSortColumn,
  FleetSortState,
  FleetSummaryCounts,
  filterFleetItems,
  getFleetRowPrimaryAction,
  getFleetSummaryCounts,
  sortFleetItemsBy,
} from "./FleetTypes";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { ProjectProductsState } from "../../Utils/ProjectProducts/ProjectProductsStore";
import useProjectProducts from "../../Utils/ProjectProducts/UseProjectProducts";
import Route from "Common/Types/API/Route";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import ProductKey from "Common/Types/Product/ProductKey";
import { getOffProducts } from "Common/Types/Product/ServerProducts";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

export const FLEET_AUTO_REFRESH_INTERVAL_MS: number = 30_000;

/*
 * UNIFIED "AGENTS, PROBES & CONNECTIONS (FLEET)" CONSOLE (#11670).
 *
 * One filterable project-level screen aggregating every connected OpAMP Host
 * Collector, Kubernetes Agent, OTel Infra Agent (Docker, Podman, Swarm,
 * Proxmox, VMware, XCP-ng, OpenStack, Ceph, Storage Arrays, Databases),
 * Resource AI Agent, Custom Probe, Project Runner, and Cloud/Security/Data
 * connector — with live status, shared AgentVersion / ProbeVersionElement
 * outdated indicators, last heartbeat, clickable resource links, and 1-click
 * Upgrade / Troubleshoot guidance.
 */

const CATEGORY_OPTIONS: Array<DropdownOption> = Object.values(
  FleetCategory,
).map((category: FleetCategory): DropdownOption => {
  return {
    value: category,
    label: FLEET_CATEGORY_LABELS[category],
  };
});

const STATUS_OPTIONS: Array<DropdownOption> = Object.values(
  FleetConnectionStatus,
).map((status: FleetConnectionStatus): DropdownOption => {
  return {
    value: status,
    label: FLEET_STATUS_LABELS[status],
  };
});

const FleetConsoleView: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const fleetColumns: ResizableColumns = useResizableColumns({
    tableKey: "fleet-console-table",
    columns: [
      { id: "resource", cellNumber: 1 },
      { id: "type", cellNumber: 2 },
      { id: "status", cellNumber: 3 },
      { id: "version", cellNumber: 4 },
      { id: "lastHeartbeat", cellNumber: 5 },
      { id: "actions", cellNumber: 6 },
    ],
  });
  const products: ProjectProductsState = useProjectProducts();
  const projectIdString: string | null =
    ProjectUtil.getCurrentProjectId()?.toString() || null;

  const offProducts: Array<ProductKey> = useMemo(() => {
    return getOffProducts(products.answer.offOnServer || {});
  }, [products.answer.offOnServer]);
  const offProductsKey: string = offProducts.join(",");

  const [items, setItems] = useState<Array<FleetItem>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [hadPartialFailure, setHadPartialFailure] = useState<boolean>(false);
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [selectedCategory, setSelectedCategory] =
    useState<FleetCategory | null>(null);
  const [selectedStatus, setSelectedStatus] =
    useState<FleetConnectionStatus | null>(null);
  const [attentionOnly, setAttentionOnly] = useState<boolean>(false);
  const [outdatedOnly, setOutdatedOnly] = useState<boolean>(false);
  const [autoRefreshEnabled, setAutoRefreshEnabled] = useState<boolean>(false);
  const [sortState, setSortState] = useState<FleetSortState>({
    column: "status",
    direction: "asc",
  });
  const lastFetchedAtRef: React.MutableRefObject<number> = useRef<number>(
    Date.now(),
  );
  const [activeModal, setActiveModal] = useState<{
    item: FleetItem;
    mode: "upgrade" | "troubleshoot";
  } | null>(null);

  const translate: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const fetchFleet: (silent?: boolean) => Promise<void> = useCallback(
    async (silent: boolean = false): Promise<void> => {
      if (!projectIdString) {
        setIsLoading(false);
        return;
      }

      if (silent) {
        setIsRefreshing(true);
      } else {
        setIsLoading(true);
      }

      try {
        const result: FleetLoadResult = await loadProjectFleet({
          projectId: new ObjectID(projectIdString),
          offProducts: offProducts,
        });
        setItems(result.items);
        setHadPartialFailure(result.hadPartialFailure);
        lastFetchedAtRef.current = Date.now();
      } catch {
        setHadPartialFailure(true);
      } finally {
        setIsLoading(false);
        setIsRefreshing(false);
      }
    },
    [projectIdString, offProductsKey],
  );

  useEffect(() => {
    void fetchFleet(false);
  }, [fetchFleet]);

  useEffect(() => {
    if (!autoRefreshEnabled) {
      return undefined;
    }

    const interval: ReturnType<typeof setInterval> = setInterval(() => {
      if (
        typeof document !== "undefined" &&
        document.visibilityState !== "visible"
      ) {
        return;
      }
      void fetchFleet(true);
    }, FLEET_AUTO_REFRESH_INTERVAL_MS);

    const handleVisibilityChange: () => void = (): void => {
      if (
        typeof document !== "undefined" &&
        document.visibilityState === "visible" &&
        Date.now() - lastFetchedAtRef.current >= FLEET_AUTO_REFRESH_INTERVAL_MS
      ) {
        void fetchFleet(true);
      }
    };

    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", handleVisibilityChange);
    }

    return () => {
      clearInterval(interval);
      if (typeof document !== "undefined") {
        document.removeEventListener(
          "visibilitychange",
          handleVisibilityChange,
        );
      }
    };
  }, [autoRefreshEnabled, fetchFleet]);

  const summary: FleetSummaryCounts = useMemo(() => {
    return getFleetSummaryCounts(items);
  }, [items]);

  const filters: FleetFilterState = {
    searchQuery: searchQuery,
    category: selectedCategory,
    status: selectedStatus,
    attentionOnly: attentionOnly,
    outdatedOnly: outdatedOnly,
  };

  const filteredItems: Array<FleetItem> = useMemo(() => {
    const matching: Array<FleetItem> = filterFleetItems(
      items,
      filters,
      translate,
    );
    return sortFleetItemsBy(matching, sortState, translate);
  }, [
    items,
    searchQuery,
    selectedCategory,
    selectedStatus,
    attentionOnly,
    outdatedOnly,
    sortState,
    translator,
  ]);

  const handleSortColumn: (column: FleetSortColumn) => void = (
    column: FleetSortColumn,
  ): void => {
    setSortState((prev: FleetSortState): FleetSortState => {
      if (prev.column === column) {
        return {
          column: column,
          direction: prev.direction === "asc" ? "desc" : "asc",
        };
      }

      return {
        column: column,
        direction: column === "lastHeartbeat" ? "desc" : "asc",
      };
    });
  };

  const renderSortHeader: (
    column: FleetSortColumn,
    label: string,
  ) => ReactElement = (
    column: FleetSortColumn,
    label: string,
  ): ReactElement => {
    const isActive: boolean = sortState.column === column;
    const icon: IconProp = isActive
      ? sortState.direction === "asc"
        ? IconProp.ArrowUp
        : IconProp.ArrowDown
      : IconProp.ArrowUpDown;

    return (
      <button
        type="button"
        data-testid={`fleet-sort-${column}`}
        onClick={() => {
          handleSortColumn(column);
        }}
        className="inline-flex items-center gap-1 font-semibold uppercase tracking-wide text-gray-600 hover:text-gray-900 focus:outline-none focus-visible:underline"
      >
        <span>{label}</span>
        <Icon
          icon={icon}
          className={`h-3.5 w-3.5 ${isActive ? "text-indigo-600" : "text-gray-400"}`}
        />
      </button>
    );
  };

  const getAriaSort: (
    column: FleetSortColumn,
  ) => "ascending" | "descending" | "none" = (
    column: FleetSortColumn,
  ): "ascending" | "descending" | "none" => {
    if (sortState.column !== column) {
      return "none";
    }
    return sortState.direction === "asc" ? "ascending" : "descending";
  };

  const hasActiveFilters: boolean = Boolean(
    searchQuery.trim() ||
      selectedCategory ||
      selectedStatus ||
      attentionOnly ||
      outdatedOnly,
  );

  const clearFilters: () => void = (): void => {
    setSearchQuery("");
    setSelectedCategory(null);
    setSelectedStatus(null);
    setAttentionOnly(false);
    setOutdatedOnly(false);
  };

  const connectRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.HOME_CONNECT] as Route,
  );
  const probesRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.MONITORS_SETTINGS_PROBES] as Route,
  );
  const runnersRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.RUNBOOKS_RUNNERS] as Route,
  );

  const showProbesLink: boolean = !offProducts.includes(ProductKey.Monitors);
  const showRunnersLink: boolean = !offProducts.includes(ProductKey.Runbooks);

  if (isLoading) {
    return <PageSkeleton />;
  }

  return (
    <div data-testid="fleet-console" className="space-y-5">
      {/* Header card */}
      <div className="rounded-xl border border-gray-200 bg-white p-5 shadow-sm">
        <div className="flex flex-col gap-4 sm:flex-row sm:items-start sm:justify-between">
          <div className="min-w-0">
            <h2 className="text-lg font-semibold text-gray-900">
              {translate(FLEET_CONSOLE_COPY.title)}
            </h2>
            <p className="mt-1 text-sm text-gray-600">
              {translate(FLEET_CONSOLE_COPY.description)}
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2 self-end sm:self-auto">
            {items.length > 0 ? (
              <>
                <button
                  type="button"
                  role="switch"
                  aria-checked={autoRefreshEnabled}
                  data-testid="fleet-auto-refresh-toggle"
                  onClick={() => {
                    setAutoRefreshEnabled(!autoRefreshEnabled);
                  }}
                  className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1.5 text-xs font-medium transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                    autoRefreshEnabled
                      ? "border-indigo-300 bg-indigo-50 text-indigo-700 hover:bg-indigo-100"
                      : "border-gray-300 bg-white text-gray-700 hover:bg-gray-50"
                  }`}
                >
                  <span
                    className={`h-2 w-2 rounded-full ${
                      autoRefreshEnabled ? "bg-emerald-500" : "bg-gray-300"
                    }`}
                  />
                  <span>{translate(FLEET_CONSOLE_COPY.autoRefreshLabel)}</span>
                </button>
                <Button
                  title={FLEET_CONSOLE_COPY.refreshButton}
                  buttonStyle={ButtonStyleType.OUTLINE}
                  buttonSize={ButtonSize.Small}
                  icon={IconProp.Refresh}
                  isLoading={isRefreshing}
                  dataTestId="fleet-refresh-button"
                  onClick={() => {
                    void fetchFleet(true);
                  }}
                />
              </>
            ) : (
              <></>
            )}
            <Button
              title={FLEET_CONSOLE_COPY.connectButton}
              buttonStyle={ButtonStyleType.PRIMARY}
              buttonSize={ButtonSize.Small}
              icon={IconProp.Add}
              dataTestId="fleet-connect-button"
              onClick={() => {
                Navigation.navigate(connectRoute);
              }}
            />
          </div>
        </div>

        {/* Cross-links for Probes and Runners (preserving existing deep routes) */}
        {showProbesLink || showRunnersLink ? (
          <div className="mt-4 flex flex-wrap items-center gap-4 border-t border-gray-100 pt-3">
            {showProbesLink ? (
              <AppLink
                to={probesRoute}
                dataTestId="fleet-link-probes"
                className="inline-flex items-center gap-1.5 text-xs font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
              >
                <Icon icon={IconProp.Signal} className="h-3.5 w-3.5" />
                <span>{translate(FLEET_CONSOLE_COPY.manageProbes)}</span>
              </AppLink>
            ) : (
              <></>
            )}
            {showRunnersLink ? (
              <AppLink
                to={runnersRoute}
                dataTestId="fleet-link-runners"
                className="inline-flex items-center gap-1.5 text-xs font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
              >
                <Icon icon={IconProp.Terminal} className="h-3.5 w-3.5" />
                <span>{translate(FLEET_CONSOLE_COPY.manageRunners)}</span>
              </AppLink>
            ) : (
              <></>
            )}
          </div>
        ) : (
          <></>
        )}
      </div>

      {hadPartialFailure ? (
        <Alert
          type={AlertType.WARNING}
          title={translate(FLEET_CONSOLE_COPY.loadError)}
        />
      ) : (
        <></>
      )}

      {items.length === 0 ? (
        <div
          data-testid="fleet-empty-state"
          className="rounded-xl border border-gray-200 bg-white px-6 py-12 text-center shadow-sm"
        >
          <Icon
            icon={IconProp.ServerStack}
            className="mx-auto h-9 w-9 text-gray-400"
          />
          <h3 className="mt-3 text-base font-semibold text-gray-900">
            {translate(FLEET_CONSOLE_COPY.emptyTitle)}
          </h3>
          <p className="mx-auto mt-1 max-w-lg text-sm text-gray-600">
            {translate(FLEET_CONSOLE_COPY.emptyDescription)}
          </p>
          <div className="mt-5 flex justify-center">
            <Button
              title={FLEET_CONSOLE_COPY.connectButton}
              buttonStyle={ButtonStyleType.PRIMARY}
              icon={IconProp.Add}
              dataTestId="fleet-empty-connect-button"
              onClick={() => {
                Navigation.navigate(connectRoute);
              }}
            />
          </div>
        </div>
      ) : (
        <>
          {/* Summary strip — clickable quick filters */}
          <div
            className="grid grid-cols-2 gap-3 lg:grid-cols-4"
            data-testid="fleet-summary-strip"
          >
            <button
              type="button"
              onClick={clearFilters}
              data-testid="fleet-summary-total"
              className={`rounded-xl border bg-white p-4 text-left shadow-sm transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                !hasActiveFilters
                  ? "border-indigo-400 ring-1 ring-indigo-400"
                  : "border-gray-200 hover:border-indigo-300"
              }`}
            >
              <span className="block text-xs font-medium text-gray-500">
                {translate(FLEET_CONSOLE_COPY.summaryTotal)}
              </span>
              <span className="mt-1 block text-2xl font-semibold text-gray-900">
                {translator.formatNumber(summary.total)}
              </span>
            </button>

            <button
              type="button"
              onClick={() => {
                setSelectedStatus(FleetConnectionStatus.Connected);
                setAttentionOnly(false);
                setOutdatedOnly(false);
              }}
              data-testid="fleet-summary-connected"
              className={`rounded-xl border bg-white p-4 text-left shadow-sm transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                selectedStatus === FleetConnectionStatus.Connected &&
                !attentionOnly &&
                !outdatedOnly
                  ? "border-emerald-400 ring-1 ring-emerald-400"
                  : "border-gray-200 hover:border-emerald-300"
              }`}
            >
              <span className="block text-xs font-medium text-gray-500">
                {translate(FLEET_CONSOLE_COPY.summaryConnected)}
              </span>
              <span className="mt-1 block text-2xl font-semibold text-emerald-700">
                {translator.formatNumber(summary.connected)}
              </span>
            </button>

            <button
              type="button"
              onClick={() => {
                setSelectedStatus(null);
                setAttentionOnly(!attentionOnly);
                setOutdatedOnly(false);
              }}
              data-testid="fleet-summary-attention"
              className={`rounded-xl border bg-white p-4 text-left shadow-sm transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                attentionOnly
                  ? "border-amber-400 ring-1 ring-amber-400"
                  : "border-gray-200 hover:border-amber-300"
              }`}
            >
              <span className="block text-xs font-medium text-gray-500">
                {translate(FLEET_CONSOLE_COPY.summaryAttention)}
              </span>
              <span
                className={`mt-1 block text-2xl font-semibold ${
                  summary.attention > 0 ? "text-amber-700" : "text-gray-900"
                }`}
              >
                {translator.formatNumber(summary.attention)}
              </span>
            </button>

            <button
              type="button"
              onClick={() => {
                setSelectedStatus(null);
                setAttentionOnly(false);
                setOutdatedOnly(!outdatedOnly);
              }}
              data-testid="fleet-summary-outdated"
              className={`rounded-xl border bg-white p-4 text-left shadow-sm transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                outdatedOnly
                  ? "border-amber-400 ring-1 ring-amber-400"
                  : "border-gray-200 hover:border-amber-300"
              }`}
            >
              <span className="block text-xs font-medium text-gray-500">
                {translate(FLEET_CONSOLE_COPY.summaryOutdated)}
              </span>
              <span
                className={`mt-1 block text-2xl font-semibold ${
                  summary.outdated > 0 ? "text-amber-700" : "text-gray-900"
                }`}
              >
                {translator.formatNumber(summary.outdated)}
              </span>
            </button>
          </div>

          {/* Filter bar */}
          <div className="rounded-xl border border-gray-200 bg-white shadow-sm">
            <div className="flex flex-col gap-3 border-b border-gray-200 p-4 md:flex-row md:items-center">
              <div className="relative min-w-0 flex-1">
                <label htmlFor="fleet-search" className="sr-only">
                  {translate(FLEET_CONSOLE_COPY.searchLabel)}
                </label>
                <div className="pointer-events-none absolute inset-y-0 left-0 flex items-center pl-3">
                  <Icon
                    icon={IconProp.Search}
                    className="h-4 w-4 text-gray-400"
                  />
                </div>
                <input
                  id="fleet-search"
                  type="search"
                  value={searchQuery}
                  onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                    setSearchQuery(event.target.value);
                  }}
                  placeholder={translate(FLEET_CONSOLE_COPY.searchPlaceholder)}
                  data-testid="fleet-search-input"
                  className="block w-full rounded-md border border-gray-300 bg-white py-1.5 pl-9 pr-3 text-sm text-gray-900 placeholder:text-gray-400 focus:border-indigo-500 focus:outline-none focus:ring-2 focus:ring-indigo-500/20"
                />
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <div className="w-52">
                  <Dropdown
                    inputId="fleet-category-filter"
                    ariaLabel={FLEET_CONSOLE_COPY.categoryLabel}
                    placeholder={FLEET_CONSOLE_COPY.categoryPlaceholder}
                    options={CATEGORY_OPTIONS}
                    value={
                      selectedCategory
                        ? CATEGORY_OPTIONS.find(
                            (opt: DropdownOption): boolean => {
                              return opt.value === selectedCategory;
                            },
                          )
                        : undefined
                    }
                    isClearable={true}
                    isCompact={true}
                    onChange={(
                      value: DropdownValue | Array<DropdownValue> | null,
                    ) => {
                      setSelectedCategory(
                        typeof value === "string"
                          ? (value as FleetCategory)
                          : null,
                      );
                    }}
                  />
                </div>

                <div className="w-40">
                  <Dropdown
                    inputId="fleet-status-filter"
                    ariaLabel={FLEET_CONSOLE_COPY.statusLabel}
                    placeholder={FLEET_CONSOLE_COPY.statusPlaceholder}
                    options={STATUS_OPTIONS}
                    value={
                      selectedStatus
                        ? STATUS_OPTIONS.find(
                            (opt: DropdownOption): boolean => {
                              return opt.value === selectedStatus;
                            },
                          )
                        : undefined
                    }
                    isClearable={true}
                    isCompact={true}
                    onChange={(
                      value: DropdownValue | Array<DropdownValue> | null,
                    ) => {
                      setAttentionOnly(false);
                      setSelectedStatus(
                        typeof value === "string"
                          ? (value as FleetConnectionStatus)
                          : null,
                      );
                    }}
                  />
                </div>

                <button
                  type="button"
                  aria-pressed={outdatedOnly}
                  data-testid="fleet-outdated-filter"
                  onClick={() => {
                    setOutdatedOnly(!outdatedOnly);
                  }}
                  className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1.5 text-xs font-medium transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                    outdatedOnly
                      ? "border-amber-500 bg-amber-50 text-amber-800"
                      : "border-gray-300 bg-white text-gray-700 hover:bg-gray-50"
                  }`}
                >
                  <Icon
                    icon={IconProp.Alert}
                    className={`h-3.5 w-3.5 ${
                      outdatedOnly ? "text-amber-600" : "text-gray-500"
                    }`}
                  />
                  <span>{translate(FLEET_CONSOLE_COPY.outdatedOnlyLabel)}</span>
                </button>

                {hasActiveFilters ? (
                  <Button
                    title={FLEET_CONSOLE_COPY.clearFilters}
                    buttonStyle={ButtonStyleType.SECONDARY_LINK}
                    buttonSize={ButtonSize.Small}
                    dataTestId="fleet-clear-filters"
                    onClick={clearFilters}
                  />
                ) : (
                  <></>
                )}
              </div>
            </div>

            {/* Table */}
            {filteredItems.length === 0 ? (
              <div
                data-testid="fleet-filtered-empty"
                className="px-6 py-10 text-center"
              >
                <p className="text-sm font-medium text-gray-900">
                  {translate(FLEET_CONSOLE_COPY.filteredEmptyTitle)}
                </p>
                <p className="mt-1 text-xs text-gray-600">
                  {translate(FLEET_CONSOLE_COPY.filteredEmptyDescription)}
                </p>
                <div className="mt-4 flex justify-center">
                  <Button
                    title={FLEET_CONSOLE_COPY.clearFilters}
                    buttonStyle={ButtonStyleType.OUTLINE}
                    buttonSize={ButtonSize.Small}
                    onClick={clearFilters}
                  />
                </div>
              </div>
            ) : (
              <div className="overflow-x-auto">
                {fleetColumns.styles}
                <table
                  className={`${fleetColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200`}
                  data-testid="fleet-table"
                  {...fleetColumns.tableAttributes}
                >
                  <thead className="bg-gray-50">
                    <tr>
                      <ResizableHeaderCell
                        scope="col"
                        aria-sort={getAriaSort("resource")}
                        className="px-4 py-3 text-left text-xs font-semibold uppercase tracking-wide text-gray-600"
                        resize={fleetColumns.getResize(
                          "resource",
                          translate(FLEET_CONSOLE_COPY.colResource),
                          ColumnWidthKind.Name,
                        )}
                      >
                        {renderSortHeader(
                          "resource",
                          translate(FLEET_CONSOLE_COPY.colResource),
                        )}
                      </ResizableHeaderCell>
                      <ResizableHeaderCell
                        scope="col"
                        aria-sort={getAriaSort("type")}
                        className="px-4 py-3 text-left text-xs font-semibold uppercase tracking-wide text-gray-600"
                        resize={fleetColumns.getResize(
                          "type",
                          translate(FLEET_CONSOLE_COPY.colType),
                          ColumnWidthKind.Text,
                        )}
                      >
                        {renderSortHeader(
                          "type",
                          translate(FLEET_CONSOLE_COPY.colType),
                        )}
                      </ResizableHeaderCell>
                      <ResizableHeaderCell
                        scope="col"
                        aria-sort={getAriaSort("status")}
                        className="px-4 py-3 text-left text-xs font-semibold uppercase tracking-wide text-gray-600"
                        resize={fleetColumns.getResize(
                          "status",
                          translate(FLEET_CONSOLE_COPY.colStatus),
                          ColumnWidthKind.Whole,
                        )}
                      >
                        {renderSortHeader(
                          "status",
                          translate(FLEET_CONSOLE_COPY.colStatus),
                        )}
                      </ResizableHeaderCell>
                      <ResizableHeaderCell
                        scope="col"
                        aria-sort={getAriaSort("version")}
                        className="px-4 py-3 text-left text-xs font-semibold uppercase tracking-wide text-gray-600"
                        resize={fleetColumns.getResize(
                          "version",
                          translate(FLEET_CONSOLE_COPY.colVersion),
                          ColumnWidthKind.Whole,
                        )}
                      >
                        {renderSortHeader(
                          "version",
                          translate(FLEET_CONSOLE_COPY.colVersion),
                        )}
                      </ResizableHeaderCell>
                      <ResizableHeaderCell
                        scope="col"
                        aria-sort={getAriaSort("lastHeartbeat")}
                        className="px-4 py-3 text-left text-xs font-semibold uppercase tracking-wide text-gray-600"
                        resize={fleetColumns.getResize(
                          "lastHeartbeat",
                          translate(FLEET_CONSOLE_COPY.colLastHeartbeat),
                          ColumnWidthKind.Whole,
                        )}
                      >
                        {renderSortHeader(
                          "lastHeartbeat",
                          translate(FLEET_CONSOLE_COPY.colLastHeartbeat),
                        )}
                      </ResizableHeaderCell>
                      <ResizableHeaderCell
                        scope="col"
                        className="px-4 py-3 text-right text-xs font-semibold uppercase tracking-wide text-gray-600"
                        resize={fleetColumns.getResize(
                          "actions",
                          translate(FLEET_CONSOLE_COPY.colActions),
                          ColumnWidthKind.Whole,
                        )}
                      >
                        {translate(FLEET_CONSOLE_COPY.colActions)}
                      </ResizableHeaderCell>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-gray-100 bg-white">
                    {filteredItems.map((item: FleetItem): ReactElement => {
                      const primaryAction: {
                        label: string;
                        mode: "upgrade" | "troubleshoot";
                      } = getFleetRowPrimaryAction(item);
                      const actionLabel: string = primaryAction.label;
                      const actionMode: "upgrade" | "troubleshoot" =
                        primaryAction.mode;

                      return (
                        <tr
                          key={item.id}
                          data-testid={`fleet-row-${item.id}`}
                          className="hover:bg-gray-50"
                        >
                          <td className="px-4 py-3 text-sm font-medium text-gray-900">
                            <AppLink
                              to={item.resourceRoute}
                              className="font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
                              dataTestId={`fleet-resource-link-${item.id}`}
                            >
                              {item.name}
                            </AppLink>
                          </td>
                          <td className="whitespace-nowrap px-4 py-3 text-sm text-gray-700">
                            <span className="inline-flex items-center gap-2">
                              <Icon
                                icon={item.icon}
                                className="h-4 w-4 text-gray-500"
                              />
                              <span>{translate(item.typeLabel)}</span>
                            </span>
                          </td>
                          <td className="px-4 py-3 text-sm">
                            <div className="flex flex-col items-start gap-1">
                              <Pill
                                text={FLEET_STATUS_LABELS[item.status]}
                                tone={FLEET_STATUS_TONES[item.status]}
                                size={PillSize.Small}
                              />
                              {item.statusDetail ? (
                                <span className="max-w-xs truncate text-xs text-red-700">
                                  {item.statusDetail}
                                </span>
                              ) : (
                                <></>
                              )}
                            </div>
                          </td>
                          <td className="whitespace-nowrap px-4 py-3 font-mono text-sm text-gray-700">
                            {item.probeRecord ? (
                              <ProbeVersionElement
                                probe={item.probeRecord}
                                variant="cell"
                              />
                            ) : item.agentKind && item.version ? (
                              <AgentVersion
                                kind={item.agentKind}
                                version={item.version}
                                setupGuideRoute={item.setupGuideRoute}
                              />
                            ) : (
                              <EmptyValue />
                            )}
                          </td>
                          <td className="whitespace-nowrap px-4 py-3 text-sm text-gray-600">
                            {item.lastSeenAt ? (
                              <Tooltip
                                text={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                                  item.lastSeenAt,
                                )}
                              >
                                <span
                                  data-testid={`fleet-heartbeat-${item.id}`}
                                  className="cursor-default"
                                >
                                  {OneUptimeDate.fromNow(item.lastSeenAt)}
                                </span>
                              </Tooltip>
                            ) : (
                              <EmptyValue />
                            )}
                          </td>
                          <td className="whitespace-nowrap px-4 py-3 text-right text-sm">
                            <Button
                              title={actionLabel}
                              buttonStyle={ButtonStyleType.OUTLINE}
                              buttonSize={ButtonSize.Small}
                              dataTestId={`fleet-action-${item.id}`}
                              onClick={() => {
                                setActiveModal({
                                  item: item,
                                  mode: actionMode,
                                });
                              }}
                            />
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </>
      )}

      {activeModal ? (
        <FleetTroubleshootModal
          item={activeModal.item}
          initialMode={activeModal.mode}
          onClose={() => {
            setActiveModal(null);
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default FleetConsoleView;
