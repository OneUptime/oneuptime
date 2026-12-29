import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import PaginationUtil from "Common/UI/Components/Pagination/PaginationUtil";
import TelemetryViewer from "Common/UI/Components/TelemetryViewer/TelemetryViewer";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import {
  findDropdownOption,
  getTranslatedDropdownOption,
  readPickedDropdownValue,
} from "Common/UI/Components/Dropdown/DropdownChoices";
import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import TelemetryLoadErrorUtil, {
  TelemetryLoadError,
} from "Common/UI/Utils/Telemetry/TelemetryLoadError";
import Route from "Common/Types/API/Route";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import {
  ActiveFilter,
  FacetConfig,
  FacetData,
  FacetValue,
  HistogramBucket,
  HistogramSeriesOption,
  SearchHelpRow,
} from "Common/UI/Components/TelemetryViewer/types";
import Span, { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import Service from "Common/Models/DatabaseModels/Service";
import Incident from "Common/Models/DatabaseModels/Incident";
import DashboardTraceChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardTraceChartComponent";
import AddTelemetryToDashboardModal, {
  buildTraceChartWidget,
  canAddTelemetryToDashboard,
} from "../Telemetry/AddTelemetryToDashboardModal";
import { buildTelemetryIncidentUrl } from "../Telemetry/TelemetryIncidentPrefill";
import AnalyticsModelAPI, {
  ListResult,
} from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import ObjectID from "Common/Types/ObjectID";
import InBetween from "Common/Types/BaseDatabase/InBetween";

import Includes from "Common/Types/BaseDatabase/Includes";
import {
  ResourceEntityFacetSelections,
  collectResourceEntityFacetSelections,
  collectServiceFacetSelections,
  isResourceFacetKey,
} from "Common/Types/Telemetry/ResourceEntityFacet";
import { RESOURCE_FACET_CATALOG_KEYS } from "Common/Types/Telemetry/ResourceFacetCatalog";
import {
  HashedAddressSignal,
  getHashedAddressSearchTexts,
} from "Common/Types/Telemetry/HashedAddressSearch";
import useHashedAddressSearch from "../Telemetry/useHashedAddressSearch";
import { buildResourceFacetConfigs } from "Common/UI/Components/TelemetryViewer/ResourceFacetConfigs";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  TelemetryServicesOnPage,
  useTelemetryServicesOnPage,
} from "../Telemetry/TelemetryServicesOnPage";
import useAttributeValueSuggestions, {
  AttributeValueSuggestionsState,
} from "Common/UI/Utils/Telemetry/UseAttributeValueSuggestions";
import {
  fetchAttributeValueSuggestions,
  getTimeRangeScope,
} from "Common/UI/Utils/Telemetry/AttributeValueSuggestions";
import { getStableValueKey } from "Common/UI/Utils/UseStableValue";
import API from "Common/UI/Utils/API/API";
import URL from "Common/Types/API/URL";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { APP_API_URL } from "Common/UI/Config";
import { JSONObject } from "Common/Types/JSON";
import Timezone from "Common/Types/Timezone";
import {
  getExplorerBarMinutes,
  getHistogramRequestTimezone,
  readHistogramBucketTimezone,
} from "Common/UI/Components/Charts/Utils/HistogramDayBars";
import {
  EXCEPTION_SPAN_SCOPE_QUERY_KEY,
  ExceptionSpanScope,
} from "Common/Types/Telemetry/ExceptionSpanScope";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import TraceRow from "./TraceRow";
import TraceListHeader from "./TraceListHeader";
import SpanDetailsPanel from "./SpanDetailsPanel";
import TelemetrySavedViewsControl from "../Telemetry/TelemetrySavedViewsControl";
import TelemetryFirstStepsEmptyState from "../Telemetry/TelemetryFirstStepsEmptyState";
import { useReportTelemetryDataShown } from "../Telemetry/TelemetryFirstRunHost";
import {
  showsTelemetryFirstSteps,
  TelemetryFirstStepsSignal,
} from "../Telemetry/TelemetryFirstSteps";
import {
  serializeSavedViewTimeRange,
  deserializeSavedViewTimeRange,
} from "Common/Utils/Telemetry/SavedViewTimeRange";
import {
  readSavedViewFilters,
  SavedViewFilterTuple,
} from "Common/Utils/Telemetry/SavedViewFilters";
import TraceSavedView from "Common/Models/DatabaseModels/TraceSavedView";
import {
  DEFAULT_TRACE_SORT_FIELD,
  DEFAULT_TRACE_SORT_ORDER,
  TraceSortField,
  TraceSortState,
  buildTraceSortUrlParams,
  getNextTraceSort,
  isDefaultTraceSort,
  readTraceSortFromSavedView,
  readTraceSortFromUrl,
  toSpanApiSort,
  toTraceSortSavedViewFields,
} from "Common/Types/Telemetry/TraceSort";
import TelemetrySavedViewState from "Common/Types/Telemetry/TelemetrySavedViewState";
import Search from "Common/Types/BaseDatabase/Search";
import TracesAnalyticsView, {
  formatDurationMsInLanguage,
  TraceAnalyticsState,
} from "./TracesAnalyticsView";
import Navigation from "Common/UI/Utils/Navigation";
import TraceAggregationType from "Common/Types/Trace/TraceAggregationType";
import TraceRecordingRuleDefinition, {
  TraceRecordingRuleAttributeFilter,
} from "Common/Types/Trace/TraceRecordingRuleDefinition";
import { writeTelemetryViewerUrlState } from "../../Utils/TelemetryViewerUrlState";
import {
  DURATION_FACET_KEY,
  SpanQueryScope,
  SpanScopeChip,
  buildSpanQueryScope,
  describeDurationBoundsInLanguage,
  describeNotCarriedFilter,
} from "../../Utils/SpanQueryScope";
import SpanUtil from "../../Utils/SpanUtil";
import TelemetryQueryTimeRange from "Common/Utils/Telemetry/TelemetryQueryTimeRange";
import escapeRegExp from "Common/Utils/RegExpEscape";
import { addToOwnList } from "Common/Utils/LookupTable";
import { buildUrlScopeOverrides } from "../../Utils/InitialSavedView";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import Dictionary from "Common/Types/Dictionary";
import {
  getTelemetryMonitorLinkParams,
  getTracesFilterLinkQuery,
} from "../../Utils/Form/Monitor/TelemetryRule/TelemetryMonitorLink";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorType from "Common/Types/Monitor/MonitorType";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { UNKNOWN_RESOURCE_LABEL } from "Common/UI/Utils/TelemetryService";
import {
  ComposedValue,
  Translator,
  composedValue,
  formatList,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  CrossSignalQueryParams,
  toLogsExplorerQueryParams,
  toMetricsExplorerQueryParams,
} from "Common/Utils/Telemetry/CrossSignalScope";
import {
  TracesPivotScopeResult,
  buildTracesPivotScope,
  describeDroppedScopeFields,
} from "../../Utils/TraceCorrelatedSignals";
import {
  SearchValueOperator,
  SearchValuePredicate,
  buildSearchTokenValue,
  describeSearchValue,
  parseSearchValue,
} from "Common/Types/Telemetry/TelemetrySearchQuery";
import {
  ATTRIBUTE_CHIP_PREFIX,
  ATTRIBUTE_SEARCH_CHIP_PREFIX,
  ParsedTraceSearch,
  TRACE_FIELD_ALIAS_MAP,
  TRACE_KNOWN_FIELD_KEYS,
  TraceAttributeFilters,
  TraceDurationFilter,
  TraceExclusions,
  TraceSearchChip,
  applyTraceDurationToPayload,
  applyTraceExclusionsToPayload,
  applyTraceExclusionsToQuery,
  compileTraceAttributeFilters,
  getTraceChipFacetKey,
  getTraceChosenFacetKeys,
  hasTraceDurationFilter,
  hasTraceExclusionsOfTheListAlone,
  isTraceFieldOfFacet,
  parseTraceSearch,
  readTraceExclusions,
  resolveTraceSearchChip,
  toNumericQueryValue,
  toSpanKind,
  toSpanStatusCode,
  toTraceDurationFilter,
  toTraceDurationQueryValue,
} from "./TracesSearchCompile";
import {
  FacetChoiceState,
  chooseFacetValueInChips,
} from "Common/UI/Components/TelemetryViewer/FacetExclusion";
import { FacetValueState } from "Common/UI/Components/TelemetryViewer/FacetSelection";
import { isExcludeFacetKey } from "Common/Types/Telemetry/FacetExcludeKey";
import {
  FacetCountAnswer,
  FacetCountRequestPart,
  planFacetCountRequests,
} from "Common/UI/Components/TelemetryViewer/FacetCountPlan";
import { askFacetCounts } from "Common/UI/Components/TelemetryViewer/FacetCountRequests";
import { shouldAdoptTimeRangeOverride } from "../../Utils/SharedTelemetryTimeCursor";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import {
  ResolvedTelemetryEntity,
  TelemetryEntityNameMap,
} from "Common/UI/Utils/Telemetry/TelemetryEntityNames";
import {
  TelemetryEntityLookup,
  useTelemetryEntityLookup,
} from "Common/UI/Utils/Telemetry/UseTelemetryEntityNames";
import { ResultTotal } from "Common/UI/Utils/Telemetry/ResultTotal";
import useResultTotal, {
  ResultTotalListAnswer,
} from "Common/UI/Utils/Telemetry/UseResultTotal";
import {
  buildFacetDisplayNames,
  buildLockedAttributeChip,
  buildTraceEntityTypeHints,
  buildTracesLockedEntityKeyChips,
  collectTraceEntityIdsToResolve,
  describeStoredQueryChip,
  getSpanEntity,
  resolveTraceChipDisplay,
} from "./TracesEntityDisplay";
import {
  describeLockedAttributeFilter,
  describeLockedEntityFilter,
} from "../../Utils/LockedTelemetryScope";
import { LockedEntityKeyDisplayMap } from "../../Utils/LockedEntityKeyChips";
import {
  SPAN_STATUS_PRESENTATIONS,
  SpanStatusPresentation,
  getSpanStatusColorMap,
  getSpanStatusDisplayLabelMap,
  getSpanStatusPresentation,
} from "../../Utils/SpanStatusPresentation";
import {
  DEFAULT_TRACE_SPAN_TYPE,
  TRACE_SPAN_TYPE_OPTIONS,
  TraceSpanType,
  TraceSpanTypeOption,
  buildTraceSpanTypeFacetValues,
  buildTraceSpanTypeUrlParams,
  getTraceSpanTypeChartTitle,
  getTraceSpanTypeDescriptions,
  getTraceSpanTypeEmptyMessage,
  getTraceSpanTypeItemLabel,
  getTraceSpanTypeLabel,
  getTraceSpanTypeQuery,
  getTraceSpanTypeRequestFlags,
  parseTraceSpanType,
  readTraceSpanTypeFromSavedView,
  readTraceSpanTypeFromUrl,
  toTraceSpanTypeSavedViewFields,
} from "Common/Types/Telemetry/TraceSpanType";

const DEFAULT_PAGE_SIZE: number = 50;
const LIVE_POLL_INTERVAL_MS: number = 10000;

// One toolbar-button idiom for the signal pivots (mirrors MetricExplorer).
const TOOLBAR_BUTTON_CLASS_NAME: string =
  "inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400";
const TOOLBAR_BUTTON_IDLE_CLASS_NAME: string =
  "text-gray-600 hover:bg-gray-100 hover:text-gray-900";

/*
 * Synthetic "Span Type" facet: a choice of one - Entry spans (the default),
 * Root spans or All spans (Types/Telemetry/TraceSpanType). It is not a Span
 * column: choosing a value drives the `spanType` state, which compiles to
 * isEntrySpan / isRootSpan / nothing, rather than adding a filter chip. This
 * facet is the sole control for it. Kept distinct from the backend
 * `isEntrySpan` / `isRootSpan` keys so it never collides with generic
 * column-chip query building.
 */
const SPAN_COUNT_PROJECTION_KEYS: ReadonlySet<string> = new Set<string>([
  "projectId",
  "startTime",
  "isRootSpan",
  "isEntrySpan",
  "hasException",
  "primaryEntityId",
  "statusCode",
]);

function isProjectionEligibleSpanCountQuery(query: Query<Span>): boolean {
  const record: Record<string, unknown> = query as unknown as Record<
    string,
    unknown
  >;

  if (!(record["startTime"] instanceof InBetween)) {
    return false;
  }

  for (const [key, value] of Object.entries(record)) {
    if (value === undefined) {
      continue;
    }
    if (!SPAN_COUNT_PROJECTION_KEYS.has(key)) {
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
      key === "statusCode" &&
      typeof value !== "number" &&
      !(value instanceof Includes)
    ) {
      return false;
    }
  }

  return true;
}

const SPAN_TYPE_FACET_KEY: string = "spanType";

async function postApi(
  path: string,
  data: JSONObject,
): Promise<HTTPResponse<JSONObject>> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse = await API.post(
    {
      url: URL.fromString(APP_API_URL.toString()).addRoute(path),
      data,
      headers: ModelAPI.getCommonHeaders(),
    },
  );

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return response;
}

const POSITIVE_INT_REGEX: RegExp = /^\d+$/;

function computeBucketSizeInMinutes(startTime: Date, endTime: Date): number {
  const totalMs: number = endTime.getTime() - startTime.getTime();
  const targetBuckets: number = 40;
  const raw: number = Math.max(60000, Math.floor(totalMs / targetBuckets));
  // A bar of half a day or more is a day, from the reader's midnight (#7923).
  return getExplorerBarMinutes(Math.max(1, Math.ceil(raw / 60000)));
}

// The server's histogram bucket key for each status (TraceAggregationService).
const HISTOGRAM_SERIES_KEY: Record<SpanStatus, string> = {
  [SpanStatus.Ok]: "ok",
  [SpanStatus.Unset]: "unset",
  [SpanStatus.Error]: "error",
};

/*
 * The syntax table. Every row is honoured by the shared search grammar in
 * Common/Types/Telemetry/TelemetrySearchQuery, so a row only appears here once
 * its behaviour is pinned by a test — the previous table advertised an
 * attribute "exact match" that silently read `a*` as the literal two
 * characters, and no way at all to exclude, compare or list values.
 */
const SEARCH_HELP_ROWS: Array<SearchHelpRow> = [
  {
    syntax: translationKey("free text"),
    description: "Search span names",
    example: "checkout",
  },
  {
    syntax: translationKey('"quoted phrase"'),
    description: "Keep spaces together",
    example: '"SELECT wp_options"',
  },
  {
    syntax: "service:<name>",
    description: "Filter by service",
    example: "service:api",
  },
  {
    syntax: "status:ok|error|unset",
    description: "Filter by span status (unset = no error status set)",
    example: "status:error",
  },
  {
    syntax: "name:<span name>",
    description: "Filter by span name (contains)",
    example: 'name:"SELECT wp_options"',
  },
  {
    syntax: "kind:<span kind>",
    description: "Filter by span kind",
    example: "kind:server",
  },
  {
    syntax: "duration:>N",
    description: "Duration in milliseconds (also >=, <, <=)",
    example: "duration:>500",
  },
  {
    syntax: "hasException:true|false",
    description: "Spans with / without exceptions",
    example: "hasException:true",
  },
  {
    syntax: "statusMessage:<text>",
    description: "Filter by status message (contains)",
    example: "statusMessage:timeout",
  },
  {
    syntax: "trace:<id>",
    description: "Filter by trace id",
    example: "trace:abc123",
  },
  {
    syntax: "span:<id>",
    description: "Filter by span id",
    example: "span:def456",
  },
  {
    syntax: "@<attr>:<value>",
    description: "Filter by span attribute",
    example: "@http.method:GET",
  },
  {
    syntax: "@<attr>:<value>*",
    description: "Wildcard — * is any text, ? is one character",
    example: "@http.route:/api/*",
  },
  {
    syntax: "@<attr>:*",
    description: "Attribute is present",
    example: "@user.id:*",
  },
  {
    syntax: "@<attr>:~<text>",
    description: "Attribute contains",
    example: "@url.host:~starship.online",
  },
  {
    syntax: "-<filter>",
    description: "Exclude — works with every filter above",
    example: "-@http.method:GET",
  },
  {
    syntax: "@<attr>:(a OR b)",
    description: "Any of these values",
    example: "@http.method:(GET OR POST)",
  },
  {
    syntax: "@<attr>:>N",
    description: "Numeric comparison (also >=, <, <=)",
    example: "@http.status_code:>499",
  },
];

/*
 * Facet sidebar entries backed by raw span attributes rather than top-level
 * columns. Clicking a value adds an `attributes.<key>` chip — the same path
 * as typed `@key:value` filters. resource.* attributes are flattened onto
 * every span at ingest, so these give a first-class service-instance / host
 * dimension without requiring a registered infra Host entity.
 */
const ATTRIBUTE_FACET_KEYS: Set<string> = new Set([
  "resource.service.instance.id",
  "resource.host.name",
]);

// Chart-metric options for the explorer's over-time chart.
const CHART_METRIC_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "count", label: "Count" },
  { value: "avgDuration", label: "Avg Response Time" },
  { value: "p50Duration", label: "Median (P50)" },
  { value: "p95Duration", label: "P95" },
];

interface InitialUrlState {
  search: string;
  filters: Array<ActiveFilter>;
  timeRange: RangeStartAndEndDateTime;
  page: number;
  pageSize: number;
  sortField: TraceSortField;
  sortOrder: SortOrder;
  viewMode: "spans" | "analytics";
  // Which spans the list shows: Entry (the default), Root or All spans.
  spanType: TraceSpanType;
  /*
   * The saved view the link named. Written by this explorer when one is
   * selected, and carried onto the Insights tab and back so a round trip
   * through Insights returns to the same named view rather than to its
   * filters with the view deselected.
   */
  savedViewId: string | null;
  /*
   * Whether the link actually named a window. `timeRange` above has already
   * fallen back to this explorer's default when it did not, so it cannot be
   * used to tell the two apart — and a saved view named in the same link
   * should keep its own window rather than be moved to a default nobody
   * asked for.
   */
  hasRange: boolean;
}

/*
 * Parse the filter state encoded in `window.location.search`. Called once on
 * mount; refresh + back-from-trace-detail rely on this to restore the view.
 * Defensive: malformed JSON, unknown enum values, or non-numeric page values
 * all fall back to defaults rather than throwing.
 */
