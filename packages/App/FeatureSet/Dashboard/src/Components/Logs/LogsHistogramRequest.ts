import { JSONObject } from "Common/Types/JSON";
import Dictionary from "Common/Types/Dictionary";
import { DictionaryEntryValue } from "Common/UI/Components/Dictionary/DictionaryFilterOperator";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Includes from "Common/Types/BaseDatabase/Includes";
import Search from "Common/Types/BaseDatabase/Search";
import Query from "Common/Types/BaseDatabase/Query";
import ObjectID from "Common/Types/ObjectID";
import Log from "Common/Models/AnalyticsModels/Log";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import { readOwnValue, writeOwnValue } from "Common/Utils/LookupTable";
import {
  SearchQueryValue,
  compileAttributeChipValues,
  joinAttributeConditions,
} from "Common/Types/Telemetry/TelemetrySearchQuery";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import NotContains from "Common/Types/BaseDatabase/NotContains";
import NotEqual from "Common/Types/BaseDatabase/NotEqual";
import {
  getBaseFacetKey,
  toExcludeFacetKey,
} from "Common/Types/Telemetry/FacetExcludeKey";
import { applyLogsFacetExclusionsToRequest } from "Common/UI/Components/LogsViewer/LogsFacetExclusions";
import {
  ALL_RESOURCE_FACET_KEYS,
  EXCLUDED_RESOURCE_FILTERS_FIELD,
  ResourceEntityFacetSelections,
  collectResourceEntityFacetSelections,
  collectServiceFacetSelections,
  isResourceEntityFacetKey,
  isServiceFacetKey,
} from "Common/Types/Telemetry/ResourceEntityFacet";
import { HistogramBucket } from "Common/UI/Components/LogsViewer/types";
import { LogsHistogramData } from "Common/UI/Components/LogsViewer/useLogsHistogram";
import Timezone from "Common/Types/Timezone";
import {
  getHistogramRequestTimezone,
  readHistogramBucketTimezone,
} from "Common/UI/Components/Charts/Utils/HistogramDayBars";

/*
 * Every facet whose values name a resource, in sidebar order. Re-exported
 * from the shared module so the viewer, the query compiler and the pivot
 * all agree on the list; how a given key is turned into a predicate is
 * decided there (Service ids read out of `primaryEntityId`, everything else
 * has to go through the resource's entity key).
 */
export const RESOURCE_FACET_KEYS: Array<string> = [...ALL_RESOURCE_FACET_KEYS];

/** Facet-key prefix that routes a chip into `query.attributes[<key>]`. */
export const ATTRIBUTE_FACET_PREFIX: string = "attributes.";

export interface LogsHistogramRequestParams {
  /** Current picker selection. Preset ranges resolve against "now" on every call. */
  timeRange: RangeStartAndEndDateTime;
  /** Base scope from the host page (e.g. a service or trace detail view). */
  serviceIds?: Array<string> | undefined;
  traceIds?: Array<string> | undefined;
  spanIds?: Array<string> | undefined;
  /*
   * Base attribute filters from the host page's logQuery. Values are plain
   * scalars for the implicit `=` operator and operator instances
   * (`Includes`, `Search`, ...) for every other one — each serializes to its
   * `{_type, value}` shape on the wire, which the histogram endpoint
   * compiles into the same predicate the logs list uses.
   */
  attributes?: Dictionary<DictionaryEntryValue> | undefined;
  entityKeys?: Array<string> | undefined;
  /** Facet chips the user has applied in the sidebar / search bar. */
  appliedFacetFilters: Map<string, Set<string>>;
  /*
   * The viewer's list query as it stands — base scope, chips AND whatever
   * the user typed into the search bar. The typed part reaches the list
   * only through this object, so it has to reach the chart through it too;
   * see applyTypedLogFilterToRequest.
   */
  typedFilter?: Record<string, unknown> | undefined;
}

