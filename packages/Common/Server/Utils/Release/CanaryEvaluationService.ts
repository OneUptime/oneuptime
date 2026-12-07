/*
 * SERVER-SIDE CANARY EVALUATION SERVICE.
 *
 * Reads simultaneous baseline vs canary cohort telemetry for a single
 * (projectId, serviceId, baselineVersion, canaryVersion, startTime, endTime)
 * window from ClickHouse (Span, ExceptionInstance, Metric) using strictly
 * tenant-scoped, parameterized queries, and runs CanaryAnalyzer.evaluate(...).
 *
 * Because both cohorts are queried across the exact same live time window,
 * diurnal traffic shifts, downstream brownouts, and seasonal noise cancel out
 * naturally instead of causing false deploy alerts.
 */

import { SpanStatus } from "../../../Models/AnalyticsModels/Span";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { METRIC_ROW_HAS_RECORDED_VALUE_SQL } from "../../../Types/AnalyticsDatabase/MetricRecordedValue";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../Types/BaseDatabase/Includes";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import CanaryAnalyzer, {
  CanaryAnalysisResult,
  CanaryAnalyzerConfig,
  CanaryMetricDirection,
  CanaryMetricInput,
  CanaryMetricKind,
  CanaryOutlierFilter,
  CanaryStatisticalTest,
} from "../../../Utils/Release/CanaryAnalyzer";
import {
  SLO_RELEASE_CHECK_MAX_VERSION_LENGTH,
  SLO_RELEASE_CHECK_VERSION_ATTRIBUTE,
} from "../../../Utils/Slo/SloReleaseCheck";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../Services/ExceptionInstanceService";
import MetricService from "../../Services/MetricService";
import SpanService from "../../Services/SpanService";
import { getQuerySettings } from "../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";

export const DEFAULT_CANARY_VERSION_ATTRIBUTE: string =
  SLO_RELEASE_CHECK_VERSION_ATTRIBUTE;

export const CANARY_QUERY_TIME_LIMIT_SECONDS: number = 30;
export const MAX_CANARY_WINDOW_MS: number = 24 * 60 * 60 * 1000;
export const MIN_CANARY_BUCKET_SIZE_SECONDS: number = 5;
export const MAX_CANARY_BUCKET_SIZE_SECONDS: number = 3600;
export const MAX_CANARY_CUSTOM_METRICS: number = 20;
export const MAX_CANARY_ATTRIBUTE_KEY_LENGTH: number = 200;

const TARGET_CANARY_BUCKETS: number = 30;
const MAX_DEFAULT_BUCKET_SIZE_SECONDS: number = 300;
const ATTRIBUTE_KEY_PATTERN: RegExp = /^[a-zA-Z0-9._:/-]+$/;

export enum DefaultCanaryMetricId {
  ErrorRate = "error_rate",
  ExceptionRate = "exception_rate",
  LatencyP50 = "latency_p50",
  LatencyP95 = "latency_p95",
  LatencyP99 = "latency_p99",
}

export type CanaryMetricBucketAggregation =
  | "avg"
  | "max"
  | "min"
  | "sum"
  | "p50"
  | "p95"
  | "p99";

export interface CanaryCustomMetricSpec {
  id: string;
  name: string;
  /**
   * Exact ClickHouse Metric.name to query (e.g. "system.cpu.utilization",
   * "process.memory.usage", or a custom business SLI metric name).
   */
  metricName: string;
  direction: CanaryMetricDirection;
  weight?: number | undefined;
  critical?: boolean | undefined;
  alpha?: number | undefined;
  minEffectSize?: number | undefined;
  minRelativeShift?: number | undefined;
  minAbsoluteShift?: number | undefined;
  minSampleSize?: number | undefined;
  statisticalTest?: CanaryStatisticalTest | undefined;
  outlierFilter?: CanaryOutlierFilter | undefined;
  unit?: string | undefined;
  /**
   * How points inside each time bucket are aggregated in ClickHouse.
   * Defaults to "avg".
   */
  aggregation?: CanaryMetricBucketAggregation | undefined;
  /**
   * Optional exact attribute key-value filters applied to Metric rows.
   */
  attributeFilters?: Record<string, string> | undefined;
}

export interface CanaryMetricRuleOverrides {
  enabled?: boolean | undefined;
  weight?: number | undefined;
  critical?: boolean | undefined;
  alpha?: number | undefined;
  minEffectSize?: number | undefined;
  minRelativeShift?: number | undefined;
  minAbsoluteShift?: number | undefined;
  minSampleSize?: number | undefined;
  statisticalTest?: CanaryStatisticalTest | undefined;
  outlierFilter?: CanaryOutlierFilter | undefined;
}

