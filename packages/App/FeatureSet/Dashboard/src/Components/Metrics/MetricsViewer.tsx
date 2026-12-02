import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import TelemetryViewer from "Common/UI/Components/TelemetryViewer/TelemetryViewer";
import TelemetryLoadErrorUtil, {
  TelemetryLoadError,
} from "Common/UI/Utils/Telemetry/TelemetryLoadError";
import {
  ActiveFilter,
  FacetConfig,
  FacetData,
  FacetValue,
  SearchHelpRow,
} from "Common/UI/Components/TelemetryViewer/types";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import Service from "Common/Models/DatabaseModels/Service";
import Incident from "Common/Models/DatabaseModels/Incident";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorType from "Common/Types/Monitor/MonitorType";
import MetricExplorerUrl from "Common/Utils/Metrics/MetricExplorerUrl";
import Dictionary from "Common/Types/Dictionary";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import AddTelemetryToDashboardModal, {
  buildMetricChartWidget,
  canAddTelemetryToDashboard,
} from "../Telemetry/AddTelemetryToDashboardModal";
import TelemetryExplorerActionBar from "../Telemetry/TelemetryExplorerActionBar";
import { buildTelemetryIncidentUrl } from "../Telemetry/TelemetryIncidentPrefill";
import Metric from "Common/Models/AnalyticsModels/Metric";
import ModelAPI, {
  ListResult as ModelListResult,
} from "Common/UI/Utils/ModelAPI/ModelAPI";
import AnalyticsModelAPI, {
  ListResult as AnalyticsListResult,
} from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Query from "Common/Types/BaseDatabase/Query";
import GroupBy from "Common/Types/BaseDatabase/GroupBy";
import Select from "Common/Types/BaseDatabase/Select";
import ObjectID from "Common/Types/ObjectID";
import Includes from "Common/Types/BaseDatabase/Includes";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  ServiceNameSearch,
  useServiceNameSearch,
} from "Common/UI/Utils/TelemetryServiceNameSearch";
import { SearchValuePredicate } from "Common/Types/Telemetry/TelemetrySearchQuery";
import {
  TelemetryServicesOnPage,
  useTelemetryServicesOnPage,
} from "../Telemetry/TelemetryServicesOnPage";
import useAttributeValueSuggestions, {
  AttributeValueSuggestionsState,
} from "Common/UI/Utils/Telemetry/UseAttributeValueSuggestions";
import { getTimeRangeScope } from "Common/UI/Utils/Telemetry/AttributeValueSuggestions";
import useStableValue from "Common/UI/Utils/UseStableValue";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import URL from "Common/Types/API/URL";
import Route from "Common/Types/API/Route";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import MetricsQuery from "Common/Types/Metrics/MetricsQuery";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregateBy from "Common/Types/BaseDatabase/AggregateBy";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import MetricRow from "./MetricRow";
import { SparklinePoint } from "./MetricSparkline";
import MetricUtil from "./Utils/Metrics";
import {
  FetchMetricRowValueOverrides,
  GetMetricRowAggregation,
  GetMetricRowGroup,
  GetMetricRowGroupGaps,
  MetricRowAggregation,
  MetricRowGroup,
  MetricRowGroupGap,
  MetricRowValueLabel,
  MetricRowValueOverride,
  MetricRowValueOverrideMap,
  getMetricPageNamesWithGapSections,
  getMetricRowGroupHeading,
  getMetricServiceIdsByName,
  isMetricRowGroupGapName,
  orderMetricNamesByGroup,
  resolveMetricRowValueOverride,
  withMetricRowGroupGaps,
} from "./Utils/MetricRowScope";
import MetricRowGroupHeading from "./MetricRowGroupHeading";
import {
  DatabaseTimePoint,
  getCompleteBucketSeries,
} from "../../Pages/Database/Utils/DatabaseServerTelemetryQueries";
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
import ServiceType from "Common/Types/Telemetry/ServiceType";
import IconProp from "Common/Types/Icon/IconProp";
import { TelemetryEntityNameMap } from "Common/UI/Utils/Telemetry/TelemetryEntityNames";
import {
  TelemetryEntityLookup,
  useTelemetryEntityLookup,
} from "Common/UI/Utils/Telemetry/UseTelemetryEntityNames";
import {
  MetricsEntityLookup,
  buildMetricsActiveFilterChips,
  buildMetricsIncludedFacetChip,
  collectMetricsEntityLookup,
  getMetricsAppliedEntityFilterIds,
  getMetricsExcludedEntityFilterIds,
} from "../../Utils/MetricsEntityChipDisplay";
import {
  FacetChoiceState,
  chooseFacetValueInChips,
} from "Common/UI/Components/TelemetryViewer/FacetExclusion";
import { FacetValueState } from "Common/UI/Components/TelemetryViewer/FacetSelection";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import { LockedEntityKeyDisplayMap } from "../../Utils/LockedEntityKeyChips";
import MetricSavedView from "Common/Models/DatabaseModels/MetricSavedView";
import TelemetrySavedViewState from "Common/Types/Telemetry/TelemetrySavedViewState";
import TelemetrySavedViewType from "Common/Types/Telemetry/TelemetrySavedViewType";
import EqualToOrNull from "Common/Types/BaseDatabase/EqualToOrNull";
import { DictionaryEntryValue } from "Common/UI/Components/Dictionary/DictionaryFilterOperator";
import {
  ATTRIBUTE_FACET_PREFIX,
  METRICS_FIELD_ALIAS_MAP,
  METRICS_KNOWN_FIELD_KEYS,
  MetricNameFilter,
  MetricsAttributeFilters,
  MetricsTextMatcher,
  ParsedMetricsSearch,
  mergeMetricsAttributeFilters,
  parseMetricsSearch,
  valueCarriesSearchSyntax,
} from "./MetricsSearchQuery";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONObject } from "Common/Types/JSON";
import { APP_API_URL } from "Common/UI/Config";
import { writeTelemetryViewerUrlState } from "../../Utils/TelemetryViewerUrlState";
import { buildUrlScopeOverrides } from "../../Utils/InitialSavedView";
import { shouldAdoptTimeRangeOverride } from "../../Utils/SharedTelemetryTimeCursor";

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

/*
 * Entity-scoped sparkline aggregates. MetricUtil.fetchSparklineAggregates has
 * no entityKeys passthrough, so the per-metric aggregate is issued directly
 * with the same `hasAny(entityKeys, [...])` constraint as the list query —
 * otherwise the sparkline numbers would span the whole project.
 */
async function fetchEntityScopedSparklineAggregates(data: {
  metricNames: Array<string>;
  attributes: MetricsAttributeFilters;
  startAndEndDate: InBetween<Date>;
  entityKeys: Array<string>;
  entityScope?: EntityScopeFilter | undefined;
  getAggregationType: (metricName: string) => MetricsAggregationType;
}): Promise<Map<string, AggregatedResult>> {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  if (!projectId || data.metricNames.length === 0) {
    return new Map();
  }

  const results: Array<[string, AggregatedResult]> = await Promise.all(
    data.metricNames.map(
      async (name: string): Promise<[string, AggregatedResult]> => {
        try {
          const query: Query<Metric> = {
            projectId,
            time: data.startAndEndDate,
            name,
          } as Query<Metric>;
          if (Object.keys(data.attributes).length > 0) {
            (query as Record<string, unknown>)["attributes"] = data.attributes;
          }
          if (data.entityKeys.length > 0) {
            (query as Record<string, unknown>)["entityKeys"] = new Includes(
              data.entityKeys,
            );
          }
          if (data.entityScope) {
            (query as Record<string, unknown>)["entityScope"] =
              data.entityScope;
          }
          const result: AggregatedResult =
            await AnalyticsModelAPI.aggregate<Metric>({
              modelType: Metric,
              aggregateBy: {
                query,
                aggregationType: data.getAggregationType(name),
                aggregateColumnName: "value",
                aggregationTimestampColumnName: "time",
                startTimestamp: data.startAndEndDate.startValue,
                endTimestamp: data.startAndEndDate.endValue,
                limit: LIMIT_PER_PROJECT,
                skip: 0,
              } as AggregateBy<Metric>,
            });
          return [name, result];
        } catch {
          return [name, { data: [] }];
        }
      },
    ),
  );

  return new Map(results);
}

const DEFAULT_PAGE_SIZE: number = 50;

/*
 * The syntax table. Every row here is honoured by the shared search grammar
 * in Common/Types/Telemetry/TelemetrySearchQuery — the table used to list
 * three rows for a parser that supported exact match and nothing else, so a
 * user who typed the wildcard every other search box teaches got an empty
 * list with no way to tell that the syntax, not the data, was missing.
 */
const SEARCH_HELP_ROWS: Array<SearchHelpRow> = [
  {
    syntax: "free text",
    description: "Search metric names",
    example: "http.server",
  },
  {
    syntax: "name:<fragment>",
    description: "Metric name contains",
    example: "name:http.server",
  },
  {
    syntax: "name:<glob>",
    description: "Metric name matches — * is any text, ? is one character",
    example: "name:http.server.*",
  },
  {
    syntax: "service:<name>",
    description: "Filter by service",
    example: "service:api",
  },
  {
    syntax: "@<attr>:<value>",
    description: "Filter by attribute",
    example: "@container.name:postgres",
  },
  {
    syntax: "@<attr>:<value>*",
    description: "Wildcard — * is any text, ? is one character",
    example: "@k8s.pod.name:api-*",
  },
  {
    syntax: "@<attr>:*",
    description: "Attribute is present",
    example: "@host.name:*",
  },
  {
    syntax: "@<attr>:~<text>",
    description: "Attribute contains",
    example: "@container.name:~postgres",
  },
  {
    syntax: "-<filter>",
    description: "Exclude — works with every filter above",
    example: "-@container.name:postgres",
  },
  {
    syntax: "@<attr>:(a OR b)",
    description: "Any of these values",
    example: "@http.method:(GET OR POST)",
  },
  {
    syntax: "@<attr>:>N",
    description: "Numeric comparison (also >=, <, <=)",
    example: "@http.status_code:>=500",
  },
];