/**
 * Builds the POST body for `/telemetry/logs/histogram`.
 *
 * The window is resolved from the time range on every call rather than being
 * passed in, which is what lets live mode work: each poll re-resolves a
 * preset range ("past one hour") against the current clock, so the window
 * slides forward and newly ingested logs land in the chart. A custom range
 * has fixed edges and stays put.
 */
export function buildLogsHistogramRequest(
  params: LogsHistogramRequestParams,
): JSONObject {
  const dateRange: InBetween<Date> =
    RangeStartAndEndDateTimeUtil.getStartAndEndDate(params.timeRange);

  /*
   * The reader's zone, so a bar of a day starts at their midnight (#7923):
   * the server picks a day's bar for a window over 30 days.
   */
  const timezone: Timezone | undefined = getHistogramRequestTimezone();

  return {
    startTime: dateRange.startValue.toISOString(),
    endTime: dateRange.endValue.toISOString(),
    ...(timezone ? { timezone: timezone } : {}),
    ...buildLogsAggregateScope(params),
  };
}

// What narrows an aggregate read but its window: see buildLogsAggregateScope.
export type LogsAggregateScopeParams = Omit<
  LogsHistogramRequestParams,
  "timeRange"
>;

/**
 * Everything the list is narrowed by but its time window, as the aggregate
 * endpoints read it: the page's own scope (its services, trace, span,
 * attributes and entity keys), the chips kept and left out, and what the
 * search bar typed. The volume histogram reads it with its window
 * (buildLogsHistogramRequest), and so does the Analytics chart (#7716),
 * which resolves its own window and bucket size: a p95 of duration_ms
 * filtered by `@http.route:/checkout` charts the checkout's, as the list
 * and the histogram show them, not every route's.
 */
