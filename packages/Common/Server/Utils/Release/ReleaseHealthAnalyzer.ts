import { PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL } from "../../../Models/AnalyticsModels/RumProductAnalyticsSession";
import { SpanStatus } from "../../../Models/AnalyticsModels/Span";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import {
  ReleaseAdoptionCurve,
  ReleaseAdoptionPoint,
  ReleaseCommitManifest,
  ReleaseCrashFreeMetrics,
  ReleaseHealthSummary,
  ReleaseHealthThresholds,
  ReleaseStatusDerivation,
  computeAdoptionPercentage,
  computeCrashFreeRate,
  deriveReleaseStatus,
  parsePullRequestNumbersFromAttribute,
} from "../../../Types/Release/ReleaseHealth";
import { SLO_RELEASE_CHECK_VERSION_ATTRIBUTE } from "../../../Utils/Slo/SloReleaseCheck";
import {
  ChangeEventFields,
  ChangeEventType,
  readChangeEventFields,
} from "../../../Utils/Telemetry/ChangeEventFields";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import ChangeEventService from "../../Services/ChangeEventService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../Services/ExceptionInstanceService";
import RumSessionService from "../../Services/RumSessionService";
import SpanService from "../../Services/SpanService";
import TelemetryExceptionService from "../../Services/TelemetryExceptionService";
import QueryHelper from "../../Types/Database/QueryHelper";
import { getQuerySettings } from "../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";

/*
 * Builds a first-class ReleaseHealthSummary and time-bucketed adoption curve
 * from ClickHouse ChangeEvent, Span, RumSession, ExceptionInstance and
 * Postgres TelemetryException tables.
 *
 * Every query is strictly tenant-scoped by projectId, uses parameterized SQL
 * via Statement, enforces retentionDate >= now(), and bounds both the query
 * window and the number of time buckets. Missing or unavailable RUM / Span /
 * Exception data degrades gracefully rather than failing the whole report.
 */

export const DEFAULT_RELEASE_HEALTH_WINDOW_HOURS: number = 24;
export const MAX_RELEASE_HEALTH_WINDOW_HOURS: number = 168;
export const DEFAULT_ADOPTION_BUCKET_MINUTES: number = 15;
export const MIN_ADOPTION_BUCKET_MINUTES: number = 1;
export const MAX_ADOPTION_BUCKET_MINUTES: number = 1440;
export const MAX_ADOPTION_BUCKETS: number = 500;
export const CHANGE_EVENT_LOOKBACK_DAYS: number = 30;
export const MAX_CHANGE_EVENTS_READ: number = 200;
export const RELEASE_HEALTH_QUERY_TIMEOUT_SECONDS: number = 30;

const RESOURCE_ENV_NAME_ATTRIBUTE: string =
  "resource.deployment.environment.name";
const RESOURCE_ENV_LEGACY_ATTRIBUTE: string = "resource.deployment.environment";

export interface ReleaseChangeEventRecord {
  id: string;
  time: Date;
  eventType: string;
  title: string;
  description?: string | undefined;
  serviceId?: string | undefined;
  attributes: Dictionary<string>;
}

export interface ReleaseSpanBucketRow {
  bucketStartMs: number;
  releaseSpanCount: number;
  totalSpanCount: number;
  releaseErrorSpanCount: number;
}

export interface ReleaseSessionBucketRow {
  bucketStartMs: number;
  releaseSessionCount: number;
  totalSessionCount: number;
  releaseCrashedSessionCount: number;
}

export interface ReleaseExceptionMetricsRow {
  unhandledExceptionCount: number;
  newExceptionCount: number;
}

export interface ReleaseHealthQueryParams {
  projectId: ObjectID;
  version: string;
  serviceId?: ObjectID | undefined;
  rumApplicationId?: ObjectID | undefined;
  environment?: string | undefined;
  windowStart: Date;
  windowEnd: Date;
  bucketSizeInMinutes: number;
}

export interface ReleaseHealthDataReader {
  readChangeEvents(
    params: ReleaseHealthQueryParams,
  ): Promise<Array<ReleaseChangeEventRecord>>;
  readSpanBuckets(
    params: ReleaseHealthQueryParams,
  ): Promise<Array<ReleaseSpanBucketRow>>;
  readSessionBuckets(
    params: ReleaseHealthQueryParams,
  ): Promise<Array<ReleaseSessionBucketRow>>;
  readExceptionMetrics(
    params: ReleaseHealthQueryParams,
  ): Promise<ReleaseExceptionMetricsRow>;
}

