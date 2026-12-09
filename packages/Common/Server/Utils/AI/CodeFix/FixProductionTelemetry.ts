import { SpanStatus } from "../../../../Models/AnalyticsModels/Span";
import { TelemetryFixSignal } from "../../../../Types/AI/FixProductionBaseline";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  LOG_INSIGHT_FAILED_SAMPLE_SIZE,
  LOG_INSIGHT_NOISY_PATTERN_ROWS,
  LOG_INSIGHT_NOISY_SAMPLE_SIZE,
} from "../../../../Utils/Logs/LogInsight";
import {
  METRIC_NAME_ID_PATTERN,
  METRIC_NAME_ID_PLACEHOLDER,
} from "../../../../Utils/Metrics/MetricInsight";
import {
  DbJSONResponse,
  Results,
} from "../../../Services/AnalyticsDatabaseService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../../Services/ExceptionInstanceService";
import LogAggregationService, {
  DEFAULT_ERROR_LOG_SEVERITIES,
  ServiceLogPatterns,
} from "../../../Services/LogAggregationService";
import LogService from "../../../Services/LogService";
import MetricService from "../../../Services/MetricService";
import SpanService from "../../../Services/SpanService";
import TraceAggregationService, {
  TraceAnalyticsTableRow,
} from "../../../Services/TraceAggregationService";
import { appendAttributeFilters } from "../../AnalyticsDatabase/AttributeFilterStatement";
import { getQuerySettings } from "../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import { buildLogErrorPatternExpression } from "../../Telemetry/LogErrorPatternSql";
import TelemetryReadScopeUtil from "../../Telemetry/TelemetryReadScope";
import LogProblemDetector from "../SRE/Insights/Detectors/LogProblemDetector";
import {
  MissingStackTraceMeasure,
  OperationFailureMeasure,
} from "./FixProductionVerdict";
import { LogMeasure } from "./LogFixVerdict";
import { MetricMeasure } from "./MetricFixVerdict";
import { PerformanceMeasure } from "./PerformanceFixVerdict";
import {
  TelemetryArrival,
  TelemetryArrivalKind,
  TelemetrySignalCounts,
} from "./TelemetryFixVerdict";

/*
 * What the production checks read of a service's spans and logs
 * (PerformanceFixWatch, TelemetryFixWatch): how many it sent, the p99 of an
 * operation, which of a fix's texts it carried - over a window, and in one
 * version when asked.
 *
 * Read as the system, every read pinned to its project and held to a time
 * limit it stops at with an error (never 'break', whose answer is partial
 * and looks whole): a check that could not read is checked again next
 * time, never decided on half a picture.
 */

// The resource attribute a service's telemetry names its version in.
export const SERVICE_VERSION_ATTRIBUTE: string = "resource.service.version";

// How long one read may run, in seconds.
export const FIX_TELEMETRY_READ_SECONDS: number = 30;

// The most texts one read answers with.
const MAX_TEXTS_READ: number = 500;

// One stretch of a service's (or, without one, a project's) telemetry.
export interface FixTelemetryWindow {
  projectId: ObjectID;
  // None reads the whole project.
  serviceId?: ObjectID | undefined;
  from: Date;
  to: Date;
  // Only telemetry that names this version (SERVICE_VERSION_ATTRIBUTE).
  version?: string | undefined;
}

interface TelemetryTable {
  name: string;
  timeColumn: string;
}

const SPAN_TABLE: TelemetryTable = {
  name: AnalyticsTableName.Span,
  timeColumn: "startTime",
};

const LOG_TABLE: TelemetryTable = {
  name: AnalyticsTableName.Log,
  timeColumn: "time",
};

const METRIC_TABLE: TelemetryTable = {
  name: AnalyticsTableName.Metric,
  timeColumn: "time",
};

const EXCEPTION_TABLE: TelemetryTable = {
  name: AnalyticsTableName.ExceptionInstance,
  timeColumn: "time",
};

