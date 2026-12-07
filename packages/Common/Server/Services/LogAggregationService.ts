import {
  bareIdentifier,
  SQL,
  Statement,
} from "../Utils/AnalyticsDatabase/Statement";
import { rowsWithAttribute } from "../Utils/AnalyticsDatabase/AttributeKeyPrefilter";
import TelemetryHistogramBuckets from "../Utils/Telemetry/TelemetryHistogramBuckets";
import { getAnalyticsDimensionAlias } from "../Utils/Telemetry/AnalyticsDimensionAlias";
import Timezone from "../../Types/Timezone";
import { appendAttributeFilters } from "../Utils/AnalyticsDatabase/AttributeFilterStatement";
import HashedAddressSearch, {
  HashedAddressTokens,
} from "../Utils/Telemetry/HashedAddressSearch";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../Utils/AnalyticsDatabase/QuerySettingsHelper";
import { ClickhouseRowsRead } from "../Utils/AnalyticsDatabase/ClickhouseReadResult";
import LogDatabaseService from "./LogService";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import Includes from "../../Types/BaseDatabase/Includes";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import TelemetryReadScopeUtil from "../Utils/Telemetry/TelemetryReadScope";
import { DbJSONResponse, Results } from "./AnalyticsDatabaseService";
import ServiceType from "../../Types/Telemetry/ServiceType";
import { getResourceFacetServiceTypeMap } from "../../Types/Telemetry/ResourceFacetCatalog";
import {
  appendResourceScopeFilters,
  ResourceEntityScope,
} from "../Utils/Telemetry/ResourceEntityFilter";
import {
  buildLogErrorPatternExpression,
  buildLogErrorPatternPrefilter,
  clampLogErrorPattern,
} from "../Utils/Telemetry/LogErrorPatternSql";
import LogNumericAttributeSql from "../Utils/Telemetry/LogNumericAttributeSql";
import {
  primaryEntityTypeIs,
  primaryEntityTypeIsService,
} from "../Utils/Telemetry/PrimaryEntityTypeCondition";
import ResourceFacetsRead, {
  ResourceFacetsReadPlan,
} from "../Utils/Telemetry/ResourceFacetsRead";
import { buildTelemetryFilterCondition } from "../Utils/Telemetry/TelemetryFilterQuerySql";
import {
  readTelemetryFilterQuery,
  ReadTelemetryFilterQuery,
} from "../../Utils/Telemetry/TelemetryFilterQuery";
import AggregationType from "../../Types/BaseDatabase/AggregationType";
import {
  getLogAnalyticsNumericAggregationType,
  LOG_ANALYTICS_AGGREGATIONS,
  LogAnalyticsAggregation,
} from "../../Types/Log/LogAnalyticsAggregation";

export interface ExportLogsRequest {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  limit: number;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  entityKeys?: Array<string> | undefined;
  resourceScopes?: Array<ResourceEntityScope> | undefined;
  severityTexts?: Array<string> | undefined;
  // Severities whose rows are left out (an explorer's "Severity is not").
  excludedSeverityTexts?: Array<string> | undefined;
  bodySearchText?: string | undefined;
  traceIds?: Array<string> | undefined;
  spanIds?: Array<string> | undefined;
  sessionIds?: Array<string> | undefined;
  attributes?: LogAttributeFilters | undefined;
  // The project's IP Address Hash tokens, as the histogram's (HistogramRequest).
  hashedAddresses?: HashedAddressTokens | undefined;
}

export interface LogContextRequest {
  projectId: ObjectID;
  primaryEntityId: ObjectID;
  time: Date;
  logId: string;
  count: number;
  sessionIds?: Array<string> | undefined;
}

export interface HistogramBucket {
  time: string;
  severity: string;
  count: number;
}

/*
 * A serialized QueryOperator (`{_type: "Search", value: "web"}` and friends)
 * — how an attribute filter row that uses any operator other than the
 * implicit `=` arrives over the wire, since every QueryOperator's toJSON()
 * emits this shape. See appendAttributeOperatorFilter.
 */
export interface SerializedAttributeOperator {
  _type: string;
  value?: unknown;
}

export type LogAttributeFilterValue =
  | string
  | Array<string>
  | SerializedAttributeOperator;
export type LogAttributeFilters = Record<string, LogAttributeFilterValue>;

export interface HistogramRequest {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  bucketSizeInMinutes: number;
  /*
   * The reader's zone (a name the Timezone list holds): a bar of a day
   * starts at its midnight, not UTC's (TelemetryHistogramBuckets, #7923).
   * Every shorter bar, and a day bar without it, is counted from the epoch.
   */
  timezone?: Timezone | undefined;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  entityKeys?: Array<string> | undefined;
  /*
   * Resource-facet selections (host / Kubernetes cluster / Proxmox
   * cluster / ... — any ResourceFacetCatalog type) already resolved to
   * their entity keys and resource attributes. One scope per
   * facet: the branches inside a scope OR (a row proves membership either
   * by being primary-keyed on the resource or by carrying its entity key),
   * and the scopes AND with each other so two facets intersect. See
   * ResourceEntityFilter.
   */
  resourceScopes?: Array<ResourceEntityScope> | undefined;
  severityTexts?: Array<string> | undefined;
  // Severities whose rows are left out (an explorer's "Severity is not").
  excludedSeverityTexts?: Array<string> | undefined;
  bodySearchText?: string | undefined;
  traceIds?: Array<string> | undefined;
  spanIds?: Array<string> | undefined;
  sessionIds?: Array<string> | undefined;
  attributes?: LogAttributeFilters | undefined;
  /*
   * The project's IP Address Hash tokens, when the request's search names
   * an address and the project hashes addresses out of its logs: its free
   * text and attribute filters then match an address's token too
   * (HashedAddressSearch, #10418). Set by the server, never sent.
   */
  hashedAddresses?: HashedAddressTokens | undefined;
}

export interface FacetValue {
  value: string;
  count: number;
  displayName?: string | undefined;
}

export interface FacetRequest {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  facetKey: string;
  limit?: number | undefined;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  entityKeys?: Array<string> | undefined;
  /*
   * Resource-facet selections (host / Kubernetes cluster / Proxmox
   * cluster / ... — any ResourceFacetCatalog type) already resolved to
   * their entity keys and resource attributes. One scope per
   * facet: the branches inside a scope OR (a row proves membership either
   * by being primary-keyed on the resource or by carrying its entity key),
   * and the scopes AND with each other so two facets intersect. See
   * ResourceEntityFilter.
   */
  resourceScopes?: Array<ResourceEntityScope> | undefined;
  severityTexts?: Array<string> | undefined;
  // Severities whose rows are left out (an explorer's "Severity is not").
  excludedSeverityTexts?: Array<string> | undefined;
  bodySearchText?: string | undefined;
  traceIds?: Array<string> | undefined;
  spanIds?: Array<string> | undefined;
  sessionIds?: Array<string> | undefined;
  attributes?: LogAttributeFilters | undefined;
  /*
   * The project's IP Address Hash tokens, when the request's search names
   * an address and the project hashes addresses out of its logs: its free
   * text and attribute filters then match an address's token too
   * (HashedAddressSearch, #10418). Set by the server, never sent.
   */
  hashedAddresses?: HashedAddressTokens | undefined;
}

// Resource facets counted by one read (getResourceFacetValues).
export interface ResourceFacetsRequest extends Omit<FacetRequest, "facetKey"> {
  // The Services facet (primaryEntityId, or serviceId), and catalog keys.
  facetKeys: Array<string>;
}

export type AnalyticsChartType = "timeseries" | "toplist" | "table";
/*
 * What a row measures: its rows, the distinct values of `aggregationField`,
 * or `aggregationField` read as a number and summed, averaged, its minimum,
 * its maximum or a percentile of it (Types/Log/LogAnalyticsAggregation) -
 * the duration_ms of a request, or the frames a mobile app's app.jank events
 * report in app.jank.frame_count (#9588), where one event stands for several
 * frames.
 */
export type AnalyticsAggregation = LogAnalyticsAggregation;

export const ANALYTICS_AGGREGATIONS: ReadonlyArray<AnalyticsAggregation> =
  LOG_ANALYTICS_AGGREGATIONS;

export interface AnalyticsRequest {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  bucketSizeInMinutes: number;
  /*
   * The reader's zone (a name the Timezone list holds): a bar of a day
   * starts at its midnight, not UTC's (TelemetryHistogramBuckets, #7923).
   * Every shorter bar, and a day bar without it, is counted from the epoch.
   */
  timezone?: Timezone | undefined;
  chartType: AnalyticsChartType;
  groupBy?: Array<string> | undefined;
  aggregation: AnalyticsAggregation;
  /*
   * The field a unique count counts the values of, or the numeric
   * attribute every other aggregation but a count reads.
   */
  aggregationField?: string | undefined;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  /*
   * Entity keys a row must carry one of, as the histogram's: a host's, a
   * pod's or a container's own Logs tab charts only that resource's logs.
   */
  entityKeys?: Array<string> | undefined;
  /*
   * Resource-facet selections (host / Kubernetes cluster / Proxmox
   * cluster / ... — any ResourceFacetCatalog type) already resolved to
   * their entity keys and resource attributes. One scope per
   * facet: the branches inside a scope OR (a row proves membership either
   * by being primary-keyed on the resource or by carrying its entity key),
   * and the scopes AND with each other so two facets intersect. See
   * ResourceEntityFilter.
   */
  resourceScopes?: Array<ResourceEntityScope> | undefined;
  severityTexts?: Array<string> | undefined;
  // Severities whose rows are left out (an explorer's "Severity is not").
  excludedSeverityTexts?: Array<string> | undefined;
  bodySearchText?: string | undefined;
  traceIds?: Array<string> | undefined;
  spanIds?: Array<string> | undefined;
  sessionIds?: Array<string> | undefined;
  /*
   * Attribute filters, compiled as the histogram and the facets compile
   * them: only the app.jank events at one threshold, say.
   */
  attributes?: LogAttributeFilters | undefined;
  /*
   * The project's IP Address Hash tokens, when the request's search names
   * an address and the project hashes addresses out of its logs: its free
   * text and attribute filters then match an address's token too
   * (HashedAddressSearch, #10418). Set by the server, never sent.
   */
  hashedAddresses?: HashedAddressTokens | undefined;
  limit?: number | undefined;
}

/*
 * A row's `count` is what it measures - its logs, the unique values, or the
 * sum, average, minimum, maximum or percentile of a numeric attribute - as
 * a sum's total has always come back in it.
 */
export interface AnalyticsTimeseriesRow {
  time: string;
  count: number;
  groupValues: Record<string, string>;
}

export interface AnalyticsTopItem {
  value: string;
  count: number;
}

export interface AnalyticsTableRow {
  groupValues: Record<string, string>;
  count: number;
}

/*
 * ---------------------------------------------------------------------
 * Error-pattern insights
 * ---------------------------------------------------------------------
 *
 * The Logs Insights page answers "what is actually going wrong, and where"
 * by clustering error bodies into patterns (see
 * Common/Utils/Telemetry/LogErrorPattern) and counting the clusters in the
 * database. Everything below shares one filter shape so the top-list and
 * every drill-down run against exactly the same slice of logs — a
 * correlation panel that silently widened its own scope would be worse
 * than no panel at all.
 */

/** Severities treated as "an error" when the caller does not say. */
export const DEFAULT_ERROR_LOG_SEVERITIES: Array<string> = ["Error", "Fatal"];

export interface ErrorPatternFilters {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  entityKeys?: Array<string> | undefined;
  resourceScopes?: Array<ResourceEntityScope> | undefined;
  /** Defaults to DEFAULT_ERROR_LOG_SEVERITIES when absent or empty. */
  severityTexts?: Array<string> | undefined;
  bodySearchText?: string | undefined;
  traceIds?: Array<string> | undefined;
  spanIds?: Array<string> | undefined;
  sessionIds?: Array<string> | undefined;
  attributes?: LogAttributeFilters | undefined;
  /*
   * The project's IP Address Hash tokens, when the request's search names
   * an address and the project hashes addresses out of its logs: its free
   * text and attribute filters then match an address's token too
   * (HashedAddressSearch, #10418). Set by the server, never sent.
   */
  hashedAddresses?: HashedAddressTokens | undefined;
  /*
   * Leave out the lines that record an exception in their attributes
   * (LOG_EXCEPTION_ATTRIBUTE_KEYS): an error with an exception is grouped,
   * and fixed, as an exception (LogExceptionExtractor). The Logs product's
   * AI section reads only the other ones (Utils/Logs/LogInsight).
   */
  excludeExceptionRecords?: boolean | undefined;
}