export function buildLogsAggregateScope(
  params: LogsAggregateScopeParams,
): JSONObject {
  const requestData: JSONObject = {};

  if (params.serviceIds) {
    requestData["serviceIds"] = params.serviceIds;
  }

  /*
   * Base trace/span filters — must be applied so the chart matches the logs
   * list when the viewer is scoped to a trace/span.
   */
  if (params.traceIds) {
    requestData["traceIds"] = params.traceIds;
  }

  if (params.spanIds) {
    requestData["spanIds"] = params.spanIds;
  }

  // Active facet filters, so the histogram reflects the current view.
  const severityValues: Set<string> | undefined =
    params.appliedFacetFilters.get("severityText");

  if (severityValues && severityValues.size > 0) {
    requestData["severityTexts"] = Array.from(severityValues);
  }

  /*
   * The Services facet narrows the page's own service scope: its values are
   * ids of the same kind, so replacing is what "drill into this service"
   * means.
   */
  const serviceFacetIds: Array<string> = collectServiceFacetSelections(
    params.appliedFacetFilters.entries(),
  );

  if (serviceFacetIds.length > 0) {
    requestData["serviceIds"] = serviceFacetIds;
  }

  /*
   * Host / docker host / podman host / Kubernetes cluster selections ride
   * their own field instead of being folded into `serviceIds`. Their values
   * are ids of a different kind of row, and for OTLP telemetry the resource
   * is not the row's primary entity at all — the server resolves each id to
   * the resource's entity key and matches on membership. Folding them into
   * `serviceIds` compared a cluster id against a column that only ever
   * holds Service ids, which is why a Kubernetes cluster filter returned
   * nothing and why pairing it with a service silently dropped the cluster.
   */
  const resourceFilters: ResourceEntityFacetSelections =
    collectResourceEntityFacetSelections(params.appliedFacetFilters.entries());

  if (Object.keys(resourceFilters).length > 0) {
    requestData["resourceFilters"] = resourceFilters;
  }

  const traceFilterValues: Set<string> | undefined =
    params.appliedFacetFilters.get("traceId");

  if (traceFilterValues && traceFilterValues.size > 0) {
    requestData["traceIds"] = Array.from(traceFilterValues);
  }

  const spanFilterValues: Set<string> | undefined =
    params.appliedFacetFilters.get("spanId");

  if (spanFilterValues && spanFilterValues.size > 0) {
    requestData["spanIds"] = Array.from(spanFilterValues);
  }

  /*
   * A body chip is a contains-match on the message (the logs list compiles
   * it to a Search predicate). The histogram has to receive it as
   * bodySearchText or the chart would keep counting rows the list no longer
   * shows — which is exactly what a deep link from Insights' Top Errors
   * produces.
   */
  const bodyValues: Set<string> | undefined =
    params.appliedFacetFilters.get("body");

  if (bodyValues && bodyValues.size > 0) {
    const bodySearchText: string = Array.from(bodyValues)[0]!;

    if (bodySearchText.trim().length > 0) {
      requestData["bodySearchText"] = bodySearchText;
    }
  }

  /*
   * Attribute filters, from two sources that have to end up in ONE map:
   * the host page's pinned `logQuery.attributes`, and the `attributes.<key>`
   * chips the user applied. Only the former used to be forwarded, so an
   * attribute filter narrowed the list while the chart above it kept counting
   * every row in the project — the chart and the table disagreeing about a
   * filter the user could see applied.
   *
   * Chip values are compiled with the shared search grammar, exactly as the
   * list query compiles them, so `a*` is a prefix match in both. A chip on an
   * attribute the page is scoped by applies beside the page's value.
   */
  const attributeFilters: JSONObject = {
    ...((params.attributes || {}) as unknown as JSONObject),
  };

  for (const [facetKey, values] of params.appliedFacetFilters.entries()) {
    if (!facetKey.startsWith(ATTRIBUTE_FACET_PREFIX)) {
      continue;
    }

    const attributeKey: string = facetKey.substring(
      ATTRIBUTE_FACET_PREFIX.length,
    );
    const joined: unknown = joinAttributeConditions(
      readOwnValue(params.attributes, attributeKey) as
        | SearchQueryValue
        | undefined,
      compileAttributeChipValues(Array.from(values)),
    );

    if (joined === undefined) {
      continue;
    }

    attributeFilters[attributeKey] = joined as unknown as JSONObject;
  }

  if (Object.keys(attributeFilters).length > 0) {
    requestData["attributes"] = attributeFilters;
  }

  if (params.entityKeys) {
    requestData["entityKeys"] = params.entityKeys;
  }

  /*
   * What the chips leave out ("Severity is not debug", "Host is not
   * web-01"), after what they keep: a severity or service kept wins over
   * one left out, as in the list query (applyLogsFacetExclusionsToRequest).
   */
  applyLogsFacetExclusionsToRequest(requestData, params.appliedFacetFilters);

  // Last, so what the user typed wins exactly as it does in the list query.
  applyTypedLogFilterToRequest(requestData, params.typedFilter);

  return requestData;
}

const MINUTE_MS: number = 60 * 1000;

/**
 * Reads the answer to `/telemetry/logs/histogram`: the buckets, and how wide
 * the server made each one.
 *
 * A bucket is labelled with its start only, so the width is what lets a
 * click on a bar zoom into that bar's logs. Without it the chart can only
 * zoom from one bar's start to another's - on a single bar, a window zero
 * seconds wide that holds no logs at all.
 */
export function parseLogsHistogramResponse(
  data: JSONObject | null | undefined,
): LogsHistogramData {
  const rawBuckets: unknown = data?.["buckets"];
  const bucketSizeInMinutes: number = Number(data?.["bucketSizeInMinutes"]);

  return {
    buckets: Array.isArray(rawBuckets)
      ? (rawBuckets as unknown as Array<HistogramBucket>)
      : [],
    bucketIntervalMs:
      Number.isFinite(bucketSizeInMinutes) && bucketSizeInMinutes > 0
        ? bucketSizeInMinutes * MINUTE_MS
        : undefined,
    // The zone its day bars were cut in, when they were (#7923).
    bucketTimezone: readHistogramBucketTimezone(data?.["bucketTimezone"]),
  };
}

type ListQueryValuesFunction = (value: unknown) => Array<string>;

/*
 * The values a column filter in the list query LEAVES OUT - a NotEqual, or
 * an IncludesNone for several - which a facet chip like `!severityText`
 * compiles to (applyLogsFacetFiltersToQuery), as does a typed
 * `-severity:debug`. Empty for every other form.
 */