export const DEFAULT_SATURATION_METRIC_SPECS: ReadonlyArray<CanaryCustomMetricSpec> =
  [
    {
      id: "cpu_utilization",
      name: "CPU Utilization",
      metricName: "process.cpu.utilization",
      direction: CanaryMetricDirection.HigherIsWorse,
      weight: 10,
      critical: false,
      minSampleSize: 10,
      minRelativeShift: 0.1,
      unit: "ratio",
      aggregation: "avg",
    },
    {
      id: "memory_usage",
      name: "Memory Usage",
      metricName: "process.memory.usage",
      direction: CanaryMetricDirection.HigherIsWorse,
      weight: 10,
      critical: false,
      minSampleSize: 10,
      minRelativeShift: 0.1,
      unit: "bytes",
      aggregation: "avg",
    },
  ];

export interface CanaryCohortTelemetryQuery {
  projectId: ObjectID;
  serviceId: ObjectID;
  baselineVersion: string;
  canaryVersion: string;
  startTime: Date;
  endTime: Date;
  versionAttributeKey: string;
  bucketSizeInSeconds: number;
}

export interface CanarySpanCohortSnapshot {
  baselineTotalSpans: number;
  baselineErrorSpans: number;
  canaryTotalSpans: number;
  canaryErrorSpans: number;
  baselineP50Ms: Array<number>;
  canaryP50Ms: Array<number>;
  baselineP95Ms: Array<number>;
  canaryP95Ms: Array<number>;
  baselineP99Ms: Array<number>;
  canaryP99Ms: Array<number>;
}

export interface CanaryExceptionCohortSnapshot {
  baselineExceptionCount: number;
  canaryExceptionCount: number;
}

export interface CanaryMetricCohortSnapshot {
  baselineValues: Array<number>;
  canaryValues: Array<number>;
}

/**
 * Injectable cohort telemetry reader so CanaryEvaluationService can be tested
 * cleanly without a live ClickHouse cluster or paired with alternate backends.
 */
export interface CanaryTelemetryReader {
  readSpanCohortTelemetry(
    query: CanaryCohortTelemetryQuery,
  ): Promise<CanarySpanCohortSnapshot>;
  readExceptionCohortTelemetry(
    query: CanaryCohortTelemetryQuery,
  ): Promise<CanaryExceptionCohortSnapshot>;
  readMetricCohortTelemetry(
    query: CanaryCohortTelemetryQuery & { metricSpec: CanaryCustomMetricSpec },
  ): Promise<CanaryMetricCohortSnapshot>;
}

export interface CanaryEvaluationRequest {
  projectId: ObjectID;
  serviceId: ObjectID;
  baselineVersion: string;
  canaryVersion: string;
  startTime: Date;
  endTime: Date;
  /**
   * Span/Metric attribute key distinguishing baseline vs canary cohorts.
   * Defaults to "resource.service.version".
   */
  versionAttributeKey?: string | undefined;
  /**
   * Time-bucket width in seconds for latency quantiles and metric series.
   * Defaults to an adaptive value (~30 buckets across the window, clamped to
   * 5-300 seconds).
   */
  bucketSizeInSeconds?: number | undefined;
  /**
   * When true, appends DEFAULT_SATURATION_METRIC_SPECS (CPU & memory).
   */
  includeDefaultSaturationMetrics?: boolean | undefined;
  /**
   * Explicit saturation metric definitions to query from ClickHouse Metric.
   */
  saturationMetrics?: ReadonlyArray<CanaryCustomMetricSpec> | undefined;
  /**
   * Custom SLI metric definitions to query from ClickHouse Metric.
   */
  customMetrics?: ReadonlyArray<CanaryCustomMetricSpec> | undefined;
  /**
   * Per-metric overrides for the built-in RED / exception metrics.
   */
  metricOverrides?:
    | Partial<Record<DefaultCanaryMetricId, CanaryMetricRuleOverrides>>
    | undefined;
  /**
   * Optional scorecard thresholds and statistical defaults passed through to
   * CanaryAnalyzer.evaluate.
   */
  analyzerConfig?: CanaryAnalyzerConfig | undefined;
}

export interface CanaryCohortTrafficSummary {
  baselineSpanCount: number;
  canarySpanCount: number;
  baselineErrorSpanCount: number;
  canaryErrorSpanCount: number;
  baselineExceptionCount: number;
  canaryExceptionCount: number;
}

