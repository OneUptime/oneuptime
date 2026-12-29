import Includes from "Common/Types/BaseDatabase/Includes";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  Translator,
  composedValue,
  formatList,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import LogsViewer, {
  LogsSortField,
  LiveLogsOptions,
  FacetData,
  ActiveFilter,
  LogsViewMode,
} from "Common/UI/Components/LogsViewer/LogsViewer";
import {
  DEFAULT_LOGS_TABLE_COLUMNS,
  LogsSavedViewOption,
  LogsSignalPivotAction,
  normalizeLogsTableColumns,
} from "Common/UI/Components/LogsViewer/types";
import useLiveLogsRefresh from "Common/UI/Components/LogsViewer/useLiveLogsRefresh";
import {
  isLogSearchFieldAlias,
  resolveLogSearchField,
} from "Common/UI/Components/LogsViewer/components/LogSearchBar";
import useLogsHistogram, {
  LogsHistogramData,
  LogsHistogramState,
} from "Common/UI/Components/LogsViewer/useLogsHistogram";
import TelemetryLoadErrorUtil, {
  TelemetryLoadError,
} from "Common/UI/Utils/Telemetry/TelemetryLoadError";
import {
  ATTRIBUTE_FACET_PREFIX,
  applyTypedLogFilterToRequest,
  buildLogsAggregateScope,
  buildLogsHistogramRequest,
  getLogFiltersOfTheListAlone,
  getLogsChosenFacetKeys,
  parseLogsHistogramResponse,
  pickTypedLogFilter,
  preserveBaseAttributesInTypedFilter,
  serializeTypedLogFilter,
  withoutLogsFacetSelection,
} from "./LogsHistogramRequest";
import {
  FacetCountAnswer,
  FacetCountRequestPart,
  planFacetCountRequests,
} from "Common/UI/Components/TelemetryViewer/FacetCountPlan";
import { askFacetCounts } from "Common/UI/Components/TelemetryViewer/FacetCountRequests";
import {
  FacetChoiceState,
  chooseFacetValueInMap,
} from "Common/UI/Components/TelemetryViewer/FacetExclusion";
import { FacetValueState } from "Common/UI/Components/TelemetryViewer/FacetSelection";
import { getBaseFacetKey } from "Common/Types/Telemetry/FacetExcludeKey";
import { LOGS_SIGNAL, attachLogsLockedFilterDetails } from "./LogsLockedScope";
import {
  LockedEntityKeyDisplayMap,
  buildLockedEntityKeyChips,
} from "../../Utils/LockedEntityKeyChips";
import {
  resolveLogSavedViewTimeRange,
  withResolvedTime,
} from "./LogSavedViewTimeRange";
import {
  buildClearedLogsViewState,
  ClearedLogsViewState,
} from "./LogsViewerDefaults";
import {
  LOGS_EXPLORER_FACET_KEYS,
  buildLogsFacetFiltersFromQuery,
  buildLogsSearchTextFromQuery,
  getLogsFacetChipDisplayKey,
  getLogsQueryValues,
} from "./LogsFacetFilters";
import { serializeSavedViewTimeRange } from "Common/Utils/Telemetry/SavedViewTimeRange";
import { leaveSavedViewDefaultOutUnlessTicked } from "Common/Utils/Telemetry/SavedViewDefault";
import {
  getSavedViewScopeColumnValue,
  getSavedViewScopeQueryValue,
} from "Common/Utils/Telemetry/SavedViewScope";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import DeleteConfirmationMessage from "Common/UI/Components/DeleteConfirmation/DeleteConfirmationMessage";
import { getRecordDisplayName } from "Common/UI/Utils/ModelDisplayName";
import ModelFormModal from "Common/UI/Components/ModelFormModal/ModelFormModal";
import PaginationUtil from "Common/UI/Components/Pagination/PaginationUtil";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import LogSeverity from "Common/Types/Log/LogSeverity";
import LogSavedView from "Common/Models/DatabaseModels/LogSavedView";
import Incident from "Common/Models/DatabaseModels/Incident";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import AddTelemetryToDashboardModal, {
  buildLogChartWidget,
  canAddTelemetryToDashboard,
} from "../Telemetry/AddTelemetryToDashboardModal";
import { buildTelemetryIncidentUrl } from "../Telemetry/TelemetryIncidentPrefill";
import API from "Common/UI/Utils/API/API";
import LocalStorage from "Common/UI/Utils/LocalStorage";
import { readLegacySerializedArray } from "Common/Utils/LegacySerializedArray";
import { describeSearchValue } from "Common/Types/Telemetry/TelemetrySearchQuery";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import AnalyticsModelAPI, {
  ListResult,
} from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import Query from "Common/Types/BaseDatabase/Query";
import Realtime from "Common/UI/Utils/Realtime";
import Log from "Common/Models/AnalyticsModels/Log";
import Span from "Common/Models/AnalyticsModels/Span";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ModelEventType from "Common/Types/Realtime/ModelEventType";
import Select from "Common/Types/BaseDatabase/Select";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import {
  TelemetryEntityLookup,
  useTelemetryEntityLookup,
} from "Common/UI/Utils/Telemetry/UseTelemetryEntityNames";
import OpenStackLogRequestLink from "../OpenStack/OpenStackLogRequestLink";
import TelemetryFirstStepsEmptyState from "../Telemetry/TelemetryFirstStepsEmptyState";
import { useReportTelemetryDataShown } from "../Telemetry/TelemetryFirstRunHost";
import { TelemetryFirstStepsSignal } from "../Telemetry/TelemetryFirstSteps";
import { ResultTotal } from "Common/UI/Utils/Telemetry/ResultTotal";
import useResultTotal, {
  ResultTotalListAnswer,
} from "Common/UI/Utils/Telemetry/UseResultTotal";
import { TelemetryEntityNameMap } from "Common/UI/Utils/Telemetry/TelemetryEntityNames";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { getInventoryItemRoute } from "../../Utils/InventoryItemRoute";
import {
  applyLogsEntityChipDisplay,
  buildFacetDisplayNames,
  buildLogsEntityTypeHints,
  buildLogsScopeEntityChips,
  collectLogsEntityIds,
} from "./LogsEntityChipDisplay";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import { APP_API_URL } from "Common/UI/Config";
import useHashedAddressSearch from "../Telemetry/useHashedAddressSearch";
import {
  HashedAddressSignal,
  getHashedAddressSearchTexts,
} from "Common/Types/Telemetry/HashedAddressSearch";
import ProjectUtil from "Common/UI/Utils/Project";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import TelemetryQueryTimeRange from "Common/Utils/Telemetry/TelemetryQueryTimeRange";
import TelemetryType from "Common/Types/Telemetry/TelemetryType";
import { shouldAdoptTimeRangeOverride } from "../../Utils/SharedTelemetryTimeCursor";
import {
  readTimeRangeFromUrlParams,
  writeTelemetryViewerUrlState,
} from "../../Utils/TelemetryViewerUrlState";
import { queryStringToFilter } from "Common/Types/Log/LogQueryToFilter";
import {
  doesHostOwnLogsView,
  InitialSavedViewResolution,
  mayApplyInitialSavedView,
  resolveInitialSavedView,
} from "../../Utils/InitialSavedView";
import SavedViewReads, { FirstSavedViews } from "../Telemetry/SavedViewReads";
import {
  buildSavedViewQueryForOverrides,
  buildSavedViewQueryOverBase,
} from "../../Utils/SavedViewQueryMerge";
import Navigation from "Common/UI/Utils/Navigation";
import useStableValue from "Common/UI/Utils/UseStableValue";
import Dictionary from "Common/Types/Dictionary";
import { DictionaryEntryValue } from "Common/UI/Components/Dictionary/DictionaryFilterOperator";
import { buildAttributeFilterChips } from "./LogsAttributeFilterChips";
import IconProp from "Common/Types/Icon/IconProp";
import {
  CrossSignalQueryParams,
  toMetricsExplorerQueryParams,
  toTracesExplorerQueryParams,
} from "Common/Utils/Telemetry/CrossSignalScope";
import {
  applyLogsFacetFiltersToQuery,
  applyLogsSessionScopeToQuery,
  buildLogsPivotScope,
  buildSpanChipOpenRoute,
  buildTraceViewRoute,
  carrySessionScopeIntoTracesPivot,
  dropSessionScopeFromPivot,
  extractTraceIdFromSpans,
  formatDroppedScopeHint,
  getDroppedFieldLabel,
  LogsPivotScopeInput,
  LogsPivotScopeResult,
  mergeDroppedScopeFields,
} from "../../Utils/LogsCrossSignalPivot";
import {
  getLogsFilterLinkQuery,
  getTelemetryMonitorLinkParams,
  TelemetryMonitorLinkQuery,
} from "../../Utils/Form/Monitor/TelemetryRule/TelemetryMonitorLink";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorType from "Common/Types/Monitor/MonitorType";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { resolveReplayMomentRouteForSession } from "../../Utils/RumSessionLookup";
import SecurityEventsInSignal from "../SecurityEvents/SecurityEventsInSignal";
import { makeLogSignalId } from "../SessionReplay/Rail/ReplaySignalTypes";
import { LogsViewerOpenedLog } from "Common/UI/Components/LogsViewer/components/OpenedLogLine";
import useOpenedLogLine from "./useOpenedLogLine";
import { buildLogLineLink } from "./LogLineLink";

const LOG_COUNT_PROJECTION_KEYS: ReadonlySet<string> = new Set<string>([
  "projectId",
  "time",
  "primaryEntityId",
  "severityText",
]);

function isProjectionEligibleLogCountQuery(query: Query<Log>): boolean {
  const record: Record<string, unknown> = query as unknown as Record<
    string,
    unknown
  >;

  if (!(record["time"] instanceof InBetween)) {
    return false;
  }

  for (const [key, value] of Object.entries(record)) {
    if (value === undefined) {
      continue;
    }
    if (!LOG_COUNT_PROJECTION_KEYS.has(key)) {
      return false;
    }
    if (
      key === "primaryEntityId" &&
      !(value instanceof ObjectID) &&
      !(value instanceof Includes)
    ) {
      return false;
    }
    if (
      key === "severityText" &&
      typeof value !== "string" &&
      !(value instanceof Includes)
    ) {
      return false;
    }
  }

  return true;
}

export interface ComponentProps {
  id: string;
  serviceIds?: Array<ObjectID> | undefined;
  /*
   * What the `serviceIds` actually are. A log row's `primaryEntityId` is
   * polymorphic — a RUM application page passes its RumApplication id here,
   * a host page its Host id — so the locked scope chip reads e.g.
   * "RUM Application: checkout-web" instead of "Service: <uuid>". Display
   * only: the filter is the id either way. Omitted means "resolve it".
   */
  scopeEntityType?: ServiceType | undefined;
  /*
   * Display-only overrides for the locked chips built from
   * `logQuery.attributes`, keyed by the attribute key as it appears there
   * (e.g. "resource.host.name"). A resource page scopes by a machine
   * identifier the telemetry carries but already has the friendly name
   * loaded; these let the chip show "Host: web-01" while the filter keeps
   * matching the identifier.
   */
  attributeFilterDisplayKeys?: Record<string, string> | undefined;
  attributeFilterDisplayValues?: Record<string, string> | undefined;
  enableRealtime?: boolean;
  traceIds?: Array<string> | undefined;
  spanIds?: Array<string> | undefined;
  /*
   * Base RUM session scope: compiles to `sessionId IN (...)` exactly like
   * traceIds, and is forwarded to the histogram / facets / analytics
   * endpoints so every panel covers the same rows as the list.
   */
  sessionIds?: Array<string> | undefined;
  showFilters?: boolean | undefined;
  noLogsMessage?: string | undefined;
  /*
   * The Logs page's explorer: an empty list that no filter or search
   * narrows offers the setup guide and a longer range instead of "try
   * adjusting filters" (Telemetry/TelemetryFirstSteps). Embeds leave it
   * unset and keep their noLogsMessage, which says how logs reach what the
   * page shows; a list the reader's own chip or search emptied says what
   * to try instead (Common LogsViewer getLogsEmptyMessage).
   */
  offersSetupWhenEmpty?: boolean | undefined;
  /*
   * An embed's own block for an empty list that no chip or search narrows,
   * in place of noLogsMessage: how to get logs here at all (an ESXi host's
   * Logs tab shows how to forward the host's syslog). The Logs page's
   * offersSetupWhenEmpty wins when both are set.
   */
  emptyContentWhenUnfiltered?: ReactElement | undefined;
  logQuery?: Query<Log> | undefined;
  /*
   * The order the list opens in: newest first, unless what it shows reads from the top
   * down, as one request followed across a cloud's services does.
   */
  initialSortOrder?: SortOrder | undefined;
  /*
   * Entity scope with attribute fallback (contract C4): compiles server-side
   * to `hasAny(entityKeys, [...]) OR attributes[attributeKey] =
   * attributeValue` so pre-entityKeys rows (no backfill) still match. Placed
   * on the log query record verbatim under the key "entityScope".
   */
  entityScope?:
    | {
        entityKeys: Array<string>;
        attributeKey: string;
        attributeValue: string;
      }
    | undefined;
  /*
   * How the locked chips of an entity-key scope (`logQuery.entityKeys`, what
   * an Inventory item's page pins) name their entity — "Kubernetes Pod:
   * checkout-7d9f" rather than the key hash the filter matches on. Keyed by
   * entity key; display only. A key without an entry still gets its chip,
   * as "Resource: <key>": a filtered list under an empty chip bar is exactly
   * what this exists to prevent.
   */
  entityKeyDisplays?: LockedEntityKeyDisplayMap | undefined;
  limit?: number | undefined;
  onCountChange?: ((count: number) => void) | undefined;
  onShowDocumentation?: (() => void) | undefined;
  /*
   * Offer "Create monitor" in the toolbar: a Logs monitor watching what the
   * view shows (TelemetryMonitorLink). The Logs page turns it on.
   */
  offersCreateMonitor?: boolean | undefined;
  /*
   * The page this viewer's saved views belong to (issue #5549): the Logs
   * page passes EXPLORER_SAVED_VIEW_SCOPE, a resource's Logs tab its own
   * (buildSavedViewScope, Common/Utils/Telemetry/SavedViewScope). The viewer
   * lists only the views saved on that page, saves new ones to it, and opens
   * on its default, so a view made for one Kubernetes cluster never turns up
   * on the Logs page or on another cluster's tab. A panel about one moment -
   * an incident's, an alert's, a trace's - leaves it unset and offers no
   * saved views.
   */
  savedViewScope?: string | undefined;
  /*
   * When true, mirror time range / chip filters / page / pageSize to the URL
   * via `replaceState` so refresh and back-from-detail restore the view.
   * Off by default because this component is embedded inside other pages
   * (Incident, Alert, Service, etc.) where it must not clobber the URL.
   * Only the main /logs page should opt in.
   */
  syncUrlState?: boolean | undefined;
  /*
   * Controlled shared window (the entity telemetry hub). Unlike a pinned
   * `logQuery.time` window — which describes one fixed moment and resets the
   * whole filter state when it changes — adopting an override change keeps
   * the user's chip filters and can carry a rolling preset. A pinned window
   * still wins when both are present. The host is expected to hand back
   * whatever `onTimeRangeChange` lifted, so an echo of the viewer's own
   * change compares equal and is a no-op.
   */
  timeRangeOverride?: RangeStartAndEndDateTime | undefined;
  /*
   * Fired only for user-initiated window changes inside this viewer (the
   * time picker and histogram drag-zoom) — never when adopting
   * `timeRangeOverride` — so a controlling host can follow without loops.
   */
  onTimeRangeChange?:
    | ((timeRange: RangeStartAndEndDateTime) => void)
    | undefined;
}

const DEFAULT_PAGE_SIZE: number = 100;
const LIVE_POLL_INTERVAL_MS: number = 10000;
// What a saved view is read with: everything applying it sets.
const LOG_SAVED_VIEW_SELECT: Select<LogSavedView> = {
  name: true,
  query: true,
  timeRange: true,
  columns: true,
  sortField: true,
  sortOrder: true,
  pageSize: true,
  isDefault: true,
  createdByUserId: true,
};
const SAVED_VIEW_SEARCH_DEBOUNCE_MS: number = 250;
/*
 * How long the first reads wait for the saved views before going ahead
 * without them (see awaitsInitialSavedView). The saved views are one small
 * read and are normally in long before this; it only bounds a read that never
 * answers, so the list cannot be held behind it.
 */
export const INITIAL_SAVED_VIEW_WAIT_MS: number = 5000;