const listQueryExcludedValues: ListQueryValuesFunction = (
  value: unknown,
): Array<string> => {
  if (value instanceof IncludesNone) {
    return value.values
      .map((item: string | number | ObjectID): string => {
        return item.toString();
      })
      .filter((item: string): boolean => {
        return item.length > 0;
      });
  }

  if (value instanceof NotEqual) {
    const text: string =
      value.value instanceof ObjectID
        ? value.value.toString()
        : String(value.value ?? "");

    return text.length > 0 ? [text] : [];
  }

  return [];
};

/*
 * The forms a typed column filter takes in the list query: one value, or
 * an Includes for `(a OR b)`. Any other operator (a negation, a wildcard) has
 * no aggregate-endpoint field and is left to the list alone.
 */
const listQueryValues: ListQueryValuesFunction = (
  value: unknown,
): Array<string> => {
  if (value instanceof Includes) {
    return value.values
      .map((item: string | number | ObjectID): string => {
        return item.toString();
      })
      .filter((item: string): boolean => {
        return item.length > 0;
      });
  }

  if (typeof value === "string") {
    return value.trim().length > 0 ? [value] : [];
  }

  if (typeof value === "number" || value instanceof ObjectID) {
    return [value.toString()];
  }

  return [];
};

/*
 * A column of the list query, and the fields of an aggregate request for the
 * values it keeps and for those it leaves out. The endpoints have a left-out
 * field for severities and services; a trace, span or session left out stays
 * with the list alone.
 */
const COLUMN_FIELDS: ReadonlyArray<[string, string, string | null]> = [
  ["severityText", "severityTexts", "excludedSeverityTexts"],
  ["primaryEntityId", "serviceIds", "excludedServiceIds"],
  ["traceId", "traceIds", null],
  ["spanId", "spanIds", null],
  ["sessionId", "sessionIds", null],
];

type ApplyTypedLogFilterToRequestFunction = (
  requestData: JSONObject,
  typedFilter: Record<string, unknown> | undefined,
) => JSONObject;

/**
 * Fold the viewer's list query onto a histogram / facets request.
 *
 * A search typed into the bar — `@attr:value`, `severity:error`,
 * `service:<id>`, `trace:<id>`, free text — used to reach the LIST only: the
 * chart above it and the facet counts beside it were built from the base
 * scope and the chips, so after pasting a copied filter the list narrowed
 * while the chart kept counting every row the page pinned. The list query is
 * the one statement of what the user is looking at, so the fields it carries
 * REPLACE the request's (a typed `service:` is a drill-down, exactly as it
 * is for the list). So do its attributes, which hold the conditions of the
 * page and of the chips already (preserveBaseAttributesInTypedFilter).
 * Operator objects pass through untouched: they serialize to
 * the same `{_type, value}` wire shape the base attributes already use, and
 * several conditions on one attribute (`@k:>=500 @k:<=599`) to a list of
 * them, which the endpoints AND as the list does. A filter of a column that
 * the endpoints have no field for is named at the chart
 * (getLogFiltersOfTheListAlone).
 *
 * Mutates and returns `requestData`, like the rest of this builder.
 */