export interface CanaryEvaluationReport {
  projectId: string;
  serviceId: string;
  baselineVersion: string;
  canaryVersion: string;
  versionAttributeKey: string;
  startTime: Date;
  endTime: Date;
  bucketSizeInSeconds: number;
  cohortTraffic: CanaryCohortTrafficSummary;
  analysis: CanaryAnalysisResult;
}

function toNonNegativeCount(value: unknown): number {
  const parsed: number =
    typeof value === "number" ? value : parseFloat(String(value ?? ""));

  return Number.isFinite(parsed) && parsed > 0 ? Math.round(parsed) : 0;
}

function toFiniteNumberOrNull(value: unknown): number | null {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  const parsed: number =
    typeof value === "number" ? value : parseFloat(String(value));

  return Number.isFinite(parsed) ? parsed : null;
}

function buildMetricValueExpression(): string {
  return "if(isNotNull(value), toFloat64(value), if(ifNull(count, 0) > 0, toFloat64(ifNull(sum, 0)) / toFloat64(ifNull(count, 1)), NULL))";
}

function buildMetricAggregationExpression(
  aggregation: CanaryMetricBucketAggregation | undefined,
): string {
  const valueExpr: string = buildMetricValueExpression();

  switch (aggregation ?? "avg") {
    case "avg":
      return `avg(${valueExpr})`;
    case "max":
      return `max(${valueExpr})`;
    case "min":
      return `min(${valueExpr})`;
    case "sum":
      return `sum(${valueExpr})`;
    case "p50":
      return `quantile(0.50)(${valueExpr})`;
    case "p95":
      return `quantile(0.95)(${valueExpr})`;
    case "p99":
      return `quantile(0.99)(${valueExpr})`;
  }
}