interface InitialUrlState {
  search: string;
  viewMode: LogsViewMode;
  facetFilters: Map<string, Set<string>>;
  timeRange: RangeStartAndEndDateTime;
  page: number;
  pageSize: number;
  /*
   * The saved view the link named, if any — written by this viewer when one
   * is selected, and carried onto the Insights tab and back so a round trip
   * through Insights returns to the same named view rather than to its
   * filters with the view deselected.
   */
  savedViewId: string | null;
  /*
   * Whether the link named a page size. A saved view the same link names is
   * applied under it, so the restored page means the same rows it did.
   */
  hasPageSize: boolean;
  /*
   * Whether the link described a slice of its own (chips, search or a window).
   * The project's default saved view must not auto-apply over one: a
   * cross-signal pivot, an AI-investigation link or a hand-off from the
   * Insights tab all arrive this way, and overwriting them a tick after
   * mount is what made those links appear to work and then not.
   */
  hasScope: boolean;
  /*
   * Which halves of that slice the link actually spelled out. A link
   * carrying chips but no window is not saying "use the default window" —
   * it is saying nothing about the window, and a saved view named in the
   * same link should keep its own.
   */
  hasFilters: boolean;
  hasRange: boolean;
  hasSearch: boolean;
}

/*
 * How a saved view is applied when the URL that named it also describes a
 * slice of its own.
 *
 * That happens on the way back from the Insights tab: the link says "the
 * DV-IMS view, but with the window and the services I ended up on". The URL
 * is the more recent statement of the two, so it wins over the view's own
 * window and chips — while the view still supplies everything the URL does
 * not carry (columns, sort, page size) and, crucially, its own identity, so
 * the user lands back inside the view they started in rather than on its
 * filters with nothing selected.
 */
interface ApplySavedViewOptions {
  overrideTimeRange?: RangeStartAndEndDateTime | undefined;
  overrideFacetFilters?: Map<string, Set<string>> | undefined;
  // The link's search, applied over the view as one submitted in the bar is.
  overrideSearch?: string | undefined;
  /*
   * The view the page opens on arrives after the page does: what somebody has
   * started to type in the search bar by then stays there.
   */
  keepsDraftSearch?: boolean | undefined;
  /*
   * The page the same link was on, and its page size when it named one: a
   * reload of a view's page 3 opens page 3, not page 1 (issue #4709).
   */
  overridePage?: number | undefined;
  overridePageSize?: number | undefined;
}

const POSITIVE_INT_REGEX: RegExp = /^\d+$/;

/*
 * Parse filter state from `window.location.search` on first mount so refresh
 * + back-from-log-detail restore the view. Only invoked when the consumer
 * passes `syncUrlState`. Defensive: malformed JSON / unknown enum / non-numeric
 * values fall back to defaults rather than throwing.
 */
function readInitialUrlState(defaultPageSize: number): InitialUrlState {
  const params: URLSearchParams = new URLSearchParams(window.location.search);

  const search: string = params.get("search") || "";
  const viewMode: LogsViewMode =
    params.get("view") === "analytics" ? "analytics" : "list";

  const facetFilters: Map<string, Set<string>> = new Map();
  const filtersRaw: string | null = params.get("filters");
  if (filtersRaw) {
    try {
      const parsed: unknown = JSON.parse(filtersRaw);
      if (Array.isArray(parsed)) {
        for (const entry of parsed) {
          if (
            Array.isArray(entry) &&
            entry.length === 2 &&
            typeof entry[0] === "string" &&
            Array.isArray(entry[1])
          ) {
            const values: Set<string> = new Set(
              (entry[1] as Array<unknown>).filter((v: unknown): v is string => {
                return typeof v === "string";
              }),
            );
            if (values.size > 0) {
              facetFilters.set(entry[0], values);
            }
          }
        }
      }
    } catch {
      // malformed JSON → ignore
    }
  }

  const { timeRange, hasRange } = readTimeRangeFromUrlParams(
    params,
    TimeRange.PAST_ONE_HOUR,
  );

  const pageRaw: string | null = params.get("page");
  const page: number =
    pageRaw && POSITIVE_INT_REGEX.test(pageRaw)
      ? Math.max(1, parseInt(pageRaw, 10))
      : 1;
  const pageSizeRaw: string | null = params.get("pageSize");
  const hasPageSize: boolean = Boolean(
    pageSizeRaw && POSITIVE_INT_REGEX.test(pageSizeRaw),
  );
  const pageSize: number = hasPageSize
    ? Math.max(1, parseInt(pageSizeRaw as string, 10))
    : defaultPageSize;

  const savedViewIdRaw: string | null = params.get("savedView");
  const savedViewId: string | null =
    savedViewIdRaw && savedViewIdRaw.trim().length > 0
      ? savedViewIdRaw.trim()
      : null;

  const hasFilters: boolean = facetFilters.size > 0;
  const hasSearch: boolean = search.trim().length > 0;

  return {
    search,
    viewMode,
    facetFilters,
    timeRange,
    page,
    pageSize,
    savedViewId,
    hasPageSize,
    hasScope: hasFilters || hasRange || hasSearch,
    hasFilters,
    hasRange,
    hasSearch,
  };
}

function getColumnsStorageKey(viewerId: string): string {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  return `logs-columns:${projectId?.toString() || "global"}:${viewerId}`;
}

function loadSelectedColumns(viewerId: string): Array<string> {
  const savedValue: unknown = LocalStorage.getItem(
    getColumnsStorageKey(viewerId),
  );

  /*
   * LocalStorage.setItem serializes the value with JSONFunctions
   * .serializeValue, which used to walk a top-level array by key and store
   * { "0": "time", "1": "body" }. A plain Array.isArray check missed that, so
   * every reload quietly handed back the default columns — and the effect that
   * mirrors state to storage then overwrote the user's real selection. Read
   * both shapes so selections saved before the fix survive.
   */
  const savedColumns: Array<unknown> | null =
    readLegacySerializedArray(savedValue);

  if (savedColumns) {
    return normalizeLogsTableColumns(
      savedColumns.filter((value: unknown): value is string => {
        return typeof value === "string";
      }),
    );
  }

  return [...DEFAULT_LOGS_TABLE_COLUMNS];
}

function buildBaseQuery(props: ComponentProps): Query<Log> {
  const query: Query<Log> = {};

  if (props.serviceIds && props.serviceIds.length > 0) {
    query.primaryEntityId = new Includes(props.serviceIds);
  }

  if (props.traceIds && props.traceIds.length > 0) {
    query.traceId = new Includes(props.traceIds);
  }

  if (props.spanIds && props.spanIds.length > 0) {
    query.spanId = new Includes(props.spanIds);
  }

  applyLogsSessionScopeToQuery(query, props.sessionIds);

  if (props.logQuery && Object.keys(props.logQuery).length > 0) {
    for (const key in props.logQuery) {
      (query as any)[key] = (props.logQuery as any)[key] as any;
    }

    /*
     * The attributes map is the one nested object the query is later written
     * INTO (chips land in `attributes[<key>]`), so it must be this query's
     * own copy — sharing the host's object turned every applied attribute
     * chip into a permanent part of the page's scope.
     */
    const pinnedAttributes: unknown = (props.logQuery as any).attributes;

    if (
      pinnedAttributes &&
      typeof pinnedAttributes === "object" &&
      !Array.isArray(pinnedAttributes)
    ) {
      (query as any).attributes = {
        ...(pinnedAttributes as Record<string, unknown>),
      };
    }
  }

  // Contract C4: pass through verbatim; compiled by StatementGenerator.
  if (props.entityScope) {
    (query as any)["entityScope"] = props.entityScope;
  }

  return query;
}

/*
 * A host's logQuery by value, less its pinned window (the viewer follows
 * that on its own; see getPinnedTimeRangeKey). Hosts hand over a new but
 * equal query whenever they re-read one: the incident and alert pages on
 * every background refresh, the telemetry snapshot card whenever it
 * re-derives a companion. Only a change of value is a new scope. The
 * base-scope effect compares its rebuilt list query the same way.
 */
function getLogQueryScopeKey(logQuery: Query<Log> | undefined): string {
  if (!logQuery) {
    return "";
  }

  const scope: Record<string, unknown> = {
    ...(logQuery as Record<string, unknown>),
  };
  delete scope["time"];

  return JSON.stringify(scope);
}

// Everything buildBaseQuery scopes the list by, by value.
function getLogsScopeKey(props: ComponentProps): string {
  return JSON.stringify({
    serviceIds: (props.serviceIds || []).map((serviceId: ObjectID): string => {
      return serviceId.toString();
    }),
    traceIds: props.traceIds || [],
    spanIds: props.spanIds || [],
    sessionIds: props.sessionIds || [],
    logQuery: getLogQueryScopeKey(props.logQuery),
    entityScope: props.entityScope || null,
  });
}

function getPinnedTimeRangeKey(
  pinnedTimeRange: RangeStartAndEndDateTime | null,
): string {
  const window: InBetween<Date> | null = TelemetryQueryTimeRange.toDateWindow(
    pinnedTimeRange?.startAndEndDate,
  );

  if (!window) {
    return "";
  }

  return `${window.startValue.getTime()}|${window.endValue.getTime()}`;
}

/*
 * A host's id list as the strings the histogram and facet requests carry, or
 * undefined when it names none.
 */
function toIdStrings(
  ids: Array<ObjectID | string> | undefined,
): Array<string> | undefined {
  if (!ids || ids.length === 0) {
    return undefined;
  }

  return ids.map((id: ObjectID | string): string => {
    return id.toString();
  });
}

function getApiUrl(path: string): URL {
  return URL.fromString(APP_API_URL.toString()).addRoute(path);
}

function getHeaders(): Record<string, string> {
  return ModelAPI.getCommonHeaders();
}

async function postApi(
  path: string,
  data: JSONObject,
): Promise<HTTPResponse<JSONObject>> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse = await API.post(
    {
      url: getApiUrl(path),
      data,
      headers: getHeaders(),
    },
  );

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return response;
}