function readInitialUrlState(defaultSpanType: TraceSpanType): InitialUrlState {
  const params: URLSearchParams = new URLSearchParams(window.location.search);

  const rawSearch: string | null = params.get("search");
  let search: string = "";
  if (rawSearch) {
    try {
      search = decodeURIComponent(rawSearch);
    } catch {
      search = rawSearch;
    }
  }

  let filters: Array<ActiveFilter> = [];
  const filtersRaw: string | null = params.get("filters");
  if (filtersRaw) {
    try {
      const parsed: unknown = JSON.parse(filtersRaw);
      if (Array.isArray(parsed)) {
        filters = (parsed as Array<unknown>)
          .filter((pair: unknown): pair is [string, string] => {
            return (
              Array.isArray(pair) &&
              pair.length === 2 &&
              typeof pair[0] === "string" &&
              typeof pair[1] === "string"
            );
          })
          .map(([facetKey, value]: [string, string]): ActiveFilter => {
            return {
              facetKey,
              value,
              displayKey: facetKey,
              displayValue: value,
            };
          });
      }
    } catch {
      // malformed JSON → ignore
    }
  }

  let timeRange: RangeStartAndEndDateTime = { range: TimeRange.PAST_ONE_HOUR };
  const rangeRaw: string | null = params.get("range");
  if (rangeRaw) {
    const knownRanges: Array<string> = Object.values(TimeRange);
    if (knownRanges.includes(rangeRaw)) {
      const matched: TimeRange = rangeRaw as TimeRange;
      if (matched === TimeRange.CUSTOM) {
        const startStr: string | null = params.get("start");
        const endStr: string | null = params.get("end");
        if (startStr && endStr) {
          const startDate: Date = new Date(startStr);
          const endDate: Date = new Date(endStr);
          if (!isNaN(startDate.getTime()) && !isNaN(endDate.getTime())) {
            timeRange = {
              range: matched,
              startAndEndDate: new InBetween<Date>(startDate, endDate),
            };
          }
        }
      } else {
        timeRange = { range: matched };
      }
    }
  }

  const pageRaw: string | null = params.get("page");
  const page: number =
    pageRaw && POSITIVE_INT_REGEX.test(pageRaw)
      ? Math.max(1, parseInt(pageRaw, 10))
      : 1;
  const pageSizeRaw: string | null = params.get("pageSize");
  const pageSize: number =
    pageSizeRaw && POSITIVE_INT_REGEX.test(pageSizeRaw)
      ? Math.max(1, parseInt(pageSizeRaw, 10))
      : DEFAULT_PAGE_SIZE;

  const initialSort: TraceSortState = readTraceSortFromUrl(
    (name: string): string | null => {
      return params.get(name);
    },
  );

  const viewMode: "spans" | "analytics" =
    params.get("view") === "analytics" ? "analytics" : "spans";

  /*
   * Entry spans by default: where a request or message enters a service - a
   * root span, or a SERVER or CONSUMER span whatever its parent. Not root
   * spans: downstream services (a callee behind a gateway or a queue) never
   * own the trace root, so a root-only default would hide all their spans.
   * Not every span either: database calls, eBPF's "in queue" / "processing"
   * steps and Redis commands would bury the requests. `spanType=root` /
   * `spanType=all` pick the others, and a link from before them
   * (`rootOnly=true`) still opens Root spans.
   */
  const spanType: TraceSpanType = readTraceSpanTypeFromUrl(
    (name: string): string | null => {
      return params.get(name);
    },
    defaultSpanType,
  );

  const hasRange: boolean = Boolean(params.get("range"));

  const savedViewIdRaw: string | null = params.get("savedView");
  const savedViewId: string | null =
    savedViewIdRaw && savedViewIdRaw.trim().length > 0
      ? savedViewIdRaw.trim()
      : null;

  return {
    search,
    filters,
    timeRange,
    page,
    pageSize,
    sortField: initialSort.field,
    sortOrder: initialSort.order,
    viewMode,
    spanType,
    savedViewId,
    hasRange,
  };
}

interface Props {
  primaryEntityId?: ObjectID | undefined;
  /*
   * The ServiceType of `primaryEntityId` — which table the id lives in. A
   * span's primaryEntityId is polymorphic (a RUM application's spans carry
   * the RumApplication id), so without this the scope chip can only guess
   * "Service". When set, the chip reads e.g. "RUM Application" immediately
   * and the name lookup goes straight to that table.
   */
  scopeEntityType?: ServiceType | undefined;
  /*
   * Scope traces to a resource by OTel resource attribute (e.g.
   * { "resource.k8s.cluster.name": "<clusterIdentifier>" }). Used by the
   * Host / Docker / Kubernetes views, which key telemetry off resource
   * attributes rather than a primaryEntityId. Applied as a read-only scope chip.
   */
  attributeFilters?: Record<string, string> | undefined;
  attributeFilterDisplayKeys?: Record<string, string> | undefined;
  /*
   * Display-only override of the locked attribute chip's value, keyed like
   * `attributeFilters`. Resource pages scope by a machine identifier while
   * already holding the resource's friendly name; the filter keeps the
   * identifier, the chip shows the name.
   */
  attributeFilterDisplayValues?: Record<string, string> | undefined;
  /*
   * Scope to a OneUptime entity by its stable entityKeys (membership).
   * Compiles to `hasAny(entityKeys, [...])` server-side — the entity
   * model's cross-cutting read (e.g. all spans touching a k8s pod), even
   * for service-owned spans.
   */
  entityKeysFilter?: Array<string> | undefined;
  /*
   * How the locked chip names each `entityKeysFilter` key: "Kubernetes Pod:
   * checkout-7d9f" on an Inventory item's Traces tab rather than the hash the
   * filter matches on. Display only. A key without an entry still gets its
   * chip, reading "Resource: <key>": a list narrowed behind an empty chip bar
   * looks like every span in the project.
   */
  entityKeyDisplays?: LockedEntityKeyDisplayMap | undefined;
  /*
   * Entity scope with attribute fallback: compiles server-side to
   * `hasAny(entityKeys, [...]) OR attributes[attributeKey] = attributeValue`
   * so pre-entityKeys rows (no backfill) still match. Placed on the query
   * record verbatim under the key "entityScope"; the Host / Docker / K8s
   * pages compute it via keyFor* helpers from Common/Utils/Telemetry/EntityKey.
   */
  entityScope?:
    | {
        entityKeys: Array<string>;
        attributeKey: string;
        attributeValue: string;
      }
    | undefined;
  /*
   * Controlled shared window (the entity telemetry hub). When set, the
   * viewer seeds from it and adopts every value change; the host is expected
   * to hand back whatever `onTimeRangeChange` lifted, so an echo of the
   * viewer's own change compares equal and is a no-op.
   */
  timeRangeOverride?: RangeStartAndEndDateTime | undefined;
  /*
   * Fired only for user-initiated window changes inside this viewer (the
   * toolbar picker and histogram drag-zoom) — never when adopting
   * `timeRangeOverride` — so a controlling host can follow without loops.
   */
  onTimeRangeChange?:
    | ((timeRange: RangeStartAndEndDateTime) => void)
    | undefined;
  /*
   * Embedded contexts (the entity telemetry hub) own the page URL: when
   * true, the viewer neither seeds from nor mirrors state to the query
   * string — the same reason the logs viewer's syncUrlState defaults off
   * for incident embeds. Standalone explorer pages leave this unset.
   */
  disableUrlSync?: boolean | undefined;
  /*
   * A STORED span query to host — the slice a trace monitor evaluated, kept
   * on the incident / alert row. This is the traces counterpart of the logs
   * viewer's `logQuery`: the query's filters become a read-only scope on the
   * list, the histogram and the facets alike (one reading, in
   * buildSpanQueryScope, so the chart cannot count rows the list excludes),
   * and its `startTime` window is adopted as a pinned CUSTOM range so the
   * view describes the moment the monitor fired rather than the past hour.
   *
   * A query with a window makes the host the owner of the view: the URL is
   * not read, and the project's default saved view does not auto-apply over
   * the pin.
   */
  spanQuery?: Query<Span> | undefined;
  /*
   * Initial page size. Embedded snapshot cards pass a small number (the logs
   * embed uses 10) so the block does not run the length of the page; the
   * user can still change it in the pagination footer.
   */
  limit?: number | undefined;
  /** Empty-state copy, so an embed can name the window it searched. */
  emptyMessage?: string | undefined;
  /*
   * The Traces page's explorer: an empty list that no filter or search
   * narrows offers the setup guide and a longer range instead of "try
   * adjusting filters" (Telemetry/TelemetryFirstSteps). Embeds leave it
   * unset and keep their emptyMessage.
   */
  offersSetupWhenEmpty?: boolean | undefined;
  /*
   * Offer "Create monitor" in the toolbar: a Traces monitor watching what
   * the view shows (TelemetryMonitorLink). The Traces page turns it on.
   */
  offersCreateMonitor?: boolean | undefined;
  /*
   * Only the spans one exception group's occurrences were raised in — the
   * exception detail page's span list. Applied to the list, the histogram and
   * the facets alike, and shown as a locked "Exception" chip labelled with
   * `exceptionScopeLabel`.
   */
  exceptionScope?: ExceptionSpanScope | undefined;
  exceptionScopeLabel?: string | undefined;
  /*
   * Which spans the list opens on when neither the URL nor a saved view says
   * - and what clearing the Span Type choice returns to. Entry spans unless
   * set: the spans where requests and messages enter a service. A page whose
   * scope is the CALLS to something (a database's or a queue's spans are
   * client and producer spans) sets All spans, or it would open empty. A
   * host-owned view (a pinned snapshot, an exception's spans) shows every
   * span it matched, whatever this says.
   */
  defaultSpanType?: TraceSpanType | undefined;
}