export interface TopErrorPatternsRequest extends ErrorPatternFilters {
  limit?: number | undefined;
}

export interface TopErrorPattern {
  /** The normalized message every occurrence in this group shares. */
  pattern: string;
  /** The most recent raw body in the group, for display. */
  sampleBody: string;
  count: number;
  /** ClickHouse datetime strings — parse with OneUptimeDate.fromString. */
  firstSeenAt: string;
  lastSeenAt: string;
  /** Distinct services / hosts / clusters this pattern was seen on. */
  resourceCount: number;
  resourceIds: Array<string>;
  severities: Array<string>;
  /** Distinct traces carrying at least one occurrence. */
  traceCount: number;
  sampleTraceIds: Array<string>;
}

export interface ErrorPatternDetailRequest extends ErrorPatternFilters {
  pattern: string;
  limit?: number | undefined;
}

export interface ErrorPatternTimelineRequest extends ErrorPatternDetailRequest {
  bucketSizeInMinutes: number;
}

export interface ErrorPatternTimelinePoint {
  time: string;
  count: number;
}

export interface ErrorPatternCoOccurrence {
  pattern: string;
  sampleBody: string;
  count: number;
}

export interface ErrorPatternAttribute {
  key: string;
  value: string;
  count: number;
}

export interface ErrorPatternResource {
  resourceId: string;
  resourceType: string;
  count: number;
  lastSeenAt: string;
}

export interface ErrorPatternTrace {
  traceId: string;
  count: number;
  lastSeenAt: string;
  resourceId: string;
}

export interface ErrorPatternSample {
  logId: string;
  time: string;
  body: string;
  severityText: string;
  resourceId: string;
  traceId: string;
  spanId: string;
}

// The panel an entry of the occurrences read counts in.
enum ErrorPatternEntryKind {
  Bucket = "bucket",
  Resource = "resource",
  Trace = "trace",
  Attribute = "attribute",
}

// What one pattern's occurrences say, read in one pass (#12267).
export interface ErrorPatternOccurrences {
  timeline: Array<ErrorPatternTimelinePoint>;
  attributes: Array<ErrorPatternAttribute>;
  resources: Array<ErrorPatternResource>;
  traces: Array<ErrorPatternTrace>;
}

// The sections of one pattern's detail, as the Logs Insights page draws them.
export interface ErrorPatternDetail extends ErrorPatternOccurrences {
  coOccurringPatterns: Array<ErrorPatternCoOccurrence>;
  samples: Array<ErrorPatternSample>;
  /*
   * The reads that failed, their sections answered empty: a detail with
   * one is not kept to answer the next reader.
   */
  failedReads: Array<string>;
}

/*
 * THE READS OF THE LOGS PRODUCT'S AI SECTION (Utils/Logs/LogInsight), made
 * once an hour for each project with "Find and fix error, missing and noisy
 * logs" on, unattended - so each is bounded: one hour, one service where it
 * can be, a sample where a whole hour would be too much, and a time limit
 * that stops it with an error rather than an answer about part of the hour.
 */

// The attributes a log line records an exception in (LogExceptionExtractor).
export const LOG_EXCEPTION_ATTRIBUTE_KEYS: ReadonlyArray<string> = [
  "exception.type",
  "exception.message",
  "exception.stacktrace",
];

/*
 * The attributes that say where in the code a line was logged: the older
 * and the newer OpenTelemetry names (code.filepath and code.file.path, ...)
 * - the Python logging handler and the Java appenders write them.
 */
export const LOG_CODE_FILE_ATTRIBUTE_KEYS: ReadonlyArray<string> = [
  "code.filepath",
  "code.file.path",
];
export const LOG_CODE_FUNCTION_ATTRIBUTE_KEYS: ReadonlyArray<string> = [
  "code.function",
  "code.function.name",
];
export const LOG_CODE_LINE_ATTRIBUTE_KEYS: ReadonlyArray<string> = [
  "code.lineno",
  "code.line.number",
];

export interface ServiceLogHealthRequest {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  // Services returned, busiest first.
  limit: number;
}

// One service's logs over the window: every one, the errors, the traced.
export interface ServiceLogHealthRow {
  primaryEntityId: string;
  logCount: number;
  errorLogCount: number;
  tracedLogCount: number;
}

// Where in the code a message's lines were logged, and how many of them.
export interface ErrorPatternCodeLocation {
  filePath: string;
  functionName: string;
  lineNumber: string;
  count: number;
}

export interface ServiceLogPatternsRequest {
  projectId: ObjectID;
  serviceId: ObjectID;
  startTime: Date;
  endTime: Date;
  // The most lines of the service the sample reads.
  sampleSize: number;
  // The messages returned, the most lines first.
  limit: number;
}

// One message of a service's sampled lines, at every severity.
export interface ServiceLogPattern {
  pattern: string;
  // The newest line of the group as it was logged: for checks, never kept.
  sampleBody: string;
  count: number;
  severities: Array<string>;
}

export interface ServiceLogPatterns {
  // The lines the sample read.
  sampledLogCount: number;
  patterns: Array<ServiceLogPattern>;
}

export interface TraceLogCountsRequest {
  projectId: ObjectID;
  serviceId: ObjectID;
  startTime: Date;
  endTime: Date;
  traceIds: Array<string>;
}

export class LogAggregationService {
  private static readonly DEFAULT_FACET_LIMIT: number = 500;
  private static readonly TABLE_NAME: string = AnalyticsTableName.Log;
  private static readonly TOP_LEVEL_COLUMNS: Set<string> = new Set([
    "severityText",
    "primaryEntityId",
    "traceId",
    "spanId",
  ]);
  /*
   * Virtual facet keys that don't correspond to real ClickHouse columns —
   * they all read out of `primaryEntityId` filtered by `primaryEntityType`.
   * The discriminator was added so resource telemetry (host / docker host /
   * k8s cluster / proxmox / ...) could reuse the `primaryEntityId` slot
   * instead of synthesising phantom Service rows; these facets surface each
   * resource type independently. One entry per ResourceFacetCatalog
   * resource type, so every type the explorers offer is counted.
   */
  private static readonly RESOURCE_FACET_KEYS: Map<string, ServiceType> =
    getResourceFacetServiceTypeMap();
  private static readonly ATTRIBUTE_KEY_PATTERN: RegExp = /^[a-zA-Z0-9._:/-]+$/;
  private static readonly MAX_FACET_KEY_LENGTH: number = 256;
  /*
   * Read-side retention filter (mirrors
   * AnalyticsDatabaseService.getRetentionReadFilter): rows past their
   * retention stay on disk until the midnight after it (Log's TTL is
   * rounded up to the day, see RetentionTtl), so raw-table reads exclude
   * them explicitly.
   * Deliberately NOT applied to projection-shaped queries (the severity
   * histogram with nothing but severities to filter on): an aggregate
   * projection cannot evaluate a predicate on a column it does not store,
   * so adding it would silently force a full base-table scan.
   */
  private static readonly RETENTION_FILTER: string =
    " AND retentionDate >= now()";

  @CaptureSpan()
  public static async getHistogram(
    request: HistogramRequest,
  ): Promise<Array<HistogramBucket>> {
    const statement: Statement =
      LogAggregationService.buildHistogramStatement(request);

    const dbResult: Results = await LogDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    return rows.map((row: JSONObject): HistogramBucket => {
      return {
        time: String(row["bucket"] || ""),
        severity: String(row["severityText"] || "Unspecified"),
        count: Number(row["cnt"] || 0),
      };
    });
  }

  @CaptureSpan()
  public static async getFacetValues(
    request: FacetRequest,
  ): Promise<Array<FacetValue>> {
    const statement: Statement =
      LogAggregationService.buildFacetStatement(request);

    const dbResult: Results = await LogDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    return rows
      .map((row: JSONObject): FacetValue => {
        return {
          value: String(row["val"] || ""),
          count: Number(row["cnt"] || 0),
        };
      })
      .filter((facet: FacetValue): boolean => {
        return facet.value.length > 0;
      });
  }