export interface AnalyzeReleaseOptions {
  projectId: ObjectID;
  version: string;
  serviceId?: ObjectID | undefined;
  rumApplicationId?: ObjectID | undefined;
  environment?: string | undefined;
  windowStart?: Date | undefined;
  windowEnd?: Date | undefined;
  bucketSizeInMinutes?: number | undefined;
  thresholds?: ReleaseHealthThresholds | undefined;
  // Injectable reader for unit testing; defaults to ClickHouse + Postgres.
  reader?: ReleaseHealthDataReader | undefined;
  // When true (default), swallows individual reader errors and degrades cleanly.
  gracefulDegradation?: boolean | undefined;
}

function toNonNegativeCount(value: unknown): number {
  const numeric: number = Number(value ?? 0);

  if (!Number.isFinite(numeric) || numeric < 0) {
    return 0;
  }

  return Math.floor(numeric);
}

function parseAttributesMap(raw: unknown): Dictionary<string> {
  const result: Dictionary<string> = {};

  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return result;
  }

  for (const [key, value] of Object.entries(raw as JSONObject)) {
    if (typeof value === "string") {
      result[key] = value;
    } else if (typeof value === "number" && Number.isFinite(value)) {
      result[key] = String(value);
    } else if (typeof value === "boolean") {
      result[key] = String(value);
    }
  }

  return result;
}

function parseDateValue(value: unknown, fallback: Date): Date {
  if (value instanceof Date && !Number.isNaN(value.getTime())) {
    return value;
  }

  if (typeof value === "string" && value.trim() !== "") {
    const normalized: string =
      value.includes("T") || value.endsWith("Z")
        ? value
        : `${value.replace(" ", "T")}Z`;
    const parsed: Date = new Date(normalized);

    if (!Number.isNaN(parsed.getTime())) {
      return parsed;
    }
  }

  return fallback;
}

function normalizeWindowAndBucket(input: {
  windowStart?: Date | undefined;
  windowEnd?: Date | undefined;
  bucketSizeInMinutes?: number | undefined;
}): {
  windowStart: Date;
  windowEnd: Date;
  bucketSizeInMinutes: number;
} {
  const now: Date = OneUptimeDate.getCurrentDate();
  const windowEnd: Date =
    input.windowEnd && !Number.isNaN(input.windowEnd.getTime())
      ? new Date(input.windowEnd.getTime())
      : now;

  const defaultStartMs: number =
    windowEnd.getTime() - DEFAULT_RELEASE_HEALTH_WINDOW_HOURS * 60 * 60 * 1000;
  let startMs: number =
    input.windowStart && !Number.isNaN(input.windowStart.getTime())
      ? input.windowStart.getTime()
      : defaultStartMs;

  if (startMs >= windowEnd.getTime()) {
    startMs = defaultStartMs;
  }

  const maxSpanMs: number = MAX_RELEASE_HEALTH_WINDOW_HOURS * 60 * 60 * 1000;

  if (windowEnd.getTime() - startMs > maxSpanMs) {
    startMs = windowEnd.getTime() - maxSpanMs;
  }

  const requestedBucket: number = Number.isFinite(input.bucketSizeInMinutes)
    ? Math.floor(input.bucketSizeInMinutes!)
    : DEFAULT_ADOPTION_BUCKET_MINUTES;
  let bucketSizeInMinutes: number = Math.min(
    MAX_ADOPTION_BUCKET_MINUTES,
    Math.max(MIN_ADOPTION_BUCKET_MINUTES, requestedBucket),
  );

  const totalMinutes: number = Math.max(
    1,
    Math.ceil((windowEnd.getTime() - startMs) / (60 * 1000)),
  );
  const minBucketForCap: number = Math.ceil(
    totalMinutes / MAX_ADOPTION_BUCKETS,
  );

  if (bucketSizeInMinutes < minBucketForCap) {
    bucketSizeInMinutes = Math.min(
      MAX_ADOPTION_BUCKET_MINUTES,
      minBucketForCap,
    );
  }

  return {
    windowStart: new Date(startMs),
    windowEnd,
    bucketSizeInMinutes,
  };
}

function readQuerySettings(): string {
  return getQuerySettings({
    maxExecutionTimeInSeconds: RELEASE_HEALTH_QUERY_TIMEOUT_SECONDS,
    timeoutOverflowMode: "throw",
    boundScanMemory: true,
  });
}

function matchesReleaseVersion(
  fields: ChangeEventFields,
  version: string,
): boolean {
  return fields.version === version || fields.releaseTag === version;
}

function isRollbackChangeEvent(
  event: ReleaseChangeEventRecord,
  fields: ChangeEventFields,
): boolean {
  return (
    event.eventType.toLowerCase() === ChangeEventType.Rollback ||
    fields.isRollback?.toLowerCase() === "true"
  );
}

interface ExtractedManifestAndRollback {
  manifest: ReleaseCommitManifest;
  isRolledBack: boolean;
  rolledBackAt?: Date | undefined;
  rolledBackToVersion?: string | undefined;
}