const TracesViewer: FunctionComponent<Props> = (props: Props): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * The host's scope, by value (issue #4709). Pages hand it over as new
   * objects on every render - an ObjectID read from the URL in the render,
   * `attributeFilters={{...}}`, the stored query an incident page re-reads
   * on every background refresh - and the span list, the chart and the
   * facets are all built from it, so each such render read them all again.
   * The memos below that build those reads are keyed on these values, not
   * on the objects.
   */
  const spanQueryKey: string = getStableValueKey(props.spanQuery);
  const hostScopeKey: string = getStableValueKey({
    primaryEntityId: props.primaryEntityId?.toString() || null,
    attributeFilters: props.attributeFilters || null,
    entityKeysFilter: props.entityKeysFilter || null,
    entityScope: props.entityScope || null,
    exceptionScope: props.exceptionScope || null,
  });

  /*
   * The host's stored span query, read once into every vocabulary the viewer
   * speaks. See Utils/SpanQueryScope — the single reading is what keeps the
   * list, the histogram and the facet counts describing the same rows. Its
   * chips are worded in the reader's language; the translator is made anew
   * on every render (useTranslator), so its language is what is watched.
   */
  const spanScope: SpanQueryScope = useMemo(() => {
    return buildSpanQueryScope(props.spanQuery, translator);
  }, [spanQueryKey, translator.language]);

  /*
   * The window the monitor evaluated over, as a picker value. Always CUSTOM
   * (see TelemetryQueryTimeRange): the window is an absolute instant in the
   * past and must never re-anchor to "now" the way a relative range does —
   * the failure that renders the last hour of unrelated spans under an
   * incident's heading.
   */
  const pinnedTimeRange: RangeStartAndEndDateTime | null = useMemo(() => {
    return TelemetryQueryTimeRange.toRangeStartAndEndDateTime(spanScope.window);
  }, [spanScope.window]);

  /*
   * Whether the HOST, not the URL, owns what this view shows. A pinned
   * window, a controlled window or an explicit opt-out all mean the same
   * thing: do not seed from the query string, and do not let a default saved
   * view apply itself over the host's scope a tick after mount. The logs
   * viewer makes the identical guarantee for its incident embeds.
   */
  const hostOwnsView: boolean = Boolean(
    props.disableUrlSync || props.spanQuery || props.timeRangeOverride,
  );

  /*
   * What the Span Type choice starts on and goes back to when cleared. A
   * host-owned view is a snapshot of what something matched - a monitor's
   * spans, an exception's - so it shows every span; anything else lists
   * entry spans unless its page says otherwise (see defaultSpanType).
   */
  const defaultSpanType: TraceSpanType = hostOwnsView
    ? TraceSpanType.All
    : props.defaultSpanType || DEFAULT_TRACE_SPAN_TYPE;

  /*
   * Parse all filter state from the URL once on first mount. The trace span
   * panel's "find traces" action lands here with `?search=...` so users arrive with
   * the filter applied; refresh and back-from-trace-detail also rely on
   * this so the view restores rather than resetting to defaults.
   *
   * A useState initializer (not a memo) because it is a seed: it must never
   * recompute. Embedded hosts (disableUrlSync) skip the URL entirely — the
   * host page's query params are not this viewer's state.
   */
  const [initialUrlState] = useState<InitialUrlState>((): InitialUrlState => {
    if (hostOwnsView) {
      return {
        search: "",
        filters: [],
        timeRange: pinnedTimeRange ||
          props.timeRangeOverride || {
            range: TimeRange.PAST_ONE_HOUR,
          },
        page: 1,
        pageSize: props.limit || DEFAULT_PAGE_SIZE,
        sortField: DEFAULT_TRACE_SORT_FIELD,
        sortOrder: DEFAULT_TRACE_SORT_ORDER,
        viewMode: "spans",
        // Host scope may pin it; a snapshot otherwise shows every span it matched.
        spanType: spanScope.rootOnly ? TraceSpanType.Root : defaultSpanType,
        savedViewId: null,
        hasRange: Boolean(pinnedTimeRange || props.timeRangeOverride),
      };
    }
    return readInitialUrlState(defaultSpanType);
  });

  /*
   * The saved view currently selected in the control below, mirrored up here
   * so it can travel in the URL alongside the filters it produced.
   */
  const [selectedSavedViewId, setSelectedSavedViewId] = useState<string | null>(
    initialUrlState.savedViewId,
  );

  /*
   * The scope this link carried, for layering over a saved view it also
   * named — the trip back from the Insights tab, which says "this view, but
   * with the window and filters I ended up on". Undefined when the link
   * named no scope, so a project default applies exactly as saved.
   */
  const initialStateOverrides: Partial<TelemetrySavedViewState> | undefined =
    useMemo(() => {
      return buildUrlScopeOverrides({
        search: initialUrlState.search,
        filters: initialUrlState.filters.map(
          (filter: ActiveFilter): [string, string] => {
            return [filter.facetKey, filter.value];
          },
        ),
        /*
         * Only when the link actually named a range. `initialUrlState
         * .timeRange` has already fallen back to the explorer default by
         * this point, and overriding a named view's own window with that
         * default would be the opposite of carrying the user's window.
         */
        timeRange: initialUrlState.hasRange
          ? serializeSavedViewTimeRange(initialUrlState.timeRange)
          : undefined,
      });
    }, [initialUrlState]);

  const [spans, setSpans] = useState<Array<Span>>([]);
  // Under the Traces page's explanation: data drawn means it gives way.
  useReportTelemetryDataShown(spans.length > 0);
  /*
   * The list endpoint's `count` — a lower bound, not a total: it skips
   * COUNT(*) and answers `skip + rows + 1` when more rows follow. The total
   * is `resultTotal` below; this only seeds the footer while that is out.
   */
  const [totalCount, setTotalCount] = useState<number>(0);
  /*
   * The newest page the list committed and the query it was fetched with,
   * which is what lets the result total trust it (see useResultTotal).
   */
  const [listAnswer, setListAnswer] = useState<ResultTotalListAnswer<
    Query<Span>
  > | null>(null);
  // Bumped by Refresh, so the total is counted again with the list.
  const [resultTotalRefreshKey, setResultTotalRefreshKey] = useState<number>(0);
  const [page, setPage] = useState<number>(initialUrlState.page);
  const [pageSize, setPageSize] = useState<number>(initialUrlState.pageSize);
  const [sortField, setSortField] = useState<TraceSortField>(
    initialUrlState.sortField,
  );
  const [sortOrder, setSortOrder] = useState<SortOrder>(
    initialUrlState.sortOrder,
  );
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  /*
   * Why the span list did not load (issue #4707): a search that took too
   * long says so, where the rows go, with the filters left to narrow it.
   */
  const [listError, setListError] = useState<TelemetryLoadError | undefined>(
    undefined,
  );

  /*
   * The services the page names - its spans' and its Service facet's - read
   * by their ids as they land (TelemetryServicesOnPage). The page read the
   * project's first 10,000 services by name instead, and its first 10,000
   * hosts, Docker and Podman hosts and Kubernetes clusters: a span whose
   * service sorted past them read "unknown service" (#10921). Hosts and
   * clusters are named by their facets' server-side names and the entity
   * resolver.
   */
  const servicesOnPage: TelemetryServicesOnPage = useTelemetryServicesOnPage();
  /*
   * The spans whose services have been read (or failed to be). Span rows
   * only ask the entity-name lookup about ids no service answers to, and
   * before the read settles every id looks unnamed.
   */
  const [spansWithServicesRead, setSpansWithServicesRead] =
    useState<Array<Span> | null>(null);

  /*
   * A pinned snapshot window outranks a controlled one and the URL: it
   * describes the moment being investigated, not a window the user or a
   * sibling view is steering.
   */
  const [timeRange, setTimeRange] = useState<RangeStartAndEndDateTime>(
    pinnedTimeRange || props.timeRangeOverride || initialUrlState.timeRange,
  );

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
   * Adopt a controlled window change from the host. Value-gated: the echo of
   * a window this viewer just lifted through onTimeRangeChange compares
   * equal and is skipped, which is what breaks the feedback loop.
   */
  useEffect(() => {
    /*
     * A pin describes the moment being investigated; a controlled window is a
     * sibling view steering. The pin wins, or a host that passes both would
     * have the snapshot yanked off the event on mount while its window badge
     * kept claiming the original.
     */
    if (pinnedTimeRange) {
      return;
    }

    if (
      !shouldAdoptTimeRangeOverride(
        props.timeRangeOverride,
        timeRangeRef.current,
      )
    ) {
      return;
    }
    setTimeRange(props.timeRangeOverride!);
    setPage(1);
  }, [props.timeRangeOverride, pinnedTimeRange]);

  /*
   * A new pinned window is the host describing a different moment - the
   * investigation drawer zooming its window (issue #4105), an incident page
   * re-reading its snapshot - so follow it, the way the logs viewer does.
   * Only a pin that differs by value from the one it replaces counts: a host
   * rebuilding an equal query neither refetches nor undoes a zoom the reader
   * made inside this view.
   */
  const lastPinnedTimeRangeRef: React.MutableRefObject<RangeStartAndEndDateTime | null> =
    useRef<RangeStartAndEndDateTime | null>(pinnedTimeRange);

  useEffect(() => {
    const previousPin: RangeStartAndEndDateTime | null =
      lastPinnedTimeRangeRef.current;
    lastPinnedTimeRangeRef.current = pinnedTimeRange;

    if (
      !pinnedTimeRange ||
      TelemetryQueryTimeRange.isSameRange(pinnedTimeRange, previousPin)
    ) {
      return;
    }

    setTimeRange(pinnedTimeRange);
    setPage(1);
  }, [pinnedTimeRange]);

  const [searchValue, setSearchValue] = useState<string>(
    initialUrlState.search,
  );
  const [submittedSearch, setSubmittedSearch] = useState<string>(
    initialUrlState.search,
  );

  const [activeFilters, setActiveFilters] = useState<Array<ActiveFilter>>(
    initialUrlState.filters,
  );

  // "spans" = list + histogram + facets; "analytics" = split-by-dimension view.
  const [viewMode, setViewMode] = useState<"spans" | "analytics">(
    initialUrlState.viewMode,
  );

  /*
   * Which spans the list shows (the Span Type facet): Entry spans by default
   * - a root span, or a SERVER or CONSUMER span, so a service behind a
   * gateway or a queue still lists the requests it served - Root spans for
   * one row per trace, or All spans for every database call and internal
   * step as well.
   */
  const [spanType, setSpanType] = useState<TraceSpanType>(
    initialUrlState.spanType,
  );

  /*
   * Metric for the explorer's over-time chart: span counts (stacked by
   * status, projection-backed) or a latency aggregate over the same filters.
   */
  const [chartMetric, setChartMetric] = useState<string>("count");
  // What the histogram plots, in the reader's language.
  const chartMetricOptions: Array<DropdownOption> = CHART_METRIC_OPTIONS.map(
    (option: { value: string; label: string }): DropdownOption => {
      return getTranslatedDropdownOption(
        option.value,
        translator.translateText(option.label) || option.label,
      );
    },
  );

  // Bumped by the toolbar Refresh button so the analytics view refetches.
  const [analyticsRefreshTick, setAnalyticsRefreshTick] = useState<number>(0);

  /*
   * The search bar's X button (and full backspace) only updates `searchValue`
   * — it doesn't call `onSubmit`. Without this effect, `submittedSearch`
   * stays at the old value, results stay filtered, and the URL keeps the
   * stale `?search=...`. Treat an emptied input as an implicit submit so the
   * displayed input and the applied filter never disagree.
   */
  useEffect(() => {
    if (searchValue === "" && submittedSearch !== "") {
      setSubmittedSearch("");
      setPage(1);
    }
  }, [searchValue, submittedSearch]);

  const [histogramBuckets, setHistogramBuckets] = useState<
    Array<HistogramBucket>
  >([]);
  /*
   * Width of one bar in `histogramBuckets`, set together with them. It is
   * what lets a click on a bar open that bar's spans.
   */
  const [histogramBucketIntervalMs, setHistogramBucketIntervalMs] = useState<
    number | undefined
  >(undefined);
  // The zone its day bars were cut in, set with them (#7923).
  const [histogramBucketTimezone, setHistogramBucketTimezone] = useState<
    Timezone | undefined
  >(undefined);
  const [histogramLoading, setHistogramLoading] = useState<boolean>(false);
  // Why the chart did not load; it says so in its own card.
  const [histogramError, setHistogramError] = useState<
    TelemetryLoadError | undefined
  >(undefined);
  const [facetData, setFacetData] = useState<FacetData>({});
  const [facetLoading, setFacetLoading] = useState<boolean>(false);
  /*
   * Facets the server could not count in time, and why the facets did not
   * load at all: the sidebar says so instead of "No values" or zeros.
   */
  const [timedOutFacets, setTimedOutFacets] = useState<Array<string>>([]);
  const [failedFacets, setFailedFacets] = useState<Record<string, string>>({});
  const [sampledFacets, setSampledFacets] = useState<Record<string, number>>(
    {},
  );
  const [facetError, setFacetError] = useState<TelemetryLoadError | undefined>(
    undefined,
  );
  /*
   * Per-facet search text for resource facets (primaryEntityId / hostId / etc.).
   * When the user types into a facet's search box, this updates and triggers
   * the facets fetch, which forwards the text to /telemetry/traces/facets so
   * the backend can scan the full Postgres source-of-truth, not just the
   * loaded subset.
   */
  const [facetSearchText, setFacetSearchText] = useState<
    Record<string, string>
  >({});

  const [isLive, setIsLive] = useState<boolean>(false);
  const [isScrollAutoPaused, setIsScrollAutoPaused] = useState<boolean>(false);
  const [liveResumeOverride, setLiveResumeOverride] = useState<boolean>(false);
  const [lastLiveUpdatedAt, setLastLiveUpdatedAt] = useState<Date | null>(null);

  // spanId of the row whose inline detail panel is open (null = all collapsed).
  const [expandedSpanId, setExpandedSpanId] = useState<string | null>(null);
  const [pinnedExpandedSpan, setPinnedExpandedSpan] = useState<Span | null>(
    null,
  );

  const isInspectingSpan: boolean = expandedSpanId !== null;
  const isLiveAutoPaused: boolean =
    isLive && !liveResumeOverride && (isInspectingSpan || isScrollAutoPaused);

  useEffect(() => {
    if (!isInspectingSpan && !isScrollAutoPaused && liveResumeOverride) {
      setLiveResumeOverride(false);
    }
  }, [isInspectingSpan, isScrollAutoPaused, liveResumeOverride]);

  /*
   * Keep the pinned expanded span synced when it is still in the visible list,
   * and keep it mounted if a live refresh pushes the row off page 1 so the
   * details panel never slams shut mid-read.
   */
  useEffect(() => {
    if (!expandedSpanId) {
      setPinnedExpandedSpan(null);
      return;
    }
    const matchingSpan: Span | undefined = spans.find((span: Span): boolean => {
      return (span.spanId?.toString() || "") === expandedSpanId;
    });
    if (matchingSpan) {
      setPinnedExpandedSpan(matchingSpan);
    }
  }, [spans, expandedSpanId]);

  // Telemetry attribute state for attribute-based search
  const [telemetryAttributes, setTelemetryAttributes] = useState<Array<string>>(
    [],
  );
  const [attributesLoading, setAttributesLoading] = useState<boolean>(false);
  // The key list could not load: the `@key:` value picker then asks for any key.
  const [attributesFailed, setAttributesFailed] = useState<boolean>(false);

  // The ids of the services the spans and the Service facet name.
  const serviceIdsOnPage: Array<string> = useMemo(() => {
    return [
      ...spans.map((span: Span): string => {
        return span.primaryEntityId?.toString() || "";
      }),
      ...(facetData["primaryEntityId"] || []).map(
        (facet: FacetValue): string => {
          return facet.value;
        },
      ),
    ];
  }, [spans, facetData]);

  useEffect(() => {
    let isCurrent: boolean = true;

    void servicesOnPage.readServicesOf(serviceIdsOnPage).then(() => {
      if (isCurrent) {
        setSpansWithServicesRead(spans);
      }
    });

    return () => {
      isCurrent = false;
    };
  }, [serviceIdsOnPage]);

  // The services the page knows of, as they are read.
  const services: Array<Service> = useMemo(() => {
    const byId: Map<string, Service> = new Map<string, Service>();

    for (const id of serviceIdsOnPage) {
      const service: Service | undefined = servicesOnPage.knownServices.get(
        id.toLowerCase(),
      );

      if (service?.id) {
        byId.set(service.id.toString().toLowerCase(), service);
      }
    }

    return Array.from(byId.values());
  }, [serviceIdsOnPage, servicesOnPage.knownServices]);

  // Service lookup map
  const serviceById: Record<string, Service> = useMemo(() => {
    const map: Record<string, Service> = {};
    for (const service of services) {
      if (service.id) {
        map[service.id.toString()] = service;
      }
    }
    return map;
  }, [services]);

  const baseQuery: Query<Span> = useMemo(() => {
    // isEntrySpan, isRootSpan, or nothing for every span.
    const query: Query<Span> = {
      ...getTraceSpanTypeQuery(spanType),
    } as Query<Span>;

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    if (projectId) {
      query.projectId = projectId;
    }

    if (props.primaryEntityId) {
      query.primaryEntityId = props.primaryEntityId;
    }

    /*
     * The host's stored span scope, written BEFORE the user's filters so a
     * facet click or a typed token on the same column narrows within it
     * rather than being overwritten by it — the same precedence
     * `props.primaryEntityId` has always had. `attributes` rides
     * compileTraceAttributeFilters' `scope`, where the user's filters on the
     * same attribute join it. `entityKeys` is merged after the facets, with
     * the entityKeysFilter prop.
     */
    for (const [key, value] of Object.entries(spanScope.passthrough)) {
      (query as Record<string, unknown>)[key] = value;
    }

    if (spanScope.serviceIds.length > 0) {
      (query as Record<string, unknown>)["primaryEntityId"] =
        spanScope.serviceIds.length === 1
          ? spanScope.serviceIds[0]!
          : new Includes(spanScope.serviceIds);
    }

    if (spanScope.statusCodes.length > 0) {
      (query as Record<string, unknown>)["statusCode"] =
        spanScope.statusCodes.length === 1
          ? spanScope.statusCodes[0]!
          : new Includes(spanScope.statusCodes);
    }

    if (spanScope.spanKinds.length > 0) {
      (query as Record<string, unknown>)["kind"] =
        spanScope.spanKinds.length === 1
          ? spanScope.spanKinds[0]!
          : new Includes(spanScope.spanKinds);
    }

    if (spanScope.traceIds.length > 0) {
      (query as Record<string, unknown>)["traceId"] =
        spanScope.traceIds.length === 1
          ? spanScope.traceIds[0]!
          : new Includes(spanScope.traceIds);
    }

    if (spanScope.spanIds.length > 0) {
      (query as Record<string, unknown>)["spanId"] =
        spanScope.spanIds.length === 1
          ? spanScope.spanIds[0]!
          : new Includes(spanScope.spanIds);
    }

    if (spanScope.hasException !== null) {
      (query as Record<string, unknown>)["hasException"] =
        spanScope.hasException;
    }

    /*
     * A Traces monitor's "Takes at least (ms)" floor: the same comparison it
     * counted with, so the list holds only the slow spans behind the alert.
     * A typed `duration:` token below replaces it, as on every column.
     */
    if (spanScope.duration) {
      const scopedDuration: unknown = toTraceDurationQueryValue(
        spanScope.duration,
      );

      if (scopedDuration !== undefined) {
        (query as Record<string, unknown>)[DURATION_FACET_KEY] = scopedDuration;
      }
    }

    /*
     * A single stored name is a SUBSTRING match, exactly as a single chip
     * value is (TEXT_CHIP_FIELDS below) — a monitor stores `new Search(...)`,
     * and exact-matching a fragment against a full span name returns nothing.
     */
    if (spanScope.spanNameSearch) {
      (query as Record<string, unknown>)["name"] = new Search(
        spanScope.spanNameSearch,
      );
    } else if (spanScope.spanNames.length > 0) {
      (query as Record<string, unknown>)["name"] = new Includes(
        spanScope.spanNames,
      );
    }

    if (spanScope.statusMessageSearch) {
      (query as Record<string, unknown>)["statusMessage"] = new Search(
        spanScope.statusMessageSearch,
      );
    } else if (spanScope.statusMessages.length > 0) {
      (query as Record<string, unknown>)["statusMessage"] = new Includes(
        spanScope.statusMessages,
      );
    }

    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
    (query as Record<string, unknown>)["startTime"] = new InBetween<Date>(
      dateRange.startValue,
      dateRange.endValue,
    );

    // Apply active facet filters
    const facetGroups: Record<string, Array<string>> = {};
    const attributeChipValues: Record<string, Array<string>> = {};
    const attributeSearchChips: Record<string, string> = {};
    for (const filter of activeFilters) {
      // What a chip leaves out is compiled last (applyTraceExclusionsToQuery).
      if (isExcludeFacetKey(filter.facetKey)) {
        continue;
      }
      /*
       * Chips with the `attributes.` prefix are telemetry attribute filters
       * (a facet click, a span-panel "filter by", or a typed `@key:value`).
       * Their values are search-grammar tokens, so they are grouped per key
       * and compiled by the grammar — two chips on one key used to overwrite
       * each other, silently dropping a filter the user could see applied.
       * `attributeSearches.` chips are the pre-grammar contains variant that
       * only a saved view still produces.
       */
      if (filter.facetKey.startsWith(ATTRIBUTE_SEARCH_CHIP_PREFIX)) {
        const attrKey: string = filter.facetKey.substring(
          ATTRIBUTE_SEARCH_CHIP_PREFIX.length,
        );
        attributeSearchChips[attrKey] = filter.value;
        continue;
      }
      if (filter.facetKey.startsWith(ATTRIBUTE_CHIP_PREFIX)) {
        const attrKey: string = filter.facetKey.substring(
          ATTRIBUTE_CHIP_PREFIX.length,
        );
        addToOwnList(attributeChipValues, attrKey, filter.value);
        continue;
      }
      addToOwnList(facetGroups, filter.facetKey, filter.value);
    }

    /*
     * The Services facet reads out of `primaryEntityId` — that column holds
     * the Service id for OTLP telemetry.
     */
    const resourceIds: Set<string> = new Set<string>(
      collectServiceFacetSelections(Object.entries(facetGroups)),
    );
    if (resourceIds.size > 0) {
      (query as Record<string, unknown>)["primaryEntityId"] =
        resourceIds.size === 1
          ? Array.from(resourceIds)[0]!
          : new Includes(Array.from(resourceIds));
    }

    /*
     * Selections on the other resource facets (hosts, clusters, vCenters,
     * serverless functions, … — see ResourceFacetCatalog) do NOT read out
     * of `primaryEntityId`: a span that carries a `service.name` is
     * primary-keyed on its Service and only records the host / cluster in
     * `entityKeys`. They ride `resourceFilters` so the server can resolve
     * each id to the resource's entity key, one AND group per facet. See
     * ResourceEntityFilter.
     */
    const resourceFilters: ResourceEntityFacetSelections =
      collectResourceEntityFacetSelections(Object.entries(facetGroups));
    if (Object.keys(resourceFilters).length > 0) {
      (query as Record<string, unknown>)["resourceFilters"] = resourceFilters;
    }

    const parsed: ParsedTraceSearch = parseTraceSearch(submittedSearch);
    const fieldFilters: Record<string, Array<string>> = parsed.fieldFilters;
    const freeText: string = parsed.freeText;

    /*
     * Text columns need substring matching, not exact equality. The search
     * bar turns typed `name:GET` into a chip via `onFieldValueSelect`, and
     * span names are full strings like "GET api/..." — exact-match would
     * silently return zero rows.
     *
     * Search-bar tokens for these fields merge into the chip groups so chips
     * and `name:` / `statusMessage:` tokens share one rule: a single value
     * matches as a substring (Search → ILIKE), multiple values match exactly
     * (Includes). The aggregation payload applies the same single/multi
     * routing, keeping the histogram consistent with the list.
     */
    const TEXT_CHIP_FIELDS: Set<string> = new Set(["name", "statusMessage"]);
    /*
     * Merge typed search tokens for these fields into the chip groups so a
     * clicked facet value and a typed token for the same field resolve through
     * one path. Deduped so a chip plus an identical token stays single-valued
     * (preserving substring / boolean semantics) instead of flipping to a
     * multi-value exact match. hasException is included so its chip and any
     * `hasException:` token resolve together (both buckets → no filter), and
     * statusCode / kind so a sidebar click goes through the SAME value mapping
     * a typed `status:error` does — the facet's values arrive as the numeric
     * strings ClickHouse returns, and used to land on the column unmapped.
     */
    const MERGED_CHIP_FIELDS: Set<string> = new Set([
      ...TEXT_CHIP_FIELDS,
      "hasException",
      "statusCode",
      "kind",
    ]);
    for (const mergeKey of MERGED_CHIP_FIELDS) {
      const tokenValues: Array<string> | undefined = fieldFilters[mergeKey];
      if (tokenValues && tokenValues.length > 0) {
        facetGroups[mergeKey] = Array.from(
          new Set([...(facetGroups[mergeKey] || []), ...tokenValues]),
        );
      }
    }
    for (const key of Object.keys(facetGroups)) {
      // Already compiled above, into primaryEntityId or resourceFilters.
      if (isResourceFacetKey(key)) {
        continue;
      }
      const values: Array<string> = facetGroups[key]!;
      if (key === "hasException") {
        /*
         * Boolean column — a chip value "true"/"false" must compile to a
         * boolean, not a string, or ClickHouse can't compare it. Selecting
         * both buckets is equivalent to no filter.
         */
        const bools: Array<boolean> = Array.from(
          new Set(
            values.map((v: string): boolean => {
              return v.toLowerCase() === "true";
            }),
          ),
        );
        if (bools.length === 1) {
          (query as Record<string, unknown>)[key] = bools[0]!;
        }
        continue;
      }
      if (key === "statusCode") {
        const statusCode: number | Includes | undefined = toNumericQueryValue(
          values.map((value: string): number => {
            return toSpanStatusCode(value);
          }),
        );
        if (statusCode !== undefined) {
          (query as Record<string, unknown>)[key] = statusCode;
        }
        continue;
      }
      if (key === "kind") {
        const kinds: Array<string> = Array.from(
          new Set(
            values.map((value: string): string => {
              return toSpanKind(value);
            }),
          ),
        );
        (query as Record<string, unknown>)[key] =
          kinds.length === 1 ? kinds[0]! : new Includes(kinds);
        continue;
      }
      if (TEXT_CHIP_FIELDS.has(key) && values.length === 1) {
        (query as Record<string, unknown>)[key] = new Search(values[0]!);
        continue;
      }
      if (values.length === 1) {
        (query as Record<string, unknown>)[key] = values[0]!;
      } else {
        (query as Record<string, unknown>)[key] = new Includes(values);
      }
    }

    // Apply remaining search field filters
    for (const key of Object.keys(fieldFilters)) {
      // Already compiled above, through the chip groups.
      if (MERGED_CHIP_FIELDS.has(key)) {
        continue;
      }

      const values: Array<string> = fieldFilters[key]!;

      if (key === DURATION_FACET_KEY) {
        /*
         * The bounds are read by the shared parser the aggregation payload
         * uses, so `duration:>500` (or `>=500`) cannot mean one thing in the
         * list and another in the chart above it.
         */
        const durationValue: unknown = toTraceDurationQueryValue(
          toTraceDurationFilter(values[0]!),
        );
        if (durationValue !== undefined) {
          (query as Record<string, unknown>)[key] = durationValue;
        }
        continue;
      }

      if (values.length === 1) {
        (query as Record<string, unknown>)[key] = values[0]!;
        continue;
      }

      (query as Record<string, unknown>)[key] = new Includes(values);
    }

    /*
     * Bare free text matches span names as a substring — the aggregation
     * payload already sends it as nameSearchText, so the list must apply it
     * too or the chart filters tighter than the list. Query<Span> holds one
     * predicate per column, so an explicit name filter wins when both are
     * present (the chart then ANDs both and may be slightly narrower).
     */
    if (
      freeText &&
      freeText.length > 0 &&
      !(query as Record<string, unknown>)["name"]
    ) {
      (query as Record<string, unknown>)["name"] = new Search(freeText);
    }

    /*
     * The values the chips leave out ("Status is not Error"), once every
     * filter that keeps rows is on the query: a column kept exactly drops
     * them, a span name kept as a substring holds both. The aggregation
     * payload reads the same chips by the same rules
     * (applyTraceExclusionsToPayload).
     */
    const exclusions: TraceExclusions = readTraceExclusions({
      chips: activeFilters,
      attributeFacetKeys: ATTRIBUTE_FACET_KEYS,
    });
    applyTraceExclusionsToQuery(query as Record<string, unknown>, exclusions);

    /*
     * Attribute filters from every source — chips, the submitted search
     * string, the pre-grammar contains chips and the host page's read-only
     * resource scope — compiled ONCE for both transports. The histogram and
     * facet payload below reads the other half of the same result, which is
     * what stops the chart and the list disagreeing about a filter the user
     * can see applied.
     */
    const attributeFilters: TraceAttributeFilters =
      compileTraceAttributeFilters({
        chipValues: attributeChipValues,
        excludedChipValues: exclusions.attributeChipValues,
        parsed: parsed.attributeFilters,
        legacyContainsChips: attributeSearchChips,
        scope: { ...(props.attributeFilters || {}), ...spanScope.attributes },
        /*
         * Attribute filters the scope reader could not model ride the LIST
         * only: the analytics compiler understands more value shapes than the
         * aggregation payload does, and a narrower list with a hint beats a
         * list that quietly shows spans the monitor never matched. The
         * widening of the chart is reported through spanScope.notCarried.
         */
        listOnlyScope: spanScope.attributesPassthrough,
      });
    if (Object.keys(attributeFilters.queryAttributes).length > 0) {
      (query as Record<string, unknown>)["attributes"] =
        attributeFilters.queryAttributes;
    }

    const scopedEntityKeys: Array<string> = [
      ...(props.entityKeysFilter || []),
      ...spanScope.entityKeys,
    ];

    if (scopedEntityKeys.length > 0) {
      (query as Record<string, unknown>)["entityKeys"] = new Includes(
        Array.from(new Set(scopedEntityKeys)),
      );
    }

    // Contract C4: pass through verbatim; compiled by StatementGenerator.
    if (props.entityScope) {
      (query as Record<string, unknown>)["entityScope"] = props.entityScope;
    }

    // Compiled by StatementGenerator to a (traceId, spanId) GLOBAL IN subquery.
    if (props.exceptionScope) {
      (query as Record<string, unknown>)[EXCEPTION_SPAN_SCOPE_QUERY_KEY] =
        props.exceptionScope;
    }

    return query;
  }, [
    // The host's props by value, not by identity (see hostScopeKey).
    hostScopeKey,
    spanScope,
    timeRange,
    activeFilters,
    submittedSearch,
    spanType,
  ]);

  /*
   * The addresses the search also matched by the project's IP Address Hash
   * token (#10418): the texts the list's query compares on a span's name,
   * status message and attributes, asked about only when one holds an
   * address. The list says so above its results.
   */
  const hashedAddresses: Array<string> = useHashedAddressSearch({
    signal: HashedAddressSignal.Traces,
    texts: getHashedAddressSearchTexts(baseQuery, HashedAddressSignal.Traces),
  });

  const listSelect: Select<Span> = useMemo(() => {
    return {
      traceId: true,
      spanId: true,
      parentSpanId: true,
      name: true,
      primaryEntityId: true,
      startTime: true,
      endTime: true,
      durationUnixNano: true,
      statusCode: true,
      statusMessage: true,
      kind: true,
      // Lets a row and its panel name an Unset span with exceptions plainly.
      hasException: true,
    } as Select<Span>;
  }, []);

  /*
   * Mirror filter state to the URL so refresh and back-from-trace-detail
   * restore the view. Uses `replaceState` so individual filter tweaks don't
   * push history entries (you'd otherwise have to back-button through every
   * keystroke). Page/pageSize/range defaults are omitted to keep the URL
   * minimal — and `?search=` already handles the trace span panel's "find
   * traces" deep link.
   */
  useEffect(() => {
    /*
     * hostOwnsView, not disableUrlSync alone: a host that pins a query or a
     * window owns the address bar just as much as one that opted out by name,
     * and an embed writing `?search=…&range=…` onto an incident page is the
     * URL the user comes back to from Back.
     */
    if (hostOwnsView) {
      return;
    }
    const params: URLSearchParams = new URLSearchParams();
    if (submittedSearch) {
      params.set("search", submittedSearch);
    }
    if (activeFilters.length > 0) {
      const tuples: Array<[string, string]> = activeFilters.map(
        (f: ActiveFilter): [string, string] => {
          return [f.facetKey, f.value];
        },
      );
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
    if (pageSize !== DEFAULT_PAGE_SIZE) {
      params.set("pageSize", String(pageSize));
    }
    const sortParams: Dictionary<string | null> = buildTraceSortUrlParams({
      field: sortField,
      order: sortOrder,
    });
    for (const name of Object.keys(sortParams)) {
      const value: string | null = sortParams[name] ?? null;
      if (value) {
        params.set(name, value);
      }
    }
    if (viewMode === "analytics") {
      params.set("view", "analytics");
    }
    /*
     * The span type unless it is this view's default, so a plain link stays
     * plain; an old `rootOnly` is not written again (the writer removes it).
     */
    const spanTypeParams: Dictionary<string | null> =
      buildTraceSpanTypeUrlParams(spanType, defaultSpanType);
    for (const name of Object.keys(spanTypeParams)) {
      const value: string | null = spanTypeParams[name] ?? null;
      if (value) {
        params.set(name, value);
      }
    }
    if (selectedSavedViewId) {
      params.set("savedView", selectedSavedViewId);
    }

    writeTelemetryViewerUrlState(Object.fromEntries(params.entries()));
  }, [
    hostOwnsView,
    submittedSearch,
    activeFilters,
    timeRange,
    page,
    pageSize,
    sortField,
    sortOrder,
    viewMode,
    spanType,
    defaultSpanType,
    selectedSavedViewId,
  ]);

  // Load telemetry attributes for search suggestions
  useEffect(() => {
    const loadAttributes: () => Promise<void> = async () => {
      try {
        setAttributesLoading(true);
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/telemetry/traces/get-attributes",
            ),
            data: {},
            headers: {
              ...ModelAPI.getCommonHeaders(),
            },
          });
        if (response instanceof HTTPErrorResponse) {
          throw response;
        }
        setTelemetryAttributes(
          (response.data["attributes"] || []) as Array<string>,
        );
      } catch {
        // Non-critical: the bar still takes a typed key.
        setAttributesFailed(true);
      } finally {
        setAttributesLoading(false);
      }
    };
    void loadAttributes();
  }, []);

  /*
   * The values the search bar offers once `@key:` is typed: looked up after
   * the reader pauses, for a key the project's spans have, once per key and
   * time range, from the spans in the range on screen (issue #4708).
   */
  const attributeValues: AttributeValueSuggestionsState =
    useAttributeValueSuggestions({
      searchText: searchValue,
      attributeKeys: telemetryAttributes,
      isAttributeKeysLoading: attributesLoading,
      hasAttributeKeysFailed: attributesFailed,
      ignoreKey: (key: string): boolean => {
        return TRACE_KNOWN_FIELD_KEYS.has(key.toLowerCase());
      },
      scope: `traces|${ProjectUtil.getCurrentProjectId()?.toString() || ""}|${getTimeRangeScope(timeRange)}`,
      fetchValues: (attributeKey: string): Promise<Array<string>> => {
        return fetchAttributeValueSuggestions({
          signal: "traces",
          attributeKey: attributeKey,
          timeRange: timeRange,
        });
      },
    });

  /*
   * The newest span-list and histogram requests. A zoom, a reset, a new
   * pinned window or a new filter starts a request while an older one is
   * still out, and the older (usually wider, slower) answer used to land
   * last and paint the window the reader had just left under a picker that
   * named the new one. Only the newest request commits and clears the
   * loaders.
   */
  const spansRequestSeqRef: React.MutableRefObject<number> = useRef<number>(0);
  const spansInFlightRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const histogramRequestSeqRef: React.MutableRefObject<number> =
    useRef<number>(0);

  const histogramInFlightRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  // Fetch spans list
  const fetchSpans: (options?: {
    skipLoadingState?: boolean;
    refreshLiveWindow?: boolean;
  }) => Promise<void> = useCallback(
    async (
      options: {
        skipLoadingState?: boolean;
        refreshLiveWindow?: boolean;
      } = {},
    ) => {
      // Analytics mode hides the list — skip the fetch until switched back.
      if (viewMode === "analytics") {
        return;
      }
      const requestSeq: number = ++spansRequestSeqRef.current;
      const isSuperseded: () => boolean = (): boolean => {
        return requestSeq !== spansRequestSeqRef.current;
      };
      // The list is read again at another page: its loader stays up for it.
      let isReadElsewhere: boolean = false;
      spansInFlightRef.current = true;
      if (!options.skipLoadingState) {
        setIsLoading(true);
        setListError(undefined);
      }
      setError("");
      const skip: number = (page - 1) * pageSize;
      const effectiveQuery: Query<Span> =
        options.refreshLiveWindow && timeRange.range !== TimeRange.CUSTOM
          ? ((): Query<Span> => {
              const liveRange: InBetween<Date> =
                RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
              return {
                ...baseQuery,
                startTime: new InBetween<Date>(
                  liveRange.startValue,
                  liveRange.endValue,
                ),
              };
            })()
          : baseQuery;
      try {
        const result: ListResult<Span> = await AnalyticsModelAPI.getList<Span>({
          modelType: Span,
          query: effectiveQuery,
          limit: pageSize,
          skip: skip,
          select: listSelect,
          sort: toSpanApiSort({ field: sortField, order: sortOrder }),
          requestOptions: {},
        });
        if (isSuperseded()) {
          return;
        }
        // A page past the end is empty: the last one with rows is read instead.
        const pageToReadInstead: number | undefined =
          PaginationUtil.getPageBeforeEmptyPage({
            currentPageNumber: page,
            itemsOnPage: pageSize,
            itemsOnCurrentPage: result.data.length,
            totalItemsCount: result.count,
          });
        if (pageToReadInstead !== undefined) {
          isReadElsewhere = true;
          setPage(pageToReadInstead);
          return;
        }
        setSpans(result.data);
        setTotalCount(result.count);
        setListError(undefined);
        if (options.skipLoadingState) {
          setLastLiveUpdatedAt(new Date());
        }
        setListAnswer({
          query: effectiveQuery,
          page: {
            rowCount: result.data.length,
            skip: skip,
            hasMore: result.hasMore,
          },
        });
      } catch (err) {
        /*
         * A live poll that fails leaves what is on screen (the rows, or why
         * there are none) for the next poll to refresh, as the chart does. A
         * search that fails says why where its rows would be, and the rows
         * of the search before it are cleared, so they cannot pass for this
         * one's while it is tried again.
         */
        if (isSuperseded() || options.skipLoadingState) {
          return;
        }
        setSpans([]);
        setListError(TelemetryLoadErrorUtil.fromError(err));
      } finally {
        /*
         * The newest request clears the loader whatever started it: the one
         * it replaced may have been the one that put the loader up.
         */
        if (!isSuperseded() && !isReadElsewhere) {
          spansInFlightRef.current = false;
          setIsLoading(false);
        }
      }
    },
    [
      baseQuery,
      page,
      pageSize,
      sortField,
      sortOrder,
      listSelect,
      viewMode,
      timeRange,
    ],
  );

  /*
   * How many spans the list's query matches (issue #4202). Counted with the
   * list's own query, so it is the number of rows the list pages through.
   * When the query touches only proj_hist_by_minute_v2 columns (the default
   * explorer load, span type, service, status, hasException), omit
   * `{ exact: true }` so SpanService.tryBuildProjectionCountStatement serves
   * an instant projection count instead of a full raw-table scan (#11743).
   * Filtered queries touching non-projection columns still request an exact
   * count so timeouts surface clearly. A page with nothing after it already
   * proves the total, so a narrow search costs no count at all.
   */
  const resultTotal: ResultTotal = useResultTotal<Query<Span>>({
    query: baseQuery,
    listAnswer: listAnswer,
    countRows: (query: Query<Span>): Promise<number> => {
      if (isProjectionEligibleSpanCountQuery(query)) {
        return AnalyticsModelAPI.count<Span>(Span, query);
      }
      return AnalyticsModelAPI.count<Span>(Span, query, undefined, {
        exact: true,
      });
    },
    // Analytics mode hides the list, and so the total.
    isEnabled: viewMode !== "analytics",
    refreshKey: resultTotalRefreshKey,
  });

  /*
   * Build the aggregation request payload - shared by histogram and facets.
   * `omitFacetKey` leaves the reader's own selection in one facet out (its
   * chips and its typed tokens, never the page's scope): what that facet is
   * counted over once a value is chosen in it (FacetCountPlan).
   */
  const buildAggregationRequest: (omitFacetKey: string | null) => JSONObject =
    useCallback(
      (omitFacetKey: string | null): JSONObject => {
        const dateRange: InBetween<Date> =
          RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

        const payload: JSONObject = {
          startTime: dateRange.startValue.toISOString(),
          endTime: dateRange.endValue.toISOString(),
          // The same spans the list shows: rootOnly / entryOnly.
          ...getTraceSpanTypeRequestFlags(spanType),
        };

        // Collect filter values from both active facet filters and parsed search
        const groups: Record<string, Array<string>> = {};
        const attributeChipValues: Record<string, Array<string>> = {};
        const attributeSearchChips: Record<string, string> = {};
        for (const filter of activeFilters) {
          // The counted facet's own chips are left out.
          if (
            omitFacetKey &&
            getTraceChipFacetKey(filter.facetKey, ATTRIBUTE_FACET_KEYS) ===
              omitFacetKey
          ) {
            continue;
          }
          // What a chip leaves out is read below (readTraceExclusions).
          if (isExcludeFacetKey(filter.facetKey)) {
            continue;
          }
          // `attributes.<key>` chips route into `payload.attributes`, not `groups`.
          if (filter.facetKey.startsWith(ATTRIBUTE_SEARCH_CHIP_PREFIX)) {
            const attrKey: string = filter.facetKey.substring(
              ATTRIBUTE_SEARCH_CHIP_PREFIX.length,
            );
            attributeSearchChips[attrKey] = filter.value;
            continue;
          }
          if (filter.facetKey.startsWith(ATTRIBUTE_CHIP_PREFIX)) {
            const attrKey: string = filter.facetKey.substring(
              ATTRIBUTE_CHIP_PREFIX.length,
            );
            addToOwnList(attributeChipValues, attrKey, filter.value);
            continue;
          }
          addToOwnList(groups, filter.facetKey, filter.value);
        }

        const parsed: ParsedTraceSearch = parseTraceSearch(submittedSearch);
        const fieldFilters: Record<string, Array<string>> = parsed.fieldFilters;
        const freeText: string = parsed.freeText;
        for (const key of Object.keys(fieldFilters)) {
          // And so are its typed tokens (`status:error` for the Status facet).
          if (omitFacetKey && isTraceFieldOfFacet(key, omitFacetKey)) {
            continue;
          }
          addToOwnList(groups, key, ...fieldFilters[key]!);
        }

        /*
         * The attribute half of the very same compilation the span list runs on
         * (see baseQuery): every operator the grammar can express reaches the
         * server in its `{_type, value}` wire shape, so the chart cannot read
         * `@k:a*` as an exact match on two characters while the list reads it as
         * a prefix. `attributeSearches` now carries only the pre-grammar chips a
         * saved view can still hold.
         */
        // What the chips leave out - all but the counted facet's own.
        const exclusions: TraceExclusions = readTraceExclusions({
          chips: activeFilters,
          attributeFacetKeys: ATTRIBUTE_FACET_KEYS,
          omitFacetKey: omitFacetKey,
        });

        const attributeFilters: TraceAttributeFilters =
          compileTraceAttributeFilters({
            chipValues: attributeChipValues,
            excludedChipValues: exclusions.attributeChipValues,
            parsed: omitFacetKey
              ? parsed.attributeFilters.filter(
                  (filter: { key: string }): boolean => {
                    return filter.key !== omitFacetKey;
                  },
                )
              : parsed.attributeFilters,
            legacyContainsChips: attributeSearchChips,
            scope: {
              ...(props.attributeFilters || {}),
              ...spanScope.attributes,
            },
          });
        if (Object.keys(attributeFilters.payloadAttributes).length > 0) {
          payload["attributes"] = attributeFilters.payloadAttributes;
        }
        if (Object.keys(attributeFilters.payloadAttributeSearches).length > 0) {
          payload["attributeSearches"] =
            attributeFilters.payloadAttributeSearches;
        }

        /*
         * Entity scope must constrain the histogram/facets too, not just the
         * span list — otherwise the counts above the list are project-wide.
         */
        const scopedEntityKeys: Array<string> = Array.from(
          new Set([...(props.entityKeysFilter || []), ...spanScope.entityKeys]),
        );

        if (scopedEntityKeys.length > 0) {
          payload["entityKeys"] = scopedEntityKeys;
        }

        /*
         * The host's stored span scope, seeded into the SAME groups the chips and
         * search tokens feed — and only where the user has not filtered that
         * column. That reproduces the list's precedence exactly: there the scope
         * is written first and an explicit selection overwrites it. Reading the
         * scope once, in buildSpanQueryScope, and rendering it into both
         * transports from that one reading is what stops the chart above the list
         * counting rows the list excludes.
         *
         * The `primaryEntityId` PROP goes through the same gate, last, so the
         * three-way precedence — user selection, then stored scope, then the host
         * page's own resource — is the one the list applies rather than a union
         * of all three.
         */
        const applyScopeGroup: (key: string, values: Array<string>) => void = (
          key: string,
          values: Array<string>,
        ): void => {
          if (values.length === 0) {
            return;
          }

          if (groups[key] && groups[key]!.length > 0) {
            return;
          }

          groups[key] = [...values];
        };

        applyScopeGroup("primaryEntityId", spanScope.serviceIds);
        applyScopeGroup(
          "statusCode",
          spanScope.statusCodes.map((statusCode: number): string => {
            return String(statusCode);
          }),
        );
        applyScopeGroup("kind", spanScope.spanKinds);
        applyScopeGroup("traceId", spanScope.traceIds);
        applyScopeGroup("spanId", spanScope.spanIds);
        applyScopeGroup(
          "name",
          spanScope.spanNameSearch
            ? [spanScope.spanNameSearch]
            : spanScope.spanNames,
        );
        applyScopeGroup(
          "statusMessage",
          spanScope.statusMessageSearch
            ? [spanScope.statusMessageSearch]
            : spanScope.statusMessages,
        );

        if (spanScope.hasException !== null) {
          applyScopeGroup("hasException", [String(spanScope.hasException)]);
        }

        if (props.primaryEntityId) {
          applyScopeGroup("primaryEntityId", [
            props.primaryEntityId.toString(),
          ]);
        }

        /*
         * Mirror the list query: the Services facet narrows `serviceIds`, while
         * every other resource facet's selections travel under
         * `resourceFilters` so the server matches them through the resource's
         * entity key instead of against a column that only holds Service ids.
         */
        const resourceIdSet: Set<string> = new Set<string>(
          collectServiceFacetSelections(Object.entries(groups)),
        );
        if (resourceIdSet.size > 0) {
          payload["serviceIds"] = Array.from(resourceIdSet);
        }

        const payloadResourceFilters: ResourceEntityFacetSelections =
          collectResourceEntityFacetSelections(Object.entries(groups));
        if (Object.keys(payloadResourceFilters).length > 0) {
          payload["resourceFilters"] = payloadResourceFilters;
        }

        if (groups["statusCode"] && groups["statusCode"].length > 0) {
          payload["statusCodes"] = groups["statusCode"].map(
            (value: string): number => {
              return toSpanStatusCode(value);
            },
          );
        }

        if (groups["kind"] && groups["kind"].length > 0) {
          // Map friendly kind names to backend enum values
          payload["spanKinds"] = groups["kind"].map((value: string): string => {
            return toSpanKind(value);
          });
        }

        /*
         * Mirror the list's name semantics: a single name value filters the list
         * as a substring (Search → ILIKE, see TEXT_CHIP_FIELDS in baseQuery), so
         * route it to spanNameSearches — exact-match spanNames would make the
         * chart disagree with the list for partial names like "ShipShipment".
         * Multiple name values filter the list exactly (Includes), which
         * spanNames preserves.
         */
        if (groups["name"] && groups["name"].length > 0) {
          /*
           * Dedupe so a chip plus an identical token stays a single substring
           * match (mirrors baseQuery) instead of flipping to a multi-value exact.
           */
          const names: Array<string> = Array.from(new Set(groups["name"]));
          if (names.length === 1) {
            payload["spanNameSearches"] = names;
          } else {
            payload["spanNames"] = names;
          }
        }

        if (groups["traceId"] && groups["traceId"].length > 0) {
          payload["traceIds"] = groups["traceId"];
        }

        if (groups["spanId"] && groups["spanId"].length > 0) {
          payload["spanIds"] = groups["spanId"];
        }

        if (groups["hasException"] && groups["hasException"].length > 0) {
          /*
           * Mirror baseQuery: a single distinct boolean filters; both buckets
           * selected means no filter, so the chart never disagrees with the list.
           */
          const bools: Array<boolean> = Array.from(
            new Set(
              groups["hasException"].map((v: string): boolean => {
                return v.toLowerCase() === "true";
              }),
            ),
          );
          if (bools.length === 1) {
            payload["hasException"] = bools[0];
          }
        }

        /*
         * Same single/multi routing as `name`: one value matches as a substring
         * (mirrors the list's Search), several match exactly (mirrors Includes).
         */
        if (groups["statusMessage"] && groups["statusMessage"].length > 0) {
          const statusMessages: Array<string> = Array.from(
            new Set(groups["statusMessage"]),
          );
          if (statusMessages.length === 1) {
            payload["statusMessageSearchText"] = statusMessages[0];
          } else {
            payload["statusMessages"] = statusMessages;
          }
        }

        /*
         * Read by the same parser baseQuery uses — one reading, two
         * renderings — and with its precedence: a typed `duration:` token
         * replaces the stored scope's floor, which applies otherwise.
         */
        const typedDuration: TraceDurationFilter | null =
          groups[DURATION_FACET_KEY] && groups[DURATION_FACET_KEY].length > 0
            ? toTraceDurationFilter(groups[DURATION_FACET_KEY][0]!)
            : null;
        const duration: TraceDurationFilter | null = hasTraceDurationFilter(
          typedDuration,
        )
          ? typedDuration
          : spanScope.duration;
        if (duration) {
          applyTraceDurationToPayload(payload, duration);
        }

        /*
         * Bare free text matches span names as a substring — but ONLY when
         * nothing else has claimed the name column, which is exactly the rule the
         * list applies (`Query<Span>` holds one predicate per column, so an
         * explicit name filter wins there). Sending it unconditionally used to
         * make the chart narrower than the list; with a stored scope pinning
         * `name` that stopped being an edge case, so the two now agree.
         */
        if (
          freeText &&
          freeText.length > 0 &&
          !(groups["name"] && groups["name"].length > 0)
        ) {
          payload["nameSearchText"] = freeText;
        }

        // The same spans the list is scoped to, so the chart and facets agree.
        if (props.exceptionScope) {
          payload[EXCEPTION_SPAN_SCOPE_QUERY_KEY] =
            props.exceptionScope as unknown as JSONObject;
        }

        /*
         * Last, so a value left out yields to a column the request already
         * keeps - the same rule the list query applies.
         */
        applyTraceExclusionsToPayload(payload, exclusions);

        return payload;
      },
      [
        timeRange,
        activeFilters,
        submittedSearch,
        // The host's props by value, not by identity (see hostScopeKey).
        hostScopeKey,
        spanScope,
        spanType,
      ],
    );

  // Every filter: what the list, the chart and most facets are counted over.
  const aggregationRequest: JSONObject = useMemo(() => {
    return buildAggregationRequest(null);
  }, [buildAggregationRequest]);

  // Fetch histogram + facets from dedicated backend endpoints
  const fetchHistogramAndFacets: () => Promise<void> = useCallback(async () => {
    // Analytics mode renders its own chart/table — skip the spans fetches.
    if (viewMode === "analytics") {
      return;
    }

    const requestSeq: number = ++histogramRequestSeqRef.current;

    setHistogramLoading(true);
    setFacetLoading(true);

    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

    const bucketSizeInMinutes: number = computeBucketSizeInMinutes(
      dateRange.startValue,
      dateRange.endValue,
    );

    /*
     * Histogram and facets use the same window as the list so users see
     * filter values that actually match what they can see. Aggregation
     * queries are protected server-side by max_execution_time and the
     * ClickHouse client request_timeout cap (see TraceAggregationService
     * and ClickhouseConfig).
     *
     * Latency chart metrics (avg/p50/p95) ride the analytics endpoint with
     * the same filters; counts keep the projection-backed histogram.
     */
    const isLatencyChart: boolean = chartMetric !== "count";

    // A bar of a day starts at the reader's midnight (#7923).
    const histogramTimezone: Timezone | undefined =
      getHistogramRequestTimezone();

    const histogramPayload: JSONObject = isLatencyChart
      ? {
          ...aggregationRequest,
          bucketSizeInMinutes,
          ...(histogramTimezone ? { timezone: histogramTimezone } : {}),
          chartType: "timeseries",
          metric: chartMetric,
        }
      : {
          ...aggregationRequest,
          bucketSizeInMinutes,
          ...(histogramTimezone ? { timezone: histogramTimezone } : {}),
        };

    /*
     * Forward only non-empty per-facet search entries — saves bandwidth and
     * matches backend semantics where a missing key is the same as an empty
     * value (no filter).
     */
    const facetSearchTextActive: Record<string, string> = {};
    for (const [key, val] of Object.entries(facetSearchText)) {
      if (val && val.trim().length > 0) {
        facetSearchTextActive[key] = val.trim();
      }
    }

    /*
     * A facet the reader chose a value in is counted in a request of its
     * own, without its own selection, so the statuses, kinds or services
     * beside the checked one stay listed with their counts and a second can
     * be checked (FacetCountPlan). The rest are counted together, as always.
     */
    const facetParts: Array<FacetCountRequestPart> = planFacetCountRequests({
      facetKeys: [
        "primaryEntityId",
        /*
         * Every resource type in the catalog. The server answers each with
         * the project's full list from Postgres, so a type the project has
         * none of comes back empty and the sidebar folds it away.
         */
        ...RESOURCE_FACET_CATALOG_KEYS,
        "statusCode",
        "kind",
        /*
         * Back the "Span Type" facet: exact entry-span and root-span counts,
         * both over every span (the span type chosen is ignored).
         */
        "isEntrySpan",
        "isRootSpan",
        // Backs the "Has Exception" facet (exact exception-span counts).
        "hasException",
        // Backs the "Span Name" facet (top operation names, sampled).
        "name",
        ...Array.from(ATTRIBUTE_FACET_KEYS),
      ],
      selectedFacetKeys: getTraceChosenFacetKeys(
        activeFilters,
        ATTRIBUTE_FACET_KEYS,
      ),
    });

    const facetsPayloadOf: (part: FacetCountRequestPart) => JSONObject = (
      part: FacetCountRequestPart,
    ): JSONObject => {
      const facetsPayload: JSONObject = {
        ...(part.withoutSelectionOf
          ? buildAggregationRequest(part.withoutSelectionOf)
          : aggregationRequest),
        facetKeys: [...part.facetKeys],
      };

      if (Object.keys(facetSearchTextActive).length > 0) {
        facetsPayload["facetSearchText"] = facetSearchTextActive;
      }

      return facetsPayload;
    };

    const [histogramResult, facetsResult] = await Promise.allSettled([
      postApi(
        isLatencyChart
          ? "/telemetry/traces/analytics"
          : "/telemetry/traces/histogram",
        histogramPayload,
      ),
      askFacetCounts(
        facetParts,
        (part: FacetCountRequestPart): Promise<HTTPResponse<JSONObject>> => {
          return postApi("/telemetry/traces/facets", facetsPayloadOf(part));
        },
      ),
    ]);

    // A newer window or filter asked again meanwhile: its answer wins.
    if (requestSeq !== histogramRequestSeqRef.current) {
      return;
    }

    if (histogramResult.status === "fulfilled") {
      if (isLatencyChart) {
        // Analytics timeseries rows → single-series histogram buckets.
        const rows: Array<{ time: string; value: number }> = (histogramResult
          .value.data["data"] || []) as unknown as Array<{
          time: string;
          value: number;
        }>;
        setHistogramBuckets(
          rows.map((row: { time: string; value: number }): HistogramBucket => {
            return { time: row.time, series: "latency", count: row.value };
          }),
        );
      } else {
        const buckets: Array<HistogramBucket> = (histogramResult.value.data[
          "buckets"
        ] || []) as unknown as Array<HistogramBucket>;
        setHistogramBuckets(buckets);
      }
      // Both endpoints bucket by the size this request asked for.
      setHistogramBucketIntervalMs(bucketSizeInMinutes * 60 * 1000);
      setHistogramBucketTimezone(
        readHistogramBucketTimezone(
          histogramResult.value.data["bucketTimezone"],
        ),
      );
      setHistogramError(undefined);
    } else {
      setHistogramBuckets([]);
      setHistogramBucketIntervalMs(undefined);
      setHistogramBucketTimezone(undefined);
      setHistogramError(
        TelemetryLoadErrorUtil.fromError(histogramResult.reason),
      );
    }

    if (facetsResult.status === "fulfilled") {
      const answer: FacetCountAnswer = facetsResult.value;
      const facetsRaw: Record<string, Array<FacetValue>> = answer.facets;

      /*
       * statusCode values come back as numeric strings from ClickHouse — map
       * them to lowercase labels so TraceRow/facet config can render them.
       */
      const mappedFacets: FacetData = { ...facetsRaw };
      if (facetsRaw["statusCode"]) {
        mappedFacets["statusCode"] = facetsRaw["statusCode"].map(
          (f: FacetValue): FacetValue => {
            const n: number = Number(f.value);
            return { value: String(n), count: f.count };
          },
        );
      }

      /*
       * Span Type facet: the backend's entry and root buckets become its
       * three choices - Entry spans, Root spans and All spans - each with the
       * exact number of such spans in the window. Choosing one drives the
       * `spanType` state (see SPAN_TYPE_FACET_KEY handling).
       */
      mappedFacets[SPAN_TYPE_FACET_KEY] = buildTraceSpanTypeFacetValues({
        isEntrySpan: facetsRaw["isEntrySpan"],
        isRootSpan: facetsRaw["isRootSpan"],
      });
      delete mappedFacets["isEntrySpan"];
      delete mappedFacets["isRootSpan"];

      /*
       * Has Exception facet: keep just the "with exceptions" bucket as a single
       * "Has exception" choice. It is a normal filter chip (value "true"),
       * which baseQuery/aggregationRequest already compile to hasException.
       */
      const hasExceptionBucket: FacetValue | undefined = facetsRaw[
        "hasException"
      ]?.find((f: FacetValue): boolean => {
        return f.value === "true" || f.value === "1";
      });
      mappedFacets["hasException"] = [
        { value: "true", count: hasExceptionBucket?.count ?? 0 },
      ];
      setFacetData(mappedFacets);

      // The server names isEntrySpan / isRootSpan; the sidebar, Span Type.
      const inSidebar: (facetKey: string) => string = (
        facetKey: string,
      ): string => {
        return facetKey === "isRootSpan" || facetKey === "isEntrySpan"
          ? SPAN_TYPE_FACET_KEY
          : facetKey;
      };
      setTimedOutFacets(
        Array.from(new Set<string>(answer.timedOutFacets.map(inSidebar))),
      );
      setFailedFacets(
        Object.fromEntries(
          Object.entries(answer.failedFacets || {}).map(
            ([facetKey, reason]: [string, string]): [string, string] => {
              return [inSidebar(facetKey), reason];
            },
          ),
        ),
      );
      setSampledFacets(answer.sampledFacets || {});
      setFacetError(undefined);
    } else {
      /*
       * The Span Type choice still offers its three answers, uncounted: it
       * is how the list is scoped, and the reader must be able to change it
       * while the counts are failing.
       */
      setFacetData({
        [SPAN_TYPE_FACET_KEY]: buildTraceSpanTypeFacetValues({}),
      });
      setTimedOutFacets([SPAN_TYPE_FACET_KEY]);
      setFailedFacets({});
      setSampledFacets({});
      setFacetError(TelemetryLoadErrorUtil.fromError(facetsResult.reason));
    }

    setHistogramLoading(false);
    setFacetLoading(false);
  }, [
    aggregationRequest,
    buildAggregationRequest,
    activeFilters,
    timeRange,
    facetSearchText,
    chartMetric,
    viewMode,
  ]);

  // Silently refresh histogram during live polls without showing loading skeletons
  const refreshHistogramSilent: () => Promise<void> = useCallback(async () => {
    if (viewMode === "analytics" || histogramInFlightRef.current) {
      return;
    }

    const startingSeq: number = histogramRequestSeqRef.current;
    histogramInFlightRef.current = true;

    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
    const bucketSizeInMinutes: number = computeBucketSizeInMinutes(
      dateRange.startValue,
      dateRange.endValue,
    );
    const isLatencyChart: boolean = chartMetric !== "count";
    const histogramTimezone: Timezone | undefined =
      getHistogramRequestTimezone();

    const baseLivePayload: JSONObject = {
      ...aggregationRequest,
      ...(timeRange.range !== TimeRange.CUSTOM
        ? {
            startTime: dateRange.startValue.toISOString(),
            endTime: dateRange.endValue.toISOString(),
          }
        : {}),
      bucketSizeInMinutes,
      ...(histogramTimezone ? { timezone: histogramTimezone } : {}),
    };

    const histogramPayload: JSONObject = isLatencyChart
      ? {
          ...baseLivePayload,
          chartType: "timeseries",
          metric: chartMetric,
        }
      : baseLivePayload;

    try {
      const response: HTTPResponse<JSONObject> = await postApi(
        isLatencyChart
          ? "/telemetry/traces/analytics"
          : "/telemetry/traces/histogram",
        histogramPayload,
      );

      if (startingSeq !== histogramRequestSeqRef.current) {
        return;
      }

      if (isLatencyChart) {
        const rows: Array<{ time: string; value: number }> = (response.data[
          "data"
        ] || []) as unknown as Array<{
          time: string;
          value: number;
        }>;
        setHistogramBuckets(
          rows.map((row: { time: string; value: number }): HistogramBucket => {
            return { time: row.time, series: "latency", count: row.value };
          }),
        );
      } else {
        const buckets: Array<HistogramBucket> = (response.data["buckets"] ||
          []) as unknown as Array<HistogramBucket>;
        setHistogramBuckets(buckets);
      }
      setHistogramBucketIntervalMs(bucketSizeInMinutes * 60 * 1000);
      setHistogramBucketTimezone(
        readHistogramBucketTimezone(response.data["bucketTimezone"]),
      );
      setHistogramError(undefined);
    } catch {
      // Silent live refresh leaves existing histogram data intact on transient failure.
    } finally {
      histogramInFlightRef.current = false;
    }
  }, [aggregationRequest, chartMetric, timeRange, viewMode]);

  useEffect(() => {
    void fetchSpans();
  }, [fetchSpans]);

  useEffect(() => {
    void fetchHistogramAndFacets();
  }, [fetchHistogramAndFacets]);

  /*
   * Gate live polling on page 1, newest-first sort (`startTime: Descending`),
   * list view, and not auto-paused while inspecting or scrolled away —
   * matching LogsViewer.
   */
  const isNewestFirstSort: boolean = isDefaultTraceSort({
    field: sortField,
    order: sortOrder,
  });
  const isLivePollingEligible: boolean =
    isLive &&
    !isLiveAutoPaused &&
    page === 1 &&
    isNewestFirstSort &&
    viewMode !== "analytics";

  // Live polling (visibility-aware, jittered, overlap-guarded)
  useVisibilityAwareInterval(
    (): void | Promise<void> => {
      /*
       * A poll never replaces a request still out: it asks for the same
       * list, and replacing it would drop its answer - on a list slower
       * than the interval, every answer.
       */
      if (spansInFlightRef.current) {
        return undefined;
      }
      void refreshHistogramSilent();
      return fetchSpans({
        skipLoadingState: true,
        refreshLiveWindow: true,
      });
    },
    isLivePollingEligible ? LIVE_POLL_INTERVAL_MS : null,
  );

  const handleLiveToggle: (nextLive: boolean) => void = useCallback(
    (nextLive: boolean): void => {
      if (nextLive) {
        if (page !== 1) {
          setPage(1);
        }
        if (sortField !== DEFAULT_TRACE_SORT_FIELD) {
          setSortField(DEFAULT_TRACE_SORT_FIELD);
        }
        if (sortOrder !== DEFAULT_TRACE_SORT_ORDER) {
          setSortOrder(DEFAULT_TRACE_SORT_ORDER);
        }
        setLiveResumeOverride(false);
      } else {
        setIsScrollAutoPaused(false);
        setLiveResumeOverride(false);
      }
      setIsLive(nextLive);
    },
    [page, sortField, sortOrder],
  );

  const handleSortChange: (clickedField: TraceSortField) => void = useCallback(
    (clickedField: TraceSortField): void => {
      const nextSort: TraceSortState = getNextTraceSort(
        { field: sortField, order: sortOrder },
        clickedField,
      );
      setSortField(nextSort.field);
      setSortOrder(nextSort.order);
      setPage(1);
      if (!isDefaultTraceSort(nextSort)) {
        setIsLive(false);
      }
    },
    [sortField, sortOrder],
  );

  const handleLiveResume: () => void = useCallback((): void => {
    setIsScrollAutoPaused(false);
    setLiveResumeOverride(true);
  }, []);

  // Max duration in visible set — for duration bar scaling
  const maxDurationNano: number = useMemo(() => {
    let max: number = 0;
    for (const span of spans) {
      const d: number = Number(span.durationUnixNano || 0);
      if (d > max) {
        max = d;
      }
    }
    return max;
  }, [spans]);

  // Facet configs
  const facetConfigs: Array<FacetConfig> = useMemo(() => {
    const unknownName: string = translator.translateTerm(
      UNKNOWN_RESOURCE_LABEL,
    );
    const serviceNameMap: Record<string, string> = {};
    const serviceColorMap: Record<string, string> = {};
    for (const service of services) {
      if (service.id) {
        serviceNameMap[service.id.toString()] = service.name || unknownName;
        if (service.serviceColor) {
          serviceColorMap[service.id.toString()] =
            service.serviceColor.toString();
        }
      }
    }

    const statusLabelMap: Record<string, string> =
      getSpanStatusDisplayLabelMap(translator);
    const statusColorMap: Record<string, string> = getSpanStatusColorMap();

    return [
      // Never folded away while empty — only the resource type facets below are.
      {
        key: "primaryEntityId",
        title: "Service",
        icon: IconProp.SquareStack,
        valueDisplayMap: serviceNameMap,
        valueColorMap: serviceColorMap,
        priority: 1,
        serverSearchable: true,
      },
      /*
       * One facet per catalog resource type (Host … IoT Fleet), at 2.00 –
       * 2.11 so they stay grouped under Service and above Status. Each folds
       * away while empty. Each value is named by the server's facet
       * displayName, read from Postgres by its id.
       */
      ...buildResourceFacetConfigs({
        basePriority: 2,
      }),
      {
        key: "statusCode",
        title: "Status",
        valueDisplayMap: statusLabelMap,
        valueColorMap: statusColorMap,
        priority: 6,
      },
      /*
       * Span Type: a choice of one - Entry spans (the default), Root spans,
       * All spans - drawn as radio buttons, each with the exact count of
       * such spans in the window. What each is, in one sentence, is behind
       * the (i) beside the title and on each option's own hover, never a
       * paragraph above the options. Choosing one drives `spanType`, not a
       * chip.
       */
      {
        key: SPAN_TYPE_FACET_KEY,
        title: "Span Type",
        /*
         * Where the explorer first says "span": its title is the defined
         * term, so what a span is sits one hover or tap away (#9133).
         */
        titleGlossaryTerm: GlossaryTerm.Span,
        valueDisplayMap: Object.fromEntries(
          TRACE_SPAN_TYPE_OPTIONS.map(
            (option: TraceSpanTypeOption): [string, string] => {
              return [option.value, option.label];
            },
          ),
        ),
        valueDescriptionMap: getTraceSpanTypeDescriptions(),
        chosenValue: spanType,
        priority: 6.5,
      },
      /*
       * Has Exception: a single "Has exception" choice. Count is the exact
       * number of spans that recorded an exception (computed server-side, not
       * sampled, so rare exceptions are never under-reported).
       */
      {
        key: "hasException",
        title: "Has Exception",
        // A stored query can also ask for spans without one.
        valueDisplayMap: {
          true: translator.translateTerm("Has exception"),
          false: translator.translateTerm("No"),
        },
        valueColorMap: {
          true: getSpanStatusPresentation(SpanStatus.Error).color,
        },
        priority: 6.7,
      },
      {
        key: "kind",
        title: "Span Kind",
        valueDisplayMap: SpanUtil.getSpanKindNameMap(translator),
        priority: 7,
      },
      /*
       * Span Name: top operation names in the window (sampled, like other
       * non-projection facets). Selecting one filters the list to a substring
       * match on the span name, mirroring a typed `name:` search.
       */
      {
        key: "name",
        title: "Span Name",
        priority: 7.5,
      },
      /*
       * Attribute-backed instance facets (see ATTRIBUTE_FACET_KEYS) — a
       * first-class service-instance / host-name dimension even when no
       * infra Host entity is registered. Counts come from the recent-spans
       * sample, like other attribute facets.
       */
      {
        key: "resource.service.instance.id",
        title: "Service Instance",
        priority: 8,
      },
      {
        key: "resource.host.name",
        title: "Host Name",
        priority: 9,
      },
    ];
  }, [services, spanType, translator.language]);

  // Histogram series — status-stacked counts, or a single latency series.
  const histogramSeries: Array<HistogramSeriesOption> = useMemo(() => {
    if (chartMetric !== "count") {
      const label: string =
        translator.translateText(
          CHART_METRIC_OPTIONS.find((opt: { value: string }) => {
            return opt.value === chartMetric;
          })?.label,
        ) || chartMetric;
      return [{ key: "latency", label, color: "#6366f1" }];
    }
    return SPAN_STATUS_PRESENTATIONS.map(
      (presentation: SpanStatusPresentation): HistogramSeriesOption => {
        return {
          key: HISTOGRAM_SERIES_KEY[presentation.status],
          label: translator.translateTerm(presentation.displayLabel),
          color: presentation.color,
          description: translator.translateText(presentation.description),
        };
      },
    );
  }, [chartMetric, translator.language]);

  // Service id → name map for the analytics view's dimension display.
  const serviceNameMap: Record<string, string> = useMemo(() => {
    const map: Record<string, string> = {};
    for (const service of services) {
      if (service.id) {
        map[service.id.toString()] =
          service.name || translator.translateTerm(UNKNOWN_RESOURCE_LABEL);
      }
    }
    return map;
  }, [services, translator.language]);

  /*
   * Facet interaction: put a value in exactly one state, kept (a click, a
   * span panel's "Filter by", a picked `key:value`) or left out (a facet
   * row's minus: "Status is not Error"). A value in the other state moves;
   * asking for the state it is already in changes nothing. The sidebar takes
   * a checked or excluded value off through handleRemoveFilter.
   */
  const chooseFacetValue: (
    facetKey: string,
    value: string,
    state: FacetChoiceState,
  ) => void = useCallback(
    (facetKey: string, value: string, state: FacetChoiceState) => {
      /*
       * Span Type is a synthetic facet: choosing Entry, Root or All spans
       * sets spanType instead of adding a filter chip. It is a choice of
       * one, so nothing in it can be left out.
       */
      if (facetKey === SPAN_TYPE_FACET_KEY) {
        if (state === FacetValueState.Included) {
          setSpanType(parseTraceSpanType(value) || defaultSpanType);
          setPage(1);
        }
        return;
      }
      /*
       * Attribute-backed facets (Service Instance / Host Name) filter via
       * the attributes map — store their chips under the same
       * `attributes.<key>` scheme as typed `@key:value` filters so query
       * building has one path.
       */
      const config: FacetConfig | undefined = facetConfigs.find(
        (c: FacetConfig): boolean => {
          return c.key === facetKey;
        },
      );
      const isAttributeFacet: boolean = ATTRIBUTE_FACET_KEYS.has(facetKey);
      const chipKey: string = isAttributeFacet
        ? `${ATTRIBUTE_CHIP_PREFIX}${facetKey}`
        : facetKey;
      /*
       * A sidebar value comes from the DATA and may legitimately contain
       * `*`, `?` or a space — a URL route like `/api/*`, a container arg.
       * An attribute chip is re-parsed by the search grammar when the query
       * is built, so it has to be written back as a token that means exactly
       * this value; unescaped, clicking `/api/*` filtered for far more than
       * the row it came from. Callers that already hold a grammar token
       * (the span panel, the search bar) escape at their own call site.
       */
      const chipValue: string = isAttributeFacet
        ? buildSearchTokenValue(value)
        : value;
      // Attribute chips (`attributes.<key>`) display as just `<key>`.
      const displayKey: string =
        config?.title ||
        (chipKey.startsWith(ATTRIBUTE_CHIP_PREFIX)
          ? chipKey.substring(ATTRIBUTE_CHIP_PREFIX.length)
          : chipKey);
      /*
       * The server's resolved facet name is the fallback seed: the sidebar
       * showed it, and the facet list can drop the value once this very
       * filter narrows the window.
       */
      const displayValue: string =
        config?.valueDisplayMap?.[value] ||
        (chipKey.startsWith(ATTRIBUTE_CHIP_PREFIX)
          ? describeSearchValue(chipValue)
          : facetData[facetKey]?.find((facet: FacetValue): boolean => {
              return facet.value === value;
            })?.displayName || value);
      setActiveFilters((prev: Array<ActiveFilter>): Array<ActiveFilter> => {
        return chooseFacetValueInChips(
          prev,
          chipKey,
          chipValue,
          state,
          (key: string): ActiveFilter => {
            return {
              facetKey: key,
              value: chipValue,
              displayKey,
              displayValue,
            };
          },
        );
      });
      setPage(1);
    },
    [facetConfigs, facetData, defaultSpanType],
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
      (facetKey: string, value: string) => {
        /*
         * Removing the synthetic Span Type chip puts the span type back to the
         * default (entry spans) — it lives in spanType, not activeFilters.
         */
        if (facetKey === SPAN_TYPE_FACET_KEY) {
          setSpanType(defaultSpanType);
          setPage(1);
          return;
        }
        setActiveFilters((prev: Array<ActiveFilter>): Array<ActiveFilter> => {
          return prev.filter((f: ActiveFilter): boolean => {
            return !(f.facetKey === facetKey && f.value === value);
          });
        });
        setPage(1);
      },
      [defaultSpanType],
    );

  const handleClearAllFilters: () => void = useCallback(() => {
    setActiveFilters([]);
    /*
     * Span Type lives in spanType, not activeFilters — reset it too so "Clear
     * all" truly resets every chip (incl. the synthetic Span Type one).
     */
    setSpanType(defaultSpanType);
    setPage(1);
  }, [defaultSpanType]);

  /*
   * Server-resolved facet display names (Services, for the primaryEntityId
   * facet), so a chip the user added from the sidebar keeps the name the
   * sidebar showed even when the explorer's own Service list does not have
   * that row.
   */
  const facetDisplayNames: Record<
    string,
    Record<string, string>
  > = useMemo(() => {
    return buildFacetDisplayNames(facetData);
  }, [facetData]);

  const scopeEntityId: string | undefined = props.primaryEntityId?.toString();

  /*
   * One entity-name lookup for everything on screen that names an entity by
   * id: every primaryEntityId / legacy serviceId chip (the locked scope, the
   * stored-query scope, facet / URL / saved-view chips) and every span row
   * whose entity is not a loaded Service. A span's primaryEntityId is
   * polymorphic — a RUM application's spans carry the RumApplication id — and
   * this explorer only loads Services, which is how a RUM traces tab came to
   * read "Service: 84858d6c-…" and "unknown service" on every row.
   */
  const entityIdsToResolve: Array<string> = useMemo(() => {
    return collectTraceEntityIdsToResolve({
      chips: [
        ...(scopeEntityId
          ? [{ facetKey: "primaryEntityId", value: scopeEntityId }]
          : []),
        ...(spanScope.chips as Array<SpanScopeChip>),
        ...activeFilters,
      ],
      spanEntityIds: spans.map((span: Span): string | undefined => {
        return span.primaryEntityId?.toString();
      }),
      knownNames: [serviceNameMap, facetDisplayNames["primaryEntityId"]],
      includeSpanEntityIds: spansWithServicesRead === spans,
    });
  }, [
    scopeEntityId,
    spanScope,
    activeFilters,
    spans,
    serviceNameMap,
    facetDisplayNames,
    spansWithServicesRead,
  ]);

  const entityTypeHints: Record<string, ServiceType> = useMemo(() => {
    return buildTraceEntityTypeHints(scopeEntityId, props.scopeEntityType);
  }, [scopeEntityId, props.scopeEntityType]);

  /*
   * The names, and the ids every read answered nothing for: a chip a link
   * or a saved view brought naming a deleted service reads "No longer
   * available", never its id (#11213).
   */
  const entityLookup: TelemetryEntityLookup = useTelemetryEntityLookup(
    entityIdsToResolve,
    { typeHints: entityTypeHints },
  );
  const entityNames: TelemetryEntityNameMap = entityLookup.names;

  // The services read so far that are archived: a chip naming one says so.
  const archivedServiceIds: ReadonlySet<string> = useMemo(() => {
    const ids: Set<string> = new Set<string>();

    for (const service of services) {
      if (service.isArchived && service.id) {
        ids.add(service.id.toString().toLowerCase());
      }
    }

    return ids;
  }, [services]);

  /*
   * Display labels are re-derived on every render (see
   * resolveTraceChipDisplay) so URL-restored chips (which only carry
   * facetKey/value) still show the human-readable label once services, facets
   * and entity names load.
   */
  const resolveChipDisplay: (chip: ActiveFilter) => ActiveFilter = useCallback(
    (chip: ActiveFilter): ActiveFilter => {
      return resolveTraceChipDisplay(chip, {
        facetConfigs,
        facetDisplayNames,
        entityNames,
        scopeEntityId,
        scopeEntityType: props.scopeEntityType,
        notFoundEntityIds: entityLookup.notFound,
        archivedEntityIds: archivedServiceIds,
      });
    },
    [
      facetConfigs,
      facetDisplayNames,
      entityNames,
      scopeEntityId,
      props.scopeEntityType,
      entityLookup.notFound,
      archivedServiceIds,
    ],
  );

  /*
   * Read-only chips for prop-level scoping (a service page's entity, a
   * snapshot's stored query, an Inventory item's entity key, a resource
   * page's attribute filters). Each carries a LockedFilterDetail whose search
   * syntax the chip shows in its tooltip. Kept apart from the user's chips.
   */
  const lockedChips: Array<ActiveFilter> = useMemo(() => {
    const base: Array<ActiveFilter> = [];
    if (props.exceptionScope) {
      base.push({
        facetKey: EXCEPTION_SPAN_SCOPE_QUERY_KEY,
        value: props.exceptionScope.fingerprint,
        displayKey: "Exception",
        displayValue:
          props.exceptionScopeLabel ||
          props.exceptionScope.fingerprint.slice(0, 12),
        readOnly: true,
        lockedDetail: {
          searchTokenUnavailableReason: translationKey(
            "The traces search cannot filter spans by exception.",
          ),
        },
      });
    }
    if (props.primaryEntityId) {
      const entityId: string = props.primaryEntityId.toString();
      /*
       * The seed says "Service: <id>"; the resolved chip says "RUM
       * Application: checkout-web". The search syntax is the id's either way.
       */
      const resolved: ActiveFilter = resolveChipDisplay({
        facetKey: "primaryEntityId",
        value: entityId,
        displayKey: "Service",
        displayValue: entityId,
        readOnly: true,
      });
      base.push({
        ...resolved,
        lockedDetail: describeLockedEntityFilter({
          signal: "traces",
          id: entityId,
        }),
      });
    }
    /*
     * The host's stored scope, as chips the user can see but not remove. A
     * snapshot that filters silently is the thing that makes a short list
     * look like the whole truth.
     *
     * A column the user has since filtered themselves is skipped: on that
     * column their selection REPLACES the scope (drill-down, the precedence
     * `primaryEntityId` has always had), so leaving the scope's chip up would
     * show a filter the query no longer applies. The exceptions viewer needs
     * no such rule — there the two AND together.
     */
    const userFilteredFacetKeys: Set<string> = new Set<string>(
      activeFilters.map((filter: ActiveFilter): string => {
        return filter.facetKey;
      }),
    );

    /*
     * Chips are not the only way a user claims a column. `status:`, `kind:`
     * and `duration:` — and any value carrying grammar (a wildcard, a
     * negation, a range) — deliberately do NOT become chips
     * (resolveTraceSearchChip returns null, and the search bar leaves the
     * token in the input); they live in the submitted search string and are
     * folded into the same overwrite path by MERGED_CHIP_FIELDS. Reading
     * only `activeFilters` would leave the scope's chip on screen while a
     * typed `status:ok` had already replaced it in the query.
     */
    const typedSearch: ParsedTraceSearch = parseTraceSearch(submittedSearch);

    for (const fieldKey of Object.keys(typedSearch.fieldFilters)) {
      userFilteredFacetKeys.add(fieldKey);
    }

    for (const attributeFilter of typedSearch.attributeFilters) {
      userFilteredFacetKeys.add(
        `${ATTRIBUTE_CHIP_PREFIX}${attributeFilter.key}`,
      );
    }

    for (const chip of spanScope.chips as Array<SpanScopeChip>) {
      if (userFilteredFacetKeys.has(chip.facetKey)) {
        continue;
      }

      /*
       * The scope chip is a plain {facetKey, value, displayKey, displayValue}
       * and this literal is where the viewer turns it into an ActiveFilter —
       * the detail has to be attached HERE or it never reaches the chip.
       */
      const resolved: ActiveFilter = resolveChipDisplay({
        facetKey: chip.facetKey,
        value: chip.value,
        displayKey: chip.displayKey,
        displayValue: chip.displayValue,
        readOnly: true,
      });

      /*
       * A duration floor reads "Duration: ≥ 5.00 s", its durations worded
       * in the reader's language as the scope words them, whatever the
       * chip's facet config would make of its value.
       */
      if (chip.facetKey === DURATION_FACET_KEY && spanScope.duration) {
        resolved.displayValue = describeDurationBoundsInLanguage(
          spanScope.duration,
          translator,
        );
      }

      base.push({
        ...resolved,
        lockedDetail: describeStoredQueryChip(resolved),
      });
    }
    /*
     * The page's entity-key scope (an Inventory item's Traces tab). It has no
     * attribute counterpart, so without this chip the list was narrowed
     * behind an empty chip bar. Placed AFTER the stored query's chips, for two
     * reasons: the server ORs both sets of keys into one `hasAny`, so every
     * entity-key chip sits together; and the duplicate check reads `base`, so
     * a key the stored query's chip already shows is not shown twice while a
     * stored chip withheld above (a column the user filtered) cannot take the
     * page's key off screen. `entityScope` is not read: the attribute chip
     * below already stands for a Kubernetes / Host page's scope.
     */
    base.push(
      ...buildTracesLockedEntityKeyChips({
        entityKeysFilter: props.entityKeysFilter,
        displays: props.entityKeyDisplays,
        lockedChips: base,
      }),
    );
    if (props.attributeFilters) {
      for (const [key, value] of Object.entries(props.attributeFilters)) {
        if (!value) {
          continue;
        }
        /*
         * The builder gives the label; the search syntax comes from the same
         * key and value, attached here as for the entity and stored-query
         * chips above.
         */
        const attributeChip: ActiveFilter = buildLockedAttributeChip({
          key,
          value,
          displayKeys: props.attributeFilterDisplayKeys,
          displayValues: props.attributeFilterDisplayValues,
        });

        base.push({
          ...attributeChip,
          lockedDetail: describeLockedAttributeFilter({
            signal: "traces",
            attributeKey: key,
            rawValue: value,
          }),
        });
      }
    }
    return base;
  }, [
    props.exceptionScope,
    props.exceptionScopeLabel,
    props.primaryEntityId,
    props.attributeFilters,
    props.attributeFilterDisplayKeys,
    props.attributeFilterDisplayValues,
    props.entityKeysFilter,
    props.entityKeyDisplays,
    spanScope,
    activeFilters,
    submittedSearch,
    resolveChipDisplay,
    translator,
  ]);

  /*
   * The locked chips, then the user's own, then the span type marker.
   */
  const mergedActiveFilters: Array<ActiveFilter> = useMemo(() => {
    /*
     * Surface a span type the reader chose (Root spans, All spans) as a
     * removable chip, so the active-filter bar says the list is not the
     * default and the analytics view, which has no sidebar, still shows it.
     * It lives in `spanType`, not `activeFilters`, so it's injected here for
     * display only — removing it routes to handleRemoveFilter, which puts
     * the default back. The default (entry spans) is the no-chip state, as
     * for every other facet; the sidebar shows it chosen.
     */
    const spanTypeChip: Array<ActiveFilter> =
      spanType !== defaultSpanType
        ? [
            {
              facetKey: SPAN_TYPE_FACET_KEY,
              value: spanType,
              displayKey: "Span Type",
              displayValue: getTraceSpanTypeLabel(spanType),
            },
          ]
        : [];
    return [
      ...lockedChips,
      ...activeFilters.map(resolveChipDisplay),
      ...spanTypeChip,
    ];
  }, [
    lockedChips,
    activeFilters,
    resolveChipDisplay,
    spanType,
    defaultSpanType,
  ]);

  /*
   * "Create metric…" from the analytics view — prefill a Trace Recording
   * Rule with the current analysis (filters + measure + split) and land on
   * the recording-rules settings page with the create form open. This is
   * how an ad-hoc analysis becomes a persistent, alertable metric.
   */
  const handleCreateMetric: (state: TraceAnalyticsState) => void = useCallback(
    (state: TraceAnalyticsState): void => {
      const metricToAggregation: Record<string, TraceAggregationType> = {
        count: TraceAggregationType.Count,
        errorCount: TraceAggregationType.ErrorCount,
        avgDuration: TraceAggregationType.AvgDurationSeconds,
        p50Duration: TraceAggregationType.P50DurationSeconds,
        p90Duration: TraceAggregationType.P90DurationSeconds,
        p95Duration: TraceAggregationType.P95DurationSeconds,
        p99Duration: TraceAggregationType.P99DurationSeconds,
        minDuration: TraceAggregationType.MinDurationSeconds,
        maxDuration: TraceAggregationType.MaxDurationSeconds,
      };

      // Span-name filters → one regex the rule engine can evaluate.
      let spanNameRegex: string | undefined = undefined;
      const exactNames: Array<string> =
        (aggregationRequest["spanNames"] as Array<string>) || [];
      const nameSearches: Array<string> =
        (aggregationRequest["spanNameSearches"] as Array<string>) || [];
      if (exactNames.length > 0) {
        spanNameRegex = `^(${exactNames.map(escapeRegExp).join("|")})$`;
      } else if (nameSearches.length > 0) {
        spanNameRegex = escapeRegExp(nameSearches[0]!);
      } else if (aggregationRequest["nameSearchText"]) {
        spanNameRegex = escapeRegExp(
          aggregationRequest["nameSearchText"] as string,
        );
      }

      /*
       * Exact attribute filters carry over. A rule filter is a key/value
       * pair, so an operator-shaped attribute filter (a glob, a range, an
       * any-of list, a contains) has no rule-side equivalent and is dropped
       * from the prefill rather than stringified into a value that would
       * record nothing.
       */
      const filterAttributes: Array<TraceRecordingRuleAttributeFilter> =
        Object.entries(
          (aggregationRequest["attributes"] as Record<string, unknown>) || {},
        )
          .filter(([, value]: [string, unknown]): boolean => {
            return typeof value === "string" && value.length > 0;
          })
          .map(
            ([key, value]: [
              string,
              unknown,
            ]): TraceRecordingRuleAttributeFilter => {
              return { key, value: value as string };
            },
          );

      /*
       * Rules group by attribute keys only — top-level dimensions (span
       * name, service, status, kind) have no rule-side equivalent.
       */
      const TOP_LEVEL_DIMENSIONS: Set<string> = new Set([
        "name",
        "primaryEntityId",
        "statusCode",
        "kind",
      ]);
      const groupByAttribute: string =
        state.groupBy.find((key: string): boolean => {
          return !TOP_LEVEL_DIMENSIONS.has(key);
        }) || "";

      /*
       * Filters with direct rule-side equivalents carry over. Rules cannot
       * express service/duration/contains filters — those are dropped, so a
       * heavily-filtered analysis may record a broader span set.
       */
      const statusCodes: Array<number> =
        (aggregationRequest["statusCodes"] as Array<number>) || [];
      const onlyErrors: boolean =
        statusCodes.length === 1 && statusCodes[0] === 2;

      const spanKinds: Array<string> =
        (aggregationRequest["spanKinds"] as Array<string>) || [];
      const spanKind: string | undefined =
        spanKinds.length === 1 ? spanKinds[0] : undefined;

      const definition: TraceRecordingRuleDefinition = {
        sources: [
          {
            alias: "A",
            aggregationType:
              metricToAggregation[state.metric] || TraceAggregationType.Count,
            ...(spanNameRegex ? { spanNameRegex } : {}),
            ...(spanKind ? { spanKind } : {}),
            ...(onlyErrors ? { onlyErrors } : {}),
            ...(filterAttributes.length > 0 ? { filterAttributes } : {}),
          },
        ],
        expression: "A",
        groupByAttribute,
      };

      const route: Route = new Route(
        RouteUtil.populateRouteParams(
          RouteMap[PageMap.TRACES_SETTINGS_RECORDING_RULES]!,
        ).toString(),
      );
      route.addQueryParams({
        prefill: encodeURIComponent(JSON.stringify(definition)),
      });
      Navigation.navigate(route);
    },
    [aggregationRequest],
  );

  // Histogram drag-to-zoom — user-initiated, so it also lifts to the host.
  const handleHistogramTimeRangeSelect: (start: Date, end: Date) => void =
    useCallback(
      (start: Date, end: Date) => {
        const customRange: RangeStartAndEndDateTime = {
          range: TimeRange.CUSTOM,
          startAndEndDate: new InBetween<Date>(start, end),
        };
        setTimeRange(customRange);
        setPage(1);
        props.onTimeRangeChange?.(customRange);
      },
      [props.onTimeRangeChange],
    );

  /*
   * Cross-signal pivots: distill the current view (facet chips, parsed
   * search, prop-level scope, window) into a TelemetryCrossSignalScope and
   * open the target explorer equivalently scoped. Built at click time so a
   * relative range resolves to the freshest window; the tooltip hints are
   * memoised because they do not depend on the resolved timestamps.
   */
  const buildPivot: () => TracesPivotScopeResult =
    useCallback((): TracesPivotScopeResult => {
      const dateRange: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
      const parsed: ParsedTraceSearch = parseTraceSearch(submittedSearch);

      /*
       * A cross-signal scope carries exact attribute values and nothing else,
       * so an attribute filter with any other operator is routed to the bucket
       * the pivot already reports as "not carried" rather than being flattened
       * into an equality on the glob text — `@k:a*` would otherwise arrive on
       * the logs explorer as a filter for the two characters "a*".
       */
      const searchAttributes: Dictionary<string> = {};
      const searchAttributeSearches: Dictionary<string> = {};
      for (const filter of parsed.attributeFilters) {
        if (filter.predicate.operator === SearchValueOperator.Equals) {
          searchAttributes[filter.key] = filter.predicate.value;
          continue;
        }
        searchAttributeSearches[filter.key] = filter.predicate.value;
      }

      return buildTracesPivotScope({
        primaryEntityId: props.primaryEntityId?.toString(),
        scopeAttributeFilters: props.attributeFilters,
        activeFilters: activeFilters.map(
          (filter: ActiveFilter): { facetKey: string; value: string } => {
            if (!filter.facetKey.startsWith(ATTRIBUTE_CHIP_PREFIX)) {
              return { facetKey: filter.facetKey, value: filter.value };
            }

            /*
             * An attribute chip stores a grammar token, not a literal: hand
             * the scope the value it means, and let a non-equality chip fall
             * into the same not-carried bucket a typed one does.
             */
            const predicate: SearchValuePredicate = parseSearchValue(
              filter.value,
            );
            const key: string = filter.facetKey.substring(
              ATTRIBUTE_CHIP_PREFIX.length,
            );

            if (predicate.operator === SearchValueOperator.Equals) {
              return { facetKey: filter.facetKey, value: predicate.value };
            }

            return {
              facetKey: `${ATTRIBUTE_SEARCH_CHIP_PREFIX}${key}`,
              value: predicate.value,
            };
          },
        ),
        fieldFilters: parsed.fieldFilters,
        searchAttributes,
        searchAttributeSearches,
        freeText: parsed.freeText,
        /*
         * Only Root spans is a narrowing to name: Entry spans is the list
         * when nobody chose, and All spans narrows nothing.
         */
        rootOnly: spanType === TraceSpanType.Root,
        hasEntityScope: Boolean(
          props.entityScope ||
            (props.entityKeysFilter && props.entityKeysFilter.length > 0),
        ),
        /*
         * The attribute half of the entity scope. The pivot carries the same
         * attribute through scopeAttributeFilters, so with this it knows the
         * scope is not lost and stops reporting "entity scope" as not
         * carried on every resource page.
         */
        entityScope: props.entityScope
          ? {
              attributeKey: props.entityScope.attributeKey,
              attributeValue: props.entityScope.attributeValue,
            }
          : undefined,
        startTime: dateRange.startValue,
        endTime: dateRange.endValue,
      });
    }, [
      timeRange,
      submittedSearch,
      activeFilters,
      spanType,
      props.primaryEntityId,
      props.attributeFilters,
      props.entityScope,
      props.entityKeysFilter,
    ]);

  // Scope fields each pivot target cannot express — shown in the tooltip.
  const pivotHints: { logs: Array<string>; metrics: Array<string> } =
    useMemo(() => {
      const pivot: TracesPivotScopeResult = buildPivot();
      const logsResult: CrossSignalQueryParams = toLogsExplorerQueryParams(
        pivot.scope,
      );
      const metricsResult: CrossSignalQueryParams =
        toMetricsExplorerQueryParams(pivot.scope);

      return {
        logs: Array.from(
          new Set([
            ...pivot.notCarried,
            ...describeDroppedScopeFields(logsResult.dropped),
          ]),
        ),
        metrics: Array.from(
          new Set([
            ...pivot.notCarried,
            ...describeDroppedScopeFields(metricsResult.dropped),
          ]),
        ),
      };
    }, [buildPivot]);

  const navigateToPivot: (target: "logs" | "metrics") => void = useCallback(
    (target: "logs" | "metrics"): void => {
      const pivot: TracesPivotScopeResult = buildPivot();
      const serialized: CrossSignalQueryParams =
        target === "logs"
          ? toLogsExplorerQueryParams(pivot.scope)
          : toMetricsExplorerQueryParams(pivot.scope);

      const route: Route = RouteUtil.populateRouteParams(
        RouteMap[target === "logs" ? PageMap.LOGS : PageMap.METRIC_VIEW]!,
      );
      const currentUrl: URL = Navigation.getCurrentURL();
      const targetUrl: URL = new URL(
        currentUrl.protocol,
        currentUrl.hostname,
        route,
      );

      const params: Dictionary<string> = serialized.params;

      for (const paramName of Object.keys(params)) {
        targetUrl.addQueryParam(paramName, params[paramName] as string, true);
      }

      Navigation.navigate(targetUrl);
    },
    [buildPivot],
  );

  /*
   * "Create monitor": a Traces monitor watching what this view shows - its
   * services, attributes, statuses and span name - on the recipe that suits
   * it (TelemetryMonitorLink). Only for a reader who may create one.
   */
  const canCreateMonitor: boolean = useMemo(() => {
    return PermissionGate.check(new Monitor(), ModelAction.Create).isAllowed;
  }, []);

  const canAddToDashboard: boolean = useMemo(() => {
    return canAddTelemetryToDashboard();
  }, []);

  const canDeclareIncident: boolean = useMemo(() => {
    return PermissionGate.check(new Incident(), ModelAction.Create).isAllowed;
  }, []);

  const [showAddToDashboardModal, setShowAddToDashboardModal] =
    useState<boolean>(false);

  const navigateToCreateMonitor: () => void = useCallback((): void => {
    const params: Dictionary<string> = getTelemetryMonitorLinkParams({
      monitorType: MonitorType.Traces,
      query: getTracesFilterLinkQuery(
        baseQuery as unknown as Dictionary<unknown>,
      ),
    });

    const route: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.MONITOR_CREATE]!,
    );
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
  }, [baseQuery]);

  const navigateToDeclareIncident: () => void = useCallback((): void => {
    const query: ReturnType<typeof getTracesFilterLinkQuery> =
      getTracesFilterLinkQuery(baseQuery as unknown as Dictionary<unknown>);
    const singleServiceId: string | undefined =
      query.serviceIds?.length === 1 ? query.serviceIds[0] : undefined;
    const singleServiceName: string | undefined = singleServiceId
      ? entityLookup.names[singleServiceId]?.name
      : undefined;

    const summaryLines: Array<string> = [];
    if (query.spanName) {
      summaryLines.push(`**Operation:** \`${query.spanName}\``);
    }
    if (query.spanStatuses && query.spanStatuses.length > 0) {
      summaryLines.push(`**Status filter:** ${query.spanStatuses.join(", ")}`);
    }
    if (submittedSearch.trim()) {
      summaryLines.push(`**Search:** \`${submittedSearch.trim()}\``);
    }

    const title: string = query.spanName
      ? singleServiceName
        ? `Trace issue: ${query.spanName} (${singleServiceName})`
        : `Trace issue: ${query.spanName}`
      : singleServiceName
        ? `Trace issue in ${singleServiceName}`
        : "Trace issue";

    const targetUrl: URL = buildTelemetryIncidentUrl({
      context: {
        signal: "traces",
        title,
        serviceId: singleServiceId,
        serviceName: singleServiceName,
        summaryLines,
        explorerUrl: Navigation.getCurrentURL().toString(),
      },
      currentUrl: Navigation.getCurrentURL(),
    });

    Navigation.navigate(targetUrl);
  }, [baseQuery, entityLookup.names, submittedSearch]);

  const buildTracesDashboardComponent: () => DashboardTraceChartComponent =
    useCallback((): DashboardTraceChartComponent => {
      const query: ReturnType<typeof getTracesFilterLinkQuery> =
        getTracesFilterLinkQuery(baseQuery as unknown as Dictionary<unknown>);
      const singleServiceId: string | undefined =
        query.serviceIds?.length === 1 ? query.serviceIds[0] : undefined;
      const singleServiceName: string | undefined = singleServiceId
        ? entityLookup.names[singleServiceId]?.name
        : undefined;

      const attributeFilters: Record<string, string | number | boolean> = {
        ...(query.attributes || {}),
      };
      if (singleServiceName && !attributeFilters["resource.service.name"]) {
        attributeFilters["resource.service.name"] = singleServiceName;
      }

      const metricKey: string =
        chartMetric === "errorCount" ||
        chartMetric === "avgDuration" ||
        chartMetric === "p50Duration" ||
        chartMetric === "p90Duration" ||
        chartMetric === "p95Duration" ||
        chartMetric === "p99Duration"
          ? chartMetric
          : "count";

      const title: string = query.spanName
        ? `Traces · ${query.spanName}`
        : singleServiceName
          ? `Traces · ${singleServiceName}`
          : "Traces";

      return buildTraceChartWidget({
        title,
        metric: metricKey,
        spanNameContains: query.spanName,
        attributeFilters,
      });
    }, [baseQuery, entityLookup.names, chartMetric]);

  /*
   * Build the route to a trace's detail page so rows can render as real
   * anchors (cmd/ctrl/middle-click → open in new tab).
   */
  const getTraceRoute: (span: Span) => Route | undefined = useCallback(
    (span: Span) => {
      if (!span.traceId) {
        return undefined;
      }
      return RouteUtil.populateRouteParams(RouteMap[PageMap.TRACE_VIEW]!, {
        modelId: span.traceId.toString(),
      });
    },
    [],
  );

  /*
   * Saved views are only offered on the top-level traces explorer — not when
   * the viewer is scoped to a resource (service / host / docker / k8s detail,
   * or an Inventory item's entity-key scope).
   *
   * Hiding the control is also what keeps the project's DEFAULT saved view
   * from auto-applying over the page's scope: only the mounted control
   * resolves and applies one. So the entity-key scope is gated here, beside
   * the entity id and entity scope, and deliberately NOT folded into
   * hostOwnsView — those resource pages keep their URL state (refresh, back
   * from a trace), and so does the Inventory item's Traces tab.
   */
  const hasEntityKeysScope: boolean = Boolean(
    props.entityKeysFilter && props.entityKeysFilter.length > 0,
  );

  const enableSavedViews: boolean =
    !props.primaryEntityId &&
    !props.entityScope &&
    !hasEntityKeysScope &&
    // A hosted view (a pinned incident snapshot, a controlled window) is not the user's to save over.
    !hostOwnsView &&
    !spanScope.hasScope &&
    (!props.attributeFilters ||
      Object.keys(props.attributeFilters).length === 0);

  /*
   * Whether the URL already carried filter state (deep link) on first mount.
   * A controlled window counts too: the host owns the view then, so the
   * default saved view must not auto-apply over it — the same skip the logs
   * viewer performs for a pinned incident window.
   */
  const hasInitialUrlState: boolean = useMemo((): boolean => {
    return (
      /*
       * A host-owned view counts as scope of its own. Without this, an embed
       * pinned to an incident's window would have the project's DEFAULT saved
       * view auto-applied over the pin a tick after mount — the same defect
       * the logs viewer guards against for its incident embeds. Belt and
       * braces: `enableSavedViews` already hides the control for such hosts,
       * so nothing would resolve a view at all.
       */
      hostOwnsView ||
      Boolean(props.timeRangeOverride) ||
      initialUrlState.search.length > 0 ||
      initialUrlState.filters.length > 0 ||
      initialUrlState.timeRange.range !== TimeRange.PAST_ONE_HOUR ||
      !isDefaultTraceSort({
        field: initialUrlState.sortField,
        order: initialUrlState.sortOrder,
      })
    );
  }, [initialUrlState, props.timeRangeOverride, hostOwnsView]);

  // Capture the current explorer state for Save / Update of a saved view.
  const captureCurrentState: () => TelemetrySavedViewState =
    useCallback((): TelemetrySavedViewState => {
      return {
        search: submittedSearch,
        filters: activeFilters.map((filter: ActiveFilter): [string, string] => {
          return [filter.facetKey, filter.value];
        }),
        timeRange: serializeSavedViewTimeRange(timeRange),
        pageSize: pageSize,
        // spanType, and rootOnly for readers that only know it.
        ...toTraceSpanTypeSavedViewFields(spanType),
        ...toTraceSortSavedViewFields({ field: sortField, order: sortOrder }),
      };
    }, [
      submittedSearch,
      activeFilters,
      timeRange,
      pageSize,
      spanType,
      sortField,
      sortOrder,
    ]);

  // Apply a saved view's state back into the explorer.
  const applySavedViewState: (state: TelemetrySavedViewState) => void =
    useCallback(
      (state: TelemetrySavedViewState): void => {
        const nextSearch: string = state.search || "";
        setSearchValue(nextSearch);
        setSubmittedSearch(nextSearch);
        setActiveFilters(
          readSavedViewFilters(state.filters).map(
            ([facetKey, value]: SavedViewFilterTuple): ActiveFilter => {
              return {
                facetKey: facetKey,
                value: value,
                displayKey: facetKey,
                displayValue: value,
              };
            },
          ),
        );
        setTimeRange(deserializeSavedViewTimeRange(state.timeRange));
        /*
         * Unconditional, like every other field here: a view saved before page
         * size was captured falls back to the default, and so does the empty
         * state the saved-views control applies when a view is cleared. Guarding
         * this one left the cleared explorer on the view's page size — and, via
         * the URL mirror, still advertising it in the query string.
         */
        setPageSize(state.pageSize || DEFAULT_PAGE_SIZE);
        /*
         * A view shows the spans it was saved with. One saved before the
         * three-way choice says rootOnly: true is Root spans and false, every
         * span. The empty state a cleared view applies (and a view from before
         * either) opens the default, entry spans.
         */
        setSpanType(readTraceSpanTypeFromSavedView(state, defaultSpanType));
        const nextSort: TraceSortState = readTraceSortFromSavedView(state);
        setSortField(nextSort.field);
        setSortOrder(nextSort.order);
        if (!isDefaultTraceSort(nextSort)) {
          setIsLive(false);
        }
        setPage(1);
      },
      [defaultSpanType],
    );

  /*
   * What the aggregation payload cannot express of the host's scope and of
   * the chips. The list applies it, the chart and the facet counts above the
   * list do not, so it is named on screen.
   */
  const listOnlyFilters: Array<string> = [...spanScope.notCarried];

  if (
    hasTraceExclusionsOfTheListAlone(
      baseQuery as unknown as Record<string, unknown>,
      readTraceExclusions({
        chips: activeFilters,
        attributeFacetKeys: ATTRIBUTE_FACET_KEYS,
      }),
    )
  ) {
    listOnlyFilters.push(translationKey("excluded values"));
  }

  const hasScopeHint: boolean = listOnlyFilters.length > 0;

  // What a pivot or the chart leaves out, each in its sentence's language.
  const getNotCarriedList: (labels: Array<string>) => ComposedValue = (
    labels: Array<string>,
  ): ComposedValue => {
    return composedValue((sentence: Translator): string => {
      return formatList(
        labels.map((label: string): string => {
          return describeNotCarriedFilter(label, sentence);
        }),
        sentence,
      );
    });
  };

  /*
   * The Traces page's first steps (Telemetry/TelemetryFirstSteps): what an
   * empty list that no filter or search narrows shows in place of "try
   * adjusting filters".
   */
  /*
   * Every span in the window, from the Span Type facet's All spans count. A
   * list of entry or root spans that is empty over spans that exist is not a
   * project sending nothing: it offers every span, not the setup guide.
   */
  const spansInWindow: number =
    facetData[SPAN_TYPE_FACET_KEY]?.find((facet: FacetValue): boolean => {
      return facet.value === TraceSpanType.All;
    })?.count || 0;

  const offersFirstSteps: boolean =
    showsTelemetryFirstSteps({
      hasFirstSteps: Boolean(props.offersSetupWhenEmpty),
      isEmpty: true,
      filterCount: activeFilters.length,
      searchText: submittedSearch,
    }) && !(spanType !== TraceSpanType.All && spansInWindow > 0);

  /*
   * Whether the first steps show: the list's read came back with no span.
   * Before its first read (`listAnswer` still null) nothing is loading and
   * there are no spans, which is not an empty list.
   */
  const showsFirstSteps: boolean =
    offersFirstSteps &&
    listAnswer !== null &&
    !isLoading &&
    !listError &&
    !error &&
    spans.length === 0;

  /*
   * While they show, the chart above has nothing to draw either. It kept
   * its card for the Count / Response time picker, so a first visit read
   * "No data for this metric in the selected range" over the first steps
   * that say the same thing with a way forward. It steps aside while it
   * has no bar, as the Logs page's empty chart does; a chart with bars
   * stays, whatever the list says (the chart's window edges round to the
   * minute, the list's do not).
   */
  const chartStepsAside: boolean =
    showsFirstSteps && histogramBuckets.length === 0;

  const viewer: ReactElement = (
    <TelemetryViewer<Span>
      items={spans}
      isLoading={isLoading}
      error={listError || error || undefined}
      hashedAddresses={hashedAddresses}
      onRefresh={() => {
        void fetchSpans();
        void fetchHistogramAndFacets();
        setAnalyticsRefreshTick((tick: number) => {
          return tick + 1;
        });
        setResultTotalRefreshKey((key: number) => {
          return key + 1;
        });
      }}
      toolbarLeadingActions={
        enableSavedViews ? (
          <TelemetrySavedViewsControl<TraceSavedView>
            modelType={TraceSavedView}
            savedViewNoun="Trace"
            explorerLabel="traces"
            hasInitialUrlState={hasInitialUrlState}
            initialSavedViewId={initialUrlState.savedViewId}
            initialStateOverrides={initialStateOverrides}
            onSelectionChange={setSelectedSavedViewId}
            captureCurrentState={captureCurrentState}
            applyState={applySavedViewState}
            onError={setError}
          />
        ) : undefined
      }
      toolbarTrailingActions={
        <>
          {/*
           * Signal pivots: jump to the logs / metrics explorer carrying the
           * current scope (service facets, attribute filters, window). The
           * tooltip lists any filters the target grammar cannot express so
           * the narrowing is never silent.
           */}
          {/*
           * Hidden for a hosted snapshot: the pivots carry the chips and the
           * window, not the host's stored scope, so from an incident card
           * they would open the logs / metrics explorer project-wide under a
           * button that promises "scoped like this view". The snapshot card
           * already offers correctly-scoped Logs and Metrics tabs of its own.
           * Hidden for an exception scope for the same reason: neither
           * explorer can narrow to one exception's spans, and the exception
           * page has its own Logs page.
           */}
          <div
            className={`items-center gap-0.5 rounded-lg border border-gray-200 bg-white p-0.5 shadow-sm ${
              props.spanQuery || props.exceptionScope ? "hidden" : "inline-flex"
            }`}
            aria-label={translator.translateText("Related telemetry signals")}
          >
            <Tooltip
              text={
                pivotHints.logs.length > 0
                  ? translator.translateTemplate(
                      "Open the logs explorer scoped like this view — not carried over: {{filters}}",
                      { filters: getNotCarriedList(pivotHints.logs) },
                    )
                  : translator.translateTemplate(
                      "Open the logs explorer scoped like this view",
                    )
              }
              isTextTranslated={true}
            >
              <button
                type="button"
                aria-label={translator.translateText(
                  "View logs for this scope",
                )}
                className={`${TOOLBAR_BUTTON_CLASS_NAME} ${TOOLBAR_BUTTON_IDLE_CLASS_NAME}`}
                onClick={() => {
                  navigateToPivot("logs");
                }}
              >
                <Icon icon={IconProp.Logs} className="h-3.5 w-3.5" />
                <span>{translator.translateText("Logs")}</span>
              </button>
            </Tooltip>
            <Tooltip
              text={
                pivotHints.metrics.length > 0
                  ? translator.translateTemplate(
                      "Open the metric explorer scoped like this view — not carried over: {{filters}}",
                      { filters: getNotCarriedList(pivotHints.metrics) },
                    )
                  : translator.translateTemplate(
                      "Open the metric explorer scoped like this view",
                    )
              }
              isTextTranslated={true}
            >
              <button
                type="button"
                aria-label={translator.translateText(
                  "View metrics for this scope",
                )}
                className={`${TOOLBAR_BUTTON_CLASS_NAME} ${TOOLBAR_BUTTON_IDLE_CLASS_NAME}`}
                onClick={() => {
                  navigateToPivot("metrics");
                }}
              >
                <Icon icon={IconProp.ChartBar} className="h-3.5 w-3.5" />
                <span>{translator.translateText("Metrics")}</span>
              </button>
            </Tooltip>
          </div>
          {props.offersCreateMonitor && canCreateMonitor ? (
            <Tooltip text="Create monitor: get alerted about requests like these.">
              {/*
               * Its words show at every width: a bell alone, named only by
               * this tooltip, was found by hovering (#9455). The toolbar
               * wraps instead - the search keeps its 16rem, and the buttons
               * that do not fit beside it go onto a row of their own.
               */}
              <button
                type="button"
                className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50"
                onClick={navigateToCreateMonitor}
                data-testid="traces-create-monitor"
              >
                <Icon icon={IconProp.Bell} className="h-3.5 w-3.5" />
                <span data-testid="traces-create-monitor-label">
                  {translator.translateText("Create monitor")}
                </span>
              </button>
            </Tooltip>
          ) : (
            <></>
          )}
          {props.offersCreateMonitor && canAddToDashboard ? (
            <Tooltip text="Add this trace view as a chart widget on a dashboard.">
              <button
                type="button"
                className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50"
                onClick={() => {
                  setShowAddToDashboardModal(true);
                }}
                data-testid="traces-add-to-dashboard"
              >
                <Icon icon={IconProp.ChartPie} className="h-3.5 w-3.5" />
                <span>{translator.translateText("Add to dashboard")}</span>
              </button>
            </Tooltip>
          ) : (
            <></>
          )}
          {props.offersCreateMonitor && canDeclareIncident ? (
            <Tooltip text="Declare an incident with this trace view's context pre-filled.">
              <button
                type="button"
                className="inline-flex items-center gap-1.5 rounded-md border border-red-200 bg-white px-2.5 py-1.5 text-xs font-medium text-red-700 shadow-sm transition-colors hover:border-red-300 hover:bg-red-50"
                onClick={navigateToDeclareIncident}
                data-testid="traces-declare-incident"
              >
                <Icon icon={IconProp.Alert} className="h-3.5 w-3.5" />
                <span>{translator.translateText("Declare incident")}</span>
              </button>
            </Tooltip>
          ) : (
            <></>
          )}
          {/* Spans / Analytics view toggle */}
          <div className="inline-flex overflow-hidden rounded-md border border-gray-200 shadow-sm">
            {(["spans", "analytics"] as Array<"spans" | "analytics">).map(
              (mode: "spans" | "analytics") => {
                return (
                  <button
                    key={mode}
                    type="button"
                    className={`px-2.5 py-1.5 text-xs font-medium transition-colors ${
                      viewMode === mode
                        ? "bg-indigo-50 text-indigo-700"
                        : "bg-white text-gray-600 hover:bg-gray-50"
                    }`}
                    onClick={() => {
                      setViewMode(mode);
                    }}
                  >
                    {translator.translateText(
                      mode === "spans" ? "Spans" : "Analytics",
                    )}
                  </button>
                );
              },
            )}
          </div>
          {/*
           * Which spans the list shows (entry / root / all) is the "Span
           * Type" facet (sidebar), and in the analytics view its own select -
           * so no separate toolbar button is needed here.
           */}
        </>
      }
      emptyMessage={props.emptyMessage || "No traces found"}
      emptyContent={
        offersFirstSteps ? (
          <TelemetryFirstStepsEmptyState
            signal={TelemetryFirstStepsSignal.Traces}
            timeRange={timeRange}
            onTimeRangeChange={(value: RangeStartAndEndDateTime) => {
              setTimeRange(value);
              setPage(1);
              props.onTimeRangeChange?.(value);
            }}
          />
        ) : spanType !== TraceSpanType.All && spansInWindow > 0 ? (
          /*
           * A list of entry or root spans can be empty where spans are not:
           * a database's or a worker's spans are all calls and steps. When
           * the window holds spans the list does not, it says which spans it
           * looked for, and every span is one click away.
           */
          <div
            className="flex h-48 flex-col items-center justify-center gap-2 px-6 text-center"
            data-testid="traces-span-type-empty-state"
          >
            <Icon icon={IconProp.Search} className="h-8 w-8 text-gray-300" />
            <p className="text-sm font-medium text-gray-500">
              {translator.translateText(
                props.emptyMessage || getTraceSpanTypeEmptyMessage(spanType),
              )}
            </p>
            <p className="text-xs text-gray-500">
              {translator.translateText(
                "Try adjusting filters or time range, or show every span, including database calls and internal steps.",
              )}
            </p>
            <button
              type="button"
              className="mt-1 inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50"
              onClick={() => {
                setSpanType(TraceSpanType.All);
                setPage(1);
              }}
            >
              {translator.translateText("Show all spans")}
            </button>
          </div>
        ) : undefined
      }
      /*
       * Each row is a span, so a count of them is a count of spans — called
       * "traces" it read as roughly ten times the traffic it was. Limited to
       * root spans, each row is one trace's entry point, and they are traces;
       * entry spans are counted as such.
       */
      itemLabel={getTraceSpanTypeItemLabel(spanType)}
      listHeader={
        <TraceListHeader
          sortField={sortField}
          sortOrder={sortOrder}
          onSortChange={handleSortChange}
        />
      }
      renderRow={(span: Span): ReactElement => {
        /*
         * A loaded Service renders exactly as before; any other entity (a RUM
         * application, a host) shows the name the entity lookup resolved
         * rather than "unknown service".
         */
        const spanEntity: {
          service?: Service | undefined;
          entity?: ResolvedTelemetryEntity | undefined;
        } = getSpanEntity({
          spanEntityId: span.primaryEntityId,
          serviceById,
          entityNames,
        });
        const service: Service | undefined = spanEntity.service;
        const spanKey: string = span.spanId?.toString() || "";
        const isExpanded: boolean =
          spanKey !== "" && expandedSpanId === spanKey;
        return (
          <>
            <TraceRow
              span={span}
              service={service}
              entity={spanEntity.entity}
              maxDurationNano={maxDurationNano}
              isExpanded={isExpanded}
              onToggle={() => {
                if (isExpanded) {
                  setExpandedSpanId(null);
                  setPinnedExpandedSpan(null);
                } else {
                  setExpandedSpanId(spanKey || null);
                  setPinnedExpandedSpan(spanKey ? span : null);
                }
              }}
            />
            {isExpanded && (
              <SpanDetailsPanel
                span={span}
                service={service}
                entity={spanEntity.entity}
                traceRoute={getTraceRoute(span)}
                onFilterByAttribute={(key: string, value: string) => {
                  /*
                   * The value is copied straight off the span, so it is
                   * escaped into a grammar token here — the chip is re-parsed
                   * when the query is built.
                   */
                  handleFacetInclude(
                    `${ATTRIBUTE_CHIP_PREFIX}${key}`,
                    buildSearchTokenValue(value),
                  );
                  setExpandedSpanId(null);
                  setPinnedExpandedSpan(null);
                }}
                onExcludeByAttribute={(key: string, value: string) => {
                  handleFacetExclude(
                    `${ATTRIBUTE_CHIP_PREFIX}${key}`,
                    buildSearchTokenValue(value),
                  );
                  setExpandedSpanId(null);
                  setPinnedExpandedSpan(null);
                }}
              />
            )}
          </>
        );
      }}
      getRowKey={(span: Span, index: number): string => {
        return `${span.spanId?.toString() || "row"}-${index}`;
      }}
      isInspecting={isInspectingSpan}
      pinnedDetailContent={
        pinnedExpandedSpan &&
        expandedSpanId &&
        !spans.some((span: Span): boolean => {
          return (span.spanId?.toString() || "") === expandedSpanId;
        })
          ? ((): ReactElement => {
              const pinnedEntity: {
                service?: Service | undefined;
                entity?: ResolvedTelemetryEntity | undefined;
              } = getSpanEntity({
                spanEntityId: pinnedExpandedSpan.primaryEntityId,
                serviceById,
                entityNames,
              });
              return (
                <div
                  className="border-b border-gray-200 bg-gray-50/40"
                  data-testid="pinned-span-details-panel"
                >
                  <div className="flex items-center justify-between border-b border-gray-200 px-3 py-1.5">
                    <span className="truncate font-mono text-xs font-medium text-gray-700">
                      {pinnedExpandedSpan.name?.toString() ||
                        pinnedExpandedSpan.spanId?.toString() ||
                        translator.translateText("Selected span")}
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        setExpandedSpanId(null);
                        setPinnedExpandedSpan(null);
                      }}
                      className="rounded p-1 text-gray-500 transition-colors hover:bg-gray-200/70 hover:text-gray-800"
                      title={translator.translateText("Close")}
                      aria-label={translator.translateText("Close")}
                    >
                      <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
                    </button>
                  </div>
                  <SpanDetailsPanel
                    span={pinnedExpandedSpan}
                    service={pinnedEntity.service}
                    entity={pinnedEntity.entity}
                    traceRoute={getTraceRoute(pinnedExpandedSpan)}
                    onFilterByAttribute={(key: string, value: string) => {
                      handleFacetInclude(
                        `${ATTRIBUTE_CHIP_PREFIX}${key}`,
                        buildSearchTokenValue(value),
                      );
                      setExpandedSpanId(null);
                      setPinnedExpandedSpan(null);
                    }}
                    onExcludeByAttribute={(key: string, value: string) => {
                      handleFacetExclude(
                        `${ATTRIBUTE_CHIP_PREFIX}${key}`,
                        buildSearchTokenValue(value),
                      );
                      setExpandedSpanId(null);
                      setPinnedExpandedSpan(null);
                    }}
                  />
                </div>
              );
            })()
          : undefined
      }
      // Search
      searchValue={searchValue}
      onSearchChange={setSearchValue}
      onSearchSubmit={(search: string = searchValue) => {
        setSubmittedSearch(search);
        setPage(1);
      }}
      searchPlaceholder="Search traces — e.g. service:api status:error @http.method:GET"
      searchSuggestions={[
        "service",
        "status",
        "name",
        "trace",
        "span",
        "kind",
        "hasException",
        "statusMessage",
        "duration",
      ]}
      searchAttributeSuggestions={telemetryAttributes}
      searchValueSuggestions={attributeValues.valueSuggestions}
      searchAttributesLoading={attributesLoading}
      searchValuesLoading={attributeValues.isLoading}
      searchValuesError={attributeValues.error}
      onRetrySearchValues={attributeValues.retry}
      searchHasNoValues={attributeValues.hasNoValues}
      onSearchFieldValueSelect={(fieldKey: string, value: string) => {
        /*
         * Turn a typed `key:value` into a chip via the same path as a facet
         * click, so both live in `activeFilters` — but only when a chip can
         * carry the filter losslessly. Returning `false` tells the search bar
         * to leave the token in the input and submit the search string
         * instead, which routes it through the shared grammar; that is the
         * branch that makes `status:error`, `kind:server`, `duration:>500`
         * and every wildcard / negation / range mean the same thing whether
         * they are typed and submitted or typed and Enter-ed. They used to
         * chip their raw text: "error" landed on the numeric statusCode
         * column, "server" never became SPAN_KIND_SERVER, and ">500" was
         * compared as a string against an Int128.
         */
        const chip: TraceSearchChip | null = resolveTraceSearchChip(
          fieldKey,
          value,
        );

        if (!chip) {
          return false;
        }

        if (chip.value.length === 0) {
          return;
        }

        handleFacetInclude(chip.facetKey, chip.value);
        return;
      }}
      onSearchFieldValueExclude={(fieldKey: string, value: string) => {
        const lowerFieldKey: string = fieldKey.toLowerCase();
        const predicate: SearchValuePredicate = parseSearchValue(value);
        const isPlainEquality: boolean =
          predicate.operator === SearchValueOperator.Equals &&
          predicate.value.length > 0;

        if (isPlainEquality && lowerFieldKey === "status") {
          handleFacetExclude(
            "statusCode",
            String(toSpanStatusCode(predicate.value)),
          );
          return;
        }

        if (isPlainEquality && lowerFieldKey === "kind") {
          handleFacetExclude("kind", toSpanKind(predicate.value));
          return;
        }

        const chip: TraceSearchChip | null = resolveTraceSearchChip(
          fieldKey,
          value,
        );

        if (!chip) {
          return false;
        }

        if (chip.value.length === 0) {
          return;
        }

        handleFacetExclude(chip.facetKey, chip.value);
        return;
      }}
      searchFieldAliasMap={TRACE_FIELD_ALIAS_MAP}
      searchHelpRows={SEARCH_HELP_ROWS}
      searchHelpCombinedExample="status:error @http.status_code:>499 -@http.method:GET"
      // Time
      timeRange={timeRange}
      onTimeRangeChange={(value: RangeStartAndEndDateTime) => {
        setTimeRange(value);
        setPage(1);
        // User-initiated (the toolbar picker) — lift to a controlling host.
        props.onTimeRangeChange?.(value);
      }}
      // Live
      live={{
        isLive,
        isAutoPaused: isLiveAutoPaused,
        pollIntervalMs: LIVE_POLL_INTERVAL_MS,
        lastUpdatedAt: lastLiveUpdatedAt,
        onToggle: handleLiveToggle,
        onResume: handleLiveResume,
        onScrollPauseChange: setIsScrollAutoPaused,
      }}
      // Facets
      showFacetSidebar={true}
      facetData={facetData}
      facetConfigs={facetConfigs}
      facetLoading={facetLoading}
      timedOutFacets={timedOutFacets}
      failedFacets={failedFacets}
      sampledFacets={sampledFacets}
      facetError={facetError}
      onRetryFacets={() => {
        void fetchHistogramAndFacets();
      }}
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
      // Active filters
      activeFilters={mergedActiveFilters}
      onRemoveFilter={handleRemoveFilter}
      onClearAllFilters={handleClearAllFilters}
      lockedFilterSignal="traces"
      // Histogram: none while the first steps say there is nothing yet.
      showHistogram={!chartStepsAside}
      histogramBuckets={histogramBuckets}
      histogramSeries={histogramSeries}
      /*
       * The bars count the rows the list holds, and are named like them: a
       * bar's "Total" under "Traces over time" read as traces while it
       * counted every span.
       */
      histogramTitle={
        chartMetric === "count"
          ? getTraceSpanTypeChartTitle(spanType)
          : translationKey("Response time")
      }
      histogramLoading={histogramLoading}
      histogramError={histogramError}
      onRetryHistogram={() => {
        void fetchHistogramAndFacets();
      }}
      histogramBucketIntervalMs={histogramBucketIntervalMs}
      histogramBucketTimezone={histogramBucketTimezone}
      onHistogramTimeRangeSelect={handleHistogramTimeRangeSelect}
      histogramValueFormatter={
        chartMetric === "count"
          ? undefined
          : (value: number): string => {
              // The reader's words on the axis, as in its tooltip (#8349).
              return formatDurationMsInLanguage(value, translator);
            }
      }
      histogramHeaderActions={
        <div
          title={translator.translateText("Chart metric")}
          data-testid="traces-chart-metric"
        >
          <Dropdown
            className="relative w-44 max-w-full overflow-visible"
            isCompact={true}
            ariaLabel={translator.translateText("Chart metric")}
            isAriaLabelTranslated={true}
            options={chartMetricOptions}
            value={findDropdownOption(chartMetricOptions, chartMetric)}
            // The chart always plots something: the count, or a latency.
            isClearable={false}
            onChange={(
              next: DropdownValue | Array<DropdownValue> | null,
            ): void => {
              const picked: string | null = readPickedDropdownValue(next);

              if (picked !== null && picked !== chartMetric) {
                setChartMetric(picked);
              }
            }}
          />
        </div>
      }
      mainContentOverride={
        viewMode === "analytics" ? (
          <TracesAnalyticsView
            baseFilters={aggregationRequest}
            attributeKeys={telemetryAttributes}
            serviceNameMap={serviceNameMap}
            onCreateMetric={handleCreateMetric}
            refreshTick={analyticsRefreshTick}
            spanType={spanType}
            onSpanTypeChange={(next: TraceSpanType) => {
              setSpanType(next);
              setPage(1);
            }}
          />
        ) : undefined
      }
      // Pagination
      page={page}
      pageSize={pageSize}
      totalCount={totalCount}
      hasMore={listAnswer?.page.hasMore}
      resultTotal={resultTotal}
      onPageChange={(nextPage: number) => {
        setPage(nextPage);
        if (nextPage !== 1) {
          setIsLive(false);
        }
      }}
      onPageSizeChange={(size: number) => {
        setPageSize(size);
        setPage(1);
      }}
    />
  );

  const addToDashboardDialog: ReactElement | null = showAddToDashboardModal ? (
    <AddTelemetryToDashboardModal
      buildComponent={buildTracesDashboardComponent}
      defaultNewDashboardName="Traces Dashboard"
      onClose={() => {
        setShowAddToDashboardModal(false);
      }}
    />
  ) : null;

  if (!hasScopeHint) {
    return (
      <>
        {viewer}
        {addToDashboardDialog}
      </>
    );
  }

  return (
    <div className="flex min-h-0 w-full flex-1 flex-col gap-3">
      <div className="text-xs text-gray-500">
        {translator.translateTemplate(
          "The chart and facet counts above are not narrowed by: {{filters}}. The list is.",
          { filters: getNotCarriedList(listOnlyFilters) },
        )}
      </div>
      {viewer}
      {addToDashboardDialog}
    </div>
  );
};

export default TracesViewer;