  /*
   * Resource facets - Services and every resource type asked for - counted
   * by ONE read of the window (#12698), facet key -> its values. Each facet
   * answers what its own read answers (getFacetValues): the ids of its
   * rows, at most `limit` of them, the busiest first. The table is sorted
   * by time, so a type that logs all day lies in nearly every granule, and
   * each type's own read read the window again. How it groups, and what it
   * saves: ResourceFacetsRead.
   */
  @CaptureSpan()
  public static async getResourceFacetValues(
    request: ResourceFacetsRequest,
  ): Promise<Record<string, Array<FacetValue>>> {
    const plan: ResourceFacetsReadPlan = ResourceFacetsRead.plan({
      facetKeys: request.facetKeys,
      explorer: "Logs",
    });

    if (plan.codes.size === 0) {
      return {};
    }

    const statement: Statement = ResourceFacetsRead.buildStatement({
      plan,
      table: LogAggregationService.TABLE_NAME,
      projectId: request.projectId,
      startTime: request.startTime,
      endTime: request.endTime,
      limit: request.limit ?? LogAggregationService.DEFAULT_FACET_LIMIT,
      appendFilters: (filtered: Statement): void => {
        filtered.append(LogAggregationService.RETENTION_FILTER);
        LogAggregationService.appendCommonFilters(filtered, request);
      },
      // As each facet's own read (buildFacetStatement).
      settings: getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        boundScanMemory: true,
      }),
    });

    const dbResult: Results = await LogDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    return ResourceFacetsRead.toFacetValues(plan, response.data || []);
  }

  private static buildHistogramStatement(request: HistogramRequest): Statement {
    /*
     * Two-stage aggregation mirroring TraceAggregationService.getHistogram.
     * The inner query groups by toStartOfInterval(time, INTERVAL 1 MINUTE) —
     * the exact key expression of the proj_severity_histogram_v2 projection
     * (projectId, minute, primaryEntityId, severityText) — and filters the
     * window on that same expression rather than raw `time`. A raw `time`
     * predicate references a column the aggregate projection does not store,
     * so ClickHouse rejects the projection and full-scans (verified, on the
     * projection before it kept the service: 2.1M rows / ~46ms vs 978 rows /
     * ~7ms with this form). The outer query re-buckets the tiny minute-level
     * result to the requested size - a day bar from the reader's midnight
     * when the request names their zone, exact because every zone's offset is
     * a whole number of minutes (TelemetryHistogramBuckets). The start edge
     * rounds down to the minute,
     * which is consistent with the minute-bucketed output and only widens the
     * first bucket by the partial boundary minute when the range is not
     * minute-aligned.
     *
     * The end edge keeps every minute that STARTS before the window ends. It
     * used to keep the minute the end falls in as well, which for a
     * minute-aligned end - exactly what zooming into a bar produces, e.g.
     * 10:15 to 10:16 - drew a whole extra bar (10:16) of logs the list below
     * it does not show. The end is bound as DateTime64 so a sub-second end
     * (10:16:00.500) still keeps the minute it has started.
     *
     * A non-projection filter (primaryEntityId, entityKeys, traceId, spanId,
     * attributes) makes the inner query transparently fall back to a
     * base-table scan — same cost as before, still correct.
     */
    const statement: Statement = SQL`
      SELECT
        `;

    statement.append(
      TelemetryHistogramBuckets.buildBucketStatement({
        timestampExpression: "minute",
        bucketSizeInMinutes: request.bucketSizeInMinutes,
        timezone: request.timezone,
      }),
    );

    statement.append(SQL` AS bucket,
        severityText,
        sum(cnt_minute) AS cnt
      FROM (
        SELECT
          toStartOfInterval(time, INTERVAL 1 MINUTE) AS minute,
          severityText,
          count() AS cnt_minute
        FROM ${LogAggregationService.TABLE_NAME}
        WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: request.projectId,
        }}
          AND toStartOfInterval(time, INTERVAL 1 MINUTE) >= toStartOfInterval(${{
            type: TableColumnType.Date,
            value: request.startTime,
          }}, INTERVAL 1 MINUTE)
          AND toStartOfInterval(time, INTERVAL 1 MINUTE) < ${{
            type: TableColumnType.DateTime64,
            value: request.endTime,
          }}
    `);

    LogAggregationService.appendCommonFilters(statement, request);

    /*
     * Where it is free, the histogram leaves out rows past their retention
     * like every other read: a filter the projection does not store already
     * sends this query to the base table, and the retention filter only adds
     * a column to that scan. On the projection-only shape it would force the
     * scan, so there it is left out - and a window reaching back past the
     * retention can count, at its far edge, up to a day of rows the list no
     * longer shows (they are on disk until the midnight after their
     * retentionDate).
     */
    if (LogAggregationService.histogramScansBaseTable(request)) {
      statement.append(LogAggregationService.RETENTION_FILTER);
    }

    statement.append(
      " GROUP BY minute, severityText ) GROUP BY bucket, severityText ORDER BY bucket ASC",
    );

    /*
     * Defense in depth: cap histogram runtime below nginx's 60s
     * proxy_read_timeout, and say so when it is reached (see
     * INTERACTIVE_READ_TIME_LIMIT) rather than draw a chart that looks
     * complete. Explicitly enable projection use.
     */
    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        boundScanMemory: true,
        additionalSettings: { optimize_use_projections: 1 },
      }),
    );

    return statement;
  }

  /*
   * Whether a histogram request filters on anything proj_severity_histogram_v2
   * does not store (it keeps projectId, minute, primaryEntityId and
   * severityText) - that is, whether its query reads the base table anyway.
   * Service and severity filters (included or excluded) are answered directly
   * by the projection. Decided by what the filters render, not by which fields
   * are set: an empty attribute list or resource scope renders nothing and
   * leaves the projection in use.
   */
  private static histogramScansBaseTable(request: HistogramRequest): boolean {
    const filtersBeyondProjection: Statement = new Statement();

    LogAggregationService.appendCommonFilters(filtersBeyondProjection, {
      ...request,
      severityTexts: undefined,
      excludedSeverityTexts: undefined,
      serviceIds: undefined,
      excludedServiceIds: undefined,
    });

    return filtersBeyondProjection.query.trim().length > 0;
  }

  private static buildFacetStatement(request: FacetRequest): Statement {
    // Pre-rename alias from stale clients; the V3 column is primaryEntityId.
    if (request.facetKey === "serviceId") {
      request.facetKey = "primaryEntityId";
    }

    const limit: number =
      request.limit ?? LogAggregationService.DEFAULT_FACET_LIMIT;

    LogAggregationService.validateFacetKey(request.facetKey);

    const resourceServiceType: ServiceType | undefined =
      LogAggregationService.RESOURCE_FACET_KEYS.get(request.facetKey);
    const isResourceFacet: boolean = resourceServiceType !== undefined;
    const isTopLevelColumn: boolean =
      isResourceFacet ||
      LogAggregationService.isTopLevelColumn(request.facetKey);

    const statement: Statement = new Statement();

    if (isResourceFacet) {
      /*
       * Virtual facet — group primaryEntityId values whose row carries the
       * matching ServiceType discriminator (Host / DockerHost /
       * KubernetesCluster / ... — see ResourceFacetCatalog).
       */
      statement.append(
        SQL`SELECT toString(primaryEntityId) AS val, count() AS cnt FROM ${LogAggregationService.TABLE_NAME}`,
      );
    } else if (isTopLevelColumn) {
      statement.append(
        SQL`SELECT toString(${request.facetKey}) AS val, count() AS cnt FROM ${LogAggregationService.TABLE_NAME}`,
      );
    } else {
      // attributes is Map(String, String) — subscript access, not JSON functions.
      statement.append(
        SQL`SELECT attributes[${{
          type: TableColumnType.Text,
          value: request.facetKey,
        }}] AS val, count() AS cnt FROM ${LogAggregationService.TABLE_NAME}`,
      );
    }

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }} AND time >= ${{
        type: TableColumnType.Date,
        value: request.startTime,
      }} AND time <= ${{
        type: TableColumnType.Date,
        value: request.endTime,
      }}`,
    );

    if (isResourceFacet) {
      // Written so idx_service_type skips the granules of other types (#12641).
      statement.append(" AND ");
      statement.append(primaryEntityTypeIs(resourceServiceType!));
    } else if (request.facetKey === "primaryEntityId") {
      /*
       * Constrain the canonical Services facet to rows that actually
       * belong to a Service. NULL / empty primaryEntityType covers legacy
       * rows ingested before the discriminator existed.
       */
      statement.append(" AND ");
      statement.append(primaryEntityTypeIsService());
    } else if (!isTopLevelColumn) {
      // Its key's granules by the index alone, then its rows (#12510).
      statement.append(" AND ");
      statement.append(rowsWithAttribute(request.facetKey));
    }

    statement.append(LogAggregationService.RETENTION_FILTER);

    LogAggregationService.appendCommonFilters(statement, request);

    statement.append(
      SQL` GROUP BY val ORDER BY cnt DESC LIMIT ${{
        type: TableColumnType.Number,
        value: limit,
      }}`,
    );

    /*
     * Defense in depth: cap individual facet query runtime below nginx's
     * 60s proxy_read_timeout so a slow facet never starves the endpoint. A
     * facet stopped at the limit is reported as such (see
     * INTERACTIVE_READ_TIME_LIMIT and the facets endpoint's timedOutFacets).
     */
    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  private static readonly DEFAULT_ANALYTICS_LIMIT: number = 10;
  private static readonly MAX_GROUP_BY_DIMENSIONS: number = 2;
  private static readonly MAX_TIMESERIES_ROWS: number = 50000;

  @CaptureSpan()
  public static async getAnalyticsTimeseries(
    request: AnalyticsRequest,
  ): Promise<Array<AnalyticsTimeseriesRow>> {
    const statement: Statement =
      LogAggregationService.buildAnalyticsTimeseriesStatement(request);

    const dbResult: Results = await LogDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];
    const groupByKeys: Array<string> = request.groupBy || [];

    return rows.map((row: JSONObject): AnalyticsTimeseriesRow => {
      const groupValues: Record<string, string> = {};

      for (const [index, key] of groupByKeys.entries()) {
        const alias: string = LogAggregationService.groupByAlias(key, index);
        groupValues[key] = String(row[alias] || "");
      }

      return {
        time: String(row["bucket"] || ""),
        count: Number(row["cnt"] || 0),
        groupValues,
      };
    });
  }

  @CaptureSpan()
  public static async getAnalyticsTopList(
    request: AnalyticsRequest,
  ): Promise<Array<AnalyticsTopItem>> {
    if (!request.groupBy || request.groupBy.length === 0) {
      throw new BadDataException(
        "groupBy with at least one dimension is required for top list",
      );
    }

    const statement: Statement =
      LogAggregationService.buildAnalyticsTopListStatement(request);

    const dbResult: Results = await LogDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    return rows
      .map((row: JSONObject): AnalyticsTopItem => {
        return {
          value: String(row["val"] || ""),
          count: Number(row["cnt"] || 0),
        };
      })
      .filter((item: AnalyticsTopItem): boolean => {
        return item.value.length > 0;
      });
  }

  @CaptureSpan()
  public static async getAnalyticsTable(
    request: AnalyticsRequest,
  ): Promise<Array<AnalyticsTableRow>> {
    if (!request.groupBy || request.groupBy.length === 0) {
      throw new BadDataException(
        "groupBy with at least one dimension is required for table",
      );
    }

    const statement: Statement =
      LogAggregationService.buildAnalyticsTableStatement(request);

    const dbResult: Results = await LogDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];
    const groupByKeys: Array<string> = request.groupBy;

    return rows.map((row: JSONObject): AnalyticsTableRow => {
      const groupValues: Record<string, string> = {};

      for (const [index, key] of groupByKeys.entries()) {
        const alias: string = LogAggregationService.groupByAlias(key, index);
        groupValues[key] = String(row[alias] || "");
      }

      return {
        groupValues,
        count: Number(row["cnt"] || 0),
      };
    });
  }

  /*
   * The alias a dimension is selected and grouped under, a column's as an
   * attribute's: never the name of a log's column, which a filter beside it
   * (traceIds reads traceId) would read in its place, and never one alias
   * for two keys that read alike (http.route, http_route) -
   * getAnalyticsDimensionAlias (#12543).
   */
  private static groupByAlias(key: string, index: number): string {
    return bareIdentifier(getAnalyticsDimensionAlias(key, index));
  }

  private static appendGroupBySelect(
    statement: Statement,
    groupByKeys: Array<string>,
  ): void {
    for (const [index, key] of groupByKeys.entries()) {
      LogAggregationService.validateFacetKey(key);

      const alias: string = LogAggregationService.groupByAlias(key, index);

      if (LogAggregationService.isTopLevelColumn(key)) {
        statement.append(`, toString(${key}) AS ${alias}`);
      } else {
        /*
         * The key is bound; the alias, letters, digits and _ alone
         * (getAnalyticsDimensionAlias, checked by bareIdentifier), is
         * written as it is, as the other dimensions' are. Bound as an
         * Identifier parameter it was a syntax error on ClickHouse 24.8
         * (#12724).
         */
        statement.append(
          SQL`, attributes[${{
            type: TableColumnType.Text,
            value: key,
          }}]`,
        );
        statement.append(` AS ${alias}`);
      }
    }
  }

  private static appendGroupByClause(
    statement: Statement,
    groupByKeys: Array<string>,
  ): void {
    for (const [index, key] of groupByKeys.entries()) {
      statement.append(`, ${LogAggregationService.groupByAlias(key, index)}`);
    }
  }

  /*
   * What a row measures: its rows, the distinct values of one field, or an
   * aggregate of one numeric attribute. A top-level column is one of
   * TOP_LEVEL_COLUMNS, named as it is; an attribute key is bound as a query
   * parameter, as every other attribute read in this service binds it, so
   * no character of it is ever read as SQL (validateFacetKey limits the key
   * as well).
   */
  private static getAggregationExpression(
    request: AnalyticsRequest,
  ): Statement {
    if (request.aggregation === "unique" && request.aggregationField) {
      LogAggregationService.validateFacetKey(request.aggregationField);

      if (LogAggregationService.isTopLevelColumn(request.aggregationField)) {
        return new Statement().append(`uniq(${request.aggregationField})`);
      }

      /*
       * The values of the logs that carry the attribute. A log without it
       * reads '' from the map, and was counted as one more value: three
       * logs, two users and a log with no user.id made three unique users.
       * Uses `uniqIf` (HyperLogLog++ / exact up to ~65K) instead of
       * `uniqExactIf` so high-cardinality fields cannot blow scan memory.
       */
      return SQL`uniqIf(attributes[${{
        type: TableColumnType.Text,
        value: request.aggregationField,
      }}], mapContains(attributes, ${{
        type: TableColumnType.Text,
        value: request.aggregationField,
      }}))`;
    }

    /*
     * The sum, average, minimum, maximum or a percentile of an attribute
     * read as a number, over the logs whose value is a finite number
     * (appendAggregationFilter leaves the others out): what counts as a
     * number is LogNumericAttributeSql's, which a log recording rule reads
     * too.
     */
    const numeric: { aggregationType: AggregationType; field: string } | null =
      LogAggregationService.getNumericAggregation(request);

    if (numeric) {
      return LogNumericAttributeSql.buildAggregateExpression(
        numeric.aggregationType,
        numeric.field,
      );
    }

    return new Statement().append("count()");
  }

  /*
   * The rows an aggregation reads: an aggregate of a number reads only the
   * logs whose attribute is a finite number. A log without it, or with
   * "n/a", "12ms" or "nan" in it, is left out - never read as 0, never
   * failing the chart. A group or a time bucket with no such log has no
   * value, rather than a 0 nobody measured.
   */
  private static appendAggregationFilter(
    statement: Statement,
    request: AnalyticsRequest,
  ): void {
    const numeric: { aggregationType: AggregationType; field: string } | null =
      LogAggregationService.getNumericAggregation(request);

    if (numeric) {
      LogNumericAttributeSql.appendIsNumberFilter(statement, numeric.field);
    }
  }

  /*
   * The aggregate a request's numeric aggregation computes and the
   * attribute it reads, or null for a count and a unique count. Refused
   * without a field, and for one of a log's own fields - its severity,
   * service, trace and span hold no number.
   */
  private static getNumericAggregation(
    request: AnalyticsRequest,
  ): { aggregationType: AggregationType; field: string } | null {
    const aggregationType: AggregationType | null =
      getLogAnalyticsNumericAggregationType(request.aggregation);

    if (!aggregationType) {
      return null;
    }

    const field: unknown = request.aggregationField;

    if (field === undefined || field === null || field === "") {
      throw new BadDataException(
        "A sum, an average, a minimum, a maximum or a percentile reads a numeric log attribute. Set aggregationField to its key, such as duration_ms.",
      );
    }

    LogAggregationService.validateFacetKey(field);

    if (
      LogAggregationService.isTopLevelColumn(field) ||
      LogAggregationService.RESOURCE_FACET_KEYS.has(field)
    ) {
      throw new BadDataException(
        "A sum, an average, a minimum, a maximum or a percentile reads a numeric log attribute, such as duration_ms. A log's severity, service, trace and span hold no number.",
      );
    }

    return { aggregationType, field };
  }

  private static validateGroupBy(groupBy: Array<string> | undefined): void {
    if (!groupBy) {
      return;
    }

    if (groupBy.length > LogAggregationService.MAX_GROUP_BY_DIMENSIONS) {
      throw new BadDataException(
        `groupBy supports at most ${LogAggregationService.MAX_GROUP_BY_DIMENSIONS} dimensions`,
      );
    }

    for (const key of groupBy) {
      LogAggregationService.validateFacetKey(key);
    }
  }

  private static buildAnalyticsTimeseriesStatement(
    request: AnalyticsRequest,
  ): Statement {
    LogAggregationService.validateGroupBy(request.groupBy);

    const aggExpr: Statement =
      LogAggregationService.getAggregationExpression(request);

    // A day from the reader's midnight, when the request names their zone.
    const statement: Statement = SQL`
      SELECT
        `
      .append(
        TelemetryHistogramBuckets.buildBucketStatement({
          timestampExpression: "time",
          bucketSizeInMinutes: request.bucketSizeInMinutes,
          timezone: request.timezone,
        }),
      )
      .append(" AS bucket");

    statement.append(", ").append(aggExpr).append(" AS cnt");

    if (request.groupBy && request.groupBy.length > 0) {
      LogAggregationService.appendGroupBySelect(statement, request.groupBy);
    }

    statement.append(
      SQL`
      FROM ${LogAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND time >= ${{
          type: TableColumnType.Date,
          value: request.startTime,
        }}
        AND time <= ${{
          type: TableColumnType.Date,
          value: request.endTime,
        }}`,
    );

    statement.append(LogAggregationService.RETENTION_FILTER);

    LogAggregationService.appendCommonFilters(statement, request);

    LogAggregationService.appendAggregationFilter(statement, request);

    statement.append(" GROUP BY bucket");

    if (request.groupBy && request.groupBy.length > 0) {
      LogAggregationService.appendGroupByClause(statement, request.groupBy);
    }

    statement.append(
      ` ORDER BY bucket ASC LIMIT ${LogAggregationService.MAX_TIMESERIES_ROWS}`,
    );

    /*
     * Defense in depth: cap runtime below the client's 58s request_timeout
     * (matches the histogram / facet paths above; see
     * INTERACTIVE_READ_TIME_LIMIT).
     */
    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  private static buildAnalyticsTopListStatement(
    request: AnalyticsRequest,
  ): Statement {
    const groupByKey: string = request.groupBy![0]!;
    LogAggregationService.validateFacetKey(groupByKey);

    const limit: number =
      request.limit ?? LogAggregationService.DEFAULT_ANALYTICS_LIMIT;
    const aggExpr: Statement =
      LogAggregationService.getAggregationExpression(request);

    const isTopLevel: boolean =
      LogAggregationService.isTopLevelColumn(groupByKey);

    const statement: Statement = new Statement();

    if (isTopLevel) {
      statement.append(`SELECT toString(${groupByKey}) AS val, `);
    } else {
      statement.append(`SELECT attributes[`);
      statement.append(
        SQL`${{
          type: TableColumnType.Text,
          value: groupByKey,
        }}`,
      );
      statement.append(`] AS val, `);
    }

    statement
      .append(aggExpr)
      .append(` AS cnt FROM ${LogAggregationService.TABLE_NAME}`);

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }} AND time >= ${{
        type: TableColumnType.Date,
        value: request.startTime,
      }} AND time <= ${{
        type: TableColumnType.Date,
        value: request.endTime,
      }}`,
    );

    if (!isTopLevel) {
      // Its key's granules by the index alone, then its rows (#12510).
      statement.append(" AND ");
      statement.append(rowsWithAttribute(groupByKey));
    }

    statement.append(LogAggregationService.RETENTION_FILTER);

    LogAggregationService.appendCommonFilters(statement, request);

    LogAggregationService.appendAggregationFilter(statement, request);

    statement.append(
      SQL` GROUP BY val ORDER BY cnt DESC LIMIT ${{
        type: TableColumnType.Number,
        value: limit,
      }}`,
    );

    /*
     * Cap runtime below the client's 58s request_timeout (matches the
     * histogram / facet paths; see INTERACTIVE_READ_TIME_LIMIT).
     */
    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  private static buildAnalyticsTableStatement(
    request: AnalyticsRequest,
  ): Statement {
    LogAggregationService.validateGroupBy(request.groupBy);

    const groupByKeys: Array<string> = request.groupBy!;
    const limit: number =
      request.limit ?? LogAggregationService.DEFAULT_ANALYTICS_LIMIT;
    const aggExpr: Statement =
      LogAggregationService.getAggregationExpression(request);

    const statement: Statement = new Statement();
    statement.append("SELECT ").append(aggExpr).append(" AS cnt");

    LogAggregationService.appendGroupBySelect(statement, groupByKeys);

    statement.append(
      SQL`
      FROM ${LogAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND time >= ${{
          type: TableColumnType.Date,
          value: request.startTime,
        }}
        AND time <= ${{
          type: TableColumnType.Date,
          value: request.endTime,
        }}`,
    );

    statement.append(LogAggregationService.RETENTION_FILTER);

    LogAggregationService.appendCommonFilters(statement, request);

    LogAggregationService.appendAggregationFilter(statement, request);

    // Build GROUP BY from aliases
    const aliases: Array<string> = groupByKeys.map(
      (key: string, index: number): string => {
        return LogAggregationService.groupByAlias(key, index);
      },
    );

    statement.append(` GROUP BY ${aliases.join(", ")}`);

    statement.append(
      SQL` ORDER BY cnt DESC LIMIT ${{
        type: TableColumnType.Number,
        value: limit,
      }}`,
    );

    /*
     * Cap runtime below the client's 58s request_timeout (matches the
     * histogram / facet paths; see INTERACTIVE_READ_TIME_LIMIT).
     */
    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  private static appendCommonFilters(
    statement: Statement,
    request: Pick<
      HistogramRequest,
      | "serviceIds"
      | "excludedServiceIds"
      | "entityKeys"
      | "resourceScopes"
      | "severityTexts"
      | "excludedSeverityTexts"
      | "bodySearchText"
      | "traceIds"
      | "spanIds"
      | "sessionIds"
      | "attributes"
      | "hashedAddresses"
    >,
  ): void {
    TelemetryReadScopeUtil.appendServiceFilter(statement, request);

    if (request.entityKeys && request.entityKeys.length > 0) {
      statement.append(
        SQL` AND hasAny(entityKeys, ${{
          type: TableColumnType.ArrayText,
          value: request.entityKeys,
        }})`,
      );
    }

    appendResourceScopeFilters(statement, request.resourceScopes);

    if (request.severityTexts && request.severityTexts.length > 0) {
      statement.append(
        SQL` AND severityText IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.severityTexts),
        }})`,
      );
    }

    /*
     * A severity the reader left out. Beside the kept ones it changes
     * nothing (a row has one severity), so it is applied on its own terms:
     * the list compiles the very same `NOT IN`.
     */
    if (
      request.excludedSeverityTexts &&
      request.excludedSeverityTexts.length > 0
    ) {
      statement.append(
        SQL` AND severityText NOT IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.excludedSeverityTexts),
        }})`,
      );
    }

    if (request.traceIds && request.traceIds.length > 0) {
      statement.append(
        SQL` AND traceId IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.traceIds),
        }})`,
      );
    }

    if (request.spanIds && request.spanIds.length > 0) {
      statement.append(
        SQL` AND spanId IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.spanIds),
        }})`,
      );
    }

    if (request.sessionIds && request.sessionIds.length > 0) {
      statement.append(
        SQL` AND sessionId IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.sessionIds),
        }})`,
      );
    }

    if (request.bodySearchText && request.bodySearchText.trim().length > 0) {
      /*
       * Escaped so a body containing `%` or `_` matches literally. The list
       * query escapes centrally (Statement.serializseValue); without the same
       * treatment here a "100% CPU" filter counted every log line in the
       * chart while the table below it showed only the matching ones.
       */
      statement.append(" AND ").append(
        HashedAddressSearch.containsCondition({
          column: "body",
          text: request.bodySearchText.trim(),
          tokens: request.hashedAddresses,
        }),
      );
    }

    /*
     * Attribute filters: a value, a list ("is any of"), a blank ("is empty")
     * or an operator (`contains`, `matches`, `>`, ...) in the `{_type,
     * value}` shape every QueryOperator's toJSON() produces. Keys match
     * case-insensitively - keys in the data come from many sources (OTEL
     * conventions are dot.lowercase, app code often uses camelCase like
     * `requestId`) - and an exact value is looked up in the attribute value
     * index first, so a search for a rare value skips the granules that do
     * not hold it (#4706). The compilation lives in AttributeFilterStatement
     * so the trace and metric charts answer identically; each key is
     * validated before it reaches SQL.
     */
    appendAttributeFilters({
      statement: statement,
      attributes: HashedAddressSearch.bindSerializedAttributes(
        request.attributes,
        request.hashedAddresses,
      ),
      validateKey: (attributeKey: string): void => {
        LogAggregationService.validateFacetKey(attributeKey);
      },
    });
  }

  /*
   * The newest logs that match, up to 10,000, for a file. Every filter the
   * histogram and the facets take narrows it the same way — an attribute
   * filter, an entity key and a resource picked in the facets included — so
   * an export holds the rows the search shows and no others.
   */
  /*
   * Progressive half-window widths (in minutes) used by getLogContext:
   * ±15 minutes -> ±2 hours -> ±24 hours. Each step searches only the new
   * disjoint band and stops as soon as `count` surrounding rows have been
   * found, preventing unbounded scans across all historical partitions.
   */
  public static readonly LOG_CONTEXT_WINDOW_MINUTES: ReadonlyArray<number> = [
    15, 120, 1440,
  ];

  public static buildExportLogsStatement(
    request: ExportLogsRequest,
  ): Statement {
    const maxLimit: number = Math.min(request.limit || 10000, 10000);

    const statement: Statement = SQL`
      SELECT
        time,
        primaryEntityId,
        severityText,
        severityNumber,
        body,
        traceId,
        spanId,
        attributes
      FROM ${LogAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND time >= ${{
          type: TableColumnType.Date,
          value: request.startTime,
        }}
        AND time <= ${{
          type: TableColumnType.Date,
          value: request.endTime,
        }}
    `;

    statement.append(LogAggregationService.RETENTION_FILTER);

    LogAggregationService.appendCommonFilters(statement, request);

    statement.append(
      SQL` ORDER BY time DESC LIMIT ${{
        type: TableColumnType.Number,
        value: maxLimit,
      }}`,
    );

    /*
     * Cap runtime below the client's 58s request_timeout rather than hold a
     * pool connection on a large export. An export stopped at the limit
     * fails with a QueryTimeoutException: a file missing rows it says
     * nothing about is worse than no file (see INTERACTIVE_READ_TIME_LIMIT).
     * Deliberately NOT boundScanMemory: ORDER BY time DESC LIMIT n aligns
     * with the sorting key prefix so ClickHouse exits early. For the same
     * reason, no row cap: ClickHouse checks one against every row of the
     * window, and refused the export of a window holding more than the
     * tier's 1 billion rows however few it reads (#12263, stopsAtLimit).
     */
    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "export",
        stopsAtLimit: true,
      }),
    );

    return statement;
  }

  @CaptureSpan()
  public static async getExportLogs(
    request: ExportLogsRequest,
  ): Promise<Array<JSONObject>> {
    const statement: Statement =
      LogAggregationService.buildExportLogsStatement(request);

    const dbResult: Results = await LogDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    return response.data || [];
  }

  /*
   * Streams export rows directly from ClickHouse one row at a time via
   * JSONCompactEachRowWithNames instead of buffering up to 10,000 full log
   * rows in Node heap (issue #11742).
   */
  @CaptureSpan()
  public static async streamExportLogs(
    request: ExportLogsRequest,
    onRow: (row: JSONObject) => void,
  ): Promise<ClickhouseRowsRead> {
    const statement: Statement =
      LogAggregationService.buildExportLogsStatement(request);

    return await LogDatabaseService.readRowsAsTheyArrive({
      statement,
      onRow,
    });
  }

  private static buildLogContextSideStatement(data: {
    request: LogContextRequest;
    direction: "before" | "after";
    lowerBound: Date;
    upperBound: Date;
    lowerInclusive: boolean;
    upperInclusive: boolean;
    limit: number;
  }): Statement {
    const lowerOp: string = data.lowerInclusive ? ">=" : ">";
    const upperOp: string = data.upperInclusive ? "<=" : "<";
    const orderDirection: string = data.direction === "before" ? "DESC" : "ASC";

    const statement: Statement = SQL`
      SELECT
        _id,
        time,
        timeUnixNano,
        primaryEntityId,
        severityText,
        severityNumber,
        body,
        traceId,
        spanId,
        attributes
      FROM ${LogAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.request.projectId,
      }}
        AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: data.request.primaryEntityId,
        }}`;

    statement.append(` AND time ${lowerOp} `);
    statement.append(
      SQL`${{
        type: TableColumnType.DateTime64,
        value: data.lowerBound,
      }}`,
    );
    statement.append(` AND time ${upperOp} `);
    statement.append(
      SQL`${{
        type: TableColumnType.DateTime64,
        value: data.upperBound,
      }}`,
    );

    statement.append(
      SQL`
        AND _id != ${{
          type: TableColumnType.Text,
          value: data.request.logId,
        }}
        AND retentionDate >= now()
    `,
    );

    /*
     * Session scoping keeps "surrounding" logs within the same RUM
     * session instead of interleaving every session the service handled
     * at that instant.
     */
    if (data.request.sessionIds && data.request.sessionIds.length > 0) {
      statement.append(
        SQL` AND sessionId IN (${{
          type: TableColumnType.Text,
          value: new Includes(data.request.sessionIds),
        }})`,
      );
    }

    /*
     * Order strictly on `time` (the sort-key prefix `(projectId, time,
     * primaryEntityId)`, DateTime64(9) nanosecond precision) with
     * `optimize_read_in_order = 1` so ClickHouse exits immediately once
     * `LIMIT` rows are read instead of sorting off-key `timeUnixNano`.
     */
    statement.append(` ORDER BY time ${orderDirection} LIMIT `);
    statement.append(
      SQL`${{
        type: TableColumnType.Number,
        value: data.limit,
      }}`,
    );

    /*
     * No row cap (#12263, stopsAtLimit): ClickHouse checks one against
     * every row of the band the read opens, the whole project's logs in it
     * (primaryEntityId is the third key column), and refused the 24-hour
     * band of a busy project however few lines it reads.
     */
    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
        stopsAtLimit: true,
        additionalSettings: {
          optimize_read_in_order: 1,
        },
      }),
    );

    return statement;
  }

  private static async fetchLogContextSide(data: {
    request: LogContextRequest;
    direction: "before" | "after";
    count: number;
  }): Promise<Array<JSONObject>> {
    const collected: Array<JSONObject> = [];
    let previousMinutes: number = 0;

    for (const windowMinutes of LogAggregationService.LOG_CONTEXT_WINDOW_MINUTES) {
      const remaining: number = data.count - collected.length;
      if (remaining <= 0) {
        break;
      }

      const isBefore: boolean = data.direction === "before";
      const lowerBound: Date = isBefore
        ? OneUptimeDate.addRemoveMinutes(data.request.time, -windowMinutes)
        : OneUptimeDate.addRemoveMinutes(data.request.time, previousMinutes);
      const upperBound: Date = isBefore
        ? OneUptimeDate.addRemoveMinutes(data.request.time, -previousMinutes)
        : OneUptimeDate.addRemoveMinutes(data.request.time, windowMinutes);

      const statement: Statement =
        LogAggregationService.buildLogContextSideStatement({
          request: data.request,
          direction: data.direction,
          lowerBound,
          upperBound,
          lowerInclusive: isBefore || previousMinutes === 0,
          upperInclusive: !isBefore || previousMinutes === 0,
          limit: remaining,
        });

      const result: Results = await LogDatabaseService.executeQuery(statement);
      const response: DbJSONResponse = await result.json<{
        data?: Array<JSONObject>;
      }>();

      const rows: Array<JSONObject> = response.data || [];
      if (rows.length > 0) {
        collected.push(...rows);
      }

      previousMinutes = windowMinutes;

      if (collected.length >= data.count) {
        break;
      }
    }

    return collected.slice(0, data.count);
  }

  @CaptureSpan()
  public static async getLogContext(
    request: LogContextRequest,
  ): Promise<{ before: Array<JSONObject>; after: Array<JSONObject> }> {
    const count: number = Math.max(1, Math.min(request.count || 5, 20));

    const [beforeDescRows, afterRows]: [Array<JSONObject>, Array<JSONObject>] =
      await Promise.all([
        LogAggregationService.fetchLogContextSide({
          request,
          direction: "before",
          count,
        }),
        LogAggregationService.fetchLogContextSide({
          request,
          direction: "after",
          count,
        }),
      ]);

    return {
      before: beforeDescRows.reverse(),
      after: afterRows,
    };
  }

  @CaptureSpan()
  public static async getDropFilterEstimate(request: {
    projectId: ObjectID;
    startTime: Date;
    endTime: Date;
    filterQuery: string;
    serviceIds?: Array<ObjectID> | undefined;
    // Resources whose rows are left out whatever else matches.
    excludedServiceIds?: Array<ObjectID> | undefined;
    severityTexts?: Array<string> | undefined;
    bodySearchText?: string | undefined;
  }): Promise<{
    totalLogs: number;
    matchingLogs: number;
    estimatedReductionPercent: number;
  }> {
    // Get total count
    const totalStatement: Statement = SQL`
      SELECT count() AS cnt
      FROM ${LogAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND time >= ${{
          type: TableColumnType.Date,
          value: request.startTime,
        }}
        AND time <= ${{
          type: TableColumnType.Date,
          value: request.endTime,
        }}
    `;

    totalStatement.append(LogAggregationService.RETENTION_FILTER);

    LogAggregationService.appendCommonFilters(totalStatement, request);

    /*
     * Cap the count scan below the client's 58s request_timeout. 'break'
     * was meant to give a lower-bound count here, but ClickHouse answers a
     * count it breaks off with an empty body, so a window too wide to count
     * fails with a QueryTimeoutException (see INTERACTIVE_READ_TIME_LIMIT).
     */
    totalStatement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
      }),
    );

    /*
     * The logs the filter's query matches, read as ingest reads it
     * (TelemetryFilterQuerySql, #10436). It was searched for as text in the
     * body, so "severityText = 'Debug'" counted the logs whose body held
     * those words. A query ingest cannot read matches nothing there, and so
     * nothing here.
     */
    const matchStatement: Statement = SQL`
      SELECT count() AS cnt
      FROM ${LogAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND time >= ${{
          type: TableColumnType.Date,
          value: request.startTime,
        }}
        AND time <= ${{
          type: TableColumnType.Date,
          value: request.endTime,
        }}
    `;

    matchStatement.append(LogAggregationService.RETENTION_FILTER);

    LogAggregationService.appendCommonFilters(matchStatement, request);

    const filter: ReadTelemetryFilterQuery = readTelemetryFilterQuery(
      request.filterQuery,
    );

    if (filter.kind === "expr") {
      matchStatement.append(" AND ");
      matchStatement.append(
        buildTelemetryFilterCondition({ signal: "log", expr: filter.expr }),
      );
    } else {
      matchStatement.append(" AND 0");
    }

    // Same cap, and the same stop, as the total above.
    matchStatement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
      }),
    );

    const [totalResult, matchResult] = await Promise.all([
      LogDatabaseService.executeQuery(totalStatement),
      LogDatabaseService.executeQuery(matchStatement),
    ]);

    const totalResponse: DbJSONResponse = await totalResult.json<{
      data?: Array<JSONObject>;
    }>();
    const matchResponse: DbJSONResponse = await matchResult.json<{
      data?: Array<JSONObject>;
    }>();

    const totalData: Array<JSONObject> = totalResponse.data || [];
    const matchData: Array<JSONObject> = matchResponse.data || [];

    const totalLogs: number = Number(totalData[0]?.["cnt"] || 0);
    const matchingLogs: number = Number(matchData[0]?.["cnt"] || 0);
    const estimatedReductionPercent: number =
      totalLogs > 0 ? Math.round((matchingLogs / totalLogs) * 100) : 0;

    return { totalLogs, matchingLogs, estimatedReductionPercent };
  }

  // --- Error pattern insights ---

  private static readonly DEFAULT_ERROR_PATTERN_LIMIT: number = 10;
  private static readonly MAX_ERROR_PATTERN_LIMIT: number = 50;
  private static readonly ERROR_PATTERN_SAMPLE_ARRAY_LIMIT: number = 5;
  /* Every severity a pattern can carry fits comfortably in eight slots. */
  private static readonly ERROR_PATTERN_SEVERITY_ARRAY_LIMIT: number = 8;
  /*
   * Cheap pre-filter for bodies that carry no message: they normalize to the
   * empty pattern, which would otherwise become a meaningless "" group.
   *
   * Deliberately only a pre-filter, not the guarantee. ClickHouse's trimBoth
   * strips SPACES only, so a body of tabs or newlines survives this predicate
   * and still normalizes to "" once the whitespace rule collapses it. The
   * grouped reads therefore also carry `HAVING pattern != ''`; this stays
   * because skipping those rows before aggregation is strictly cheaper than
   * grouping them and throwing the group away.
   */
  private static readonly NON_EMPTY_BODY_FILTER: string =
    " AND notEmpty(trimBoth(ifNull(body, '')))";

  /*
   * The actual guarantee that no empty-pattern group is returned. Applied to
   * every read that GROUPs BY the pattern; the row-returning reads instead
   * scope to one caller-supplied pattern, which is never "".
   */
  private static readonly NON_EMPTY_PATTERN_HAVING: string =
    " HAVING pattern != ''";

  /**
   * The distinct error messages in the window, most frequent first.
   *
   * This is the "Top Errors" list: one row per pattern with its occurrence
   * count, when it started and last happened, how many resources it spans,
   * and enough sample material (a real body, some trace ids) for the UI to
   * render the row without a second round trip.
   */
  @CaptureSpan()
  public static async getTopErrorPatterns(
    request: TopErrorPatternsRequest,
  ): Promise<Array<TopErrorPattern>> {
    const statement: Statement =
      LogAggregationService.buildTopErrorPatternsStatement(request);

    const rows: Array<JSONObject> =
      await LogAggregationService.runQuery(statement);

    return rows
      .map((row: JSONObject): TopErrorPattern => {
        return {
          pattern: String(row["pattern"] || ""),
          sampleBody: String(row["sampleBody"] || ""),
          count: Number(row["cnt"] || 0),
          firstSeenAt: String(row["firstSeen"] || ""),
          lastSeenAt: String(row["lastSeen"] || ""),
          resourceCount: Number(row["resourceCount"] || 0),
          resourceIds: LogAggregationService.toStringArray(row["resourceIds"]),
          severities: LogAggregationService.toStringArray(row["severities"]),
          traceCount: Number(row["traceCount"] || 0),
          sampleTraceIds: LogAggregationService.toStringArray(
            row["sampleTraceIds"],
          ),
        };
      })
      .filter((item: TopErrorPattern): boolean => {
        return item.pattern.length > 0;
      });
  }

  /**
   * What one pattern's occurrences say, from ONE pass over the window
   * (#12267): when it happened, bucketed over the window - the "is this a
   * steady drip or a spike at 14:05" question; the attribute key/value pairs
   * its occurrences carry, most common first - how the page answers "which
   * host is this?" without the user having to open a log line; which
   * services / hosts / clusters it is happening on; and the traces that
   * carry it - the jump from "this error happened" to the request it
   * happened inside.
   *
   * These were four reads of the same window, each normalizing every error
   * body in it. Now the window is read once, only the bodies holding the
   * pattern's words are normalized (buildLogErrorPatternPrefilter), and each
   * occurrence counts once in each panel it belongs to.
   */
  @CaptureSpan()
  public static async getErrorPatternOccurrences(
    request: ErrorPatternTimelineRequest,
  ): Promise<ErrorPatternOccurrences> {
    const statement: Statement =
      LogAggregationService.buildErrorPatternOccurrencesStatement(request);

    const rows: Array<JSONObject> =
      await LogAggregationService.runQuery(statement);

    return LogAggregationService.toErrorPatternOccurrences(rows);
  }

  /*
   * Everything the Logs Insights page shows of ONE error pattern: its
   * occurrences (getErrorPatternOccurrences), the patterns that fired
   * alongside it and its newest lines - three reads, run at once. Each read
   * answers its sections empty on its own failure: a section is
   * supplementary information, and one slow or unlucky read should cost the
   * user that section, not the whole page. The reads that failed are named
   * in failedReads.
   */
  @CaptureSpan()
  public static async getErrorPatternDetail(
    request: ErrorPatternTimelineRequest,
  ): Promise<ErrorPatternDetail> {
    const failedReads: Array<string> = [];

    const orEmpty: <T>(
      name: string,
      read: Promise<T>,
      empty: T,
    ) => Promise<T> = async <T>(
      name: string,
      read: Promise<T>,
      empty: T,
    ): Promise<T> => {
      try {
        return await read;
      } catch {
        failedReads.push(name);
        return empty;
      }
    };

    const [occurrences, coOccurringPatterns, samples] = await Promise.all([
      orEmpty<ErrorPatternOccurrences>(
        "occurrences",
        LogAggregationService.getErrorPatternOccurrences(request),
        { timeline: [], attributes: [], resources: [], traces: [] },
      ),
      orEmpty<Array<ErrorPatternCoOccurrence>>(
        "coOccurringPatterns",
        LogAggregationService.getErrorPatternCoOccurrences(request),
        [],
      ),
      orEmpty<Array<ErrorPatternSample>>(
        "samples",
        LogAggregationService.getErrorPatternSamples(request),
        [],
      ),
    ]);

    return {
      ...occurrences,
      coOccurringPatterns,
      samples,
      failedReads,
    };
  }

  /*
   * The rows of the occurrences read, by the panel each belongs to: every
   * bucket in time order, and in the others the most occurrences first.
   */
  public static toErrorPatternOccurrences(
    rows: Array<JSONObject>,
  ): ErrorPatternOccurrences {
    const occurrences: ErrorPatternOccurrences = {
      timeline: [],
      attributes: [],
      resources: [],
      traces: [],
    };

    const byRank: Array<JSONObject> = [...rows].sort(
      (a: JSONObject, b: JSONObject): number => {
        return Number(a["entryRank"] || 0) - Number(b["entryRank"] || 0);
      },
    );

    for (const row of byRank) {
      const key: string = String(row["entryKey"] ?? "");
      const count: number = Number(row["cnt"] || 0);

      switch (row["entryKind"]) {
        case ErrorPatternEntryKind.Bucket:
          occurrences.timeline.push({ time: key, count });
          break;
        case ErrorPatternEntryKind.Attribute:
          if (key.length > 0) {
            occurrences.attributes.push({
              key,
              value: String(row["entryValue"] ?? ""),
              count,
            });
          }
          break;
        case ErrorPatternEntryKind.Resource:
          if (key.length > 0) {
            occurrences.resources.push({
              resourceId: key,
              resourceType: String(row["entryAux"] ?? ""),
              count,
              lastSeenAt: String(row["lastSeen"] || ""),
            });
          }
          break;
        case ErrorPatternEntryKind.Trace:
          if (key.length > 0) {
            occurrences.traces.push({
              traceId: key,
              count,
              lastSeenAt: String(row["lastSeen"] || ""),
              resourceId: String(row["entryAux"] ?? ""),
            });
          }
          break;
        default:
          break;
      }
    }

    // ClickHouse's bucket strings sort as the times they name.
    occurrences.timeline.sort(
      (a: ErrorPatternTimelinePoint, b: ErrorPatternTimelinePoint): number => {
        return a.time < b.time ? -1 : a.time > b.time ? 1 : 0;
      },
    );

    return occurrences;
  }

  /**
   * Other error patterns that fired in the same time buckets as this one.
   *
   * This is the correlation the Insights page exists for: rather than
   * eyeballing two log lists side by side, the panel names the errors that
   * keep company with the one under investigation. "Same bucket" is a
   * deliberately coarse notion of simultaneity — it inherits whatever
   * bucket size the timeline is drawn at, so a wide window correlates
   * loosely and a narrow one tightly.
   */
  @CaptureSpan()
  public static async getErrorPatternCoOccurrences(
    request: ErrorPatternTimelineRequest,
  ): Promise<Array<ErrorPatternCoOccurrence>> {
    const statement: Statement =
      LogAggregationService.buildErrorPatternCoOccurrenceStatement(request);

    const rows: Array<JSONObject> =
      await LogAggregationService.runQuery(statement);

    return rows
      .map((row: JSONObject): ErrorPatternCoOccurrence => {
        return {
          pattern: String(row["pattern"] || ""),
          sampleBody: String(row["sampleBody"] || ""),
          count: Number(row["cnt"] || 0),
        };
      })
      .filter((item: ErrorPatternCoOccurrence): boolean => {
        return item.pattern.length > 0;
      });
  }

  /** The most recent raw log lines behind the pattern. */
  @CaptureSpan()
  public static async getErrorPatternSamples(
    request: ErrorPatternDetailRequest,
  ): Promise<Array<ErrorPatternSample>> {
    const statement: Statement =
      LogAggregationService.buildErrorPatternSamplesStatement(request);

    const rows: Array<JSONObject> =
      await LogAggregationService.runQuery(statement);

    return rows.map((row: JSONObject): ErrorPatternSample => {
      return {
        logId: String(row["_id"] || ""),
        time: String(row["time"] || ""),
        body: String(row["sampleBody"] || ""),
        severityText: String(row["sampleSeverity"] || ""),
        resourceId: String(row["resourceId"] || ""),
        traceId: String(row["sampleTraceId"] || ""),
        spanId: String(row["sampleSpanId"] || ""),
      };
    });
  }

  /*
   * How long one of the AI section's unattended reads may run: under the
   * ClickHouse client's 58 s request timeout, and stopped with an error
   * ('throw') - a count over part of the hour is wrong, not smaller.
   */
  private static readonly LOG_INSIGHT_READ_TIME_LIMIT_IN_SECONDS: number = 45;

  // The most services the log health read groups.
  private static readonly LOG_HEALTH_MAX_ROWS: number = 1000;

  // The most code locations a message's read returns.
  private static readonly CODE_LOCATION_LIMIT: number = 3;

  // The most traces one trace-log count names.
  private static readonly TRACE_LOG_COUNT_MAX_TRACES: number = 100;

  private static logInsightQuerySettings(): string {
    return getQuerySettings({
      maxExecutionTimeInSeconds:
        LogAggregationService.LOG_INSIGHT_READ_TIME_LIMIT_IN_SECONDS,
      timeoutOverflowMode: "throw",
    });
  }

  /**
   * Whether any log reached OneUptime for the project in the window - what
   * an AI investigation that could not tell the cause, and found no log
   * line, asks to tell "no logs at all" from "none about this"
   * (Utils/AI/InvestigationLogStall). The first row the scan finds, by the
   * sort key's project and time, and nothing more; bounded like the AI
   * section's other unattended reads. The window is half-open.
   */
  @CaptureSpan()
  public static async hasLogsInWindow(request: {
    projectId: ObjectID;
    startTime: Date;
    endTime: Date;
  }): Promise<boolean> {
    const rows: Array<JSONObject> = await LogAggregationService.runQuery(
      LogAggregationService.buildHasLogsInWindowStatement(request),
    );

    return rows.length > 0;
  }

  public static buildHasLogsInWindowStatement(request: {
    projectId: ObjectID;
    startTime: Date;
    endTime: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT 1 AS found FROM ${LogAggregationService.TABLE_NAME}`;

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }} AND time >= ${{
        type: TableColumnType.Date,
        value: request.startTime,
      }} AND time < ${{
        type: TableColumnType.Date,
        value: request.endTime,
      }}`,
    );

    statement.append(LogAggregationService.RETENTION_FILTER);
    statement.append(SQL` LIMIT 1`);
    statement.append(LogAggregationService.logInsightQuerySettings());

    return statement;
  }

  /**
   * Every service's logs over a window - all of them, the ones at Error or
   * Fatal severity, and the ones that carried a trace id - busiest first:
   * the first read of the Logs product's AI section, once an hour, for the
   * whole project at once (Utils/Logs/LogInsight). One pass over the hour,
   * three columns of it; the window is half-open, as the trace health read.
   */
  @CaptureSpan()
  public static async getServiceLogHealth(
    request: ServiceLogHealthRequest,
  ): Promise<Array<ServiceLogHealthRow>> {
    const statement: Statement =
      LogAggregationService.buildServiceLogHealthStatement(request);

    return LogAggregationService.toServiceLogHealth(
      await LogAggregationService.runQuery(statement),
      request.limit,
    );
  }

  public static buildServiceLogHealthStatement(
    request: ServiceLogHealthRequest,
  ): Statement {
    const statement: Statement = SQL`SELECT toString(primaryEntityId) AS entityId, count() AS cnt, countIf(severityText IN (${{
      type: TableColumnType.Text,
      value: new Includes([...DEFAULT_ERROR_LOG_SEVERITIES]),
    }})) AS errorCnt, countIf(ifNull(traceId, '') != '') AS tracedCnt FROM ${LogAggregationService.TABLE_NAME}`;

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }} AND time >= ${{
        type: TableColumnType.Date,
        value: request.startTime,
      }} AND time < ${{
        type: TableColumnType.Date,
        value: request.endTime,
      }}`,
    );

    statement.append(LogAggregationService.RETENTION_FILTER);

    statement.append(
      SQL` GROUP BY entityId ORDER BY cnt DESC LIMIT ${{
        type: TableColumnType.Number,
        value: LogAggregationService.LOG_HEALTH_MAX_ROWS,
      }}`,
    );

    statement.append(LogAggregationService.logInsightQuerySettings());

    return statement;
  }

  /*
   * The grouped rows, one per service - busiest first, then by id - cut to
   * the limit. Pure.
   */
  public static toServiceLogHealth(
    rows: Array<JSONObject>,
    limit: number,
  ): Array<ServiceLogHealthRow> {
    const byService: Map<string, ServiceLogHealthRow> = new Map<
      string,
      ServiceLogHealthRow
    >();

    for (const row of rows) {
      const entityId: string = String(row["entityId"] ?? "")
        .trim()
        .toLowerCase();
      const count: number = Number(row["cnt"] || 0);

      if (!entityId || !Number.isFinite(count) || count <= 0) {
        continue;
      }

      const health: ServiceLogHealthRow = byService.get(entityId) || {
        primaryEntityId: entityId,
        logCount: 0,
        errorLogCount: 0,
        tracedLogCount: 0,
      };

      const errors: number = Number(row["errorCnt"] || 0);
      const traced: number = Number(row["tracedCnt"] || 0);

      health.logCount += count;
      health.errorLogCount += Number.isFinite(errors) ? errors : 0;
      health.tracedLogCount += Number.isFinite(traced) ? traced : 0;

      byService.set(entityId, health);
    }

    return Array.from(byService.values())
      .sort((a: ServiceLogHealthRow, b: ServiceLogHealthRow): number => {
        return (
          b.logCount - a.logCount ||
          a.primaryEntityId.localeCompare(b.primaryEntityId)
        );
      })
      .slice(0, Math.max(0, limit));
  }

  /**
   * Where in the code one message's lines were logged, from the code.*
   * attributes the lines carry (LOG_CODE_*_ATTRIBUTE_KEYS), the most lines
   * first - only the lines that carry a file, which attributeKeys' bloom
   * filter finds without reading the map of every line.
   */
  @CaptureSpan()
  public static async getErrorPatternCodeLocations(
    request: ErrorPatternDetailRequest,
  ): Promise<Array<ErrorPatternCodeLocation>> {
    const statement: Statement =
      LogAggregationService.buildErrorPatternCodeLocationsStatement(request);

    const rows: Array<JSONObject> =
      await LogAggregationService.runQuery(statement);

    return rows
      .map((row: JSONObject): ErrorPatternCodeLocation => {
        return {
          filePath: String(row["filePath"] || ""),
          functionName: String(row["functionName"] || ""),
          lineNumber: String(row["lineNumber"] || ""),
          count: Number(row["cnt"] || 0),
        };
      })
      .filter((location: ErrorPatternCodeLocation): boolean => {
        return location.filePath.trim().length > 0;
      });
  }

  // The first of the attributes that is set: `if(a != '', a, b)`.
  private static firstSetAttribute(keys: ReadonlyArray<string>): string {
    const [first, ...rest] = keys;

    if (!first) {
      return "''";
    }

    const own: string = `attributes['${first}']`;

    return rest.length === 0
      ? own
      : `if(${own} != '', ${own}, ${LogAggregationService.firstSetAttribute(rest)})`;
  }

  public static buildErrorPatternCodeLocationsStatement(
    request: ErrorPatternDetailRequest,
  ): Statement {
    const statement: Statement = new Statement();

    // Trusted class constants: the attribute names are this file's own.
    statement.append(
      `SELECT ${LogAggregationService.firstSetAttribute(LOG_CODE_FILE_ATTRIBUTE_KEYS)} AS filePath, ${LogAggregationService.firstSetAttribute(LOG_CODE_FUNCTION_ATTRIBUTE_KEYS)} AS functionName, ${LogAggregationService.firstSetAttribute(LOG_CODE_LINE_ATTRIBUTE_KEYS)} AS lineNumber, count() AS cnt FROM ${LogAggregationService.TABLE_NAME}`,
    );

    LogAggregationService.appendErrorPatternScope(statement, request);
    LogAggregationService.appendErrorPatternEquality(
      statement,
      request.pattern,
    );

    statement.append(
      SQL` AND hasAny(attributeKeys, ${{
        type: TableColumnType.ArrayText,
        value: [...LOG_CODE_FILE_ATTRIBUTE_KEYS],
      }})`,
    );

    statement.append(
      SQL` GROUP BY filePath, functionName, lineNumber HAVING filePath != '' ORDER BY cnt DESC LIMIT ${{
        type: TableColumnType.Number,
        value: Math.min(
          Math.max(1, Math.floor(request.limit || 1)),
          LogAggregationService.CODE_LOCATION_LIMIT,
        ),
      }}`,
    );

    statement.append(LogAggregationService.logInsightQuerySettings());

    return statement;
  }

  /**
   * One service's messages - at every severity - over a sample of its lines
   * in the window, the most lines first, with how many lines the sample read:
   * what a noisy log is told by (Utils/Logs/LogInsight). The sample is the
   * first sampleSize lines the service's window yields, in no order - an
   * ORDER BY would read the whole window to find the newest - so a busy
   * service costs what a quiet one does.
   */
  @CaptureSpan()
  public static async getServiceLogPatterns(
    request: ServiceLogPatternsRequest,
  ): Promise<ServiceLogPatterns> {
    const statement: Statement =
      LogAggregationService.buildServiceLogPatternsStatement(request);

    const rows: Array<JSONObject> =
      await LogAggregationService.runQuery(statement);

    let sampledLogCount: number = 0;

    const patterns: Array<ServiceLogPattern> = rows
      .map((row: JSONObject): ServiceLogPattern => {
        const sampled: number = Number(row["sampled"] || 0);

        if (Number.isFinite(sampled) && sampled > sampledLogCount) {
          sampledLogCount = sampled;
        }

        return {
          pattern: String(row["pattern"] || ""),
          sampleBody: String(row["sampleBody"] || ""),
          count: Number(row["cnt"] || 0),
          severities: LogAggregationService.toStringArray(row["severities"]),
        };
      })
      .filter((item: ServiceLogPattern): boolean => {
        return item.pattern.length > 0;
      });

    return { sampledLogCount, patterns };
  }

  public static buildServiceLogPatternsStatement(
    request: ServiceLogPatternsRequest,
  ): Statement {
    const severityLimit: number =
      LogAggregationService.ERROR_PATTERN_SEVERITY_ARRAY_LIMIT;

    const statement: Statement = new Statement();

    statement.append(
      "SELECT pattern, cnt, sampleBody, severities, sum(cnt) OVER () AS sampled FROM (SELECT ",
    );
    statement.append(buildLogErrorPatternExpression());
    statement.append(
      ` AS pattern, count() AS cnt, argMax(ifNull(body, ''), time) AS sampleBody, groupUniqArray(${severityLimit})(toString(severityText)) AS severities FROM (SELECT body, time, severityText FROM ${LogAggregationService.TABLE_NAME}`,
    );

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }} AND time >= ${{
        type: TableColumnType.Date,
        value: request.startTime,
      }} AND time < ${{
        type: TableColumnType.Date,
        value: request.endTime,
      }} AND primaryEntityId = ${{
        type: TableColumnType.ObjectID,
        value: request.serviceId,
      }}`,
    );

    statement.append(LogAggregationService.RETENTION_FILTER);
    statement.append(LogAggregationService.NON_EMPTY_BODY_FILTER);

    statement.append(
      SQL` LIMIT ${{
        type: TableColumnType.Number,
        value: Math.max(1, Math.floor(request.sampleSize)),
      }}) GROUP BY pattern)`,
    );

    statement.append(
      SQL` WHERE pattern != '' ORDER BY cnt DESC, pattern ASC LIMIT ${{
        type: TableColumnType.Number,
        value: LogAggregationService.clampErrorPatternLimit(request.limit),
      }}`,
    );

    statement.append(LogAggregationService.logInsightQuerySettings());

    return statement;
  }

  /**
   * How many lines one service logged in each of the given traces over the
   * window: whether a failed request wrote a log line (Utils/Logs/
   * LogInsight). The traceId bloom filter finds the few granules that hold
   * them. Traces with no line are absent from the map.
   */
  @CaptureSpan()
  public static async getServiceLogCountsByTrace(
    request: TraceLogCountsRequest,
  ): Promise<Map<string, number>> {
    const counts: Map<string, number> = new Map<string, number>();
    const traceIds: Array<string> = LogAggregationService.toTraceIds(
      request.traceIds,
    );

    if (traceIds.length === 0) {
      return counts;
    }

    const rows: Array<JSONObject> = await LogAggregationService.runQuery(
      LogAggregationService.buildServiceLogCountsByTraceStatement({
        ...request,
        traceIds,
      }),
    );

    for (const row of rows) {
      const traceId: string = String(row["traceId"] || "")
        .trim()
        .toLowerCase();
      const count: number = Number(row["cnt"] || 0);

      if (traceId && Number.isFinite(count) && count > 0) {
        counts.set(traceId, (counts.get(traceId) || 0) + count);
      }
    }

    return counts;
  }

  // The trace ids a count names: trimmed, distinct, bounded.
  private static toTraceIds(traceIds: Array<string>): Array<string> {
    return Array.from(
      new Set(
        (traceIds || [])
          .map((traceId: string): string => {
            return String(traceId || "").trim();
          })
          .filter((traceId: string): boolean => {
            return traceId.length > 0;
          }),
      ),
    ).slice(0, LogAggregationService.TRACE_LOG_COUNT_MAX_TRACES);
  }

  public static buildServiceLogCountsByTraceStatement(
    request: TraceLogCountsRequest,
  ): Statement {
    const statement: Statement = SQL`SELECT traceId, count() AS cnt FROM ${LogAggregationService.TABLE_NAME} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: request.projectId,
    }} AND time >= ${{
      type: TableColumnType.Date,
      value: request.startTime,
    }} AND time < ${{
      type: TableColumnType.Date,
      value: request.endTime,
    }} AND primaryEntityId = ${{
      type: TableColumnType.ObjectID,
      value: request.serviceId,
    }} AND traceId IN (${{
      type: TableColumnType.Text,
      value: new Includes(request.traceIds),
    }})`;

    statement.append(LogAggregationService.RETENTION_FILTER);
    statement.append(" GROUP BY traceId");
    statement.append(LogAggregationService.logInsightQuerySettings());

    return statement;
  }

  private static async runQuery(
    statement: Statement,
  ): Promise<Array<JSONObject>> {
    const dbResult: Results = await LogDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    return response.data || [];
  }

  /*
   * ClickHouse returns array-valued aggregates (groupUniqArray) as JSON
   * arrays, but a row that reached us through a different serializer could
   * carry anything — coerce defensively rather than trusting the shape.
   */
  private static toStringArray(value: unknown): Array<string> {
    if (!Array.isArray(value)) {
      return [];
    }

    return value
      .map((item: unknown): string => {
        return String(item ?? "");
      })
      .filter((item: string): boolean => {
        return item.length > 0;
      });
  }

  private static clampErrorPatternLimit(limit: number | undefined): number {
    if (typeof limit !== "number" || !Number.isFinite(limit)) {
      return LogAggregationService.DEFAULT_ERROR_PATTERN_LIMIT;
    }

    return Math.min(
      Math.max(1, Math.floor(limit)),
      LogAggregationService.MAX_ERROR_PATTERN_LIMIT,
    );
  }

  /*
   * Error-pattern reads share one WHERE clause so a drill-down can never
   * see rows the top-list did not. The only thing this adds over
   * appendCommonFilters is the severity default: a request that names no
   * severities means "errors", not "every log in the project".
   */
  private static appendErrorPatternScope(
    statement: Statement,
    request: ErrorPatternFilters,
  ): void {
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }} AND time >= ${{
        type: TableColumnType.Date,
        value: request.startTime,
      }} AND time <= ${{
        type: TableColumnType.Date,
        value: request.endTime,
      }}`,
    );

    statement.append(LogAggregationService.RETENTION_FILTER);
    statement.append(LogAggregationService.NON_EMPTY_BODY_FILTER);

    LogAggregationService.appendCommonFilters(statement, {
      ...request,
      severityTexts:
        request.severityTexts && request.severityTexts.length > 0
          ? request.severityTexts
          : DEFAULT_ERROR_LOG_SEVERITIES,
    });

    if (request.excludeExceptionRecords) {
      // attributeKeys' bloom filter answers this without reading the map.
      statement.append(
        SQL` AND NOT hasAny(attributeKeys, ${{
          type: TableColumnType.ArrayText,
          value: [...LOG_EXCEPTION_ATTRIBUTE_KEYS],
        }})`,
      );
    }
  }

  /*
   * ` AND <pattern expression> = '<the pattern>'` — the predicate every
   * drill-down uses to reduce the window to one cluster. The pattern value
   * is clamped to the same maximum length the expression truncates to, so
   * an oversized parameter cannot be used to push a huge constant into the
   * query (it could only ever match nothing anyway).
   */
  private static appendErrorPatternEquality(
    statement: Statement,
    pattern: string,
  ): void {
    const clamped: string = clampLogErrorPattern(pattern);

    /*
     * First the pattern's own words, as written in every body it groups,
     * so only the bodies holding them are normalized (#12267).
     */
    const prefilter: Statement | null = buildLogErrorPatternPrefilter(clamped);

    if (prefilter) {
      statement.append(" AND ");
      statement.append(prefilter);
    }

    statement.append(" AND ");
    statement.append(buildLogErrorPatternExpression());
    statement.append(
      SQL` = ${{
        type: TableColumnType.Text,
        value: clamped,
      }}`,
    );
  }

  private static errorPatternQuerySettings(): string {
    /*
     * Same ceiling as every other aggregation here: below the client's 58s
     * request timeout, stopping with an error a wide window can explain
     * (see INTERACTIVE_READ_TIME_LIMIT), and the scan-memory bound because
     * these queries read the fat `attributes` map alongside `body`.
     */
    return getQuerySettings({
      ...INTERACTIVE_READ_TIME_LIMIT,
      boundScanMemory: true,
    });
  }

  private static buildTopErrorPatternsStatement(
    request: TopErrorPatternsRequest,
  ): Statement {
    const limit: number = LogAggregationService.clampErrorPatternLimit(
      request.limit,
    );
    /*
     * Inlined rather than bound as a parameter: these are the parameters of
     * a PARAMETRIC aggregate function, which ClickHouse requires to be
     * constants, and they are trusted class constants rather than anything
     * a caller supplies.
     */
    const sampleLimit: number =
      LogAggregationService.ERROR_PATTERN_SAMPLE_ARRAY_LIMIT;
    const severityLimit: number =
      LogAggregationService.ERROR_PATTERN_SEVERITY_ARRAY_LIMIT;

    const statement: Statement = new Statement();

    statement.append("SELECT ");
    statement.append(buildLogErrorPatternExpression());
    statement.append(" AS pattern");
    statement.append(", count() AS cnt");
    /*
     * The newest real body in the group. Showing a raw example alongside
     * the normalized pattern is what makes a row readable — `<num>` reads
     * very differently next to the line it came from.
     */
    statement.append(", argMax(ifNull(body, ''), time) AS sampleBody");
    statement.append(", min(time) AS firstSeen");
    statement.append(", max(time) AS lastSeen");
    statement.append(", uniq(primaryEntityId) AS resourceCount");
    statement.append(
      `, groupUniqArray(${sampleLimit})(toString(primaryEntityId)) AS resourceIds`,
    );
    statement.append(
      `, groupUniqArray(${severityLimit})(toString(severityText)) AS severities`,
    );
    statement.append(
      ", uniqIf(traceId, ifNull(traceId, '') != '') AS traceCount",
    );
    statement.append(
      `, groupUniqArrayIf(${sampleLimit})(ifNull(traceId, ''), ifNull(traceId, '') != '') AS sampleTraceIds`,
    );
    statement.append(` FROM ${LogAggregationService.TABLE_NAME}`);

    LogAggregationService.appendErrorPatternScope(statement, request);

    statement.append(" GROUP BY pattern");
    statement.append(LogAggregationService.NON_EMPTY_PATTERN_HAVING);
    statement.append(
      SQL` ORDER BY cnt DESC LIMIT ${{
        type: TableColumnType.Number,
        value: limit,
      }}`,
    );

    statement.append(LogAggregationService.errorPatternQuerySettings());

    return statement;
  }

  /*
   * The read of getErrorPatternOccurrences. Its inner read takes the
   * window's occurrences of the pattern (the scope, the prefilter, the
   * equality), each with the entries it adds to the panels: its bucket, its
   * resource with the resource's type, its trace if it has one with its
   * resource, and each of its attributes. ARRAY JOIN gives each entry a row
   * of its own, so an occurrence is counted once in each panel, as the
   * panels' own reads counted it, and GROUP BY counts each entry's
   * occurrences and their latest time.
   *
   * row_number ranks each panel's entries, the most occurrences first, of
   * those the latest seen first, then by key, so a tie keeps the same ones
   * on every read; every bucket is kept, and the first `limit` of each
   * other panel.
   *
   * The ARRAY JOIN is over the occurrences of the pattern alone, never the
   * raw table: written flat, it would explode every row of the window into
   * one row per attribute before the pattern narrows them. Every alias is a
   * name no column has, so the scope's filters read the columns themselves
   * (#12543).
   */
  private static buildErrorPatternOccurrencesStatement(
    request: ErrorPatternTimelineRequest,
  ): Statement {
    const intervalSeconds: number =
      LogAggregationService.resolveBucketSeconds(request);
    const limit: number = LogAggregationService.clampErrorPatternLimit(
      request.limit,
    );

    const statement: Statement = new Statement();

    statement.append(
      `SELECT entryKind, entryKey, entryValue, entryAux, cnt, lastSeen, entryRank FROM (SELECT entry.1 AS entryKind, entry.2 AS entryKey, entry.3 AS entryValue, any(entry.4) AS entryAux, count() AS cnt, max(occurredAt) AS lastSeen, row_number() OVER (PARTITION BY entryKind ORDER BY cnt DESC, lastSeen DESC, entryKey ASC, entryValue ASC) AS entryRank FROM (SELECT time AS occurredAt, arrayConcat([('${ErrorPatternEntryKind.Bucket}', toString(toStartOfInterval(time, INTERVAL `,
    );
    statement.append(
      SQL`${{
        type: TableColumnType.Number,
        value: intervalSeconds,
      }}`,
    );
    statement.append(
      ` SECOND)), '', ''), ('${ErrorPatternEntryKind.Resource}', toString(primaryEntityId), '', toString(ifNull(primaryEntityType, '')))], if(ifNull(traceId, '') != '', [('${ErrorPatternEntryKind.Trace}', ifNull(traceId, ''), '', toString(primaryEntityId))], []), arrayMap((attributeKey, attributeValue) -> ('${ErrorPatternEntryKind.Attribute}', attributeKey, attributeValue, ''), mapKeys(attributes), mapValues(attributes))) AS entries FROM ${LogAggregationService.TABLE_NAME}`,
    );

    LogAggregationService.appendErrorPatternScope(statement, request);
    LogAggregationService.appendErrorPatternEquality(
      statement,
      request.pattern,
    );

    statement.append(
      ") ARRAY JOIN entries AS entry GROUP BY entryKind, entryKey, entryValue)",
    );
    statement.append(
      ` WHERE entryKind = '${ErrorPatternEntryKind.Bucket}' OR entryRank <= `,
    );
    statement.append(
      SQL`${{
        type: TableColumnType.Number,
        value: limit,
      }}`,
    );

    statement.append(LogAggregationService.errorPatternQuerySettings());

    return statement;
  }

  private static buildErrorPatternCoOccurrenceStatement(
    request: ErrorPatternTimelineRequest,
  ): Statement {
    const intervalSeconds: number =
      LogAggregationService.resolveBucketSeconds(request);
    const limit: number = LogAggregationService.clampErrorPatternLimit(
      request.limit,
    );

    const statement: Statement = new Statement();

    statement.append("SELECT ");
    statement.append(buildLogErrorPatternExpression());
    statement.append(" AS pattern");
    statement.append(", count() AS cnt");
    statement.append(", argMax(ifNull(body, ''), time) AS sampleBody");
    statement.append(` FROM ${LogAggregationService.TABLE_NAME}`);

    LogAggregationService.appendErrorPatternScope(statement, request);

    /*
     * Everything EXCEPT the pattern under investigation. Written as the
     * full expression rather than the `pattern` alias: ClickHouse
     * substitutes same-level SELECT aliases into WHERE, and an alias that
     * shadows nothing today can start shadowing a real column tomorrow.
     */
    statement.append(" AND ");
    statement.append(buildLogErrorPatternExpression());
    statement.append(
      SQL` != ${{
        type: TableColumnType.Text,
        value: clampLogErrorPattern(request.pattern),
      }}`,
    );

    /*
     * ...restricted to the buckets the investigated pattern itself landed
     * in.
     *
     * GLOBAL IN, not plain IN, and it is load-bearing. This predicate sits
     * in a query on the Distributed LogItemV3 table whose subquery reads
     * that SAME Distributed table, which multi-shard ClickHouse rejects
     * outright as a double-distributed subquery (Code 288,
     * distributed_product_mode = 'deny' by default) — the panel would throw
     * on any 2+-shard cluster, and because the endpoint wraps each
     * correlation read in a degrade-to-empty catch it would fail SILENTLY,
     * rendering "nothing else was failing" forever.
     *
     * A shard-local evaluation would be wrong even where it is allowed: the
     * sharding key is cityHash64(projectId, primaryEntityId, time), so one
     * project's rows span every shard and the bucket set has to be computed
     * once globally. On a single shard GLOBAL is a semantic no-op. Same
     * reasoning, same shape as MetricService's Top-K group restriction.
     */
    statement.append(
      SQL` AND toStartOfInterval(time, INTERVAL ${{
        type: TableColumnType.Number,
        value: intervalSeconds,
      }} SECOND) GLOBAL IN (SELECT DISTINCT toStartOfInterval(time, INTERVAL ${{
        type: TableColumnType.Number,
        value: intervalSeconds,
      }} SECOND)`,
    );

    statement.append(` FROM ${LogAggregationService.TABLE_NAME}`);

    LogAggregationService.appendErrorPatternScope(statement, request);
    LogAggregationService.appendErrorPatternEquality(
      statement,
      request.pattern,
    );

    statement.append(")");

    statement.append(" GROUP BY pattern");
    statement.append(LogAggregationService.NON_EMPTY_PATTERN_HAVING);
    statement.append(
      SQL` ORDER BY cnt DESC LIMIT ${{
        type: TableColumnType.Number,
        value: limit,
      }}`,
    );

    statement.append(LogAggregationService.errorPatternQuerySettings());

    return statement;
  }

  private static buildErrorPatternSamplesStatement(
    request: ErrorPatternDetailRequest,
  ): Statement {
    const limit: number = LogAggregationService.clampErrorPatternLimit(
      request.limit,
    );

    const statement: Statement = new Statement();

    /*
     * Each column is selected under a name of its own (sampleBody, ...),
     * never its own: the scope's filters (traceId IN ..., the severities,
     * the pattern, which reads body) would read the alias in place of the
     * column, so the trace and span ids' bloom filters would skip nothing
     * (#12543).
     */
    statement.append(
      `SELECT _id, time, ifNull(body, '') AS sampleBody, toString(severityText) AS sampleSeverity, toString(primaryEntityId) AS resourceId, ifNull(traceId, '') AS sampleTraceId, ifNull(spanId, '') AS sampleSpanId FROM ${LogAggregationService.TABLE_NAME}`,
    );

    LogAggregationService.appendErrorPatternScope(statement, request);
    LogAggregationService.appendErrorPatternEquality(
      statement,
      request.pattern,
    );

    statement.append(
      SQL` ORDER BY time DESC LIMIT ${{
        type: TableColumnType.Number,
        value: limit,
      }}`,
    );

    statement.append(LogAggregationService.errorPatternQuerySettings());

    return statement;
  }

  /*
   * Bucket size in seconds, clamped to a minute floor. A zero or negative
   * bucket would compile to `INTERVAL 0 SECOND`, which ClickHouse rejects —
   * and the correlation query's "same bucket" join would lose all meaning.
   */
  private static resolveBucketSeconds(
    request: ErrorPatternTimelineRequest,
  ): number {
    const minutes: number = request.bucketSizeInMinutes;

    if (typeof minutes !== "number" || !Number.isFinite(minutes)) {
      return 60;
    }

    return Math.max(1, Math.floor(minutes)) * 60;
  }

  private static isTopLevelColumn(key: string): boolean {
    return LogAggregationService.TOP_LEVEL_COLUMNS.has(key);
  }

  private static validateFacetKey(
    facetKey: unknown,
  ): asserts facetKey is string {
    if (typeof facetKey !== "string") {
      throw new BadDataException("Invalid facetKey");
    }

    if (
      facetKey.length === 0 ||
      facetKey.length > LogAggregationService.MAX_FACET_KEY_LENGTH
    ) {
      throw new BadDataException("Invalid facetKey");
    }

    if (
      LogAggregationService.isTopLevelColumn(facetKey) ||
      LogAggregationService.RESOURCE_FACET_KEYS.has(facetKey)
    ) {
      return;
    }

    if (!LogAggregationService.ATTRIBUTE_KEY_PATTERN.test(facetKey)) {
      throw new BadDataException("Invalid facetKey");
    }
  }
}

export default LogAggregationService;