export const applyTypedLogFilterToRequest: ApplyTypedLogFilterToRequestFunction =
  (
    requestData: JSONObject,
    typedFilter: Record<string, unknown> | undefined,
  ): JSONObject => {
    if (!typedFilter || typeof typedFilter !== "object") {
      return requestData;
    }

    const typedAttributes: unknown = typedFilter["attributes"];

    if (
      typedAttributes &&
      typeof typedAttributes === "object" &&
      !Array.isArray(typedAttributes)
    ) {
      const merged: JSONObject = {
        ...((requestData["attributes"] as JSONObject | undefined) || {}),
      };

      for (const [key, value] of Object.entries(
        typedAttributes as Record<string, unknown>,
      )) {
        if (!key || value === undefined || value === null) {
          continue;
        }

        merged[key] = value as unknown as JSONObject;
      }

      if (Object.keys(merged).length > 0) {
        requestData["attributes"] = merged;
      }
    }

    /*
     * Each column's list predicate, kept or left out. A column holds one
     * predicate in the list query, so whichever form it has is the one the
     * request carries: a severity left out replaces the severities a chip
     * kept, as it did in the list, and the other way round.
     */
    for (const [queryKey, requestKey, excludedRequestKey] of COLUMN_FIELDS) {
      const values: Array<string> = listQueryValues(typedFilter[queryKey]);

      if (values.length > 0) {
        requestData[requestKey] = values;

        if (excludedRequestKey) {
          delete requestData[excludedRequestKey];
        }

        continue;
      }

      if (!excludedRequestKey) {
        continue;
      }

      const excludedValues: Array<string> = listQueryExcludedValues(
        typedFilter[queryKey],
      );

      if (excludedValues.length > 0) {
        requestData[excludedRequestKey] = excludedValues;
        delete requestData[requestKey];
      }
    }

    /*
     * Host / cluster chips ride `resourceFilters` on the list query (see
     * applyLogsFacetFiltersToQuery); the facets endpoint resolves the same
     * field, so a cluster the sidebar selected scopes the sidebar's own
     * counts — otherwise the Services facet kept counting every cluster
     * while the list showed one.
     */
    const resourceFilters: unknown = typedFilter["resourceFilters"];

    if (
      resourceFilters &&
      typeof resourceFilters === "object" &&
      !Array.isArray(resourceFilters) &&
      Object.keys(resourceFilters as Record<string, unknown>).length > 0
    ) {
      requestData["resourceFilters"] = resourceFilters as JSONObject;
    }

    // And the resources the list leaves out ("Host is not web-01").
    const excludedResourceFilters: unknown =
      typedFilter[EXCLUDED_RESOURCE_FILTERS_FIELD];

    if (
      excludedResourceFilters &&
      typeof excludedResourceFilters === "object" &&
      !Array.isArray(excludedResourceFilters) &&
      Object.keys(excludedResourceFilters as Record<string, unknown>).length > 0
    ) {
      requestData[EXCLUDED_RESOURCE_FILTERS_FIELD] =
        excludedResourceFilters as JSONObject;
    }

    /*
     * Only a Search reaches the chart. A body chip and free text compile to
     * a Search, which the aggregate endpoints read as a contains-match — the
     * same predicate. A typed `message:x` compiles to an EQUALITY on the
     * body, for which the endpoints have no field; forwarding it as a
     * contains-match would draw bars above an (almost always) empty table,
     * so like every other operator they cannot express it is left to the
     * list alone.
     */
    const body: unknown = typedFilter["body"];

    if (body instanceof Search && body.toString().trim().length > 0) {
      requestData["bodySearchText"] = body.toString();
    }

    return requestData;
  };

type GetLogFiltersOfTheListAloneFunction = (
  typedFilter: Record<string, unknown> | undefined,
) => Array<string>;

/**
 * The filters of the list query that applyTypedLogFilterToRequest cannot
 * send, by the column they filter: a pattern (`severity:err*`), a trace,
 * span or session left out (marked as a facet that leaves values out is,
 * toExcludeFacetKey), and a message that has to be exactly one text or is
 * searched for two. The chart, the counts and Analytics count more logs than
 * the list shows, so the page names these filters under the chart.
 */
export const getLogFiltersOfTheListAlone: GetLogFiltersOfTheListAloneFunction =
  (typedFilter: Record<string, unknown> | undefined): Array<string> => {
    const filters: Array<string> = [];

    if (!typedFilter) {
      return filters;
    }

    for (const [queryKey, , excludedRequestKey] of COLUMN_FIELDS) {
      const value: unknown = typedFilter[queryKey];
      const isLeftOut: boolean = listQueryExcludedValues(value).length > 0;

      if (
        isFilter(value) &&
        listQueryValues(value).length === 0 &&
        !(isLeftOut && excludedRequestKey)
      ) {
        filters.push(isLeftOut ? toExcludeFacetKey(queryKey) : queryKey);
      }
    }

    const body: unknown = typedFilter["body"];

    if (isFilter(body) && !(body instanceof Search)) {
      filters.push(
        body instanceof NotContains ? toExcludeFacetKey("body") : "body",
      );
    }

    return filters;
  };