function extractManifestAndRollback(data: {
  events: Array<ReleaseChangeEventRecord>;
  version: string;
  windowStart: Date;
  environment?: string | undefined;
}): ExtractedManifestAndRollback {
  const sorted: Array<{
    event: ReleaseChangeEventRecord;
    fields: ChangeEventFields;
  }> = data.events
    .map((event: ReleaseChangeEventRecord) => {
      return {
        event,
        fields: readChangeEventFields(event.attributes),
      };
    })
    .filter((item: { fields: ChangeEventFields }): boolean => {
      if (!data.environment) {
        return true;
      }

      if (!item.fields.environment) {
        return true;
      }

      return (
        item.fields.environment.toLowerCase() === data.environment.toLowerCase()
      );
    })
    .sort(
      (
        a: { event: ReleaseChangeEventRecord; fields: ChangeEventFields },
        b: { event: ReleaseChangeEventRecord; fields: ChangeEventFields },
      ): number => {
        return a.event.time.getTime() - b.event.time.getTime();
      },
    );

  let deployIndex: number = -1;

  for (let i: number = sorted.length - 1; i >= 0; i--) {
    const item: {
      event: ReleaseChangeEventRecord;
      fields: ChangeEventFields;
    } = sorted[i]!;

    if (
      matchesReleaseVersion(item.fields, data.version) &&
      !isRollbackChangeEvent(item.event, item.fields)
    ) {
      deployIndex = i;
      break;
    }
  }

  if (deployIndex === -1) {
    for (let i: number = sorted.length - 1; i >= 0; i--) {
      if (matchesReleaseVersion(sorted[i]!.fields, data.version)) {
        deployIndex = i;
        break;
      }
    }
  }

  const matchedItem:
    | { event: ReleaseChangeEventRecord; fields: ChangeEventFields }
    | undefined = deployIndex >= 0 ? sorted[deployIndex] : undefined;

  // Collect linked PR numbers across all events matching this version.
  const prNumbersSet: Set<number> = new Set<number>();

  for (const item of sorted) {
    if (!matchesReleaseVersion(item.fields, data.version)) {
      continue;
    }

    for (const prNumber of parsePullRequestNumbersFromAttribute(
      item.fields.pullRequest,
    )) {
      prNumbersSet.add(prNumber);
    }
  }

  let previousCommitSha: string | undefined =
    matchedItem?.fields.previousCommitSha;

  if (!previousCommitSha && deployIndex > 0) {
    for (let i: number = deployIndex - 1; i >= 0; i--) {
      const prior: ChangeEventFields = sorted[i]!.fields;

      if (
        !matchesReleaseVersion(prior, data.version) &&
        prior.commitSha &&
        prior.commitSha !== matchedItem?.fields.commitSha
      ) {
        previousCommitSha = prior.commitSha;
        break;
      }
    }
  }

  const rawCommitCount: number | undefined = matchedItem?.fields.commitCount
    ? Number(matchedItem.fields.commitCount)
    : undefined;
  const commitCount: number | undefined =
    rawCommitCount !== undefined &&
    Number.isFinite(rawCommitCount) &&
    rawCommitCount >= 0
      ? Math.floor(rawCommitCount)
      : undefined;

  const deployedAt: Date = matchedItem?.event.time || data.windowStart;
  const resolvedEnvironment: string | undefined =
    matchedItem?.fields.environment || data.environment;

  const manifest: ReleaseCommitManifest = {
    version: data.version,
    ...(matchedItem?.fields.previousVersion
      ? { previousVersion: matchedItem.fields.previousVersion }
      : {}),
    ...(matchedItem?.fields.commitSha
      ? { commitSha: matchedItem.fields.commitSha }
      : {}),
    ...(previousCommitSha ? { previousCommitSha } : {}),
    ...(commitCount !== undefined ? { commitCount } : {}),
    pullRequestNumbers: Array.from(prNumbersSet),
    ...(matchedItem?.fields.branch
      ? { branch: matchedItem.fields.branch }
      : {}),
    ...(matchedItem?.fields.repositoryUrl
      ? { repositoryUrl: matchedItem.fields.repositoryUrl }
      : {}),
    ...(resolvedEnvironment ? { environment: resolvedEnvironment } : {}),
    deployedAt,
    ...(matchedItem?.fields.source
      ? { source: matchedItem.fields.source }
      : {}),
    ...(matchedItem?.fields.releaseTag
      ? { releaseTag: matchedItem.fields.releaseTag }
      : {}),
    ...(matchedItem?.fields.releaseUrl
      ? { releaseUrl: matchedItem.fields.releaseUrl }
      : {}),
  };

  /*
   * Check whether a rollback superseded this version after it was deployed.
   * Only events at or after deployedAt count so an earlier rollback of this
   * version does not taint a later re-deploy of the same version.
   */
  let isRolledBack: boolean = false;
  let rolledBackAt: Date | undefined = undefined;
  let rolledBackToVersion: string | undefined = undefined;

  const scanStartIndex: number = deployIndex >= 0 ? deployIndex + 1 : 0;

  for (let i: number = scanStartIndex; i < sorted.length; i++) {
    const item: {
      event: ReleaseChangeEventRecord;
      fields: ChangeEventFields;
    } = sorted[i]!;

    if (!isRollbackChangeEvent(item.event, item.fields)) {
      continue;
    }

    if (
      item.fields.previousVersion === data.version &&
      item.fields.version !== data.version
    ) {
      isRolledBack = true;
      rolledBackAt = item.event.time;
      rolledBackToVersion = item.fields.version;
    }
  }

  return {
    manifest,
    isRolledBack,
    ...(rolledBackAt ? { rolledBackAt } : {}),
    ...(rolledBackToVersion ? { rolledBackToVersion } : {}),
  };
}