// Where each kind of arrival is looked for, by what the fix improves.
export const ARRIVAL_KINDS_BY_SIGNAL: Record<
  TelemetryFixSignal,
  Array<TelemetryArrivalKind>
> = {
  [TelemetryFixSignal.Spans]: [
    TelemetryArrivalKind.SpanName,
    TelemetryArrivalKind.SpanAttribute,
  ],
  [TelemetryFixSignal.Logs]: [
    TelemetryArrivalKind.LogAttribute,
    TelemetryArrivalKind.LogBody,
  ],
};

export default class FixProductionTelemetry {
  /*
   * Whether the service's spans or logs name this version in the window -
   * what a deploy's version must pass before telemetry is read by it. A
   * deploy can name a version the service never reports (a pipeline's
   * "2.3.2" beside an SDK's "v2.3.2", or none), and read by it, the
   * deployed fix would look silent.
   */
  @CaptureSpan()
  public static async reportsVersion(
    window: FixTelemetryWindow & { serviceId: ObjectID; version: string },
  ): Promise<boolean> {
    for (const table of [SPAN_TABLE, LOG_TABLE]) {
      if (
        (await FixProductionTelemetry.readCount(
          FixProductionTelemetry.buildExistsStatement(table, window),
          table,
        )) > 0
      ) {
        return true;
      }
    }

    return false;
  }

  // The spans and logs sent in the window: only the signals asked for.
  @CaptureSpan()
  public static async countSignals(
    window: FixTelemetryWindow,
    signals: Array<TelemetryFixSignal>,
  ): Promise<TelemetrySignalCounts> {
    const [spans, logs]: [number, number] = await Promise.all([
      signals.includes(TelemetryFixSignal.Spans)
        ? FixProductionTelemetry.readCount(
            FixProductionTelemetry.buildCountStatement(SPAN_TABLE, window),
            SPAN_TABLE,
          )
        : Promise.resolve(0),
      signals.includes(TelemetryFixSignal.Logs)
        ? FixProductionTelemetry.readCount(
            FixProductionTelemetry.buildCountStatement(LOG_TABLE, window),
            LOG_TABLE,
          )
        : Promise.resolve(0),
    ]);

    return { spans, logs };
  }

  /*
   * An operation's spans in the window and their p99 - every span of the
   * service when no operation is named.
   */
  @CaptureSpan()
  public static async measureLatency(
    window: FixTelemetryWindow & {
      serviceId: ObjectID;
      spanName?: string | undefined;
    },
  ): Promise<PerformanceMeasure> {
    const minutes: number = Math.max(
      1,
      Math.ceil((window.to.getTime() - window.from.getTime()) / (60 * 1000)),
    );

    const rows: Array<TraceAnalyticsTableRow> =
      await TraceAggregationService.getAnalyticsTable({
        projectId: window.projectId,
        startTime: window.from,
        endTime: window.to,
        bucketSizeInMinutes: minutes,
        chartType: "table",
        metric: "p99Duration",
        groupBy: ["primaryEntityId"],
        serviceIds: [window.serviceId],
        ...(window.spanName ? { spanNames: [window.spanName] } : {}),
        ...(window.version
          ? { attributes: { [SERVICE_VERSION_ATTRIBUTE]: window.version } }
          : {}),
        limit: 1,
      });

    return {
      spanCount: rows[0]?.count || 0,
      p99Ms: rows[0]?.p99DurationMs || 0,
    };
  }

  /*
   * An operation's total and failed span counts in the window (for
   * TraceFailingOperation verification).
   */
  @CaptureSpan()
  public static async measureOperationFailure(
    window: FixTelemetryWindow & {
      serviceId: ObjectID;
      spanName: string;
    },
  ): Promise<OperationFailureMeasure> {
    const minutes: number = Math.max(
      1,
      Math.ceil((window.to.getTime() - window.from.getTime()) / (60 * 1000)),
    );

    const rows: Array<TraceAnalyticsTableRow> =
      await TraceAggregationService.getAnalyticsTable({
        projectId: window.projectId,
        startTime: window.from,
        endTime: window.to,
        bucketSizeInMinutes: minutes,
        chartType: "table",
        metric: "count",
        groupBy: ["primaryEntityId"],
        serviceIds: [window.serviceId],
        spanNames: [window.spanName],
        ...(window.version
          ? { attributes: { [SERVICE_VERSION_ATTRIBUTE]: window.version } }
          : {}),
        limit: 1,
      });

    return {
      spanCount: rows[0]?.count || 0,
      failedSpanCount: rows[0]?.errorCount || 0,
    };
  }