// Whether a column of the list query holds something to filter by.
const isFilter: (value: unknown) => boolean = (value: unknown): boolean => {
  return (
    Boolean(value) &&
    (typeof value !== "string" || value.trim().length > 0) &&
    (!(value instanceof Includes || value instanceof IncludesNone) ||
      value.values.length > 0)
  );
};

type PreserveBaseAttributesInTypedFilterFunction = (
  filter: Query<Log>,
  baseAttributes: Dictionary<DictionaryEntryValue> | undefined,
) => Query<Log>;

/**
 * Keep the page's pinned attributes beside whatever the search bar typed.
 *
 * The bar's submit spreads its parsed filter over the current query, and a
 * parsed `@attr:value` arrives as a fresh `attributes` object — so on a page
 * scoped by attribute alone (a Docker host, a pod, a serverless function)
 * one typed attribute search silently replaced the page's scope in the list
 * while the locked chip above it still claimed it. A filter typed on the
 * page's own attribute applies beside the page's value, as two filters on
 * one attribute do everywhere: it narrows the page and never leaves it.
 */
export const preserveBaseAttributesInTypedFilter: PreserveBaseAttributesInTypedFilterFunction =
  (
    filter: Query<Log>,
    baseAttributes: Dictionary<DictionaryEntryValue> | undefined,
  ): Query<Log> => {
    if (!baseAttributes || Object.keys(baseAttributes).length === 0) {
      return filter;
    }

    const attributes: Record<string, unknown> = {
      ...((filter as unknown as Record<string, unknown>)["attributes"] as
        | Record<string, unknown>
        | undefined),
    };

    for (const [key, pinned] of Object.entries(baseAttributes)) {
      const typed: unknown = readOwnValue(attributes, key);

      writeOwnValue(
        attributes,
        key,
        typed === undefined
          ? pinned
          : joinAttributeConditions(
              pinned as SearchQueryValue,
              typed as SearchQueryValue | Array<SearchQueryValue>,
            ),
      );
    }

    return { ...filter, attributes } as unknown as Query<Log>;
  };

/*
 * The keys of the list query the aggregate requests read — everything
 * applyTypedLogFilterToRequest looks at, and nothing else. `time` is
 * deliberately absent: the requests resolve their own window.
 */
export const TYPED_LOG_FILTER_KEYS: ReadonlyArray<string> = [
  "attributes",
  "severityText",
  "primaryEntityId",
  "traceId",
  "spanId",
  "sessionId",
  "body",
  "resourceFilters",
  EXCLUDED_RESOURCE_FILTERS_FIELD,
];

type PickTypedLogFilterFunction = (
  filter: Record<string, unknown> | undefined,
) => Record<string, unknown> | undefined;

/**
 * The slice of the list query the histogram / facets requests depend on.
 *
 * The viewer rebuilds its whole list query whenever anything in it changes
 * (and a fresh object is a new identity even when this slice did not), so
 * the aggregate fetchers must not key on the query object itself: they
 * would refetch for changes they do not send and, worse, once with the
 * PREVIOUS scope in the render before the query catches up with new props.
 * Keying them on this
 * slice — compared by value through {@link serializeTypedLogFilter} — means
 * they refetch exactly when what they send changes.
 */
export const pickTypedLogFilter: PickTypedLogFilterFunction = (
  filter: Record<string, unknown> | undefined,
): Record<string, unknown> | undefined => {
  if (!filter || typeof filter !== "object") {
    return undefined;
  }

  const picked: Record<string, unknown> = {};
  const source: Record<string, unknown> = filter as Record<string, unknown>;

  for (const key of TYPED_LOG_FILTER_KEYS) {
    const value: unknown = source[key];

    if (value === undefined || value === null) {
      continue;
    }

    picked[key] = value;
  }

  return Object.keys(picked).length > 0 ? picked : undefined;
};