function buildAdoptionCurve(data: {
  version: string;
  windowStart: Date;
  windowEnd: Date;
  bucketSizeInMinutes: number;
  spanBuckets: Array<ReleaseSpanBucketRow>;
  sessionBuckets: Array<ReleaseSessionBucketRow>;
}): ReleaseAdoptionCurve {
  const bucketMs: number = data.bucketSizeInMinutes * 60 * 1000;
  const alignedStartMs: number =
    Math.floor(data.windowStart.getTime() / bucketMs) * bucketMs;
  const endMs: number = data.windowEnd.getTime();

  const spanMap: Map<number, ReleaseSpanBucketRow> = new Map<
    number,
    ReleaseSpanBucketRow
  >();
  for (const row of data.spanBuckets) {
    const aligned: number = Math.floor(row.bucketStartMs / bucketMs) * bucketMs;
    const prev: ReleaseSpanBucketRow | undefined = spanMap.get(aligned);
    spanMap.set(aligned, {
      bucketStartMs: aligned,
      releaseSpanCount:
        (prev?.releaseSpanCount || 0) +
        toNonNegativeCount(row.releaseSpanCount),
      totalSpanCount:
        (prev?.totalSpanCount || 0) + toNonNegativeCount(row.totalSpanCount),
      releaseErrorSpanCount:
        (prev?.releaseErrorSpanCount || 0) +
        toNonNegativeCount(row.releaseErrorSpanCount),
    });
  }

  const sessionMap: Map<number, ReleaseSessionBucketRow> = new Map<
    number,
    ReleaseSessionBucketRow
  >();
  for (const row of data.sessionBuckets) {
    const aligned: number = Math.floor(row.bucketStartMs / bucketMs) * bucketMs;
    const prev: ReleaseSessionBucketRow | undefined = sessionMap.get(aligned);
    sessionMap.set(aligned, {
      bucketStartMs: aligned,
      releaseSessionCount:
        (prev?.releaseSessionCount || 0) +
        toNonNegativeCount(row.releaseSessionCount),
      totalSessionCount:
        (prev?.totalSessionCount || 0) +
        toNonNegativeCount(row.totalSessionCount),
      releaseCrashedSessionCount:
        (prev?.releaseCrashedSessionCount || 0) +
        toNonNegativeCount(row.releaseCrashedSessionCount),
    });
  }

  const points: Array<ReleaseAdoptionPoint> = [];
  let currentAdoptionPercentage: number | null = null;
  let peakAdoptionPercentage: number | null = null;

  for (
    let cursorMs: number = alignedStartMs;
    cursorMs < endMs && points.length < MAX_ADOPTION_BUCKETS;
    cursorMs += bucketMs
  ) {
    const spanRow: ReleaseSpanBucketRow | undefined = spanMap.get(cursorMs);
    const sessionRow: ReleaseSessionBucketRow | undefined =
      sessionMap.get(cursorMs);

    const releaseSpanCount: number = spanRow?.releaseSpanCount || 0;
    const totalSpanCount: number = spanRow?.totalSpanCount || 0;
    const spanAdoptionPercentage: number | null = computeAdoptionPercentage(
      releaseSpanCount,
      totalSpanCount,
    );

    const releaseSessionCount: number = sessionRow?.releaseSessionCount || 0;
    const totalSessionCount: number = sessionRow?.totalSessionCount || 0;
    const sessionAdoptionPercentage: number | null = computeAdoptionPercentage(
      releaseSessionCount,
      totalSessionCount,
    );

    const adoptionPercentage: number | null =
      sessionAdoptionPercentage !== null
        ? sessionAdoptionPercentage
        : spanAdoptionPercentage;

    if (adoptionPercentage !== null) {
      currentAdoptionPercentage = adoptionPercentage;
      peakAdoptionPercentage =
        peakAdoptionPercentage === null
          ? adoptionPercentage
          : Math.max(peakAdoptionPercentage, adoptionPercentage);
    }

    points.push({
      bucketStart: new Date(cursorMs),
      bucketEnd: new Date(Math.min(endMs, cursorMs + bucketMs)),
      releaseSpanCount,
      totalSpanCount,
      spanAdoptionPercentage,
      releaseSessionCount,
      totalSessionCount,
      sessionAdoptionPercentage,
      adoptionPercentage,
    });
  }

  return {
    version: data.version,
    windowStart: data.windowStart,
    windowEnd: data.windowEnd,
    bucketSizeInMinutes: data.bucketSizeInMinutes,
    points,
    currentAdoptionPercentage,
    peakAdoptionPercentage,
  };
}

