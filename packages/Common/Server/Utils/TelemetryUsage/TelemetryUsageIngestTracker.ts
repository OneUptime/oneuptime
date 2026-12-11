import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../Types/JSON";
import { KUBERNETES_COST_METRICS } from "../../../Types/Kubernetes/KubernetesCostMetrics";
import ObjectID from "../../../Types/ObjectID";
import { PRODUCT_ANALYTICS_DERIVED_METRICS } from "../../../Types/Rum/ProductAnalyticsEvents";
import { SESSION_REPLAY_SIGNAL_SESSIONS_METRIC } from "../../../Types/Rum/SessionReplaySignalMetric";
import {
  EXCEPTION_SOURCE_ATTRIBUTE,
  ExceptionSource,
} from "../../../Types/Telemetry/ExceptionSource";
import { isTelemetryBillingExcludedEntityType } from "../../../Types/Telemetry/TelemetryBillingExclusions";
import { VMWARE_SWAP_RATE_METRICS } from "../../../Types/VMware/VMwareSwapRates";
import SessionReplayBudgetMetricTypeUtil from "../../../Utils/SessionReplay/SessionReplayBudgetMetricType";
import TelemetryIngestionBudgetMetricTypeUtil from "../../../Utils/Telemetry/TelemetryIngestionBudgetMetricType";
import TelemetryUsageMetricTypeUtil from "../../../Utils/Telemetry/TelemetryUsageMetricType";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import GracefulShutdown, { ShutdownPriority } from "../GracefulShutdown";
import logger from "../Logger";

export const TELEMETRY_USAGE_TRACKER_KEY_PREFIX: string =
  "telemetry:usage:daily:v1:";
export const TELEMETRY_USAGE_TRACKER_STARTED_AT_KEY: string =
  "telemetry:usage:tracker-started-at:v1";
// Kept 10 days: safely past TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS (7 days).
export const TELEMETRY_USAGE_TRACKER_TTL_SECONDS: number = 10 * 24 * 60 * 60;
export const DEFAULT_TELEMETRY_USAGE_TRACKER_FLUSH_MS: number = 5_000;
export const TELEMETRY_USAGE_TRACKER_FLUSH_MS_ENV: string =
  "TELEMETRY_USAGE_TRACKER_FLUSH_MS";
const MAX_PENDING_BUCKETS: number = 10_000;
const MIN_ROW_BYTES: number = 64;

/*
 * Reserved / derived metric names excluded from telemetry billing. Kept in
 * lockstep with TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES in
 * TelemetryUsageBillingService so incremental metric usage counts exclude the
 * exact same rows ClickHouse's `name NOT IN (...)` excludes.
 */
export const TRACKER_EXCLUDED_METRIC_NAMES: ReadonlySet<string> =
  new Set<string>([
    ...SessionReplayBudgetMetricTypeUtil.getAll(),
    ...TelemetryIngestionBudgetMetricTypeUtil.getAll(),
    ...TelemetryUsageMetricTypeUtil.getAll(),
    ...PRODUCT_ANALYTICS_DERIVED_METRICS,
    ...KUBERNETES_COST_METRICS,
    ...VMWARE_SWAP_RATE_METRICS,
    SESSION_REPLAY_SIGNAL_SESSIONS_METRIC,
  ]);

const SUPPORTED_TABLES: ReadonlySet<string> = new Set<string>([
  AnalyticsTableName.Log,
  AnalyticsTableName.Span,
  AnalyticsTableName.Metric,
  AnalyticsTableName.ExceptionInstance,
]);

export interface TelemetryUsageRowSummary {
  primaryEntityId: string;
  primaryEntityType: string | null;
  rowCount: number;
  estimatedBytes: number;
}

export interface TelemetryUsageAttributeFilterLike {
  key: string;
  value: string;
  isEqual: boolean;
}

interface PendingDelta {
  bucket: string;
  projectId: string;
  utcDay: string;
  primaryEntityId: string;
  primaryEntityType: string;
  rows: number;
  bytes: number;
}

const UTC_DAY_PREFIX_REGEX: RegExp = /^(\d{4}-\d{2}-\d{2})/;