  /*
   * Total exception occurrences and how many carried a non-empty stack trace
   * for one service over a window (for ExceptionMissingStackTrace).
   */
  @CaptureSpan()
  public static async measureServiceStackTraces(
    window: FixTelemetryWindow & { serviceId: ObjectID },
  ): Promise<MissingStackTraceMeasure> {
    const rows: Array<JSONObject> = await FixProductionTelemetry.read(
      FixProductionTelemetry.buildServiceStackTracesStatement(window),
      EXCEPTION_TABLE,
    );

    return {
      totalCount: Number(rows[0]?.["totalCnt"] || 0),
      withStackTraceCount: Number(rows[0]?.["withStackCnt"] || 0),
    };
  }

  public static buildServiceStackTracesStatement(
    window: FixTelemetryWindow & { serviceId: ObjectID },
  ): Statement {
    const statement: Statement = SQL`SELECT count() AS totalCnt, countIf(notEmpty(trimBoth(ifNull(stackTrace, '')))) AS withStackCnt FROM ${EXCEPTION_TABLE.name} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: window.projectId,
    }} AND time >= ${{
      type: TableColumnType.Date,
      value: window.from,
    }} AND time <= ${{
      type: TableColumnType.Date,
      value: window.to,
    }} AND retentionDate >= now() AND primaryEntityId = ${{
      type: TableColumnType.ObjectID,
      value: window.serviceId,
    }}`;

    statement.append(` AND ${EXCEPTION_ORIGINALS_SQL}`);

    if (window.version) {
      statement.append(
        SQL` AND release = ${{
          type: TableColumnType.Text,
          value: window.version,
        }}`,
      );
    }

    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  /*
   * Error/Fatal log occurrences matching an error pattern (or searchText),
   * or all Error/Fatal logs for an ErrorLogSpike check.
   */
  @CaptureSpan()
  public static async measureErrorLogs(
    window: FixTelemetryWindow & {
      searchText?: string | undefined;
      pattern?: string | undefined;
    },
  ): Promise<LogMeasure> {
    const rows: Array<JSONObject> = await FixProductionTelemetry.read(
      FixProductionTelemetry.buildErrorLogsStatement(window),
      LOG_TABLE,
    );
    const matchedCount: number = Number(rows[0]?.["cnt"] || 0);

    return { matchedCount, totalCount: matchedCount };
  }

  public static buildErrorLogsStatement(
    window: FixTelemetryWindow & {
      searchText?: string | undefined;
      pattern?: string | undefined;
    },
  ): Statement {
    const statement: Statement = SQL`SELECT count() AS cnt FROM ${LOG_TABLE.name}`;

    FixProductionTelemetry.appendWindow(statement, LOG_TABLE, window);
    statement.append(
      SQL` AND severityText IN (${{
        type: TableColumnType.Text,
        value: new Includes([...DEFAULT_ERROR_LOG_SEVERITIES]),
      }})`,
    );

    if (window.searchText) {
      statement.append(
        SQL` AND position(ifNull(body, ''), ${{
          type: TableColumnType.Text,
          value: window.searchText,
        }}) > 0`,
      );
    } else if (window.pattern) {
      statement.append(" AND ");
      statement.append(buildLogErrorPatternExpression());
      statement.append(
        SQL` = ${{
          type: TableColumnType.Text,
          value: window.pattern,
        }}`,
      );
    }

    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  /*
   * Matching lines and total lines for a noisy log pattern in a service.
   * Uses a single scan when searchText is available (which supports version
   * filtering), falling back to sampled pattern grouping otherwise.
   */
  @CaptureSpan()
  public static async measureNoisyLog(
    window: FixTelemetryWindow & {
      serviceId: ObjectID;
      searchText?: string | undefined;
      pattern?: string | undefined;
    },
  ): Promise<LogMeasure> {
    if (window.searchText) {
      const rows: Array<JSONObject> = await FixProductionTelemetry.read(
        FixProductionTelemetry.buildNoisyLogStatement({
          ...window,
          searchText: window.searchText,
        }),
        LOG_TABLE,
      );

      return {
        matchedCount: Number(rows[0]?.["matchedCnt"] || 0),
        totalCount: Number(rows[0]?.["totalCnt"] || 0),
      };
    }

    const sample: ServiceLogPatterns =
      await LogAggregationService.getServiceLogPatterns({
        projectId: window.projectId,
        serviceId: window.serviceId,
        startTime: window.from,
        endTime: window.to,
        sampleSize: LOG_INSIGHT_NOISY_SAMPLE_SIZE,
        limit: Math.max(LOG_INSIGHT_NOISY_PATTERN_ROWS, 50),
      });

    let matchedCount: number = 0;

    if (window.pattern) {
      for (const item of sample.patterns) {
        if (
          LogProblemDetector.sanitizePattern(item.pattern) === window.pattern
        ) {
          matchedCount += item.count;
        }
      }
    }

    return {
      matchedCount,
      totalCount: sample.sampledLogCount,
    };
  }

  public static buildNoisyLogStatement(
    window: FixTelemetryWindow & {
      serviceId: ObjectID;
      searchText: string;
    },
  ): Statement {
    const statement: Statement = SQL`SELECT count() AS totalCnt, countIf(position(ifNull(body, ''), ${{
      type: TableColumnType.Text,
      value: window.searchText,
    }}) > 0) AS matchedCnt FROM ${LOG_TABLE.name}`;

    FixProductionTelemetry.appendWindow(statement, LOG_TABLE, window);
    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  /*
   * Total logs and logs carrying a non-empty traceId for a service (for
   * LogMissingLogging / NoTraceContext).
   */
  @CaptureSpan()
  public static async measureLogTraceContext(
    window: FixTelemetryWindow & { serviceId: ObjectID },
  ): Promise<LogMeasure> {
    const rows: Array<JSONObject> = await FixProductionTelemetry.read(
      FixProductionTelemetry.buildLogTraceContextStatement(window),
      LOG_TABLE,
    );

    return {
      matchedCount: Number(rows[0]?.["tracedCnt"] || 0),
      totalCount: Number(rows[0]?.["totalCnt"] || 0),
    };
  }

  public static buildLogTraceContextStatement(
    window: FixTelemetryWindow & { serviceId: ObjectID },
  ): Statement {
    const statement: Statement = SQL`SELECT count() AS totalCnt, countIf(ifNull(traceId, '') != '') AS tracedCnt FROM ${LOG_TABLE.name}`;

    FixProductionTelemetry.appendWindow(statement, LOG_TABLE, window);
    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  /*
   * Samples failed requests (distinct traceIds of Error spans) of an
   * operation and counts how many of those traces carry at least one log
   * line from the service (for LogMissingLogging / SilentFailures).
   */
  @CaptureSpan()
  public static async measureSilentFailures(
    window: FixTelemetryWindow & {
      serviceId: ObjectID;
      operationName: string;
    },
  ): Promise<LogMeasure> {
    const spanRows: Array<JSONObject> = await FixProductionTelemetry.read(
      FixProductionTelemetry.buildFailedTraceIdsStatement(window),
      SPAN_TABLE,
    );
    const traceIds: Array<string> = spanRows
      .map((row: JSONObject): string => {
        return String(row["traceId"] || "").trim();
      })
      .filter((id: string): boolean => {
        return id.length > 0;
      });

    if (traceIds.length === 0) {
      return { matchedCount: 0, totalCount: 0 };
    }

    const logCounts: Map<string, number> =
      await LogAggregationService.getServiceLogCountsByTrace({
        projectId: window.projectId,
        serviceId: window.serviceId,
        startTime: window.from,
        endTime: window.to,
        traceIds,
      });

    let loggedCount: number = 0;

    for (const traceId of traceIds) {
      if ((logCounts.get(traceId.toLowerCase()) || 0) > 0) {
        loggedCount++;
      }
    }

    return {
      matchedCount: loggedCount,
      totalCount: traceIds.length,
    };
  }

  public static buildFailedTraceIdsStatement(
    window: FixTelemetryWindow & {
      serviceId: ObjectID;
      operationName: string;
    },
  ): Statement {
    const statement: Statement = SQL`SELECT DISTINCT traceId FROM ${SPAN_TABLE.name}`;

    FixProductionTelemetry.appendWindow(statement, SPAN_TABLE, window);
    statement.append(
      SQL` AND name = ${{
        type: TableColumnType.Text,
        value: window.operationName,
      }} AND statusCode = ${{
        type: TableColumnType.Number,
        value: SpanStatus.Error,
      }} AND ifNull(traceId, '') != '' LIMIT ${{
        type: TableColumnType.Number,
        value: LOG_INSIGHT_FAILED_SAMPLE_SIZE,
      }}`,
    );
    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  /*
   * Counts distinct metric names of a service matching an id-collapsed name
   * pattern, alongside the service's total metric data points in the window
   * (for MetricHighCardinality / Name).
   */
  @CaptureSpan()
  public static async measureExplodedMetricNames(
    window: FixTelemetryWindow & {
      serviceId: ObjectID;
      namePattern: string;
    },
  ): Promise<MetricMeasure> {
    const rows: Array<JSONObject> = await FixProductionTelemetry.read(
      FixProductionTelemetry.buildExplodedMetricNamesStatement(window),
      METRIC_TABLE,
    );

    return {
      value: Number(rows[0]?.["matchingNames"] || 0),
      sampleCount: Number(rows[0]?.["totalPoints"] || 0),
    };
  }

  public static buildExplodedMetricNamesStatement(
    window: FixTelemetryWindow & {
      serviceId: ObjectID;
      namePattern: string;
    },
  ): Statement {
    const statement: Statement = SQL`SELECT count() AS totalPoints, uniqExactIf(name, replaceRegexpAll(lowerUTF8(name), ${{
      type: TableColumnType.Text,
      value: METRIC_NAME_ID_PATTERN,
    }}, ${{
      type: TableColumnType.Text,
      value: METRIC_NAME_ID_PLACEHOLDER,
    }}) = ${{
      type: TableColumnType.Text,
      value: window.namePattern.toLowerCase(),
    }}) AS matchingNames FROM ${METRIC_TABLE.name}`;

    FixProductionTelemetry.appendWindow(statement, METRIC_TABLE, window);
    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  /*
   * Counts metric data points emitted by a service in a window, optionally
   * filtered to metric names starting with any of the given prefixes (for
   * MetricMissingMetrics and MetricMissingRequestMetrics).
   */
  @CaptureSpan()
  public static async measureServiceMetrics(
    window: FixTelemetryWindow & {
      serviceId: ObjectID;
      namePrefixes?: ReadonlyArray<string> | undefined;
    },
  ): Promise<number> {
    const rows: Array<JSONObject> = await FixProductionTelemetry.read(
      FixProductionTelemetry.buildServiceMetricsStatement(window),
      METRIC_TABLE,
    );

    return Number(rows[0]?.["cnt"] || 0);
  }

  public static buildServiceMetricsStatement(
    window: FixTelemetryWindow & {
      serviceId: ObjectID;
      namePrefixes?: ReadonlyArray<string> | undefined;
    },
  ): Statement {
    const statement: Statement = SQL`SELECT count() AS cnt FROM ${METRIC_TABLE.name}`;

    FixProductionTelemetry.appendWindow(statement, METRIC_TABLE, window);

    if (window.namePrefixes && window.namePrefixes.length > 0) {
      statement.append(" AND (");
      window.namePrefixes.forEach((prefix: string, index: number): void => {
        if (index > 0) {
          statement.append(" OR ");
        }
        statement.append(
          SQL`startsWith(lowerUTF8(name), ${{
            type: TableColumnType.Text,
            value: prefix.toLowerCase(),
          }})`,
        );
      });
      statement.append(")");
    }

    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  /*
   * Mean value and sample count of a metric over a window (for MetricDrift).
   */
  @CaptureSpan()
  public static async measureMetricMean(
    window: FixTelemetryWindow & { metricName: string },
  ): Promise<MetricMeasure> {
    const rows: Array<JSONObject> = await FixProductionTelemetry.read(
      FixProductionTelemetry.buildMetricMeanStatement(window),
      METRIC_TABLE,
    );

    return {
      value: Number(rows[0]?.["meanVal"] || 0),
      sampleCount: Number(rows[0]?.["cnt"] || 0),
    };
  }

  public static buildMetricMeanStatement(
    window: FixTelemetryWindow & { metricName: string },
  ): Statement {
    const statement: Statement = SQL`SELECT avg(value) AS meanVal, count() AS cnt FROM ${METRIC_TABLE.name}`;

    FixProductionTelemetry.appendWindow(statement, METRIC_TABLE, window);
    statement.append(
      SQL` AND name = ${{
        type: TableColumnType.Text,
        value: window.metricName,
      }} AND value IS NOT NULL`,
    );
    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  /*
   * Which of the texts the window's telemetry carried, and as what: a span's
   * name, a span's attribute key, a log's attribute key, a log's whole body.
   * A text found as more than one is listed once, as the first.
   */
  @CaptureSpan()
  public static async findTexts(
    window: FixTelemetryWindow,
    kinds: Array<TelemetryArrivalKind>,
    texts: Array<string>,
  ): Promise<Array<TelemetryArrival>> {
    if (texts.length === 0 || kinds.length === 0) {
      return [];
    }

    const found: Array<Array<string>> = await Promise.all(
      kinds.map((kind: TelemetryArrivalKind): Promise<Array<string>> => {
        return FixProductionTelemetry.readTexts(
          FixProductionTelemetry.buildTextsStatement(kind, window, texts),
          FixProductionTelemetry.tableOf(kind),
        );
      }),
    );

    const arrivals: Array<TelemetryArrival> = [];
    const seen: Set<string> = new Set<string>();

    // In the fix's own order, so the summary names what it added first.
    for (const text of texts) {
      for (const [index, kind] of kinds.entries()) {
        if (!seen.has(text) && found[index]!.includes(text)) {
          seen.add(text);
          arrivals.push({ text, kind });
        }
      }
    }

    return arrivals;
  }

  public static buildCountStatement(
    table: TelemetryTable,
    window: FixTelemetryWindow,
  ): Statement {
    const statement: Statement = SQL`SELECT count() AS cnt FROM ${table.name}`;

    FixProductionTelemetry.appendWindow(statement, table, window);
    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  // One row is enough to know the version is reported.
  public static buildExistsStatement(
    table: TelemetryTable,
    window: FixTelemetryWindow,
  ): Statement {
    const statement: Statement = SQL`SELECT count() AS cnt FROM (SELECT 1 FROM ${table.name}`;

    FixProductionTelemetry.appendWindow(statement, table, window);
    statement.append(" LIMIT 1)");
    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  public static buildTextsStatement(
    kind: TelemetryArrivalKind,
    window: FixTelemetryWindow,
    texts: Array<string>,
  ): Statement {
    const table: TelemetryTable = FixProductionTelemetry.tableOf(kind);
    let statement: Statement;

    if (
      kind === TelemetryArrivalKind.SpanAttribute ||
      kind === TelemetryArrivalKind.LogAttribute
    ) {
      // attributeKeys is what idx_attribute_keys answers: granules without one are skipped.
      statement = SQL`SELECT arrayJoin(arrayIntersect(attributeKeys, ${{
        type: TableColumnType.ArrayText,
        value: texts,
      }})) AS text FROM ${table.name}`;
      FixProductionTelemetry.appendWindow(statement, table, window);
      statement.append(
        SQL` AND hasAny(attributeKeys, ${{
          type: TableColumnType.ArrayText,
          value: texts,
        }})`,
      );
    } else {
      const column: string =
        kind === TelemetryArrivalKind.SpanName ? "name" : "body";

      statement = SQL`SELECT ${column} AS text FROM ${table.name}`;
      FixProductionTelemetry.appendWindow(statement, table, window);
      statement.append(` AND ${column} IN (`);
      statement.append(
        SQL`${{
          type: TableColumnType.Text,
          value: new Includes(texts),
        }})`,
      );
    }

    statement.append(
      SQL` GROUP BY text LIMIT ${{
        type: TableColumnType.Number,
        value: MAX_TEXTS_READ,
      }}`,
    );
    statement.append(FixProductionTelemetry.settings());

    return statement;
  }

  private static tableOf(kind: TelemetryArrivalKind): TelemetryTable {
    return kind === TelemetryArrivalKind.SpanName ||
      kind === TelemetryArrivalKind.SpanAttribute
      ? SPAN_TABLE
      : LOG_TABLE;
  }

  // The project, the window, the service and the version.
  private static appendWindow(
    statement: Statement,
    table: TelemetryTable,
    window: FixTelemetryWindow,
  ): void {
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: window.projectId,
      }}`,
    );
    statement.append(` AND ${table.timeColumn} >= `);
    statement.append(
      SQL`${{
        type: TableColumnType.Date,
        value: window.from,
      }}`,
    );
    statement.append(` AND ${table.timeColumn} <= `);
    statement.append(
      SQL`${{
        type: TableColumnType.Date,
        value: window.to,
      }}`,
    );
    statement.append(" AND retentionDate >= now()");

    if (window.serviceId) {
      TelemetryReadScopeUtil.appendServiceFilter(statement, {
        serviceIds: [window.serviceId],
      });
    }

    if (window.version) {
      appendAttributeFilters({
        statement,
        attributes: { [SERVICE_VERSION_ATTRIBUTE]: window.version },
        // The key is this module's own.
        validateKey: (): void => {
          return undefined;
        },
      });
    }
  }

  private static settings(): string {
    return getQuerySettings({
      maxExecutionTimeInSeconds: FIX_TELEMETRY_READ_SECONDS,
      timeoutOverflowMode: "throw",
      boundScanMemory: true,
    });
  }

  private static async readCount(
    statement: Statement,
    table: TelemetryTable,
  ): Promise<number> {
    const rows: Array<JSONObject> = await FixProductionTelemetry.read(
      statement,
      table,
    );

    return Number(rows[0]?.["cnt"] || 0);
  }

  private static async readTexts(
    statement: Statement,
    table: TelemetryTable,
  ): Promise<Array<string>> {
    const rows: Array<JSONObject> = await FixProductionTelemetry.read(
      statement,
      table,
    );

    return rows
      .map((row: JSONObject): string => {
        return typeof row["text"] === "string" ? row["text"] : "";
      })
      .filter(Boolean);
  }

  private static async read(
    statement: Statement,
    table: TelemetryTable,
  ): Promise<Array<JSONObject>> {
    const service:
      | typeof SpanService
      | typeof LogService
      | typeof MetricService
      | typeof ExceptionInstanceService =
      table === SPAN_TABLE
        ? SpanService
        : table === METRIC_TABLE
          ? MetricService
          : table === EXCEPTION_TABLE
            ? ExceptionInstanceService
            : LogService;
    const result: Results = await service.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return response.data || [];
  }
}