export class DefaultReleaseHealthDataReader implements ReleaseHealthDataReader {
  @CaptureSpan()
  public async readChangeEvents(
    params: ReleaseHealthQueryParams,
  ): Promise<Array<ReleaseChangeEventRecord>> {
    const statement: Statement =
      ReleaseHealthAnalyzer.buildChangeEventsStatement(params);
    const result: Results = await ChangeEventService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<JSONObject>();
    const rawRows: Array<JSONObject> =
      (response.data as Array<JSONObject>) || [];

    const records: Array<ReleaseChangeEventRecord> = [];

    for (const row of rawRows) {
      const id: string = String(row["_id"] || "");
      const eventType: string = String(row["eventType"] || "");
      const title: string = String(row["title"] || "");
      const description: string | undefined =
        typeof row["description"] === "string" && row["description"] !== ""
          ? row["description"]
          : undefined;
      const serviceId: string | undefined =
        typeof row["primaryEntityId"] === "string" &&
        row["primaryEntityId"] !== ""
          ? row["primaryEntityId"]
          : undefined;

      records.push({
        id,
        time: parseDateValue(row["time"], params.windowStart),
        eventType,
        title,
        ...(description ? { description } : {}),
        ...(serviceId ? { serviceId } : {}),
        attributes: parseAttributesMap(row["attributes"]),
      });
    }

    return records;
  }

  @CaptureSpan()
  public async readSpanBuckets(
    params: ReleaseHealthQueryParams,
  ): Promise<Array<ReleaseSpanBucketRow>> {
    const statement: Statement =
      ReleaseHealthAnalyzer.buildSpanBucketsStatement(params);
    const result: Results = await SpanService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<JSONObject>();
    const rawRows: Array<JSONObject> =
      (response.data as Array<JSONObject>) || [];

    const rows: Array<ReleaseSpanBucketRow> = [];

    for (const row of rawRows) {
      const bucketStartSec: number = Number(row["bucketStartSec"] ?? NaN);

      if (!Number.isFinite(bucketStartSec)) {
        continue;
      }

      rows.push({
        bucketStartMs: bucketStartSec * 1000,
        releaseSpanCount: toNonNegativeCount(row["releaseSpanCount"]),
        totalSpanCount: toNonNegativeCount(row["totalSpanCount"]),
        releaseErrorSpanCount: toNonNegativeCount(row["releaseErrorSpanCount"]),
      });
    }

    return rows;
  }

  @CaptureSpan()
  public async readSessionBuckets(
    params: ReleaseHealthQueryParams,
  ): Promise<Array<ReleaseSessionBucketRow>> {
    const statement: Statement =
      ReleaseHealthAnalyzer.buildSessionBucketsStatement(params);
    const result: Results = await RumSessionService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<JSONObject>();
    const rawRows: Array<JSONObject> =
      (response.data as Array<JSONObject>) || [];

    const rows: Array<ReleaseSessionBucketRow> = [];

    for (const row of rawRows) {
      const bucketStartSec: number = Number(row["bucketStartSec"] ?? NaN);

      if (!Number.isFinite(bucketStartSec)) {
        continue;
      }

      rows.push({
        bucketStartMs: bucketStartSec * 1000,
        releaseSessionCount: toNonNegativeCount(row["releaseSessionCount"]),
        totalSessionCount: toNonNegativeCount(row["totalSessionCount"]),
        releaseCrashedSessionCount: toNonNegativeCount(
          row["releaseCrashedSessionCount"],
        ),
      });
    }

    return rows;
  }