/*
 * Lightweight incremental telemetry usage byte & row tracker (#11741).
 *
 * Replaces petabyte-scale full-column `SELECT ... sum(byteSize(*))` scans in
 * AnalyticsDatabaseService.groupTelemetryUsageByService for complete UTC days:
 *
 *  - On telemetry ingest (logs, traces, metrics, exceptions), each durably
 *    flushed batch accumulates per-(signal, projectId, utcDay, primaryEntityId,
 *    primaryEntityType) row counts and fast estimated row bytes in a bounded
 *    in-process map, flushed periodically (default every 5s or 10k buckets,
 *    plus on GracefulShutdown) via a single Redis HINCRBY pipeline with a
 *    10-day TTL.
 *  - A Redis `SET NX` start timestamp (`telemetry:usage:tracker-started-at:v1`)
 *    marks when tracking began in this Redis instance.
 *  - On read (`getDailyUsageByService`), a complete single-UTC-day query is
 *    answered directly from Redis in O(entities) IFF tracking was already
 *    active before that UTC day began AND the daily hash is populated. For
 *    historical days, rollout days, partial windows, unsupported filters, or
 *    Redis unavailability/restart, it returns `null` so
 *    AnalyticsDatabaseService transparently falls back to ClickHouse without
 *    ever undercounting usage.
 */
export default class TelemetryUsageIngestTracker {
  private static pending: Map<string, PendingDelta> = new Map();
  private static flushTimer: ReturnType<typeof setTimeout> | null = null;
  private static inFlightFlush: Promise<void> = Promise.resolve();
  private static shutdownRegistered: boolean = false;

  public static getFlushIntervalMs(): number {
    const raw: string | undefined =
      process.env[TELEMETRY_USAGE_TRACKER_FLUSH_MS_ENV];

    if (raw === undefined || raw.trim() === "") {
      return DEFAULT_TELEMETRY_USAGE_TRACKER_FLUSH_MS;
    }

    const parsed: number = Number(raw);
    if (!Number.isFinite(parsed) || parsed <= 0) {
      return DEFAULT_TELEMETRY_USAGE_TRACKER_FLUSH_MS;
    }

    return Math.floor(parsed);
  }

  public static buildHashKey(data: {
    bucket: string;
    projectId: string;
    utcDay: string;
  }): string {
    return `${TELEMETRY_USAGE_TRACKER_KEY_PREFIX}${data.bucket}:${data.projectId}:${data.utcDay}`;
  }

  public static estimateValueBytes(value: unknown, depth: number = 0): number {
    if (value === null || value === undefined || depth > 4) {
      return 1;
    }

    if (typeof value === "string") {
      /*
       * Its UTF-8 bytes, counted natively, with nothing allocated (#12287):
       * a pass over its characters in JavaScript, to tell an ASCII string
       * by its length, cost several times as much on the bodies and
       * attributes of every stored row, for the very same number.
       */
      return Buffer.byteLength(value, "utf8") + 1;
    }

    if (typeof value === "number" || typeof value === "bigint") {
      return 8;
    }

    if (typeof value === "boolean") {
      return 1;
    }

    if (value instanceof Date) {
      return 8;
    }

    if (Array.isArray(value)) {
      let total: number = 8;
      for (let i: number = 0; i < value.length; i++) {
        total += TelemetryUsageIngestTracker.estimateValueBytes(
          value[i],
          depth + 1,
        );
      }
      return total;
    }

    if (typeof value === "object") {
      let total: number = 8;
      const record: Record<string, unknown> = value as Record<string, unknown>;
      for (const key of Object.keys(record)) {
        total += key.length + 1;
        total += TelemetryUsageIngestTracker.estimateValueBytes(
          record[key],
          depth + 1,
        );
      }
      return total;
    }

    return 8;
  }

  public static estimateRowBytes(row: JSONObject): number {
    let total: number = 0;
    for (const key of Object.keys(row)) {
      total += TelemetryUsageIngestTracker.estimateValueBytes(row[key], 0);
    }
    return Math.max(MIN_ROW_BYTES, total);
  }

  /*
   * Whether a ClickHouse telemetry row counts as billable ingested volume:
   * excludes OneUptime's own operational entity types (monitors, alerts,
   * incidents, SLOs, data observability) and reserved derived metric names.
   * Shared by both usage metering and ingestion budget reconciliation so a
   * project's daily budget tracks the exact same rows as its usage bill.
   */
  public static isBillableRow(options: {
    tableName: string;
    row: JSONObject;
  }): boolean {
    if (!options.row) {
      return false;
    }

    if (options.tableName === AnalyticsTableName.Metric) {
      const metricName: string =
        typeof options.row["name"] === "string" ? options.row["name"] : "";

      if (metricName && TRACKER_EXCLUDED_METRIC_NAMES.has(metricName)) {
        return false;
      }
    }

    const rawEntityType: unknown = options.row["primaryEntityType"];
    if (
      typeof rawEntityType === "string" &&
      isTelemetryBillingExcludedEntityType(rawEntityType)
    ) {
      return false;
    }

    return true;
  }