const DashboardLogsViewer: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  // The pivot buttons' tooltips are written in the reader's language.
  const translator: Translator = useTranslator();
  const effectiveDefaultPageSize: number = props.limit || DEFAULT_PAGE_SIZE;

  /*
   * URL → state seeding. Only read the URL if the consumer asked for it; when
   * disabled (the default, for embedded usages), keep the historical defaults
   * so we don't accidentally pick up unrelated query params from the host
   * page.
   */
  const initialUrlState: InitialUrlState | null = useMemo(() => {
    if (!props.syncUrlState) {
      return null;
    }
    return readInitialUrlState(effectiveDefaultPageSize);
  }, [props.syncUrlState, effectiveDefaultPageSize]);

  /*
   * A caller that puts an explicit `time` window on logQuery is describing a
   * moment, not a filter — the incident and alert pages pass the window the
   * monitor actually evaluated over when it opened the event. Adopt it as the
   * picker's value so the whole viewer (list, histogram, facets) is anchored
   * there. Without this the viewer silently re-stamps its rolling default over
   * the window, and an incident from last Tuesday renders the past hour of
   * unrelated logs under the heading "Logs for this incident".
   *
   * Resolved as CUSTOM, so live polling and preset re-anchoring leave it alone.
   * Null for every caller that passes no window (the resource log pages), which
   * keeps the historical PAST_ONE_HOUR default for them.
   */
  const pinnedTimeRange: RangeStartAndEndDateTime | null = useMemo(() => {
    return TelemetryQueryTimeRange.getPinnedRangeForQuery(
      props.logQuery,
      TelemetryType.Log,
    );
  }, [props.logQuery]);

  /*
   * Resolved once, on mount, and shared by the two states below so the log
   * list and the picker cannot start out describing different windows. Held in
   * state rather than a memo because it is a seed: later renders must not
   * recompute it, or a caller rebuilding its query would keep yanking the user
   * back to the pin. The props-sync effect below is what follows a genuinely
   * new window.
   */
  const [initialTimeRange] = useState<RangeStartAndEndDateTime>(() => {
    return (
      pinnedTimeRange ||
      props.timeRangeOverride ||
      initialUrlState?.timeRange || { range: TimeRange.PAST_ONE_HOUR }
    );
  });

  const [logs, setLogs] = useState<Array<Log>>([]);
  /*
   * The window the rows on screen were read in: the filters' own, or -
   * while live - the window up to now the latest read took. A line's link
   * pins it (getLogLink), so the list under the line is the one it was
   * copied from.
   */
  const [rowsWindow, setRowsWindow] = useState<InBetween<Date> | null>(null);
  // Under the Logs page's explanation: data drawn means it gives way.
  useReportTelemetryDataShown(logs.length > 0);
  const [error, setError] = useState<string>("");
  /*
   * Why the list did not load (issue #4707). Shown where the rows go, so the
   * search bar, the time range and the filters stay on screen to narrow a
   * search that took too long. It used to replace the whole page, with
   * "Server Error".
   */
  const [listError, setListError] = useState<TelemetryLoadError | undefined>(
    undefined,
  );
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [searchQuery, setSearchQuery] = useState<string>(
    initialUrlState?.search || "",
  );
  const [submittedSearch, setSubmittedSearch] = useState<string>(
    initialUrlState?.search || "",
  );
  const submittedSearchRef: React.MutableRefObject<string> =
    useRef<string>(submittedSearch);
  submittedSearchRef.current = submittedSearch;

  const [filterOptions, setFilterOptions] = useState<Query<Log>>(() => {
    const base: Query<Log> = buildBaseQuery(props);
    const defaultRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(initialTimeRange);
    (base as any).time = new InBetween<Date>(
      defaultRange.startValue,
      defaultRange.endValue,
    );
    const pinnedAttributes: Dictionary<DictionaryEntryValue> | undefined = (
      props.logQuery as any
    )?.attributes as Dictionary<DictionaryEntryValue> | undefined;
    const withTypedSearch: Query<Log> =
      initialUrlState?.search && initialUrlState.search.trim().length > 0
        ? preserveBaseAttributesInTypedFilter(
            {
              ...base,
              ...(queryStringToFilter(initialUrlState.search) as Query<Log>),
            } as Query<Log>,
            pinnedAttributes,
          )
        : base;
    /*
     * URL-hydrated chips and search must reach the list query too, not just
     * the chip row and the histogram — otherwise every filter-carrying deep
     * link (cross-signal pivots, AI-insight investigation links, exception
     * occurrence links, shared search URLs) lands on a page whose UI claims a
     * scope the list silently ignores.
     */
    return applyLogsFacetFiltersToQuery(
      withTypedSearch,
      initialUrlState?.facetFilters || new Map(),
    );
  });
  // Render-time mirror, so a list answer can tell whether it is still current.
  const filterOptionsRef: React.MutableRefObject<Query<Log>> =
    useRef<Query<Log>>(filterOptions);
  filterOptionsRef.current = filterOptions;
  const [page, setPage] = useState<number>(initialUrlState?.page || 1);
  const [pageSize, setPageSize] = useState<number>(
    initialUrlState?.pageSize || effectiveDefaultPageSize,
  );
  /*
   * The list endpoint's `count` — a lower bound, not a total (it skips
   * COUNT(*)). The total is `resultTotal`; this seeds the footer meanwhile.
   */
  const [totalCount, setTotalCount] = useState<number>(0);
  // The newest page the list committed, for the result total (see fetchItems).
  const [resultTotalListAnswer, setResultTotalListAnswer] =
    useState<ResultTotalListAnswer<Query<Log>> | null>(null);
  // Bumped when a live poll lands, so the moved window is counted again.
  const [resultTotalRefreshKey, setResultTotalRefreshKey] = useState<number>(0);
  /*
   * The query that page was fetched with: a live poll's carries a fresher
   * window than `filterOptions`, and the count has to match it.
   */
  const resultTotalListQueryRef: React.MutableRefObject<Query<Log> | null> =
    useRef<Query<Log> | null>(null);
  const [sortField, setSortField] = useState<LogsSortField>("time");
  const [sortOrder, setSortOrder] = useState<SortOrder>(
    props.initialSortOrder || SortOrder.Descending,
  );
  const [isLiveEnabled, setIsLiveEnabled] = useState<boolean>(false);
  const [isLiveUpdating, setIsLiveUpdating] = useState<boolean>(false);
  const [isInspectingLog, setIsInspectingLog] = useState<boolean>(false);
  const [isScrollAutoPaused, setIsScrollAutoPaused] = useState<boolean>(false);
  const [liveResumeOverride, setLiveResumeOverride] = useState<boolean>(false);
  const [lastLiveUpdatedAt, setLastLiveUpdatedAt] = useState<Date | null>(null);
  const isLiveAutoPaused: boolean =
    isLiveEnabled &&
    !liveResumeOverride &&
    (isInspectingLog || isScrollAutoPaused);

  useEffect(() => {
    if (!isInspectingLog && !isScrollAutoPaused) {
      setLiveResumeOverride(false);
    }
  }, [isInspectingLog, isScrollAutoPaused]);
  const [savedViews, setSavedViews] = useState<Array<LogSavedView>>([]);
  // How many saved views this page has: the list reads its first ones.
  const [savedViewCount, setSavedViewCount] = useState<number>(0);
  // What a search of the saved views found, past the first ones (#10646).
  const [foundSavedViews, setFoundSavedViews] = useState<Array<LogSavedView>>(
    [],
  );
  const savedViewSearchTimerRef: React.MutableRefObject<number | null> = useRef<
    number | null
  >(null);
  const savedViewSearchSequenceRef: React.MutableRefObject<number> =
    useRef<number>(0);
  /*
   * Seeded from the URL like every other carried field.
   *
   * Seeded null, the mirror effect below ran on the first commit with
   * nothing to write, and buildTelemetryViewerUrlParams pre-nulls every
   * owned param — so setQueryString DELETED the id the link had just handed
   * over, and the notify pushed the stripped query string into the nav tabs,
   * taking it out of the Insights href too. It came back once the saved-view
   * fetch resolved, but was lost for good if that fetch failed, and lost for
   * any refresh or tab click inside that window.
   */
  const [selectedSavedViewId, setSelectedSavedViewId] = useState<string | null>(
    initialUrlState?.savedViewId ?? null,
  );
  const [selectedColumns, setSelectedColumns] = useState<Array<string>>(() => {
    return loadSelectedColumns(props.id);
  });
  const [showCreateSavedViewModal, setShowCreateSavedViewModal] =
    useState<boolean>(false);
  const [savedViewToEdit, setSavedViewToEdit] = useState<
    LogSavedView | undefined
  >(undefined);
  const [savedViewToDelete, setSavedViewToDelete] = useState<
    LogSavedView | undefined
  >(undefined);
  const [isSavedViewLoading, setIsSavedViewLoading] = useState<boolean>(false);
  /*
   * Set once the saved-view fetch has settled, however it settled.
   *
   * The initial-view effect used to gate on `!isSavedViewLoading`, which it
   * reads out of the same commit that STARTS the fetch — the flag is still
   * false there, so the effect ran against an empty list, marked itself done,
   * and no default view was ever applied. Gating on "has the fetch finished"
   * instead of "is it not running" removes the race.
   */
  const [hasFetchedSavedViews, setHasFetchedSavedViews] =
    useState<boolean>(false);
  const [viewMode, setViewMode] = useState<LogsViewMode>(
    initialUrlState?.viewMode || "list",
  );

  const hasAppliedInitialSavedView: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  // Whether this viewer's page has saved views of its own (savedViewScope).
  const offersSavedViews: boolean = Boolean(props.savedViewScope);

  /*
   * Whether a host or link owns what this viewer shows: a pinned moment, a
   * controlled window, or a panel with no saved views of its own. The page's
   * default saved view never applies over one. A resource's Logs tab does
   * not own it: its default is a view saved on that very tab (issue #5549),
   * so it opens there as the Logs page's opens on the Logs page.
   */
  const hostOwnsView: boolean = doesHostOwnLogsView({
    hasPinnedTimeRange: Boolean(pinnedTimeRange),
    hasTimeRangeOverride: Boolean(props.timeRangeOverride),
    savedViewScope: props.savedViewScope,
  });

  /*
   * Whether the list, the chart and the facets wait for the saved views
   * before their first reads (issue #4709).
   *
   * The explorer applies a saved view on load when the link names one -
   * every reload once a view is selected, since the URL carries it - and,
   * on a link with no scope of its own, the project's default view. Reading
   * first and applying the view a moment later sent all three reads twice
   * on those loads, and showed rows the view then replaced. So where a view
   * may apply they wait for the answer, and read once, what the page will
   * show. Embeds and links with a scope of their own never wait: no view
   * applies to them. INITIAL_SAVED_VIEW_WAIT_MS bounds the wait.
   */
  const [awaitsInitialSavedView, setAwaitsInitialSavedView] = useState<boolean>(
    (): boolean => {
      // A tab that reads no URL has nothing in it to protect.
      return mayApplyInitialSavedView({
        urlSavedViewId: initialUrlState?.savedViewId,
        hasUrlScope: Boolean(initialUrlState?.hasScope),
        hostOwnsView: hostOwnsView,
      });
    },
  );

  // Facet state
  const [facetData, setFacetData] = useState<FacetData>({});
  /*
   * Per-facet search text for resource facets (primaryEntityId / hostId / etc.).
   * When the user types into a facet's search box, this updates and triggers
   * fetchFacets, which forwards the text to /telemetry/logs/facets so the
   * backend can scan the full Postgres source-of-truth, not just the loaded
   * subset.
   */
  const [facetSearchText, setFacetSearchText] = useState<
    Record<string, string>
  >({});
  const [facetLoading, setFacetLoading] = useState<boolean>(false);
  /*
   * Facets the server could not count in time, and why the facets did not
   * load at all: the sidebar says so instead of "No values" or zeros.
   */
  const [timedOutFacets, setTimedOutFacets] = useState<Array<string>>([]);
  const [failedFacets, setFailedFacets] = useState<Record<string, string>>({});
  const [facetError, setFacetError] = useState<TelemetryLoadError | undefined>(
    undefined,
  );

  // Track user-applied facet filters: Map<facetKey, Set<value>>
  const [appliedFacetFilters, setAppliedFacetFilters] = useState<
    Map<string, Set<string>>
  >(initialUrlState?.facetFilters || new Map());

  /*
   * The chips as the last chip edit left them, ahead of the render that
   * shows it. A click on a checked facet value takes off every chip that
   * lit it, one call each, in the same tick: each call has to start from
   * the one before it, not from the render both were made in.
   */
  const appliedFacetFiltersRef: React.MutableRefObject<
    Map<string, Set<string>>
  > = useRef<Map<string, Set<string>>>(appliedFacetFilters);
  appliedFacetFiltersRef.current = appliedFacetFilters;

  // Time range state — single source of truth for histogram, facets, and log query
  const [timeRange, setTimeRange] =
    useState<RangeStartAndEndDateTime>(initialTimeRange);

  /*
   * Render-time mirror of `timeRange` for the adopt effect below. The effect
   * must compare an override against the *current* window without listing
   * `timeRange` in its deps — otherwise the user's own zoom would re-run it
   * against a stale override and get yanked straight back.
   */
  const timeRangeRef: React.MutableRefObject<RangeStartAndEndDateTime> =
    useRef<RangeStartAndEndDateTime>(timeRange);
  timeRangeRef.current = timeRange;

  /*
   * What the list is scoped to and pinned to, by value: the effect below
   * runs when either one really changes, and never because a host handed
   * over an equal query again. Re-running it for that would throw away a
   * zoom the reader made in here (the incident page's background refresh
   * did exactly that), along with their page and their typed search.
   */
  const scopeKey: string = useMemo((): string => {
    return getLogsScopeKey(props);
  }, [
    props.serviceIds,
    props.traceIds,
    props.spanIds,
    props.sessionIds,
    props.logQuery,
    props.entityScope,
  ]);
  const logQueryScopeKey: string = useMemo((): string => {
    return getLogQueryScopeKey(props.logQuery);
  }, [props.logQuery]);
  const pinnedTimeRangeKey: string = getPinnedTimeRangeKey(pinnedTimeRange);

  // The pin this viewer last followed; see the effect below.
  const lastPinnedTimeRangeRef: React.MutableRefObject<RangeStartAndEndDateTime | null> =
    useRef<RangeStartAndEndDateTime | null>(pinnedTimeRange);

  /*
   * The scope the list query was last built for: to begin with, the one the
   * filterOptions initializer above built it for.
   */
  const [builtScopeKey, setBuiltScopeKey] = useState<string>(scopeKey);

  /*
   * False for the one render between a host handing over a new scope and
   * the effect below rebuilding the list query for it. The chart and facet
   * requests read the host's ids straight from props but the rest of their
   * scope from the list query (applyTypedLogFilterToRequest), so in that
   * render they would mix the new ids with the old query - and the query's
   * ids win - sending one request for the PREVIOUS scope before the one for
   * the new. They wait that render out instead.
   */
  const isListQueryOnScope: boolean = scopeKey === builtScopeKey;

  useEffect(() => {
    const previousPin: RangeStartAndEndDateTime | null =
      lastPinnedTimeRangeRef.current;
    lastPinnedTimeRangeRef.current = pinnedTimeRange;

    /*
     * Only a pin that differs by value from the one it replaces is the
     * host describing a different moment (the incident page re-reading
     * another window, a snapshot zoomed or reset, the investigation drawer
     * re-pinned). The same pin again is not, and must not take the reader
     * back to it: the traces and exceptions explorers keep to the same
     * rule.
     */
    const isNewPin: boolean =
      Boolean(pinnedTimeRange) &&
      !TelemetryQueryTimeRange.isSameRange(pinnedTimeRange, previousPin);

    /*
     * Nothing to rebuild unless the scope or the pin really changed. That is
     * the case right after mount, every time: the initializer has just built
     * this very query from the same props and the same URL. Rebuilding it
     * anyway (issue #4709) resolved a relative window again a few
     * milliseconds later - a new query, so the list ran twice on every page
     * load, at the full cost of a long search each time - and put the page
     * back to 1, losing the page a refresh or a shared link restored. A pin
     * that went away with the scope unchanged is not a change either: the
     * window it left behind is the one on screen.
     */
    if (!isNewPin && scopeKey === builtScopeKey) {
      return;
    }

    setBuiltScopeKey(scopeKey);

    const base: Query<Log> = buildBaseQuery(props);

    /*
     * A new pinned window is followed rather than re-stamping the window
     * the user is currently looking at. Anything else (a new scope under
     * the same pin, or no pin at all) keeps the user's current picker
     * value, a zoom made in here included: stamping the pin back onto the
     * list alone would leave it describing a different window from the
     * picker and the histogram.
     */
    const nextTimeRange: RangeStartAndEndDateTime =
      isNewPin && pinnedTimeRange ? pinnedTimeRange : timeRange;

    /*
     * Compare by value, not identity: setting state from an equal window
     * would re-render and rebuild for nothing.
     */
    if (
      isNewPin &&
      pinnedTimeRange &&
      !TelemetryQueryTimeRange.isSameRange(pinnedTimeRange, timeRange)
    ) {
      setTimeRange(pinnedTimeRange);
    }

    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(nextTimeRange);
    (base as any).time = new InBetween<Date>(
      dateRange.startValue,
      dateRange.endValue,
    );
    /*
     * The applied chips survive a base-scope change (only the base + window
     * are re-stamped), so they must stay compiled into the list query, the
     * ones a link hydrated included. Read from the render closure like
     * `timeRange` above: chip CHANGES flow through the interaction
     * handlers, not through this effect.
     */
    const nextFilterOptions: Query<Log> = applyLogsFacetFiltersToQuery(
      base,
      appliedFacetFilters,
    );

    /*
     * The pass right after mount rebuilds exactly the query the initializer
     * built; only the clock under a relative window ("past 1 day") has moved
     * on. Stamping that in anyway gave the query a new identity (and reset a
     * page restored from the URL), so every page load ran the list query a
     * second time — the most expensive request on the page, and on a long
     * window the one closest to the server's query timeout. Every path that
     * moves `time` also moves `timeRange`, so the same window plus the same
     * query outside `time` is nothing new to fetch.
     */
    if (
      TelemetryQueryTimeRange.isSameRange(nextTimeRange, timeRange) &&
      getLogQueryScopeKey(nextFilterOptions) ===
        getLogQueryScopeKey(filterOptions)
    ) {
      return;
    }

    setFilterOptions(nextFilterOptions);
    setPage(1);
  }, [scopeKey, pinnedTimeRangeKey]);

  /*
   * Mirror time range / chip filters / page / pageSize to the URL so refresh
   * and back-from-log-detail restore the view. `replaceState` keeps history
   * clean. Opt-in via `syncUrlState` — embedded usages (Incident, Alert,
   * Service detail pages, etc.) leave this off so they don't clobber the
   * host page's URL.
   */
  useEffect(() => {
    if (!props.syncUrlState) {
      return;
    }
    const params: URLSearchParams = new URLSearchParams();
    if (submittedSearch.trim().length > 0) {
      params.set("search", submittedSearch.trim());
    }
    if (appliedFacetFilters.size > 0) {
      const tuples: Array<[string, Array<string>]> = Array.from(
        appliedFacetFilters.entries(),
      ).map(([key, values]: [string, Set<string>]): [string, Array<string>] => {
        return [key, Array.from(values)];
      });
      params.set("filters", JSON.stringify(tuples));
    }
    /*
     * Written even when it equals this explorer's default: the Viewer and
     * Insights tabs now hand their scope to each other through these params,
     * and a window that is not written down cannot be carried — "absent
     * means my default" quietly changes the window whenever the two tabs
     * start from different ones.
     */
    params.set("range", timeRange.range);
    if (timeRange.range === TimeRange.CUSTOM && timeRange.startAndEndDate) {
      params.set("start", timeRange.startAndEndDate.startValue.toISOString());
      params.set("end", timeRange.startAndEndDate.endValue.toISOString());
    }
    if (page > 1) {
      params.set("page", String(page));
    }
    if (pageSize !== effectiveDefaultPageSize) {
      params.set("pageSize", String(pageSize));
    }
    if (viewMode === "analytics") {
      params.set("view", "analytics");
    }
    /*
     * The selected saved view travels with the filters it produced. Without
     * it the Insights tab could inherit the right slice but not the name of
     * the view it came from, and coming back would leave the user with a
     * view's filters and no view selected — which looks like the selection
     * was lost.
     */
    if (selectedSavedViewId) {
      params.set("savedView", selectedSavedViewId);
    }

    writeTelemetryViewerUrlState(Object.fromEntries(params.entries()));
  }, [
    props.syncUrlState,
    submittedSearch,
    viewMode,
    appliedFacetFilters,
    timeRange,
    page,
    pageSize,
    effectiveDefaultPageSize,
    selectedSavedViewId,
  ]);

  const select: Select<Log> = useMemo(() => {
    return {
      body: true,
      time: true,
      projectId: true,
      primaryEntityId: true,
      /*
       * primaryEntityId is polymorphic. The row's type is the hint the
       * shared viewer passes to the name resolver, so a RUM application or
       * host id goes straight to its own table instead of probing each one.
       */
      primaryEntityType: true,
      spanId: true,
      traceId: true,
      sessionId: true,
      severityText: true,
      attributes: true,
    };
  }, []);

  /*
   * The one line the Logs page's address opens by its id, above the list
   * (#9620): read with the list's columns, as the reader.
   */
  const openedLog: LogsViewerOpenedLog | undefined = useOpenedLogLine({
    isEnabled: Boolean(props.syncUrlState),
    select,
  });

  /*
   * The host's ids for the API calls, by value. Pages hand over new arrays on
   * every render (`serviceIds={[modelId]}`); keyed on those, the chart and
   * the facets were read again whenever the page re-rendered.
   */
  const serviceIdStrings: Array<string> | undefined = useStableValue(
    toIdStrings(props.serviceIds),
  );

  /*
   * Resolve every entity id a chip can show — the page's locked scope and
   * any user / URL / saved-view `primaryEntityId` chip — in ONE lookup, so
   * chips name the entity ("RUM Application: checkout-web") instead of
   * showing a raw UUID. Not Service-only: a RUM application, host or
   * cluster id lives in its own table. When the page said what its scope
   * ids are, they are hinted straight to that table. Filtering still uses
   * the stable id; this only maps that id to a label.
   */
  const entityChipIds: Array<string> = useMemo(() => {
    return collectLogsEntityIds({
      scopeIds: props.serviceIds,
      appliedFacetFilters,
    });
  }, [props.serviceIds, appliedFacetFilters]);

  const entityTypeHints: Record<string, ServiceType> | undefined =
    useMemo(() => {
      return buildLogsEntityTypeHints(props.serviceIds, props.scopeEntityType);
    }, [props.serviceIds, props.scopeEntityType]);

  /*
   * The names, and the ids every read answered nothing for: a chip a link
   * or a saved view brought naming a deleted service reads "No longer
   * available", never its id (#11213).
   */
  const entityLookup: TelemetryEntityLookup = useTelemetryEntityLookup(
    entityChipIds,
    { typeHints: entityTypeHints },
  );
  const entityNameMap: TelemetryEntityNameMap = entityLookup.names;

  /*
   * Extract trace/span IDs for API calls (histogram + facets must respect these
   * base filters so they reflect the same scope as the logs list)
   */
  const traceIdStrings: Array<string> | undefined = useStableValue(
    toIdStrings(props.traceIds),
  );

  const spanIdStrings: Array<string> | undefined = useStableValue(
    toIdStrings(props.spanIds),
  );

  const sessionIdStrings: Array<string> | undefined = useStableValue(
    toIdStrings(props.sessionIds),
  );

  /*
   * Extract attribute filters from logQuery for the chips, the
   * histogram/facets API calls and the cross-signal pivots.
   *
   * These are NOT `Record<string, string>`. Since the attribute filter rows
   * gained an operator dropdown, every operator other than `=` stores an
   * operator instance (`Includes`, `Search`, `NotEqual`, ...) as the value —
   * that is what the log monitor's criteria form writes into
   * `MonitorStepLogMonitor.attributes` and what `toQuery()` hands over here.
   * Typing them as strings is what let one reach `ActiveFilterChips` and
   * throw "Objects are not valid as a React child", taking the criteria modal
   * down with it. Each consumer below decides for itself how to narrow them.
   */
  const logQueryAttributes: Dictionary<DictionaryEntryValue> | undefined =
    useMemo(() => {
      if (!props.logQuery) {
        return undefined;
      }

      const attributes: Dictionary<DictionaryEntryValue> | undefined = (
        props.logQuery as any
      ).attributes as Dictionary<DictionaryEntryValue> | undefined;

      if (!attributes || Object.keys(attributes).length === 0) {
        return undefined;
      }

      return attributes;
      /*
       * Keyed on the query's value, not on the object: the chart and the
       * facet counts reload whenever this changes identity, and an equal
       * query handed over again must not reload them.
       */
    }, [logQueryScopeKey]);

  /*
   * Extract the entityKeys membership filter from logQuery so the histogram
   * and facets reflect the same entity scope as the logs list (the backend
   * accepts a top-level `entityKeys: Array<string>` on both endpoints).
   */
  const logQueryEntityKeys: Array<string> | undefined = useMemo(() => {
    if (!props.logQuery) {
      return undefined;
    }

    const values: Array<string> = getLogsQueryValues(
      (props.logQuery as any)["entityKeys"],
    );

    if (values.length === 0) {
      return undefined;
    }

    return values;
    // By value, like logQueryAttributes above.
  }, [logQueryScopeKey]);

  // Every view the page knows: the ones read, and what a search found.
  const knownSavedViews: Array<LogSavedView> = useMemo(() => {
    return SavedViewReads.merge<LogSavedView>(savedViews, foundSavedViews);
  }, [savedViews, foundSavedViews]);

  const savedViewOptions: Array<LogsSavedViewOption> = useMemo(() => {
    return [...knownSavedViews]
      .sort((left: LogSavedView, right: LogSavedView) => {
        if (Boolean(left.isDefault) !== Boolean(right.isDefault)) {
          return left.isDefault ? -1 : 1;
        }

        return (left.name || "").localeCompare(right.name || "");
      })
      .map((savedView: LogSavedView): LogsSavedViewOption => {
        return {
          id: savedView.id?.toString() || "",
          name: savedView.name || "Untitled View",
          isDefault: Boolean(savedView.isDefault),
        };
      });
  }, [knownSavedViews]);

  const selectedSavedView: LogSavedView | undefined = useMemo(() => {
    return knownSavedViews.find((savedView: LogSavedView) => {
      return savedView.id?.toString() === selectedSavedViewId;
    });
  }, [knownSavedViews, selectedSavedViewId]);

  // The view applied, for a read that must hold it.
  const selectedSavedViewIdRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  selectedSavedViewIdRef.current = selectedSavedViewId;

  // This page's views: the project's, of this page's scope (issue #5549).
  const getSavedViewsQuery: (projectId: ObjectID) => Query<LogSavedView> = (
    projectId: ObjectID,
  ): Query<LogSavedView> => {
    return {
      projectId: projectId,
      scope: getSavedViewScopeQueryValue(props.savedViewScope!),
    } as Query<LogSavedView>;
  };

  // --- Fetch logs ---

  /*
   * The first views by name, and what they do not hold (#10646): the view
   * the link named (until it is applied), the one applied, any the caller
   * names (a view just saved), and the page's default - each read by
   * itself, so a view past the first ones is neither taken for one deleted
   * nor dropped from the link.
   */
  const fetchSavedViews: (holdIds?: Array<string>) => Promise<void> =
    useCallback(
      async (holdIds?: Array<string>): Promise<void> => {
        try {
          setIsSavedViewLoading(true);

          const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

          // A panel with no saved views asks for none.
          if (!projectId || !props.savedViewScope) {
            setSavedViews([]);
            return;
          }

          const query: Query<LogSavedView> = getSavedViewsQuery(projectId);
          const first: FirstSavedViews<LogSavedView> =
            await SavedViewReads.readFirst<LogSavedView>({
              modelType: LogSavedView,
              query: query,
              select: LOG_SAVED_VIEW_SELECT,
            });
          const held: Array<LogSavedView> =
            await SavedViewReads.readHeld<LogSavedView>({
              modelType: LogSavedView,
              query: query,
              select: LOG_SAVED_VIEW_SELECT,
              known: first.views,
              count: first.count,
              ids: [
                ...(hasAppliedInitialSavedView.current
                  ? []
                  : [initialUrlState?.savedViewId]),
                selectedSavedViewIdRef.current,
                ...(holdIds || []),
              ],
              readsDefault: true,
            });

          setSavedViews(SavedViewReads.merge<LogSavedView>(first.views, held));
          setSavedViewCount(first.count);
        } catch (err) {
          setError(API.getFriendlyMessage(err));
        } finally {
          setIsSavedViewLoading(false);
          setHasFetchedSavedViews(true);
        }
      },
      [props.savedViewScope],
    );

  /*
   * What is typed into a saved-view search, searched on the server once
   * this page has more views than were read (#10646).
   */
  const searchSavedViews: (text: string) => void = useCallback(
    (text: string): void => {
      if (savedViewSearchTimerRef.current !== null) {
        window.clearTimeout(savedViewSearchTimerRef.current);
      }

      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
      const trimmed: string = text.trim();

      if (
        !projectId ||
        !props.savedViewScope ||
        !trimmed ||
        savedViewCount <= savedViews.length
      ) {
        return;
      }

      const sequence: number = ++savedViewSearchSequenceRef.current;

      savedViewSearchTimerRef.current = window.setTimeout(() => {
        SavedViewReads.search<LogSavedView>({
          modelType: LogSavedView,
          query: getSavedViewsQuery(projectId),
          select: LOG_SAVED_VIEW_SELECT,
          text: trimmed,
        })
          .then((found: Array<LogSavedView>) => {
            if (sequence === savedViewSearchSequenceRef.current) {
              setFoundSavedViews(found);
            }
          })
          .catch(() => {
            // The views read first are still listed.
          });
      }, SAVED_VIEW_SEARCH_DEBOUNCE_MS);
    },
    [props.savedViewScope, savedViewCount, savedViews.length],
  );

  useEffect(() => {
    return () => {
      if (savedViewSearchTimerRef.current !== null) {
        window.clearTimeout(savedViewSearchTimerRef.current);
      }
    };
  }, []);

  type FetchOptions = {
    skipLoadingState?: boolean;
    /*
     * Count the result set again once this page lands: a live poll, whose
     * window has moved. Realtime refreshes leave it be — on a busy project
     * they arrive many times a second.
     */
    refreshResultTotal?: boolean;
  };

  /*
   * Render-time mirror of the live switch, read when a request is built (see
   * fetchItems): turning live mode on or off is not a new list request.
   */
  const isLiveEnabledRef: React.MutableRefObject<boolean> =
    useRef<boolean>(isLiveEnabled);
  isLiveEnabledRef.current = isLiveEnabled;

  /*
   * The newest list request, and whether it is still out. Only the newest
   * request may paint the list, say why it failed, move the page or clear the
   * loaders: an older one that lands late - for filters the reader has since
   * changed, a search stopped at the time limit long after the narrower one
   * that replaced it landed (issue #4707), or a live poll a change overtook -
   * would paint rows or an error for a query nobody is looking at any more.
   */
  const listRequestSequenceRef: React.MutableRefObject<number> =
    useRef<number>(0);
  const isListRequestOutRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  /*
   * One list request per call, for the filters, page, page size and sort on
   * screen - which are all that its identity follows, so the list is read
   * again exactly when one of them really changes (issue #4709).
   */
  const fetchItems: (options?: FetchOptions) => Promise<void> = useCallback(
    async (options: FetchOptions = {}): Promise<void> => {
      const { skipLoadingState = false, refreshResultTotal = false } = options;

      /*
       * A live poll never replaces a list request still out. That request
       * already reads the window up to now (see below), and replacing it
       * would throw its answer away - on a list slower than the poll, every
       * answer. The traces explorer keeps the same rule.
       */
      if (skipLoadingState && isListRequestOutRef.current) {
        return;
      }

      const sequence: number = ++listRequestSequenceRef.current;
      const isNewest: () => boolean = (): boolean => {
        return listRequestSequenceRef.current === sequence;
      };

      // The list is read again at another page: its loader stays up for it.
      let isReadElsewhere: boolean = false;

      isListRequestOutRef.current = true;
      setError("");

      if (skipLoadingState) {
        setIsLiveUpdating(true);
      } else {
        setIsLoading(true);
        setListError(undefined);
      }

      try {
        /*
         * While live, a request reads its preset window up to now, whatever
         * sent it: a poll, or a change made while live (turning live on from
         * page 3, a new page size). Otherwise it reads the window the filters
         * were set with - resolved once, when they were.
         */
        const readsLiveWindow: boolean =
          isLiveEnabledRef.current &&
          timeRangeRef.current.range !== TimeRange.CUSTOM;

        let query: Query<Log> = filterOptions;

        if (readsLiveWindow) {
          const freshRange: InBetween<Date> =
            RangeStartAndEndDateTimeUtil.getStartAndEndDate(
              timeRangeRef.current,
            );
          query = {
            ...filterOptions,
            time: new InBetween<Date>(
              freshRange.startValue,
              freshRange.endValue,
            ),
          };
        }

        const listResult: ListResult<Log> =
          await AnalyticsModelAPI.getList<Log>({
            modelType: Log,
            query: query,
            limit: pageSize,
            skip: (page - 1) * pageSize,
            select: select,
            sort: {
              [sortField]: sortOrder,
            } as Record<string, SortOrder>,
            requestOptions: {},
          });

        if (!isNewest()) {
          return;
        }

        /*
         * A page past the end of the results - an old link to page 40 of
         * what is now 3 pages, a page number typed too high - comes back
         * empty, with the count of what the list does hold: its last page
         * with rows is read instead, in one step. Paging back one page per
         * request read every page between the two (issue #4709).
         */
        const pageToReadInstead: number | undefined =
          PaginationUtil.getPageBeforeEmptyPage({
            currentPageNumber: page,
            itemsOnPage: pageSize,
            itemsOnCurrentPage: listResult.data.length,
            totalItemsCount: listResult.count,
          });

        if (pageToReadInstead !== undefined) {
          isReadElsewhere = true;
          setPage(pageToReadInstead);
          return;
        }

        setLogs(listResult.data);
        if (skipLoadingState) {
          setLastLiveUpdatedAt(new Date());
        }
        setRowsWindow(
          (query as any).time instanceof InBetween
            ? ((query as any).time as InBetween<Date>)
            : null,
        );
        setTotalCount(listResult.count);
        setListError(undefined);

        /*
         * What the result total needs from this page. Keyed by the filter
         * state it was fetched for, and dropped when that state has moved
         * on: an older page landing late must not stand in for the newer
         * filters' list.
         */
        if (filterOptionsRef.current === filterOptions) {
          resultTotalListQueryRef.current = query;
          setResultTotalListAnswer({
            query: filterOptions,
            page: {
              rowCount: listResult.data.length,
              skip: (page - 1) * pageSize,
              hasMore: listResult.hasMore,
            },
          });

          /*
           * A request that read a moved window counts it again: a poll asks
           * to, and so does a change made while live. The last total stays
           * on screen until the new one lands.
           */
          if (refreshResultTotal || (readsLiveWindow && !skipLoadingState)) {
            setResultTotalRefreshKey((key: number): number => {
              return key + 1;
            });
          }
        }

        if (props.onCountChange) {
          props.onCountChange(listResult.count);
        }
      } catch (err) {
        if (!isNewest()) {
          return;
        }

        /*
         * A live poll that fails leaves the rows on screen for the next poll
         * to refresh. A search that fails says why where its rows would be;
         * the rows of the search before it are cleared, so neither the list
         * nor an export can pass them off as this one's.
         */
        if (!skipLoadingState) {
          setLogs([]);
          setListError(TelemetryLoadErrorUtil.fromError(err));
        }
      } finally {
        /*
         * The newest request clears both loaders, whatever raised them: the
         * one it replaced may have been the one that did. A newer search's
         * loader stays up until its own answer lands.
         */
        if (isNewest() && !isReadElsewhere) {
          isListRequestOutRef.current = false;
          setIsLoading(false);
          setIsLiveUpdating(false);
        }
      }
    },
    [filterOptions, page, pageSize, select, sortField, sortOrder],
  );

  /*
   * How many logs the filters match (issue #4202). The list endpoint skips
   * COUNT(*) and answers with a lower bound, which the toolbar used to print
   * as the total — "51 results · Page 1 of 2". When the query only filters on
   * proj_severity_histogram_v2 keys (default explorer, service, severity),
   * omit `{ exact: true }` so LogService serves the count from the aggregate
   * projection instead of full-scanning LogItemV3 (#11743). Filtered queries
   * touching non-projection columns keep `{ exact: true }`.
   */
  const resultTotal: ResultTotal = useResultTotal<Query<Log>>({
    query: filterOptions,
    listAnswer: resultTotalListAnswer,
    countRows: (query: Query<Log>): Promise<number> => {
      const targetQuery: Query<Log> = resultTotalListQueryRef.current || query;
      if (isProjectionEligibleLogCountQuery(targetQuery)) {
        return AnalyticsModelAPI.count<Log>(Log, targetQuery);
      }
      return AnalyticsModelAPI.count<Log>(Log, targetQuery, undefined, {
        exact: true,
      });
    },
    // The toolbar shows the total over the analytics view as well.
    refreshKey: resultTotalRefreshKey,
  });

  /*
   * The slice of the list query the chart and the facet counts are built
   * over, keyed by VALUE. `filterOptions` is rebuilt as a new object on
   * every base-scope pass that changes anything, the window included, so
   * keying the aggregate fetchers on the object itself refetched both
   * endpoints for changes they do not send and, on a host prop change, once
   * with the previous scope in the render before the query caught up. Keyed
   * on this serialization they refetch exactly when what they would send
   * changes.
   */
  const typedAggregateFilterKey: string = serializeTypedLogFilter(
    filterOptions as unknown as Record<string, unknown>,
  );

  const typedAggregateFilter: Record<string, unknown> | undefined =
    useMemo(() => {
      return pickTypedLogFilter(
        filterOptions as unknown as Record<string, unknown>,
      );
      /*
       * Deliberately keyed on the serialized slice, not on filterOptions:
       * equal content must be the same identity.
       */
    }, [typedAggregateFilterKey]);

  /*
   * What a submitted search is laid over: the page's own scope and the
   * window on screen. Not the list's query, which still holds the search
   * before it - a filter taken out of the bar went on filtering.
   */
  const searchBase: Query<Log> = useMemo((): Query<Log> => {
    return {
      ...buildBaseQuery(props),
      time: filterOptions.time,
    } as Query<Log>;
  }, [scopeKey, filterOptions]);

  /*
   * Named under the chart: the filters only the list can apply, so the bars
   * and the counts hold more logs than it shows.
   */
  const listOnlyFilters: Array<string> =
    getLogFiltersOfTheListAlone(typedAggregateFilter);
  const chartNote: string | undefined =
    listOnlyFilters.length > 0
      ? translator.translateTemplate(
          "The chart and facet counts above are not narrowed by: {{filters}}. The list is.",
          {
            filters: composedValue((sentence: Translator): string => {
              return formatList(
                listOnlyFilters.map((field: string): string => {
                  return getDroppedFieldLabel(field, sentence);
                }),
                sentence,
              );
            }),
          },
        )
      : undefined;

  /*
   * The addresses the search also matched by the project's IP Address Hash
   * token (#10418): the texts the list's query compares on the body and
   * the attributes, asked about only when one holds an address. The list
   * says so above its results.
   */
  const hashedAddresses: Array<string> = useHashedAddressSearch({
    signal: HashedAddressSignal.Logs,
    texts: getHashedAddressSearchTexts(filterOptions, HashedAddressSignal.Logs),
  });

  /*
   * Monotonic id of the latest facets request, so a slower earlier one
   * cannot overwrite the counts of the scope on screen.
   */
  const facetRequestSequence: React.MutableRefObject<number> =
    useRef<number>(0);

  // --- Fetch histogram ---

  const fetchHistogramBuckets: () => Promise<LogsHistogramData> =
    useCallback(async (): Promise<LogsHistogramData> => {
      /*
       * The window is resolved inside the builder on every call, so a preset
       * range slides forward with the clock and live polls pick up newly
       * ingested logs.
       */
      const requestData: JSONObject = buildLogsHistogramRequest({
        timeRange: timeRange,
        serviceIds: serviceIdStrings,
        traceIds: traceIdStrings,
        spanIds: spanIdStrings,
        attributes: logQueryAttributes,
        entityKeys: logQueryEntityKeys,
        appliedFacetFilters: appliedFacetFilters,
        /*
         * What the search bar typed lives only in the list query; without
         * it the chart counted rows the list no longer showed.
         */
        typedFilter: typedAggregateFilter,
      });

      /*
       * Base session scope — the chart must cover the same rows as the list
       * when the viewer is scoped to a RUM session.
       */
      if (sessionIdStrings) {
        requestData["sessionIds"] = sessionIdStrings;
      }

      const response: HTTPResponse<JSONObject> = await postApi(
        "/telemetry/logs/histogram",
        requestData,
      );

      return parseLogsHistogramResponse(response.data);
    }, [
      serviceIdStrings,
      traceIdStrings,
      spanIdStrings,
      sessionIdStrings,
      appliedFacetFilters,
      timeRange,
      logQueryAttributes,
      logQueryEntityKeys,
      typedAggregateFilter,
    ]);

  const histogram: LogsHistogramState = useLogsHistogram(
    fetchHistogramBuckets,
    { isEnabled: !awaitsInitialSavedView && isListQueryOnScope },
  );

  /*
   * The rows the Analytics chart reads (#7716): every filter the histogram
   * above it reads but the window, which the chart resolves with its own
   * bucket size. It used to compile only some chips itself, so a typed
   * search, an attribute or message chip, and a host's or a pod's own scope
   * narrowed the list and the histogram while the chart under them averaged
   * every log.
   */
  const analyticsScope: JSONObject = useMemo((): JSONObject => {
    const scope: JSONObject = buildLogsAggregateScope({
      serviceIds: serviceIdStrings,
      traceIds: traceIdStrings,
      spanIds: spanIdStrings,
      attributes: logQueryAttributes,
      entityKeys: logQueryEntityKeys,
      appliedFacetFilters: appliedFacetFilters,
      typedFilter: typedAggregateFilter,
    });

    // The page's own session scope, as the histogram's.
    if (sessionIdStrings) {
      scope["sessionIds"] = sessionIdStrings;
    }

    return scope;
  }, [
    serviceIdStrings,
    traceIdStrings,
    spanIdStrings,
    sessionIdStrings,
    appliedFacetFilters,
    logQueryAttributes,
    logQueryEntityKeys,
    typedAggregateFilter,
  ]);

  // --- Fetch facets ---

  const fetchFacets: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      /*
       * The request the sidebar is waiting for right now. A response that
       * comes back after the scope moved on (a host prop change, a new chip)
       * is dropped rather than painted over the counts for the scope the
       * reader is actually looking at — the same rule the histogram applies
       * through its query identity.
       */
      const sequence: number = ++facetRequestSequence.current;

      const isCurrent: () => boolean = (): boolean => {
        return facetRequestSequence.current === sequence;
      };

      try {
        setFacetLoading(true);

        // Compute fresh dates from time range (preset ranges are relative to "now")
        const dateRange: InBetween<Date> =
          RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

        const requestData: JSONObject = {
          startTime: dateRange.startValue.toISOString(),
          endTime: dateRange.endValue.toISOString(),
        } as JSONObject;

        if (serviceIdStrings) {
          (requestData as any)["serviceIds"] = serviceIdStrings;
        }

        /*
         * Base trace/span filters from props — facet counts must match the
         * logs list scope (e.g. when viewing a single trace).
         */
        if (traceIdStrings) {
          (requestData as any)["traceIds"] = traceIdStrings;
        }

        if (spanIdStrings) {
          (requestData as any)["spanIds"] = spanIdStrings;
        }

        if (sessionIdStrings) {
          (requestData as any)["sessionIds"] = sessionIdStrings;
        }

        if (logQueryAttributes) {
          (requestData as any)["attributes"] = logQueryAttributes;
        }

        if (logQueryEntityKeys) {
          (requestData as any)["entityKeys"] = logQueryEntityKeys;
        }

        /*
         * Only forward non-empty entries — an empty string would still match
         * everything but adds noise to the request, and the backend treats
         * a missing key the same as an empty value.
         */
        const facetSearchTextActive: Record<string, string> = {};
        for (const [key, val] of Object.entries(facetSearchText)) {
          if (val && val.trim().length > 0) {
            facetSearchTextActive[key] = val.trim();
          }
        }
        if (Object.keys(facetSearchTextActive).length > 0) {
          (requestData as any)["facetSearchText"] = facetSearchTextActive;
        }

        /*
         * Every resource type in the catalog, not just the ones the viewer
         * preloads: the server lists each resource of a type the project
         * has (and nothing for a type it has none of, which the sidebar
         * folds away), so asking for all of them costs nothing.
         *
         * A facet the reader chose a value in is counted in a request of
         * its own, without its own selection, so the values beside the
         * checked one stay listed with their counts and a second severity
         * or service can be checked (FacetCountPlan). The rest are counted
         * together, as always. Read through the ref: a chip change reaches
         * this fetch through the list query it rebuilt.
         */
        const parts: Array<FacetCountRequestPart> = planFacetCountRequests({
          facetKeys: LOGS_EXPLORER_FACET_KEYS,
          selectedFacetKeys: getLogsChosenFacetKeys(
            appliedFacetFiltersRef.current,
          ),
        });

        const answer: FacetCountAnswer = await askFacetCounts(
          parts,
          (part: FacetCountRequestPart): Promise<HTTPResponse<JSONObject>> => {
            const partRequest: JSONObject = {
              ...requestData,
              facetKeys: [...part.facetKeys],
            } as JSONObject;

            /*
             * Same rule as the histogram: the typed search narrows the
             * list, so the facet counts must be taken over the same rows -
             * all but the counted facet's own selection, for a facet with
             * a value chosen.
             */
            applyTypedLogFilterToRequest(
              partRequest,
              part.withoutSelectionOf
                ? withoutLogsFacetSelection(
                    typedAggregateFilter,
                    part.withoutSelectionOf,
                  )
                : typedAggregateFilter,
            );

            return postApi("/telemetry/logs/facets", partRequest);
          },
        );

        if (!isCurrent()) {
          return;
        }

        setFacetData(answer.facets);
        setTimedOutFacets(answer.timedOutFacets);
        setFailedFacets(answer.failedFacets || {});
        setFacetError(undefined);
      } catch (err) {
        /*
         * Facets are non-critical: the page keeps working without them, and
         * the sidebar says why they are missing.
         */
        if (isCurrent()) {
          setFacetData({});
          setTimedOutFacets([]);
          setFailedFacets({});
          setFacetError(TelemetryLoadErrorUtil.fromError(err));
        }
      } finally {
        // A superseded request must not switch off the loader of the live one.
        if (isCurrent()) {
          setFacetLoading(false);
        }
      }
    }, [
      serviceIdStrings,
      traceIdStrings,
      spanIdStrings,
      sessionIdStrings,
      timeRange,
      logQueryAttributes,
      logQueryEntityKeys,
      facetSearchText,
      typedAggregateFilter,
    ]);

  // --- Handlers (defined before effects that reference them) ---

  const disableLiveMode: () => void = useCallback((): void => {
    if (isLiveEnabled) {
      setIsLiveEnabled(false);
      setIsLiveUpdating(false);
    }
  }, [isLiveEnabled]);

  const applySavedView: (
    savedView: LogSavedView,
    options?: ApplySavedViewOptions | undefined,
  ) => void = useCallback(
    (
      savedView: LogSavedView,
      options?: ApplySavedViewOptions | undefined,
    ): void => {
      const baseQuery: Query<Log> = buildBaseQuery(props);
      const rawQuery: JSONObject =
        (savedView.query as unknown as JSONObject) || {};
      const savedQuery: Query<Log> = (JSONFunctions.deserialize(
        JSONFunctions.serialize(rawQuery),
      ) || {}) as Query<Log>;

      /*
       * The saved query's own `time` is whatever the range resolved to when the
       * view was saved, so it is discarded and re-derived from the saved
       * selection — otherwise a rolling range would come back as the frozen
       * window it produced on the day it was saved.
       */
      const nextTimeRange: RangeStartAndEndDateTime =
        options?.overrideTimeRange ||
        resolveLogSavedViewTimeRange({
          timeRange: savedView.timeRange,
          query: savedQuery,
        });

      /*
       * With an override chip set, every user-removable predicate is stripped
       * off the saved query first so the incoming chips are the whole truth.
       * applyLogsFacetFiltersToQuery only ever WRITES the keys a selection
       * holds — and for attributes it MERGES into the existing object — so
       * without the strip, a scope narrowed elsewhere comes back widened by
       * whatever the view originally had, with no chip to show for it.
       *
       * The strip lives in Utils/SavedViewQueryMerge so it can be tested
       * against the read-back directly, and so the two lists cannot drift.
       */
      const merged: JSONObject = options?.overrideFacetFilters
        ? buildSavedViewQueryForOverrides({
            savedQuery: savedQuery as unknown as JSONObject,
            baseQuery: baseQuery as unknown as JSONObject,
          })
        : buildSavedViewQueryOverBase({
            savedQuery: savedQuery as unknown as JSONObject,
            baseQuery: baseQuery as unknown as JSONObject,
          });

      const mergedQuery: Query<Log> = withResolvedTime(
        merged as unknown as Query<Log>,
        nextTimeRange,
      );

      const nextFacetFilters: Map<
        string,
        Set<string>
      > = options?.overrideFacetFilters ||
      buildLogsFacetFiltersFromQuery(mergedQuery, baseQuery);

      /*
       * The search bar says what the list is filtered by, so a view replaces
       * its text: with the link's own search, or with what the view asks and
       * no chip shows. It used to keep the text of the search before, which
       * the list did not apply until the next change of a chip did.
       */
      const previousSearch: string = submittedSearchRef.current;
      const nextSearch: string =
        options?.overrideSearch ||
        buildLogsSearchTextFromQuery(mergedQuery, baseQuery);

      setSearchQuery((current: string): string => {
        return options?.keepsDraftSearch && current !== previousSearch
          ? current
          : nextSearch;
      });
      setSubmittedSearch(nextSearch);
      submittedSearchRef.current = nextSearch;

      setTimeRange(nextTimeRange);

      setAppliedFacetFilters(nextFacetFilters);
      setFilterOptions(
        options?.overrideFacetFilters || options?.overrideSearch
          ? applyLogsFacetFiltersToQuery(
              preserveBaseAttributesInTypedFilter(
                {
                  ...buildSavedViewQueryForOverrides({
                    savedQuery: mergedQuery as unknown as JSONObject,
                    baseQuery: baseQuery as unknown as JSONObject,
                  }),
                  ...queryStringToFilter(nextSearch),
                } as unknown as Query<Log>,
                logQueryAttributes,
              ),
              nextFacetFilters,
            )
          : mergedQuery,
      );
      setPage(options?.overridePage || 1);
      setPageSize(
        options?.overridePageSize || savedView.pageSize || DEFAULT_PAGE_SIZE,
      );
      setSortField((savedView.sortField as LogsSortField) || "time");
      setSortOrder(savedView.sortOrder || SortOrder.Descending);
      setSelectedColumns(normalizeLogsTableColumns(savedView.columns || []));
      setSelectedSavedViewId(savedView.id?.toString() || null);
      disableLiveMode();
    },
    [disableLiveMode, logQueryAttributes, props],
  );

  /*
   * Deselect the active saved view and put the explorer back where it starts.
   * Every field applying a view writes is written back to its default — see
   * buildClearedLogsViewState, which owns that answer so it can be tested
   * without a renderer.
   */
  const clearSavedView: () => void = useCallback((): void => {
    const cleared: ClearedLogsViewState = buildClearedLogsViewState({
      baseQuery: buildBaseQuery(props),
      defaultPageSize: effectiveDefaultPageSize,
      hostTimeRange: pinnedTimeRange || props.timeRangeOverride,
    });

    setTimeRange(cleared.timeRange);
    setAppliedFacetFilters(cleared.facetFilters);
    setFilterOptions(cleared.filterOptions);
    setPage(cleared.page);
    setPageSize(cleared.pageSize);
    setSortField(cleared.sortField);
    setSortOrder(cleared.sortOrder);
    setSelectedColumns(cleared.columns);
    setSelectedSavedViewId(null);
    setSearchQuery("");
    setSubmittedSearch("");
    submittedSearchRef.current = "";
    disableLiveMode();
  }, [props, pinnedTimeRange, effectiveDefaultPageSize, disableLiveMode]);

  // --- Effects ---

  /*
   * Adopt a controlled window change from the host. Value-gated: the echo of
   * a window this viewer just lifted through onTimeRangeChange compares
   * equal and is skipped, which is what breaks the feedback loop. Unlike the
   * pinned-logQuery path above, this keeps the applied chip filters — only
   * the `time` predicate moves.
   *
   * Keyed on the override value ALONE (matching MetricsViewer/TracesViewer):
   * the live-mode teardown is inlined instead of calling disableLiveMode,
   * whose useCallback identity changes on every live toggle — listing it
   * here would replay adoption against an UNCHANGED override and yank a
   * hand-picked saved view's window back to the host cursor.
   */
  useEffect(() => {
    if (
      !shouldAdoptTimeRangeOverride(
        props.timeRangeOverride,
        timeRangeRef.current,
      )
    ) {
      return;
    }
    const override: RangeStartAndEndDateTime = props.timeRangeOverride!;
    setTimeRange(override);
    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(override);
    setFilterOptions((previous: Query<Log>): Query<Log> => {
      const next: Query<Log> = { ...previous };
      (next as any).time = new InBetween<Date>(
        dateRange.startValue,
        dateRange.endValue,
      );
      return next;
    });
    setPage(1);
    setIsLiveEnabled(false);
    setIsLiveUpdating(false);
  }, [props.timeRangeOverride]);

  useEffect(() => {
    // The first read waits until the explorer knows what it will show.
    if (awaitsInitialSavedView) {
      return;
    }

    fetchItems().catch((err: unknown) => {
      setError(API.getFriendlyMessage(err));
    });
  }, [fetchItems, awaitsInitialSavedView]);

  useEffect(() => {
    if (awaitsInitialSavedView || !isListQueryOnScope) {
      return;
    }

    void fetchFacets();
  }, [fetchFacets, awaitsInitialSavedView, isListQueryOnScope]);

  /*
   * The saved views are one small read and are in long before this fires.
   * It only stops a read that never answers from holding the list back.
   */
  useEffect(() => {
    if (!awaitsInitialSavedView) {
      return;
    }

    const timeout: ReturnType<typeof setTimeout> = setTimeout(() => {
      setAwaitsInitialSavedView(false);
    }, INITIAL_SAVED_VIEW_WAIT_MS);

    return () => {
      clearTimeout(timeout);
    };
  }, [awaitsInitialSavedView]);

  useEffect(() => {
    void fetchSavedViews();
  }, [fetchSavedViews]);

  useEffect(() => {
    LocalStorage.setItem(getColumnsStorageKey(props.id), selectedColumns);
  }, [props.id, selectedColumns]);

  useEffect(() => {
    if (hasAppliedInitialSavedView.current || !hasFetchedSavedViews) {
      return;
    }

    hasAppliedInitialSavedView.current = true;

    /*
     * Precedence lives in resolveInitialSavedView so it can be pinned in
     * tests: a view the link named wins; a link that carries its own scope
     * is left alone; a host-owned window (an incident's pinned moment, the
     * entity hub's cursor) is left alone; otherwise the project default
     * applies as it always has.
     */
    const resolution: InitialSavedViewResolution<LogSavedView> =
      resolveInitialSavedView<LogSavedView>({
        savedViews,
        getId: (savedView: LogSavedView): string | null => {
          return savedView.id?.toString() || null;
        },
        isDefault: (savedView: LogSavedView): boolean => {
          return Boolean(savedView.isDefault);
        },
        urlSavedViewId: initialUrlState?.savedViewId,
        hasUrlScope: Boolean(initialUrlState?.hasScope),
        /*
         * `!syncUrlState` is this viewer's marker for "embedded in another
         * page" — an incident, an alert, a service's Logs tab. The project
         * default view is a standalone-explorer idea (it is what the Traces
         * and Metrics explorers already mean by enableSavedViews): applying
         * one inside a service's Logs tab would silently re-window and
         * re-filter a panel the user opened to see that service's logs. A
         * view the URL NAMES still applies anywhere, because that is the
         * user asking for it.
         */
        hostOwnsView: hostOwnsView,
      });

    if (resolution.isUrlSavedViewMissing) {
      /*
       * The link named a view that is gone — deleted, or another project's.
       * Clear it deliberately so the stale id stops travelling in the URL
       * promising a view nothing can produce, rather than leaving it to the
       * prune effect's side effect.
       */
      setSelectedSavedViewId(null);
    }

    if (resolution.savedView) {
      applySavedView(
        resolution.savedView,
        /*
         * A view the URL named is applied UNDER the scope the same URL
         * carries - its window, its chips, its search and its page - so a
         * reload of a view's page 3 opens on page 3 (issue #4709); a project
         * default (nobody asked for it) is applied as saved.
         */
        resolution.source === "url" && initialUrlState
          ? {
              overrideTimeRange: initialUrlState.hasRange
                ? initialUrlState.timeRange
                : undefined,
              overrideFacetFilters: initialUrlState.hasFilters
                ? initialUrlState.facetFilters
                : undefined,
              overrideSearch: initialUrlState.hasSearch
                ? initialUrlState.search.trim()
                : undefined,
              keepsDraftSearch: true,
              overridePage: initialUrlState.page,
              overridePageSize: initialUrlState.hasPageSize
                ? initialUrlState.pageSize
                : undefined,
            }
          : { keepsDraftSearch: true },
      );
    }

    /*
     * In the same pass as the view's state, so the reads that waited for
     * it go out once, for it.
     */
    setAwaitsInitialSavedView(false);
  }, [
    applySavedView,
    hasFetchedSavedViews,
    savedViews,
    hostOwnsView,
    initialUrlState,
  ]);

  useEffect(() => {
    /*
     * Gated on the fetch having settled. Without the gate this clears the
     * freshly-seeded id against a still-empty list on the very first commit,
     * which strips it from the URL a render later and undoes the seeding
     * above.
     */
    if (!selectedSavedViewId || !hasFetchedSavedViews) {
      return;
    }

    const exists: boolean = knownSavedViews.some((savedView: LogSavedView) => {
      return savedView.id?.toString() === selectedSavedViewId;
    });

    if (!exists) {
      setSelectedSavedViewId(null);
    }
  }, [knownSavedViews, selectedSavedViewId, hasFetchedSavedViews]);

  /*
   * Live polling. The list and the histogram come from different endpoints,
   * so both have to be refreshed on the same beat — otherwise new rows keep
   * arriving under a chart that never moves.
   *
   * Not while the explorer waits for a saved view to apply (issue #4709),
   * like the first reads: a beat then would read the query the view is
   * about to replace, and paint its rows over the loaders.
   */
  useLiveLogsRefresh({
    isLive: isLiveEnabled,
    isEligible:
      !isLiveAutoPaused &&
      !awaitsInitialSavedView &&
      page === 1 &&
      sortField === "time" &&
      sortOrder === SortOrder.Descending,
    intervalInMs: LIVE_POLL_INTERVAL_MS,
    refreshLogs: () => {
      void fetchItems({ skipLoadingState: true, refreshResultTotal: true });
    },
    refreshHistogram: () => {
      void histogram.refresh({ silent: true });
    },
  });

  // Realtime
  useEffect(() => {
    if (!props.enableRealtime || awaitsInitialSavedView) {
      return;
    }

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return;
    }

    const disconnectFunction: () => void = Realtime.listenToAnalyticsModelEvent(
      {
        modelType: Log,
        eventType: ModelEventType.Create,
        tenantId: projectId,
      },
      (_model: Log) => {
        if (
          !isLiveAutoPaused &&
          page === 1 &&
          sortField === "time" &&
          sortOrder === SortOrder.Descending
        ) {
          fetchItems({ skipLoadingState: isLiveEnabled }).catch(
            (err: unknown) => {
              setError(API.getFriendlyMessage(err));
            },
          );
        }
      },
    );

    return () => {
      disconnectFunction();
    };
  }, [
    fetchItems,
    isLiveEnabled,
    isLiveAutoPaused,
    page,
    sortField,
    sortOrder,
    awaitsInitialSavedView,
  ]);

  // --- Handlers ---

  const handleLiveToggle: LiveLogsOptions["onToggle"] = useCallback(
    (shouldEnable: boolean) => {
      if (shouldEnable) {
        if (page !== 1) {
          setPage(1);
        }

        if (sortField !== "time") {
          setSortField("time");
        }

        if (sortOrder !== SortOrder.Descending) {
          setSortOrder(SortOrder.Descending);
        }

        setLiveResumeOverride(false);
      } else {
        setIsLiveUpdating(false);
        setIsScrollAutoPaused(false);
        setLiveResumeOverride(false);
      }

      setIsLiveEnabled(shouldEnable);
    },
    [page, sortField, sortOrder],
  );

  const handleLiveResume: () => void = useCallback((): void => {
    setIsScrollAutoPaused(false);
    setLiveResumeOverride(true);
  }, []);

  const handleSearchSubmitFromViewer: (nextQuery: string) => void = useCallback(
    (nextQuery: string): void => {
      const trimmed: string = nextQuery.trim();
      submittedSearchRef.current = trimmed;
      setSubmittedSearch(trimmed);
    },
    [],
  );

  const handleFilterChanged: (newFilter: Query<Log>) => void = useCallback(
    (newFilter: Query<Log>): void => {
      const currentSubmittedSearch: string = submittedSearchRef.current;

      if (currentSubmittedSearch.length === 0) {
        const base: Query<Log> = buildBaseQuery(props);
        const dateRange: InBetween<Date> =
          RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
        (base as any).time = new InBetween<Date>(
          dateRange.startValue,
          dateRange.endValue,
        );
        setFilterOptions(
          applyLogsFacetFiltersToQuery(base, appliedFacetFiltersRef.current),
        );
      } else {
        /*
         * The bar's submit spreads a parsed `attributes` object over the
         * query, which would drop the page's pinned attributes from the list
         * while the locked chips still show them — keep them beside it, then
         * re-apply the chips on top: a chip the user can see stays true (it
         * wins over a typed value for the same column, as it always has, and
         * applies beside one for the same attribute), and a typed value for
         * any other key survives. Without this second pass a typed
         * `@env:prod` silently dropped an applied `k8s.namespace` chip from
         * the list and the facets while the chart still honoured it.
         */
        setFilterOptions(
          applyLogsFacetFiltersToQuery(
            preserveBaseAttributesInTypedFilter(newFilter, logQueryAttributes),
            appliedFacetFiltersRef.current,
          ),
        );
      }
      setPage(1);
      disableLiveMode();
    },
    [disableLiveMode, logQueryAttributes, props, timeRange],
  );

  const handlePageChange: (nextPage: number) => void = useCallback(
    (nextPage: number): void => {
      setPage(nextPage);

      if (nextPage !== 1) {
        disableLiveMode();
      }
    },
    [disableLiveMode],
  );

  const handlePageSizeChange: (nextSize: number) => void = useCallback(
    (nextSize: number): void => {
      setPageSize(nextSize);
      setPage(1);
    },
    [],
  );

  const handleSortChange: (field: LogsSortField, order: SortOrder) => void =
    useCallback(
      (field: LogsSortField, order: SortOrder): void => {
        setSortField(field);
        setSortOrder(order);
        setPage(1);

        if (field !== "time" || order !== SortOrder.Descending) {
          disableLiveMode();
        }
      },
      [disableLiveMode],
    );

  const handleHistogramTimeRangeSelect: (
    startTime: Date,
    endTime: Date,
  ) => void = useCallback(
    (startTime: Date, endTime: Date): void => {
      // Sync the time range picker to show "Custom" with selected dates
      const customRange: RangeStartAndEndDateTime = {
        range: TimeRange.CUSTOM,
        startAndEndDate: new InBetween<Date>(startTime, endTime),
      };
      setTimeRange(customRange);

      const updatedFilter: Query<Log> = {
        ...filterOptions,
        time: new InBetween<Date>(startTime, endTime),
      };

      setFilterOptions(updatedFilter);
      setPage(1);
      disableLiveMode();
      // User-initiated (drag-zoom) — lift to a controlling host.
      props.onTimeRangeChange?.(customRange);
    },
    [filterOptions, disableLiveMode, props.onTimeRangeChange],
  );

  const handleTimeRangeChange: (
    newTimeRange: RangeStartAndEndDateTime,
  ) => void = useCallback(
    (newTimeRange: RangeStartAndEndDateTime): void => {
      setTimeRange(newTimeRange);

      const dateRange: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(newTimeRange);

      const updatedFilter: Query<Log> = {
        ...filterOptions,
        time: new InBetween<Date>(dateRange.startValue, dateRange.endValue),
      };

      setFilterOptions(updatedFilter);
      setPage(1);
      disableLiveMode();
      // User-initiated (the time picker) — lift to a controlling host.
      props.onTimeRangeChange?.(newTimeRange);
    },
    [filterOptions, disableLiveMode, props.onTimeRangeChange],
  );

  /*
   * What an empty, unnarrowed list shows on the Logs page: the setup guide
   * and, on a short range, the past week. Embedded viewers (a service's or a
   * host's logs) keep the plain empty message, unless they bring a block of
   * their own (emptyContentWhenUnfiltered).
   */
  const firstSteps: ReactElement | undefined = props.offersSetupWhenEmpty ? (
    <TelemetryFirstStepsEmptyState
      signal={TelemetryFirstStepsSignal.Logs}
      timeRange={timeRange}
      onTimeRangeChange={handleTimeRangeChange}
    />
  ) : (
    props.emptyContentWhenUnfiltered
  );

  const rebuildFilterOptionsFromFacets: (
    facets: Map<string, Set<string>>,
  ) => Query<Log> = useCallback(
    (facets: Map<string, Set<string>>): Query<Log> => {
      const updatedFilter: Query<Log> = buildBaseQuery(props);

      // Preserve the current time filter
      const dateRange: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
      (updatedFilter as any).time = new InBetween<Date>(
        dateRange.startValue,
        dateRange.endValue,
      );

      const currentSubmittedSearch: string = submittedSearchRef.current.trim();
      const withTypedSearch: Query<Log> =
        currentSubmittedSearch.length > 0
          ? preserveBaseAttributesInTypedFilter(
              {
                ...updatedFilter,
                ...(queryStringToFilter(currentSubmittedSearch) as Query<Log>),
              } as Query<Log>,
              logQueryAttributes,
            )
          : updatedFilter;

      /*
       * One shared compilation (facet chips -> query predicates) for this
       * interaction path AND the URL-hydration paths above, so a deep link
       * and a hand-applied chip always produce the same list query.
       */
      return applyLogsFacetFiltersToQuery(withTypedSearch, facets);
    },
    [props, timeRange, logQueryAttributes],
  );

  useEffect(() => {
    if (searchQuery === "" && submittedSearch !== "") {
      submittedSearchRef.current = "";
      setSubmittedSearch("");
      setFilterOptions(
        rebuildFilterOptionsFromFacets(appliedFacetFiltersRef.current),
      );
      setPage(1);
    }
  }, [searchQuery, submittedSearch, rebuildFilterOptionsFromFacets]);

  /*
   * Put a value in exactly one state: kept (a facet value clicked, a
   * `key:value` picked in the search bar) or left out (a facet row's minus,
   * "Severity is not debug"). A value in the other state moves; asking for
   * the state it is already in changes nothing. It used to toggle, so
   * picking `severity:error` in the search bar while an Error chip was
   * applied took the chip off; the sidebar takes a checked or excluded value
   * off through handleRemoveFilter, the chip's own x.
   *
   * The chart and the facet counts follow a left-out value as the list does:
   * the aggregate endpoints take what is left out beside what is kept
   * (excludedSeverityTexts, excludedServiceIds, excludedResourceFilters).
   */
  const chooseFacetValue: (
    facetKey: string,
    value: string,
    state: FacetChoiceState,
  ) => void = useCallback(
    (facetKey: string, value: string, state: FacetChoiceState): void => {
      const current: Map<string, Set<string>> = appliedFacetFiltersRef.current;
      const nextFilters: Map<string, Set<string>> = chooseFacetValueInMap(
        current,
        facetKey,
        value,
        state,
      );

      if (nextFilters === current) {
        return;
      }

      appliedFacetFiltersRef.current = nextFilters;
      setAppliedFacetFilters(nextFilters);
      setFilterOptions(rebuildFilterOptionsFromFacets(nextFilters));
      setPage(1);
      disableLiveMode();
    },
    [disableLiveMode, rebuildFilterOptionsFromFacets],
  );

  const handleFacetInclude: (facetKey: string, value: string) => void =
    useCallback(
      (facetKey: string, value: string): void => {
        chooseFacetValue(facetKey, value, FacetValueState.Included);
      },
      [chooseFacetValue],
    );

  const handleFacetExclude: (facetKey: string, value: string) => void =
    useCallback(
      (facetKey: string, value: string): void => {
        chooseFacetValue(facetKey, value, FacetValueState.Excluded);
      },
      [chooseFacetValue],
    );

  const handleRemoveFilter: (facetKey: string, value: string) => void =
    useCallback(
      (facetKey: string, value: string): void => {
        const nextFilters: Map<string, Set<string>> = new Map(
          Array.from(appliedFacetFiltersRef.current.entries()).map(
            ([k, v]: [string, Set<string>]) => {
              return [k, new Set(v)] as [string, Set<string>];
            },
          ),
        );

        const currentValues: Set<string> | undefined =
          nextFilters.get(facetKey);

        if (currentValues) {
          currentValues.delete(value);

          if (currentValues.size === 0) {
            nextFilters.delete(facetKey);
          }
        } else {
          nextFilters.delete(facetKey);
        }

        appliedFacetFiltersRef.current = nextFilters;
        setAppliedFacetFilters(nextFilters);
        setFilterOptions(rebuildFilterOptionsFromFacets(nextFilters));
        setPage(1);
        disableLiveMode();
      },
      [disableLiveMode, rebuildFilterOptionsFromFacets],
    );

  const handleClearAllFilters: () => void = useCallback((): void => {
    appliedFacetFiltersRef.current = new Map();
    setAppliedFacetFilters(new Map());
    setSearchQuery("");
    setSubmittedSearch("");
    submittedSearchRef.current = "";
    const base: Query<Log> = buildBaseQuery(props);
    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
    (base as any).time = new InBetween<Date>(
      dateRange.startValue,
      dateRange.endValue,
    );
    setFilterOptions(base);
    setPage(1);
    disableLiveMode();
  }, [props, timeRange, disableLiveMode]);

  const getEntityRoute: (
    log: Log,
    resolvedEntityType?: ServiceType,
  ) => Route | URL | undefined = useCallback(
    (log: Log, resolvedEntityType?: ServiceType): Route | URL | undefined => {
      return getInventoryItemRoute({
        entityId: log.primaryEntityId,
        entityType: resolvedEntityType || log.primaryEntityType,
      });
    },
    [],
  );

  const getTraceRoute: (traceId: string) => Route | URL | undefined =
    useCallback((traceId: string): Route | URL | undefined => {
      if (!traceId) {
        return undefined;
      }

      return buildTraceViewRoute(traceId);
    }, []);

  const getSpanRoute: (spanId: string, log: Log) => Route | URL | undefined =
    useCallback((spanId: string, log: Log): Route | URL | undefined => {
      const traceId: string | undefined = log.traceId?.toString();

      if (!spanId || !traceId) {
        return undefined;
      }

      return buildTraceViewRoute(traceId, spanId);
    }, []);

  /*
   * spanId-only logs can't build a trace route synchronously, so the owning
   * trace is looked up once per span id — on click/expand, cached, and cheap
   * on the server side (idx_span_id).
   */
  const spanTraceIdCacheRef: React.MutableRefObject<
    Map<string, string | null>
  > = useRef<Map<string, string | null>>(new Map());

  const resolveSpanRoute: (
    spanId: string,
    log: Log,
  ) => Promise<Route | URL | undefined> = useCallback(
    async (spanId: string, log: Log): Promise<Route | URL | undefined> => {
      const syncRoute: Route | URL | undefined = getSpanRoute(spanId, log);

      if (syncRoute) {
        return syncRoute;
      }

      if (!spanId) {
        return undefined;
      }

      let traceId: string | null | undefined =
        spanTraceIdCacheRef.current.get(spanId);

      if (traceId === undefined) {
        try {
          const listResult: ListResult<Span> =
            await AnalyticsModelAPI.getList<Span>({
              modelType: Span,
              query: { spanId: spanId } as Query<Span>,
              limit: 1,
              skip: 0,
              select: {
                traceId: true,
              },
              sort: {},
            });

          traceId = extractTraceIdFromSpans(listResult.data);
        } catch {
          // Left uncached so a transient failure can retry on the next click.
          return undefined;
        }

        spanTraceIdCacheRef.current.set(spanId, traceId);
      }

      if (!traceId) {
        return undefined;
      }

      return buildTraceViewRoute(traceId, spanId);
    },
    [getSpanRoute],
  );

  /*
   * The session replay route needs the rumApplicationId, which a bare log row
   * doesn't carry — resolved lazily (the details panel calls this on expand)
   * through Utils/RumSessionLookup, one cached read per session id shared
   * with the span panel and the occurrence table.
   */
  const getSessionRoute: (
    sessionId: string,
    log: Log,
  ) => Promise<Route | URL | undefined> = useCallback(
    async (sessionId: string, log: Log): Promise<Route | URL | undefined> => {
      if (!sessionId) {
        return undefined;
      }

      /*
       * The log's own timestamp travels as ?at= and its id as
       * ?signal=log:<id>, so the player opens on the moment of THIS line
       * with the row selected in the logs rail - not at 0:00 of a possibly
       * twenty-minute recording (correlation-4). The application lookup is
       * the shared cached one; a failure rejects and is left uncached so
       * the next expand can retry.
       */
      const logTime: Date | undefined =
        log.time instanceof Date
          ? log.time
          : log.time
            ? new Date(log.time as unknown as string)
            : undefined;
      const logId: string = log.id?.toString() || "";

      try {
        return await resolveReplayMomentRouteForSession({
          sessionId: sessionId,
          ...(logTime && !Number.isNaN(logTime.getTime())
            ? { at: logTime }
            : {}),
          ...(logId ? { signal: makeLogSignalId(logId) } : {}),
          rail: "logs",
        });
      } catch {
        return undefined;
      }
    },
    [],
  );

  /*
   * Copy Link on a line's details (#9794) and on its row (#9944): the Logs
   * page's address that opens this very line, with the list it was copied
   * from under it - this list's chips over the window its rows were read
   * in, pinned (LogLineLink). A new one whenever that window moves: new
   * filters, or a live list's read up to now (whose rows the filters'
   * window, resolved once, no longer held) - so a row's link and its
   * details' are always the same, over the rows on screen.
   */
  const getLogLink: (log: Log) => string | null = useCallback(
    (log: Log): string | null => {
      if (typeof window === "undefined") {
        return null;
      }

      const listTime: unknown = rowsWindow || (filterOptions as any)?.time;
      const listWindow: InBetween<Date> =
        listTime instanceof InBetween
          ? (listTime as InBetween<Date>)
          : RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
      const time: Date | null = log.time ? new Date(log.time) : null;

      return buildLogLineLink({
        logsPageUrl: `${window.location.origin}${RouteUtil.populateRouteParams(
          RouteMap[PageMap.LOGS] as Route,
        ).toString()}`,
        line: {
          id: log._id?.toString() || log.id?.toString() || "",
          time: time && !Number.isNaN(time.getTime()) ? time : null,
          primaryEntityId: log.primaryEntityId?.toString() || "",
        },
        list: {
          facetFilters: appliedFacetFilters,
          window: {
            start: new Date(listWindow.startValue),
            end: new Date(listWindow.endValue),
          },
          isLogsPage: Boolean(props.syncUrlState),
        },
      });
    },
    [
      appliedFacetFilters,
      rowsWindow,
      filterOptions,
      timeRange,
      props.syncUrlState,
    ],
  );

  /*
   * Cross-signal pivots: carry the CURRENT view (base scope, applied facet
   * chips, attribute filters, time window) to the traces / metrics explorer
   * through the CrossSignalScope serializers. Fields the target grammar
   * cannot express are surfaced in the button tooltip, never dropped
   * silently.
   */
  const pivotScopeInput: LogsPivotScopeInput = useMemo(() => {
    return {
      serviceIds: serviceIdStrings,
      traceIds: traceIdStrings,
      spanIds: spanIdStrings,
      sessionIds: sessionIdStrings,
      attributes: logQueryAttributes,
      appliedFacetFilters: appliedFacetFilters,
      timeRange: timeRange,
    };
  }, [
    serviceIdStrings,
    traceIdStrings,
    spanIdStrings,
    sessionIdStrings,
    logQueryAttributes,
    appliedFacetFilters,
    timeRange,
  ]);

  const navigateToExplorer: (
    pageMap: PageMap,
    params: Dictionary<string>,
  ) => void = useCallback(
    (pageMap: PageMap, params: Dictionary<string>): void => {
      const route: Route = RouteUtil.populateRouteParams(RouteMap[pageMap]!);
      const currentUrl: URL = Navigation.getCurrentURL();
      const targetUrl: URL = new URL(
        currentUrl.protocol,
        currentUrl.hostname,
        route,
      );

      for (const paramName of Object.keys(params)) {
        targetUrl.addQueryParam(paramName, params[paramName] as string, true);
      }

      Navigation.navigate(targetUrl);
    },
    [],
  );

  const buildTracesPivot: () => CrossSignalQueryParams =
    useCallback((): CrossSignalQueryParams => {
      const { scope, dropped }: LogsPivotScopeResult =
        buildLogsPivotScope(pivotScopeInput);
      /*
       * The shared serializer has no session field; the session scope is
       * appended as Span.sessionId filter tuples afterwards so "traces of
       * this session" means that and not "every trace in the window".
       */
      const serialized: CrossSignalQueryParams =
        carrySessionScopeIntoTracesPivot(
          toTracesExplorerQueryParams(scope),
          scope.sessionIds,
        );

      return {
        params: serialized.params,
        dropped: mergeDroppedScopeFields(dropped, serialized.dropped),
      };
    }, [pivotScopeInput]);

  const buildMetricsPivot: () => CrossSignalQueryParams =
    useCallback((): CrossSignalQueryParams => {
      const { scope, dropped }: LogsPivotScopeResult =
        buildLogsPivotScope(pivotScopeInput);
      const serialized: CrossSignalQueryParams = dropSessionScopeFromPivot(
        toMetricsExplorerQueryParams(scope),
        scope.sessionIds,
      );

      return {
        params: serialized.params,
        dropped: mergeDroppedScopeFields(dropped, serialized.dropped),
      };
    }, [pivotScopeInput]);

  /*
   * "Create monitor": a Logs monitor watching what this view shows - its
   * services, severities, attributes and message text - on the recipe that
   * suits it (TelemetryMonitorLink). Only for a reader who may create one.
   */
  const canCreateMonitor: boolean = useMemo(() => {
    return PermissionGate.check(new Monitor(), ModelAction.Create).isAllowed;
  }, []);

  const canDeclareIncident: boolean = useMemo(() => {
    return PermissionGate.check(new Incident(), ModelAction.Create).isAllowed;
  }, []);

  const canAddToDashboard: boolean = useMemo(() => {
    return canAddTelemetryToDashboard();
  }, []);

  const [showAddToDashboardModal, setShowAddToDashboardModal] =
    useState<boolean>(false);

  const navigateToCreateMonitor: () => void = useCallback((): void => {
    navigateToExplorer(
      PageMap.MONITOR_CREATE,
      getTelemetryMonitorLinkParams({
        monitorType: MonitorType.Logs,
        query: getLogsFilterLinkQuery(
          filterOptions as unknown as Dictionary<unknown>,
        ),
      }),
    );
  }, [filterOptions, navigateToExplorer]);

  const navigateToDeclareIncident: () => void = useCallback((): void => {
    const query: TelemetryMonitorLinkQuery = getLogsFilterLinkQuery(
      filterOptions as unknown as Dictionary<unknown>,
    );
    const singleServiceId: string | undefined =
      query.serviceIds?.length === 1 ? query.serviceIds[0] : undefined;
    const singleServiceName: string | undefined = singleServiceId
      ? entityNameMap[singleServiceId]?.name
      : undefined;

    const summaryLines: Array<string> = [];
    if (query.severityTexts && query.severityTexts.length > 0) {
      summaryLines.push(`**Severities:** ${query.severityTexts.join(", ")}`);
    }
    if (query.messageContains) {
      summaryLines.push(`**Search:** \`${query.messageContains}\``);
    }
    if (query.attributes && Object.keys(query.attributes).length > 0) {
      const pairs: string = Object.entries(query.attributes)
        .map(([k, v]: [string, string]): string => {
          return `${k}=${v}`;
        })
        .join(", ");
      summaryLines.push(`**Attributes:** \`${pairs}\``);
    }

    const titleParts: Array<string> = ["Log issue"];
    if (query.severityTexts && query.severityTexts.length > 0) {
      titleParts[0] = `${query.severityTexts.join("/")} logs`;
    }
    if (singleServiceName) {
      titleParts.push(`in ${singleServiceName}`);
    }
    if (query.messageContains) {
      titleParts.push(`matching "${query.messageContains}"`);
    }

    const targetUrl: URL = buildTelemetryIncidentUrl({
      context: {
        signal: "logs",
        title: titleParts.join(" "),
        serviceId: singleServiceId,
        serviceName: singleServiceName,
        summaryLines,
        explorerUrl: Navigation.getCurrentURL().toString(),
      },
      currentUrl: Navigation.getCurrentURL(),
    });

    Navigation.navigate(targetUrl);
  }, [filterOptions, entityNameMap]);

  const buildLogsDashboardComponent: () => DashboardBaseComponent =
    useCallback((): DashboardBaseComponent => {
      const query: TelemetryMonitorLinkQuery = getLogsFilterLinkQuery(
        filterOptions as unknown as Dictionary<unknown>,
      );
      const singleServiceId: string | undefined =
        query.serviceIds?.length === 1 ? query.serviceIds[0] : undefined;
      const singleServiceName: string | undefined = singleServiceId
        ? entityNameMap[singleServiceId]?.name
        : undefined;

      const attributeFilters: Record<string, string | number | boolean> = {
        ...(query.attributes || {}),
      };
      if (singleServiceName && !attributeFilters["resource.service.name"]) {
        attributeFilters["resource.service.name"] = singleServiceName;
      }

      const title: string = singleServiceName
        ? `Logs · ${singleServiceName}`
        : query.messageContains
          ? `Logs · ${query.messageContains}`
          : "Logs";

      return buildLogChartWidget({
        title,
        severityFilters: query.severityTexts,
        bodyContains: query.messageContains,
        attributeFilters,
      });
    }, [filterOptions, entityNameMap]);

  /*
   * Made again when the language changes, not when the translator does: a
   * new translator is made on every render.
   */
  const signalPivotActions: Array<LogsSignalPivotAction> = useMemo(() => {
    /*
     * What the button does and what it leaves out, each a sentence in the
     * reader's language. With nothing left out the toolbar looks the action
     * up itself.
     */
    const buildTooltip: (baseText: string, dropped: Array<string>) => string = (
      baseText: string,
      dropped: Array<string>,
    ): string => {
      const hint: string = formatDroppedScopeHint(dropped, translator);
      return hint
        ? `${translator.translateText(baseText)} — ${hint}`
        : baseText;
    };

    return [
      {
        id: "logs-pivot-traces",
        label: "Traces",
        icon: IconProp.Layers,
        tooltip: buildTooltip(
          translationKey("Open the traces explorer with this scope"),
          buildTracesPivot().dropped,
        ),
        onClick: () => {
          // Rebuilt at click time so a preset window resolves against "now".
          navigateToExplorer(PageMap.TRACES, buildTracesPivot().params);
        },
      },
      {
        id: "logs-pivot-metrics",
        label: "Metrics",
        icon: IconProp.ChartBar,
        tooltip: buildTooltip(
          translationKey("Open the metrics explorer with this time window"),
          buildMetricsPivot().dropped,
        ),
        onClick: () => {
          /*
           * METRIC_VIEW (the metric explorer), not the METRICS list page —
           * only the explorer parses the metricQueries/startTime/endTime
           * grammar this pivot emits. A scope with no attribute filters
           * carries the window alone: the serializer omits metricQueries
           * entirely (isMeaningfulMetricQuery), and the explorer treats the
           * absolute window params as a pinned Custom range.
           */
          navigateToExplorer(PageMap.METRIC_VIEW, buildMetricsPivot().params);
        },
      },
    ];
  }, [
    buildTracesPivot,
    buildMetricsPivot,
    navigateToExplorer,
    translator.language,
  ]);

  // Build value suggestions for the search bar autocomplete
  const valueSuggestions: Record<string, Array<string>> = useMemo(() => {
    const suggestions: Record<string, Array<string>> = {
      severityText: [
        LogSeverity.Fatal,
        LogSeverity.Error,
        LogSeverity.Warning,
        LogSeverity.Information,
        LogSeverity.Debug,
        LogSeverity.Trace,
        LogSeverity.Unspecified,
      ],
    };

    // Add service IDs from facet data
    if (facetData["primaryEntityId"]) {
      suggestions["primaryEntityId"] = facetData["primaryEntityId"].map(
        (fv: { value: string; count: number }) => {
          return fv.value;
        },
      );
    }

    return suggestions;
  }, [facetData]);

  // Handle field:value selection from search bar (adds as chip)
  const handleFieldValueSelect: (fieldKey: string, value: string) => void =
    useCallback(
      (fieldKey: string, value: string): void => {
        /*
         * Map user-facing field names to internal keys (case-insensitive),
         * as the search bar reads them (isLogSearchFieldAlias,
         * resolveLogSearchField): its own names only, never "constructor"
         * or the rest every object inherits.
         *
         * Unknown keys are telemetry attributes (e.g. `http.method`,
         * `requestId`). Prefix them with `attributes.` so the rebuild step
         * routes them into `query.attributes[<key>]` instead of treating them
         * as top-level columns. We preserve the original case of the key
         * because attribute keys can be camelCase (`requestId`); the backend
         * matches them case-insensitively. The chip displays without the
         * `attributes.` prefix.
         */
        const resolvedKey: string = isLogSearchFieldAlias(fieldKey)
          ? resolveLogSearchField(fieldKey)
          : `attributes.${fieldKey}`;

        handleFacetInclude(resolvedKey, value);
      },
      [handleFacetInclude],
    );

  // Handle negated field:value selection from search bar or attribute Exclude button
  const handleFieldValueExclude: (fieldKey: string, value: string) => void =
    useCallback(
      (fieldKey: string, value: string): void => {
        const resolvedKey: string = isLogSearchFieldAlias(fieldKey)
          ? resolveLogSearchField(fieldKey)
          : `attributes.${fieldKey}`;

        handleFacetExclude(resolvedKey, value);
      },
      [handleFacetExclude],
    );

  // Build read-only base filter chips from props (serviceIds, logQuery entityKeys, traceIds, spanIds, logQuery attributes)
  const baseActiveFilters: Array<ActiveFilter> = useMemo(() => {
    /*
     * The scope chip names the entity with its real type — "RUM Application"
     * the moment the page says so, the resolved type otherwise, "Service"
     * until then — and its resolved name, never the raw id.
     */
    const filters: Array<ActiveFilter> = buildLogsScopeEntityChips({
      scopeIds: props.serviceIds,
      nameMap: entityNameMap,
      scopeEntityType: props.scopeEntityType,
    });

    /*
     * An entity-key scope — `logQuery.entityKeys`, which the server compiles
     * to `hasAny(entityKeys, [...])` and an Inventory item's page pins alone
     * — gets its own locked chip; without one the list was filtered under an
     * empty chip bar. It sits with the entity chip because both say WHICH
     * resource the page is about, ahead of the narrower trace / span /
     * session ids.
     *
     * Built from the pinned logQuery only, never from `entityScope`: a
     * Kubernetes-style page's attribute chip already stands for its entity
     * keys, and a second chip for the same scope would read as a second
     * filter.
     */
    filters.push(
      ...buildLockedEntityKeyChips({
        rows: LOGS_SIGNAL,
        entityKeys: logQueryEntityKeys,
        displays: props.entityKeyDisplays,
      }),
    );

    if (props.traceIds && props.traceIds.length > 0) {
      for (const traceId of props.traceIds) {
        filters.push({
          facetKey: "traceId",
          value: traceId,
          displayKey: "Trace",
          displayValue: traceId,
          readOnly: true,
          openRoute: buildTraceViewRoute(traceId),
        });
      }
    }

    if (props.spanIds && props.spanIds.length > 0) {
      for (const spanId of props.spanIds) {
        filters.push({
          facetKey: "spanId",
          value: spanId,
          displayKey: "Span",
          displayValue: spanId,
          readOnly: true,
          openRoute: buildSpanChipOpenRoute(spanId, traceIdStrings),
        });
      }
    }

    if (props.sessionIds && props.sessionIds.length > 0) {
      for (const sessionId of props.sessionIds) {
        filters.push({
          facetKey: "sessionId",
          value: sessionId,
          displayKey: "Session",
          displayValue: sessionId,
          readOnly: true,
        });
      }
    }

    filters.push(
      ...buildAttributeFilterChips(logQueryAttributes, {
        displayKeys: props.attributeFilterDisplayKeys,
        displayValues: props.attributeFilterDisplayValues,
      }),
    );

    /*
     * Every locked chip carries the search syntax that reproduces it on the
     * main explorer, or the reason there is none. The entity-key chips already
     * carry theirs from buildLockedEntityKeyChips and pass through untouched.
     */
    return attachLogsLockedFilterDetails(filters, {
      logQueryAttributes,
    });
  }, [
    props.serviceIds,
    props.scopeEntityType,
    props.traceIds,
    props.spanIds,
    props.sessionIds,
    logQueryEntityKeys,
    props.entityKeyDisplays,
    traceIdStrings,
    logQueryAttributes,
    props.attributeFilterDisplayKeys,
    props.attributeFilterDisplayValues,
    entityNameMap,
  ]);

  /*
   * Names the server already resolved for the entity facet. Derived once per
   * facet response so the chip list does not rebuild on unrelated facets.
   */
  const entityFacetDisplayNames: Record<string, string> = useMemo(() => {
    return buildFacetDisplayNames(facetData["primaryEntityId"]);
  }, [facetData]);

  // Build activeFilters array for UI display
  const activeFilters: Array<ActiveFilter> = useMemo(() => {
    const filters: Array<ActiveFilter> = [];

    /*
     * A span chip only links out when the view pins down exactly one trace —
     * either the base scope or an applied trace filter.
     */
    const candidateTraceIds: Array<string> = [
      ...(traceIdStrings || []),
      ...Array.from(appliedFacetFilters.get("traceId") || []),
    ];

    for (const [facetKey, values] of appliedFacetFilters.entries()) {
      /*
       * `<key>: <value>` for an attribute chip, the facet's label ("Proxmox
       * Cluster", "Message contains") for everything else - a chip that
       * leaves its value out included: the chip row says it excludes.
       */
      const displayKey: string = getLogsFacetChipDisplayKey(facetKey);

      const isAttributeFacet: boolean = getBaseFacetKey(facetKey).startsWith(
        ATTRIBUTE_FACET_PREFIX,
      );

      for (const value of values) {
        const openRoute: Route | undefined =
          facetKey === "traceId"
            ? buildTraceViewRoute(value)
            : facetKey === "spanId"
              ? buildSpanChipOpenRoute(value, candidateTraceIds)
              : undefined;

        filters.push({
          facetKey,
          value,
          displayKey,
          /*
           * An attribute chip stores the value in the search grammar, so a
           * literal asterisk arrives escaped (`a\*b`). The chip has to show
           * the value the user typed, not its escaping.
           */
          displayValue: isAttributeFacet ? describeSearchValue(value) : value,
          openRoute,
        });
      }
    }

    /*
     * Entity chips (a facet click, the search bar, a URL or saved view) carry
     * an id. Name them here — the server's facet displayName first, the
     * generic resolver for the ids it does not cover (a RUM application,
     * host, cluster…) — so the shared viewer's own Service-only enrichment
     * never has to know about other entity types. It only overrides a chip
     * whose id IS a loaded Service, with that same service name.
     */
    return applyLogsEntityChipDisplay(filters, {
      nameMap: entityNameMap,
      scopeIds: props.serviceIds,
      scopeEntityType: props.scopeEntityType,
      knownNames: entityFacetDisplayNames,
      notFound: entityLookup.notFound,
    });
  }, [
    appliedFacetFilters,
    traceIdStrings,
    entityNameMap,
    entityLookup.notFound,
    props.serviceIds,
    props.scopeEntityType,
    entityFacetDisplayNames,
  ]);

  /*
   * One click runs the search again: the list, and the chart and the
   * filter counts if they did not load either.
   */
  const retrySearch: () => void = (): void => {
    void fetchItems();

    if (histogram.error) {
      void histogram.refresh();
    }

    if (
      facetError ||
      timedOutFacets.length > 0 ||
      Object.keys(failedFacets).length > 0
    ) {
      void fetchFacets();
    }
  };

  if (error) {
    return <ErrorMessage message={error} />;
  }

  return (
    <>
      {showCreateSavedViewModal && (
        <ModelFormModal<LogSavedView>
          modelType={LogSavedView}
          name="Save Log View"
          title="Save Log View"
          description="Save the current log explorer state as a reusable view."
          onClose={() => {
            setShowCreateSavedViewModal(false);
          }}
          submitButtonText="Save View"
          onBeforeCreate={async (savedView: LogSavedView) => {
            savedView.query = filterOptions;
            /*
             * The selection, not the window it currently resolves to — a
             * rolling range has to still be rolling when the view is applied.
             */
            savedView.timeRange = serializeSavedViewTimeRange(timeRange);
            savedView.columns = selectedColumns;
            savedView.sortField = sortField;
            savedView.sortOrder = sortOrder;
            savedView.pageSize = pageSize;
            // On this page, which is the only one that will list it.
            const scope: string | null = getSavedViewScopeColumnValue(
              props.savedViewScope,
            );
            if (scope) {
              savedView.scope = scope;
            }
            // Unticked, the service decides: a page's first view is its default.
            return leaveSavedViewDefaultOutUnlessTicked(savedView);
          }}
          onSuccess={async (savedView: LogSavedView) => {
            setShowCreateSavedViewModal(false);
            // Held by its id, wherever its name sorts.
            await fetchSavedViews(
              savedView.id ? [savedView.id.toString()] : [],
            );
            applySavedView(savedView);
          }}
          formProps={{
            name: "Save Log View",
            modelType: LogSavedView,
            id: "save-log-view",
            fields: [
              {
                field: {
                  name: true,
                },
                fieldType: FormFieldSchemaType.Text,
                title: "Name",
                description: "Choose a name for this saved log view.",
                placeholder: "Errors in checkout",
                required: true,
              },
              {
                field: {
                  isDefault: true,
                },
                fieldType: FormFieldSchemaType.Checkbox,
                title: "Set as default",
                description: "Automatically apply this view when opening logs.",
                required: false,
              },
            ],
            formType: FormType.Create,
          }}
        />
      )}

      {savedViewToEdit && (
        <ModelFormModal<LogSavedView>
          modelType={LogSavedView}
          modelIdToEdit={savedViewToEdit.id!}
          name="Edit Log View"
          title="Edit Log View"
          description="Rename this saved view or change whether it loads by default."
          onClose={() => {
            setSavedViewToEdit(undefined);
          }}
          submitButtonText="Save Changes"
          onSuccess={async () => {
            setSavedViewToEdit(undefined);
            await fetchSavedViews();
          }}
          formProps={{
            name: "Edit Log View",
            modelType: LogSavedView,
            id: "edit-log-view",
            fields: [
              {
                field: {
                  name: true,
                },
                fieldType: FormFieldSchemaType.Text,
                title: "Name",
                description: "Update the name of this saved view.",
                placeholder: "Errors in checkout",
                required: true,
              },
              {
                field: {
                  isDefault: true,
                },
                fieldType: FormFieldSchemaType.Checkbox,
                title: "Set as default",
                description: "Automatically apply this view when opening logs.",
                required: false,
              },
            ],
            formType: FormType.Update,
          }}
        />
      )}

      {savedViewToDelete && (
        <ConfirmModal
          title="Delete Saved View"
          description={
            <DeleteConfirmationMessage
              kind="question"
              name={getRecordDisplayName(savedViewToDelete)}
              typeLabel="saved view"
            />
          }
          isLoading={isSavedViewLoading}
          submitButtonText="Delete"
          submitButtonType={ButtonStyleType.DANGER}
          onSubmit={async () => {
            if (!savedViewToDelete.id) {
              setSavedViewToDelete(undefined);
              return;
            }

            setIsSavedViewLoading(true);

            try {
              await ModelAPI.deleteItem({
                modelType: LogSavedView,
                id: savedViewToDelete.id,
              });

              if (savedViewToDelete.id.toString() === selectedSavedViewId) {
                setSelectedSavedViewId(null);
              }

              await fetchSavedViews();
              setSavedViewToDelete(undefined);
            } catch (err) {
              setError(API.getFriendlyMessage(err));
            } finally {
              setIsSavedViewLoading(false);
            }
          }}
          onClose={() => {
            setSavedViewToDelete(undefined);
          }}
        />
      )}

      <div id={props.id}>
        <LogsViewer
          isLoading={isLoading || awaitsInitialSavedView}
          listError={listError}
          onRetryList={retrySearch}
          histogramError={histogram.error}
          onRetryHistogram={() => {
            void histogram.refresh();
          }}
          timedOutFacets={timedOutFacets}
          failedFacets={failedFacets}
          facetError={facetError}
          onRetryFacets={() => {
            void fetchFacets();
          }}
          onFilterChanged={handleFilterChanged}
          filterData={searchBase}
          chartNote={chartNote}
          hashedAddresses={hashedAddresses}
          logs={logs}
          showFilters={props.showFilters}
          noLogsMessage={props.noLogsMessage}
          emptyContentWhenUnfiltered={firstSteps}
          totalCount={totalCount}
          hasMore={resultTotalListAnswer?.page.hasMore}
          resultTotal={resultTotal}
          page={page}
          pageSize={pageSize}
          onPageChange={handlePageChange}
          onPageSizeChange={handlePageSizeChange}
          sortField={sortField}
          sortOrder={sortOrder}
          onSortChange={handleSortChange}
          liveOptions={{
            isLive: isLiveEnabled,
            isAutoPaused: isLiveAutoPaused,
            pollIntervalMs: LIVE_POLL_INTERVAL_MS,
            lastUpdatedAt: lastLiveUpdatedAt,
            onToggle: handleLiveToggle,
            onResume: handleLiveResume,
            onScrollPauseChange: setIsScrollAutoPaused,
            isDisabled: isLiveUpdating,
          }}
          searchQuery={searchQuery}
          onSearchQueryChange={setSearchQuery}
          onSearchSubmit={handleSearchSubmitFromViewer}
          onInspectingChange={setIsInspectingLog}
          getEntityRoute={getEntityRoute}
          getTraceRoute={getTraceRoute}
          getSpanRoute={getSpanRoute}
          resolveSpanRoute={resolveSpanRoute}
          getSessionRoute={getSessionRoute}
          openedLog={openedLog}
          getLogLink={getLogLink}
          /*
           * A line that is part of an attack says so where it is read: the
           * security events of the request it was written in, or of the line
           * itself. Nothing for a reader without a Security role.
           */
          renderLogExtraSection={(log: Log) => {
            return (
              <>
                <OpenStackLogRequestLink log={log} />
                <SecurityEventsInSignal
                  scope={{
                    traceId: log.traceId?.toString() || "",
                    logId: log._id?.toString() || "",
                  }}
                  time={log.time ? new Date(log.time) : null}
                />
              </>
            );
          }}
          signalPivotActions={signalPivotActions}
          onCreateMonitor={
            props.offersCreateMonitor && canCreateMonitor
              ? navigateToCreateMonitor
              : undefined
          }
          onAddToDashboard={
            props.offersCreateMonitor && canAddToDashboard
              ? () => {
                  setShowAddToDashboardModal(true);
                }
              : undefined
          }
          onDeclareIncident={
            props.offersCreateMonitor && canDeclareIncident
              ? navigateToDeclareIncident
              : undefined
          }
          lockedFilterSignal="logs"
          histogramBuckets={histogram.buckets}
          histogramLoading={histogram.isLoading}
          histogramBucketIntervalMs={histogram.bucketIntervalMs}
          histogramBucketTimezone={histogram.bucketTimezone}
          onHistogramTimeRangeSelect={handleHistogramTimeRangeSelect}
          facetData={facetData}
          facetLoading={facetLoading || awaitsInitialSavedView}
          onFacetInclude={handleFacetInclude}
          onFacetExclude={handleFacetExclude}
          onFacetSearchChange={(facetKey: string, text: string) => {
            setFacetSearchText(
              (prev: Record<string, string>): Record<string, string> => {
                if ((prev[facetKey] || "") === text) {
                  return prev;
                }
                const next: Record<string, string> = { ...prev };
                if (text.length === 0) {
                  delete next[facetKey];
                } else {
                  next[facetKey] = text;
                }
                return next;
              },
            );
          }}
          showFacetSidebar={true}
          activeFilters={activeFilters}
          baseActiveFilters={baseActiveFilters}
          onRemoveFilter={handleRemoveFilter}
          onClearAllFilters={handleClearAllFilters}
          valueSuggestions={valueSuggestions}
          onFieldValueSelect={handleFieldValueSelect}
          onFieldValueExclude={handleFieldValueExclude}
          timeRange={timeRange}
          onTimeRangeChange={handleTimeRangeChange}
          onShowDocumentation={props.onShowDocumentation}
          selectedColumns={selectedColumns}
          onSelectedColumnsChange={(columns: Array<string>) => {
            setSelectedColumns(normalizeLogsTableColumns(columns));
          }}
          savedViews={offersSavedViews ? savedViewOptions : undefined}
          savedViewCount={savedViewCount}
          onSavedViewSearch={searchSavedViews}
          selectedSavedViewId={selectedSavedViewId}
          onSavedViewSelect={(viewId: string) => {
            const savedView: LogSavedView | undefined = knownSavedViews.find(
              (item: LogSavedView) => {
                return item.id?.toString() === viewId;
              },
            );

            if (savedView) {
              applySavedView(savedView);
            }
          }}
          onClearSavedView={clearSavedView}
          onCreateSavedView={() => {
            setShowCreateSavedViewModal(true);
          }}
          onEditSavedView={(viewId: string) => {
            const savedView: LogSavedView | undefined = knownSavedViews.find(
              (item: LogSavedView) => {
                return item.id?.toString() === viewId;
              },
            );

            setSavedViewToEdit(savedView);
          }}
          onDeleteSavedView={(viewId: string) => {
            const savedView: LogSavedView | undefined = knownSavedViews.find(
              (item: LogSavedView) => {
                return item.id?.toString() === viewId;
              },
            );

            setSavedViewToDelete(savedView);
          }}
          viewMode={viewMode}
          onViewModeChange={setViewMode}
          analyticsServiceIds={serviceIdStrings}
          analyticsSessionIds={sessionIdStrings}
          projectId={ProjectUtil.getCurrentProjectId() || undefined}
          analyticsAppliedFacetFilters={appliedFacetFilters}
          analyticsScope={analyticsScope}
          onUpdateCurrentSavedView={async () => {
            if (!selectedSavedView?.id) {
              return;
            }

            setIsSavedViewLoading(true);

            try {
              await ModelAPI.updateById({
                modelType: LogSavedView,
                id: selectedSavedView.id,
                /*
                 * Every value here is JSON data, but a Query and a
                 * TelemetrySavedViewTimeRange are declared as interfaces, so
                 * neither carries the index signature JSONObject requires and
                 * a direct cast does not compile. Hopping through unknown is
                 * what the rest of this file does with the same shapes.
                 */
                data: JSONFunctions.serialize({
                  query: filterOptions,
                  timeRange: serializeSavedViewTimeRange(timeRange),
                  columns: selectedColumns,
                  sortField: sortField,
                  sortOrder: sortOrder,
                  pageSize: pageSize,
                } as unknown as JSONObject) as JSONObject,
              });

              await fetchSavedViews();
            } catch (err) {
              setError(API.getFriendlyMessage(err));
            } finally {
              setIsSavedViewLoading(false);
            }
          }}
        />
      </div>
      {showAddToDashboardModal ? (
        <AddTelemetryToDashboardModal
          buildComponent={buildLogsDashboardComponent}
          defaultNewDashboardName="Logs Dashboard"
          onClose={() => {
            setShowAddToDashboardModal(false);
          }}
        />
      ) : null}
    </>
  );
};

export default DashboardLogsViewer;