interface InitialUrlState {
  search: string;
  filters: Array<ActiveFilter>;
  timeRange: RangeStartAndEndDateTime;
  page: number;
  pageSize: number;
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

const POSITIVE_INT_REGEX: RegExp = /^\d+$/;

/*
 * Parse filter state from `window.location.search` on first mount so refresh
 * + back-from-metric-detail restore the view rather than resetting it.
 * Defensive: malformed JSON / unknown enum / non-numeric values fall back to
 * defaults instead of throwing.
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
    savedViewId,
    hasRange,
  };
}

/*
 * Entity scope with attribute fallback (contract C4): compiles server-side
 * to `hasAny(entityKeys, [...]) OR attributes[attributeKey] = attributeValue`
 * so pre-entityKeys rows (no backfill) still match. Placed on analytics query
 * records verbatim under the key "entityScope".
 */
interface EntityScopeFilter {
  entityKeys: Array<string>;
  attributeKey: string;
  attributeValue: string;
}

interface Props {
  serviceIds?: Array<ObjectID> | undefined;
  /*
   * What the ids in `serviceIds` are. The slot is polymorphic — a RUM
   * application page passes its RumApplication id, a host page its Host id
   * — so the locked chip must not assume "Service". When set, the chip's key
   * is this type's label from the first render and the name lookup goes
   * straight to the right table. Display only; filtering is unchanged.
   */
  scopeEntityType?: ServiceType | undefined;
  /*
   * Restrict the service badges rendered in each row. This is separate from
   * serviceIds because some legacy entity pages use serviceIds with an ID
   * that does not belong to a Service.
   */
  serviceIdsToDisplay?: Array<ObjectID> | undefined;
  attributeFilters?: Record<string, string> | undefined;
  attributeFilterDisplayKeys?: Record<string, string> | undefined;
  /*
   * Display-only override of the locked attribute chip's value, keyed like
   * `attributeFilters` — e.g. a host page scoping by `resource.host.name`
   * can show the host's name while the filter keeps the identifier.
   */
  attributeFilterDisplayValues?: Record<string, string> | undefined;
  /*
   * Scope to a OneUptime entity by its stable entityKeys (membership) —
   * compiles to `hasAny(entityKeys, [...])` server-side.
   */
  entityKeysFilter?: Array<string> | undefined;
  /*
   * How the locked chip for each key in `entityKeysFilter` reads — an
   * Inventory item's "Kubernetes Pod: checkout-7d9f" instead of the key hash.
   * Display only: without it the chip still renders, as "Resource: <key>",
   * because a list filtered by an entity key with an empty chip bar is
   * exactly what left readers unable to tell the list was scoped at all.
   */
  entityKeyDisplays?: LockedEntityKeyDisplayMap | undefined;
  entityScope?: EntityScopeFilter | undefined;
  /*
   * The resource a row's chart is about, for its incident, alert and change
   * markers (EventOverlayScope), when its attribute filter does not say it:
   * a Cloud Resource's page passes `{ cloudResourceId }`, because the
   * namespace, dimensions and region its metrics are filtered by name no
   * row its incidents are linked to. Carried to the explorer beside the
   * filter; it never filters the metrics themselves.
   */
  eventScope?: Record<string, string> | undefined;
  /*
   * Controlled shared window (the entity telemetry hub). When set, the
   * viewer seeds from it and adopts every value change; the host is expected
   * to hand back whatever `onTimeRangeChange` lifted, so an echo of the
   * viewer's own change compares equal and is a no-op.
   */
  timeRangeOverride?: RangeStartAndEndDateTime | undefined;
  /*
   * Fired only for user-initiated window changes inside this viewer (the
   * toolbar picker) — never when adopting `timeRangeOverride` — so a
   * controlling host can follow without loops.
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
   * Row click behaviour. By default a row opens the metric in the explorer
   * (METRIC_VIEW), carrying the list's ATTRIBUTE scope. An entity-key scope
   * cannot travel there — the explorer charts by attribute filters only
   * (`entityKeys` reaches it just as the event-overlay scope) — so a list
   * scoped by `entityKeysFilter` alone, like a Database page, would open a
   * chart of the metric across the whole project.
   *
   * `onMetricClick` hands the click to the host instead (e.g. to chart the
   * metric in place with its own entity-key scope). `disableMetricDrillDown`
   * makes rows plain, non-interactive entries. `onMetricClick` wins when
   * both are set.
   */
  onMetricClick?: ((metric: MetricType) => void) | undefined;
  disableMetricDrillDown?: boolean | undefined;
  /*
   * Row values the host computes itself for the metric names it knows (see
   * Utils/MetricRowScope): those rows show the host's points, value, suffix
   * and caption instead of the per-bucket average of every series, and the
   * default aggregate is not fetched for them. Must be referentially stable
   * (useCallback): the sparklines refetch when it changes.
   */
  fetchRowValueOverrides?: FetchMetricRowValueOverrides | undefined;
  /*
   * The caption under every OTHER row's value (the default per-bucket
   * average), for a host whose overridden rows would otherwise read as the
   * same kind of number. Unset: no caption, as before.
   */
  defaultRowValueCaption?: string | undefined;
  /*
   * The aggregation a row reads its metric with, for a host that knows a
   * metric's series are parts of one number (Utils/MetricRowScope): a
   * Service Bus namespace's messages arrive once per queue, and the
   * namespace's count is their sum, not the average queue. Such a row's
   * sparkline and value are read with it, its caption says so, and a click
   * opens the explorer with it, so a monitor created from there reads the
   * same. It is asked with the range the list reads, as a sum of a level
   * holds at one-minute intervals only. A row read as a total (Sum, Count)
   * shows its whole intervals only, the ones that ended `settleMs` ago
   * (getMetricRowPoints). A row the host computes itself
   * (fetchRowValueOverrides) keeps the host's value. Undefined for a name:
   * the per-bucket average of every series, as before. Must be
   * referentially stable: the sparklines refetch when it changes.
   */
  getRowAggregation?: GetMetricRowAggregation | undefined;
  /*
   * The section each row is listed in, for a host that knows what its
   * metrics are about (Utils/MetricRowScope, 4.): a cloud resource's key
   * metrics read in Availability, Traffic, Errors, Latency and the rest,
   * most important first, each under its heading, and its other metrics
   * after them. A list scoped to the names its attributes match pages
   * through them in that order; any other list orders each page so.
   * Undefined: one list in name order, as before. Must be referentially
   * stable: the list reorders when it changes.
   */
  getRowGroup?: GetMetricRowGroup | undefined;
  /*
   * The metrics each section should hold and the list found no data of in
   * its range (Utils/MetricRowScope, 5.): a cloud resource's key metrics it
   * did not report. Each section's heading says how many, folded away, and
   * opens to what renderRowGroupGap draws of them; a section none of whose
   * metrics reported is drawn as its heading alone. Worked out only for a
   * list in sections whose names are known before it is read, and that no
   * search or filter narrows: narrowed, every other metric would read as
   * missing. Must be referentially stable.
   */
  getRowGroupGaps?: GetMetricRowGroupGaps | undefined;
  renderRowGroupGap?: ((gap: MetricRowGroupGap) => ReactElement) | undefined;
  /*
   * The unit a row's value is in, for a host that knows a metric's declared
   * unit is wrong in its scope (MariaDB reports `mysql.buffer_pool.limit`,
   * declared in bytes, as a page count). Undefined keeps the metric's own.
   * Applies to every row, whoever computed its value.
   */
  getRowValueUnit?: ((metricName: string) => string | undefined) | undefined;
  /*
   * The Metrics page's explorer: an empty list that no filter or search
   * narrows offers the setup guide and a longer range instead of "try
   * adjusting filters" (Telemetry/TelemetryFirstSteps). Embeds leave it
   * unset.
   */
  offersSetupWhenEmpty?: boolean | undefined;
}

/*
 * What a row click does (see Props.onMetricClick / disableMetricDrillDown):
 * the host's handler, nothing (undefined — the row renders as a plain,
 * non-interactive entry), or the default explorer navigation.
 */
export function getMetricRowClickHandler(data: {
  metric: MetricType;
  onMetricClick?: ((metric: MetricType) => void) | undefined;
  disableMetricDrillDown?: boolean | undefined;
  navigate: (metric: MetricType) => void;
}): (() => void) | undefined {
  const onMetricClick: ((metric: MetricType) => void) | undefined =
    data.onMetricClick;

  if (onMetricClick) {
    return (): void => {
      onMetricClick(data.metric);
    };
  }

  if (data.disableMetricDrillDown) {
    return undefined;
  }

  return (): void => {
    data.navigate(data.metric);
  };
}

/*
 * The points a row read with this aggregation shows. A total per interval
 * (Sum, Count) counts what had arrived in it: the range's newest interval
 * is still filling, its oldest began before the range did, and a source
 * that delivers late (a cloud's metrics, `settleMs`) leaves the newest ones
 * short for minutes after they end. Drawn as they were, a namespace's
 * messages over a day fell at both ends of the line, and its value - the
 * newest interval - read the few minutes that had arrived. So such a row
 * keeps its whole intervals (getCompleteBucketSeries, as the Queue and
 * Database pages' counts do), and its value is the newest whole one. Any
 * other aggregation reads as it did, partial intervals and all.
 */
export function getMetricRowPoints(data: {
  points: Array<SparklinePoint>;
  aggregationType: MetricsAggregationType;
  startAndEndDate: InBetween<Date>;
  settleMs?: number | undefined;
  now?: number | undefined;
}): Array<SparklinePoint> {
  if (
    data.aggregationType !== MetricsAggregationType.Sum &&
    data.aggregationType !== MetricsAggregationType.Count
  ) {
    return data.points;
  }

  const whole: Array<DatabaseTimePoint> = getCompleteBucketSeries(
    data.points.map((point: SparklinePoint): DatabaseTimePoint => {
      return { x: new Date(point.time), y: point.value };
    }),
    {
      start: data.startAndEndDate.startValue,
      end: data.startAndEndDate.endValue,
    },
    (data.now ?? Date.now()) - Math.max(0, data.settleMs || 0),
  );

  return whole.map((point: DatabaseTimePoint): SparklinePoint => {
    return { time: point.x.toISOString(), value: point.y };
  });
}

/*
 * What a `service:<fragment>` token resolves to against the services the
 * server's search found for it (#10921): the ids it keeps, or that it kept
 * none - or, negated, the ids it leaves out. Null when there is no token,
 * or no search to resolve it against (a scoped view never searches; one is
 * on its way), in which case the token is not applied.
 */
export interface MetricsServiceTokenResolution {
  serviceIds: Array<string>;
  // A negated token's services: the metrics none of them reports.
  excludedServiceIds: Array<string>;
  matchedNothing: boolean;
}

export function resolveMetricsServiceToken(
  serviceMatcher: MetricsTextMatcher | null,
  services: Array<Service> | null,
  exclusionMatcher?: MetricsTextMatcher | null,
): MetricsServiceTokenResolution | null {
  if (!serviceMatcher || !services) {
    return null;
  }

  const idsMatching: (matcher: MetricsTextMatcher) => Array<string> = (
    matcher: MetricsTextMatcher,
  ): Array<string> => {
    const ids: Array<string> = [];

    for (const service of services) {
      if (service.id && service.name && matcher(service.name.toString())) {
        ids.push(service.id.toString());
      }
    }

    return ids;
  };

  /*
   * A negation leaves out the services the token it negates keeps: the
   * search found those, never every other service of the project.
   */
  if (exclusionMatcher) {
    return {
      serviceIds: [],
      excludedServiceIds: idsMatching(exclusionMatcher),
      matchedNothing: false,
    };
  }

  const serviceIds: Array<string> = idsMatching(serviceMatcher);

  return {
    serviceIds,
    excludedServiceIds: [],
    matchedNothing: serviceIds.length === 0,
  };
}

// No `service:` token: no services to search for.
const NO_PREDICATES: Array<SearchValuePredicate> = [];

const MetricsViewer: FunctionComponent<Props> = (
  props: Props,
): ReactElement => {
  /*
   * The host's scope, by value (issue #4709). Pages hand it over as new
   * arrays and objects on every render (`serviceIds={[modelId]}`,
   * `attributeFilters={{...}}`), and the metric list, the name match and
   * every sparkline aggregate are keyed on it - so each such render read
   * them all again.
   */
  const serviceIds: Array<ObjectID> | undefined = useStableValue(
    props.serviceIds,
  );
  const serviceIdsToDisplay: Array<ObjectID> | undefined = useStableValue(
    props.serviceIdsToDisplay,
  );
  const attributeFilters: Record<string, string> | undefined = useStableValue(
    props.attributeFilters,
  );
  const entityKeysFilter: Array<string> | undefined = useStableValue(
    props.entityKeysFilter,
  );
  const entityScope: EntityScopeFilter | undefined = useStableValue(
    props.entityScope,
  );

  /*
   * Parse all filter state from the URL once on first mount so refresh +
   * back-from-metric-detail restore the view.
   *
   * A useState initializer (not a memo) because it is a seed: it must never
   * recompute. Embedded hosts (disableUrlSync) skip the URL entirely — the
   * host page's query params are not this viewer's state.
   */
  const [initialUrlState] = useState<InitialUrlState>((): InitialUrlState => {
    if (props.disableUrlSync) {
      return {
        search: "",
        filters: [],
        timeRange: props.timeRangeOverride || {
          range: TimeRange.PAST_ONE_HOUR,
        },
        page: 1,
        pageSize: DEFAULT_PAGE_SIZE,
        savedViewId: null,
        hasRange: false,
      };
    }
    return readInitialUrlState();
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

  const [metrics, setMetrics] = useState<Array<MetricType>>([]);
  const [totalCount, setTotalCount] = useState<number>(0);
  const [page, setPage] = useState<number>(initialUrlState.page);
  const [pageSize, setPageSize] = useState<number>(initialUrlState.pageSize);
  const [isLoading, setIsLoading] = useState<boolean>(false);
  // Under the Metrics page's explanation: data drawn means it gives way.
  useReportTelemetryDataShown(metrics.length > 0);
  const [error, setError] = useState<string>("");

  /*
   * The Service facet's services, read by their ids as its values land
   * (TelemetryServicesOnPage), for the colour each is drawn in; the server
   * names them. The page read the project's first 10,000 services by name
   * instead, and a `service:` token past them matched nothing (#10921): a
   * typed name is searched for on the server now (serviceNameSearch).
   */
  const servicesOnPage: TelemetryServicesOnPage = useTelemetryServicesOnPage();

  const [facetData, setFacetData] = useState<FacetData>({});
  const [facetLoading, setFacetLoading] = useState<boolean>(false);
  /*
   * Facets the time limit stopped, and why the facets did not load at all
   * (issue #4707): the sidebar says so instead of "No values" or zeros.
   */
  const [timedOutFacets, setTimedOutFacets] = useState<Array<string>>([]);
  const [facetError, setFacetError] = useState<TelemetryLoadError | undefined>(
    undefined,
  );
  /*
   * Per-facet search text for resource facets (primaryEntityId / etc.). Updates
   * trigger a backend refetch so the sidebar can show services beyond the
   * loaded subset.
   */
  const [facetSearchText, setFacetSearchText] = useState<
    Record<string, string>
  >({});

  const [timeRange, setTimeRange] = useState<RangeStartAndEndDateTime>(
    props.timeRangeOverride || initialUrlState.timeRange,
  );

  /*
   * Render-time mirror of `timeRange` for the adopt effect below. The effect
   * must compare an override against the *current* window without listing
   * `timeRange` in its deps — otherwise the user's own picker change would
   * re-run it against a stale override and get yanked straight back.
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
    if (
      !shouldAdoptTimeRangeOverride(
        props.timeRangeOverride,
        timeRangeRef.current,
      )
    ) {
      return;
    }
    setTimeRange(props.timeRangeOverride!);
  }, [props.timeRangeOverride]);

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

  // Telemetry attributes for autocomplete
  const [telemetryAttributes, setTelemetryAttributes] = useState<Array<string>>(
    [],
  );
  const [attributesLoading, setAttributesLoading] = useState<boolean>(false);
  // The key list could not load: the `@key:` value picker then asks for any key.
  const [attributesFailed, setAttributesFailed] = useState<boolean>(false);

  /*
   * The metric names the attribute / entity scope matched, and the scope
   * (nameMatchKey, below) they were matched for. Keyed so that while a new
   * scope's match is out, the list waits for it instead of being read with
   * the previous scope's names and read again a moment later (issue #4709),
   * and so a late answer for a scope the reader has left is never used.
   *
   * `entityScopedServiceIds`, for a list pinned to entity keys alone: metric
   * name → the services that reported it under those keys, so a row does not
   * name every service that ever sent the metric project-wide. Null when the
   * rows keep their own service scope (serviceIds / serviceIdsToDisplay, or
   * no key scope).
   */
  const [nameMatch, setNameMatch] = useState<{
    key: string;
    names: Array<string>;
    entityScopedServiceIds: Record<string, Array<string>> | null;
  } | null>(null);
  const [attributeFilterLoading, setAttributeFilterLoading] =
    useState<boolean>(false);

  // Track the last submitted attribute filters to avoid redundant queries
  const lastAttributeFilterRef: React.MutableRefObject<string> =
    useRef<string>("");

  // name -> sparkline data
  const [sparklineData, setSparklineData] = useState<
    Record<string, Array<SparklinePoint>>
  >({});
  const [sparklineLastValue, setSparklineLastValue] = useState<
    Record<string, number>
  >({});
  /*
   * Suffix and caption of the rows whose value the host supplied or whose
   * aggregation it named, and - for a row that says so - the time of the
   * newest point, whose age its caption ends with.
   */
  const [rowValueLabels, setRowValueLabels] = useState<
    Record<string, MetricRowValueLabel>
  >({});
  const [sparklineLoading, setSparklineLoading] = useState<boolean>(false);

  /*
   * Whether a host page pins the list to one resource. A scoped list hides
   * the project-wide Service facet (and skips its facet request), and offers
   * no saved views — so the project's DEFAULT view cannot auto-apply over the
   * page's scope either. Whether the project's service list loads is a
   * separate question, answered by `skipsServiceList` below.
   *
   * The entity-key scope counts exactly like `entityScope`: an Inventory
   * item's Metrics page pins `entityKeysFilter` alone, and leaving it
   * unscoped showed project-wide facet counts, let a picked service AND the
   * item's metrics down to an empty list, and let the project default view
   * replace the item's window and filters a tick after mount.
   */
  const isScoped: boolean = useMemo(() => {
    const hasServiceIds: boolean = Boolean(serviceIds && serviceIds.length > 0);
    const hasAttributeFilters: boolean = Boolean(
      attributeFilters && Object.keys(attributeFilters).length > 0,
    );
    const hasEntityKeysFilter: boolean = Boolean(
      entityKeysFilter && entityKeysFilter.length > 0,
    );
    return (
      hasServiceIds ||
      hasAttributeFilters ||
      hasEntityKeysFilter ||
      Boolean(entityScope)
    );
  }, [serviceIds, attributeFilters, entityKeysFilter, entityScope]);

  /*
   * Whether the project's service list is skipped. Besides the Service facet,
   * that list is what resolves a typed `service:<name>` token, which applies
   * only once names are loaded. The entity-key scope is deliberately NOT
   * counted here: an Inventory item's Metrics page still offers the token
   * (placeholder, help rows, suggestions), and without the list a submitted
   * `service:checkout` was dropped without a sign while the list kept every
   * metric of the item. Loaded, the token ANDs with the item's entity keys,
   * as it did before that page counted as scoped.
   */
  const skipsServiceList: boolean = useMemo(() => {
    return (
      Boolean(serviceIds && serviceIds.length > 0) ||
      Boolean(attributeFilters && Object.keys(attributeFilters).length > 0) ||
      Boolean(entityScope)
    );
  }, [serviceIds, attributeFilters, entityScope]);

  /*
   * Mirror filter state to the URL so refresh and back-from-metric-detail
   * restore the view. Uses `replaceState` so individual filter tweaks don't
   * push history entries.
   */
  useEffect(() => {
    if (props.disableUrlSync) {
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
    if (selectedSavedViewId) {
      params.set("savedView", selectedSavedViewId);
    }

    writeTelemetryViewerUrlState(Object.fromEntries(params.entries()));
  }, [
    props.disableUrlSync,
    submittedSearch,
    activeFilters,
    timeRange,
    page,
    pageSize,
    selectedSavedViewId,
  ]);

  // Load telemetry attributes for autocomplete
  useEffect(() => {
    const loadAttributes: () => Promise<void> = async () => {
      try {
        setAttributesLoading(true);
        const attrs: Array<string> = await MetricUtil.getTelemetryAttributes();
        setTelemetryAttributes(attrs);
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
   * the reader pauses, for a key the project's metrics have, once per key
   * and time range, from the data points in the range on screen
   * (issue #4708).
   */
  const attributeValues: AttributeValueSuggestionsState =
    useAttributeValueSuggestions({
      searchText: searchValue,
      attributeKeys: telemetryAttributes,
      isAttributeKeysLoading: attributesLoading,
      hasAttributeKeysFailed: attributesFailed,
      ignoreKey: (key: string): boolean => {
        return METRICS_KNOWN_FIELD_KEYS.has(key.toLowerCase());
      },
      scope: `metrics|${ProjectUtil.getCurrentProjectId()?.toString() || ""}|${getTimeRangeScope(timeRange)}`,
      fetchValues: (attributeKey: string): Promise<Array<string>> => {
        return MetricUtil.getTelemetryAttributeValues({
          attributeKey: attributeKey,
          timeRange: timeRange,
        });
      },
    });

  /*
   * The typed search string, compiled. The grammar is the one every explorer
   * shares (see MetricsSearchQuery), which is what makes `@platform.team:a*`
   * a prefix match here as well: this used to be a hand-rolled tokenizer that
   * understood exact match and nothing else, so a glob was matched against
   * the literal characters `a` and `*` and found nothing.
   */
  const parsedSearch: ParsedMetricsSearch = useMemo(() => {
    return parseMetricsSearch(submittedSearch);
  }, [submittedSearch]);

  /*
   * Merge attribute filters from three sources:
   *   1. Tokens parsed from the typed search string (`@key:value`).
   *   2. Chips in `activeFilters` whose key starts with `attributes.`
   *      (added when the user picks a value from the dropdown / hits Enter).
   *   3. The scope pinned by the host page (`attributeFilters`).
   */
  const effectiveAttributes: MetricsAttributeFilters = useMemo(() => {
    return mergeMetricsAttributeFilters({
      parsed: parsedSearch.attributes,
      chips: activeFilters,
      ...(attributeFilters ? { pinned: attributeFilters } : {}),
    });
  }, [parsedSearch.attributes, activeFilters, attributeFilters]);

  /*
   * Pinned to entity keys with no service scope of its own: the name match
   * also says which services reported each name under the keys (grouped by
   * primaryEntityId), for the rows' service chips.
   */
  const derivesRowServices: boolean =
    (entityKeysFilter || []).length > 0 &&
    !(serviceIds && serviceIds.length > 0) &&
    !(serviceIdsToDisplay && serviceIdsToDisplay.length > 0);

  // Whether the list is restricted to the names an attribute / entity scope matches.
  const needsNameMatch: boolean =
    Object.keys(effectiveAttributes).length > 0 ||
    (entityKeysFilter || []).length > 0 ||
    Boolean(entityScope);

  // The scope a name match answers for.
  const nameMatchKey: string = JSON.stringify({
    attributes: effectiveAttributes,
    entityKeys: entityKeysFilter || [],
    entityScope: entityScope || null,
    derivesRowServices,
  });

  const isNameMatchCurrent: boolean = Boolean(
    needsNameMatch && nameMatch && nameMatch.key === nameMatchKey,
  );

  /*
   * Metric names that match the scope: null when nothing restricts the list,
   * and while the current scope's match is still out. By value, so a scope
   * whose names are the same as the last one's does not rebuild the list
   * query for nothing.
   */
  const attributeMatchedNames: Array<string> | null = useStableValue(
    isNameMatchCurrent ? nameMatch!.names : null,
  );

  const entityScopedServiceIds: Record<string, Array<string>> | null =
    isNameMatchCurrent ? nameMatch!.entityScopedServiceIds : null;

  /*
   * When attribute filters (or the entityKeys / entityScope scopes) change,
   * query the Metric analytics model for matching metric names. The entity
   * scopes must run this fetch even with zero attribute filters — they are
   * the only thing that restricts the metric-name list to the entity.
   */
  useEffect(() => {
    const attributeKeys: Array<string> = Object.keys(effectiveAttributes);
    const entityKeys: Array<string> = entityKeysFilter || [];
    const filterKey: string = nameMatchKey;

    if (!needsNameMatch) {
      setNameMatch(null);
      lastAttributeFilterRef.current = "";
      /*
       * A match still out is no longer wanted, and leaves its loader to
       * whoever asks next: nobody will, so it comes down here.
       */
      setAttributeFilterLoading(false);
      return;
    }

    // Skip if same filter as last time
    if (filterKey === lastAttributeFilterRef.current) {
      return;
    }
    lastAttributeFilterRef.current = filterKey;

    // A scope the reader has since left: its answer is not used.
    const isStillWanted: () => boolean = (): boolean => {
      return lastAttributeFilterRef.current === filterKey;
    };

    const fetchMatchingNames: () => Promise<void> = async () => {
      setAttributeFilterLoading(true);
      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
        if (!projectId) {
          setNameMatch({
            key: filterKey,
            names: [],
            entityScopedServiceIds: null,
          });
          return;
        }

        const dateRange: InBetween<Date> =
          RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

        const analyticsQuery: Query<Metric> = {
          projectId,
          time: new InBetween<Date>(dateRange.startValue, dateRange.endValue),
        } as Query<Metric>;

        if (attributeKeys.length > 0) {
          (analyticsQuery as Record<string, unknown>)["attributes"] =
            effectiveAttributes;
        }

        if (entityKeys.length > 0) {
          (analyticsQuery as Record<string, unknown>)["entityKeys"] =
            new Includes(entityKeys);
        }

        if (entityScope) {
          (analyticsQuery as Record<string, unknown>)["entityScope"] =
            entityScope;
        }

        /*
         * GROUP BY name server-side so ClickHouse returns one row per
         * metric name. The previous getList with `limit: 5000` + client
         * dedup truncated by recency when a busy entity emitted many rows
         * per minute, silently dropping less-frequent metric names.
         */
        const result: AnalyticsListResult<Metric> =
          await AnalyticsModelAPI.getList<Metric>({
            modelType: Metric,
            query: analyticsQuery,
            groupBy: (derivesRowServices
              ? { name: true, primaryEntityId: true }
              : { name: true }) as GroupBy<Metric>,
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: (derivesRowServices
              ? { name: true, primaryEntityId: true }
              : { name: true }) as Select<Metric>,
            sort: { name: SortOrder.Ascending } as Record<string, SortOrder>,
            requestOptions: {},
          });

        if (!isStillWanted()) {
          return;
        }

        const uniqueNames: Set<string> = new Set<string>();
        for (const m of result.data) {
          const name: string = m.name as unknown as string;
          if (name) {
            uniqueNames.add(name);
          }
        }
        setNameMatch({
          key: filterKey,
          names: Array.from(uniqueNames),
          entityScopedServiceIds: derivesRowServices
            ? getMetricServiceIdsByName(
                result.data as unknown as Array<{
                  name?: unknown;
                  primaryEntityId?: unknown;
                }>,
              )
            : null,
        });
      } catch {
        if (isStillWanted()) {
          setNameMatch({
            key: filterKey,
            names: [],
            // Unknown: name no service rather than every service in the project.
            entityScopedServiceIds: derivesRowServices ? {} : null,
          });
        }
      } finally {
        if (isStillWanted()) {
          setAttributeFilterLoading(false);
        }
      }
    };
    void fetchMatchingNames();
  }, [
    effectiveAttributes,
    entityKeysFilter,
    entityScope,
    derivesRowServices,
    needsNameMatch,
    nameMatchKey,
    timeRange,
  ]);

  /*
   * The services a typed `service:` token may match, searched for on the
   * server by the text each must contain (#10921). Not on a page pinned by
   * service, attribute or entity scope (skipsServiceList).
   */
  const serviceNameSearch: ServiceNameSearch = useServiceNameSearch(
    parsedSearch.servicePredicate && !skipsServiceList
      ? [parsedSearch.servicePredicate]
      : NO_PREDICATES,
  );

  /*
   * The `service:` token, resolved by value. The search lands a moment after
   * the token; keyed on its answer itself, the metric query was rebuilt when
   * it did - into the same query - and the list and every row's sparkline
   * aggregate were read twice on every page load (#4709).
   */
  const serviceTokenResolution: MetricsServiceTokenResolution | null =
    useStableValue(
      resolveMetricsServiceToken(
        parsedSearch.serviceMatcher,
        skipsServiceList || serviceNameSearch.isSearching
          ? null
          : serviceNameSearch.services,
        parsedSearch.serviceExclusionMatcher,
      ),
    );

  /*
   * A typed `service:` token waits for the services its search finds: read
   * before, the list would ignore the token and be read again with it a
   * moment later.
   */
  const isWaitingForServiceNames: boolean = Boolean(
    parsedSearch.serviceMatcher &&
      !skipsServiceList &&
      serviceNameSearch.isSearching,
  );

  // The Service facet's values, read by their ids for their colours.
  const facetServiceIds: Array<string> = useMemo(() => {
    return (facetData["primaryEntityId"] || []).map(
      (facet: FacetValue): string => {
        return facet.value;
      },
    );
  }, [facetData]);

  useEffect(() => {
    void servicesOnPage.readServicesOf(facetServiceIds);
  }, [facetServiceIds]);

  // Every service the page knows of: the facet's and a token's.
  const services: Array<Service> = useMemo(() => {
    const byId: Map<string, Service> = new Map<string, Service>();

    for (const id of facetServiceIds) {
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
    facetServiceIds,
    servicesOnPage.knownServices,
    serviceNameSearch.services,
  ]);

  // Build metric query
  const metricQuery: Query<MetricType> = useMemo(() => {
    const query: Query<MetricType> = {};
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    if (projectId) {
      query.projectId = projectId;
    }

    // Prop-level service filter
    const propServiceIds: Array<ObjectID> = serviceIds || [];

    /*
     * Active facet filters for service. The legacy `serviceId` alias is
     * applied like `primaryEntityId`: the chip bar labels both as the same
     * entity filter, so both have to actually filter the list.
     */
    const facetServiceIds: Array<ObjectID> = getMetricsAppliedEntityFilterIds(
      activeFilters,
    ).map((id: string): ObjectID => {
      return new ObjectID(id);
    });

    const mergedServiceIds: Array<ObjectID> = [
      ...propServiceIds,
      ...facetServiceIds,
    ];

    /*
     * `service:<fragment>` search token — resolved to service ids against the
     * services the server's search found for it, because the metric list
     * filters by id. When the token matches nothing, force empty results
     * instead of silently ignoring the filter. Skipped on a scoped view,
     * which scopes services via props and searches none.
     */
    let serviceFragmentMatchedNothing: boolean = false;
    if (serviceTokenResolution) {
      if (serviceTokenResolution.matchedNothing) {
        serviceFragmentMatchedNothing = true;
      } else {
        mergedServiceIds.push(
          ...serviceTokenResolution.serviceIds.map((id: string): ObjectID => {
            return new ObjectID(id);
          }),
        );
      }
    }

    if (mergedServiceIds.length > 0) {
      (query as Record<string, unknown>)["services"] = new Includes(
        mergedServiceIds,
      );
    } else {
      /*
       * The services a chip leaves out ("Service is not checkout"): the
       * metrics none of them reports. A metric's services are a set, and
       * leaving a service out is the set without it, as every list in the
       * product reads a many-to-many filter - kept services win, since the
       * query holds one predicate on the relation.
       */
      const excludedServiceIds: Array<string> = [
        ...getMetricsExcludedEntityFilterIds(activeFilters),
        // A negated `service:` token: the services it leaves out.
        ...(serviceTokenResolution?.excludedServiceIds || []),
      ];

      if (excludedServiceIds.length > 0) {
        (query as Record<string, unknown>)["services"] = new IncludesNone(
          excludedServiceIds.map((id: string): ObjectID => {
            return new ObjectID(id);
          }),
        );
      }
    }

    // Name search (free text, or an explicit `name:`)
    const nameFilter: MetricNameFilter | null = parsedSearch.nameFilter;

    if (serviceFragmentMatchedNothing) {
      // No service matched `service:<fragment>` — force empty results
      (query as Record<string, unknown>)["name"] = "__no_match__";
    } else if (attributeMatchedNames !== null) {
      if (attributeMatchedNames.length === 0) {
        // No metrics match the attribute filter — force empty results
        (query as Record<string, unknown>)["name"] = "__no_match__";
      } else if (nameFilter) {
        /*
         * Intersect. The names came back from ClickHouse already, so the name
         * restriction is applied to that list rather than to the column — by
         * the SAME predicate the column would have used, so the two paths
         * cannot disagree about what `name:http.server.*` means.
         */
        const filtered: Array<string> = attributeMatchedNames.filter(
          (metricName: string): boolean => {
            return nameFilter.matches(metricName);
          },
        );
        if (filtered.length === 0) {
          (query as Record<string, unknown>)["name"] = "__no_match__";
        } else {
          (query as Record<string, unknown>)["name"] = new Includes(filtered);
        }
      } else {
        (query as Record<string, unknown>)["name"] = new Includes(
          attributeMatchedNames,
        );
      }
    } else if (nameFilter) {
      /*
       * A plain `name:container.blockio` is a FRAGMENT — it has to match
       * container.blockio.io_service_bytes_recursive. A glob says exactly
       * where it may match instead, so `name:http.server.*` anchors at the
       * start rather than matching anywhere in the name.
       */
      (query as Record<string, unknown>)["name"] = nameFilter.queryValue;
    }

    return query;
  }, [
    serviceIds,
    activeFilters,
    parsedSearch,
    attributeMatchedNames,
    serviceTokenResolution,
  ]);

  /*
   * A list in sections whose names are known before it is read - scoped to
   * the names its attributes match, with no service restriction - pages
   * through those names in section order (orderMetricNamesByGroup): page 1
   * is the most important metrics, whatever their names. Null for any other
   * list, which pages by name and orders each page by section.
   */
  const groupPagedNames: Array<string> | null = useMemo(() => {
    const getRowGroup: GetMetricRowGroup | undefined = props.getRowGroup;

    if (!getRowGroup) {
      return null;
    }

    const query: Record<string, unknown> = metricQuery as Record<
      string,
      unknown
    >;
    const name: unknown = query["name"];

    if (query["services"] !== undefined || !(name instanceof Includes)) {
      return null;
    }

    return orderMetricNamesByGroup(
      (name.values as Array<unknown>).map((value: unknown): string => {
        return String(value);
      }),
      getRowGroup,
    );
  }, [metricQuery, props.getRowGroup]);

  // Fetch metric list
  const fetchMetrics: () => Promise<void> = useCallback(async () => {
    setIsLoading(true);
    setError("");
    try {
      const select: Select<MetricType> = {
        name: true,
        description: true,
        unit: true,
        services: {
          _id: true,
          name: true,
          serviceColor: true,
        },
      } as Select<MetricType>;

      if (groupPagedNames) {
        const pageNames: Array<string> = groupPagedNames.slice(
          (page - 1) * pageSize,
          page * pageSize,
        );
        let pageMetrics: Array<MetricType> = [];

        if (pageNames.length > 0) {
          const result: ModelListResult<MetricType> = await ModelAPI.getList({
            modelType: MetricType,
            query: {
              ...metricQuery,
              name: new Includes(pageNames),
            } as Query<MetricType>,
            limit: pageNames.length,
            skip: 0,
            select,
            sort: { name: SortOrder.Ascending },
          });
          const byName: Map<string, MetricType> = new Map();

          for (const metric of result.data || []) {
            byName.set(metric.name || "", metric);
          }

          pageMetrics = pageNames
            .map((name: string): MetricType | undefined => {
              return byName.get(name);
            })
            .filter((metric: MetricType | undefined): metric is MetricType => {
              return Boolean(metric);
            });
        }

        setMetrics(pageMetrics);
        setTotalCount(groupPagedNames.length);
        return;
      }

      const result: ModelListResult<MetricType> = await ModelAPI.getList({
        modelType: MetricType,
        query: metricQuery,
        limit: pageSize,
        skip: (page - 1) * pageSize,
        select,
        sort: { name: SortOrder.Ascending },
      });
      const getRowGroup: GetMetricRowGroup | undefined = props.getRowGroup;
      const fetched: Array<MetricType> = result.data || [];

      if (getRowGroup) {
        const order: Array<string> = orderMetricNamesByGroup(
          fetched.map((metric: MetricType): string => {
            return metric.name || "";
          }),
          getRowGroup,
        );

        fetched.sort((a: MetricType, b: MetricType): number => {
          return order.indexOf(a.name || "") - order.indexOf(b.name || "");
        });
      }

      setMetrics(fetched);
      setTotalCount(result.count);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsLoading(false);
    }
  }, [metricQuery, page, pageSize, groupPagedNames, props.getRowGroup]);

  /*
   * What each section should hold and found no data of in the range
   * (Props.getRowGroupGaps): from the names the list's attributes match,
   * and only while no search or filter narrows them - narrowed, every
   * other metric would read as missing.
   */
  const rowGroupGaps: Array<MetricRowGroupGap> = useMemo(() => {
    if (
      !props.getRowGroupGaps ||
      !groupPagedNames ||
      attributeMatchedNames === null ||
      attributeMatchedNames.length === 0 ||
      submittedSearch.trim() ||
      activeFilters.length > 0
    ) {
      return [];
    }

    // The range the names were matched over: a seldom metric's need it.
    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

    return props
      .getRowGroupGaps(attributeMatchedNames, dateRange)
      .filter((gap: MetricRowGroupGap): boolean => {
        return gap.keys.length > 0;
      });
  }, [
    props.getRowGroupGaps,
    groupPagedNames,
    attributeMatchedNames,
    submittedSearch,
    activeFilters,
    timeRange,
  ]);

  const gapsByGroup: Map<string, MetricRowGroupGap> = useMemo(() => {
    return new Map(
      rowGroupGaps.map(
        (gap: MetricRowGroupGap): [string, MetricRowGroupGap] => {
          return [gap.group.key, gap];
        },
      ),
    );
  }, [rowGroupGaps]);

  // The sections whose gaps are open, by key.
  const [openGaps, setOpenGaps] = useState<Set<string>>(new Set<string>());

  // getRowGroup, knowing a section's stand-in too.
  const getDisplayRowGroup: GetMetricRowGroup | undefined = useMemo(() => {
    return props.getRowGroup
      ? withMetricRowGroupGaps(props.getRowGroup, rowGroupGaps)
      : undefined;
  }, [props.getRowGroup, rowGroupGaps]);

  /*
   * The page's rows, and a stand-in for each section none of whose metrics
   * reported that falls on it: its heading, no row. Never counted.
   */
  const displayMetrics: Array<MetricType> = useMemo(() => {
    if (rowGroupGaps.length === 0 || !groupPagedNames || !props.getRowGroup) {
      return metrics;
    }

    const byName: Map<string, MetricType> = new Map();

    for (const metric of metrics) {
      byName.set(metric.name || "", metric);
    }

    const rows: Array<MetricType> = [];

    for (const name of getMetricPageNamesWithGapSections({
      orderedNames: groupPagedNames,
      pageStart: (page - 1) * pageSize,
      pageEnd: page * pageSize,
      gaps: rowGroupGaps,
      getRowGroup: props.getRowGroup,
    })) {
      const row: MetricType | undefined = byName.get(name);

      if (row) {
        rows.push(row);
      } else if (isMetricRowGroupGapName(name)) {
        const standIn: MetricType = new MetricType();
        standIn.name = name;
        rows.push(standIn);
      }
    }

    return rows;
  }, [
    metrics,
    rowGroupGaps,
    groupPagedNames,
    props.getRowGroup,
    page,
    pageSize,
  ]);

  useEffect(() => {
    /*
     * When attribute filters or the entityKeys / entityScope scopes are
     * active, defer the metric list fetch until the name match has resolved.
     * Otherwise the first pass would query with no name restriction and
     * briefly render the unfiltered (project-wide) list before snapping to
     * the filtered one.
     */
    const hasEffectiveAttributes: boolean =
      Object.keys(effectiveAttributes).length > 0;
    const isEntityScoped: boolean = Boolean(
      (entityKeysFilter && entityKeysFilter.length > 0) || entityScope,
    );
    if (
      ((hasEffectiveAttributes || isEntityScoped) &&
        attributeMatchedNames === null) ||
      isWaitingForServiceNames
    ) {
      setIsLoading(true);
      return;
    }
    void fetchMetrics();
  }, [
    fetchMetrics,
    effectiveAttributes,
    attributeMatchedNames,
    entityKeysFilter,
    entityScope,
    isWaitingForServiceNames,
  ]);

  /*
   * Batch-fetch sparklines for visible metric names - by value: a list read
   * again with the same rows (a refresh) is not a reason to aggregate every
   * row's series again.
   */
  const visibleNames: Array<string> = useStableValue(
    metrics
      .map((m: MetricType): string | undefined => {
        return m.name || undefined;
      })
      .filter((n: string | undefined): n is string => {
        return typeof n === "string" && n.length > 0;
      }),
  );

  useEffect(() => {
    if (visibleNames.length === 0) {
      setSparklineData({});
      setSparklineLastValue({});
      setRowValueLabels({});
      return;
    }
    const fetchSparklines: () => Promise<void> = async () => {
      setSparklineLoading(true);
      try {
        const dateRange: InBetween<Date> =
          RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

        /*
         * The host's own values first; the default aggregate skips those
         * names. A host's values cover its whole scope, so they step aside
         * while the user narrows the list by an attribute of their own.
         */
        const hasUserAttributeFilters: boolean = Object.keys(
          effectiveAttributes,
        ).some((key: string): boolean => {
          return !(
            attributeFilters &&
            Object.prototype.hasOwnProperty.call(attributeFilters, key)
          );
        });
        let overrides: MetricRowValueOverrideMap = new Map();
        if (props.fetchRowValueOverrides && !hasUserAttributeFilters) {
          try {
            overrides = await props.fetchRowValueOverrides({
              metricNames: visibleNames,
              startAndEndDate: new InBetween<Date>(
                dateRange.startValue,
                dateRange.endValue,
              ),
            });
          } catch {
            overrides = new Map();
          }
        }
        const defaultNames: Array<string> = visibleNames.filter(
          (name: string): boolean => {
            return !overrides.has(name);
          },
        );

        // How each of the others is read: the host's aggregation, or Avg.
        const rowAggregations: Map<string, MetricRowAggregation> = new Map();
        if (props.getRowAggregation) {
          for (const name of defaultNames) {
            const rowAggregation: MetricRowAggregation | undefined =
              props.getRowAggregation(
                name,
                new InBetween<Date>(dateRange.startValue, dateRange.endValue),
              );
            if (rowAggregation) {
              rowAggregations.set(name, rowAggregation);
            }
          }
        }
        const getAggregationType: (
          metricName: string,
        ) => MetricsAggregationType = (
          metricName: string,
        ): MetricsAggregationType => {
          return (
            rowAggregations.get(metricName)?.aggregationType ||
            MetricsAggregationType.Avg
          );
        };

        /*
         * Backend-aggregated fetch (one parallel call per metric name).
         * The previous getList path with `limit: 5000` truncated by
         * time when a host emitted many per-attribute-combo rows
         * (e.g. process.* metrics: ~700 rows/min each), so the right
         * side of every sparkline flatlined at 0. The aggregate API
         * returns one bucketed point per minute (~60 rows/metric for a
         * 1h window) and reuses the explorer's dedup/result cache.
         */
        const entityKeys: Array<string> = entityKeysFilter || [];
        const isEntityScoped: boolean =
          entityKeys.length > 0 || Boolean(entityScope);
        const aggregates: Map<string, AggregatedResult> =
          defaultNames.length === 0
            ? new Map()
            : isEntityScoped
              ? await fetchEntityScopedSparklineAggregates({
                  metricNames: defaultNames,
                  attributes: effectiveAttributes,
                  startAndEndDate: new InBetween<Date>(
                    dateRange.startValue,
                    dateRange.endValue,
                  ),
                  entityKeys,
                  entityScope: entityScope,
                  getAggregationType: getAggregationType,
                })
              : await MetricUtil.fetchSparklineAggregates({
                  metricNames: defaultNames,
                  attributes:
                    effectiveAttributes as Dictionary<DictionaryEntryValue>,
                  startAndEndDate: new InBetween<Date>(
                    dateRange.startValue,
                    dateRange.endValue,
                  ),
                  getAggregationType: getAggregationType,
                });

        const last: Record<string, number> = {};
        const out: Record<string, Array<SparklinePoint>> = {};
        const labels: Record<string, MetricRowValueLabel> = {};
        for (const name of visibleNames) {
          const override: MetricRowValueOverride | undefined =
            overrides.get(name);
          if (override) {
            const resolved: {
              points: Array<SparklinePoint>;
              value: number | undefined;
            } = resolveMetricRowValueOverride(override);
            out[name] = resolved.points;
            if (resolved.value !== undefined) {
              last[name] = resolved.value;
            }
            labels[name] = {
              suffix: override.valueSuffix,
              caption: override.caption,
            };
            continue;
          }
          const rowAggregation: MetricRowAggregation | undefined =
            rowAggregations.get(name);
          if (rowAggregation) {
            labels[name] = { caption: rowAggregation.caption };
          }
          const aggregated: AggregatedResult = aggregates.get(name) || {
            data: [],
          };
          const points: Array<SparklinePoint> = [];
          for (const row of aggregated.data) {
            const ts: Date | undefined =
              row.timestamp instanceof Date
                ? row.timestamp
                : row.timestamp
                  ? OneUptimeDate.fromString(row.timestamp as unknown as string)
                  : undefined;
            const value: number = Number(row.value);
            if (!ts || !Number.isFinite(value)) {
              continue;
            }
            points.push({ time: ts.toISOString(), value });
          }
          // Sort ascending so the chart renders left-to-right.
          points.sort((a: SparklinePoint, b: SparklinePoint): number => {
            return new Date(a.time).getTime() - new Date(b.time).getTime();
          });
          // A total keeps its whole intervals (getMetricRowPoints).
          const rowPoints: Array<SparklinePoint> = getMetricRowPoints({
            points,
            aggregationType: getAggregationType(name),
            startAndEndDate: dateRange,
            settleMs: rowAggregation?.settleMs,
          });
          out[name] = rowPoints;
          if (rowPoints.length > 0) {
            // Most recent point — the rightmost bucket on the chart.
            last[name] = rowPoints[rowPoints.length - 1]!.value;

            // A seldom metric's caption says how old that point is (#10026).
            if (rowAggregation?.showsNewestPointAge && labels[name]) {
              labels[name] = {
                ...labels[name],
                captionSince: rowPoints[rowPoints.length - 1]!.time,
              };
            }
          }
        }
        setSparklineData(out);
        setSparklineLastValue(last);
        setRowValueLabels(labels);
      } catch {
        setSparklineData({});
        setSparklineLastValue({});
        setRowValueLabels({});
      } finally {
        setSparklineLoading(false);
      }
    };
    void fetchSparklines();
  }, [
    visibleNames,
    timeRange,
    effectiveAttributes,
    entityKeysFilter,
    entityScope,
    attributeFilters,
    props.fetchRowValueOverrides,
    props.getRowAggregation,
  ]);

  // Facet configs
  const facetConfigs: Array<FacetConfig> = useMemo(() => {
    if (isScoped) {
      return [];
    }
    const serviceNameMap: Record<string, string> = {};
    const serviceColorMap: Record<string, string> = {};
    for (const service of services) {
      if (service.id && service.name) {
        serviceNameMap[service.id.toString()] = service.name.toString();
        if (service.serviceColor) {
          serviceColorMap[service.id.toString()] =
            service.serviceColor.toString();
        }
      }
    }
    /*
     * Service only. Unlike Logs / Traces / Exceptions, the metric list has no
     * filter path for the other resource types (hosts, clusters, …): it is a
     * Postgres MetricType list narrowed by its Service relation, and OTLP
     * metrics are primary-keyed on their Service anyway (see
     * getMetricsAppliedEntityFilterIds). Offering a Host facet here would
     * show a selection the list cannot apply.
     */
    return [
      {
        key: "primaryEntityId",
        title: "Service",
        icon: IconProp.SquareStack,
        valueDisplayMap: serviceNameMap,
        valueColorMap: serviceColorMap,
        priority: 1,
        serverSearchable: true,
      },
    ];
  }, [services, isScoped]);

  /*
   * Fetch facets from the backend. Counts come from a ClickHouse GROUP BY
   * over the current time window; values are resolved from the Postgres
   * source-of-truth so every service in the project appears in the sidebar
   * regardless of recent metric activity.
   */
  const fetchFacets: () => Promise<void> = useCallback(async () => {
    if (isScoped) {
      setFacetData({});
      return;
    }

    setFacetLoading(true);

    const dateRange: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

    const payload: JSONObject = {
      startTime: dateRange.startValue.toISOString(),
      endTime: dateRange.endValue.toISOString(),
      facetKeys: ["primaryEntityId"],
    };

    const facetSearchTextActive: Record<string, string> = {};
    for (const [key, val] of Object.entries(facetSearchText)) {
      if (val && val.trim().length > 0) {
        facetSearchTextActive[key] = val.trim();
      }
    }
    if (Object.keys(facetSearchTextActive).length > 0) {
      payload["facetSearchText"] = facetSearchTextActive;
    }

    try {
      const response: HTTPResponse<JSONObject> = await postApi(
        "/telemetry/metrics/facets",
        payload,
      );
      const facets: FacetData = (response.data["facets"] ||
        {}) as unknown as FacetData;
      setFacetData(facets);
      setTimedOutFacets(
        Array.isArray(response.data["timedOutFacets"])
          ? (response.data["timedOutFacets"] as Array<string>)
          : [],
      );
      setFacetError(undefined);
    } catch (err) {
      // Non-critical: the sidebar says why the facets are missing.
      setFacetData({});
      setTimedOutFacets([]);
      setFacetError(TelemetryLoadErrorUtil.fromError(err));
    } finally {
      setFacetLoading(false);
    }
  }, [isScoped, timeRange, facetSearchText]);

  useEffect(() => {
    void fetchFacets();
  }, [fetchFacets]);

  /*
   * Facet interaction: put a value in exactly one state, kept (a click) or
   * left out (a facet row's minus: "Service is not checkout"). A value in
   * the other state moves; asking for the state it is already in changes
   * nothing. The sidebar takes a checked or excluded value off through
   * handleRemoveFilter.
   */
  const chooseFacetValue: (
    facetKey: string,
    value: string,
    state: FacetChoiceState,
  ) => void = useCallback(
    (facetKey: string, value: string, state: FacetChoiceState) => {
      /*
       * Keep the facet endpoint's resolved name as a fallback: a service
       * beyond the loaded list would otherwise be chipped as its id.
       */
      const chip: ActiveFilter = buildMetricsIncludedFacetChip({
        facetKey,
        value,
        facetConfigs,
        facetData,
      });
      setActiveFilters((prev: Array<ActiveFilter>): Array<ActiveFilter> => {
        return chooseFacetValueInChips(
          prev,
          facetKey,
          value,
          state,
          (chipKey: string): ActiveFilter => {
            return { ...chip, facetKey: chipKey };
          },
        );
      });
      setPage(1);
    },
    [facetConfigs, facetData],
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
   * Every entity id a chip names — the page's locked scope plus any
   * primaryEntityId / serviceId / hostId / … chip the user added or a link or
   * saved view restored — resolved in ONE lookup. The id is polymorphic (a
   * RUM application, a host, a cluster, …), so resolving against the Service
   * table alone left those chips reading "Service: <uuid>". The page's
   * scopeEntityType hints its scope ids straight to their own table.
   */
  const entityLookup: MetricsEntityLookup = useMemo(() => {
    return collectMetricsEntityLookup({
      scopeIds: serviceIds,
      scopeEntityType: props.scopeEntityType,
      filters: activeFilters,
    });
  }, [serviceIds, props.scopeEntityType, activeFilters]);

  /*
   * The names, and the ids every read answered nothing for: a chip a link
   * or a saved view brought naming a deleted service reads "No longer
   * available", never its id (#11213).
   */
  const entityNamesLookup: TelemetryEntityLookup = useTelemetryEntityLookup(
    entityLookup.ids,
    { typeHints: entityLookup.typeHints },
  );
  const entityNameMap: TelemetryEntityNameMap = entityNamesLookup.names;

  // Read-only chips for prop-level scoping (e.g. service view page)
  const mergedActiveFilters: Array<ActiveFilter> = useMemo(() => {
    return buildMetricsActiveFilterChips({
      scopeIds: serviceIds,
      scopeEntityType: props.scopeEntityType,
      attributeFilters: attributeFilters,
      attributeFilterDisplayKeys: props.attributeFilterDisplayKeys,
      attributeFilterDisplayValues: props.attributeFilterDisplayValues,
      /*
       * The bare entity-key scope gets its own locked chip; `entityScope`
       * does not (its attribute chip already stands for it).
       */
      entityKeysFilter: entityKeysFilter,
      entityKeyDisplays: props.entityKeyDisplays,
      activeFilters,
      facetConfigs,
      nameMap: entityNameMap,
      notFound: entityNamesLookup.notFound,
    });
  }, [
    serviceIds,
    props.scopeEntityType,
    attributeFilters,
    props.attributeFilterDisplayKeys,
    props.attributeFilterDisplayValues,
    entityKeysFilter,
    props.entityKeyDisplays,
    activeFilters,
    facetConfigs,
    entityNameMap,
    entityNamesLookup.notFound,
  ]);

  // Row click → navigate to metric viewer
  const handleRowClick: (metric: MetricType) => void = useCallback(
    (metric: MetricType) => {
      const route: Route = RouteUtil.populateRouteParams(
        RouteMap[PageMap.METRIC_VIEW]!,
      );
      const currentUrl: URL = Navigation.getCurrentURL();
      const metricUrl: URL = new URL(
        currentUrl.protocol,
        currentUrl.hostname,
        route,
      );

      /*
       * Propagate the list's attribute filters — the prop-injected scope
       * (e.g. the service view's `resource.service.name`, or a host page's
       * `resource.host.name`) plus any search/facet attribute chips the user
       * added, all merged in effectiveAttributes — so the detail chart is
       * scoped to the same entity the list was, instead of aggregating the
       * metric across every service in the project.
       */
      const presetAttributes: Record<string, unknown> = {};
      for (const [key, value] of Object.entries(effectiveAttributes)) {
        if (value) {
          presetAttributes[key] = value;
        }
      }

      /*
       * The aggregation the row was read with over this range, so the chart
       * - and a monitor created from it - reads the number the row showed.
       */
      const rowAggregation: MetricRowAggregation | undefined =
        props.getRowAggregation
          ? props.getRowAggregation(
              metric.name || "",
              RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange),
            )
          : undefined;
      const queryPayload: Record<string, unknown> = {
        metricName: metric.name || "",
        aggregationType:
          rowAggregation?.aggregationType || MetricsAggregationType.Avg,
      };
      if (Object.keys(presetAttributes).length > 0) {
        queryPayload["attributes"] = presetAttributes;
      }
      if (rowAggregation?.groupByAttributeKeys?.length) {
        queryPayload["groupByAttributeKeys"] = [
          ...rowAggregation.groupByAttributeKeys,
        ];
      }
      /*
       * Entity-scoped lists can have no attribute filters at all. Carry
       * their identity separately so the chart's event markers cannot
       * silently broaden to the whole project during this navigation.
       */
      const eventScope: MetricsQuery["attributes"] = {
        ...(props.eventScope || {}),
      };
      const scopedServiceIds: Includes | undefined = (
        metricQuery as Record<string, unknown>
      )["services"] as Includes | undefined;
      if (scopedServiceIds) {
        eventScope["primaryEntityId"] = new Includes(
          scopedServiceIds.values.map(
            (id: string | number | ObjectID): string => {
              return id.toString();
            },
          ),
        );
        eventScope["primaryEntityType"] =
          props.scopeEntityType || ServiceType.OpenTelemetry;
      }
      if (entityKeysFilter !== undefined) {
        const singleEntityKey: string | undefined =
          entityKeysFilter.length === 1 ? entityKeysFilter[0] : undefined;
        const searchAttributes: Record<string, string> | undefined =
          singleEntityKey
            ? props.entityKeyDisplays?.[singleEntityKey]?.searchAttributes
            : undefined;
        if (searchAttributes && Object.keys(searchAttributes).length > 0) {
          Object.assign(eventScope, searchAttributes);
        } else {
          eventScope["entityKeys"] = new Includes(entityKeysFilter);
        }
      } else if (entityScope) {
        /*
         * The membership fallback identifies the same host or cluster by its
         * telemetry attribute, which the event overlay can resolve exactly.
         */
        if (entityScope.attributeKey && entityScope.attributeValue) {
          eventScope[entityScope.attributeKey] = entityScope.attributeValue;
        } else {
          eventScope["entityKeys"] = new Includes(entityScope.entityKeys);
        }
      }
      if (Object.keys(eventScope).length > 0) {
        queryPayload["eventScope"] = eventScope;
      }
      const metricQueriesPayload: Array<Record<string, unknown>> = [
        queryPayload,
      ];
      metricUrl.addQueryParam(
        "metricQueries",
        JSON.stringify(metricQueriesPayload),
        true,
      );

      /*
       * Carry the current time window so the detail page opens on the same
       * range the user was viewing (it otherwise resets to the last hour).
       * A preset range also carries its relative token so the explorer
       * opens rolling (re-anchored to now) instead of pinned.
       */
      const dateRange: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
      metricUrl.addQueryParam(
        "startTime",
        OneUptimeDate.toString(dateRange.startValue),
        true,
      );
      metricUrl.addQueryParam(
        "endTime",
        OneUptimeDate.toString(dateRange.endValue),
        true,
      );
      if (timeRange.range !== TimeRange.CUSTOM) {
        metricUrl.addQueryParam("range", timeRange.range, true);
      }

      Navigation.navigate(metricUrl);
    },
    [
      effectiveAttributes,
      timeRange,
      metricQuery,
      props.scopeEntityType,
      entityKeysFilter,
      props.entityKeyDisplays,
      entityScope,
      JSON.stringify(props.eventScope || {}),
      props.getRowAggregation,
    ],
  );

  /*
   * Whether the URL already carried filter state (deep link) on first mount.
   * A controlled window counts too: the host owns the view then, so the
   * default saved view must not auto-apply over it — the same skip the logs
   * viewer performs for a pinned incident window.
   */
  const hasInitialUrlState: boolean = useMemo((): boolean => {
    return (
      Boolean(props.timeRangeOverride) ||
      initialUrlState.search.length > 0 ||
      initialUrlState.filters.length > 0 ||
      initialUrlState.timeRange.range !== TimeRange.PAST_ONE_HOUR
    );
  }, [initialUrlState, props.timeRangeOverride]);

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
      };
    }, [submittedSearch, activeFilters, timeRange, pageSize]);

  // Apply a saved view's state back into the explorer.
  const applySavedViewState: (state: TelemetrySavedViewState) => void =
    useCallback((state: TelemetrySavedViewState): void => {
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
      setPage(1);
    }, []);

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

  const primaryMetricName: string = useMemo(() => {
    const firstVisible: MetricType | undefined = displayMetrics.find(
      (item: MetricType): boolean => {
        return Boolean(item.name && !isMetricRowGroupGapName(item.name));
      },
    );
    return firstVisible?.name?.trim() || "";
  }, [displayMetrics]);

  const singleScopedServiceId: string | undefined = useMemo(() => {
    if (props.serviceIds && props.serviceIds.length === 1) {
      return props.serviceIds[0]?.toString();
    }
    const serviceChips: Array<ActiveFilter> = activeFilters.filter(
      (f: ActiveFilter): boolean => {
        return f.facetKey === "serviceId";
      },
    );
    if (serviceChips.length === 1 && serviceChips[0]?.value) {
      return serviceChips[0].value;
    }
    return undefined;
  }, [props.serviceIds, activeFilters]);

  const singleScopedServiceName: string | undefined = useMemo(() => {
    if (!singleScopedServiceId) {
      return undefined;
    }
    return entityNameMap[singleScopedServiceId]?.name;
  }, [singleScopedServiceId, entityNameMap]);

  const navigateToCreateMonitor: () => void = useCallback((): void => {
    const route: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.MONITOR_CREATE] as Route,
    );
    const currentUrl: URL = Navigation.getCurrentURL();
    const targetUrl: URL = new URL(
      currentUrl.protocol,
      currentUrl.hostname,
      route,
    );

    if (primaryMetricName) {
      const window: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
      const urlParams: Dictionary<string> =
        MetricExplorerUrl.buildQueryParamsFromMetricViewData({
          startAndEndDate: window,
          queryConfigs: [
            {
              metricAliasData: {
                metricVariable: "a",
                title: primaryMetricName,
                description: undefined,
                legend: primaryMetricName,
                legendUnit: undefined,
              },
              metricQueryData: {
                filterData: {
                  metricName: primaryMetricName,
                  ...(singleScopedServiceId
                    ? { serviceIds: [new ObjectID(singleScopedServiceId)] }
                    : {}),
                },
              },
            },
          ],
          formulaConfigs: [],
        });

      for (const key of Object.keys(urlParams)) {
        targetUrl.addQueryParam(key, urlParams[key] as string, true);
      }
    } else {
      targetUrl.addQueryParam("monitorType", MonitorType.Metrics, true);
    }

    Navigation.navigate(targetUrl);
  }, [primaryMetricName, singleScopedServiceId, timeRange]);

  const navigateToDeclareIncident: () => void = useCallback((): void => {
    const summaryLines: Array<string> = [];
    if (primaryMetricName) {
      summaryLines.push(`**Metric:** \`${primaryMetricName}\``);
    }
    if (submittedSearch.trim()) {
      summaryLines.push(`**Search:** \`${submittedSearch.trim()}\``);
    }

    const title: string = primaryMetricName
      ? singleScopedServiceName
        ? `Metric issue: ${primaryMetricName} (${singleScopedServiceName})`
        : `Metric issue: ${primaryMetricName}`
      : singleScopedServiceName
        ? `Metrics issue in ${singleScopedServiceName}`
        : "Metrics issue";

    const targetUrl: URL = buildTelemetryIncidentUrl({
      context: {
        signal: "metrics",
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
    primaryMetricName,
    submittedSearch,
    singleScopedServiceId,
    singleScopedServiceName,
  ]);

  const buildMetricsDashboardComponent: () => DashboardBaseComponent | null =
    useCallback((): DashboardBaseComponent | null => {
      if (!primaryMetricName) {
        return null;
      }
      return buildMetricChartWidget({
        metricName: primaryMetricName,
        title: singleScopedServiceName
          ? `${primaryMetricName} · ${singleScopedServiceName}`
          : primaryMetricName,
        ...(singleScopedServiceName
          ? { attributes: { "resource.service.name": singleScopedServiceName } }
          : {}),
      });
    }, [primaryMetricName, singleScopedServiceName]);

  return (
    <>
      <TelemetryViewer<MetricType>
        items={displayMetrics}
        isLoading={isLoading || attributeFilterLoading}
        error={error || undefined}
        onRefresh={() => {
          void fetchMetrics();
        }}
        toolbarTrailingActions={
          <TelemetryExplorerActionBar
            testIdPrefix="metrics"
            onCreateMonitor={
              canCreateMonitor ? navigateToCreateMonitor : undefined
            }
            createMonitorTooltip="Create a metric monitor from this view."
            onAddToDashboard={
              canAddToDashboard
                ? () => {
                    setShowAddToDashboardModal(true);
                  }
                : undefined
            }
            addToDashboardTooltip="Add a metric chart from this view to a dashboard."
            onDeclareIncident={
              canDeclareIncident ? navigateToDeclareIncident : undefined
            }
            declareIncidentTooltip="Declare an incident with this metric view's context pre-filled."
          />
        }
        toolbarLeadingActions={
          !isScoped ? (
            <TelemetrySavedViewsControl<MetricSavedView>
              modelType={MetricSavedView}
              savedViewNoun="Metric"
              explorerLabel="metrics"
              hasInitialUrlState={hasInitialUrlState}
              initialSavedViewId={initialUrlState.savedViewId}
              initialStateOverrides={initialStateOverrides}
              onSelectionChange={setSelectedSavedViewId}
              captureCurrentState={captureCurrentState}
              applyState={applySavedViewState}
              onError={setError}
              /*
               * List-page views only. viewType is NULL on rows created
               * before the explorer got its own saved views — those are
               * list views by definition, hence EqualToOrNull.
               */
              additionalQuery={
                {
                  viewType: new EqualToOrNull<string>(
                    TelemetrySavedViewType.List,
                  ),
                } as Query<MetricSavedView>
              }
              additionalSaveFields={
                {
                  viewType: TelemetrySavedViewType.List,
                } as Partial<MetricSavedView>
              }
            />
          ) : undefined
        }
        emptyMessage="No metrics found"
        emptyContent={
          showsTelemetryFirstSteps({
            hasFirstSteps: Boolean(props.offersSetupWhenEmpty),
            isEmpty: true,
            filterCount: activeFilters.length,
            searchText: submittedSearch,
          }) ? (
            <TelemetryFirstStepsEmptyState
              signal={TelemetryFirstStepsSignal.Metrics}
              timeRange={timeRange}
              onTimeRangeChange={(value: RangeStartAndEndDateTime) => {
                setTimeRange(value);
                props.onTimeRangeChange?.(value);
              }}
            />
          ) : undefined
        }
        itemLabel="metrics"
        renderGroupHeading={
          getDisplayRowGroup
            ? (metric: MetricType, index: number): ReactElement | null => {
                const title: string | null = getMetricRowGroupHeading({
                  names: displayMetrics.map((item: MetricType): string => {
                    return item.name || "";
                  }),
                  index,
                  getRowGroup: getDisplayRowGroup,
                });

                if (!title) {
                  return null;
                }

                const group: MetricRowGroup | undefined = getDisplayRowGroup(
                  metric.name || "",
                );
                const gap: MetricRowGroupGap | undefined = group
                  ? gapsByGroup.get(group.key)
                  : undefined;

                return (
                  <MetricRowGroupHeading
                    title={title}
                    gapCount={gap?.keys.length}
                    isGapOpen={Boolean(gap && openGaps.has(gap.group.key))}
                    onToggleGap={
                      gap && props.renderRowGroupGap
                        ? () => {
                            setOpenGaps((open: Set<string>): Set<string> => {
                              const next: Set<string> = new Set<string>(open);

                              if (next.has(gap.group.key)) {
                                next.delete(gap.group.key);
                              } else {
                                next.add(gap.group.key);
                              }

                              return next;
                            });
                          }
                        : undefined
                    }
                    gapContent={
                      gap && props.renderRowGroupGap
                        ? props.renderRowGroupGap(gap)
                        : undefined
                    }
                  />
                );
              }
            : undefined
        }
        renderRow={(metric: MetricType): ReactElement | null => {
          const name: string = metric.name || "";

          // A section's stand-in: its heading says it all.
          if (isMetricRowGroupGapName(name)) {
            return null;
          }

          return (
            <MetricRow
              metric={metric}
              sparklinePoints={sparklineData[name]}
              sparklineLoading={sparklineLoading}
              lastValue={sparklineLastValue[name]}
              valueSuffix={rowValueLabels[name]?.suffix}
              valueUnit={
                props.getRowValueUnit ? props.getRowValueUnit(name) : undefined
              }
              valueCaption={
                rowValueLabels[name]
                  ? rowValueLabels[name]!.caption
                  : props.defaultRowValueCaption
              }
              valueCaptionSince={rowValueLabels[name]?.captionSince}
              serviceIds={serviceIdsToDisplay}
              restrictServicesToIds={
                entityScopedServiceIds
                  ? entityScopedServiceIds[name] || []
                  : undefined
              }
              onClick={getMetricRowClickHandler({
                metric,
                onMetricClick: props.onMetricClick,
                disableMetricDrillDown: props.disableMetricDrillDown,
                navigate: handleRowClick,
              })}
            />
          );
        }}
        getRowKey={(metric: MetricType, index: number): string => {
          return `${metric._id?.toString() || metric.name || "row"}-${index}`;
        }}
        // Search
        searchValue={searchValue}
        onSearchChange={setSearchValue}
        onSearchSubmit={() => {
          setSubmittedSearch(searchValue);
          setPage(1);
        }}
        searchPlaceholder="Search metrics — e.g. name:http.server.* service:api @container.name:postgres"
        searchSuggestions={["name", "service"]}
        searchAttributeSuggestions={telemetryAttributes}
        searchValueSuggestions={attributeValues.valueSuggestions}
        searchAttributesLoading={attributesLoading}
        searchValuesLoading={attributeValues.isLoading}
        searchValuesError={attributeValues.error}
        onRetrySearchValues={attributeValues.retry}
        searchHasNoValues={attributeValues.hasNoValues}
        onSearchFieldValueSelect={(
          fieldKey: string,
          value: string,
        ): boolean | void => {
          /*
           * `name` and `service` are handled via the typed search path
           * (fragment match + service resolution), so they stay in the search
           * string — return false so the search bar keeps the token in the
           * input and submits the search as-is. (Setting the search state
           * here instead doesn't work: the bar clears the token right after
           * this callback, which empties the input and resets the submitted
           * search, silently dropping the filter.)
           *
           * Anything carrying grammar — a glob, `~contains`, an any-of list,
           * a comparison — stays in the input too. The bar resolves a typed
           * value against the suggestion list before calling this, so a glob
           * with exactly one matching suggestion would arrive here already
           * replaced by that one literal value: `@k:a*` silently chipped as
           * `@k:abc`.
           *
           * Everything else is a telemetry attribute — turn it into a chip
           * with the `attributes.` prefix so it lives in `activeFilters` and
           * is routed through the analytics query. Known-field detection is
           * case-insensitive; the attribute key keeps its original case,
           * because ClickHouse resolves a plain equality with a direct map
           * subscript (`attributes['k']`) and that lookup IS case-sensitive.
           * Only the substring and glob operators reach the backend's
           * case-insensitive key match.
           *
           * For the chip branch, strip surrounding quotes so a value like
           * `"my-value"` doesn't get stored with them. The known-field branch
           * preserves them because the search string is re-parsed, and the
           * parser strips them itself.
           */
          const lowerFieldKey: string = fieldKey.toLowerCase();
          if (METRICS_KNOWN_FIELD_KEYS.has(lowerFieldKey)) {
            return false;
          }
          if (valueCarriesSearchSyntax(value)) {
            return false;
          }
          const cleanValue: string =
            value.length >= 2 && value.startsWith('"') && value.endsWith('"')
              ? value.slice(1, -1)
              : value;
          handleFacetInclude(
            `${ATTRIBUTE_FACET_PREFIX}${fieldKey}`,
            cleanValue,
          );
        }}
        searchFieldAliasMap={METRICS_FIELD_ALIAS_MAP}
        searchHelpRows={SEARCH_HELP_ROWS}
        searchHelpCombinedExample="service:api @container.name:postgres http.server.duration"
        // Time (drives sparkline range)
        timeRange={timeRange}
        onTimeRangeChange={(value: RangeStartAndEndDateTime) => {
          setTimeRange(value);
          // User-initiated (the toolbar picker) — lift to a controlling host.
          props.onTimeRangeChange?.(value);
        }}
        // Facets
        showFacetSidebar={!isScoped}
        facetData={facetData}
        facetConfigs={facetConfigs}
        facetLoading={facetLoading}
        timedOutFacets={timedOutFacets}
        facetError={facetError}
        onRetryFacets={() => {
          void fetchFacets();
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
        lockedFilterSignal="metrics"
        // No top histogram for metrics
        showHistogram={false}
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
      {showAddToDashboardModal ? (
        <AddTelemetryToDashboardModal
          buildComponent={buildMetricsDashboardComponent}
          emptyMessage="No metrics are shown yet to add to a dashboard."
          defaultNewDashboardName="Metrics Dashboard"
          onClose={() => {
            setShowAddToDashboardModal(false);
          }}
        />
      ) : null}
    </>
  );
};

export default MetricsViewer;