  @CaptureSpan()
  public async readExceptionMetrics(
    params: ReleaseHealthQueryParams,
  ): Promise<ReleaseExceptionMetricsRow> {
    const [unhandledResult, newGroupCount]: [Results, PositiveNumber] =
      await Promise.all([
        ExceptionInstanceService.executeQuery(
          ReleaseHealthAnalyzer.buildUnhandledExceptionsStatement(params),
        ),
        TelemetryExceptionService.countBy({
          query: {
            projectId: params.projectId,
            firstSeenInRelease: params.version,
            mergedIntoTelemetryExceptionId: QueryHelper.isNull(),
            ...(params.serviceId ? { primaryEntityId: params.serviceId } : {}),
            ...(params.environment ? { environment: params.environment } : {}),
          },
          props: {
            isRoot: true,
          },
        }),
      ]);

    const response: DbJSONResponse = await unhandledResult.json<JSONObject>();
    const rawRows: Array<JSONObject> =
      (response.data as Array<JSONObject>) || [];
    const row: JSONObject | undefined = rawRows[0];

    return {
      unhandledExceptionCount: toNonNegativeCount(
        row?.["unhandledExceptionCount"],
      ),
      newExceptionCount: toNonNegativeCount(newGroupCount.toNumber()),
    };
  }
}

export default class ReleaseHealthAnalyzer {
  private static readonly defaultReader: ReleaseHealthDataReader =
    new DefaultReleaseHealthDataReader();

  public static buildChangeEventsStatement(
    params: ReleaseHealthQueryParams,
  ): Statement {
    const lookbackStart: Date = new Date(
      params.windowEnd.getTime() -
        CHANGE_EVENT_LOOKBACK_DAYS * 24 * 60 * 60 * 1000,
    );

    const statement: Statement = SQL`
      SELECT
        _id,
        primaryEntityId,
        time,
        eventType,
        title,
        description,
        attributes
      FROM ${AnalyticsTableName.ChangeEvent}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: params.projectId,
      }}
        AND time >= ${{
          type: TableColumnType.DateTime64,
          value: lookbackStart,
        }}
        AND time <= ${{
          type: TableColumnType.DateTime64,
          value: params.windowEnd,
        }}
        AND eventType IN (${{
          type: TableColumnType.Text,
          value: ChangeEventType.Deployment,
        }}, ${{
          type: TableColumnType.Text,
          value: ChangeEventType.Rollback,
        }})
        AND retentionDate >= now()
    `;

    if (params.serviceId) {
      statement.append(
        SQL`
        AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: params.serviceId,
        }}`,
      );
    }

    statement.append(
      SQL`
      ORDER BY time DESC
      LIMIT ${{
        type: TableColumnType.Number,
        value: MAX_CHANGE_EVENTS_READ,
      }}`,
    );
    statement.append(readQuerySettings());

    return statement;
  }

  public static buildSpanBucketsStatement(
    params: ReleaseHealthQueryParams,
  ): Statement {
    const bucketSeconds: number = params.bucketSizeInMinutes * 60;

    const statement: Statement = SQL`
      SELECT
        intDiv(toUnixTimestamp(startTime), ${{
          type: TableColumnType.Number,
          value: bucketSeconds,
        }}) * ${{
          type: TableColumnType.Number,
          value: bucketSeconds,
        }} AS bucketStartSec,
        count() AS totalSpanCount,
        countIf(attributes[${{
          type: TableColumnType.Text,
          value: SLO_RELEASE_CHECK_VERSION_ATTRIBUTE,
        }}] = ${{
          type: TableColumnType.Text,
          value: params.version,
        }}) AS releaseSpanCount,
        countIf(attributes[${{
          type: TableColumnType.Text,
          value: SLO_RELEASE_CHECK_VERSION_ATTRIBUTE,
        }}] = ${{
          type: TableColumnType.Text,
          value: params.version,
        }} AND statusCode = ${{
          type: TableColumnType.Number,
          value: SpanStatus.Error,
        }}) AS releaseErrorSpanCount
      FROM ${AnalyticsTableName.Span}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: params.projectId,
      }}
        AND startTime >= ${{
          type: TableColumnType.DateTime64,
          value: params.windowStart,
        }}
        AND startTime < ${{
          type: TableColumnType.DateTime64,
          value: params.windowEnd,
        }}
        AND isEntrySpan = 1
        AND retentionDate >= now()
    `;

    if (params.serviceId) {
      statement.append(
        SQL`
        AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: params.serviceId,
        }}`,
      );
    }

    if (params.environment) {
      statement.append(
        SQL`
        AND (
          attributes[${{
            type: TableColumnType.Text,
            value: RESOURCE_ENV_NAME_ATTRIBUTE,
          }}] = ${{
            type: TableColumnType.Text,
            value: params.environment,
          }}
          OR attributes[${{
            type: TableColumnType.Text,
            value: RESOURCE_ENV_LEGACY_ATTRIBUTE,
          }}] = ${{
            type: TableColumnType.Text,
            value: params.environment,
          }}
        )`,
      );
    }

    statement.append(" GROUP BY bucketStartSec ORDER BY bucketStartSec ASC");
    statement.append(readQuerySettings());

    return statement;
  }

