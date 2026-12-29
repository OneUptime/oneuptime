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
import ExceptionSavedView from "Common/Models/DatabaseModels/ExceptionSavedView";
import TelemetrySavedViewState from "Common/Types/Telemetry/TelemetrySavedViewState";
import TelemetrySavedViewsControl from "../Telemetry/TelemetrySavedViewsControl";
import {
  ExceptionsListViewDefaults,
  ExceptionsListViewState,
  buildExceptionsUrlScopeOverrides,
  captureExceptionsSavedViewState,
  readExceptionsSavedViewState,
} from "../../Utils/ExceptionSavedView";
import TelemetryLoadErrorUtil, {
  TelemetryLoadError,
} from "Common/UI/Utils/Telemetry/TelemetryLoadError";
import {
  ActiveFilter,
  FacetConfig,
  FacetData,
  FacetValue,
  HistogramBucket,
  HistogramSeriesOption,
  SearchHelpRow,
} from "Common/UI/Components/TelemetryViewer/types";
import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import Service from "Common/Models/DatabaseModels/Service";
import Incident from "Common/Models/DatabaseModels/Incident";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorType from "Common/Types/Monitor/MonitorType";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { getTelemetryMonitorLinkParams } from "../../Utils/Form/Monitor/TelemetryRule/TelemetryMonitorLink";
import AddTelemetryToDashboardModal, {
  buildExceptionChartWidget,
  canAddTelemetryToDashboard,
} from "../Telemetry/AddTelemetryToDashboardModal";
import TelemetryExplorerActionBar from "../Telemetry/TelemetryExplorerActionBar";
import { buildTelemetryIncidentUrl } from "../Telemetry/TelemetryIncidentPrefill";
import IconProp from "Common/Types/Icon/IconProp";
import { RESOURCE_FACET_CATALOG_KEYS } from "Common/Types/Telemetry/ResourceFacetCatalog";
import {
  HashedAddressSignal,
  getHashedAddressSearchTexts,
} from "Common/Types/Telemetry/HashedAddressSearch";
import useHashedAddressSearch from "../Telemetry/useHashedAddressSearch";
import {
  FacetCountAnswer,
  FacetCountRequestPart,
  planFacetCountRequests,
} from "Common/UI/Components/TelemetryViewer/FacetCountPlan";
import { askFacetCounts } from "Common/UI/Components/TelemetryViewer/FacetCountRequests";
import {
  EXCEPTIONS_EXPLORER_FACET_KEYS,
  EXCEPTIONS_SERVICE_FACET_KEY,
  getExceptionChosenFacetKeys,
  getExceptionFacetServiceIds,
} from "./ExceptionsFacetCounts";
import {
  ExceptionExclusions,
  applyExceptionExclusionsToPayload,
  applyExceptionExclusionsToQuery,
  readExceptionExclusions,
  toExcludedExceptionValue,
} from "./ExceptionsFacetExclusions";
import {
  FacetChoiceState,
  chooseFacetValueInChips,
} from "Common/UI/Components/TelemetryViewer/FacetExclusion";
import { FacetValueState } from "Common/UI/Components/TelemetryViewer/FacetSelection";
import {
  getBaseFacetKey,
  isExcludeFacetKey,
} from "Common/Types/Telemetry/FacetExcludeKey";
import { buildResourceFacetConfigs } from "Common/UI/Components/TelemetryViewer/ResourceFacetConfigs";
import ModelAPI, {
  ListResult as ModelListResult,
} from "Common/UI/Utils/ModelAPI/ModelAPI";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Query from "Common/Types/BaseDatabase/Query";
import ObjectID from "Common/Types/ObjectID";
import Includes from "Common/Types/BaseDatabase/Includes";
import AnalyticsModelAPI, {
  ListResult as AnalyticsModelListResult,
} from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import {
  EXCEPTION_ATTRIBUTE_FACET_PREFIX,
  ExceptionInstanceScope,
  NO_MATCH_FINGERPRINT,
  MAX_SCOPED_FINGERPRINTS,
  applyExceptionGroupQueryScope,
  buildExceptionEntityKeyScope,
  buildExceptionInstanceScopeQuery,
  mergeExceptionInstanceScopes,
  getExceptionAttributeSelections,
  getExceptionInstanceScopeKey,
  hasExceptionInstanceScope,
  isExceptionAttributeFacetKey,
} from "../../Utils/ExceptionsAttributeScope";
import {
  ExceptionQueryScope,
  buildExceptionQueryScope,
} from "../../Utils/ExceptionQueryScope";
import TelemetryQueryTimeRange from "Common/Utils/Telemetry/TelemetryQueryTimeRange";
import { addToOwnList, readOwnValue } from "Common/Utils/LookupTable";
import {
  EXCEPTION_ERROR_CLASS_COLUMN,
  EXCEPTION_FIELD_ALIASES,
  EXCEPTION_SERVICE_COLUMN,
  ExceptionFieldFilters,
  ExceptionSearchFilters,
  ExceptionServiceOption,
  NO_MATCH_ENTITY_ID,
  ResolvedExceptionErrorClasses,
  ResolvedExceptionServices,
  canonicalizeExceptionErrorClass,
  hasSearchDsl,
  parseExceptionSearch,
  resolveExceptionErrorClasses,
  resolveExceptionServiceChipId,
  resolveExceptionServiceIds,
  splitExceptionFieldPredicates,
  EXCEPTION_KNOWN_FIELD_KEYS,
} from "../../Utils/ExceptionsSearchQuery";
import { ERROR_CLASS_DISPLAY_NAMES } from "../../Utils/ExceptionErrorClassLabels";
import {
  EXCEPTION_ERROR_CLASS_GROUP_BY,
  getErrorClassFacetValues,
} from "../../Utils/ExceptionErrorClassFacet";
import {
  SearchQueryValue,
  SearchValuePredicate,
  predicateToQueryValue,
} from "Common/Types/Telemetry/TelemetrySearchQuery";
import Dictionary from "Common/Types/Dictionary";
import Search from "Common/Types/BaseDatabase/Search";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import {
  NON_ACTIONABLE_ERROR_CLASSES,
  isNonActionableErrorClass,
} from "Common/Types/Telemetry/ErrorClass";
import { CountByGroupResult } from "Common/Types/Database/CountByGroup";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  ServiceNameSearch,
  useServiceNameSearch,
} from "Common/UI/Utils/TelemetryServiceNameSearch";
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
import useStableValue from "Common/UI/Utils/UseStableValue";
import API from "Common/UI/Utils/API/API";
import URL from "Common/Types/API/URL";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { APP_API_URL } from "Common/UI/Config";
import { JSONObject } from "Common/Types/JSON";
import Timezone from "Common/Types/Timezone";
import OneUptimeDate from "Common/Types/Date";
import {
  getExplorerBarMinutes,
  getHistogramRequestTimezone,
  readHistogramBucketTimezone,
} from "Common/UI/Components/Charts/Utils/HistogramDayBars";
import Navigation from "Common/UI/Utils/Navigation";
import Route from "Common/Types/API/Route";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import ExceptionRow from "./ExceptionRow";
import {
  getExceptionAssignBulkAction,
  getExceptionAssignmentRowActions,
  getExceptionBulkActions,
  getExceptionId,
  getExceptionName,
  getExceptionRowActions,
  runExceptionAssignment,
} from "./ExceptionRowActions";
import ExceptionAssignModal from "./ExceptionAssignModal";
import ExceptionsOutsideWindowEmptyState from "./ExceptionsOutsideWindowEmptyState";
import {
  EXCEPTION_LIST_STATS_ROUTE,
  ExceptionListStatsById,
  buildExceptionListStatsRequest,
  getExceptionRowStats,
  readExceptionListStatsById,
} from "../../Utils/ExceptionListStats";
import ActionButtonSchema from "Common/UI/Components/ActionButton/ActionButtonSchema";
import {
  BulkActionButtonSchema,
  BulkActionOnClickProps,
} from "Common/UI/Components/BulkUpdate/BulkUpdateForm";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import UserUtil from "Common/UI/Utils/User";
import {
  DEFAULT_EXCEPTION_LIST_SORT,
  EXCEPTION_LIST_SORT_LABELS,
  ExceptionAssignmentWrite,
  ExceptionListSort,
  getExceptionListSortOrder,
  readExceptionListSort,
} from "../../Utils/ExceptionAssignment";
import {
  EXCEPTION_LIST_SELECT,
  readEveryMatchingException,
} from "./ExceptionListRead";
import {
  SPLIT_BY_SCRUB_RULE_PARAM,
  SPLIT_BY_SCRUB_RULE_PARAM_VALUE,
  countSplitExceptions,
  countSplitExceptionsInList,
  getOccurrenceFingerprints,
  idOf,
  readSplitExceptionFingerprints,
  readSplitPairExceptionIds,
  recallSplitExceptions,
  rememberSplitExceptions,
} from "../../Utils/ExceptionSplitPairs";
import { EveryMatch } from "Common/UI/Components/BulkUpdate/BulkSelectAll";
import { writeTelemetryViewerUrlState } from "../../Utils/TelemetryViewerUrlState";
import {
  asksForCoveringTimeRange,
  getCoveringTimeRange,
  getWindowlessExceptionsQuery,
  readOldestLastSeenAt,
} from "../../Utils/ExceptionsCoveringTimeRange";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { TelemetryEntityNameMap } from "Common/UI/Utils/Telemetry/TelemetryEntityNames";
import {
  TelemetryEntityLookup,
  useTelemetryEntityLookup,
} from "Common/UI/Utils/Telemetry/UseTelemetryEntityNames";
import TelemetryFirstStepsEmptyState from "../Telemetry/TelemetryFirstStepsEmptyState";
import { useReportTelemetryDataShown } from "../Telemetry/TelemetryFirstRunHost";
import useProjectHasExceptions from "./useProjectHasExceptions";
import {
  showsTelemetryFirstSteps,
  TelemetryFirstStepsSignal,
} from "../Telemetry/TelemetryFirstSteps";
import {
  ExceptionEntityChipRef,
  ExceptionKnownChipIds,
  buildExceptionEntityTypeHints,
  buildExceptionFacetDisplayNames,
  buildExceptionKnownChipIds,
  buildExceptionLockedEntityKeyChips,
  collectExceptionEntityChipIds,
  getExceptionFacetIncludeDisplayValue,
  resolveExceptionChipDisplay,
} from "../../Utils/ExceptionsEntityChipDisplay";
import { LockedEntityKeyDisplayMap } from "../../Utils/LockedEntityKeyChips";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { UNKNOWN_RESOURCE_LABEL } from "Common/UI/Utils/TelemetryService";
import {
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

const DEFAULT_PAGE_SIZE: number = 50;

const EXCEPTION_SERIES_COLORS: Record<string, string> = {
  unhandled: "#ef4444",
  handled: "#f59e0b",
};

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

/*
 * The syntax table. Every row is honoured by the shared grammar in
 * Common/Types/Telemetry/TelemetrySearchQuery and pinned by a test, so the
 * help cannot drift back into advertising syntax the parser never had — the
 * three rows this replaces described the ONLY three filters that worked, and
 * one of them (`@service:api`) matched nothing at all.
 */
const SEARCH_HELP_ROWS: Array<SearchHelpRow> = [
  {
    syntax: "free text",
    description: "Search exception messages",
    example: "connection refused",
  },
  {
    syntax: '"quoted phrase"',
    description: "Keep spaces together",
    example: '"out of memory"',
  },
  {
    syntax: "type:<type>",
    description: "Filter by exception type",
    example: "type:TypeError",
  },
  {
    syntax: "service:<name>",
    description: "Filter by service",
    example: "service:api",
  },
  {
    syntax: "env:<environment>",
    description: "Filter by environment",
    example: "env:production",
  },
  {
    syntax: "class:<class>",
    description:
      "Filter by fault class — code-fault, user-error, expected-denial, infrastructure, unknown",
    example: "class:user-error",
  },
  {
    syntax: "@<attr>:<value>",
    description: "Filter by attribute",
    example: "@http.status_code:500",
  },
  {
    syntax: "@<attr>:<value>*",
    description: "Wildcard — * is any text, ? is one character",
    example: "@platform.team:a*",
  },
  {
    syntax: "@<attr>:*",
    description: "Attribute is present",
    example: "@user.id:*",
  },
  {
    syntax: "@<attr>:~<text>",
    description: "Attribute contains",
    example: "@url.host:~internal",
  },
  {
    syntax: "-<filter>",
    description: "Exclude — works with every filter above",
    example: "-type:TypeError",
  },
  {
    syntax: "@<attr>:(a OR b)",
    description: "Any of these values",
    example: "@http.method:(GET OR POST)",
  },
  {
    syntax: "@<attr>:>N",
    description: "Numeric comparison (also >=, <, <=)",
    example: "@duration:>1000",
  },
];

/*
 * The Service facet and every catalog resource facet (hostId, dockerHostId,
 * …, iotFleetId) all map to the same underlying `primaryEntityId` column —
 * the discriminator only matters at facet bucketing time. Derived from
 * ResourceFacetCatalog so a new resource type is filtered the moment the
 * sidebar offers it, instead of being compiled as a column that does not
 * exist.
 */
const RESOURCE_FACET_KEYS: Set<string> = new Set<string>([
  "primaryEntityId",
  ...RESOURCE_FACET_CATALOG_KEYS,
]);

export type ExceptionStatus = "unresolved" | "resolved" | "archived" | "all";

const EXCEPTION_STATUS_VALUES: ReadonlyArray<ExceptionStatus> = [
  "unresolved",
  "resolved",
  "archived",
  "all",
];

/**
 * Which fault classes the list is looking at.
 *
 * The split exists because an exception group carries an `errorClass` saying
 * WHOSE problem it is (see Common/Types/Telemetry/ErrorClass), and two of the
 * five classes — user-error and expected-denial — describe something working
 * as designed: a caller sent nonsense, or an auth check refused a request.
 * Those are worth keeping and worth counting, but they are not defects, and
 * left in the default list they bury the ones that are.
 *
 * - "issues"      — everything EXCEPT the non-actionable classes. The default.
 * - "user-errors" — only the non-actionable classes: the drawer the default
 *                   sweeps things into, one click away rather than invisible.
 * - "all"         — no class clause at all.
 */
export type ExceptionClassScope = "issues" | "user-errors" | "all";

const EXCEPTION_CLASS_SCOPE_VALUES: ReadonlyArray<ExceptionClassScope> = [
  "issues",
  "user-errors",
  "all",
];

const DEFAULT_EXCEPTION_CLASS_SCOPE: ExceptionClassScope = "issues";

/*
 * A class selection that cannot match anything (the "Issues" lens plus a
 * user-error chip, say) has to show NOTHING — the same rule `@service:` uses
 * for a name no service has. A string outside the ErrorClass vocabulary is a
 * value the NOT NULL column can never hold, which forces the empty result
 * rather than quietly dropping one of the two contradicting filters.
 */
const NO_MATCH_ERROR_CLASS: string = "__no_such_error_class__";

interface InitialUrlState {
  search: string;
  filters: Array<ActiveFilter>;
  timeRange: RangeStartAndEndDateTime;
  page: number;
  pageSize: number;
  status: ExceptionStatus | null;
  classScope: ExceptionClassScope | null;
  // `assigned=me`: only the exceptions assigned to the reader.
  assignedToMe: boolean;
  /*
   * `split=scrub-rule`: only the exceptions a scrub rule split from another
   * one (ExceptionSplitPairs, #11026).
   */
  splitByScrubRule: boolean;
  // `sort=`: the list's order (ExceptionListSort), last seen by default.
  sort: ExceptionListSort;
  // `savedView=`: the saved view a link opens (ExceptionSavedView).
  savedViewId: string | null;
  // Whether the link named a window: the list writes one on every change.
  hasRange: boolean;
  /*
   * `range=all`: the link asks for a window covering every exception the
   * list matches, as a count's link does (ExceptionsCoveringTimeRange).
   */
  asksForCoveringRange: boolean;
}

/*
 * Parse filter state from `window.location.search` on first mount so refresh
 * + back-from-exception-detail restore the view rather than resetting it.
 * Defensive: malformed/unknown values fall back to defaults.
 */
function readInitialUrlState(): InitialUrlState {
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

  let timeRange: RangeStartAndEndDateTime = { range: TimeRange.PAST_ONE_DAY };
  // Whether the window above came from the link rather than the default.
  let hasRange: boolean = false;
  const rangeRaw: string | null = params.get("range");
  const asksForCoveringRange: boolean = asksForCoveringTimeRange(rangeRaw);
  if (rangeRaw && !asksForCoveringRange) {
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
            hasRange = true;
          }
        }
      } else {
        timeRange = { range: matched };
        hasRange = true;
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

  const statusRaw: string | null = params.get("status");
  const status: ExceptionStatus | null =
    statusRaw && EXCEPTION_STATUS_VALUES.includes(statusRaw as ExceptionStatus)
      ? (statusRaw as ExceptionStatus)
      : null;

  const classRaw: string | null = params.get("class");
  const classScope: ExceptionClassScope | null =
    classRaw &&
    EXCEPTION_CLASS_SCOPE_VALUES.includes(classRaw as ExceptionClassScope)
      ? (classRaw as ExceptionClassScope)
      : null;

  const assignedToMe: boolean = params.get("assigned") === "me";
  const splitByScrubRule: boolean =
    params.get(SPLIT_BY_SCRUB_RULE_PARAM) === SPLIT_BY_SCRUB_RULE_PARAM_VALUE;
  const sort: ExceptionListSort = readExceptionListSort(params.get("sort"));

  const savedViewRaw: string | null = params.get("savedView");
  const savedViewId: string | null =
    savedViewRaw && savedViewRaw.trim().length > 0 ? savedViewRaw.trim() : null;

  return {
    search,
    filters,
    timeRange,
    page,
    pageSize,
    status,
    classScope,
    assignedToMe,
    splitByScrubRule,
    sort,
    savedViewId,
    hasRange,
    asksForCoveringRange,
  };
}