type SerializeTypedLogFilterFunction = (
  filter: Record<string, unknown> | undefined,
) => string;

/**
 * A value key for {@link pickTypedLogFilter}'s slice: equal content, equal
 * string. Operator instances serialize through their own `toJSON` (the same
 * `{_type, value}` shape the wire carries), so an `Includes` of the same ids
 * is the same key however many times it was rebuilt.
 */
export const serializeTypedLogFilter: SerializeTypedLogFilterFunction = (
  filter: Record<string, unknown> | undefined,
): string => {
  const picked: Record<string, unknown> | undefined =
    pickTypedLogFilter(filter);

  if (!picked) {
    return "";
  }

  return JSON.stringify(picked);
};

// The key the facets endpoint counts the Service facet under.
const SERVICE_FACET_COUNT_KEY: string = "primaryEntityId";

/*
 * The facets the reader chose a value in, by the key the facets endpoint
 * counts each under: a Service chip (primaryEntityId, or its old name
 * serviceId) is the Service facet's, a host or cluster chip its own facet's.
 * Each is counted without its own selection (FacetCountPlan), so a second
 * severity or service can be checked beside the first.
 */
export const getLogsChosenFacetKeys: (
  facetFilters: Map<string, Set<string>>,
) => Array<string> = (
  facetFilters: Map<string, Set<string>>,
): Array<string> => {
  const keys: Set<string> = new Set<string>();

  for (const [chipKey, values] of facetFilters.entries()) {
    if (values.size === 0) {
      continue;
    }

    /*
     * A value left out is a choice in its facet too: the facet is counted
     * without it, so the values beside it keep their counts, and the one
     * left out its own.
     */
    const facetKey: string = getBaseFacetKey(chipKey);

    keys.add(isServiceFacetKey(facetKey) ? SERVICE_FACET_COUNT_KEY : facetKey);
  }

  return Array.from(keys);
};

/*
 * The list query's slice (pickTypedLogFilter) without what filters on one
 * facet: what that facet is counted over once a value is chosen in it. The
 * page's own scope rides the request's base fields (serviceIds, entityKeys,
 * the page's attributes), which this leaves alone, so a service's Logs tab
 * still counts only that service's logs.
 */
export const withoutLogsFacetSelection: (
  typedFilter: Record<string, unknown> | undefined,
  facetKey: string,
) => Record<string, unknown> | undefined = (
  typedFilter: Record<string, unknown> | undefined,
  facetKey: string,
): Record<string, unknown> | undefined => {
  if (!typedFilter) {
    return typedFilter;
  }

  const rest: Record<string, unknown> = { ...typedFilter };

  if (isServiceFacetKey(facetKey)) {
    delete rest[SERVICE_FACET_COUNT_KEY];
    return rest;
  }

  if (isResourceEntityFacetKey(facetKey)) {
    // The facet's kept and left-out resources alike.
    for (const field of ["resourceFilters", EXCLUDED_RESOURCE_FILTERS_FIELD]) {
      const resourceFilters: unknown = rest[field];

      if (
        resourceFilters &&
        typeof resourceFilters === "object" &&
        !Array.isArray(resourceFilters)
      ) {
        const others: Record<string, unknown> = {
          ...(resourceFilters as Record<string, unknown>),
        };
        delete others[facetKey];

        if (Object.keys(others).length > 0) {
          rest[field] = others;
        } else {
          delete rest[field];
        }
      }
    }

    return rest;
  }

  if (facetKey.startsWith(ATTRIBUTE_FACET_PREFIX)) {
    const attributes: unknown = rest["attributes"];

    if (attributes && typeof attributes === "object") {
      const others: Record<string, unknown> = {
        ...(attributes as Record<string, unknown>),
      };
      delete others[facetKey.substring(ATTRIBUTE_FACET_PREFIX.length)];
      rest["attributes"] = others;
    }

    return rest;
  }

  delete rest[facetKey];
  return rest;
};