  public static estimateBillableRowBytes(options: {
    tableName: string;
    row: JSONObject;
  }): number {
    if (!TelemetryUsageIngestTracker.isBillableRow(options)) {
      return 0;
    }

    return TelemetryUsageIngestTracker.estimateRowBytes(options.row);
  }

  public static estimateBillableRowsBytes(options: {
    tableName: string;
    rows: ReadonlyArray<JSONObject>;
  }): number {
    let total: number = 0;

    for (const row of options.rows) {
      total += TelemetryUsageIngestTracker.estimateBillableRowBytes({
        tableName: options.tableName,
        row: row,
      });
    }

    return total;
  }

  public static extractUtcDay(
    row: JSONObject,
    timestampColumn: string,
    fallbackDate: Date = new Date(),
  ): string {
    const raw: unknown = row[timestampColumn];
    if (typeof raw === "string") {
      const match: RegExpMatchArray | null = raw.match(UTC_DAY_PREFIX_REGEX);
      if (match && match[1]) {
        return match[1];
      }
    } else if (raw instanceof Date && !Number.isNaN(raw.getTime())) {
      return raw.toISOString().slice(0, 10);
    }

    return fallbackDate.toISOString().slice(0, 10);
  }

  private static resolveRecordBucket(
    tableName: string,
    row: JSONObject,
  ): string | null {
    if (!SUPPORTED_TABLES.has(tableName)) {
      return null;
    }

    if (tableName === AnalyticsTableName.ExceptionInstance) {
      const attributes: unknown = row["attributes"];
      const source: unknown =
        attributes &&
        typeof attributes === "object" &&
        !Array.isArray(attributes)
          ? (attributes as Record<string, unknown>)[EXCEPTION_SOURCE_ATTRIBUTE]
          : undefined;
      return source === ExceptionSource.Log
        ? `${AnalyticsTableName.ExceptionInstance}:log`
        : `${AnalyticsTableName.ExceptionInstance}:span`;
    }

    return tableName;
  }