export interface ExceptionsViewerProps {
  defaultStatus?: ExceptionStatus;
  /*
   * Opening lens. The standalone tabs keep the "Issues" default, which hides
   * user errors and expected denials; a host showing the exceptions of ONE
   * event has to pass "all", or an exception the classifier called a user
   * error vanishes from the event that fired on it.
   */
  defaultClassScope?: ExceptionClassScope | undefined;
  primaryEntityId?: ObjectID | undefined;
  /*
   * Which table `primaryEntityId` points at (a RUM application page passes
   * ServiceType.RealUserMonitor). The id is polymorphic, and without this the
   * locked chip could only guess "Service" until a lookup across every
   * table landed. Display only — the filter is the id either way.
   */
  scopeEntityType?: ServiceType | undefined;
  /*
   * Scope to exception groups with an occurrence belonging to any of these
   * stable entity keys. TelemetryException has no entityKeys column, so this
   * is resolved through ExceptionInstance fingerprints together with every
   * other instance-only filter.
   */
  entityKeysFilter?: Array<string> | undefined;
  /*
   * How the locked pill for each of `entityKeysFilter` reads — an Inventory
   * item names its own key "Kubernetes Pod: checkout-7d9f". Display only.
   * Without an entry the pill still renders, as "Resource: <key>": a list
   * narrowed by a scope the chip bar does not show is the bug the pill
   * exists to fix.
   */
  entityKeyDisplays?: LockedEntityKeyDisplayMap | undefined;
  /*
   * A STORED exception-instance query to host — the slice an exception
   * monitor evaluated, kept on the incident / alert row.
   *
   * This viewer lists Postgres exception GROUPS while the stored query
   * selects ClickHouse instances, and `fingerprint` is the only join between
   * them. So the query is resolved through the instance scope this viewer
   * already owns: one `GROUP BY fingerprint` read narrows the list, the
   * histogram and the facet counts together. See Utils/ExceptionQueryScope.
   *
   * Its `time` window is adopted as a pinned CUSTOM range, and — because the
   * fingerprints were resolved INSIDE that window — the group query's own
   * `lastSeenAt` clause is dropped while it is set. Keeping both would hide
   * every exception still firing after the snapshot ended, which is the set
   * an operator most needs to see.
   */
  exceptionInstanceQuery?: Query<ExceptionInstance> | undefined;
  /*
   * Initial page size. Embedded snapshot cards pass a small number so the
   * block does not run the length of the page.
   */
  limit?: number | undefined;
  /** Empty-state copy, so an embed can name the window it searched. */
  emptyMessage?: string | undefined;
  /*
   * The Exceptions pages' explorer: while its list is empty and nothing the
   * reader set narrows it, it asks once whether the project has any
   * exception at all - in any state, at any time. None, and the empty list
   * offers exception tracking's setup guide (Telemetry/TelemetryFirstSteps);
   * some, and an empty list is the good news it looks like, with its own
   * message. Embeds leave it unset.
   */
  offersSetupWhenEmpty?: boolean | undefined;
  /*
   * Embedded hosts own the page URL: when true the viewer neither seeds from
   * nor mirrors state to the query string. Same polarity as TracesViewer's
   * prop of this name.
   */
  disableUrlSync?: boolean | undefined;
}

// No `@service:` token: no services to search for.
const NO_PREDICATES: Array<SearchValuePredicate> = [];