export class ClickHouseCanaryTelemetryReader implements CanaryTelemetryReader {
  public static buildSpanCohortStatement(
    query: CanaryCohortTelemetryQuery,
  ): Statement {
    const statement: Statement = SQL`
      SELECT
        attributes[${{
          type: TableColumnType.Text,
          value: query.versionAttributeKey,
        }}] AS cohortVersion,
        intDiv(toUnixTimestamp(startTime), ${{
          type: TableColumnType.Number,
          value: query.bucketSizeInSeconds,
        }}) * ${{
          type: TableColumnType.Number,
          value: query.bucketSizeInSeconds,
        }} AS bucketEpoch,
        count() AS spanCount,
        countIf(statusCode = ${{
          type: TableColumnType.Number,
          value: SpanStatus.Error,
        }}) AS errorSpanCount,
        quantile(0.50)(toFloat64(durationUnixNano) / 1000000.0) AS p50Ms,
        quantile(0.95)(toFloat64(durationUnixNano) / 1000000.0) AS p95Ms,
        quantile(0.99)(toFloat64(durationUnixNano) / 1000000.0) AS p99Ms
      FROM ${AnalyticsTableName.Span}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: query.projectId,
      }}
        AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: query.serviceId,
        }}
        AND startTime >= ${{
          type: TableColumnType.DateTime64,
          value: query.startTime,
        }}
        AND startTime < ${{
          type: TableColumnType.DateTime64,
          value: query.endTime,
        }}
        AND isEntrySpan = 1
        AND retentionDate >= now()
        AND attributes[${{
          type: TableColumnType.Text,
          value: query.versionAttributeKey,
        }}] IN (${{
          type: TableColumnType.Text,
          value: new Includes([query.baselineVersion, query.canaryVersion]),
        }})
      GROUP BY cohortVersion, bucketEpoch
      ORDER BY bucketEpoch ASC`;

    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: CANARY_QUERY_TIME_LIMIT_SECONDS,
        timeoutOverflowMode: "throw",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  public static buildExceptionCohortStatement(
    query: CanaryCohortTelemetryQuery,
  ): Statement {
    const useReleaseColumnFallback: boolean =
      query.versionAttributeKey === DEFAULT_CANARY_VERSION_ATTRIBUTE;

    const statement: Statement = useReleaseColumnFallback
      ? SQL`
          SELECT
            if(ifNull(release, '') != '', ifNull(release, ''), attributes[${{
              type: TableColumnType.Text,
              value: query.versionAttributeKey,
            }}]) AS cohortVersion,
            count() AS exceptionCount
          FROM ${AnalyticsTableName.ExceptionInstance}
          WHERE projectId = ${{
            type: TableColumnType.ObjectID,
            value: query.projectId,
          }}
            AND primaryEntityId = ${{
              type: TableColumnType.ObjectID,
              value: query.serviceId,
            }}
            AND time >= ${{
              type: TableColumnType.DateTime64,
              value: query.startTime,
            }}
            AND time < ${{
              type: TableColumnType.DateTime64,
              value: query.endTime,
            }}
            AND retentionDate >= now()
            AND (
              ifNull(release, '') IN (${{
                type: TableColumnType.Text,
                value: new Includes([
                  query.baselineVersion,
                  query.canaryVersion,
                ]),
              }})
              OR attributes[${{
                type: TableColumnType.Text,
                value: query.versionAttributeKey,
              }}] IN (${{
                type: TableColumnType.Text,
                value: new Includes([
                  query.baselineVersion,
                  query.canaryVersion,
                ]),
              }})
            )`
      : SQL`
          SELECT
            attributes[${{
              type: TableColumnType.Text,
              value: query.versionAttributeKey,
            }}] AS cohortVersion,
            count() AS exceptionCount
          FROM ${AnalyticsTableName.ExceptionInstance}
          WHERE projectId = ${{
            type: TableColumnType.ObjectID,
            value: query.projectId,
          }}
            AND primaryEntityId = ${{
              type: TableColumnType.ObjectID,
              value: query.serviceId,
            }}
            AND time >= ${{
              type: TableColumnType.DateTime64,
              value: query.startTime,
            }}
            AND time < ${{
              type: TableColumnType.DateTime64,
              value: query.endTime,
            }}
            AND retentionDate >= now()
            AND attributes[${{
              type: TableColumnType.Text,
              value: query.versionAttributeKey,
            }}] IN (${{
              type: TableColumnType.Text,
              value: new Includes([query.baselineVersion, query.canaryVersion]),
            }})`;

    // Count only original occurrences, excluding duplicate crash reports (#9923).
    statement.append(` AND ${EXCEPTION_ORIGINALS_SQL}`);
    statement.append(" GROUP BY cohortVersion");
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: CANARY_QUERY_TIME_LIMIT_SECONDS,
        timeoutOverflowMode: "throw",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  public static buildMetricCohortStatement(
    query: CanaryCohortTelemetryQuery & { metricSpec: CanaryCustomMetricSpec },
  ): Statement {
    const aggExpr: string = buildMetricAggregationExpression(
      query.metricSpec.aggregation,
    );

    const statement: Statement = SQL`
      SELECT
        attributes[${{
          type: TableColumnType.Text,
          value: query.versionAttributeKey,
        }}] AS cohortVersion,
        intDiv(toUnixTimestamp(time), ${{
          type: TableColumnType.Number,
          value: query.bucketSizeInSeconds,
        }}) * ${{
          type: TableColumnType.Number,
          value: query.bucketSizeInSeconds,
        }} AS bucketEpoch, `;

    statement.append(`${aggExpr} AS metricPointValue`);

    statement.append(
      SQL`
      FROM ${AnalyticsTableName.Metric}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: query.projectId,
      }}
        AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: query.serviceId,
        }}
        AND name = ${{
          type: TableColumnType.Text,
          value: query.metricSpec.metricName,
        }}
        AND time >= ${{
          type: TableColumnType.DateTime64,
          value: query.startTime,
        }}
        AND time < ${{
          type: TableColumnType.DateTime64,
          value: query.endTime,
        }}
        AND retentionDate >= now()
        AND attributes[${{
          type: TableColumnType.Text,
          value: query.versionAttributeKey,
        }}] IN (${{
          type: TableColumnType.Text,
          value: new Includes([query.baselineVersion, query.canaryVersion]),
        }})`,
    );

    // Exclude Prometheus stale markers that carry no recorded value (#11647).
    statement.append(` AND ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}`);

    if (query.metricSpec.attributeFilters) {
      const sortedKeys: Array<string> = Object.keys(
        query.metricSpec.attributeFilters,
      ).sort();

      for (const filterKey of sortedKeys) {
        const filterValue: string =
          query.metricSpec.attributeFilters[filterKey]!;
        statement.append(
          SQL` AND attributes[${{
            type: TableColumnType.Text,
            value: filterKey,
          }}] = ${{
            type: TableColumnType.Text,
            value: filterValue,
          }}`,
        );
      }
    }

    statement.append(
      " GROUP BY cohortVersion, bucketEpoch ORDER BY bucketEpoch ASC",
    );
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: CANARY_QUERY_TIME_LIMIT_SECONDS,
        timeoutOverflowMode: "throw",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  public async readSpanCohortTelemetry(
    query: CanaryCohortTelemetryQuery,
  ): Promise<CanarySpanCohortSnapshot> {
    const statement: Statement =
      ClickHouseCanaryTelemetryReader.buildSpanCohortStatement(query);
    const result: Results = await SpanService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const rows: Array<JSONObject> = response.data || [];

    const snapshot: CanarySpanCohortSnapshot = {
      baselineTotalSpans: 0,
      baselineErrorSpans: 0,
      canaryTotalSpans: 0,
      canaryErrorSpans: 0,
      baselineP50Ms: [],
      canaryP50Ms: [],
      baselineP95Ms: [],
      canaryP95Ms: [],
      baselineP99Ms: [],
      canaryP99Ms: [],
    };

    for (const row of rows) {
      const version: string = String(row["cohortVersion"] ?? "");
      const spanCount: number = toNonNegativeCount(row["spanCount"]);
      const errorSpanCount: number = Math.min(
        spanCount,
        toNonNegativeCount(row["errorSpanCount"]),
      );
      const p50: number | null = toFiniteNumberOrNull(row["p50Ms"]);
      const p95: number | null = toFiniteNumberOrNull(row["p95Ms"]);
      const p99: number | null = toFiniteNumberOrNull(row["p99Ms"]);

      if (version === query.baselineVersion) {
        snapshot.baselineTotalSpans += spanCount;
        snapshot.baselineErrorSpans += errorSpanCount;

        if (spanCount > 0) {
          if (p50 !== null) {
            snapshot.baselineP50Ms.push(p50);
          }

          if (p95 !== null) {
            snapshot.baselineP95Ms.push(p95);
          }

          if (p99 !== null) {
            snapshot.baselineP99Ms.push(p99);
          }
        }
      } else if (version === query.canaryVersion) {
        snapshot.canaryTotalSpans += spanCount;
        snapshot.canaryErrorSpans += errorSpanCount;

        if (spanCount > 0) {
          if (p50 !== null) {
            snapshot.canaryP50Ms.push(p50);
          }

          if (p95 !== null) {
            snapshot.canaryP95Ms.push(p95);
          }

          if (p99 !== null) {
            snapshot.canaryP99Ms.push(p99);
          }
        }
      }
    }

    return snapshot;
  }

  public async readExceptionCohortTelemetry(
    query: CanaryCohortTelemetryQuery,
  ): Promise<CanaryExceptionCohortSnapshot> {
    const statement: Statement =
      ClickHouseCanaryTelemetryReader.buildExceptionCohortStatement(query);
    const result: Results =
      await ExceptionInstanceService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const rows: Array<JSONObject> = response.data || [];

    let baselineExceptionCount: number = 0;
    let canaryExceptionCount: number = 0;

    for (const row of rows) {
      const version: string = String(row["cohortVersion"] ?? "");
      const count: number = toNonNegativeCount(row["exceptionCount"]);

      if (version === query.baselineVersion) {
        baselineExceptionCount += count;
      } else if (version === query.canaryVersion) {
        canaryExceptionCount += count;
      }
    }

    return {
      baselineExceptionCount,
      canaryExceptionCount,
    };
  }

  public async readMetricCohortTelemetry(
    query: CanaryCohortTelemetryQuery & { metricSpec: CanaryCustomMetricSpec },
  ): Promise<CanaryMetricCohortSnapshot> {
    const statement: Statement =
      ClickHouseCanaryTelemetryReader.buildMetricCohortStatement(query);
    const result: Results = await MetricService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const rows: Array<JSONObject> = response.data || [];

    const baselineValues: Array<number> = [];
    const canaryValues: Array<number> = [];

    for (const row of rows) {
      const version: string = String(row["cohortVersion"] ?? "");
      const pointValue: number | null = toFiniteNumberOrNull(
        row["metricPointValue"],
      );

      if (pointValue === null) {
        continue;
      }

      if (version === query.baselineVersion) {
        baselineValues.push(pointValue);
      } else if (version === query.canaryVersion) {
        canaryValues.push(pointValue);
      }
    }

    return {
      baselineValues,
      canaryValues,
    };
  }
}

export default class CanaryEvaluationService {
  private static readonly defaultReader: CanaryTelemetryReader =
    new ClickHouseCanaryTelemetryReader();

  public static resolveBucketSizeInSeconds(
    startTime: Date,
    endTime: Date,
    requestedBucketSizeInSeconds?: number | undefined,
  ): number {
    if (requestedBucketSizeInSeconds !== undefined) {
      if (
        !Number.isInteger(requestedBucketSizeInSeconds) ||
        requestedBucketSizeInSeconds < MIN_CANARY_BUCKET_SIZE_SECONDS ||
        requestedBucketSizeInSeconds > MAX_CANARY_BUCKET_SIZE_SECONDS
      ) {
        throw new BadDataException(
          `Send bucketSizeInSeconds as a whole number from ${MIN_CANARY_BUCKET_SIZE_SECONDS} to ${MAX_CANARY_BUCKET_SIZE_SECONDS}.`,
        );
      }

      return requestedBucketSizeInSeconds;
    }

    const windowSeconds: number = Math.max(
      1,
      (endTime.getTime() - startTime.getTime()) / 1000,
    );
    const ideal: number = Math.round(windowSeconds / TARGET_CANARY_BUCKETS);

    return Math.max(
      MIN_CANARY_BUCKET_SIZE_SECONDS,
      Math.min(MAX_DEFAULT_BUCKET_SIZE_SECONDS, ideal),
    );
  }

  public static validateRequest(request: CanaryEvaluationRequest): {
    baselineVersion: string;
    canaryVersion: string;
    versionAttributeKey: string;
    bucketSizeInSeconds: number;
    metricSpecs: Array<CanaryCustomMetricSpec>;
  } {
    if (!request.projectId || !request.projectId.toString().trim()) {
      throw new BadDataException(
        "A canary evaluation needs the project it belongs to.",
      );
    }

    if (!request.serviceId || !request.serviceId.toString().trim()) {
      throw new BadDataException(
        "A canary evaluation needs the service whose canary it compares.",
      );
    }

    const baselineVersion: string = (request.baselineVersion || "").trim();
    const canaryVersion: string = (request.canaryVersion || "").trim();

    if (
      !baselineVersion ||
      baselineVersion.length > SLO_RELEASE_CHECK_MAX_VERSION_LENGTH
    ) {
      throw new BadDataException(
        `Send the baseline's version as baselineVersion, at most ${SLO_RELEASE_CHECK_MAX_VERSION_LENGTH} characters long.`,
      );
    }

    if (
      !canaryVersion ||
      canaryVersion.length > SLO_RELEASE_CHECK_MAX_VERSION_LENGTH
    ) {
      throw new BadDataException(
        `Send the canary's version as canaryVersion, at most ${SLO_RELEASE_CHECK_MAX_VERSION_LENGTH} characters long.`,
      );
    }

    if (baselineVersion === canaryVersion) {
      throw new BadDataException(
        "The baseline and the canary are the same version. Send two different versions as baselineVersion and canaryVersion.",
      );
    }

    if (
      !(request.startTime instanceof Date) ||
      !(request.endTime instanceof Date) ||
      Number.isNaN(request.startTime.getTime()) ||
      Number.isNaN(request.endTime.getTime())
    ) {
      throw new BadDataException(
        "Valid startTime and endTime dates are required.",
      );
    }

    const windowMs: number =
      request.endTime.getTime() - request.startTime.getTime();

    if (windowMs <= 0) {
      throw new BadDataException(
        "The evaluation window ends before it starts. Send an endTime after its startTime.",
      );
    }

    if (windowMs > MAX_CANARY_WINDOW_MS) {
      throw new BadDataException(
        "Canary evaluation window cannot exceed 24 hours.",
      );
    }

    const versionAttributeKey: string = (
      request.versionAttributeKey ?? DEFAULT_CANARY_VERSION_ATTRIBUTE
    ).trim();

    if (
      !versionAttributeKey ||
      versionAttributeKey.length > MAX_CANARY_ATTRIBUTE_KEY_LENGTH ||
      !ATTRIBUTE_KEY_PATTERN.test(versionAttributeKey)
    ) {
      throw new BadDataException(
        `Send versionAttributeKey as an attribute key of at most ${MAX_CANARY_ATTRIBUTE_KEY_LENGTH} letters, digits, dots, underscores, colons, slashes and hyphens.`,
      );
    }

    const bucketSizeInSeconds: number =
      CanaryEvaluationService.resolveBucketSizeInSeconds(
        request.startTime,
        request.endTime,
        request.bucketSizeInSeconds,
      );

    const metricSpecs: Array<CanaryCustomMetricSpec> = [
      ...(request.includeDefaultSaturationMetrics
        ? DEFAULT_SATURATION_METRIC_SPECS
        : []),
      ...(request.saturationMetrics || []),
      ...(request.customMetrics || []),
    ];

    if (metricSpecs.length > MAX_CANARY_CUSTOM_METRICS) {
      throw new BadDataException(
        `At most ${MAX_CANARY_CUSTOM_METRICS} custom and saturation metrics may be evaluated at once.`,
      );
    }

    const seenIds: Set<string> = new Set<string>(
      Object.values(DefaultCanaryMetricId),
    );

    for (const spec of metricSpecs) {
      if (!spec.id || !spec.id.trim()) {
        throw new BadDataException("Each custom metric must have an id.");
      }

      if (!spec.metricName || !spec.metricName.trim()) {
        throw new BadDataException(
          `Custom metric "${spec.id}" must specify a metricName.`,
        );
      }

      if (seenIds.has(spec.id)) {
        throw new BadDataException(`Duplicate canary metric id "${spec.id}".`);
      }

      seenIds.add(spec.id);

      if (spec.attributeFilters) {
        for (const key of Object.keys(spec.attributeFilters)) {
          if (
            !key ||
            key.length > MAX_CANARY_ATTRIBUTE_KEY_LENGTH ||
            !ATTRIBUTE_KEY_PATTERN.test(key)
          ) {
            throw new BadDataException(
              `Invalid attribute filter key "${key}" on custom metric "${spec.id}".`,
            );
          }
        }
      }
    }

    return {
      baselineVersion,
      canaryVersion,
      versionAttributeKey,
      bucketSizeInSeconds,
      metricSpecs,
    };
  }

  public static async evaluate(
    request: CanaryEvaluationRequest,
    reader: CanaryTelemetryReader = CanaryEvaluationService.defaultReader,
  ): Promise<CanaryEvaluationReport> {
    const validated: {
      baselineVersion: string;
      canaryVersion: string;
      versionAttributeKey: string;
      bucketSizeInSeconds: number;
      metricSpecs: Array<CanaryCustomMetricSpec>;
    } = CanaryEvaluationService.validateRequest(request);

    const query: CanaryCohortTelemetryQuery = {
      projectId: request.projectId,
      serviceId: request.serviceId,
      baselineVersion: validated.baselineVersion,
      canaryVersion: validated.canaryVersion,
      startTime: request.startTime,
      endTime: request.endTime,
      versionAttributeKey: validated.versionAttributeKey,
      bucketSizeInSeconds: validated.bucketSizeInSeconds,
    };

    const overrides: Partial<
      Record<DefaultCanaryMetricId, CanaryMetricRuleOverrides>
    > = request.metricOverrides || {};

    const exceptionMetricEnabled: boolean =
      overrides[DefaultCanaryMetricId.ExceptionRate]?.enabled !== false;

    const [spanSnapshot, exceptionSnapshot, customSnapshots]: [
      CanarySpanCohortSnapshot,
      CanaryExceptionCohortSnapshot,
      Array<CanaryMetricCohortSnapshot>,
    ] = await Promise.all([
      reader.readSpanCohortTelemetry(query),
      exceptionMetricEnabled
        ? reader.readExceptionCohortTelemetry(query)
        : Promise.resolve({
            baselineExceptionCount: 0,
            canaryExceptionCount: 0,
          }),
      Promise.all(
        validated.metricSpecs.map(
          (
            metricSpec: CanaryCustomMetricSpec,
          ): Promise<CanaryMetricCohortSnapshot> => {
            return reader.readMetricCohortTelemetry({
              ...query,
              metricSpec,
            });
          },
        ),
      ),
    ]);

    const metricInputs: Array<CanaryMetricInput> = [];

    const errorOverride: CanaryMetricRuleOverrides | undefined =
      overrides[DefaultCanaryMetricId.ErrorRate];

    if (errorOverride?.enabled !== false) {
      metricInputs.push({
        id: DefaultCanaryMetricId.ErrorRate,
        name: "Error Rate",
        kind: CanaryMetricKind.Rate,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: errorOverride?.weight ?? 30,
        critical: errorOverride?.critical ?? true,
        alpha: errorOverride?.alpha,
        minEffectSize: errorOverride?.minEffectSize,
        minRelativeShift: errorOverride?.minRelativeShift,
        minAbsoluteShift: errorOverride?.minAbsoluteShift,
        minSampleSize: errorOverride?.minSampleSize ?? 30,
        baseline: {
          events: spanSnapshot.baselineErrorSpans,
          total: spanSnapshot.baselineTotalSpans,
        },
        canary: {
          events: spanSnapshot.canaryErrorSpans,
          total: spanSnapshot.canaryTotalSpans,
        },
      });
    }

    const exceptionOverride: CanaryMetricRuleOverrides | undefined =
      overrides[DefaultCanaryMetricId.ExceptionRate];

    if (exceptionOverride?.enabled !== false) {
      metricInputs.push({
        id: DefaultCanaryMetricId.ExceptionRate,
        name: "Exception Rate",
        kind: CanaryMetricKind.Rate,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: exceptionOverride?.weight ?? 20,
        critical: exceptionOverride?.critical ?? true,
        alpha: exceptionOverride?.alpha,
        minEffectSize: exceptionOverride?.minEffectSize,
        minRelativeShift: exceptionOverride?.minRelativeShift,
        minAbsoluteShift: exceptionOverride?.minAbsoluteShift,
        minSampleSize: exceptionOverride?.minSampleSize ?? 30,
        baseline: {
          events: exceptionSnapshot.baselineExceptionCount,
          total: spanSnapshot.baselineTotalSpans,
        },
        canary: {
          events: exceptionSnapshot.canaryExceptionCount,
          total: spanSnapshot.canaryTotalSpans,
        },
      });
    }

    const latencyDefs: Array<{
      id: DefaultCanaryMetricId;
      name: string;
      weight: number;
      minAbsoluteShift: number;
      baseline: Array<number>;
      canary: Array<number>;
    }> = [
      {
        id: DefaultCanaryMetricId.LatencyP50,
        name: "Latency p50",
        weight: 10,
        minAbsoluteShift: 2,
        baseline: spanSnapshot.baselineP50Ms,
        canary: spanSnapshot.canaryP50Ms,
      },
      {
        id: DefaultCanaryMetricId.LatencyP95,
        name: "Latency p95",
        weight: 15,
        minAbsoluteShift: 5,
        baseline: spanSnapshot.baselineP95Ms,
        canary: spanSnapshot.canaryP95Ms,
      },
      {
        id: DefaultCanaryMetricId.LatencyP99,
        name: "Latency p99",
        weight: 25,
        minAbsoluteShift: 10,
        baseline: spanSnapshot.baselineP99Ms,
        canary: spanSnapshot.canaryP99Ms,
      },
    ];

    for (const def of latencyDefs) {
      const override: CanaryMetricRuleOverrides | undefined = overrides[def.id];

      if (override?.enabled === false) {
        continue;
      }

      metricInputs.push({
        id: def.id,
        name: def.name,
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: override?.weight ?? def.weight,
        critical: override?.critical ?? false,
        alpha: override?.alpha,
        minEffectSize: override?.minEffectSize,
        minRelativeShift: override?.minRelativeShift,
        minAbsoluteShift: override?.minAbsoluteShift ?? def.minAbsoluteShift,
        minSampleSize: override?.minSampleSize ?? 10,
        statisticalTest: override?.statisticalTest,
        outlierFilter: override?.outlierFilter,
        unit: "ms",
        baseline: def.baseline,
        canary: def.canary,
      });
    }

    validated.metricSpecs.forEach(
      (spec: CanaryCustomMetricSpec, index: number): void => {
        const snapshot: CanaryMetricCohortSnapshot = customSnapshots[index]!;

        metricInputs.push({
          id: spec.id,
          name: spec.name,
          kind: CanaryMetricKind.SampleSeries,
          direction: spec.direction,
          weight: spec.weight ?? 10,
          critical: spec.critical ?? false,
          alpha: spec.alpha,
          minEffectSize: spec.minEffectSize,
          minRelativeShift: spec.minRelativeShift,
          minAbsoluteShift: spec.minAbsoluteShift,
          minSampleSize: spec.minSampleSize ?? 10,
          statisticalTest: spec.statisticalTest,
          outlierFilter: spec.outlierFilter,
          unit: spec.unit,
          baseline: snapshot.baselineValues,
          canary: snapshot.canaryValues,
        });
      },
    );

    const analysis: CanaryAnalysisResult = CanaryAnalyzer.evaluate(
      metricInputs,
      request.analyzerConfig,
    );

    return {
      projectId: request.projectId.toString(),
      serviceId: request.serviceId.toString(),
      baselineVersion: validated.baselineVersion,
      canaryVersion: validated.canaryVersion,
      versionAttributeKey: validated.versionAttributeKey,
      startTime: request.startTime,
      endTime: request.endTime,
      bucketSizeInSeconds: validated.bucketSizeInSeconds,
      cohortTraffic: {
        baselineSpanCount: spanSnapshot.baselineTotalSpans,
        canarySpanCount: spanSnapshot.canaryTotalSpans,
        baselineErrorSpanCount: spanSnapshot.baselineErrorSpans,
        canaryErrorSpanCount: spanSnapshot.canaryErrorSpans,
        baselineExceptionCount: exceptionSnapshot.baselineExceptionCount,
        canaryExceptionCount: exceptionSnapshot.canaryExceptionCount,
      },
      analysis,
    };
  }
}