  public static recordRows(options: {
    tableName: string;
    rows: Array<JSONObject>;
    timestampColumn?: string | undefined;
  }): void {
    try {
      if (
        !options.rows ||
        options.rows.length === 0 ||
        !SUPPORTED_TABLES.has(options.tableName)
      ) {
        return;
      }

      const timestampColumn: string =
        options.timestampColumn ||
        (options.tableName === AnalyticsTableName.Span ? "startTime" : "time");
      const now: Date = new Date();
      const isMetric: boolean = options.tableName === AnalyticsTableName.Metric;
      let recordedAny: boolean = false;

      /*
       * A batch's rows come a resource at a time - one project, one service,
       * nearly always one day - so a row whose project, entity and type (as
       * the row holds them, before they are trimmed), bucket and day are the
       * row before it's is counted where that row was, with no key built or
       * looked up (#12287). The same values make the same key, so it is
       * counted where it always was; any other row is looked up as before.
       */
      let previous: PendingDelta | null = null;
      let previousProjectId: unknown = undefined;
      let previousEntityId: unknown = undefined;
      let previousEntityType: unknown = undefined;
      /*
       * The day the last timestamp text began with, as the pattern read it:
       * a text that begins with it too is of that day, with no pattern run.
       */
      let previousDay: string = "";

      for (const row of options.rows) {
        if (!row) {
          continue;
        }

        if (isMetric) {
          const metricName: string =
            typeof row["name"] === "string" ? row["name"] : "";
          if (metricName && TRACKER_EXCLUDED_METRIC_NAMES.has(metricName)) {
            continue;
          }
        }

        const bucket: string | null =
          TelemetryUsageIngestTracker.resolveRecordBucket(
            options.tableName,
            row,
          );
        if (!bucket) {
          continue;
        }

        const rawTime: unknown = row[timestampColumn];
        let utcDay: string;

        if (
          previousDay &&
          typeof rawTime === "string" &&
          rawTime.startsWith(previousDay)
        ) {
          utcDay = previousDay;
        } else {
          utcDay = TelemetryUsageIngestTracker.extractUtcDay(
            row,
            timestampColumn,
            now,
          );
          // A day not read from the text (a Date, or today's) is not one to compare texts with.
          previousDay =
            typeof rawTime === "string" && rawTime.startsWith(utcDay)
              ? utcDay
              : "";
        }

        const rawProjectId: unknown = row["projectId"];
        const rawEntityId: unknown = row["primaryEntityId"];
        const rawType: unknown = row["primaryEntityType"];
        let delta: PendingDelta;

        if (
          previous &&
          rawProjectId === previousProjectId &&
          rawEntityId === previousEntityId &&
          rawType === previousEntityType &&
          bucket === previous.bucket &&
          utcDay === previous.utcDay
        ) {
          delta = previous;
        } else {
          const projectId: string =
            typeof rawProjectId === "string" ? rawProjectId.trim() : "";
          const primaryEntityId: string =
            typeof rawEntityId === "string" ? rawEntityId.trim() : "";

          if (!projectId || !primaryEntityId) {
            continue;
          }

          const primaryEntityType: string =
            typeof rawType === "string" && rawType.trim() ? rawType.trim() : "";
          const key: string = `${bucket}|${projectId}|${utcDay}|${primaryEntityId}|${primaryEntityType}`;
          const existing: PendingDelta | undefined =
            TelemetryUsageIngestTracker.pending.get(key);

          if (existing) {
            delta = existing;
          } else {
            delta = {
              bucket,
              projectId,
              utcDay,
              primaryEntityId,
              primaryEntityType,
              rows: 0,
              bytes: 0,
            };
            TelemetryUsageIngestTracker.pending.set(key, delta);
          }

          previous = delta;
          previousProjectId = rawProjectId;
          previousEntityId = rawEntityId;
          previousEntityType = rawType;
        }

        delta.rows += 1;
        delta.bytes += TelemetryUsageIngestTracker.estimateRowBytes(row);
        recordedAny = true;
      }

      if (!recordedAny) {
        return;
      }

      TelemetryUsageIngestTracker.ensureShutdownRegistered();

      if (TelemetryUsageIngestTracker.pending.size >= MAX_PENDING_BUCKETS) {
        void TelemetryUsageIngestTracker.flush().catch((err: unknown) => {
          logger.debug(
            `TelemetryUsageIngestTracker: threshold flush failed: ${
              err instanceof Error ? err.message : String(err)
            }`,
          );
        });
        return;
      }

      TelemetryUsageIngestTracker.scheduleFlush();
    } catch (err) {
      logger.debug(
        `TelemetryUsageIngestTracker: recordRows failed (non-fatal): ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }
  }

  private static ensureShutdownRegistered(): void {
    if (TelemetryUsageIngestTracker.shutdownRegistered) {
      return;
    }

    TelemetryUsageIngestTracker.shutdownRegistered = true;
    GracefulShutdown.registerHandler(
      "telemetry-usage-ingest-tracker",
      ShutdownPriority.Buffers,
      async (): Promise<void> => {
        await TelemetryUsageIngestTracker.flush();
      },
    );
  }

  private static scheduleFlush(): void {
    if (TelemetryUsageIngestTracker.flushTimer) {
      return;
    }

    const intervalMs: number = TelemetryUsageIngestTracker.getFlushIntervalMs();
    TelemetryUsageIngestTracker.flushTimer = setTimeout(() => {
      TelemetryUsageIngestTracker.flushTimer = null;
      void TelemetryUsageIngestTracker.flush().catch((err: unknown) => {
        logger.debug(
          `TelemetryUsageIngestTracker: scheduled flush failed: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
      });
    }, intervalMs);

    TelemetryUsageIngestTracker.flushTimer.unref?.();
  }

  public static async flush(): Promise<void> {
    if (TelemetryUsageIngestTracker.flushTimer) {
      clearTimeout(TelemetryUsageIngestTracker.flushTimer);
      TelemetryUsageIngestTracker.flushTimer = null;
    }

    const toFlush: Map<string, PendingDelta> =
      TelemetryUsageIngestTracker.pending;
    if (toFlush.size === 0) {
      await TelemetryUsageIngestTracker.inFlightFlush;
      return;
    }

    TelemetryUsageIngestTracker.pending = new Map();

    const runFlush: Promise<void> = TelemetryUsageIngestTracker.inFlightFlush
      .catch(() => {
        // Previous flush failure already logged.
      })
      .then(async (): Promise<void> => {
        const client: ClientType | null = Redis.getClient();
        if (!client || !Redis.isConnected()) {
          /*
           * Re-merge pending usage deltas when Redis is transiently
           * disconnected instead of silently dropping them, bounded by the
           * pending map cap so memory cannot grow unbounded during an outage.
           */
          for (const [key, delta] of toFlush.entries()) {
            const existing: PendingDelta | undefined =
              TelemetryUsageIngestTracker.pending.get(key);
            if (existing) {
              existing.rows += delta.rows;
              existing.bytes += delta.bytes;
            } else if (TelemetryUsageIngestTracker.pending.size < 10_000) {
              TelemetryUsageIngestTracker.pending.set(key, delta);
            }
          }
          logger.warn(
            `TelemetryUsageIngestTracker: Redis disconnected during flush; deferred ${toFlush.size} usage bucket(s).`,
          );
          return;
        }

        const touchedHashKeys: Set<string> = new Set();
        const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();

        pipeline.set(
          TELEMETRY_USAGE_TRACKER_STARTED_AT_KEY,
          String(Date.now()),
          "NX",
        );

        for (const delta of toFlush.values()) {
          const hashKey: string = TelemetryUsageIngestTracker.buildHashKey({
            bucket: delta.bucket,
            projectId: delta.projectId,
            utcDay: delta.utcDay,
          });
          const fieldPrefix: string = `${delta.primaryEntityId}|${delta.primaryEntityType}`;
          pipeline.hincrby(hashKey, `${fieldPrefix}|rows`, delta.rows);
          pipeline.hincrby(hashKey, `${fieldPrefix}|bytes`, delta.bytes);
          touchedHashKeys.add(hashKey);
        }

        for (const hashKey of touchedHashKeys) {
          pipeline.expire(hashKey, TELEMETRY_USAGE_TRACKER_TTL_SECONDS);
        }

        await pipeline.exec();
      });

    TelemetryUsageIngestTracker.inFlightFlush = runFlush.catch(
      (err: unknown) => {
        logger.debug(
          `TelemetryUsageIngestTracker: Redis flush failed (non-fatal): ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
      },
    );

    await runFlush;
  }

  private static getCompleteSingleUtcDay(
    startDate: Date,
    endDate: Date,
  ): string | null {
    if (
      startDate.getUTCHours() !== 0 ||
      startDate.getUTCMinutes() !== 0 ||
      startDate.getUTCSeconds() !== 0 ||
      startDate.getUTCMilliseconds() !== 0
    ) {
      return null;
    }

    if (
      endDate.getUTCHours() !== 23 ||
      endDate.getUTCMinutes() !== 59 ||
      endDate.getUTCSeconds() !== 59
    ) {
      return null;
    }

    const startDay: string = startDate.toISOString().slice(0, 10);
    const endDay: string = endDate.toISOString().slice(0, 10);

    return startDay === endDay ? startDay : null;
  }

  private static resolveQueryBucket(options: {
    tableName: string;
    excludeNames?: Array<string> | undefined;
    attributeFilter?: TelemetryUsageAttributeFilterLike | undefined;
  }): string | null {
    if (!SUPPORTED_TABLES.has(options.tableName)) {
      return null;
    }

    const excludeNames: Array<string> = options.excludeNames || [];

    if (options.tableName === AnalyticsTableName.Metric) {
      if (options.attributeFilter) {
        return null;
      }

      /*
       * The metric tracker bucket excludes TRACKER_EXCLUDED_METRIC_NAMES at
       * ingest time, so it answers queries that exclude that exact set (the
       * daily usage billing & metering path). Queries with different or empty
       * exclusions fall back to ClickHouse so semantics stay exact.
       */
      if (excludeNames.length !== TRACKER_EXCLUDED_METRIC_NAMES.size) {
        return null;
      }

      for (const name of excludeNames) {
        if (!TRACKER_EXCLUDED_METRIC_NAMES.has(name)) {
          return null;
        }
      }

      return AnalyticsTableName.Metric;
    }

    if (excludeNames.length > 0) {
      return null;
    }

    if (options.tableName === AnalyticsTableName.ExceptionInstance) {
      if (
        !options.attributeFilter ||
        options.attributeFilter.key !== EXCEPTION_SOURCE_ATTRIBUTE ||
        options.attributeFilter.value !== ExceptionSource.Log
      ) {
        return null;
      }

      return options.attributeFilter.isEqual
        ? `${AnalyticsTableName.ExceptionInstance}:log`
        : `${AnalyticsTableName.ExceptionInstance}:span`;
    }

    if (options.attributeFilter) {
      return null;
    }

    return options.tableName;
  }

  public static async getDailyUsageByService(options: {
    tableName: string;
    projectId: ObjectID | string;
    startDate: Date;
    endDate: Date;
    excludeNames?: Array<string> | undefined;
    attributeFilter?: TelemetryUsageAttributeFilterLike | undefined;
  }): Promise<Array<TelemetryUsageRowSummary> | null> {
    const client: ClientType | null = Redis.getClient();
    if (!client || !Redis.isConnected()) {
      return null;
    }

    const utcDay: string | null =
      TelemetryUsageIngestTracker.getCompleteSingleUtcDay(
        options.startDate,
        options.endDate,
      );
    if (!utcDay) {
      return null;
    }

    const bucket: string | null =
      TelemetryUsageIngestTracker.resolveQueryBucket({
        tableName: options.tableName,
        excludeNames: options.excludeNames,
        attributeFilter: options.attributeFilter,
      });
    if (!bucket) {
      return null;
    }

    try {
      const startedAtRaw: string | null = await client.get(
        TELEMETRY_USAGE_TRACKER_STARTED_AT_KEY,
      );
      if (!startedAtRaw) {
        return null;
      }

      const startedAtMs: number = Number(startedAtRaw);
      if (
        !Number.isFinite(startedAtMs) ||
        startedAtMs > options.startDate.getTime()
      ) {
        return null;
      }

      const hashKey: string = TelemetryUsageIngestTracker.buildHashKey({
        bucket,
        projectId: options.projectId.toString(),
        utcDay,
      });

      const rawHash: Record<string, string> = await client.hgetall(hashKey);
      if (!rawHash || Object.keys(rawHash).length === 0) {
        return null;
      }

      const byEntity: Map<string, TelemetryUsageRowSummary> = new Map();

      for (const [field, rawVal] of Object.entries(rawHash)) {
        const lastSep: number = field.lastIndexOf("|");
        if (lastSep <= 0) {
          continue;
        }

        const kind: string = field.slice(lastSep + 1);
        if (kind !== "rows" && kind !== "bytes") {
          continue;
        }

        const entityPrefix: string = field.slice(0, lastSep);
        const firstSep: number = entityPrefix.indexOf("|");
        if (firstSep <= 0) {
          continue;
        }

        const primaryEntityId: string = entityPrefix.slice(0, firstSep);
        const rawType: string = entityPrefix.slice(firstSep + 1);
        const primaryEntityType: string | null = rawType.trim()
          ? rawType.trim()
          : null;
        const parsedVal: number = Number(rawVal) || 0;

        let summary: TelemetryUsageRowSummary | undefined =
          byEntity.get(entityPrefix);
        if (!summary) {
          summary = {
            primaryEntityId,
            primaryEntityType,
            rowCount: 0,
            estimatedBytes: 0,
          };
          byEntity.set(entityPrefix, summary);
        }

        if (kind === "rows") {
          summary.rowCount += parsedVal;
        } else {
          summary.estimatedBytes += parsedVal;
        }
      }

      const results: Array<TelemetryUsageRowSummary> = Array.from(
        byEntity.values(),
      ).filter((entry: TelemetryUsageRowSummary): boolean => {
        return entry.rowCount > 0 || entry.estimatedBytes > 0;
      });

      return results.length > 0 ? results : null;
    } catch (err) {
      logger.debug(
        `TelemetryUsageIngestTracker: Redis read failed; falling back to ClickHouse: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return null;
    }
  }

  public static getPendingBucketCount(): number {
    return TelemetryUsageIngestTracker.pending.size;
  }

  public static reset(): void {
    if (TelemetryUsageIngestTracker.flushTimer) {
      clearTimeout(TelemetryUsageIngestTracker.flushTimer);
      TelemetryUsageIngestTracker.flushTimer = null;
    }
    TelemetryUsageIngestTracker.pending.clear();
  }
}