const ExceptionsViewer: FunctionComponent<ExceptionsViewerProps> = (
  props: ExceptionsViewerProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * The host's scope, by value (issue #4709). Pages hand it over as new
   * objects on every render - an ObjectID read from the URL in the render,
   * `entityKeysFilter={[key]}`, the stored query an incident page re-reads
   * on every background refresh - and every read below is keyed on it, so
   * each such render read the list, the chart and the facets again.
   */
  const primaryEntityId: ObjectID | undefined = useStableValue(
    props.primaryEntityId,
  );
  const entityKeysFilter: Array<string> | undefined = useStableValue(
    props.entityKeysFilter,
  );
  const exceptionInstanceQuery: Query<ExceptionInstance> | undefined =
    useStableValue(props.exceptionInstanceQuery);
  /*
   * The host's stored exception-instance query, read once into the instance
   * scope this viewer resolves fingerprints from. See
   * Utils/ExceptionQueryScope.
   */
  const hostScope: ExceptionQueryScope = useMemo(() => {
    return buildExceptionQueryScope(exceptionInstanceQuery);
  }, [exceptionInstanceQuery]);

  /*
   * The window the monitor evaluated over, as a picker value. Always CUSTOM,
   * so live re-anchoring cannot walk it forward off the event.
   */
  const pinnedTimeRange: RangeStartAndEndDateTime | null = useMemo(() => {
    return TelemetryQueryTimeRange.toRangeStartAndEndDateTime(hostScope.window);
  }, [hostScope.window]);

  /*
   * Whether the HOST, not the URL, owns what this view shows: do not seed
   * from the query string, and do not write back to it. An embed on an
   * incident page would otherwise rewrite that page's address bar, and the
   * user would come back from an exception to `?search=…&range=…&status=…`
   * hanging off the incident.
   */
  const hostOwnsView: boolean = Boolean(
    props.disableUrlSync || exceptionInstanceQuery,
  );

  /*
   * Saved views belong to the Exceptions list itself, as the traces
   * explorer keeps its own to its explorer: a service or inventory item
   * narrows the list to itself, which a view cannot carry, and the
   * project default would otherwise open on every one of their tabs.
   */
  const enableSavedViews: boolean =
    !hostOwnsView &&
    !primaryEntityId &&
    !(entityKeysFilter && entityKeysFilter.length > 0);

  /*
   * Split by a scrub rule (#11026) belongs to the Exceptions list itself,
   * as its saved views do: tidying up the pairs a scrub rule split is a
   * chore of the whole project, and the list counts the project's pairs to
   * offer it. A service's or an inventory item's exceptions, and an
   * event's, are a slice that count would not describe.
   */
  const offersSplitFilter: boolean = enableSavedViews;

  /*
   * Parse filter state from the URL once on first mount so refresh and
   * back-from-exception-detail restore the view.
   */
  const initialUrlState: InitialUrlState = useMemo((): InitialUrlState => {
    if (hostOwnsView) {
      return {
        search: "",
        filters: [],
        timeRange: pinnedTimeRange || { range: TimeRange.PAST_ONE_DAY },
        page: 1,
        pageSize: props.limit || DEFAULT_PAGE_SIZE,
        status: null,
        classScope: null,
        assignedToMe: false,
        splitByScrubRule: false,
        sort: DEFAULT_EXCEPTION_LIST_SORT,
        savedViewId: null,
        hasRange: false,
        asksForCoveringRange: false,
      };
    }

    /*
     * Seeded once on mount, exactly as the bare `useMemo(readInitialUrlState,
     * [])` this replaced: it is a seed, not a derivation. A later render must
     * not recompute it, or a host rebuilding its query would keep yanking the
     * user back to the pin.
     */
    return readInitialUrlState();
  }, []);

  const defaultStatus: ExceptionStatus = props.defaultStatus || "unresolved";

  const [status, setStatus] = useState<ExceptionStatus>(
    initialUrlState.status || defaultStatus,
  );

  const [classScope, setClassScope] = useState<ExceptionClassScope>(
    initialUrlState.classScope ||
      props.defaultClassScope ||
      DEFAULT_EXCEPTION_CLASS_SCOPE,
  );

  const [assignedToMe, setAssignedToMe] = useState<boolean>(
    initialUrlState.assignedToMe,
  );
  /*
   * Split by a scrub rule: only the exceptions a scrub rule split from
   * another one, each pair once, by its split one (ExceptionSplitPairs).
   */
  const [splitByScrubRule, setSplitByScrubRule] = useState<boolean>(
    offersSplitFilter && initialUrlState.splitByScrubRule,
  );
  /*
   * Whether the project has an exception a scrub rule split, in any state,
   * at any time: the filter is offered while it has (#11026). Counted once
   * as the list opens; until that count is in, what it said the last time
   * the project's list opened, in this tab or before (recallSplitExceptions),
   * so the toolbar draws the toggle at once rather than a moment later,
   * pushing what comes after it along (#11116). Null when nothing says.
   */
  const [projectHasSplitExceptions, setProjectHasSplitExceptions] = useState<
    boolean | null
  >(() => {
    return offersSplitFilter
      ? recallSplitExceptions(ProjectUtil.getCurrentProjectId())
      : null;
  });
  /*
   * How many of the exceptions the list shows - in its status, its time
   * window and whatever else narrows it - a scrub rule split: what turning
   * the filter on lists (countSplitExceptionsInList, #11116). Null until the
   * first count is in, and when one failed; the last one stays while the
   * next is counted.
   */
  const [splitExceptionCount, setSplitExceptionCount] = useState<number | null>(
    null,
  );
  const [isCountingSplitExceptions, setIsCountingSplitExceptions] =
    useState<boolean>(false);
  // The last count failed: the toggle shows no figure, nor a place for one.
  const [hasSplitExceptionCountFailed, setHasSplitExceptionCountFailed] =
    useState<boolean>(false);
  const [sort, setSort] = useState<ExceptionListSort>(initialUrlState.sort);
  /*
   * The saved view picked in the toolbar, mirrored into the address bar so
   * the link opens it (ExceptionSavedView).
   */
  const [selectedSavedViewId, setSelectedSavedViewId] = useState<string | null>(
    enableSavedViews ? initialUrlState.savedViewId : null,
  );
  /*
   * Assign to…, from Bulk Actions, while its dialog is open: the selection
   * the run is for.
   */
  const [assignDialog, setAssignDialog] =
    useState<BulkActionOnClickProps<TelemetryException> | null>(null);

  const [exceptions, setExceptions] = useState<Array<TelemetryException>>([]);
  // Under the Exceptions page's explanation: data drawn means it gives way.
  useReportTelemetryDataShown(exceptions.length > 0);
  /*
   * The range the rows above were read for, set with them: the rows'
   * affected users and trend charts are counted over the same range.
   */
  const [listWindow, setListWindow] = useState<InBetween<Date> | null>(null);
  // Each row's affected users and trend, by exception id, for this page.
  const [listStats, setListStats] = useState<ExceptionListStatsById | null>(
    null,
  );
  const [isListStatsLoading, setIsListStatsLoading] = useState<boolean>(false);
  /*
   * The page's rows that are one of a pair a scrub rule split, by id: each
   * says Split (ExceptionSplitPairs, #10897).
   */
  const [splitPairIds, setSplitPairIds] = useState<Set<string>>(
    new Set<string>(),
  );
  const [totalCount, setTotalCount] = useState<number>(0);
  const [page, setPage] = useState<number>(initialUrlState.page);
  const [pageSize, setPageSize] = useState<number>(initialUrlState.pageSize);
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  /*
   * Whether a list read has come back. Before the first one, `exceptions` is
   * empty and nothing is loading - the first render, ahead of the effect that
   * sends the read - which is not a list that came back empty.
   */
  const [hasListAnswered, setHasListAnswered] = useState<boolean>(false);
  /*
   * The query the rows above were read for, set with them. A change of the
   * list's query - a filter, the status, the window, Split by a scrub rule -
   * is drawn a render before its read goes out (longer while the reads are
   * held), and until its answer is in the rows are the last list's.
   */
  const [listQuery, setListQuery] = useState<Query<TelemetryException> | null>(
    null,
  );

  /*
   * The services the page names - its rows' and its Service facet's - read
   * by their ids as they land (TelemetryServicesOnPage). The page read the
   * project's first 10,000 services by name instead, and its first 10,000
   * hosts, Docker and Podman hosts and Kubernetes clusters: a row whose
   * service sorted past them showed none, and a typed `@service:` name past
   * them matched no service (#10921). A typed name is searched for on the
   * server now (useServiceNameSearch, below); hosts and clusters are named
   * by their facets' server-side names and the entity resolver.
   */
  const servicesOnPage: TelemetryServicesOnPage = useTelemetryServicesOnPage();

  const [searchValue, setSearchValue] = useState<string>(
    initialUrlState.search,
  );
  const [submittedSearch, setSubmittedSearch] = useState<string>(
    initialUrlState.search,
  );
  const [activeFilters, setActiveFilters] = useState<Array<ActiveFilter>>(
    initialUrlState.filters,
  );

  /*
   * The search bar's X button (and full backspace) only updates `searchValue`
   * — it doesn't call `onSubmit`. Without this effect, `submittedSearch`
   * stays at the old value, results stay filtered, and the URL keeps the
   * stale `?search=...`. Treat an emptied input as an implicit submit.
   */
  useEffect(() => {
    if (searchValue === "" && submittedSearch !== "") {
      setSubmittedSearch("");
      setPage(1);
    }
  }, [searchValue, submittedSearch]);

  const [telemetryAttributes, setTelemetryAttributes] = useState<Array<string>>(
    [],
  );
  const [attributesLoading, setAttributesLoading] = useState<boolean>(false);
  // The key list could not load: the `@key:` value picker then asks for any key.
  const [attributesFailed, setAttributesFailed] = useState<boolean>(false);

  const [timeRange, setTimeRange] = useState<RangeStartAndEndDateTime>(
    initialUrlState.timeRange,
  );
  /*
   * Finding a window that covers every exception the list matches
   * (ExceptionsCoveringTimeRange, #13131): asked for by a count's link
   * (`range=all`), or by Widen Time Range in the empty state. The reads
   * wait for it, so the list reads once, in that window.
   */
  const [isFindingCoveringRange, setIsFindingCoveringRange] = useState<boolean>(
    initialUrlState.asksForCoveringRange,
  );
  /*
   * How many exceptions the list matches outside its window, counted when
   * it comes back empty: the empty state says so (#13131). Zero otherwise.
   */
  const [countOutsideWindow, setCountOutsideWindow] = useState<number>(0);
  const [histogramBuckets, setHistogramBuckets] = useState<
    Array<HistogramBucket>
  >([]);
  /*
   * Width of one bar in `histogramBuckets`, set together with them. It is
   * what lets a click on a bar open that bar's occurrences.
   */
  const [histogramBucketIntervalMs, setHistogramBucketIntervalMs] = useState<
    number | undefined
  >(undefined);
  // The zone its day bars were cut in, set with them (#7923).
  const [histogramBucketTimezone, setHistogramBucketTimezone] = useState<
    Timezone | undefined
  >(undefined);
  const [histogramLoading, setHistogramLoading] = useState<boolean>(false);
  /*
   * Why the occurrences chart did not load, the facets the time limit
   * stopped, and why the facets did not load at all (issue #4707): each says
   * so in its own place instead of an empty chart or "No values".
   */
  const [histogramError, setHistogramError] = useState<
    TelemetryLoadError | undefined
  >(undefined);
  const [facetData, setFacetData] = useState<FacetData>({});
  const [facetLoading, setFacetLoading] = useState<boolean>(false);
  /*
   * Whether the facets have answered (or failed) once. Chip ids are held
   * back from the name resolver until then: the facets name most of them,
   * from Postgres - see collectExceptionEntityChipIds.
   */
  const [haveFacetsAnswered, setHaveFacetsAnswered] = useState<boolean>(false);
  const [timedOutFacets, setTimedOutFacets] = useState<Array<string>>([]);
  const [failedFacets, setFailedFacets] = useState<Record<string, string>>({});
  const [facetError, setFacetError] = useState<TelemetryLoadError | undefined>(
    undefined,
  );
  /*
   * Per-facet search text for resource facets (primaryEntityId / hostId / etc.).
   * Updates trigger a backend refetch so the result includes resources from
   * the full Postgres source-of-truth, not just the loaded subset.
   */
  const [facetSearchText, setFacetSearchText] = useState<
    Record<string, string>
  >({});

  /*
   * A new pinned window is the host describing a different moment - the
   * investigation drawer zooming its window (issue #4105), an incident page
   * re-reading its snapshot - so follow it, as the logs and traces viewers
   * do; the fingerprints, the list and the chart all read `timeRange`. Only
   * a pin that differs by value from the one it replaces counts: a host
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

  /*
   * Mirror filter state to the URL so refresh and back-from-exception-detail
   * restore the view. `replaceState` keeps history clean — individual filter
   * tweaks don't push extra entries.
   */
  useEffect(() => {
    /*
     * An embedded viewer must not rewrite its host page's address bar. Left
     * on, an incident page would grow `?search=…&range=…&status=…` the moment
     * this mounted, and the user would land back on that URL from Back.
     */
    if (hostOwnsView) {
      return;
    }

    /*
     * Until the covering window is found, the address keeps `range=all`:
     * the placeholder window is not one the list reads.
     */
    if (isFindingCoveringRange) {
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
     * Written even when it equals this explorer's default: the status tabs
     * now hand their scope to each other through these params, and a window
     * that is not written down cannot be carried.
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
    if (status !== defaultStatus) {
      params.set("status", status);
    }

    /*
     * The class lens rides in `class=`, written only when it differs from the
     * default — the same rule `status` follows above — but it needs the
     * explicit null. writeTelemetryViewerUrlState clears the params named in
     * TelemetryViewerUrlParamNames on every write, which is what lets `status`
     * DISAPPEAR when it returns to its default; `class` is not in that list
     * (it lives in a shared file this change does not own), so nothing would
     * ever delete it. Left to rot, a stale `class=user-errors` would sit in
     * the address bar after the user switched back to Issues and re-apply
     * itself on the next refresh, and on every link shared from that page.
     */
    writeTelemetryViewerUrlState({
      ...Object.fromEntries(params.entries()),
      class: classScope === DEFAULT_EXCEPTION_CLASS_SCOPE ? null : classScope,
      // As `class`: written only off its default, and cleared explicitly.
      assigned: assignedToMe ? "me" : null,
      [SPLIT_BY_SCRUB_RULE_PARAM]: splitByScrubRule
        ? SPLIT_BY_SCRUB_RULE_PARAM_VALUE
        : null,
      sort: sort === DEFAULT_EXCEPTION_LIST_SORT ? null : sort,
      // The saved view picked, so the link opens it; cleared with it.
      savedView: selectedSavedViewId || null,
    });
  }, [
    hostOwnsView,
    isFindingCoveringRange,
    submittedSearch,
    activeFilters,
    timeRange,
    page,
    pageSize,
    status,
    defaultStatus,
    classScope,
    assignedToMe,
    splitByScrubRule,
    sort,
    selectedSavedViewId,
  ]);

  /*
   * Whether the project has split exceptions, counted once
   * (countSplitExceptions), and remembered for the next time its list opens.
   * Best effort: a count that fails leaves what was remembered, and with
   * nothing remembered offers no filter, as none does.
   */
  useEffect(() => {
    if (!offersSplitFilter) {
      return;
    }

    let isCancelled: boolean = false;

    void countSplitExceptions().then((count: number | null): void => {
      if (isCancelled || count === null) {
        return;
      }

      rememberSplitExceptions(ProjectUtil.getCurrentProjectId(), count > 0);
      setProjectHasSplitExceptions(count > 0);
    });

    return () => {
      isCancelled = true;
    };
  }, [offersSplitFilter]);

  useEffect(() => {
    const loadAttributes: () => Promise<void> = async () => {
      try {
        setAttributesLoading(true);
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/telemetry/exceptions/get-attributes",
            ),
            data: {},
            headers: ModelAPI.getCommonHeaders(),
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
   * the reader pauses, for a key the project's exceptions have, once per key
   * and time range (issue #4708). `@type:`, `@service:`, `@env:` and
   * `@class:` are this explorer's fields, not attributes: never looked up.
   */
  const attributeValues: AttributeValueSuggestionsState =
    useAttributeValueSuggestions({
      searchText: searchValue,
      attributeKeys: telemetryAttributes,
      isAttributeKeysLoading: attributesLoading,
      hasAttributeKeysFailed: attributesFailed,
      ignoreKey: (key: string): boolean => {
        return EXCEPTION_KNOWN_FIELD_KEYS.has(key.toLowerCase());
      },
      scope: `exceptions|${ProjectUtil.getCurrentProjectId()?.toString() || ""}|${getTimeRangeScope(timeRange)}`,
      fetchValues: (attributeKey: string): Promise<Array<string>> => {
        return fetchAttributeValueSuggestions({
          signal: "exceptions",
          attributeKey: attributeKey,
          timeRange: timeRange,
        });
      },
    });

  // The ids of the services the rows and the Service facet name.
  const serviceIdsOnPage: Array<string> = useMemo(() => {
    return [
      ...exceptions.map((exception: TelemetryException): string => {
        return exception.primaryEntityId?.toString() || "";
      }),
      ...(facetData["primaryEntityId"] || []).map(
        (facet: FacetValue): string => {
          return facet.value;
        },
      ),
    ];
  }, [exceptions, facetData]);

  useEffect(() => {
    void servicesOnPage.readServicesOf(serviceIdsOnPage);
  }, [serviceIdsOnPage]);

  /*
   * Parse the search bar with the shared telemetry grammar, so a filter
   * typed here means what the same filter means on logs, traces and metrics.
   * The hand-rolled tokenizer this replaces supported exact match only,
   * matched aliases case-sensitively (`@Type:X` became an attribute filter on
   * a key called "Type"), and had no bare `type:X` form at all.
   */
  const parsedSearch: ExceptionSearchFilters = useMemo(() => {
    return parseExceptionSearch(submittedSearch);
  }, [submittedSearch]);

  /*
   * The services a typed `@service:` name may match, searched for on the
   * server by the text each must contain (#10921); the token's own
   * matcher (resolveExceptionServiceIds) keeps exactly the ones it names.
   */
  const serviceNameSearch: ServiceNameSearch = useServiceNameSearch(
    parsedSearch.fieldPredicates[EXCEPTION_SERVICE_COLUMN] || NO_PREDICATES,
  );

  // Every service the page knows of: its rows', its facet's and a token's.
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

    for (const service of serviceNameSearch.services) {
      const id: string = service.id?.toString().toLowerCase() || "";

      if (id && !byId.has(id)) {
        byId.set(id, service);
      }
    }

    return Array.from(byId.values());
  }, [
    serviceIdsOnPage,
    servicesOnPage.knownServices,
    serviceNameSearch.services,
  ]);

  const serviceById: Record<string, Service> = useMemo(() => {
    const map: Record<string, Service> = {};
    for (const service of services) {
      if (service.id) {
        map[service.id.toString()] = service;
      }
    }
    return map;
  }, [services]);

  const searchFieldFilters: ExceptionFieldFilters = useMemo(() => {
    return splitExceptionFieldPredicates(parsedSearch.fieldPredicates);
  }, [parsedSearch]);

  const serviceOptions: Array<ExceptionServiceOption> = useMemo(() => {
    return services
      .filter((service: Service): boolean => {
        return Boolean(service.id);
      })
      .map((service: Service): ExceptionServiceOption => {
        return {
          id: service.id!.toString(),
          name: service.name?.toString() || "",
        };
      });
  }, [services]);

  /*
   * `@service:` is documented as taking a service NAME while the column
   * stores a uuid, so the name resolves against the services the server's
   * search found for it — the same resolution MetricsViewer does. Bound
   * straight to the column, as it was, `@service:api` asked for an exception
   * whose service id is the literal string "api", which no row has.
   */
  const resolvedServicesNow: ResolvedExceptionServices = useMemo(() => {
    return resolveExceptionServiceIds({
      predicates: parsedSearch.fieldPredicates["primaryEntityId"] || [],
      services: serviceOptions,
    });
  }, [parsedSearch, serviceOptions]);

  /*
   * By value: the service list lands a moment after mount, and with no
   * `@service:` token it changes nothing here. Keyed on the object, its
   * landing rebuilt the list query, the chart and the facet requests, and
   * every one of them was read twice on every page load (issue #4709).
   */
  const resolvedServices: ResolvedExceptionServices =
    useStableValue(resolvedServicesNow);

  /*
   * A `@service:` token names services, and the names resolve against the
   * services the server's search finds for them: until they are in, the
   * token resolves to no service at all. Reading then would query "no such
   * service" and read everything again a moment later with the real ids,
   * so the reads wait for the search instead.
   */
  const isWaitingForServiceNames: boolean =
    (parsedSearch.fieldPredicates[EXCEPTION_SERVICE_COLUMN] || []).length > 0 &&
    serviceNameSearch.isSearching;

  const facetGroups: Record<string, Array<string>> = useMemo(() => {
    const groups: Record<string, Array<string>> = {};
    for (const filter of activeFilters) {
      addToOwnList(groups, filter.facetKey, filter.value);
    }
    return groups;
  }, [activeFilters]);

  /*
   * Chip and typed values on one column are ONE any-of filter, shared by the
   * list, the chart and the facet counts. Written in sequence — as the list
   * used to — a typed `@type:` silently overwrote an exceptionType chip the
   * chart above it was still counting.
   */
  const columnLiterals: Record<string, Array<string>> = useMemo(() => {
    const merged: Record<string, Array<string>> = {};

    const add: (column: string, values: Array<string>) => void = (
      column: string,
      values: Array<string>,
    ): void => {
      for (const value of values) {
        if (!readOwnValue(merged, column)?.includes(value)) {
          addToOwnList(merged, column, value);
        }
      }
    };

    for (const facetKey of Object.keys(facetGroups)) {
      if (
        RESOURCE_FACET_KEYS.has(facetKey) ||
        isExceptionAttributeFacetKey(facetKey) ||
        // What a chip leaves out is read apart (readExceptionExclusions).
        isExcludeFacetKey(facetKey)
      ) {
        continue;
      }
      add(facetKey, facetGroups[facetKey]!);
    }

    for (const column of Object.keys(searchFieldFilters.literals)) {
      add(column, searchFieldFilters.literals[column]!);
    }

    return merged;
  }, [facetGroups, searchFieldFilters]);

  /*
   * What the chips leave out ("Exception Type is not TypeError"), read once
   * for the list, the chart, the class lens and the instance scope (see
   * ExceptionsFacetExclusions). The facet counts read it again per facet,
   * each without its own.
   */
  const exclusions: ExceptionExclusions = useMemo(() => {
    return readExceptionExclusions({ chips: activeFilters });
  }, [activeFilters]);

  /*
   * `class:` tokens, resolved against the ErrorClass vocabulary here rather
   * than compiled into a query, for the same reason `@service:` is: the
   * transports cannot all carry it. See resolveExceptionErrorClasses.
   */
  const resolvedErrorClasses: ResolvedExceptionErrorClasses = useMemo(() => {
    return resolveExceptionErrorClasses(
      parsedSearch.fieldPredicates[EXCEPTION_ERROR_CLASS_COLUMN] || [],
    );
  }, [parsedSearch]);

  /*
   * The ONE clause the `errorClass` column carries, combining every source
   * that has an opinion about it: the class lens, an `errorClass` facet chip,
   * and a typed `class:` token.
   *
   * They are intersected in one place rather than written one after another,
   * which is the whole point of building it here: a column can hold a single
   * clause, so written in sequence whichever ran last would silently win
   * while the other control stayed lit on screen. An empty intersection — the
   * "Issues" lens plus a `user-error` chip — is a real answer and shows an
   * empty list, with both controls visible and either one removable.
   */
  const errorClassClause: string | Includes | IncludesNone | null =
    useMemo(() => {
      /*
       * Canonicalised because a chip stores its value verbatim: the search
       * bar turns `class:User-Error` into a chip out of the raw token, and
       * the column only ever holds the kebab-case spelling.
       */
      const chipValues: Array<string> = (
        columnLiterals[EXCEPTION_ERROR_CLASS_COLUMN] || []
      ).map(canonicalizeExceptionErrorClass);

      // Positive constraints AND together; null means "nobody constrained it".
      let included: Array<string> | null =
        resolvedErrorClasses.includedClasses === null
          ? null
          : [...resolvedErrorClasses.includedClasses];

      if (chipValues.length > 0) {
        included =
          included === null
            ? [...chipValues]
            : included.filter((value: string): boolean => {
                return chipValues.includes(value);
              });
      }

      const excluded: Array<string> = [...resolvedErrorClasses.excludedClasses];

      // The classes a chip leaves out ("Error Class is not User error").
      for (const value of (
        exclusions.columns[EXCEPTION_ERROR_CLASS_COLUMN] || []
      ).map(canonicalizeExceptionErrorClass)) {
        if (!excluded.includes(value)) {
          excluded.push(value);
        }
      }

      if (classScope === "user-errors") {
        const nonActionable: Array<string> = [...NON_ACTIONABLE_ERROR_CLASSES];
        included =
          included === null
            ? nonActionable
            : included.filter((value: string): boolean => {
                return isNonActionableErrorClass(value);
              });
      } else if (classScope === "issues") {
        /*
         * The default is an EXCLUSION, never an allow-list of the classes we
         * consider real. It compiles to `"errorClass" NOT IN ('user-error',
         * 'expected-denial')`, so a row whose class this build has never
         * heard of — written by a newer release, or by a triage runner
         * echoing an LLM — stays in the Issues list; an allow-list would drop
         * exactly those rows, and an exception nobody could classify is the
         * one most likely to be a real bug. (The column is NOT NULL DEFAULT
         * 'unknown' for the same reason: in SQL `NULL NOT IN (...)` is NULL
         * rather than true, so over a nullable column this clause would have
         * hidden every unclassified row instead of showing it.)
         */
        for (const value of NON_ACTIONABLE_ERROR_CLASSES) {
          if (!excluded.includes(value)) {
            excluded.push(value);
          }
        }
      }

      if (resolvedErrorClasses.matchedNothing) {
        return NO_MATCH_ERROR_CLASS;
      }

      if (included !== null) {
        const allowed: Array<string> = included.filter(
          (value: string): boolean => {
            return !excluded.includes(value);
          },
        );

        if (allowed.length === 0) {
          return NO_MATCH_ERROR_CLASS;
        }

        return allowed.length === 1 ? allowed[0]! : new Includes(allowed);
      }

      return excluded.length > 0 ? new IncludesNone(excluded) : null;
    }, [classScope, columnLiterals, resolvedErrorClasses, exclusions]);

  const resourceIds: Array<string> = useMemo(() => {
    const ids: Set<string> = new Set<string>(resolvedServices.serviceIds);
    for (const facetKey of RESOURCE_FACET_KEYS) {
      for (const value of facetGroups[facetKey] || []) {
        ids.add(value);
      }
    }
    return Array.from(ids);
  }, [facetGroups, resolvedServices]);

  // Build query
  /*
   * Instance scope. TelemetryException has no attributes column, and the
   * histogram/facet endpoints take literal lists only — so `attributes.<key>`
   * chips, `@key:value` attribute tokens and any field filter carrying an
   * operator (`@type:Type*`) all resolve against the ClickHouse instance rows
   * first, and the matching fingerprints narrow the list, the chart and the
   * counts together (the same fingerprint join used for fixed entity scope).
   */
  const instanceScope: ExceptionInstanceScope = useMemo(() => {
    const attributePredicates: Dictionary<Array<SearchQueryValue>> = {};

    for (const attributeKey of Object.keys(parsedSearch.attributePredicates)) {
      addToOwnList(
        attributePredicates,
        attributeKey,
        ...(parsedSearch.attributePredicates[attributeKey] || []).map(
          (predicate: SearchValuePredicate): SearchQueryValue => {
            return predicateToQueryValue(predicate);
          },
        ),
      );
    }

    /*
     * An attribute a chip leaves out narrows through the instance rows, as
     * every attribute filter does: the groups have no attributes.
     */
    for (const [attributeKey, values] of Object.entries(
      exclusions.attributes,
    )) {
      addToOwnList(
        attributePredicates,
        attributeKey,
        toExcludedExceptionValue(values),
      );
    }

    const columnPredicates: Dictionary<Array<SearchQueryValue>> = {
      ...searchFieldFilters.operators,
    };

    /*
     * A negated `@service:` cannot ride the `serviceIds` payloads — those
     * only include — so it resolves through the instance query like every
     * other operator.
     */
    if (resolvedServices.excludedServiceIds.length > 0) {
      columnPredicates["primaryEntityId"] = [
        new IncludesNone(resolvedServices.excludedServiceIds),
      ];
    }

    const userScope: ExceptionInstanceScope = mergeExceptionInstanceScopes(
      {
        attributeSelections: getExceptionAttributeSelections({ facetGroups }),
        attributePredicates,
        columnPredicates,
      },
      buildExceptionEntityKeyScope(entityKeysFilter),
    );

    /*
     * ANDed with the host's stored scope, not layered over it: an incident
     * whose monitor matched `exceptionType IN (...)` still means that when
     * the user adds a chip. The merge concatenates per-key predicate lists,
     * which is what makes the two filters intersect rather than the later
     * one silently replacing the earlier.
     */
    return hostScope.hasScope
      ? mergeExceptionInstanceScopes(hostScope.instanceScope, userScope)
      : userScope;
  }, [
    facetGroups,
    parsedSearch,
    searchFieldFilters,
    resolvedServices,
    hostScope,
    entityKeysFilter,
    exclusions,
  ]);

  const instanceScopeKey: string | null = useMemo(() => {
    /*
     * A hosted view ALWAYS resolves, even with nothing to filter on. The very
     * common "any exception in the last 60 seconds" monitor stores only its
     * window, and the window is the scope: the groups to show are the ones
     * that OCCURRED in it. Falling back to the group query's `lastSeenAt`
     * would answer a different question — where each group was last seen
     * anywhere — and silently drop every exception still firing.
     */
    if (!hasExceptionInstanceScope(instanceScope) && !hostScope.isHosted) {
      return null;
    }
    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
    return getExceptionInstanceScopeKey({
      scope: instanceScope,
      windowStartMs: dateRange.startValue.getTime(),
      windowEndMs: dateRange.endValue.getTime(),
    });
  }, [instanceScope, timeRange, hostScope.isHosted]);

  const [scopeResolution, setScopeResolution] = useState<{
    key: string;
    fingerprints: Array<string>;
  } | null>(null);

  useEffect(() => {
    if (!instanceScopeKey) {
      setScopeResolution(null);
      return;
    }

    // A negated `@service:` is part of the scope: resolve it with the names.
    if (isWaitingForServiceNames) {
      return;
    }

    let isCancelled: boolean = false;

    const resolveFingerprints: () => Promise<void> =
      async (): Promise<void> => {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
        if (!projectId) {
          return;
        }

        const dateRange: InBetween<Date> =
          RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

        try {
          const instances: AnalyticsModelListResult<ExceptionInstance> =
            await AnalyticsModelAPI.getList<ExceptionInstance>({
              modelType: ExceptionInstance,
              query: buildExceptionInstanceScopeQuery({
                projectId,
                window: new InBetween<Date>(
                  dateRange.startValue,
                  dateRange.endValue,
                ),
                scope: instanceScope,
              }),
              groupBy: {
                fingerprint: true,
              },
              select: {
                fingerprint: true,
              },
              sort: {
                fingerprint: SortOrder.Ascending,
              },
              limit: MAX_SCOPED_FINGERPRINTS,
              skip: 0,
            });

          if (isCancelled) {
            return;
          }

          const fingerprints: Array<string> = [];
          for (const instance of instances.data || []) {
            const fingerprint: string = instance.fingerprint?.toString() || "";
            if (fingerprint !== "" && !fingerprints.includes(fingerprint)) {
              fingerprints.push(fingerprint);
            }
          }

          setScopeResolution({ key: instanceScopeKey, fingerprints });
        } catch {
          if (!isCancelled) {
            /*
             * Failed resolution keeps the sentinel-narrowed (empty) list
             * rather than quietly showing unfiltered exceptions under an
             * active-looking chip.
             */
            setScopeResolution({ key: instanceScopeKey, fingerprints: [] });
          }
        }
      };

    void resolveFingerprints();

    return () => {
      isCancelled = true;
    };
  }, [instanceScopeKey, instanceScope, timeRange, isWaitingForServiceNames]);

  /*
   * Fingerprints to carry into the histogram/facets payloads — only once
   * the resolution matches the CURRENT selections+window.
   */
  const resolvedScopeFingerprints: Array<string> | null =
    instanceScopeKey && scopeResolution?.key === instanceScopeKey
      ? scopeResolution.fingerprints
      : null;

  /*
   * While the fingerprints for the CURRENT scope are still in flight the list
   * query carries the no-match sentinel, so it would come back empty by
   * design — showing more would be a lie. But rendering that as the empty
   * STATE is a different lie: an incident card would flash "No exceptions
   * found" and then fill in. Report it as loading instead.
   */
  const isResolvingScope: boolean = Boolean(
    instanceScopeKey && scopeResolution?.key !== instanceScopeKey,
  );

  const query: Query<TelemetryException> = useMemo(() => {
    const q: Query<TelemetryException> = {};
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    if (projectId) {
      q.projectId = projectId;
    }

    if (primaryEntityId) {
      q.primaryEntityId = primaryEntityId;
    }

    // Assigned to me: the reader's own, the ones assigned to them by name.
    if (assignedToMe) {
      q.assignToUserId = UserUtil.getUserId();
    }

    /*
     * Split by a scrub rule: each pair once, by its split one, whose page
     * offers Merge Exceptions (ExceptionSplitPairs). A merged pair is left
     * out by the server, as every merged exception is.
     */
    if (splitByScrubRule) {
      (q as Record<string, unknown>)["splitFromTelemetryExceptionId"] =
        new NotNull();
    }

    if (status === "unresolved") {
      q.isResolved = false;
      q.isArchived = false;
    } else if (status === "resolved") {
      q.isResolved = true;
      q.isArchived = false;
    } else if (status === "archived") {
      q.isArchived = true;
    }

    // Facet + search filters on the resource column, as one any-of.
    if (resourceIds.length > 0) {
      (q as Record<string, unknown>)["primaryEntityId"] =
        resourceIds.length === 1 ? resourceIds[0]! : new Includes(resourceIds);
    }

    /*
     * A `@service:` naming no existing service must show NOTHING. Dropping
     * the filter instead answers "exceptions from a service that does not
     * exist" with every exception in the project.
     */
    if (resolvedServices.matchedNothing) {
      (q as Record<string, unknown>)["primaryEntityId"] = NO_MATCH_ENTITY_ID;
    }

    /*
     * Literal column filters (`type:TypeError`, an environment chip). Filters
     * carrying an operator, and every attribute filter, narrow through the
     * fingerprint scope below instead — one filter cannot be split across two
     * stores and still mean one thing.
     */
    for (const column of Object.keys(columnLiterals)) {
      /*
       * errorClass is skipped: it is folded into the class lens below, which
       * intersects a typed / chipped class with the selected segment. Writing
       * it here as well would mean two assignments to one column, and the
       * loser would be a filter still showing as active in the UI.
       */
      if (column === EXCEPTION_ERROR_CLASS_COLUMN) {
        continue;
      }

      const values: Array<string> = columnLiterals[column]!;
      (q as Record<string, unknown>)[column] =
        values.length === 1 ? values[0]! : new Includes(values);
    }

    /*
     * The resolved class clause. Null only when nothing constrained the
     * column — "All" with no chip and no `class:` token.
     *
     * NOTE: this narrows the LIST and the error-class facet (counted from the
     * same Postgres rows), but NOT the chart or the other facet counts: those
     * are aggregated from the ClickHouse ExceptionInstance table, which has
     * no errorClass column because the class lives on the Postgres exception
     * group. See the note in fetchHistogram.
     */
    if (errorClassClause !== null) {
      (q as Record<string, unknown>)[EXCEPTION_ERROR_CLASS_COLUMN] =
        errorClassClause;
    }

    /*
     * Free text is a contains-match on the message — what the histogram and
     * the facet counts have always made of it, and what the placeholder
     * promises. It used to be assigned to `exceptionType` here, an EXACT
     * match on a different column, and assigned AFTER the field loop: typing
     * a word searched the wrong thing AND erased an explicit `@type:` filter
     * the chart above was still applying.
     *
     * Unlike attributes, this needs no cross-store join: TelemetryException
     * carries the group's own `message` column.
     */
    if (parsedSearch.freeText.length > 0) {
      (q as Record<string, unknown>)["message"] = new Search(
        parsedSearch.freeText,
      );
    }

    /*
     * The values the chips leave out, once every filter that keeps rows is
     * on the query: a column that keeps values drops them, as the chart and
     * the counts do (applyExceptionExclusionsToPayload). The class lens
     * already holds the classes left out.
     */
    applyExceptionExclusionsToQuery({
      query: q as Record<string, unknown>,
      exclusions: exclusions,
      skipColumns: [EXCEPTION_ERROR_CLASS_COLUMN],
    });

    /*
     * Scope the list by the selected time range using lastSeenAt so the
     * viewer + histogram share the same window.
     *
     * NOT when any instance scope is active (a hosted query, an attribute or
     * operator filter, or fixed entity keys). The fingerprints below were
     * resolved from instances INSIDE the window, so the group set is already
     * window-correct — and `lastSeenAt` is the group's LAST occurrence
     * anywhere. If the same exception was still firing after a historical
     * range ended, ANDing both clauses would drop it from the list while the
     * histogram and facets still count its in-range occurrence.
     */
    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
    applyExceptionGroupQueryScope({
      query: q,
      window: dateRange,
      instanceScopeKey,
      resolvedFingerprints: resolvedScopeFingerprints,
    });

    return q;
  }, [
    primaryEntityId,
    status,
    assignedToMe,
    splitByScrubRule,
    columnLiterals,
    errorClassClause,
    resourceIds,
    resolvedServices,
    parsedSearch,
    timeRange,
    hostScope,
    instanceScopeKey,
    resolvedScopeFingerprints,
    exclusions,
  ]);

  /*
   * The list's query without its window (ExceptionsCoveringTimeRange): what
   * the covering window is found for, and what the empty state counts
   * outside the window. Keyed by value: the window changing alone leaves it.
   */
  const windowlessQuery: Query<TelemetryException> = useMemo(() => {
    return getWindowlessExceptionsQuery(query);
  }, [query]);
  const windowlessQueryKey: string = useMemo((): string => {
    return JSON.stringify(windowlessQuery);
  }, [windowlessQuery]);
  const windowlessQueryRef: React.MutableRefObject<Query<TelemetryException>> =
    useRef<Query<TelemetryException>>(windowlessQuery);
  windowlessQueryRef.current = windowlessQuery;

  /*
   * Find the window that covers every exception the list matches: when the
   * oldest of them was last seen, and the shortest preset reaching back to
   * it (getCoveringTimeRange). Failing that, the list keeps the window it
   * has, and reads in it.
   */
  useEffect(() => {
    if (!isFindingCoveringRange || isWaitingForServiceNames) {
      return;
    }

    let isCancelled: boolean = false;

    readOldestLastSeenAt(windowlessQueryRef.current)
      .then((oldestLastSeenAt: Date | null): void => {
        if (isCancelled) {
          return;
        }

        setTimeRange(
          getCoveringTimeRange({
            oldestLastSeenAt,
            now: OneUptimeDate.getCurrentDate(),
          }),
        );
        setIsFindingCoveringRange(false);
      })
      .catch((): void => {
        if (!isCancelled) {
          setIsFindingCoveringRange(false);
        }
      });

    return () => {
      isCancelled = true;
    };
  }, [isFindingCoveringRange, isWaitingForServiceNames, windowlessQueryKey]);

  /*
   * With Split by a scrub rule on, the chart and the facet counts read the
   * split exceptions' occurrences only, by their fingerprints
   * (readSplitExceptionFingerprints): read once, the first time it is on.
   * Null until they are in.
   */
  const [splitFingerprints, setSplitFingerprints] =
    useState<Array<string> | null>(null);
  /*
   * Why they could not be read, and for which list (its query): the chart
   * and the facet counts say so in their own places, with Try again, and
   * they are read again on the list's next change - a filter, the status,
   * the time range, the toggle off and on - or on Try again (#11116). They
   * were read once a page load: a failure left the chart counting nothing
   * until the page was loaded again.
   */
  const [splitFingerprintsFailure, setSplitFingerprintsFailure] = useState<{
    error: TelemetryLoadError;
    query: Query<TelemetryException>;
  } | null>(null);
  /*
   * Try again asked for them while the list is the one they failed for:
   * read again without holding the list, which needs them not - the chart
   * and the facet counts wait meanwhile, and follow them.
   */
  const [isRetryingSplitFingerprints, setIsRetryingSplitFingerprints] =
    useState<boolean>(false);

  // That failure, while the list it was for is the one shown.
  const splitScopeError: TelemetryLoadError | undefined =
    splitByScrubRule &&
    splitFingerprintsFailure &&
    splitFingerprintsFailure.query === query
      ? splitFingerprintsFailure.error
      : undefined;

  useEffect(() => {
    if (!splitByScrubRule || splitFingerprints !== null) {
      return;
    }

    // Failed for this list: read again only when asked (Try again).
    if (splitScopeError && !isRetryingSplitFingerprints) {
      return;
    }

    let isCancelled: boolean = false;

    void readSplitExceptionFingerprints()
      .then((fingerprints: Array<string>): void => {
        if (!isCancelled) {
          setSplitFingerprintsFailure(null);
          setIsRetryingSplitFingerprints(false);
          setSplitFingerprints(fingerprints);
        }
      })
      .catch((err: unknown): void => {
        if (!isCancelled) {
          setSplitFingerprintsFailure({
            error: TelemetryLoadErrorUtil.fromError(err),
            query,
          });
          setIsRetryingSplitFingerprints(false);
        }
      });

    return () => {
      isCancelled = true;
    };
  }, [
    splitByScrubRule,
    splitFingerprints,
    splitScopeError,
    isRetryingSplitFingerprints,
    query,
  ]);

  /*
   * The reads wait for them - but not while the list shown is the one they
   * failed for: the list goes out (it is narrowed by its own column), and
   * the chart and the facets say why they have nothing. A change of the
   * list reads them again, and holds its reads until they are in.
   */
  const isResolvingSplitScope: boolean =
    splitByScrubRule && splitFingerprints === null && !splitScopeError;

  /*
   * The fingerprints the chart and the facet counts read occurrences of
   * (getOccurrenceFingerprints): the instance scope's, within the split
   * exceptions' while Split by a scrub rule is on. Null when neither
   * narrows them.
   */
  const occurrenceFingerprints: Array<string> | null = useMemo(() => {
    return getOccurrenceFingerprints({
      scopeFingerprints: instanceScopeKey
        ? resolvedScopeFingerprints || []
        : null,
      splitFingerprints: splitByScrubRule ? splitFingerprints || [] : null,
    });
  }, [
    instanceScopeKey,
    resolvedScopeFingerprints,
    splitByScrubRule,
    splitFingerprints,
  ]);

  /*
   * Whether the reads below wait (issue #4709): for the service names a
   * `@service:` token resolves against, for the fingerprints of the
   * instance scope, or for the split exceptions'. Read before, the list,
   * the chart, the facets and the error-class counts each went out once
   * with a stand-in (every service, the no-match sentinel) and once more a
   * moment later with the answer. Now each goes out once, with it.
   */
  const holdsReads: boolean =
    isWaitingForServiceNames ||
    isResolvingScope ||
    isResolvingSplitScope ||
    isFindingCoveringRange;

  /*
   * How many of the list's exceptions a scrub rule split - the list's own
   * query with the filter on (countSplitExceptionsInList) - counted again
   * whenever that query changes, once the list's read goes out, as the
   * Error Class counts are: the toggle says what turning it on lists
   * (#11116). Only while the toggle is offered - the project has a pair,
   * or a link or a view turned it on - so a project with none, nearly
   * every one, is never counted again as its list changes.
   */
  const countsSplitExceptionsInList: boolean =
    offersSplitFilter &&
    (splitByScrubRule || projectHasSplitExceptions === true);

  useEffect(() => {
    if (!countsSplitExceptionsInList || holdsReads) {
      return;
    }

    let isCancelled: boolean = false;

    setIsCountingSplitExceptions(true);

    void countSplitExceptionsInList(query).then(
      (count: number | null): void => {
        if (!isCancelled) {
          setSplitExceptionCount(count);
          setHasSplitExceptionCountFailed(count === null);
          setIsCountingSplitExceptions(false);
        }
      },
    );

    return () => {
      isCancelled = true;
    };
  }, [countsSplitExceptionsInList, holdsReads, query]);

  /*
   * The Exceptions pages' first steps: shown while the list is empty, nothing
   * the reader set narrows it, and the project has no exception at all
   * (asked once, useProjectHasExceptions). Empty means a read came back with
   * no rows: judged before the first one, every page load asked, rows or not.
   */
  const isUnnarrowedEmptyList: boolean = showsTelemetryFirstSteps({
    hasFirstSteps: Boolean(props.offersSetupWhenEmpty),
    isEmpty:
      hasListAnswered &&
      !isLoading &&
      !holdsReads &&
      !error &&
      exceptions.length === 0,
    filterCount: activeFilters.length,
    searchText: submittedSearch,
  });

  const projectHasExceptions: boolean | null = useProjectHasExceptions(
    isUnnarrowedEmptyList,
  );

  /*
   * An empty list whose window is all that hides what it matches: the list
   * reads by `lastSeenAt` in the window, so the same query without it counts
   * what lies outside (#13131). Not for a view its host scopes to a moment
   * (an incident's), nor one an instance scope narrows: there the window
   * picks the occurrences, not a clause the query could drop.
   *
   * Judged on the answer for the list's own query (listQuery). Judged on the
   * last list's, a change of an empty list - a filter, the status, Split by
   * a scrub rule - counted the new query before its read went out, and then
   * again once that read came back empty.
   */
  const isEmptyInItsWindow: boolean =
    !hostOwnsView &&
    !instanceScopeKey &&
    listQuery === query &&
    !isLoading &&
    !holdsReads &&
    !error &&
    // None at all in the window: a page past the last is empty too.
    totalCount === 0 &&
    exceptions.length === 0;

  useEffect(() => {
    if (!isEmptyInItsWindow) {
      setCountOutsideWindow(0);
      return;
    }

    let isCancelled: boolean = false;

    ModelAPI.count<TelemetryException>({
      modelType: TelemetryException,
      query: windowlessQueryRef.current,
    })
      .then((count: number): void => {
        if (!isCancelled) {
          setCountOutsideWindow(count);
        }
      })
      .catch((): void => {
        // Best effort: the empty state then says what it always did.
        if (!isCancelled) {
          setCountOutsideWindow(0);
        }
      });

    return () => {
      isCancelled = true;
    };
  }, [isEmptyInItsWindow, windowlessQueryKey]);

  // Widen Time Range: the window covering every exception the list matches.
  const widenToCoveringRange: () => void = useCallback((): void => {
    setCountOutsideWindow(0);
    setPage(1);
    setIsFindingCoveringRange(true);
  }, []);

  /*
   * The addresses the search also matched by the project's IP Address Hash
   * token (#10418): the texts the list compares on an exception's message,
   * and its occurrences' attributes and columns, asked about only when one
   * holds an address. The list says so above its results.
   */
  const hashedAddressSearchTexts: Array<string> = useMemo((): Array<string> => {
    return [
      ...getHashedAddressSearchTexts(query, HashedAddressSignal.Exceptions),
      ...getHashedAddressSearchTexts(
        {
          ...instanceScope.columnPredicates,
          attributes: instanceScope.attributePredicates,
        },
        HashedAddressSignal.Exceptions,
      ),
      ...Object.values(instanceScope.attributeSelections).flat(),
    ];
  }, [query, instanceScope]);

  const hashedAddresses: Array<string> = useHashedAddressSearch({
    signal: HashedAddressSignal.Exceptions,
    texts: hashedAddressSearchTexts,
  });

  /*
   * Bumped by every read of the list, when the list it was sent for is no
   * longer the one shown (below), and on unmount: a read's answer - its
   * rows, their total, why it failed - lands only while no newer read has
   * started (#13476). Two reads out at once, after two quick filter
   * changes, landed in the order they came back: the older one, landing
   * last, put its rows for a filter no longer selected over the newer
   * list's, or its error.
   */
  const listReadSequenceRef: React.MutableRefObject<number> = useRef<number>(0);

  // Fetch exceptions
  const fetchExceptions: () => Promise<void> = useCallback(async () => {
    const sequence: number = ++listReadSequenceRef.current;
    const isNewest: () => boolean = (): boolean => {
      return listReadSequenceRef.current === sequence;
    };
    // The list is read again at another page: its loader stays up for it.
    let isReadElsewhere: boolean = false;

    setIsLoading(true);
    setError("");
    const readWindow: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
    try {
      const result: ModelListResult<TelemetryException> =
        await ModelAPI.getList({
          modelType: TelemetryException,
          query,
          limit: pageSize,
          skip: (page - 1) * pageSize,
          // The columns a row draws and its menus read (ExceptionListRead).
          select: EXCEPTION_LIST_SELECT,
          sort: getExceptionListSortOrder(sort) as never,
        });

      if (!isNewest()) {
        return;
      }

      // A page past the end is empty: the last one with rows is read instead.
      const pageToReadInstead: number | undefined =
        PaginationUtil.getPageBeforeEmptyPage({
          currentPageNumber: page,
          itemsOnPage: pageSize,
          itemsOnCurrentPage: (result.data || []).length,
          totalItemsCount: result.count,
        });

      if (pageToReadInstead !== undefined) {
        isReadElsewhere = true;
        setPage(pageToReadInstead);
        return;
      }

      setExceptions(result.data || []);
      setListWindow(readWindow);
      setListQuery(query);
      setTotalCount(result.count);
      setHasListAnswered(true);
    } catch (err) {
      if (!isNewest()) {
        return;
      }

      setError(API.getFriendlyMessage(err));
    } finally {
      // Only the newest read ends the loading: the list waits for its answer.
      if (isNewest() && !isReadElsewhere) {
        setIsLoading(false);
      }
    }
  }, [query, page, pageSize, sort, timeRange]);

  /*
   * The read of the list as it is now. A row's Resolve, Archive or Assign
   * to me reads the list again once its write is back, from the render it
   * was clicked in: had a filter moved the list on meanwhile, that render's
   * read, the newest, would put the last list's rows back.
   */
  const fetchExceptionsRef: React.MutableRefObject<() => Promise<void>> =
    useRef<() => Promise<void>>(fetchExceptions);
  fetchExceptionsRef.current = fetchExceptions;

  /*
   * The page's affected users and trend charts, in one request once its
   * rows are in (ExceptionListStatsReader). Best effort: the rows show
   * without them if it fails.
   */
  useEffect(() => {
    const request: JSONObject | null = listWindow
      ? buildExceptionListStatsRequest({ exceptions, window: listWindow })
      : null;

    if (!request) {
      setListStats(null);
      setIsListStatsLoading(false);
      return;
    }

    let isCancelled: boolean = false;
    setIsListStatsLoading(true);

    postApi(EXCEPTION_LIST_STATS_ROUTE, request)
      .then((response: HTTPResponse<JSONObject>): void => {
        if (!isCancelled) {
          setListStats(readExceptionListStatsById(response.data));
        }
      })
      .catch((): void => {
        if (!isCancelled) {
          setListStats(null);
        }
      })
      .finally((): void => {
        if (!isCancelled) {
          setIsListStatsLoading(false);
        }
      });

    return () => {
      isCancelled = true;
    };
  }, [exceptions, listWindow]);

  /*
   * Which of the page's rows are one of a pair a scrub rule split (#10897),
   * read once its rows are in: two small reads (ExceptionSplitPairs). Best
   * effort: the rows show without Split when they fail.
   */
  useEffect(() => {
    if (exceptions.length === 0) {
      setSplitPairIds(new Set<string>());
      return;
    }

    let isCancelled: boolean = false;

    void readSplitPairExceptionIds(exceptions).then(
      (ids: Set<string>): void => {
        if (!isCancelled) {
          setSplitPairIds(ids);
        }
      },
    );

    return () => {
      isCancelled = true;
    };
  }, [exceptions]);

  useEffect(() => {
    if (!holdsReads) {
      void fetchExceptions();
    }

    /*
     * The list changed - its query, page, size or order - or its reads are
     * held, or the viewer is gone: a read still out is for a list no longer
     * shown, and its answer is dropped, as the Split toggle's count and the
     * Error Class counts drop theirs (isCancelled), even while the new
     * list's read waits to go out.
     */
    return () => {
      listReadSequenceRef.current++;
    };
  }, [fetchExceptions, holdsReads]);

  /*
   * The chart's reads, numbered as the list's are (listReadSequenceRef):
   * only the newest lands its bars, or says why it has none, and ends the
   * chart's loading (#13476).
   */
  const histogramReadSequenceRef: React.MutableRefObject<number> =
    useRef<number>(0);

  // Fetch histogram (occurrences over time, split by handled/unhandled)
  const fetchHistogram: () => Promise<void> = useCallback(async () => {
    const sequence: number = ++histogramReadSequenceRef.current;
    const isNewest: () => boolean = (): boolean => {
      return histogramReadSequenceRef.current === sequence;
    };

    setHistogramLoading(true);

    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
    const bucketSizeInMinutes: number = computeBucketSizeInMinutes(
      dateRange.startValue,
      dateRange.endValue,
    );

    // A bar of a day starts at the reader's midnight (#7923).
    const histogramTimezone: Timezone | undefined =
      getHistogramRequestTimezone();

    const payload: JSONObject = {
      startTime: dateRange.startValue.toISOString(),
      endTime: dateRange.endValue.toISOString(),
      bucketSizeInMinutes,
      ...(histogramTimezone ? { timezone: histogramTimezone } : {}),
    };

    /*
     * The chart reads the SAME filters as the list — chips and search
     * unioned per column, resource keys unioned into one serviceIds list
     * (they all filter the underlying `primaryEntityId` column), and the
     * prop-level scope on top.
     */
    const histogramResourceIds: Array<string> = [...resourceIds];
    if (
      primaryEntityId &&
      !histogramResourceIds.includes(primaryEntityId.toString())
    ) {
      histogramResourceIds.push(primaryEntityId.toString());
    }
    if (resolvedServices.matchedNothing) {
      payload["serviceIds"] = [NO_MATCH_ENTITY_ID];
    } else if (histogramResourceIds.length > 0) {
      payload["serviceIds"] = histogramResourceIds;
    }
    if (columnLiterals["exceptionType"]) {
      payload["exceptionTypes"] = columnLiterals["exceptionType"];
    }
    if (columnLiterals["environment"]) {
      payload["environments"] = columnLiterals["environment"];
    }
    if (parsedSearch.freeText.length > 0) {
      payload["messageSearchText"] = parsedSearch.freeText;
    }
    // What the chips leave out, by the list's own rule.
    applyExceptionExclusionsToPayload(payload, exclusions);
    /*
     * The class lens is deliberately NOT sent, because there is nowhere to
     * send it: this endpoint aggregates ClickHouse ExceptionInstance rows and
     * the fault class is a column on the Postgres exception GROUP, so the
     * chart has no class dimension. The `fingerprints` escape hatch below
     * cannot carry it either — that list is capped at
     * MAX_SCOPED_FINGERPRINTS, and "every group that is an issue" is not a
     * bounded list.
     *
     * So the chart counts occurrences of every class while the list under it
     * shows one lens. That is the known cost of the storage split, and it is
     * part of why the lens is a labelled control the user can see rather than
     * a silent default. Carrying errorClass onto the instance rows at ingest
     * is what would close it.
     */

    /*
     * Instance scope: the endpoint has no attribute dimension and takes
     * literal lists only, but it accepts `fingerprints` — the resolved scope
     * is what carries an attribute or wildcard filter to the chart. So does
     * Split by a scrub rule, which the occurrences know nothing of: the
     * split exceptions' fingerprints (getOccurrenceFingerprints), a bounded
     * list unlike the class lens's, so the chart counts what the list lists.
     */
    if (occurrenceFingerprints) {
      payload["fingerprints"] =
        occurrenceFingerprints.length > 0
          ? occurrenceFingerprints
          : [NO_MATCH_FINGERPRINT];
    }

    try {
      const response: HTTPResponse<JSONObject> = await postApi(
        "/telemetry/exceptions/histogram",
        payload,
      );

      if (!isNewest()) {
        return;
      }

      const buckets: Array<HistogramBucket> = (response.data["buckets"] ||
        []) as unknown as Array<HistogramBucket>;
      setHistogramBuckets(buckets);
      setHistogramBucketIntervalMs(bucketSizeInMinutes * 60 * 1000);
      setHistogramBucketTimezone(
        readHistogramBucketTimezone(response.data["bucketTimezone"]),
      );
      setHistogramError(undefined);
    } catch (err) {
      if (!isNewest()) {
        return;
      }

      // Non-critical: the chart's own card says why it has no bars.
      setHistogramBuckets([]);
      setHistogramBucketIntervalMs(undefined);
      setHistogramBucketTimezone(undefined);
      setHistogramError(TelemetryLoadErrorUtil.fromError(err));
    } finally {
      // Only the newest read ends the loading: the chart waits for its answer.
      if (isNewest()) {
        setHistogramLoading(false);
      }
    }
  }, [
    timeRange,
    columnLiterals,
    resourceIds,
    resolvedServices,
    parsedSearch,
    primaryEntityId,
    occurrenceFingerprints,
    exclusions,
  ]);

  /*
   * The chart, read by one rule: by its effect below, and by every read of
   * it again - Refresh, a row's Resolve or Archive, the end of a bulk run,
   * Try again (#13499). A held read goes out by itself once what it waits
   * for is in. While the split exceptions' fingerprints could not be read
   * for this list, the chart's card says so, with Try again, rather than
   * counting nothing as if there were nothing (#11116). Refresh, a row's
   * action and the end of a bulk run used to read it anyway, with the
   * no-match fingerprint, and the empty chart that came back took the
   * error's place.
   */
  const readHistogram: () => void = useCallback((): void => {
    if (holdsReads) {
      return;
    }

    if (splitScopeError) {
      setHistogramBuckets([]);
      setHistogramBucketIntervalMs(undefined);
      setHistogramBucketTimezone(undefined);
      setHistogramError(
        isRetryingSplitFingerprints ? undefined : splitScopeError,
      );
      setHistogramLoading(isRetryingSplitFingerprints);
      return;
    }

    void fetchHistogram();
  }, [
    fetchHistogram,
    holdsReads,
    splitScopeError,
    isRetryingSplitFingerprints,
  ]);

  // The chart's read as it is now, for a row's action (fetchExceptionsRef).
  const readHistogramRef: React.MutableRefObject<() => void> =
    useRef<() => void>(readHistogram);
  readHistogramRef.current = readHistogram;

  useEffect(() => {
    readHistogram();

    /*
     * As the list's: once the chart changes, its reads are held or the
     * viewer is gone, a read still out is for a chart no longer shown, and
     * its answer is dropped.
     */
    return () => {
      histogramReadSequenceRef.current++;
    };
  }, [readHistogram]);

  // Histogram series (handled/unhandled) — colored per level
  const histogramSeries: Array<HistogramSeriesOption> = useMemo(() => {
    return [
      {
        key: "unhandled",
        label: "Unhandled",
        color: EXCEPTION_SERIES_COLORS["unhandled"]!,
      },
      {
        key: "handled",
        label: "Handled",
        color: EXCEPTION_SERIES_COLORS["handled"]!,
      },
    ];
  }, []);

  // Histogram drag-to-zoom
  const handleHistogramTimeRangeSelect: (start: Date, end: Date) => void =
    useCallback((start: Date, end: Date) => {
      setTimeRange({
        range: TimeRange.CUSTOM,
        startAndEndDate: new InBetween<Date>(start, end),
      });
      setPage(1);
    }, []);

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
       * 2.11 so they stay grouped under Service and above Exception Type.
       * Each folds away while empty. Each value is named by the server's
       * facet displayName, read from Postgres by its id.
       */
      ...buildResourceFacetConfigs({
        basePriority: 2,
      }),
      {
        key: "exceptionType",
        title: "Exception Type",
        priority: 6,
      },
      {
        key: "environment",
        title: "Environment",
        priority: 7,
      },
      /*
       * Last on purpose: the segmented control above the list is the primary
       * way to move between lenses, and this facet is the breakdown behind it
       * — "how much is the Issues lens hiding, and of what".
       */
      {
        key: EXCEPTION_ERROR_CLASS_COLUMN,
        title: "Error Class",
        valueDisplayMap: ERROR_CLASS_DISPLAY_NAMES,
        priority: 8,
      },
    ];
  }, [services, translator.language]);

  /*
   * The facets' reads, numbered as the list's are (listReadSequenceRef):
   * only the newest lands its counts, or says why it has none, and ends the
   * sidebar's loading (#13476).
   */
  const facetReadSequenceRef: React.MutableRefObject<number> =
    useRef<number>(0);

  /*
   * Fetch facets from the backend. Counts come from ClickHouse aggregation
   * over the current time window; resource facet values are resolved from
   * the Postgres source-of-truth so every project resource appears in the
   * sidebar (and search hits the full list, not just the loaded subset).
   */
  const fetchFacets: () => Promise<void> = useCallback(async () => {
    const sequence: number = ++facetReadSequenceRef.current;
    const isNewest: () => boolean = (): boolean => {
      return facetReadSequenceRef.current === sequence;
    };

    setFacetLoading(true);

    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

    const facetSearchTextActive: Record<string, string> = {};
    for (const [key, val] of Object.entries(facetSearchText)) {
      if (val && val.trim().length > 0) {
        facetSearchTextActive[key] = val.trim();
      }
    }

    /*
     * The same filters the list and the chart read (see fetchHistogram) —
     * facet counts that disagree with the list are how a user learns not to
     * trust either. A facet the reader chose a value in is counted without
     * its own selection, in a request of its own, so the types,
     * environments or services beside the checked one stay listed with
     * their counts and a second can be checked (FacetCountPlan).
     */
    const payloadOf: (part: FacetCountRequestPart) => JSONObject = (
      part: FacetCountRequestPart,
    ): JSONObject => {
      const omit: string | null = part.withoutSelectionOf;
      const payload: JSONObject = {
        startTime: dateRange.startValue.toISOString(),
        endTime: dateRange.endValue.toISOString(),
        facetKeys: [...part.facetKeys],
      };

      const facetResourceIds: Array<string> = getExceptionFacetServiceIds({
        typedServiceIds: resolvedServices.serviceIds,
        facetGroups: facetGroups,
        resourceFacetKeys: RESOURCE_FACET_KEYS,
        pageEntityId: primaryEntityId?.toString(),
        omitFacetKey: omit,
      });
      if (
        resolvedServices.matchedNothing &&
        omit !== EXCEPTIONS_SERVICE_FACET_KEY
      ) {
        payload["serviceIds"] = [NO_MATCH_ENTITY_ID];
      } else if (facetResourceIds.length > 0) {
        payload["serviceIds"] = facetResourceIds;
      }
      if (columnLiterals["exceptionType"] && omit !== "exceptionType") {
        payload["exceptionTypes"] = columnLiterals["exceptionType"];
      }
      if (columnLiterals["environment"] && omit !== "environment") {
        payload["environments"] = columnLiterals["environment"];
      }
      if (parsedSearch.freeText.length > 0) {
        payload["messageSearchText"] = parsedSearch.freeText;
      }
      // What the chips leave out - all but the counted facet's own.
      applyExceptionExclusionsToPayload(
        payload,
        readExceptionExclusions({ chips: activeFilters, omitFacetKey: omit }),
      );
      if (Object.keys(facetSearchTextActive).length > 0) {
        payload["facetSearchText"] = facetSearchTextActive;
      }
      /*
       * The instance scope and Split by a scrub rule narrow the facet
       * counts too (see fetchHistogram).
       */
      if (occurrenceFingerprints) {
        payload["fingerprints"] =
          occurrenceFingerprints.length > 0
            ? occurrenceFingerprints
            : [NO_MATCH_FINGERPRINT];
      }

      return payload;
    };

    const parts: Array<FacetCountRequestPart> = planFacetCountRequests({
      facetKeys: EXCEPTIONS_EXPLORER_FACET_KEYS,
      selectedFacetKeys: getExceptionChosenFacetKeys(activeFilters),
    });

    try {
      const answer: FacetCountAnswer = await askFacetCounts(
        parts,
        (part: FacetCountRequestPart): Promise<HTTPResponse<JSONObject>> => {
          return postApi("/telemetry/exceptions/facets", payloadOf(part));
        },
      );

      if (!isNewest()) {
        return;
      }

      setFacetData(answer.facets);
      setTimedOutFacets(answer.timedOutFacets);
      setFailedFacets(answer.failedFacets || {});
      setFacetError(undefined);
    } catch (err) {
      if (!isNewest()) {
        return;
      }

      // Non-critical: the sidebar says why the facets are missing.
      setFacetData({});
      setTimedOutFacets([]);
      setFailedFacets({});
      setFacetError(TelemetryLoadErrorUtil.fromError(err));
    } finally {
      /*
       * Only the newest read ends the loading and counts as the facets'
       * answer, which lets the chips' names be looked up
       * (haveFacetsAnswered): an older one's names never reach the sidebar.
       */
      if (isNewest()) {
        setFacetLoading(false);
        setHaveFacetsAnswered(true);
      }
    }
  }, [
    timeRange,
    columnLiterals,
    facetGroups,
    activeFilters,
    resolvedServices,
    parsedSearch,
    primaryEntityId,
    facetSearchText,
    occurrenceFingerprints,
  ]);

  useEffect(() => {
    if (!holdsReads) {
      // As the chart: the sidebar says its counts could not load (#11116).
      if (splitScopeError) {
        setFacetData({});
        setTimedOutFacets([]);
        setFailedFacets({});
        setFacetError(
          isRetryingSplitFingerprints ? undefined : splitScopeError,
        );
        setFacetLoading(isRetryingSplitFingerprints);
        setHaveFacetsAnswered(true);
      } else {
        void fetchFacets();
      }
    }

    /*
     * As the list's: once the facets change, their reads are held or the
     * viewer is gone, a read still out is for a sidebar no longer shown,
     * and its answer is dropped.
     */
    return () => {
      facetReadSequenceRef.current++;
    };
  }, [fetchFacets, holdsReads, splitScopeError, isRetryingSplitFingerprints]);

  const [errorClassFacetValues, setErrorClassFacetValues] = useState<
    Array<FacetValue>
  >([]);

  /*
   * The same query the list runs, minus the class clause.
   *
   * Counting the classes UNDER the lens would make the facet useless: from
   * inside "Issues" it would report "User error 0" and the drawer the lens
   * sweeps into would look empty. Every other filter still applies, so the
   * breakdown describes the slice the user is actually looking at.
   */
  const errorClassFacetQuery: Query<TelemetryException> = useMemo(() => {
    const scopeless: Query<TelemetryException> = { ...query };
    delete (scopeless as Record<string, unknown>)[EXCEPTION_ERROR_CLASS_COLUMN];
    return scopeless;
  }, [query]);

  /*
   * The error-class facet is counted here rather than by
   * /telemetry/exceptions/facets like every other facet, because that
   * endpoint aggregates the ClickHouse ExceptionInstance table and the fault
   * class is a column on the Postgres exception GROUP. Asked for this facet
   * it would fall through to its attributes-map branch and answer "No values
   * found" forever. Counting the same Postgres rows the list reads is also
   * the only way these numbers can agree with it.
   *
   * One grouped count of those rows by class, on the same cadence as the
   * list fetch beside them, where it was a count a class (#12442).
   */
  useEffect(() => {
    if (holdsReads) {
      return;
    }

    let isCancelled: boolean = false;

    const loadErrorClassCounts: () => Promise<void> =
      async (): Promise<void> => {
        try {
          const groups: CountByGroupResult =
            await ModelAPI.countByGroup<TelemetryException>({
              modelType: TelemetryException,
              query: errorClassFacetQuery,
              groupBy: EXCEPTION_ERROR_CLASS_GROUP_BY,
            });

          if (isCancelled) {
            return;
          }

          setErrorClassFacetValues(getErrorClassFacetValues(groups.groups));
        } catch {
          // Facets are non-critical; an empty section beats a broken page.
          if (!isCancelled) {
            setErrorClassFacetValues([]);
          }
        }
      };

    void loadErrorClassCounts();

    return () => {
      isCancelled = true;
    };
  }, [errorClassFacetQuery, holdsReads]);

  /*
   * The backend facets plus the one this component counts itself. Merged
   * here rather than into `facetData` state so a facet refetch cannot drop
   * the class counts, and a class recount cannot drop the rest.
   *
   * Nothing at all while the backend's first answer is still to come (the
   * reads held for a `@service:` token's names or the instance scope's
   * fingerprints, issue #4709, or a facet read retried after it failed).
   * The sidebar reads a facet key as an answer: the class key handed over
   * on its own made it list every facet as "No values in this time range"
   * while the explorer was still loading, where it now shows its loader.
   */
  const mergedFacetData: FacetData = useMemo(() => {
    if (Object.keys(facetData).length === 0 && (facetLoading || holdsReads)) {
      return {};
    }

    return {
      ...facetData,
      [EXCEPTION_ERROR_CLASS_COLUMN]: errorClassFacetValues,
    };
  }, [facetData, errorClassFacetValues, facetLoading, holdsReads]);

  /*
   * Put a value in exactly one state: kept (a click, a picked `key:value`)
   * or left out (a facet row's minus: "Exception Type is not TypeError").
   * A value in the other state moves; asking for the state it is already in
   * changes nothing. The sidebar takes a checked or excluded value off
   * through handleRemoveFilter, the chip's own x.
   */
  const chooseFacetValue: (
    facetKey: string,
    value: string,
    state: FacetChoiceState,
  ) => void = useCallback(
    (facetKey: string, value: string, state: FacetChoiceState) => {
      const config: FacetConfig | undefined = facetConfigs.find(
        (c: FacetConfig): boolean => {
          return c.key === facetKey;
        },
      );
      const displayKey: string = config?.title || facetKey;
      /*
       * The server's resolved name is the fallback for a resource the
       * client-side list (capped per project) never loaded.
       */
      const displayValue: string = getExceptionFacetIncludeDisplayValue({
        value,
        config,
        facetValues: mergedFacetData[facetKey],
      });
      setActiveFilters((prev: Array<ActiveFilter>): Array<ActiveFilter> => {
        return chooseFacetValueInChips(
          prev,
          facetKey,
          value,
          state,
          (chipKey: string): ActiveFilter => {
            return { facetKey: chipKey, value, displayKey, displayValue };
          },
        );
      });
      setPage(1);
    },
    [facetConfigs, mergedFacetData],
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
    useCallback((facetKey: string, value: string) => {
      setActiveFilters((prev: Array<ActiveFilter>): Array<ActiveFilter> => {
        return prev.filter((f: ActiveFilter): boolean => {
          return !(f.facetKey === facetKey && f.value === value);
        });
      });
      setPage(1);
    }, []);

  const handleClearAllFilters: () => void = useCallback(() => {
    setActiveFilters([]);
    setPage(1);
  }, []);

  /*
   * Every chip that names a telemetry entity by id — the page scope, the
   * host's stored scope and the user's own chips — resolved in ONE lookup.
   * primaryEntityId is polymorphic, and the Service list this viewer loads
   * cannot name a RUM application, a host beyond the per-project cap, or the
   * projectId "Unknown Service" bucket; without this those chips read
   * "Service: 84858d6c-…".
   */
  const scopeEntityId: string | undefined = primaryEntityId?.toString();

  const entityChipRefs: Array<ExceptionEntityChipRef> = useMemo(() => {
    return [...hostScope.chips, ...activeFilters].map(
      (chip: ExceptionEntityChipRef): ExceptionEntityChipRef => {
        // A resource left out (`!primaryEntityId`) is named like one kept.
        return { facetKey: getBaseFacetKey(chip.facetKey), value: chip.value };
      },
    );
  }, [hostScope, activeFilters]);

  const facetDisplayNames: Record<
    string,
    Record<string, string>
  > = useMemo(() => {
    return buildExceptionFacetDisplayNames(mergedFacetData);
  }, [mergedFacetData]);

  /*
   * Ids a chip's own facet already names (the loaded lists, the server facet
   * names). Sending those to the resolver would add a request on every
   * Service Exceptions mount for a name that is already on screen.
   */
  const knownEntityChipIds: ExceptionKnownChipIds = useMemo(() => {
    return buildExceptionKnownChipIds({ facetConfigs, facetDisplayNames });
  }, [facetConfigs, facetDisplayNames]);

  const entityChipIds: Array<string> = useMemo(() => {
    return collectExceptionEntityChipIds({
      scopeEntityId,
      scopeEntityType: props.scopeEntityType,
      chips: entityChipRefs,
      knownIds: knownEntityChipIds,
      isKnownIdsPending: !haveFacetsAnswered,
    });
  }, [
    scopeEntityId,
    props.scopeEntityType,
    entityChipRefs,
    knownEntityChipIds,
    haveFacetsAnswered,
  ]);

  const entityTypeHints: Record<string, ServiceType> = useMemo(() => {
    return buildExceptionEntityTypeHints({
      scopeEntityId,
      scopeEntityType: props.scopeEntityType,
      chips: entityChipRefs,
    });
  }, [scopeEntityId, props.scopeEntityType, entityChipRefs]);

  /*
   * The names, and the ids every read answered nothing for: a chip a link
   * or a saved view brought naming a deleted service reads "No longer
   * available", never its id (#11213).
   */
  const entityLookup: TelemetryEntityLookup = useTelemetryEntityLookup(
    entityChipIds,
    { typeHints: entityTypeHints },
  );
  const entityNames: TelemetryEntityNameMap = entityLookup.names;

  /*
   * Read-only chips for prop-level scoping (e.g. service view page), merged
   * with user-added chips. Display labels are re-derived on every render so
   * URL-restored chips (which only carry facetKey/value) still render the
   * human-readable label once services/hosts/entity names load. See
   * Utils/ExceptionsEntityChipDisplay for the precedence.
   */
  const mergedActiveFilters: Array<ActiveFilter> = useMemo(() => {
    const resolveDisplay: (chip: ActiveFilter) => ActiveFilter = (
      chip: ActiveFilter,
    ) => {
      /*
       * A chip that leaves its value out is named as the chip that keeps
       * it would be, and keeps its own key: the chip row says it excludes.
       */
      if (isExcludeFacetKey(chip.facetKey)) {
        return {
          ...resolveDisplay({
            ...chip,
            facetKey: getBaseFacetKey(chip.facetKey),
          }),
          facetKey: chip.facetKey,
        };
      }
      const config: FacetConfig | undefined = facetConfigs.find(
        (c: FacetConfig): boolean => {
          return c.key === chip.facetKey;
        },
      );
      return resolveExceptionChipDisplay({
        chip,
        config,
        entityNames,
        facetDisplayNames: facetDisplayNames[chip.facetKey],
        scopeEntityId,
        scopeEntityType: props.scopeEntityType,
        notFound: entityLookup.notFound,
      });
    };

    const base: Array<ActiveFilter> = [];
    if (primaryEntityId) {
      base.push(
        resolveDisplay({
          facetKey: "primaryEntityId",
          value: primaryEntityId.toString(),
          displayKey: "Service",
          displayValue: primaryEntityId.toString(),
          readOnly: true,
        }),
      );
    }
    /*
     * The page's entity-key scope (an Inventory item's own key). It narrows
     * the list through the instance scope and used to have no chip at all,
     * so a filtered list read like every exception in the window.
     *
     * Deliberately NOT sent through resolveDisplay: the page already named
     * the entity ("Kubernetes Pod: checkout-7d9f"), and that path hands the
     * chip key to whichever facet config shares its facetKey. Keys the host's
     * stored scope already shows are skipped by the builder.
     */
    base.push(
      ...buildExceptionLockedEntityKeyChips({
        entityKeysFilter: entityKeysFilter,
        entityKeyDisplays: props.entityKeyDisplays,
        storedScopeChips: hostScope.chips,
      }),
    );
    /*
     * The host's stored scope, as chips the user can see but not remove — a
     * snapshot that filters silently makes a short list look like the whole
     * truth.
     */
    for (const chip of hostScope.chips) {
      base.push(
        resolveDisplay({
          facetKey: chip.facetKey,
          value: chip.value,
          displayKey: chip.displayKey,
          displayValue: chip.displayValue,
          readOnly: true,
        }),
      );
    }
    return [...base, ...activeFilters.map(resolveDisplay)];
  }, [
    primaryEntityId,
    props.scopeEntityType,
    entityKeysFilter,
    props.entityKeyDisplays,
    scopeEntityId,
    hostScope,
    activeFilters,
    facetConfigs,
    entityNames,
    entityLookup.notFound,
    facetDisplayNames,
  ]);

  // Row click → navigate to exception detail
  const handleRowClick: (exception: TelemetryException) => void = useCallback(
    (exception: TelemetryException) => {
      if (!exception._id && !exception.id) {
        return;
      }
      const route: Route = RouteUtil.populateRouteParams(
        RouteMap[PageMap.EXCEPTIONS_VIEW]!,
        { modelId: (exception._id || exception.id)!.toString() },
      );
      Navigation.navigate(route);
    },
    [],
  );

  const statusPills: ReactElement = (
    <div className="inline-flex items-center gap-1 rounded-lg border border-gray-200 bg-white p-0.5">
      {(
        [
          ["unresolved", translationKey("Unresolved")],
          ["resolved", translationKey("Resolved")],
          ["archived", translationKey("Archived")],
          ["all", translationKey("All")],
        ] as Array<[ExceptionStatus, string]>
      ).map(([key, label]: [ExceptionStatus, string]): ReactElement => {
        const isActive: boolean = status === key;
        return (
          <button
            key={key}
            type="button"
            className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
              isActive
                ? "bg-indigo-50 text-indigo-700"
                : "text-gray-500 hover:text-gray-800"
            }`}
            onClick={() => {
              setStatus(key);
              setPage(1);
            }}
          >
            {translator.translateText(label)}
          </button>
        );
      })}
    </div>
  );

  /*
   * The class lens, built as a VISIBLE, removable control alongside the
   * status pills rather than a default baked into the query.
   *
   * The default hides every user error and expected denial, which is most of
   * what makes an Issues list unreadable — but a filter nobody can see is a
   * filter nobody can turn off. A developer hunting the BadDataException they
   * just triggered would find nothing and conclude the exception was never
   * recorded, which is a worse failure than the noise this removes. So the
   * lens says what it is doing and takes one click to widen.
   */
  const classPills: ReactElement = (
    <div className="inline-flex items-center gap-1 rounded-lg border border-gray-200 bg-white p-0.5">
      {(
        [
          [
            "issues",
            translationKey("Issues"),
            translationKey("Hide user errors and expected denials"),
          ],
          [
            "user-errors",
            translationKey("User errors"),
            translationKey(
              "Only user errors and expected denials — the classes the Issues lens hides",
            ),
          ],
          [
            "all",
            translationKey("All"),
            translationKey("Every exception, whatever its fault class"),
          ],
        ] as Array<[ExceptionClassScope, string, string]>
      ).map(
        ([key, label, description]: [
          ExceptionClassScope,
          string,
          string,
        ]): ReactElement => {
          const isActive: boolean = classScope === key;
          return (
            <button
              key={key}
              type="button"
              title={translator.translateText(description)}
              className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
                isActive
                  ? "bg-indigo-50 text-indigo-700"
                  : "text-gray-500 hover:text-gray-800"
              }`}
              onClick={() => {
                setClassScope(key);
                setPage(1);
              }}
            >
              {translator.translateText(label)}
            </button>
          );
        },
      )}
    </div>
  );

  /*
   * Two independent lenses on the same list — status and fault class — so
   * they read as two groups rather than one seven-button row.
   */
  /*
   * Assigned to me: one click to the reader's own exceptions, beside the
   * lenses, and the list's order. Both ride in the address bar.
   */
  const assignedToMeToggle: ReactElement = (
    <button
      type="button"
      aria-pressed={assignedToMe}
      data-testid="exceptions-assigned-to-me"
      className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
        assignedToMe
          ? "border-indigo-200 bg-indigo-50 text-indigo-700"
          : "border-gray-200 bg-white text-gray-500 hover:text-gray-800"
      }`}
      onClick={() => {
        setAssignedToMe(!assignedToMe);
        setPage(1);
      }}
    >
      {translator.translateText("Assigned to me")}
    </button>
  );

  /*
   * Split by a scrub rule, beside Assigned to me and drawn as it is
   * (ExceptionSplitPairs, #11026). Only a project whose scrub rules split
   * exceptions before #10434 has any, so it shows only while the project
   * has some: as its count says, or, until that count is in, as the last
   * one did (#11116) - so it is drawn with the toolbar, and nothing after
   * it moves when the count lands. Never with nothing to say so, nor when
   * the count failed with nothing remembered. Or while it is on, which a
   * link or a saved view can ask for when there are none: the list is then
   * never narrowed to nothing by a filter nobody can see, and the toggle,
   * pressed, with its 0, says why and is the one control that widens it
   * again. A filter that leaves none of the project's pairs in the list
   * keeps it where it is, saying 0.
   *
   * Its figure is the list's: how many turning it on lists, in the list's
   * status, time window and filters (countSplitExceptionsInList). Until
   * the first count is in, a figure's room is kept for it; while the next
   * is counted, the last one stays, dimmed.
   */
  const showsSplitToggle: boolean =
    offersSplitFilter &&
    (splitByScrubRule || projectHasSplitExceptions === true);

  const splitByScrubRuleToggle: ReactElement = showsSplitToggle ? (
    <button
      type="button"
      aria-pressed={splitByScrubRule}
      data-testid="exceptions-split-by-scrub-rule"
      title={translator.translateText(
        "Only the exceptions a scrub rule split from another one, each pair once. Open one to merge the two.",
      )}
      className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
        splitByScrubRule
          ? "border-indigo-200 bg-indigo-50 text-indigo-700"
          : "border-gray-200 bg-white text-gray-500 hover:text-gray-800"
      }`}
      onClick={() => {
        setSplitByScrubRule(!splitByScrubRule);
        setPage(1);
      }}
    >
      {translator.translateText("Split by a scrub rule")}
      {splitExceptionCount !== null ? (
        <span
          data-testid="exceptions-split-by-scrub-rule-count"
          className={`font-semibold tabular-nums transition-opacity${
            isCountingSplitExceptions ? " opacity-60" : ""
          }`}
        >
          {translator.formatNumber(splitExceptionCount)}
        </span>
      ) : !hasSplitExceptionCountFailed ? (
        <span
          aria-hidden="true"
          data-testid="exceptions-split-by-scrub-rule-count-pending"
          className="relative font-semibold tabular-nums"
        >
          <span className="invisible">{translator.formatNumber(0)}</span>
          <span className="absolute inset-x-0 top-1/2 h-2.5 -translate-y-1/2 rounded-sm bg-current opacity-25 motion-safe:animate-pulse" />
        </span>
      ) : (
        <></>
      )}
    </button>
  ) : (
    <></>
  );

  const sortMenu: ReactElement = (
    <MoreMenu
      text={translator.translateTemplate("Sort: {{order}}", {
        order: translatableTerm(EXCEPTION_LIST_SORT_LABELS[sort]),
      })}
      menuIcon={IconProp.ArrowUpDown}
      dataTestId="exceptions-sort"
      isMenuLeftAligned={true}
      isMenuPortaled={true}
    >
      {Object.values(ExceptionListSort).map(
        (option: ExceptionListSort): ReactElement => {
          return (
            <MoreMenuItem
              key={option}
              text={EXCEPTION_LIST_SORT_LABELS[option]}
              icon={option === sort ? IconProp.Check : undefined}
              isIconSpaceReserved={true}
              isChecked={option === sort}
              dataTestId={`exceptions-sort-${option}`}
              onClick={() => {
                setSort(option);
                setPage(1);
              }}
            />
          );
        },
      )}
    </MoreMenu>
  );

  /*
   * SAVED VIEWS (ExceptionSavedView, Utils/ExceptionSavedView): the list as
   * someone left it - search, filters, window, status, lens, Assigned to
   * me, Split by a scrub rule, order, page size - saved for the project,
   * applied from the toolbar, and opened by its link (`savedView=`), as in
   * the traces explorer.
   */
  const savedViewDefaults: ExceptionsListViewDefaults = useMemo(() => {
    return {
      timeRange: { range: TimeRange.PAST_ONE_DAY },
      pageSize: DEFAULT_PAGE_SIZE,
      status: defaultStatus,
      classScope: props.defaultClassScope || DEFAULT_EXCEPTION_CLASS_SCOPE,
    };
  }, [defaultStatus, props.defaultClassScope]);

  /*
   * Whether the list opened somewhere of its own, where the project's
   * default view must not land over it: a link that said where, or a
   * page that did - the Resolved and Archived addresses kept from before
   * the one list name their status.
   */
  const hasInitialUrlState: boolean =
    defaultStatus !== "unresolved" ||
    initialUrlState.search.length > 0 ||
    initialUrlState.filters.length > 0 ||
    initialUrlState.timeRange.range !== TimeRange.PAST_ONE_DAY ||
    initialUrlState.asksForCoveringRange ||
    initialUrlState.status !== null ||
    initialUrlState.classScope !== null ||
    initialUrlState.assignedToMe ||
    initialUrlState.splitByScrubRule ||
    initialUrlState.sort !== DEFAULT_EXCEPTION_LIST_SORT;

  // What the link said besides the view it named, laid over that view.
  const savedViewOverrides: Partial<TelemetrySavedViewState> | undefined =
    useMemo(() => {
      return buildExceptionsUrlScopeOverrides({
        search: initialUrlState.search,
        filters: initialUrlState.filters.map(
          (filter: ActiveFilter): [string, string] => {
            return [filter.facetKey, filter.value];
          },
        ),
        timeRange: initialUrlState.timeRange,
        hasRange: initialUrlState.hasRange,
        status: initialUrlState.status,
        classScope: initialUrlState.classScope,
        assignedToMe: initialUrlState.assignedToMe,
        splitByScrubRule: initialUrlState.splitByScrubRule,
        sort: initialUrlState.sort,
      });
    }, [initialUrlState]);

  const captureSavedViewState: () => TelemetrySavedViewState =
    useCallback((): TelemetrySavedViewState => {
      return captureExceptionsSavedViewState({
        search: submittedSearch,
        filters: activeFilters.map((filter: ActiveFilter): [string, string] => {
          return [filter.facetKey, filter.value];
        }),
        timeRange,
        pageSize,
        status,
        classScope,
        assignedToMe,
        splitByScrubRule,
        sort,
      });
    }, [
      submittedSearch,
      activeFilters,
      timeRange,
      pageSize,
      status,
      classScope,
      assignedToMe,
      splitByScrubRule,
      sort,
    ]);

  /*
   * Everything the view says, and the list's own defaults for the rest -
   * which is also how a cleared view (the empty state) puts the list back.
   */
  const applySavedViewState: (saved: TelemetrySavedViewState) => void =
    useCallback(
      (saved: TelemetrySavedViewState): void => {
        const view: ExceptionsListViewState = readExceptionsSavedViewState(
          saved,
          savedViewDefaults,
        );

        setSearchValue(view.search);
        setSubmittedSearch(view.search);
        setActiveFilters(
          view.filters.map(
            ([facetKey, value]: [string, string]): ActiveFilter => {
              return {
                facetKey,
                value,
                displayKey: facetKey,
                displayValue: value,
              };
            },
          ),
        );
        setTimeRange(view.timeRange);
        setPageSize(view.pageSize);
        setStatus(view.status);
        setClassScope(view.classScope);
        setAssignedToMe(view.assignedToMe);
        setSplitByScrubRule(offersSplitFilter && view.splitByScrubRule);
        setSort(view.sort);
        setPage(1);
      },
      [savedViewDefaults, offersSplitFilter],
    );

  const savedViewsControl: ReactElement = enableSavedViews ? (
    <TelemetrySavedViewsControl<ExceptionSavedView>
      modelType={ExceptionSavedView}
      savedViewNoun="Exception"
      explorerLabel="exceptions"
      hasInitialUrlState={hasInitialUrlState}
      initialSavedViewId={initialUrlState.savedViewId}
      initialStateOverrides={savedViewOverrides}
      onSelectionChange={setSelectedSavedViewId}
      captureCurrentState={captureSavedViewState}
      applyState={applySavedViewState}
      onError={setError}
    />
  ) : (
    <></>
  );

  const [showAddToDashboardModal, setShowAddToDashboardModal] =
    useState<boolean>(false);

  const canCreateMonitor: boolean = useMemo(() => {
    return PermissionGate.check(new Monitor(), ModelAction.Create).isAllowed;
  }, []);

  const canAddToDashboard: boolean = useMemo(() => {
    return canAddTelemetryToDashboard();
  }, []);

  const canDeclareIncident: boolean = useMemo(() => {
    return PermissionGate.check(new Incident(), ModelAction.Create).isAllowed;
  }, []);

  const scopedServiceIds: Array<string> = useMemo(() => {
    if (props.primaryEntityId) {
      return [props.primaryEntityId.toString()];
    }
    return activeFilters
      .filter((f: ActiveFilter): boolean => {
        return f.facetKey === EXCEPTION_SERVICE_COLUMN;
      })
      .map((f: ActiveFilter): string => {
        return f.value;
      });
  }, [props.primaryEntityId, activeFilters]);

  const scopedExceptionTypes: Array<string> = useMemo(() => {
    return activeFilters
      .filter((f: ActiveFilter): boolean => {
        return f.facetKey === "exceptionType";
      })
      .map((f: ActiveFilter): string => {
        return f.value;
      });
  }, [activeFilters]);

  const singleScopedServiceId: string | undefined =
    scopedServiceIds.length === 1 ? scopedServiceIds[0] : undefined;

  const singleScopedServiceName: string | undefined = useMemo(() => {
    if (!singleScopedServiceId) {
      return undefined;
    }
    return serviceOptions.find((option: ExceptionServiceOption): boolean => {
      return option.id === singleScopedServiceId;
    })?.name;
  }, [singleScopedServiceId, serviceOptions]);

  const navigateToCreateMonitor: () => void = useCallback((): void => {
    const params: Dictionary<string> = getTelemetryMonitorLinkParams({
      monitorType: MonitorType.Exceptions,
      query: {
        serviceIds: scopedServiceIds.length > 0 ? scopedServiceIds : undefined,
        exceptionTypes:
          scopedExceptionTypes.length > 0 ? scopedExceptionTypes : undefined,
      },
    });

    const currentUrl: URL = Navigation.getCurrentURL();
    const targetUrl: URL = new URL(
      currentUrl.protocol,
      currentUrl.hostname,
      RouteUtil.populateRouteParams(RouteMap[PageMap.MONITOR_CREATE]!),
    );

    for (const paramName of Object.keys(params)) {
      targetUrl.addQueryParam(paramName, params[paramName] as string, true);
    }

    Navigation.navigate(targetUrl);
  }, [scopedServiceIds, scopedExceptionTypes]);

  const navigateToDeclareIncident: () => void = useCallback((): void => {
    const summaryLines: Array<string> = [];
    if (scopedExceptionTypes.length > 0) {
      summaryLines.push(
        `**Exception types:** ${scopedExceptionTypes
          .map((t: string) => {
            return `\`${t}\``;
          })
          .join(", ")}`,
      );
    }
    if (submittedSearch.trim()) {
      summaryLines.push(`**Search:** \`${submittedSearch.trim()}\``);
    }

    const title: string =
      scopedExceptionTypes.length > 0
        ? singleScopedServiceName
          ? `${scopedExceptionTypes[0]} in ${singleScopedServiceName}`
          : `Exception: ${scopedExceptionTypes[0]}`
        : singleScopedServiceName
          ? `Exceptions spike in ${singleScopedServiceName}`
          : "Exceptions issue";

    const targetUrl: URL = buildTelemetryIncidentUrl({
      context: {
        signal: "exceptions",
        title,
        serviceId: singleScopedServiceId,
        serviceName: singleScopedServiceName,
        summaryLines,
        explorerUrl: Navigation.getCurrentURL().toString(),
      },
      currentUrl: Navigation.getCurrentURL(),
    });

    Navigation.navigate(targetUrl);
  }, [
    scopedExceptionTypes,
    submittedSearch,
    singleScopedServiceId,
    singleScopedServiceName,
  ]);

  const buildExceptionsDashboardComponent: () => DashboardBaseComponent =
    useCallback((): DashboardBaseComponent => {
      const title: string =
        scopedExceptionTypes.length > 0
          ? singleScopedServiceName
            ? `${scopedExceptionTypes[0]} · ${singleScopedServiceName}`
            : `${scopedExceptionTypes[0]} · Exceptions`
          : singleScopedServiceName
            ? `Exceptions · ${singleScopedServiceName}`
            : "Exceptions";

      return buildExceptionChartWidget({
        title,
        ...(singleScopedServiceName
          ? {
              attributeFilters: {
                "resource.service.name": singleScopedServiceName,
              },
            }
          : {}),
      });
    }, [scopedExceptionTypes, singleScopedServiceName]);

  const trailingActions: ReactElement = (
    <TelemetryExplorerActionBar
      testIdPrefix="exceptions"
      onCreateMonitor={canCreateMonitor ? navigateToCreateMonitor : undefined}
      createMonitorTooltip="Create an exception monitor matching these filters."
      onAddToDashboard={
        canAddToDashboard
          ? () => {
              setShowAddToDashboardModal(true);
            }
          : undefined
      }
      addToDashboardTooltip="Add an error chart for these exceptions to a dashboard."
      onDeclareIncident={
        canDeclareIncident ? navigateToDeclareIncident : undefined
      }
      declareIncidentTooltip="Declare an incident with this exception view's context pre-filled."
    />
  );

  const leadingActions: ReactElement = (
    <div className="flex flex-wrap items-center gap-2">
      {savedViewsControl}
      {statusPills}
      {classPills}
      {assignedToMeToggle}
      {splitByScrubRuleToggle}
      {sortMenu}
    </div>
  );

  /*
   * Resolve or Reopen, Archive or Unarchive in each row's ⋯ menu, as the
   * exception's page offers them; the list and its chart are read again
   * after each, as they are by then (fetchExceptionsRef, readHistogramRef).
   */
  const exceptionRowActions: Array<ActionButtonSchema<TelemetryException>> = [
    ...getExceptionRowActions({
      onChanged: (): void => {
        void fetchExceptionsRef.current();
        readHistogramRef.current();
      },
    }),
    // Assign to me, when it is not the reader's already.
    ...getExceptionAssignmentRowActions({
      currentUserId: UserUtil.getUserId(),
      onChanged: (): void => {
        void fetchExceptionsRef.current();
      },
    }),
  ];

  /*
   * What decides which exceptions match - the list's query, not its page or
   * its order: a selection of every match is let go when it changes.
   */
  const exceptionMatchKey: string = useMemo((): string => {
    return JSON.stringify(query);
  }, [query]);

  /*
   * The same four on the rows a person ticks (Bulk Actions), the list and
   * its chart read again once a run ends.
   */
  const exceptionBulkActions: Array<
    BulkActionButtonSchema<TelemetryException>
  > = [
    ...getExceptionBulkActions(),
    // Assign to…: opens its dialog, which starts the run.
    getExceptionAssignBulkAction({
      onOpen: (actionProps: BulkActionOnClickProps<TelemetryException>) => {
        setAssignDialog(actionProps);
      },
    }),
  ];

  const viewer: ReactElement = (
    <TelemetryViewer<TelemetryException>
      items={exceptions}
      isLoading={isLoading || holdsReads}
      error={error || undefined}
      hashedAddresses={hashedAddresses}
      onRefresh={() => {
        // A held read goes out by itself once what it waits for is in.
        if (holdsReads) {
          return;
        }

        void fetchExceptions();
        readHistogram();
      }}
      emptyMessage={props.emptyMessage || "No exceptions found"}
      emptyContent={
        isUnnarrowedEmptyList && projectHasExceptions === false ? (
          <TelemetryFirstStepsEmptyState
            signal={TelemetryFirstStepsSignal.Exceptions}
            timeRange={timeRange}
          />
        ) : countOutsideWindow > 0 ? (
          <ExceptionsOutsideWindowEmptyState
            countOutsideWindow={countOutsideWindow}
            onWiden={widenToCoveringRange}
          />
        ) : undefined
      }
      itemLabel="exceptions"
      bulk={{
        buttons: exceptionBulkActions,
        singularLabel: "Exception",
        pluralLabel: "Exceptions",
        getItemId: (exception: TelemetryException): string => {
          return getExceptionId(exception) || exception.fingerprint || "";
        },
        itemToString: getExceptionName,
        onActionEnd: (): void => {
          void fetchExceptions();
          readHistogram();
        },
        /*
         * Every exception the search, the filters and the window match, not
         * only the page's: read with the list's own query and columns, up
         * to the most one selection holds (ExceptionListRead).
         */
        selectAllMatching: {
          matchKey: exceptionMatchKey,
          read: async (options: {
            isSuperseded: () => boolean;
          }): Promise<EveryMatch<TelemetryException> | null> => {
            return await readEveryMatchingException({
              query: query,
              sort: sort,
              isSuperseded: options.isSuperseded,
            });
          },
        },
      }}
      renderRow={(exception: TelemetryException): ReactElement => {
        const service: Service | undefined = exception.primaryEntityId
          ? serviceById[exception.primaryEntityId.toString()]
          : undefined;
        return (
          <ExceptionRow
            exception={exception}
            service={service}
            onClick={() => {
              handleRowClick(exception);
            }}
            actionButtons={exceptionRowActions}
            stats={getExceptionRowStats(listStats, exception)}
            isStatsLoading={isListStatsLoading && !listStats}
            // Only All mixes statuses; a tab of one needs no word on each row.
            showStatus={status === "all"}
            isSplitPair={splitPairIds.has(idOf(exception))}
          />
        );
      }}
      getRowKey={(exception: TelemetryException, index: number): string => {
        return `${
          (exception._id || exception.id)?.toString() ||
          exception.fingerprint ||
          "row"
        }-${index}`;
      }}
      // Search
      searchValue={searchValue}
      onSearchChange={setSearchValue}
      onSearchSubmit={(search: string = searchValue) => {
        setSubmittedSearch(search);
        setPage(1);
      }}
      searchPlaceholder="Search exceptions — e.g. type:TypeError @http.status_code:5*"
      /*
       * The well-known aliases live alongside the user's attribute keys in the
       * @-mode dropdown. `@type:` has meant the exception type here since this
       * explorer shipped, so both `@type:` and the bare `type:` resolve to the
       * column (see parseExceptionSearch).
       */
      searchAttributeSuggestions={[
        "type",
        "service",
        "env",
        "class",
        ...telemetryAttributes.filter((attr: string): boolean => {
          return (
            attr !== "type" &&
            attr !== "service" &&
            attr !== "env" &&
            attr !== "class"
          );
        }),
      ]}
      searchValueSuggestions={attributeValues.valueSuggestions}
      searchAttributesLoading={attributesLoading}
      searchValuesLoading={attributeValues.isLoading}
      searchValuesError={attributeValues.error}
      onRetrySearchValues={attributeValues.retry}
      searchHasNoValues={attributeValues.hasNoValues}
      onSearchFieldValueSelect={(fieldKey: string, value: string) => {
        /*
         * Enter turns `key:value` into a chip. A chip stores its value
         * verbatim and compiles it as ONE predicate, so a value carrying
         * operator syntax (`a*`, `~foo`, `(a OR b)`) must NOT be chipped —
         * returning false leaves the token in the input, where the parser
         * reads it as the operator the user typed. Chipping it would have
         * searched for a literal asterisk.
         */
        if (hasSearchDsl(value)) {
          return false;
        }

        /*
         * Strip surrounding quotes before storing the chip so `type:"My Type"`
         * doesn't store `"My Type"` literally (which would never match) —
         * a chip value is never re-tokenized, so it needs no quoting to keep
         * its spaces.
         */
        const cleanValue: string =
          value.length >= 2 && value.startsWith('"') && value.endsWith('"')
            ? value.slice(1, -1)
            : value;

        /*
         * Known fields (type/service/env) chip under their canonical column
         * name (e.g. `type` → `exceptionType`) so they filter correctly.
         * Alias detection is case-insensitive so users can type `Type:` or
         * `SERVICE:`; attribute keys keep their original case.
         */
        const aliased: string | undefined =
          EXCEPTION_FIELD_ALIASES[fieldKey.toLowerCase()];

        if (aliased === EXCEPTION_SERVICE_COLUMN) {
          /*
           * A service chip stores the id the column holds, so a typed NAME
           * has to resolve first. A name that is unknown, or that matches
           * several services, goes back to the search string instead — where
           * it resolves against every service at query time, rather than
           * chipping a `primaryEntityId = 'api'` filter no row can match.
           */
          const chipId: string | null = resolveExceptionServiceChipId({
            value: cleanValue,
            services: serviceOptions,
          });

          if (!chipId) {
            return false;
          }

          handleFacetInclude(EXCEPTION_SERVICE_COLUMN, chipId);
          return true;
        }

        if (aliased) {
          /*
           * A chip stores what the COLUMN holds, so a class is canonicalised
           * on the way in: chipped as typed, `class:User-Error` would match
           * no row, and the Error Class facet could not label it either.
           */
          handleFacetInclude(
            aliased,
            aliased === EXCEPTION_ERROR_CLASS_COLUMN
              ? canonicalizeExceptionErrorClass(cleanValue)
              : cleanValue,
          );
          return true;
        }

        /*
         * Unknown keys are instance attributes: chip them under the
         * attributes. prefix so they narrow via the fingerprint scope.
         */
        handleFacetInclude(
          `${EXCEPTION_ATTRIBUTE_FACET_PREFIX}${fieldKey}`,
          cleanValue,
        );
        return true;
      }}
      searchFieldAliasMap={EXCEPTION_FIELD_ALIASES}
      searchHelpRows={SEARCH_HELP_ROWS}
      searchHelpCombinedExample="service:api env:production connection refused"
      // Time — drives both the list (via lastSeenAt) and the histogram window
      timeRange={timeRange}
      onTimeRangeChange={(value: RangeStartAndEndDateTime) => {
        setTimeRange(value);
        setPage(1);
      }}
      toolbarLeadingActions={leadingActions}
      toolbarTrailingActions={trailingActions}
      // Facets
      showFacetSidebar={true}
      facetData={mergedFacetData}
      facetConfigs={facetConfigs}
      facetLoading={facetLoading || holdsReads}
      timedOutFacets={timedOutFacets}
      failedFacets={failedFacets}
      facetError={facetError}
      onRetryFacets={() => {
        // The split exceptions' fingerprints first: the facets follow them.
        if (splitScopeError) {
          setIsRetryingSplitFingerprints(true);
          return;
        }

        // A held read goes out by itself once what it waits for is in.
        if (!holdsReads) {
          void fetchFacets();
        }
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
      activeFilters={mergedActiveFilters}
      onRemoveFilter={handleRemoveFilter}
      onClearAllFilters={handleClearAllFilters}
      // Histogram: handled / unhandled occurrences over time
      showHistogram={true}
      histogramBuckets={histogramBuckets}
      histogramSeries={histogramSeries}
      histogramTitle="Exceptions over time"
      histogramLoading={histogramLoading || holdsReads}
      histogramError={histogramError}
      onRetryHistogram={() => {
        // The split exceptions' fingerprints first: the chart follows them.
        if (splitScopeError) {
          setIsRetryingSplitFingerprints(true);
          return;
        }

        readHistogram();
      }}
      histogramBucketIntervalMs={histogramBucketIntervalMs}
      histogramBucketTimezone={histogramBucketTimezone}
      onHistogramTimeRangeSelect={handleHistogramTimeRangeSelect}
      // Pagination
      page={page}
      pageSize={pageSize}
      totalCount={totalCount}
      onPageChange={setPage}
      onPageSizeChange={(size: number) => {
        setPageSize(size);
        setPage(1);
      }}
    />
  );

  return (
    <>
      {viewer}
      {showAddToDashboardModal ? (
        <AddTelemetryToDashboardModal
          buildComponent={buildExceptionsDashboardComponent}
          defaultNewDashboardName="Exceptions Dashboard"
          onClose={() => {
            setShowAddToDashboardModal(false);
          }}
        />
      ) : null}
      {assignDialog ? (
        <ExceptionAssignModal
          count={assignDialog.items.length}
          onClose={() => {
            setAssignDialog(null);
          }}
          onSubmit={(write: ExceptionAssignmentWrite) => {
            const actionProps: BulkActionOnClickProps<TelemetryException> =
              assignDialog;
            // The run's progress dialog takes over from here.
            setAssignDialog(null);
            void runExceptionAssignment(actionProps, write);
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default ExceptionsViewer;