  /*
   * Collapses ReplacingMergeTree provisional/finalized RumSession rows via
   * argMax(..., version) per session before bucketing adoption and error rates.
   */
  public static buildSessionBucketsStatement(
    params: ReleaseHealthQueryParams,
  ): Statement {
    const bucketSeconds: number = params.bucketSizeInMinutes * 60;

    const statement: Statement = SQL`
      SELECT
        intDiv(toUnixTimestamp(sessionStart), ${{
          type: TableColumnType.Number,
          value: bucketSeconds,
        }}) * ${{
          type: TableColumnType.Number,
          value: bucketSeconds,
        }} AS bucketStartSec,
        count() AS totalSessionCount,
        countIf(sessionVersion = ${{
          type: TableColumnType.Text,
          value: params.version,
        }}) AS releaseSessionCount,
        countIf(sessionVersion = ${{
          type: TableColumnType.Text,
          value: params.version,
        }} AND (sessionHasError = 1 OR sessionErrorCount > 0)) AS releaseCrashedSessionCount
      FROM (
        SELECT
          sessionId,
          min(startTime) AS sessionStart,
          argMax(`;

    statement.append(PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL);
    statement.append(SQL`, version) AS sessionVersion,
          argMax(hasError, version) AS sessionHasError,
          argMax(errorCount, version) AS sessionErrorCount
        FROM ${AnalyticsTableName.RumSession}
        WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: params.projectId,
        }}
          AND startTime >= ${{
            type: TableColumnType.DateTime64,
            value: params.windowStart,
          }}
          AND startTime < ${{
            type: TableColumnType.DateTime64,
            value: params.windowEnd,
          }}
          AND retentionDate >= now()
    `);

    if (params.rumApplicationId) {
      statement.append(
        SQL`
          AND rumApplicationId = ${{
            type: TableColumnType.ObjectID,
            value: params.rumApplicationId,
          }}`,
      );
    }

    statement.append(
      " GROUP BY projectId, rumApplicationId, sessionId ) GROUP BY bucketStartSec ORDER BY bucketStartSec ASC",
    );
    statement.append(readQuerySettings());

    return statement;
  }

  public static buildUnhandledExceptionsStatement(
    params: ReleaseHealthQueryParams,
  ): Statement {
    const statement: Statement = SQL`
      SELECT
        countIf(escaped = 1) AS unhandledExceptionCount
      FROM ${AnalyticsTableName.ExceptionInstance}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: params.projectId,
      }}
        AND time >= ${{
          type: TableColumnType.DateTime64,
          value: params.windowStart,
        }}
        AND time < ${{
          type: TableColumnType.DateTime64,
          value: params.windowEnd,
        }}
        AND release = ${{
          type: TableColumnType.Text,
          value: params.version,
        }}
        AND retentionDate >= now()
    `;

    statement.append(` AND ${EXCEPTION_ORIGINALS_SQL}`);

    if (params.serviceId) {
      statement.append(
        SQL`
        AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: params.serviceId,
        }}`,
      );
    }

    if (params.environment) {
      statement.append(
        SQL`
        AND environment = ${{
          type: TableColumnType.Text,
          value: params.environment,
        }}`,
      );
    }

    statement.append(readQuerySettings());

    return statement;
  }

