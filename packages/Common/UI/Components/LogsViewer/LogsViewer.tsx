import Timezone from "../../../Types/Timezone";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import Query from "../../../Types/BaseDatabase/Query";
import Log from "../../../Models/AnalyticsModels/Log";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import API from "../../Utils/API/API";
import { APP_API_URL } from "../../Config";
import ErrorMessage from "../ErrorMessage/ErrorMessage";
import Service from "../../../Models/DatabaseModels/Service";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import Dictionary from "../../../Types/Dictionary";
import LogsFilterCard from "./components/LogsFilterCard";
import LogsViewerToolbar, {
  LogsViewerToolbarProps,
} from "./components/LogsViewerToolbar";
import useResizableColumns, {
  ResizableColumns,
} from "../Table/ColumnResize/useResizableColumns";
import LogsTable, {
  LOGS_TABLE_EMPTY_HINT,
  LogsEmptyMessage,
  LogsTableSortField,
  resolveLogIdentifier,
} from "./components/LogsTable";
import {
  getTimeRangeButtonLabel,
  getTimeRangeLabel,
  TIME_RANGE_LABEL_SEPARATOR,
} from "../Date/TimeRangePickerDropdown";
import LogsPagination from "./components/LogsPagination";
import LogDetailsPanel from "./components/LogDetailsPanel";
import { copyLogLineLink } from "./components/CopyLogLineLinkButton";
import OpenedLogLine, { LogsViewerOpenedLog } from "./components/OpenedLogLine";
import LogsHistogram from "./components/LogsHistogram";
import LogsFacetSidebar from "./components/LogsFacetSidebar";
import ActiveFilterChips from "./components/ActiveFilterChips";
import { TelemetrySignal } from "../../../Utils/Telemetry/LockedFilterSearch";
import {
  LiveLogsOptions,
  HistogramBucket,
  FacetData,
  ActiveFilter,
  CORE_LOGS_TABLE_COLUMN_OPTIONS,
  DEFAULT_LOGS_TABLE_COLUMNS,
  getLogsAttributeColumnId,
  LogsSavedViewOption,
  LogsSignalPivotAction,
  LogsTableColumnOption,
  LogsViewMode,
  normalizeLogsTableColumns,
} from "./types";
import LogsAnalyticsView from "./components/LogsAnalyticsView";
import {
  isLogSearchFieldAlias,
  LogSearchBarRef,
} from "./components/LogSearchBar";
import useAttributeValueSuggestions, {
  AttributeValueSuggestionsState,
} from "../../Utils/Telemetry/UseAttributeValueSuggestions";
import {
  fetchAttributeValueSuggestions,
  getTimeRangeScope,
  toValueList,
} from "../../Utils/Telemetry/AttributeValueSuggestions";
import { queryStringToFilter } from "../../../Types/Log/LogQueryToFilter";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";
import { exportLogs, LogExportFormat } from "../../Utils/LogExport";
import ProjectUtil from "../../Utils/Project";
import TelemetryServiceUtil from "../../Utils/TelemetryService";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import OneUptimeDate from "../../../Types/Date";
import { withDateDisplayLanguage } from "../../../Types/DateLanguage";
import useViewerTimeRangeZoom, {
  ViewerTimeRangeZoom,
} from "../TelemetryViewer/useViewerTimeRangeZoom";
import { hasLockedTelemetryScope } from "../TelemetryViewer/FacetVisibility";
import { TimeRangeZoomProvider } from "../Charts/TimeRangeZoom/TimeRangeZoomContext";
import {
  TelemetryEntityLookup,
  useTelemetryEntityLookup,
} from "../../Utils/Telemetry/UseTelemetryEntityNames";
import ResultTotalUtil, {
  ResultTotal,
} from "../../Utils/Telemetry/ResultTotal";
import { TelemetryLoadError } from "../../Utils/Telemetry/TelemetryLoadError";
import TelemetryLoadErrorMessage from "../TelemetryViewer/components/TelemetryLoadErrorMessage";
import TelemetryLivePausedBanner from "../TelemetryViewer/components/TelemetryLivePausedBanner";
import { hasOpenModalDialog } from "../../Utils/GlobalKeyboardShortcut";
import ErrorSentence from "../ErrorMessage/ErrorSentence";
import {
  TelemetryServicesOnPage,
  useTelemetryServicesOnPage,
} from "../../Utils/TelemetryServicesOnPage";
import { findServiceIdByName } from "../../Utils/TelemetryServiceNameSearch";
import HashedAddressSearchNote from "../TelemetryViewer/components/HashedAddressSearchNote";
import { TelemetryEntityNameMap } from "../../Utils/Telemetry/TelemetryEntityNames";
import {
  collectLogsEntityIdsToResolve,
  collectLogsServiceIdsToRead,
  enrichLogsActiveFilters,
  LogsEntityLookupMaps,
  LogsEntityResolutionRequest,
  PrimaryEntitySuggestions,
  resolvePrimaryEntitySuggestions,
} from "./LogsEntityNames";
import {
  composedValue,
  TemplateValue,
  translatableTerm,
  Translator,
  translationKey,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";

export interface ComponentProps {
  logs: Array<Log>;
  onFilterChanged: (filterOptions: Query<Log>) => void;
  filterData: Query<Log>;
  isLoading: boolean;
  /*
   * Why the list did not load (issue #4707). Shown where the rows go —
   * never in place of the whole viewer — so the search bar, the time range
   * and the filters stay to narrow the search, with one click to try again.
   */
  listError?: TelemetryLoadError | undefined;
  onRetryList?: (() => void) | undefined;
  // Why the chart did not load; it says so in its own card.
  histogramError?: TelemetryLoadError | undefined;
  onRetryHistogram?: (() => void) | undefined;
  /*
   * Facets whose counts the server stopped at the time limit, those it could
   * not count for another reason, and why the facets did not load at all: the
   * sidebar says so.
   */
  timedOutFacets?: Array<string> | undefined;
  failedFacets?: Record<string, string> | undefined;
  facetError?: TelemetryLoadError | undefined;
  onRetryFacets?: (() => void) | undefined;
  showFilters?: boolean | undefined;
  /*
   * The line under "No logs found" while nothing narrows the list: how logs
   * reach what the page shows ("Make sure your OTel collector forwards logs
   * with the host.name resource attribute."). A list the reader's own chip
   * or search emptied says what to try instead (getLogsEmptyMessage).
   */
  noLogsMessage?: string | undefined;
  /*
   * What the list shows when it comes back empty while nothing narrows it -
   * no filter chip the reader added, no search typed: the Logs page's way
   * in for a project that may not be sending logs yet (its setup guide).
   * A list a filter or a search emptied says what to try instead
   * (getLogsEmptyMessage), and a page that leaves this unset (a service's
   * or an incident's logs) shows its noLogsMessage.
   */
  emptyContentWhenUnfiltered?: ReactNode | undefined;
  getTraceRoute?: (traceId: string, log: Log) => Route | URL | undefined;
  getSpanRoute?: (spanId: string, log: Log) => Route | URL | undefined;
  /*
   * Async fallback for spanId-only logs — resolves the owning trace on
   * click/expand so the id can still link out (see LogsTable /
   * LogDetailsPanel).
   */
  getEntityRoute?:
    | ((log: Log, resolvedEntityType?: ServiceType) => Route | URL | undefined)
    | undefined;
  resolveSpanRoute?:
    | ((spanId: string, log: Log) => Promise<Route | URL | undefined>)
    | undefined;
  /*
   * Threaded like getTraceRoute; may return a promise because the session
   * replay route can require a RumSession lookup.
   */
  getSessionRoute?:
    | ((
        sessionId: string,
        log: Log,
      ) => Route | URL | undefined | Promise<Route | URL | undefined>)
    | undefined;
  // A section the app adds to an opened line (LogDetailsPanel).
  renderLogExtraSection?: ((log: Log) => ReactNode) | undefined;
  /*
   * The link that opens one line (#9794): a row's details and the line a
   * link opened both offer Copy Link with it (LogDetailsPanel).
   */
  getLogLink?: ((log: Log) => string | null | undefined) | undefined;
  /*
   * One line a link opened by its id (#9620), drawn above the list in the
   * panel a row opens: the Logs page's `log` param (OpenedLogLine).
   */
  openedLog?: LogsViewerOpenedLog | undefined;
  projectId?: ObjectID | undefined;
  /*
   * How many logs the query matches — or the lower bound the logs list
   * endpoint answers with when `hasMore` is set (it skips COUNT(*)). Unset,
   * the viewer pages `logs` itself.
   */
  totalCount?: number | undefined;
  // Whether logs follow this page, from the list endpoint (see totalCount).
  hasMore?: boolean | undefined;
  /*
   * The size of the whole result set, worked out apart from the list (see
   * UseResultTotal): the toolbar shows it, and the footer numbers its pages
   * by it once it is exact.
   */
  resultTotal?: ResultTotal | undefined;
  page?: number | undefined;
  pageSize?: number | undefined;
  onPageChange?: (page: number) => void;
  onPageSizeChange?: (size: number) => void;
  sortField?: LogsTableSortField | undefined;
  sortOrder?: SortOrder | undefined;
  onSortChange?: (field: LogsTableSortField, order: SortOrder) => void;
  liveOptions?: LiveLogsOptions | undefined;
  histogramBuckets?: Array<HistogramBucket>;
  histogramLoading?: boolean;
  /*
   * How much time one histogram bar covers, as the query that drew the bars
   * bucketed them. It is what lets a click on a bar open that bar's logs.
   */
  histogramBucketIntervalMs?: number | undefined;
  /*
   * The zone the histogram's day bars were cut in (the answer's
   * bucketTimezone, #7923).
   */
  histogramBucketTimezone?: Timezone | undefined;
  onHistogramTimeRangeSelect?: (startTime: Date, endTime: Date) => void;
  facetData?: FacetData;
  facetLoading?: boolean;
  /*
   * A facet value that is not filtering was clicked: add its chip. A click
   * on a checked value takes its chip off through onRemoveFilter instead,
   * so adding a chip that is already there should change nothing.
   */
  onFacetInclude?: (facetKey: string, value: string) => void;
  /*
   * Leave a facet value's rows out. Only a host whose list, chart and
   * counts can all leave a value out passes this: without it the facet rows
   * carry no exclude button.
   */
  onFacetExclude?: ((facetKey: string, value: string) => void) | undefined;
  /*
   * Debounced search emit for resource facets (serviceId / hostId / etc.).
   * Parent updates state and re-fetches facets so the result includes
   * matching resources from the Postgres source-of-truth, not just those
   * already loaded into the sidebar.
   */
  onFacetSearchChange?:
    | ((facetKey: string, searchText: string) => void)
    | undefined;
  showFacetSidebar?: boolean;
  activeFilters?: Array<ActiveFilter> | undefined;
  baseActiveFilters?: Array<ActiveFilter> | undefined;
  onRemoveFilter?: ((facetKey: string, value: string) => void) | undefined;
  onClearAllFilters?: (() => void) | undefined;
  valueSuggestions?: Record<string, Array<string>> | undefined;
  onFieldValueSelect?: ((fieldKey: string, value: string) => void) | undefined;
  onFieldValueExclude?: ((fieldKey: string, value: string) => void) | undefined;
  /*
   * Controlled search query string (used when the host mirrors search state to
   * the URL). Unset, the viewer manages its own search input state.
   */
  searchQuery?: string | undefined;
  onSearchQueryChange?: ((query: string) => void) | undefined;
  onSearchSubmit?: ((query: string) => void) | undefined;
  /*
   * Notifies the host whenever a log details panel is opened or closed so live
   * tailing can auto-pause while inspecting.
   */
  onInspectingChange?: ((isInspecting: boolean) => void) | undefined;
  timeRange?: RangeStartAndEndDateTime | undefined;
  onTimeRangeChange?: ((value: RangeStartAndEndDateTime) => void) | undefined;
  selectedColumns?: Array<string> | undefined;
  onSelectedColumnsChange?: ((columns: Array<string>) => void) | undefined;
  savedViews?: Array<LogsSavedViewOption> | undefined;
  /*
   * How many saved views the host has, when it hands over only its first
   * ones, and what is typed into a saved-view search, for it to search the
   * rest on the server (#10646).
   */
  savedViewCount?: number | undefined;
  onSavedViewSearch?: ((text: string) => void) | undefined;
  selectedSavedViewId?: string | null;
  onSavedViewSelect?: ((viewId: string) => void) | undefined;
  // Deselect the active saved view and reset the explorer to its default.
  onClearSavedView?: (() => void) | undefined;
  onCreateSavedView?: (() => void) | undefined;
  onEditSavedView?: ((viewId: string) => void) | undefined;
  onDeleteSavedView?: ((viewId: string) => void) | undefined;
  onUpdateCurrentSavedView?: (() => void) | undefined;
  onShowDocumentation?: (() => void) | undefined;
  // "Create monitor" in the toolbar: a monitor watching what the view shows.
  onCreateMonitor?: (() => void) | undefined;
  // "Add to dashboard" in the toolbar: pins a LogChart widget from this view.
  onAddToDashboard?: (() => void) | undefined;
  // "Declare incident" in the toolbar: declares an incident with this scope.
  onDeclareIncident?: (() => void) | undefined;
  viewMode?: LogsViewMode | undefined;
  onViewModeChange?: ((mode: LogsViewMode) => void) | undefined;
  analyticsServiceIds?: Array<string> | undefined;
  analyticsSessionIds?: Array<string> | undefined;
  analyticsAppliedFacetFilters?: Map<string, Set<string>> | undefined;
  /*
   * Everything the list is narrowed by but its window - the page's scope,
   * the chips and what the search bar typed - as the aggregate endpoints
   * read it: the rows the Analytics chart reads (LogsAnalyticsView's
   * requestScope, #7716).
   */
  analyticsScope?: JSONObject | undefined;
  signalPivotActions?: Array<LogsSignalPivotAction> | undefined;
  /*
   * Which explorer this is — names the explorer in the locked chips'
   * tooltips. Forwarded to the chip list.
   */
  lockedFilterSignal?: TelemetrySignal | undefined;
  /*
   * The addresses the search also matched by the project's IP Address Hash
   * token (#10418): the results say so, once, above them
   * (HashedAddressSearchNote). Empty or left out, nothing is said.
   */
  hashedAddresses?: Array<string> | undefined;
  /*
   * What the chart and the counts are not narrowed by though the list is:
   * said under the chart. Left out, nothing is said.
   */
  chartNote?: string | undefined;
}

export type LogsSortField = LogsTableSortField;
export type { LiveLogsOptions } from "./types";
export type {
  HistogramBucket,
  FacetData,
  ActiveFilter,
  LogsViewMode,
} from "./types";

const DEFAULT_PAGE_SIZE: number = 100;
const PAGE_SIZE_OPTIONS: Array<number> = [100, 250, 500, 1000];

export const LOGS_VIEWER_MAIN_AREA_TEST_ID: string = "logs-viewer-main-area";
export const LOGS_VIEWER_LIST_TEST_ID: string = "logs-viewer-list";

// What Enter presses by itself: a button, a link, or a control drawn as one.
const PRESSABLE_CONTROL_SELECTOR: string =
  "button, a[href], [role='button'], [role='link'], [role='tab'], [role='menuitem'], [role='option'], [role='checkbox'], [role='switch'], summary";

/*
 * Whether a key pressed on `target` is a control's own: Enter presses a
 * focused button or link, so the list's Enter (open or close the row its
 * focus is on) leaves it be.
 */
export function isPressableControl(target: EventTarget | null): boolean {
  return (
    target instanceof Element &&
    target.closest(PRESSABLE_CONTROL_SELECTOR) !== null
  );
}

/*
 * The line a row shortcut acts on (l, #9944): the row the keyboard is on
 * (j and k), or, with none, the row that is open. None when neither is.
 */
export function getShortcutLog(data: {
  logs: Array<Log>;
  focusedRowIndex: number;
  selectedLogId: string | null;
}): Log | undefined {
  if (data.focusedRowIndex >= 0 && data.focusedRowIndex < data.logs.length) {
    return data.logs[data.focusedRowIndex];
  }

  if (!data.selectedLogId) {
    return undefined;
  }

  return data.logs.find((log: Log, index: number): boolean => {
    return resolveLogIdentifier(log, index) === data.selectedLogId;
  });
}

const severityWeight: Record<string, number> = {
  fatal: 6,
  error: 5,
  warn: 4,
  warning: 4,
  info: 3,
  notice: 3,
  debug: 2,
  trace: 1,
};

/**
 * Whether the reader narrowed the list: a filter chip of their own (the
 * chips a page pins are passed apart, as baseActiveFilters) or a search in
 * the bar. Only an unnarrowed empty list shows emptyContentWhenUnfiltered.
 */
export function isNarrowedByReader(data: {
  activeFilters: Array<ActiveFilter> | undefined;
  searchQuery: string;
}): boolean {
  return (
    (data.activeFilters || []).length > 0 || data.searchQuery.trim().length > 0
  );
}

/*
 * The line under "No logs found" that names the window a search covered,
 * when the page hands over no line of its own: one sentence in every
 * language, with the window as its value - a preset's name ("Time range:
 * past 1 hour.") or a custom window's two ends ("Time range: Mar 1, 2:30 PM
 * – Mar 1, 6:45 PM."). After a colon, the window is a label, so one
 * wording takes either.
 */
export const LOGS_TIME_RANGE_EMPTY_HINT: string = translationKey(
  "Time range: {{range}}. Try adjusting filters or expanding the time range.",
);

const NO_BREAK_SPACE: string = String.fromCharCode(0x00a0);

const SPACE_REGEX: RegExp = / /g;

/*
 * A custom window's two ends as a sentence holds them: each kept on one
 * line, with the one break between them after the dash ("Mar 1, 2:30 PM –"
 * over "Mar 1, 6:45 PM"), as the picker's list writes a window
 * (renderTimeRangeDetail). As loose text a phone's narrow line left a time
 * or an "AM" alone on the next one.
 */
const keepEachEndWhole: (window: string) => string = (
  window: string,
): string => {
  const ends: Array<string> = window.split(TIME_RANGE_LABEL_SEPARATOR);

  if (ends.length !== 2) {
    return window;
  }

  const whole: (end: string) => string = (end: string): string => {
    return end.replace(SPACE_REGEX, NO_BREAK_SPACE);
  };

  return `${whole(ends[0] || "")}${NO_BREAK_SPACE}${TIME_RANGE_LABEL_SEPARATOR.trim()} ${whole(ends[1] || "")}`;
};

const FULL_STOP: string = ".";

// The window, then the sentence's own full stop: "Time range: {{range}}."
const RANGE_THEN_FULL_STOP: string = `{{range}}${FULL_STOP}`;

/*
 * A window whose last time ends in its abbreviation's full stop - "9:49
 * a. m." in Spanish, "a.m." in Dutch and Norwegian, "ق.ظ." in Persian, on a
 * 12-hour clock - ends the sentence with that full stop, as a sentence
 * that ends in an abbreviation does. With the sentence's own one after it,
 * the line read "a. m.." and "ق.ظ..". `sentence` is the language the
 * sentence came out in; its wording says whether a full stop follows.
 */
const endingTheSentence: (window: string, sentence: Translator) => string = (
  window: string,
  sentence: Translator,
): string => {
  const wording: string =
    sentence.translateText(LOGS_TIME_RANGE_EMPTY_HINT) ||
    LOGS_TIME_RANGE_EMPTY_HINT;

  return window.endsWith(FULL_STOP) && wording.includes(RANGE_THEN_FULL_STOP)
    ? window.slice(0, -FULL_STOP.length)
    : window;
};

/*
 * The line under "No logs found" for a list nothing narrowed, when the page
 * hands over none: the window searched and what to try - a sentence with
 * the window as its value, worded in the reader's language where it is
 * drawn (LogsTable's writeLogsEmptyMessage). Built as one English string
 * with the dates inside it, it had no wording in any language and read
 * English on every page (issue #7280).
 *
 * The window says what the picker button above it says: a preset by its
 * name ("past 1 hour", "letzte Stunde"), and a custom window by its two
 * ends on the reader's clock, in their timezone, with both years when it is
 * not all in this year (getTimeRangeButtonLabel, issue #7124) - written in
 * the language the sentence came out in, so a German sentence holds German
 * dates and digits and a sentence still in English holds English ones.
 *
 * Exported so the window it reports can be unit-tested directly - rendering
 * the whole viewer to read one sentence is not worth the setup.
 */
export function getEmptyMessageWithTimeRange(
  timeRange: RangeStartAndEndDateTime | undefined,
  // The moment "this year" is read from: now, unless a caller says.
  now?: Date | undefined,
): LogsEmptyMessage {
  /*
   * No window to name: the list's own hint. A custom window with no dates
   * read "Time range: custom." - a word, not a window - and "Период:
   * другое." ("other") in Russian.
   */
  if (
    !timeRange ||
    (timeRange.range === TimeRange.CUSTOM && !timeRange.startAndEndDate)
  ) {
    return LOGS_TABLE_EMPTY_HINT;
  }

  const range: TemplateValue =
    timeRange.range === TimeRange.CUSTOM && timeRange.startAndEndDate
      ? composedValue((sentence: Translator): string => {
          return withDateDisplayLanguage(sentence.language, (): string => {
            return endingTheSentence(
              keepEachEndWhole(getTimeRangeButtonLabel(timeRange, now)),
              sentence,
            );
          });
        })
      : translatableTerm(getTimeRangeLabel(timeRange.range), {
          inSentence: true,
        });

  return {
    template: LOGS_TIME_RANGE_EMPTY_HINT,
    values: { range },
  };
}

/*
 * What a list the reader narrowed to nothing says under "No logs found":
 * what to try, in the words the Traces and Exceptions explorers use
 * (TelemetryViewer).
 */
export const LOGS_NARROWED_EMPTY_HINT: string = translationKey(
  "Try adjusting filters or time range.",
);

/**
 * The line under "No logs found".
 *
 * A list the reader's own chip or search emptied says what to try, as every
 * explorer does. A page that embeds the list hands over its own line for
 * the rest (noLogsMessage): how logs reach what it shows - "Logs appear
 * here as soon as this service sends them.", "Make sure your OTel collector
 * forwards logs with the host.name resource attribute." That is true of a
 * list nothing narrows, and was wrong of one a filter emptied, whose logs
 * came and were filtered out.
 */
export function getLogsEmptyMessage(data: {
  noLogsMessage: string | undefined;
  isNarrowedByReader: boolean;
  timeRange: RangeStartAndEndDateTime | undefined;
}): LogsEmptyMessage {
  if (data.isNarrowedByReader) {
    return LOGS_NARROWED_EMPTY_HINT;
  }

  return data.noLogsMessage || getEmptyMessageWithTimeRange(data.timeRange);
}

const getSeverityWeight: (severity: string | undefined) => number = (
  severity: string | undefined,
): number => {
  if (!severity) {
    return 0;
  }

  const normalized: string = severity.toString().toLowerCase();
  return severityWeight[normalized] || 0;
};

/*
 * Resolve a human-readable service name to its UUID. The labels the
 * `service:` suggestions were rendered with come first: each names exactly
 * one id and they also cover entities that are not Services (a RUM
 * application, a host), so picking "checkout (RUM Application)" — or a RUM
 * application called like a preloaded Service — filters by the entity the
 * user picked rather than by the first Service with that name. A typed name
 * the suggestions do not hold falls back to the preloaded Services.
 */
function resolveServiceNameToId(
  name: string,
  serviceMap: Dictionary<Service>,
  suggestionLabelToId?: Record<string, string> | undefined,
): string | undefined {
  const lowerName: string = name.toLowerCase();

  const suggestedId: string | undefined = suggestionLabelToId?.[lowerName];
  if (suggestedId) {
    return suggestedId;
  }

  for (const [id, service] of Object.entries(serviceMap)) {
    if (service?.name && service.name.toLowerCase() === lowerName) {
      return id;
    }
  }

  return undefined;
}

// Where the logs lists' column widths are remembered, per person.
export const LOGS_TABLE_COLUMN_WIDTHS_KEY: string = "logs-table";

const LogsViewer: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [filterData, setFilterData] = useState<Query<Log>>(props.filterData);
  const [internalSearchQuery, setInternalSearchQuery] = useState<string>(
    props.searchQuery || "",
  );
  const searchQuery: string =
    props.searchQuery !== undefined ? props.searchQuery : internalSearchQuery;
  const handleSearchQueryChange: (nextQuery: string) => void = useCallback(
    (nextQuery: string): void => {
      if (props.searchQuery === undefined) {
        setInternalSearchQuery(nextQuery);
      }
      props.onSearchQueryChange?.(nextQuery);
    },
    [props.searchQuery, props.onSearchQueryChange],
  );

  /*
   * The project's attribute keys: the `@` dropdown's list, the column
   * picker's attribute columns, and what tells the `@key:` value picker which
   * keys to look up. Loaded once; a list that could not load is not asked
   * for again and again (it used to be, back to back, for as long as the
   * page was open), and the value picker then looks up any key.
   */
  const [logAttributes, setLogAttributes] = useState<Array<string>>([]);
  const [attributesLoading, setAttributesLoading] = useState<boolean>(true);
  const [attributesFailed, setAttributesFailed] = useState<boolean>(false);

  /*
   * The services the logs on screen name - their rows', the Service
   * facet's, the chips' and the `service:` suggestions' - read by their ids
   * as they land (#11072). The viewer read the project's first 10,000
   * services, and its first 10,000 hosts, Docker and Podman hosts and
   * Kubernetes clusters, before it showed anything: a log of a service
   * past them read as its id, and one failed read left the whole page
   * saying it could not load. Hosts and clusters are named by the facets'
   * server displayName and the entity name resolver (entityNameMap, below).
   */
  const servicesOnPage: TelemetryServicesOnPage = useTelemetryServicesOnPage();

  // Why a typed `service:` name could not be looked up; "" when it could.
  const [serviceSearchError, setServiceSearchError] = useState<string>("");
  // What a failed lookup of a typed name does again, on Try again.
  const retryServiceSearchRef: React.MutableRefObject<(() => void) | null> =
    useRef<(() => void) | null>(null);

  /*
   * A typed `service:` name the page has not read, looked up on the server
   * by that name, past any number of services (#11072): it used to match
   * only the project's first 10,000 by name, and filtered by the name
   * itself - no logs - when the service sorted past them. `apply` gets its
   * service's id, or undefined when no service has that name. A lookup that
   * fails is said, and nothing is applied: Try again runs `retry`.
   */
  const lookUpTypedService: (data: {
    name: string;
    apply: (id: string | undefined) => void;
    retry: () => void;
  }) => void = useCallback(
    (data: {
      name: string;
      apply: (id: string | undefined) => void;
      retry: () => void;
    }): void => {
      void findServiceIdByName({ name: data.name })
        .then((id: string | undefined) => {
          retryServiceSearchRef.current = null;
          setServiceSearchError("");
          data.apply(id);
        })
        .catch((err: unknown) => {
          retryServiceSearchRef.current = data.retry;
          setServiceSearchError(API.getFriendlyErrorMessage(err as Error));
        });
    },
    [],
  );

  const [selectedLogId, setSelectedLogId] = useState<string | null>(null);
  const [pinnedSelectedLog, setPinnedSelectedLog] = useState<{
    id: string;
    log: Log;
  } | null>(null);
  const [focusedRowIndex, setFocusedRowIndex] = useState<number>(-1);
  const searchBarRef: React.RefObject<LogSearchBarRef> =
    useRef<LogSearchBarRef>(null!);
  const listCardRef: React.RefObject<HTMLDivElement> = useRef<HTMLDivElement>(
    null!,
  );
  const [isScrolledAway, setIsScrolledAway] = useState<boolean>(false);
  const [localLiveResumeOverride, setLocalLiveResumeOverride] =
    useState<boolean>(false);

  const [internalPage, setInternalPage] = useState<number>(1);
  const [internalPageSize, setInternalPageSize] =
    useState<number>(DEFAULT_PAGE_SIZE);
  const [localSortField, setLocalSortField] =
    useState<LogsTableSortField>("time");
  const [localSortOrder, setLocalSortOrder] = useState<SortOrder>(
    SortOrder.Descending,
  );
  const [internalSelectedColumns, setInternalSelectedColumns] = useState<
    Array<string>
  >(DEFAULT_LOGS_TABLE_COLUMNS);

  const [internalViewMode, setInternalViewMode] =
    useState<LogsViewMode>("list");

  const [showKeyboardShortcuts, setShowKeyboardShortcuts] =
    useState<boolean>(false);

  /*
   * Below md there is no room for the facet sidebar beside the list: at phone
   * width it squeezed the list card to ~120px. There the sidebar stacks above
   * the list instead, folded behind a "Filters" toggle in the toolbar so the
   * list stays the first thing on screen. From md up the sidebar always shows
   * and the toggle is hidden, so this state only matters on small screens.
   */
  const [isFacetPanelOpen, setIsFacetPanelOpen] = useState<boolean>(false);
  const facetPanelId: string = useId();

  /*
   * Drag-zooming the histogram is a one-way trip on its own: it swaps the
   * window for a custom one and nothing remembers what the reader was
   * looking at. This keeps that window so a double-click on a chart, or
   * "Reset zoom" beside the picker, can hand it back. The analytics chart
   * shares the same zoom (see the provider below), so dragging across
   * either one retimes the whole viewer, and either one zooms back out. A
   * viewer pinned to the window of a zoom offered around it (a telemetry
   * snapshot's primary explorer) follows that zoom instead, so a drag here
   * retimes everything that zoom does.
   */
  const viewerZoom: ViewerTimeRangeZoom = useViewerTimeRangeZoom({
    timeRange: props.timeRange,
    onTimeRangeSelect: props.onHistogramTimeRangeSelect,
    onTimeRangeChange: props.onTimeRangeChange,
  });

  useEffect(() => {
    setFilterData(props.filterData);
  }, [props.filterData]);

  useEffect(() => {
    if (props.sortField) {
      setLocalSortField(props.sortField);
    }
  }, [props.sortField]);

  useEffect(() => {
    if (props.sortOrder) {
      setLocalSortOrder(props.sortOrder);
    }
  }, [props.sortOrder]);

  useEffect(() => {
    if (props.pageSize) {
      setInternalPageSize(props.pageSize);
    }
  }, [props.pageSize]);

  useEffect(() => {
    if (props.selectedColumns) {
      setInternalSelectedColumns(
        normalizeLogsTableColumns(props.selectedColumns),
      );
    }
  }, [props.selectedColumns]);

  const currentPage: number = props.page ?? internalPage;
  const pageSize: number = props.pageSize ?? internalPageSize;

  const logsBeforePage: number = (Math.max(currentPage, 1) - 1) * pageSize;

  /*
   * The total the toolbar and the footer may print as "of N" and number
   * pages by. Undefined while the logs list endpoint has only said whether
   * more logs follow: it skips COUNT(*), and its `count` is a lower bound
   * that read as "51 results · Page 1 of 2" over millions of logs.
   */
  const pagingTotal: number | undefined =
    props.totalCount === undefined
      ? props.logs.length
      : ResultTotalUtil.getPagingTotal({
          resultTotal: props.resultTotal,
          hasMore: props.hasMore,
          totalCount: props.totalCount,
          rowCount: props.logs.length,
          skip: logsBeforePage,
        });

  const totalItems: number =
    pagingTotal ?? props.totalCount ?? props.logs.length;

  const totalPages: number = Math.max(
    1,
    Math.ceil(totalItems / Math.max(pageSize, 1)),
  );

  const sortField: LogsTableSortField = props.sortField ?? localSortField;
  const sortOrder: SortOrder = props.sortOrder ?? localSortOrder;

  const shouldClientSort: boolean = !props.onSortChange;

  const sortedLogs: Array<Log> = useMemo(() => {
    if (!shouldClientSort) {
      return props.logs;
    }

    const cloned: Array<Log> = [...props.logs];

    cloned.sort((a: Log, b: Log) => {
      if (sortField === "time") {
        const aTime: number =
          Number(a.timeUnixNano) ||
          (a.time ? OneUptimeDate.fromString(a.time).getTime() : 0);
        const bTime: number =
          Number(b.timeUnixNano) ||
          (b.time ? OneUptimeDate.fromString(b.time).getTime() : 0);

        if (aTime === bTime) {
          return 0;
        }

        return sortOrder === SortOrder.Descending
          ? bTime - aTime
          : aTime - bTime;
      }

      const aSeverity: number = getSeverityWeight(a.severityText?.toString());
      const bSeverity: number = getSeverityWeight(b.severityText?.toString());

      if (aSeverity === bSeverity) {
        return 0;
      }

      return sortOrder === SortOrder.Descending
        ? bSeverity - aSeverity
        : aSeverity - bSeverity;
    });

    return cloned;
  }, [props.logs, shouldClientSort, sortField, sortOrder]);

  const shouldClientPaginate: boolean = props.totalCount === undefined;

  const paginatedLogs: Array<Log> = useMemo(() => {
    if (!shouldClientPaginate) {
      return sortedLogs;
    }

    if (sortedLogs.length === 0) {
      return [];
    }

    const safePage: number = Math.min(Math.max(currentPage, 1), totalPages);
    const startIndex: number = (safePage - 1) * pageSize;
    return sortedLogs.slice(startIndex, startIndex + pageSize);
  }, [sortedLogs, shouldClientPaginate, currentPage, totalPages, pageSize]);

  const displayedLogs: Array<Log> = shouldClientPaginate
    ? paginatedLogs
    : sortedLogs;

  useEffect(() => {
    if (!shouldClientPaginate || props.page !== undefined) {
      return;
    }

    const safePage: number = Math.min(Math.max(internalPage, 1), totalPages);

    if (safePage !== internalPage) {
      setInternalPage(safePage);
    }
  }, [shouldClientPaginate, props.page, internalPage, totalPages]);

  const isSelectedLogInDisplayed: boolean = useMemo(() => {
    if (!selectedLogId) {
      return false;
    }

    return displayedLogs.some((log: Log, index: number): boolean => {
      return resolveLogIdentifier(log, index) === selectedLogId;
    });
  }, [displayedLogs, selectedLogId]);

  const isInspectingLog: boolean =
    selectedLogId !== null || Boolean(props.openedLog?.log);

  const onInspectingChangeRef: React.MutableRefObject<
    ((isInspecting: boolean) => void) | undefined
  > = useRef<((isInspecting: boolean) => void) | undefined>(
    props.onInspectingChange,
  );
  onInspectingChangeRef.current = props.onInspectingChange;

  useEffect(() => {
    onInspectingChangeRef.current?.(isInspectingLog);
    if (!isInspectingLog) {
      setLocalLiveResumeOverride(false);
    }
  }, [isInspectingLog]);

  const isLiveOn: boolean = Boolean(props.liveOptions?.isLive);
  const onScrollPauseChangeRef: React.MutableRefObject<
    ((isPaused: boolean) => void) | undefined
  > = useRef<((isPaused: boolean) => void) | undefined>(
    props.liveOptions?.onScrollPauseChange,
  );
  onScrollPauseChangeRef.current = props.liveOptions?.onScrollPauseChange;

  useEffect(() => {
    if (!isLiveOn) {
      setIsScrolledAway(false);
      setLocalLiveResumeOverride(false);
      onScrollPauseChangeRef.current?.(false);
      return;
    }

    const handleScroll: () => void = (): void => {
      const card: HTMLDivElement | null = listCardRef.current;
      const scrolledPastTop: boolean = Boolean(
        card &&
          typeof card.getBoundingClientRect === "function" &&
          card.getBoundingClientRect().top < -48 &&
          typeof window !== "undefined" &&
          window.scrollY > 48,
      );

      setIsScrolledAway((prev: boolean): boolean => {
        if (prev !== scrolledPastTop) {
          onScrollPauseChangeRef.current?.(scrolledPastTop);
          if (!scrolledPastTop) {
            setLocalLiveResumeOverride(false);
          }
        }
        return scrolledPastTop;
      });
    };

    window.addEventListener("scroll", handleScroll, { passive: true });
    return () => {
      window.removeEventListener("scroll", handleScroll);
    };
  }, [isLiveOn]);

  const isEffectiveLiveAutoPaused: boolean = Boolean(
    props.liveOptions?.isLive &&
      (props.liveOptions.isAutoPaused !== undefined
        ? props.liveOptions.isAutoPaused
        : !localLiveResumeOverride && (isInspectingLog || isScrolledAway)),
  );

  const handleLiveResume: () => void = useCallback((): void => {
    setIsScrolledAway(false);
    setLocalLiveResumeOverride(true);
    onScrollPauseChangeRef.current?.(false);
    const card: HTMLDivElement | null = listCardRef.current;
    if (card && typeof card.scrollIntoView === "function") {
      card.scrollIntoView({ block: "start" });
    }
    props.liveOptions?.onResume?.();
  }, [props.liveOptions]);

  useEffect(() => {
    if (!selectedLogId) {
      setPinnedSelectedLog(null);
      return;
    }

    /*
     * Keep an open log details panel pinned when displayedLogs refreshes (e.g.
     * during live tailing or an in-flight poll) so the panel never slams shut
     * mid-read. Update the pinned reference if the row is still on screen.
     */
    const matchingIndex: number = displayedLogs.findIndex(
      (log: Log, index: number): boolean => {
        return resolveLogIdentifier(log, index) === selectedLogId;
      },
    );

    if (matchingIndex >= 0) {
      setPinnedSelectedLog({
        id: selectedLogId,
        log: displayedLogs[matchingIndex]!,
      });
      return;
    }

    if (!pinnedSelectedLog || pinnedSelectedLog.id !== selectedLogId) {
      setSelectedLogId(null);
    }
  }, [displayedLogs, selectedLogId]);

  useEffect(() => {
    let isCancelled: boolean = false;

    const loadAttributes: () => Promise<void> = async (): Promise<void> => {
      try {
        const attributeResponse: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/telemetry/logs/get-attributes",
            ),
            data: {},
            headers: {
              ...ModelAPI.getCommonHeaders(),
            },
          });

        if (attributeResponse instanceof HTTPErrorResponse) {
          throw attributeResponse;
        }

        if (!isCancelled) {
          setLogAttributes(toValueList(attributeResponse.data["attributes"]));
        }
      } catch {
        if (!isCancelled) {
          setLogAttributes([]);
          setAttributesFailed(true);
        }
      } finally {
        if (!isCancelled) {
          setAttributesLoading(false);
        }
      }
    };

    void loadAttributes();

    return (): void => {
      isCancelled = true;
    };
  }, []);

  /*
   * The values the search bar offers once `@key:` is typed: looked up after
   * the reader pauses, for a key the project has, once per key and time
   * range (issue #4708). The time range is the one on screen, so the values
   * are those of the logs the reader is looking at.
   */
  const attributeValues: AttributeValueSuggestionsState =
    useAttributeValueSuggestions({
      searchText: searchQuery,
      attributeKeys: logAttributes,
      isAttributeKeysLoading: attributesLoading,
      hasAttributeKeysFailed: attributesFailed,
      ignoreKey: isLogSearchFieldAlias,
      scope: `logs|${ProjectUtil.getCurrentProjectId()?.toString() || ""}|${getTimeRangeScope(props.timeRange)}`,
      fetchValues: (attributeKey: string): Promise<Array<string>> => {
        return fetchAttributeValueSuggestions({
          signal: "logs",
          attributeKey: attributeKey,
          timeRange: props.timeRange,
        });
      },
    });

  const attributeValueSuggestions: Record<
    string,
    Array<string>
  > = attributeValues.valueSuggestions;

  // Reset focused row when displayed logs change
  useEffect(() => {
    setFocusedRowIndex(-1);
  }, [displayedLogs]);

  const resetPage: () => void = useCallback((): void => {
    if (props.onPageChange) {
      props.onPageChange(1);
    }

    if (props.page === undefined) {
      setInternalPage(1);
    }
  }, [props.onPageChange, props.page]);

  /*
   * The services read so far, by id - and the synthetic "Unknown Service"
   * under the project's own id: logs without a service.name are tagged
   * with it (ServiceType.Unknown) and have no Service row, so the rows and
   * the Service facet read "Unknown Service" rather than a raw id.
   */
  const serviceMap: Dictionary<Service> = useMemo(() => {
    const services: Dictionary<Service> = {};

    for (const [id, service] of servicesOnPage.knownServices) {
      services[id] = service;
    }

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (projectId) {
      services[projectId.toString()] =
        TelemetryServiceUtil.getUnknownService(projectId);
    }

    return services;
  }, [servicesOnPage.knownServices]);

  /*
   * What the rows, the sidebar and the suggestions read names from: the
   * stand-in for unattributed logs in the reader's language. `serviceMap`
   * keeps its English name, which a typed `service:` search still finds.
   */
  const drawnServiceMap: Dictionary<Service> = useMemo(() => {
    return TelemetryServiceUtil.withUnknownServiceNamed(serviceMap, translator);
    // The translator is new on every render; its language is what it adds.
  }, [serviceMap, translator.language]);

  const entityLookupMaps: LogsEntityLookupMaps = useMemo(() => {
    return { serviceMap: drawnServiceMap };
  }, [drawnServiceMap]);

  /*
   * primaryEntityId values the `service:` dropdown offers. The lazily
   * fetched attribute values override the parent's, as in the merge below.
   */
  const primaryEntitySuggestionIds: Array<string> = useMemo(() => {
    return (
      attributeValueSuggestions["primaryEntityId"] ||
      props.valueSuggestions?.["primaryEntityId"] ||
      []
    );
  }, [attributeValueSuggestions, props.valueSuggestions]);

  // The ids on screen that name services, read by their ids as they land.
  const serviceIdsOnScreen: Array<string> = useMemo(() => {
    return collectLogsServiceIdsToRead({
      filters: [
        ...(props.baseActiveFilters || []),
        ...(props.activeFilters || []),
      ],
      logs: displayedLogs,
      facetData: props.facetData,
      suggestionIds: primaryEntitySuggestionIds,
    });
  }, [
    props.baseActiveFilters,
    props.activeFilters,
    displayedLogs,
    props.facetData,
    primaryEntitySuggestionIds,
  ]);

  useEffect(() => {
    void servicesOnPage.readServicesOf(serviceIdsOnScreen);
  }, [serviceIdsOnScreen]);

  // Those whose service read has not answered yet, as one key.
  const unansweredServiceIds: string = serviceIdsOnScreen
    .filter((id: string): boolean => {
      return !servicesOnPage.isAnswered(id);
    })
    .join(",");

  /*
   * One resolver request for every id on screen the services read cannot
   * name: chips, the Service column / details header of the displayed logs,
   * `service:` suggestions and sidebar facet rows - a RUM application's, a
   * serverless function's, a host's or a cluster's. An id read as a service
   * is held back until that read answers, so one it names is not looked up
   * twice.
   */
  const entityResolutionRequest: LogsEntityResolutionRequest = useMemo(() => {
    const request: LogsEntityResolutionRequest = collectLogsEntityIdsToResolve({
      filters: [
        ...(props.baseActiveFilters || []),
        ...(props.activeFilters || []),
      ],
      logs: displayedLogs,
      facetData: props.facetData,
      suggestionIds: primaryEntitySuggestionIds,
      maps: entityLookupMaps,
    });
    const waiting: Set<string> = new Set<string>(
      unansweredServiceIds ? unansweredServiceIds.split(",") : [],
    );

    return {
      ids: request.ids.filter((id: string): boolean => {
        return !waiting.has(id.toLowerCase());
      }),
      typeHints: request.typeHints,
    };
  }, [
    props.baseActiveFilters,
    props.activeFilters,
    displayedLogs,
    props.facetData,
    primaryEntitySuggestionIds,
    entityLookupMaps,
    unansweredServiceIds,
  ]);

  /*
   * The names, and the ids every read answered nothing for: a chip naming
   * one reads "No longer available" (#11213). An id read as a service is
   * only asked of the resolver once that read answered without it, so it
   * is never said to be gone while a read of it is in flight.
   */
  const entityLookup: TelemetryEntityLookup = useTelemetryEntityLookup(
    entityResolutionRequest.ids,
    { typeHints: entityResolutionRequest.typeHints },
  );
  const entityNameMap: TelemetryEntityNameMap = entityLookup.names;

  const primaryEntitySuggestions: PrimaryEntitySuggestions = useMemo(() => {
    return resolvePrimaryEntitySuggestions({
      ids: primaryEntitySuggestionIds,
      facetValues: props.facetData?.["primaryEntityId"],
      serviceMap: drawnServiceMap,
      resourceMaps: entityLookupMaps,
      entityNameMap,
    });
  }, [
    primaryEntitySuggestionIds,
    props.facetData,
    drawnServiceMap,
    entityLookupMaps,
    entityNameMap,
  ]);

  const handleSearchSubmit: (search?: string) => void = useCallback(
    (search: string = searchQuery): void => {
      const queryFilter: Record<string, unknown> = queryStringToFilter(
        search,
      ) as Record<string, unknown>;

      const applySearch: () => void = (): void => {
        const mergedFilter: Query<Log> = {
          ...filterData,
          ...queryFilter,
        } as Query<Log>;

        setServiceSearchError("");
        resetPage();
        setSelectedLogId(null);
        setPinnedSelectedLog(null);
        props.onSearchSubmit?.(search);
        props.onFilterChanged(mergedFilter);
      };

      // Resolve human-readable service name to UUID if needed
      if (
        !queryFilter["primaryEntityId"] ||
        typeof queryFilter["primaryEntityId"] !== "string"
      ) {
        applySearch();
        return;
      }

      const serviceName: string = queryFilter["primaryEntityId"] as string;
      const resolvedId: string | undefined = resolveServiceNameToId(
        serviceName,
        serviceMap,
        primaryEntitySuggestions.labelToId,
      );

      if (resolvedId || ObjectID.isValidUUID(serviceName.trim())) {
        queryFilter["primaryEntityId"] = resolvedId || serviceName.trim();
        applySearch();
        return;
      }

      // A name the page has not read: looked up on the server.
      lookUpTypedService({
        name: serviceName,
        apply: (id: string | undefined): void => {
          if (id) {
            queryFilter["primaryEntityId"] = id;
          }

          applySearch();
        },
        retry: (): void => {
          handleSearchSubmit(search);
        },
      });
    },
    [
      searchQuery,
      serviceMap,
      primaryEntitySuggestions,
      filterData,
      resetPage,
      props,
    ],
  );

  // Scroll focused row into view
  useEffect(() => {
    if (focusedRowIndex < 0) {
      return;
    }

    // Use requestAnimationFrame to ensure the DOM has updated with data-focused
    requestAnimationFrame(() => {
      const focusedRow: Element | null = document.querySelector(
        `tr[data-focused="true"]`,
      );
      if (focusedRow) {
        focusedRow.scrollIntoView({ block: "nearest" });
      }
    });
  }, [focusedRowIndex]);

  // Keyboard shortcuts: j/k navigate, Enter expand/collapse, Escape close, / focus search, Ctrl+Enter apply
  useEffect(() => {
    const handleKeyDown: (e: KeyboardEvent) => void = (
      e: KeyboardEvent,
    ): void => {
      const target: EventTarget | null = e.target;
      const isInputFocused: boolean =
        target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement ||
        (target instanceof HTMLElement && target.isContentEditable);

      // Ctrl+Enter applies filters even when search bar is focused
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
        if (hasOpenModalDialog(document)) {
          return;
        }
        e.preventDefault();
        handleSearchSubmit();
        return;
      }

      // Skip other shortcuts when an input is focused or a modal dialog is open
      if (isInputFocused || hasOpenModalDialog(document)) {
        return;
      }

      if (e.key === "/") {
        e.preventDefault();
        searchBarRef.current?.focus();
        return;
      }

      if (e.key === "?") {
        e.preventDefault();
        setShowKeyboardShortcuts((prev: boolean) => {
          return !prev;
        });
        return;
      }

      if (e.key === "Escape") {
        if (showKeyboardShortcuts) {
          setShowKeyboardShortcuts(false);
          return;
        }
        if (selectedLogId) {
          setSelectedLogId(null);
          setPinnedSelectedLog(null);
        }
        return;
      }

      const logCount: number = displayedLogs.length;

      if (logCount === 0) {
        return;
      }

      if (e.key === "j") {
        e.preventDefault();
        setFocusedRowIndex((prev: number): number => {
          return Math.min(prev + 1, logCount - 1);
        });
        return;
      }

      if (e.key === "k") {
        e.preventDefault();
        setFocusedRowIndex((prev: number): number => {
          return Math.max(prev - 1, 0);
        });
        return;
      }

      /*
       * l copies the link to the row the keyboard is on - or, with none,
       * the opened one - as the row's Copy Link does (#9944). Never with a
       * modifier: Ctrl+L and ⌘L are the browser's address bar.
       */
      if (e.key === "l" && !e.ctrlKey && !e.metaKey && !e.altKey) {
        const log: Log | undefined = getShortcutLog({
          logs: displayedLogs,
          focusedRowIndex,
          selectedLogId,
        });
        const link: string =
          log && props.getLogLink ? props.getLogLink(log) || "" : "";

        if (link) {
          e.preventDefault();
          void copyLogLineLink({ link, translator });
        }

        return;
      }

      if (e.key === "Enter") {
        /*
         * Enter on a button or a link presses it, and is no more than that:
         * on an opened row's Copy Link or Close it also opened or closed the
         * row the list's own focus was on, so the panel it was pressed in
         * closed under the reader.
         */
        if (isPressableControl(target)) {
          return;
        }

        if (focusedRowIndex >= 0 && focusedRowIndex < logCount) {
          const log: Log = displayedLogs[focusedRowIndex]!;
          const rowId: string = resolveLogIdentifier(log, focusedRowIndex);
          setSelectedLogId((currentSelected: string | null) => {
            if (currentSelected === rowId) {
              setPinnedSelectedLog(null);
              return null;
            }
            setPinnedSelectedLog({ id: rowId, log });
            return rowId;
          });
        }
        return;
      }
    };

    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [
    displayedLogs,
    focusedRowIndex,
    selectedLogId,
    showKeyboardShortcuts,
    handleSearchSubmit,
    props.getLogLink,
    translator,
  ]);

  const handlePageChange: (page: number) => void = (page: number): void => {
    if (props.onPageChange) {
      props.onPageChange(page);
    }

    if (props.page === undefined) {
      setInternalPage(page);
    }

    setSelectedLogId(null);
    setPinnedSelectedLog(null);
  };

  const handlePageSizeChange: (size: number) => void = (size: number): void => {
    if (props.onPageSizeChange) {
      props.onPageSizeChange(size);
    }

    if (props.pageSize === undefined) {
      setInternalPageSize(size);
    }

    resetPage();
    setSelectedLogId(null);
    setPinnedSelectedLog(null);
  };

  const handleSortChange: (field: LogsTableSortField) => void = (
    field: LogsTableSortField,
  ): void => {
    const isSameField: boolean = sortField === field;
    const nextOrder: SortOrder = isSameField
      ? sortOrder === SortOrder.Descending
        ? SortOrder.Ascending
        : SortOrder.Descending
      : SortOrder.Descending;

    setLocalSortField(field);
    setLocalSortOrder(nextOrder);

    props.onSortChange?.(field, nextOrder);

    resetPage();
    setSelectedLogId(null);
    setPinnedSelectedLog(null);
  };

  /*
   * Enrich active filters with resolved display values (e.g. service names).
   * Preloaded maps first, then a name the parent already supplied, then the
   * generic resolver for entities the maps do not cover (see
   * LogsEntityNames.enrichLogsActiveFilter). Base (read-only) chips go
   * through the same rules so a scope chip handed over as a bare id still
   * gets named, while one the parent already named is left alone.
   * Must be before early returns to maintain consistent hook call order.
   */
  const enrichedActiveFilters: Array<ActiveFilter> = useMemo(() => {
    return enrichLogsActiveFilters(
      props.activeFilters,
      entityLookupMaps,
      entityNameMap,
      entityLookup.notFound,
    );
  }, [
    props.activeFilters,
    entityLookupMaps,
    entityNameMap,
    entityLookup.notFound,
  ]);

  const enrichedBaseActiveFilters: Array<ActiveFilter> = useMemo(() => {
    return enrichLogsActiveFilters(
      props.baseActiveFilters,
      entityLookupMaps,
      entityNameMap,
      entityLookup.notFound,
    );
  }, [
    props.baseActiveFilters,
    entityLookupMaps,
    entityNameMap,
    entityLookup.notFound,
  ]);

  /*
   * Replace primaryEntityId UUIDs with human-readable names in value suggestions,
   * and merge in the lazily-fetched attribute value suggestions.
   * Must be before early returns to maintain consistent hook call order.
   */
  const resolvedValueSuggestions: Record<string, Array<string>> | undefined =
    useMemo(() => {
      const hasParentSuggestions: boolean = Boolean(props.valueSuggestions);
      const hasAttributeSuggestions: boolean =
        Object.keys(attributeValueSuggestions).length > 0;

      if (!hasParentSuggestions && !hasAttributeSuggestions) {
        return undefined;
      }

      const suggestions: Record<string, Array<string>> = {
        ...(props.valueSuggestions || {}),
        ...attributeValueSuggestions,
      };

      if (suggestions["primaryEntityId"]) {
        suggestions["primaryEntityId"] = primaryEntitySuggestions.labels;
      }

      return suggestions;
    }, [
      props.valueSuggestions,
      primaryEntitySuggestions,
      attributeValueSuggestions,
    ]);

  /*
   * Wrap onFieldValueSelect to resolve service names back to UUIDs
   * Must be before early returns to maintain consistent hook call order.
   */
  const handleFieldValueSelectWithServiceResolve:
    | ((fieldKey: string, value: string) => void)
    | undefined = useMemo(() => {
    if (!props.onFieldValueSelect) {
      return undefined;
    }

    const select: (fieldKey: string, value: string) => void = (
      fieldKey: string,
      value: string,
    ): void => {
      if (fieldKey === "service") {
        const resolvedId: string | undefined = resolveServiceNameToId(
          value,
          serviceMap,
          primaryEntitySuggestions.labelToId,
        );

        if (resolvedId) {
          props.onFieldValueSelect!(fieldKey, resolvedId);
          return;
        }

        // A name the page has not read (an id typed in names itself).
        if (!ObjectID.isValidUUID(value.trim())) {
          lookUpTypedService({
            name: value,
            apply: (id: string | undefined): void => {
              props.onFieldValueSelect!(fieldKey, id || value);
            },
            retry: (): void => {
              select(fieldKey, value);
            },
          });
          return;
        }
      }

      props.onFieldValueSelect!(fieldKey, value);
    };

    return select;
  }, [
    props.onFieldValueSelect,
    serviceMap,
    primaryEntitySuggestions,
    lookUpTypedService,
  ]);

  /*
   * Mirror onFieldValueSelect for negated search tokens and attribute Exclude
   * actions: resolve service names to UUIDs before calling onFieldValueExclude.
   */
  const handleFieldValueExcludeWithServiceResolve:
    | ((fieldKey: string, value: string) => void)
    | undefined = useMemo(() => {
    if (!props.onFieldValueExclude) {
      return undefined;
    }

    const exclude: (fieldKey: string, value: string) => void = (
      fieldKey: string,
      value: string,
    ): void => {
      if (fieldKey === "service") {
        const resolvedId: string | undefined = resolveServiceNameToId(
          value,
          serviceMap,
          primaryEntitySuggestions.labelToId,
        );

        if (resolvedId) {
          props.onFieldValueExclude!(fieldKey, resolvedId);
          return;
        }

        if (!ObjectID.isValidUUID(value.trim())) {
          lookUpTypedService({
            name: value,
            apply: (id: string | undefined): void => {
              props.onFieldValueExclude!(fieldKey, id || value);
            },
            retry: (): void => {
              exclude(fieldKey, value);
            },
          });
          return;
        }
      }

      props.onFieldValueExclude!(fieldKey, value);
    };

    return exclude;
  }, [
    props.onFieldValueExclude,
    serviceMap,
    primaryEntitySuggestions,
    lookUpTypedService,
  ]);

  const handleExcludeByAttribute:
    | ((key: string, value: string) => void)
    | undefined = useMemo(() => {
    if (handleFieldValueExcludeWithServiceResolve) {
      return handleFieldValueExcludeWithServiceResolve;
    }

    if (props.onFacetExclude) {
      return (key: string, value: string): void => {
        props.onFacetExclude!(`attributes.${key}`, value);
      };
    }

    return undefined;
  }, [handleFieldValueExcludeWithServiceResolve, props.onFacetExclude]);

  const selectedColumns: Array<string> = props.selectedColumns
    ? normalizeLogsTableColumns(props.selectedColumns)
    : internalSelectedColumns;

  /*
   * The list's columns as wide as a person made them (Table/ColumnResize):
   * one set of widths for every logs list they read - the explorer's, an
   * incident's, a service's - which all draw the same columns.
   */
  const resizableColumns: ResizableColumns = useResizableColumns({
    tableKey: LOGS_TABLE_COLUMN_WIDTHS_KEY,
    columns: selectedColumns.map(
      (columnId: string, index: number): { id: string; cellNumber: number } => {
        return { id: columnId, cellNumber: index + 1 };
      },
    ),
    // The list draws it in the cell that ends its rows (LogsTable).
    hasOwnReset: true,
  });

  const availableColumns: Array<LogsTableColumnOption> = useMemo(() => {
    const attributeColumns: Array<LogsTableColumnOption> = [...logAttributes]
      .sort((left: string, right: string) => {
        return left.localeCompare(right);
      })
      .map((attributeKey: string): LogsTableColumnOption => {
        return {
          id: getLogsAttributeColumnId(attributeKey),
          label: attributeKey,
          attributeKey,
        };
      });

    return [...CORE_LOGS_TABLE_COLUMN_OPTIONS, ...attributeColumns];
  }, [logAttributes]);

  const currentViewMode: LogsViewMode = props.viewMode ?? internalViewMode;

  const handleViewModeChange: (mode: LogsViewMode) => void = (
    mode: LogsViewMode,
  ): void => {
    if (!props.viewMode) {
      setInternalViewMode(mode);
    }

    props.onViewModeChange?.(mode);
  };

  const showSidebar: boolean =
    props.showFacetSidebar !== false && Boolean(props.facetData);

  // The analytics view replaces the sidebar, so there is nothing to toggle.
  const showFacetPanelToggle: boolean =
    showSidebar && currentViewMode !== "analytics";

  const toolbarProps: LogsViewerToolbarProps = {
    /*
     * Without a total, what the list has shown so far, marked as a lower
     * bound — never the endpoint's `skip + rows + 1` read as a total.
     */
    resultCount:
      pagingTotal === undefined
        ? logsBeforePage + props.logs.length
        : totalItems,
    isResultCountLowerBound: pagingTotal === undefined,
    resultTotal: props.resultTotal,
    rowsThroughPage: logsBeforePage + props.logs.length,
    hideResultCount: Boolean(props.listError),
    currentPage,
    // No "of N" until there is an N.
    totalPages: pagingTotal === undefined ? undefined : totalPages,
    viewMode: currentViewMode,
    onViewModeChange: handleViewModeChange,
    savedViews: props.savedViews,
    savedViewCount: props.savedViewCount,
    onSavedViewSearch: props.onSavedViewSearch,
    selectedSavedViewId: props.selectedSavedViewId,
    onSavedViewSelect: props.onSavedViewSelect,
    onClearSavedView: props.onClearSavedView,
    onCreateSavedView: props.onCreateSavedView,
    onEditSavedView: props.onEditSavedView,
    onDeleteSavedView: props.onDeleteSavedView,
    onUpdateCurrentSavedView: props.onUpdateCurrentSavedView,
    ...(props.onSelectedColumnsChange || props.selectedColumns
      ? {
          availableColumns,
          selectedColumns,
          onSelectedColumnsChange: (columns: Array<string>) => {
            const nextColumns: Array<string> =
              normalizeLogsTableColumns(columns);

            if (!props.selectedColumns) {
              setInternalSelectedColumns(nextColumns);
            }

            props.onSelectedColumnsChange?.(nextColumns);
          },
        }
      : {}),
    onExportCSV: () => {
      exportLogs(displayedLogs, LogExportFormat.CSV, selectedColumns);
    },
    onExportJSON: () => {
      exportLogs(displayedLogs, LogExportFormat.JSON, selectedColumns);
    },
    ...(props.liveOptions
      ? {
          liveOptions: {
            ...props.liveOptions,
            isAutoPaused: isEffectiveLiveAutoPaused,
          },
        }
      : {}),
    ...(props.timeRange && viewerZoom.onTimeRangeChange
      ? {
          timeRange: props.timeRange,
          onTimeRangeChange: viewerZoom.onTimeRangeChange,
          /*
           * A followed zoom's way back is shown by whoever offers it (an
           * event's telemetry card, beside its time picker): one Reset zoom
           * per zoom.
           */
          showResetZoom: !viewerZoom.followsEnclosingZoom,
        }
      : {}),
    showKeyboardShortcuts,
    onToggleKeyboardShortcuts: () => {
      setShowKeyboardShortcuts((prev: boolean) => {
        return !prev;
      });
    },
    onShowDocumentation: props.onShowDocumentation,
    onCreateMonitor: props.onCreateMonitor,
    onAddToDashboard: props.onAddToDashboard,
    onDeclareIncident: props.onDeclareIncident,
    signalPivotActions: props.signalPivotActions,
    ...(showFacetPanelToggle
      ? {
          facetPanelId,
          isFacetPanelOpen,
          onToggleFacetPanel: () => {
            setIsFacetPanelOpen((prev: boolean) => {
              return !prev;
            });
          },
        }
      : {}),
  };

  // A chip of the reader's own or a search in the bar (isNarrowedByReader).
  const isListNarrowedByReader: boolean = isNarrowedByReader({
    activeFilters: props.activeFilters,
    searchQuery: searchQuery,
  });

  const servicesError: string = servicesOnPage.error || serviceSearchError;

  const viewer: ReactElement = (
    <div className="space-y-2">
      {servicesError && (
        <ErrorMessage
          message={
            <ErrorSentence
              template="We couldn't load telemetry services. {{error}}"
              error={servicesError}
            />
          }
          onRefreshClick={() => {
            if (serviceSearchError) {
              const retry: (() => void) | null = retryServiceSearchRef.current;

              retryServiceSearchRef.current = null;
              setServiceSearchError("");
              retry?.();
              return;
            }

            void servicesOnPage.retry();
          }}
        />
      )}

      {props.showFilters && (
        <div>
          <LogsFilterCard
            ref={searchBarRef}
            logAttributes={logAttributes}
            searchQuery={searchQuery}
            onSearchQueryChange={handleSearchQueryChange}
            onSearchSubmit={handleSearchSubmit}
            valueSuggestions={resolvedValueSuggestions}
            onFieldValueSelect={handleFieldValueSelectWithServiceResolve}
            onFieldValueExclude={handleFieldValueExcludeWithServiceResolve}
            isAttributesLoading={attributesLoading}
            isValuesLoading={attributeValues.isLoading}
            valuesError={attributeValues.error}
            onRetryValues={attributeValues.retry}
            hasNoValues={attributeValues.hasNoValues}
            toolbar={<LogsViewerToolbar {...toolbarProps} />}
          />
        </div>
      )}

      {/* Active filter chips (read-only base filters + user-applied filters) */}
      {(enrichedBaseActiveFilters.length > 0 ||
        (enrichedActiveFilters.length > 0 && props.onRemoveFilter)) && (
        <ActiveFilterChips
          filters={[...enrichedBaseActiveFilters, ...enrichedActiveFilters]}
          onRemove={props.onRemoveFilter || (() => {})}
          onClearAll={props.onClearAllFilters || (() => {})}
          signal={props.lockedFilterSignal}
        />
      )}

      {/* What the search matched by an address's hash token, once (#10418) */}
      {!props.listError && (
        <HashedAddressSearchNote addresses={props.hashedAddresses} />
      )}

      {/* Histogram */}
      {/*
       * When the list says the search could not finish, a chart that could
       * not either steps aside rather than say it again: one message, one
       * Try again (which reruns the chart too).
       */}
      {props.histogramBuckets && !(props.listError && props.histogramError) && (
        <LogsHistogram
          buckets={props.histogramBuckets}
          isLoading={props.histogramLoading || false}
          error={props.histogramError}
          onRetry={props.onRetryHistogram}
          bucketIntervalMs={props.histogramBucketIntervalMs}
          bucketTimezone={props.histogramBucketTimezone}
          onTimeRangeSelect={viewerZoom.onTimeRangeSelect}
          onZoomOut={viewerZoom.onZoomOut}
        />
      )}

      {props.chartNote && (
        <p className="text-xs text-gray-500">{props.chartNote}</p>
      )}

      {/* Main content: analytics view or sidebar + table */}
      {currentViewMode === "analytics" ? (
        <LogsAnalyticsView
          timeRange={props.timeRange || { range: TimeRange.PAST_ONE_HOUR }}
          serviceIds={props.analyticsServiceIds}
          sessionIds={props.analyticsSessionIds}
          appliedFacetFilters={props.analyticsAppliedFacetFilters || new Map()}
          requestScope={props.analyticsScope}
          logAttributes={logAttributes}
        />
      ) : (
        /*
         * Facets + list. A column below md (the sidebar, when opened, stacks
         * above the list); side by side from md up.
         */
        <div
          className="flex flex-col gap-3 md:flex-row"
          data-testid={LOGS_VIEWER_MAIN_AREA_TEST_ID}
        >
          {showSidebar && props.facetData && (
            <LogsFacetSidebar
              id={facetPanelId}
              isCollapsedOnSmallScreens={!isFacetPanelOpen}
              facetData={props.facetData}
              isLoading={props.facetLoading || false}
              timedOutFacets={props.timedOutFacets}
              failedFacets={props.failedFacets}
              facetError={props.facetError}
              onRetryFacets={props.onRetryFacets}
              showCountsNotice={!props.listError}
              serviceMap={drawnServiceMap}
              entityNameMap={entityNameMap}
              onIncludeFilter={props.onFacetInclude || (() => {})}
              onExcludeFilter={props.onFacetExclude}
              onRemoveFilter={props.onRemoveFilter || (() => {})}
              activeFilters={props.activeFilters}
              savedViews={props.savedViews}
              savedViewCount={props.savedViewCount}
              onSavedViewSearch={props.onSavedViewSearch}
              selectedSavedViewId={props.selectedSavedViewId}
              onSavedViewSelect={props.onSavedViewSelect}
              onClearSavedView={props.onClearSavedView}
              onFacetSearchChange={props.onFacetSearchChange}
              onlyShowValuesInScope={hasLockedTelemetryScope(
                enrichedBaseActiveFilters,
              )}
            />
          )}

          <div
            ref={listCardRef}
            className="min-w-0 flex-1"
            data-testid={LOGS_VIEWER_LIST_TEST_ID}
          >
            <div className="overflow-hidden rounded-lg border border-gray-200 bg-white shadow-sm">
              {!props.showFilters && (
                <div className="border-b border-gray-100 bg-gray-50/50 px-4 py-3">
                  <LogsViewerToolbar {...toolbarProps} />
                </div>
              )}

              {isEffectiveLiveAutoPaused && (
                <TelemetryLivePausedBanner onResume={handleLiveResume} />
              )}

              {pinnedSelectedLog && !isSelectedLogInDisplayed && (
                <div
                  className="border-b border-gray-200 bg-gray-50/60 p-3"
                  data-testid="pinned-log-details-panel"
                >
                  <LogDetailsPanel
                    log={pinnedSelectedLog.log}
                    serviceMap={drawnServiceMap}
                    resourceEntityMaps={entityLookupMaps}
                    entityNameMap={entityNameMap}
                    onClose={() => {
                      setSelectedLogId(null);
                      setPinnedSelectedLog(null);
                    }}
                    getEntityRoute={props.getEntityRoute}
                    getTraceRoute={props.getTraceRoute}
                    getSpanRoute={props.getSpanRoute}
                    resolveSpanRoute={props.resolveSpanRoute}
                    getSessionRoute={props.getSessionRoute}
                    renderExtraSection={props.renderLogExtraSection}
                    getLogLink={props.getLogLink}
                    variant="embedded"
                    projectId={props.projectId}
                    onFilterByAttribute={
                      handleFieldValueSelectWithServiceResolve
                    }
                    onExcludeByAttribute={handleExcludeByAttribute}
                  />
                </div>
              )}

              {props.openedLog ? (
                <OpenedLogLine
                  opened={props.openedLog}
                  renderLog={(log: Log): ReactElement => {
                    return (
                      <LogDetailsPanel
                        log={log}
                        serviceMap={drawnServiceMap}
                        resourceEntityMaps={entityLookupMaps}
                        entityNameMap={entityNameMap}
                        onClose={() => {
                          props.openedLog?.onClose();
                        }}
                        getEntityRoute={props.getEntityRoute}
                        getTraceRoute={props.getTraceRoute}
                        getSpanRoute={props.getSpanRoute}
                        resolveSpanRoute={props.resolveSpanRoute}
                        getSessionRoute={props.getSessionRoute}
                        renderExtraSection={props.renderLogExtraSection}
                        getLogLink={props.getLogLink}
                        variant="embedded"
                        projectId={props.projectId}
                        onFilterByAttribute={
                          handleFieldValueSelectWithServiceResolve
                        }
                        onExcludeByAttribute={handleExcludeByAttribute}
                      />
                    );
                  }}
                />
              ) : (
                <></>
              )}

              {props.listError ? (
                <TelemetryLoadErrorMessage
                  error={props.listError}
                  subject="search"
                  onRetry={props.onRetryList}
                />
              ) : (
                <LogsTable
                  logs={displayedLogs}
                  serviceMap={drawnServiceMap}
                  resourceEntityMaps={entityLookupMaps}
                  entityNameMap={entityNameMap}
                  isLoading={props.isLoading}
                  focusedRowIndex={
                    focusedRowIndex >= 0 ? focusedRowIndex : undefined
                  }
                  emptyMessage={getLogsEmptyMessage({
                    noLogsMessage: props.noLogsMessage,
                    isNarrowedByReader: isListNarrowedByReader,
                    timeRange: props.timeRange,
                  })}
                  emptyContent={
                    isListNarrowedByReader
                      ? undefined
                      : props.emptyContentWhenUnfiltered
                  }
                  onRowClick={(log: Log, rowId: string) => {
                    setSelectedLogId((currentSelected: string | null) => {
                      if (currentSelected === rowId) {
                        setPinnedSelectedLog(null);
                        return null;
                      }

                      setPinnedSelectedLog({ id: rowId, log });
                      return rowId;
                    });
                  }}
                  selectedLogId={selectedLogId}
                  sortField={sortField}
                  sortOrder={sortOrder}
                  onSortChange={handleSortChange}
                  selectedColumns={selectedColumns}
                  resizableColumns={resizableColumns}
                  getEntityRoute={props.getEntityRoute}
                  getTraceRoute={props.getTraceRoute}
                  getSpanRoute={props.getSpanRoute}
                  resolveSpanRoute={props.resolveSpanRoute}
                  getLogLink={props.getLogLink}
                  renderExpandedContent={(log: Log) => {
                    return (
                      <LogDetailsPanel
                        log={log}
                        serviceMap={drawnServiceMap}
                        resourceEntityMaps={entityLookupMaps}
                        entityNameMap={entityNameMap}
                        onClose={() => {
                          setSelectedLogId(null);
                          setPinnedSelectedLog(null);
                        }}
                        getEntityRoute={props.getEntityRoute}
                        getTraceRoute={props.getTraceRoute}
                        getSpanRoute={props.getSpanRoute}
                        resolveSpanRoute={props.resolveSpanRoute}
                        getSessionRoute={props.getSessionRoute}
                        renderExtraSection={props.renderLogExtraSection}
                        getLogLink={props.getLogLink}
                        variant="embedded"
                        projectId={props.projectId}
                        onFilterByAttribute={
                          handleFieldValueSelectWithServiceResolve
                        }
                        onExcludeByAttribute={handleExcludeByAttribute}
                      />
                    );
                  }}
                />
              )}

              {/*
               * A first page that could not load has nothing to page through.
               * A later one keeps the way back to those that did.
               */}
              {(!props.listError || currentPage > 1) && (
                <LogsPagination
                  currentPage={currentPage}
                  totalItems={totalItems}
                  hasMore={
                    pagingTotal === undefined
                      ? props.hasMore ?? props.logs.length >= pageSize
                      : undefined
                  }
                  itemsOnCurrentPage={
                    props.resultTotal || props.hasMore !== undefined
                      ? props.logs.length
                      : undefined
                  }
                  pageSize={pageSize}
                  pageSizeOptions={PAGE_SIZE_OPTIONS}
                  onPageChange={handlePageChange}
                  onPageSizeChange={handlePageSizeChange}
                  isDisabled={props.isLoading}
                  isLoading={props.isLoading && props.logs.length === 0}
                  isError={Boolean(props.listError)}
                />
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );

  /*
   * The histogram, the analytics chart and the toolbar's "Reset zoom" all
   * work on this viewer's window, whatever page it sits in, so the viewer's
   * zoom shadows any zoom offered around it, unless that zoom is over this
   * very window: the viewer then hands that zoom on (see
   * useViewerTimeRangeZoom). A host that cannot zoom (no select handler)
   * leaves whatever surrounds the viewer in place.
   */
  if (!viewerZoom.zoom) {
    return viewer;
  }

  return (
    <TimeRangeZoomProvider zoom={viewerZoom.zoom}>
      {viewer}
    </TimeRangeZoomProvider>
  );
};

export default LogsViewer;