  @CaptureSpan()
  public static async analyzeRelease(
    options: AnalyzeReleaseOptions,
  ): Promise<ReleaseHealthSummary> {
    const version: string = (options.version || "").trim();

    if (!version) {
      throw new BadDataException("Release version is required.");
    }

    const { windowStart, windowEnd, bucketSizeInMinutes } =
      normalizeWindowAndBucket({
        windowStart: options.windowStart,
        windowEnd: options.windowEnd,
        bucketSizeInMinutes: options.bucketSizeInMinutes,
      });

    const environment: string | undefined = options.environment?.trim()
      ? options.environment.trim()
      : undefined;

    const queryParams: ReleaseHealthQueryParams = {
      projectId: options.projectId,
      version,
      ...(options.serviceId ? { serviceId: options.serviceId } : {}),
      ...(options.rumApplicationId
        ? { rumApplicationId: options.rumApplicationId }
        : {}),
      ...(environment ? { environment } : {}),
      windowStart,
      windowEnd,
      bucketSizeInMinutes,
    };

    const reader: ReleaseHealthDataReader =
      options.reader || ReleaseHealthAnalyzer.defaultReader;
    const graceful: boolean = options.gracefulDegradation !== false;

    const safeRead: <T>(
      label: string,
      fn: () => Promise<T>,
      fallback: T,
    ) => Promise<T> = async <T>(
      label: string,
      fn: () => Promise<T>,
      fallback: T,
    ): Promise<T> => {
      try {
        return await fn();
      } catch (error: unknown) {
        if (!graceful) {
          throw error;
        }

        logger.debug(
          `ReleaseHealthAnalyzer degraded gracefully on ${label} read for project ${options.projectId.toString()}, version ${version}: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
        return fallback;
      }
    };

    const [changeEvents, spanBuckets, sessionBuckets, exceptionMetrics]: [
      Array<ReleaseChangeEventRecord>,
      Array<ReleaseSpanBucketRow>,
      Array<ReleaseSessionBucketRow>,
      ReleaseExceptionMetricsRow,
    ] = await Promise.all([
      safeRead(
        "change-events",
        () => {
          return reader.readChangeEvents(queryParams);
        },
        [],
      ),
      safeRead(
        "spans",
        () => {
          return reader.readSpanBuckets(queryParams);
        },
        [],
      ),
      safeRead(
        "rum-sessions",
        () => {
          return reader.readSessionBuckets(queryParams);
        },
        [],
      ),
      safeRead(
        "exceptions",
        () => {
          return reader.readExceptionMetrics(queryParams);
        },
        { unhandledExceptionCount: 0, newExceptionCount: 0 },
      ),
    ]);

    const { manifest, isRolledBack, rolledBackAt, rolledBackToVersion } =
      extractManifestAndRollback({
        events: changeEvents,
        version,
        windowStart,
        environment,
      });

    const adoptionCurve: ReleaseAdoptionCurve = buildAdoptionCurve({
      version,
      windowStart,
      windowEnd,
      bucketSizeInMinutes,
      spanBuckets,
      sessionBuckets,
    });

    let totalRequests: number = 0;
    let errorRequests: number = 0;
    let totalSpansAllVersions: number = 0;

    for (const bucket of spanBuckets) {
      totalRequests += toNonNegativeCount(bucket.releaseSpanCount);
      errorRequests += toNonNegativeCount(bucket.releaseErrorSpanCount);
      totalSpansAllVersions += toNonNegativeCount(bucket.totalSpanCount);
    }

    let totalSessions: number = 0;
    let crashedSessions: number = 0;
    let totalSessionsAllVersions: number = 0;

    for (const bucket of sessionBuckets) {
      totalSessions += toNonNegativeCount(bucket.releaseSessionCount);
      crashedSessions += toNonNegativeCount(bucket.releaseCrashedSessionCount);
      totalSessionsAllVersions += toNonNegativeCount(bucket.totalSessionCount);
    }

    const crashFreeMetrics: ReleaseCrashFreeMetrics = {
      totalSessions,
      crashedSessions: Math.min(totalSessions, crashedSessions),
      crashFreeSessionRate: computeCrashFreeRate(
        totalSessions,
        crashedSessions,
      ),
      totalRequests,
      errorRequests: Math.min(totalRequests, errorRequests),
      crashFreeRequestRate: computeCrashFreeRate(totalRequests, errorRequests),
      unhandledExceptionCount: toNonNegativeCount(
        exceptionMetrics.unhandledExceptionCount,
      ),
      newExceptionCount: toNonNegativeCount(exceptionMetrics.newExceptionCount),
    };

    const spanAdoptionPercentage: number | null = computeAdoptionPercentage(
      totalRequests,
      totalSpansAllVersions,
    );
    const sessionAdoptionPercentage: number | null = computeAdoptionPercentage(
      totalSessions,
      totalSessionsAllVersions,
    );

    const adoptionPercentage: number | null =
      adoptionCurve.currentAdoptionPercentage !== null
        ? adoptionCurve.currentAdoptionPercentage
        : sessionAdoptionPercentage !== null
          ? sessionAdoptionPercentage
          : spanAdoptionPercentage;

    const statusDerivation: ReleaseStatusDerivation = deriveReleaseStatus({
      adoptionPercentage,
      crashFreeMetrics,
      isRolledBack,
      rolledBackToVersion,
      thresholds: options.thresholds,
    });

    return {
      version,
      status: statusDerivation.status,
      manifest,
      adoptionPercentage,
      spanAdoptionPercentage,
      sessionAdoptionPercentage,
      crashFreeMetrics,
      adoptionCurve,
      healthReasons: statusDerivation.reasons,
      isRolledBack,
      ...(rolledBackAt ? { rolledBackAt } : {}),
      ...(rolledBackToVersion ? { rolledBackToVersion } : {}),
      windowStart,
      windowEnd,
    };
  }
}
