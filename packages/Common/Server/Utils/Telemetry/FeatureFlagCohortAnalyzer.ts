import { SpanStatus } from "../../../Models/AnalyticsModels/Span";
import Service from "../../../Models/DatabaseModels/Service";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../Types/BaseDatabase/Includes";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  CompareFeatureFlagVariantsInput,
  FEATURE_FLAG_CLICKHOUSE_ATTRIBUTE_KEYS,
  FEATURE_FLAG_KEY_ATTRIBUTE,
  FeatureFlagCohortComparison,
  FeatureFlagCohortThresholds,
  FeatureFlagComparisonVerdict,
  FeatureFlagEvaluation,
  FeatureFlagVariantMetrics,
  computeLatencyPercentileMs,
  compareFeatureFlagVariants,
  extractFeatureFlagsFromAttributes,
  extractFeatureFlagsFromRumSession,
  extractFeatureFlagsFromSpan,
} from "../../../Utils/Telemetry/FeatureFlagAttributes";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../Services/ExceptionInstanceService";
import RumSessionService from "../../Services/RumSessionService";
import ServiceService from "../../Services/ServiceService";
import SpanService from "../../Services/SpanService";
import QueryHelper from "../../Types/Database/QueryHelper";
import { granulesWithAnyAttributeKey } from "../AnalyticsDatabase/AttributeKeyPrefilter";
import { getQuerySettings } from "../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import logger from "../Logger";

/*
 * Server-side ClickHouse cohort analyzer for OpenTelemetry `feature_flag.*`
 * telemetry (#13214).
 *
 * Queries spans (both attributes and `feature_flag` / `feature_flag.evaluation`
 * span events), exceptions (originals only via EXCEPTION_ORIGINALS_SQL), and
 * optionally RUM sessions strictly scoped to a single `projectId`, bounded by
 * explicit row caps and execution timeouts, and delegates all statistical
 * regression math to the pure `compareFeatureFlagVariants` evaluator.
 */

export const FEATURE_FLAG_MAX_SPAN_ROWS: number = 20_000;
export const FEATURE_FLAG_MAX_EXCEPTION_ROWS: number = 20_000;
export const FEATURE_FLAG_MAX_RUM_SESSION_ROWS: number = 10_000;
export const FEATURE_FLAG_MAX_COHORT_GROUPS: number = 100;
export const FEATURE_FLAG_MAX_VARIANTS_PER_FLAG: number = 25;
export const FEATURE_FLAG_QUERY_TIMEOUT_SECONDS: number = 20;

export interface FeatureFlagSpanRow {
  traceId?: string | undefined;
  spanId?: string | undefined;
  primaryEntityId: string;
  statusCode: number;
  durationUnixNano: number;
  hasException?: boolean | undefined;
  attributes?: unknown;
  events?: unknown;
}

export interface FeatureFlagExceptionRow {
  primaryEntityId: string;
  traceId?: string | undefined;
  spanId?: string | undefined;
  exceptionType?: string | undefined;
  attributes?: unknown;
}

export interface FeatureFlagRumSessionRow {
  sessionId?: string | undefined;
  primaryEntityId: string;
  errorCount: number;
  attributes?: unknown;
}

export interface FeatureFlagReadParams {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  serviceIds?: Array<ObjectID> | undefined;
  excludedServiceIds?: Array<ObjectID> | undefined;
  flagKey?: string | undefined;
  limit?: number | undefined;
}

export interface FeatureFlagCohortReaders {
  readSpans?:
    | ((params: FeatureFlagReadParams) => Promise<Array<FeatureFlagSpanRow>>)
    | undefined;
  readExceptions?:
    | ((
        params: FeatureFlagReadParams,
      ) => Promise<Array<FeatureFlagExceptionRow>>)
    | undefined;
  readRumSessions?:
    | ((
        params: FeatureFlagReadParams,
      ) => Promise<Array<FeatureFlagRumSessionRow>>)
    | undefined;
  readServiceNames?:
    | ((
        projectId: ObjectID,
        serviceIds: Array<string>,
      ) => Promise<Dictionary<string>>)
    | undefined;
}

export interface FeatureFlagCohortAnalysisRequest {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  serviceId?: ObjectID | undefined;
  serviceIds?: Array<ObjectID> | undefined;
  excludedServiceIds?: Array<ObjectID> | undefined;
  rumApplicationIds?: Array<ObjectID> | undefined;
  excludedRumApplicationIds?: Array<ObjectID> | undefined;
  flagKey?: string | undefined;
  includeRum?: boolean | undefined;
  groupByService?: boolean | undefined;
  sensitivityMultiplier?: number | undefined;
  thresholds?: Partial<FeatureFlagCohortThresholds> | undefined;
  maxSpanRows?: number | undefined;
  maxExceptionRows?: number | undefined;
  maxRumSessionRows?: number | undefined;
  readers?: FeatureFlagCohortReaders | undefined;
}

export interface FeatureFlagCohortAnalysisResult {
  comparisons: Array<FeatureFlagCohortComparison>;
  spansScanned: number;
  exceptionsScanned: number;
  rumSessionsScanned: number;
  truncatedFlags: boolean;
}

interface MutableVariantAccumulator {
  variant: string;
  spanCount: number;
  errorSpanCount: number;
  durationsMs: Array<number>;
  durationSumMs: number;
  exceptionCount: number;
  attributedExceptionSpanIds: Set<string>;
  rumSessionCount: number;
  rumErrorSessionCount: number;
  sampleTraceId?: string | undefined;
  providerName?: string | undefined;
}

interface MutableCohortGroup {
  serviceId: string;
  flagKey: string;
  providerName?: string | undefined;
  variants: Map<string, MutableVariantAccumulator>;
}

function compareAscii(a: string, b: string): number {
  if (a < b) {
    return -1;
  }
  if (a > b) {
    return 1;
  }
  return 0;
}

function toSafeNumber(value: unknown): number {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : 0;
  }
  if (typeof value === "string" && value.trim()) {
    const parsed: number = Number(value);
    return Number.isFinite(parsed) ? parsed : 0;
  }
  return 0;
}

function toSafeBoolean(value: unknown): boolean {
  if (typeof value === "boolean") {
    return value;
  }
  if (typeof value === "number") {
    return value !== 0;
  }
  if (typeof value === "string") {
    const lower: string = value.trim().toLowerCase();
    return lower === "true" || lower === "1";
  }
  return false;
}

function clampLimit(requested: number | undefined, defaultMax: number): number {
  if (
    requested === undefined ||
    !Number.isFinite(requested) ||
    requested <= 0
  ) {
    return defaultMax;
  }
  return Math.min(defaultMax, Math.max(1, Math.floor(requested)));
}

function appendEntityFilters(
  statement: Statement,
  serviceIds?: Array<ObjectID> | undefined,
  excludedServiceIds?: Array<ObjectID> | undefined,
): void {
  if (serviceIds && serviceIds.length > 0) {
    statement.append(
      SQL` AND primaryEntityId IN (${{
        type: TableColumnType.ObjectID,
        value: new Includes(serviceIds),
      }})`,
    );
  }

  if (excludedServiceIds && excludedServiceIds.length > 0) {
    statement.append(
      SQL` AND primaryEntityId NOT IN (${{
        type: TableColumnType.ObjectID,
        value: new Includes(excludedServiceIds),
      }})`,
    );
  }
}

/**
 * Parameterized ClickHouse query for spans carrying OTel `feature_flag.*`
 * attributes. Uses `indexHint(hasAny(attributeKeys, ...))` so ClickHouse skips
 * granules with no feature flag attributes.
 */
export function buildSpanAttributeFeatureFlagStatement(
  params: FeatureFlagReadParams,
): Statement {
  const limit: number = clampLimit(params.limit, FEATURE_FLAG_MAX_SPAN_ROWS);
  const statement: Statement = SQL`SELECT traceId, spanId, primaryEntityId, statusCode, durationUnixNano, hasException, attributes, events FROM ${AnalyticsTableName.Span} WHERE projectId = ${{
    type: TableColumnType.ObjectID,
    value: params.projectId,
  }} AND startTime >= ${{
    type: TableColumnType.DateTime64,
    value: params.startTime,
  }} AND startTime <= ${{
    type: TableColumnType.DateTime64,
    value: params.endTime,
  }}`;

  appendEntityFilters(statement, params.serviceIds, params.excludedServiceIds);

  statement.append(SQL` AND `);
  statement.append(
    granulesWithAnyAttributeKey(FEATURE_FLAG_CLICKHOUSE_ATTRIBUTE_KEYS),
  );
  statement.append(
    SQL` AND hasAny(mapKeys(attributes), ${{
      type: TableColumnType.ArrayText,
      value: [...FEATURE_FLAG_CLICKHOUSE_ATTRIBUTE_KEYS],
    }})`,
  );

  if (params.flagKey) {
    statement.append(
      SQL` AND (attributes[${{
        type: TableColumnType.Text,
        value: FEATURE_FLAG_KEY_ATTRIBUTE,
      }}] = ${{
        type: TableColumnType.Text,
        value: params.flagKey,
      }} OR mapContains(attributes, ${{
        type: TableColumnType.Text,
        value: `feature_flags.${params.flagKey}`,
      }}) OR positionCaseInsensitive(attributes['feature_flags'], ${{
        type: TableColumnType.Text,
        value: params.flagKey,
      }}) > 0)`,
    );
  }

  statement.append(
    SQL` ORDER BY startTime DESC LIMIT ${{
      type: TableColumnType.Number,
      value: limit,
    }}`,
  );
  statement.append(
    getQuerySettings({
      maxExecutionTimeInSeconds: FEATURE_FLAG_QUERY_TIMEOUT_SECONDS,
    }),
  );

  return statement;
}

/**
 * Parameterized ClickHouse query for spans whose serialized JSON `events`
 * column contains OTel `feature_flag` / `feature_flag.evaluation` span events.
 */
export function buildSpanEventFeatureFlagStatement(
  params: FeatureFlagReadParams,
): Statement {
  const limit: number = clampLimit(params.limit, FEATURE_FLAG_MAX_SPAN_ROWS);
  const statement: Statement = SQL`SELECT traceId, spanId, primaryEntityId, statusCode, durationUnixNano, hasException, attributes, events FROM ${AnalyticsTableName.Span} WHERE projectId = ${{
    type: TableColumnType.ObjectID,
    value: params.projectId,
  }} AND startTime >= ${{
    type: TableColumnType.DateTime64,
    value: params.startTime,
  }} AND startTime <= ${{
    type: TableColumnType.DateTime64,
    value: params.endTime,
  }}`;

  appendEntityFilters(statement, params.serviceIds, params.excludedServiceIds);

  statement.append(
    SQL` AND length(events) > 2 AND positionCaseInsensitive(events, ${{
      type: TableColumnType.Text,
      value: "feature_flag",
    }}) > 0`,
  );

  if (params.flagKey) {
    statement.append(
      SQL` AND positionCaseInsensitive(events, ${{
        type: TableColumnType.Text,
        value: params.flagKey,
      }}) > 0`,
    );
  }

  statement.append(
    SQL` ORDER BY startTime DESC LIMIT ${{
      type: TableColumnType.Number,
      value: limit,
    }}`,
  );
  statement.append(
    getQuerySettings({
      maxExecutionTimeInSeconds: FEATURE_FLAG_QUERY_TIMEOUT_SECONDS,
    }),
  );

  return statement;
}

/**
 * Parameterized ClickHouse query for original (non-duplicate) exception
 * occurrences carrying `feature_flag.*` attributes. Always appends
 * `EXCEPTION_ORIGINALS_SQL` (`duplicateOf = ''`).
 */
export function buildExceptionFeatureFlagStatement(
  params: FeatureFlagReadParams,
): Statement {
  const limit: number = clampLimit(
    params.limit,
    FEATURE_FLAG_MAX_EXCEPTION_ROWS,
  );
  const statement: Statement = SQL`SELECT primaryEntityId, traceId, spanId, exceptionType, attributes FROM ${AnalyticsTableName.ExceptionInstance} WHERE projectId = ${{
    type: TableColumnType.ObjectID,
    value: params.projectId,
  }} AND time >= ${{
    type: TableColumnType.DateTime64,
    value: params.startTime,
  }} AND time <= ${{
    type: TableColumnType.DateTime64,
    value: params.endTime,
  }}`;

  statement.append(` AND ${EXCEPTION_ORIGINALS_SQL}`);
  appendEntityFilters(statement, params.serviceIds, params.excludedServiceIds);

  statement.append(SQL` AND `);
  statement.append(
    granulesWithAnyAttributeKey(FEATURE_FLAG_CLICKHOUSE_ATTRIBUTE_KEYS),
  );
  statement.append(
    SQL` AND hasAny(mapKeys(attributes), ${{
      type: TableColumnType.ArrayText,
      value: [...FEATURE_FLAG_CLICKHOUSE_ATTRIBUTE_KEYS],
    }})`,
  );

  if (params.flagKey) {
    statement.append(
      SQL` AND (attributes[${{
        type: TableColumnType.Text,
        value: FEATURE_FLAG_KEY_ATTRIBUTE,
      }}] = ${{
        type: TableColumnType.Text,
        value: params.flagKey,
      }} OR mapContains(attributes, ${{
        type: TableColumnType.Text,
        value: `feature_flags.${params.flagKey}`,
      }}) OR positionCaseInsensitive(attributes['feature_flags'], ${{
        type: TableColumnType.Text,
        value: params.flagKey,
      }}) > 0)`,
    );
  }

  statement.append(
    SQL` ORDER BY time DESC LIMIT ${{
      type: TableColumnType.Number,
      value: limit,
    }}`,
  );
  statement.append(
    getQuerySettings({
      maxExecutionTimeInSeconds: FEATURE_FLAG_QUERY_TIMEOUT_SECONDS,
    }),
  );

  return statement;
}

/**
 * Parameterized ClickHouse query for finalized RUM sessions carrying
 * `feature_flag.*` or `feature_flags.*` attributes, collapsing
 * ReplacingMergeTree versions via `ORDER BY version DESC LIMIT 1 BY projectId, sessionId`.
 */
export function buildRumSessionFeatureFlagStatement(
  params: FeatureFlagReadParams,
): Statement {
  const limit: number = clampLimit(
    params.limit,
    FEATURE_FLAG_MAX_RUM_SESSION_ROWS,
  );
  const inner: Statement = SQL`SELECT projectId, sessionId, primaryEntityId, errorCount, attributes, version FROM ${AnalyticsTableName.RumSession} WHERE projectId = ${{
    type: TableColumnType.ObjectID,
    value: params.projectId,
  }} AND startTime >= ${{
    type: TableColumnType.DateTime64,
    value: params.startTime,
  }} AND startTime <= ${{
    type: TableColumnType.DateTime64,
    value: params.endTime,
  }} AND isFinalized = 1`;

  appendEntityFilters(inner, params.serviceIds, params.excludedServiceIds);

  inner.append(
    SQL` AND arrayExists(k -> startsWith(k, ${{
      type: TableColumnType.Text,
      value: "feature_flag",
    }}), attributeKeys) ORDER BY version DESC LIMIT 1 BY projectId, sessionId`,
  );

  const statement: Statement = SQL`SELECT sessionId, primaryEntityId, errorCount, attributes FROM (`;
  statement.append(inner);
  statement.append(
    SQL`) LIMIT ${{
      type: TableColumnType.Number,
      value: limit,
    }}`,
  );
  statement.append(
    getQuerySettings({
      maxExecutionTimeInSeconds: FEATURE_FLAG_QUERY_TIMEOUT_SECONDS,
    }),
  );

  return statement;
}

function parseSpanRows(rows: Array<JSONObject>): Array<FeatureFlagSpanRow> {
  return rows.map((row: JSONObject): FeatureFlagSpanRow => {
    return {
      traceId: row["traceId"] ? String(row["traceId"]) : undefined,
      spanId: row["spanId"] ? String(row["spanId"]) : undefined,
      primaryEntityId: row["primaryEntityId"]
        ? String(row["primaryEntityId"])
        : "",
      statusCode: toSafeNumber(row["statusCode"]),
      durationUnixNano: toSafeNumber(row["durationUnixNano"]),
      hasException: toSafeBoolean(row["hasException"]),
      attributes: row["attributes"],
      events: row["events"],
    };
  });
}

function parseExceptionRows(
  rows: Array<JSONObject>,
): Array<FeatureFlagExceptionRow> {
  return rows.map((row: JSONObject): FeatureFlagExceptionRow => {
    return {
      primaryEntityId: row["primaryEntityId"]
        ? String(row["primaryEntityId"])
        : "",
      traceId: row["traceId"] ? String(row["traceId"]) : undefined,
      spanId: row["spanId"] ? String(row["spanId"]) : undefined,
      exceptionType: row["exceptionType"]
        ? String(row["exceptionType"])
        : undefined,
      attributes: row["attributes"],
    };
  });
}

function parseRumSessionRows(
  rows: Array<JSONObject>,
): Array<FeatureFlagRumSessionRow> {
  return rows.map((row: JSONObject): FeatureFlagRumSessionRow => {
    return {
      sessionId: row["sessionId"] ? String(row["sessionId"]) : undefined,
      primaryEntityId: row["primaryEntityId"]
        ? String(row["primaryEntityId"])
        : "",
      errorCount: toSafeNumber(row["errorCount"]),
      attributes: row["attributes"],
    };
  });
}

function deduplicateSpanRows(
  rows: ReadonlyArray<FeatureFlagSpanRow>,
): Array<FeatureFlagSpanRow> {
  const seen: Set<string> = new Set<string>();
  const unique: Array<FeatureFlagSpanRow> = [];

  for (let i: number = 0; i < rows.length; i++) {
    const row: FeatureFlagSpanRow = rows[i]!;
    if (row.spanId) {
      const key: string = `${row.traceId || ""}:${row.spanId}`;
      if (seen.has(key)) {
        continue;
      }
      seen.add(key);
    }
    unique.push(row);
  }

  return unique;
}

function countSpanExceptionEvents(events: unknown): number {
  let parsed: unknown = events;
  if (typeof parsed === "string") {
    const trimmed: string = parsed.trim();
    if (!trimmed.startsWith("[")) {
      return 0;
    }
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      return 0;
    }
  }

  if (!Array.isArray(parsed)) {
    return 0;
  }

  let count: number = 0;
  for (const rawEvent of parsed) {
    let eventObj: unknown = rawEvent;
    if (typeof eventObj === "string") {
      try {
        eventObj = JSON.parse(eventObj);
      } catch {
        continue;
      }
    }
    if (
      eventObj &&
      typeof eventObj === "object" &&
      !Array.isArray(eventObj) &&
      typeof (eventObj as Record<string, unknown>)["name"] === "string" &&
      ((eventObj as Record<string, unknown>)["name"] as string)
        .trim()
        .toLowerCase() === "exception"
    ) {
      count++;
    }
  }

  return count;
}

export default class FeatureFlagCohortAnalyzer {
  public static async readDefaultSpans(
    params: FeatureFlagReadParams,
  ): Promise<Array<FeatureFlagSpanRow>> {
    const [attrResult, eventResult]: [
      PromiseSettledResult<Array<FeatureFlagSpanRow>>,
      PromiseSettledResult<Array<FeatureFlagSpanRow>>,
    ] = await Promise.allSettled([
      (async (): Promise<Array<FeatureFlagSpanRow>> => {
        const res: Results = await SpanService.executeQuery(
          buildSpanAttributeFeatureFlagStatement(params),
        );
        const json: DbJSONResponse = await res.json<{
          data?: Array<JSONObject>;
        }>();
        return parseSpanRows(json.data || []);
      })(),
      (async (): Promise<Array<FeatureFlagSpanRow>> => {
        const res: Results = await SpanService.executeQuery(
          buildSpanEventFeatureFlagStatement(params),
        );
        const json: DbJSONResponse = await res.json<{
          data?: Array<JSONObject>;
        }>();
        return parseSpanRows(json.data || []);
      })(),
    ]);

    if (attrResult.status === "rejected" && eventResult.status === "rejected") {
      throw attrResult.reason;
    }

    const combined: Array<FeatureFlagSpanRow> = [];
    if (attrResult.status === "fulfilled") {
      combined.push(...attrResult.value);
    } else {
      logger.debug(
        `FeatureFlagCohortAnalyzer: span attribute read failed (continuing with span events): ${attrResult.reason}`,
      );
    }

    if (eventResult.status === "fulfilled") {
      combined.push(...eventResult.value);
    } else {
      logger.debug(
        `FeatureFlagCohortAnalyzer: span event read failed (continuing with span attributes): ${eventResult.reason}`,
      );
    }

    return deduplicateSpanRows(combined);
  }

  public static async readDefaultExceptions(
    params: FeatureFlagReadParams,
  ): Promise<Array<FeatureFlagExceptionRow>> {
    const res: Results = await ExceptionInstanceService.executeQuery(
      buildExceptionFeatureFlagStatement(params),
    );
    const json: DbJSONResponse = await res.json<{
      data?: Array<JSONObject>;
    }>();
    return parseExceptionRows(json.data || []);
  }

  public static async readDefaultRumSessions(
    params: FeatureFlagReadParams,
  ): Promise<Array<FeatureFlagRumSessionRow>> {
    const res: Results = await RumSessionService.executeQuery(
      buildRumSessionFeatureFlagStatement(params),
    );
    const json: DbJSONResponse = await res.json<{
      data?: Array<JSONObject>;
    }>();
    return parseRumSessionRows(json.data || []);
  }

  public static async readDefaultServiceNames(
    projectId: ObjectID,
    serviceIds: Array<string>,
  ): Promise<Dictionary<string>> {
    const validIds: Array<ObjectID> = Array.from(new Set(serviceIds))
      .filter((id: string): boolean => {
        return ObjectID.isValidUUID(id);
      })
      .map((id: string): ObjectID => {
        return new ObjectID(id);
      });

    if (validIds.length === 0) {
      return {};
    }

    const names: Dictionary<string> = {};
    try {
      const services: Array<Service> = await ServiceService.findBy({
        query: {
          projectId,
          _id: QueryHelper.any(validIds),
        } as never,
        select: { _id: true, name: true },
        limit: validIds.length,
        skip: 0,
        props: { isRoot: true },
      });

      for (const service of services) {
        if (service._id && service.name) {
          names[service._id.toString()] = service.name;
        }
      }
    } catch (error) {
      logger.debug(
        `FeatureFlagCohortAnalyzer: could not resolve service names: ${error}`,
      );
    }

    return names;
  }

  /**
   * Query ClickHouse (or injected readers) for feature-flag-annotated spans,
   * exceptions, and optionally RUM sessions over `[startTime, endTime]`, build
   * per-variant cohort statistics, and evaluate regressions deterministically.
   */
  public static async analyze(
    request: FeatureFlagCohortAnalysisRequest,
  ): Promise<FeatureFlagCohortAnalysisResult> {
    const effectiveServiceIds: Array<ObjectID> | undefined =
      request.serviceIds !== undefined
        ? request.serviceIds
        : request.serviceId
          ? [request.serviceId]
          : undefined;

    // Empty explicit allowlist means the caller has no readable services (fail-closed).
    const spanAllowed: boolean =
      effectiveServiceIds === undefined || effectiveServiceIds.length > 0;

    const effectiveRumIds: Array<ObjectID> | undefined =
      request.rumApplicationIds !== undefined
        ? request.rumApplicationIds
        : request.serviceId
          ? [request.serviceId]
          : undefined;
    const rumAllowed: boolean =
      request.includeRum !== false &&
      (effectiveRumIds === undefined || effectiveRumIds.length > 0);

    if (!spanAllowed && !rumAllowed) {
      return {
        comparisons: [],
        spansScanned: 0,
        exceptionsScanned: 0,
        rumSessionsScanned: 0,
        truncatedFlags: false,
      };
    }

    const trimmedFlagKey: string | undefined =
      request.flagKey?.trim() || undefined;
    const spanParams: FeatureFlagReadParams = {
      projectId: request.projectId,
      startTime: request.startTime,
      endTime: request.endTime,
      ...(effectiveServiceIds ? { serviceIds: effectiveServiceIds } : {}),
      ...(request.excludedServiceIds && request.excludedServiceIds.length > 0
        ? { excludedServiceIds: request.excludedServiceIds }
        : {}),
      ...(trimmedFlagKey ? { flagKey: trimmedFlagKey } : {}),
      limit: clampLimit(request.maxSpanRows, FEATURE_FLAG_MAX_SPAN_ROWS),
    };

    const exceptionParams: FeatureFlagReadParams = {
      ...spanParams,
      limit: clampLimit(
        request.maxExceptionRows,
        FEATURE_FLAG_MAX_EXCEPTION_ROWS,
      ),
    };

    const rumParams: FeatureFlagReadParams = {
      projectId: request.projectId,
      startTime: request.startTime,
      endTime: request.endTime,
      ...(effectiveRumIds ? { serviceIds: effectiveRumIds } : {}),
      ...(request.excludedRumApplicationIds &&
      request.excludedRumApplicationIds.length > 0
        ? { excludedServiceIds: request.excludedRumApplicationIds }
        : {}),
      ...(trimmedFlagKey ? { flagKey: trimmedFlagKey } : {}),
      limit: clampLimit(
        request.maxRumSessionRows,
        FEATURE_FLAG_MAX_RUM_SESSION_ROWS,
      ),
    };

    const readSpansFn: (
      params: FeatureFlagReadParams,
    ) => Promise<Array<FeatureFlagSpanRow>> =
      request.readers?.readSpans || FeatureFlagCohortAnalyzer.readDefaultSpans;
    const readExceptionsFn: (
      params: FeatureFlagReadParams,
    ) => Promise<Array<FeatureFlagExceptionRow>> =
      request.readers?.readExceptions ||
      FeatureFlagCohortAnalyzer.readDefaultExceptions;
    const readRumFn: (
      params: FeatureFlagReadParams,
    ) => Promise<Array<FeatureFlagRumSessionRow>> =
      request.readers?.readRumSessions ||
      FeatureFlagCohortAnalyzer.readDefaultRumSessions;

    const [spans, exceptions, rumSessions]: [
      Array<FeatureFlagSpanRow>,
      Array<FeatureFlagExceptionRow>,
      Array<FeatureFlagRumSessionRow>,
    ] = await Promise.all([
      spanAllowed ? readSpansFn(spanParams) : Promise.resolve([]),
      spanAllowed
        ? readExceptionsFn(exceptionParams).catch((error: unknown) => {
            logger.debug(
              `FeatureFlagCohortAnalyzer: exception read failed (continuing with span signals): ${error}`,
            );
            return [];
          })
        : Promise.resolve([]),
      rumAllowed
        ? readRumFn(rumParams).catch((error: unknown) => {
            logger.debug(
              `FeatureFlagCohortAnalyzer: RUM session read failed (continuing without RUM): ${error}`,
            );
            return [];
          })
        : Promise.resolve([]),
    ]);

    const dedupedSpans: Array<FeatureFlagSpanRow> = deduplicateSpanRows(spans);
    const groupByService: boolean = request.groupByService !== false;
    const groups: Map<string, MutableCohortGroup> = new Map<
      string,
      MutableCohortGroup
    >();
    let truncatedFlags: boolean = false;

    const matchesFlagFilter: (flagKey: string) => boolean = (
      flagKey: string,
    ): boolean => {
      if (!trimmedFlagKey) {
        return true;
      }
      return flagKey === trimmedFlagKey;
    };

    const getOrCreateVariant: (
      serviceId: string,
      evaluation: FeatureFlagEvaluation,
    ) => MutableVariantAccumulator | null = (
      serviceId: string,
      evaluation: FeatureFlagEvaluation,
    ): MutableVariantAccumulator | null => {
      if (!matchesFlagFilter(evaluation.flagKey)) {
        return null;
      }

      const normalizedServiceId: string = groupByService
        ? serviceId.trim() || "unknown"
        : "project";
      const groupKey: string = `${normalizedServiceId}\u0000${evaluation.flagKey}`;
      let group: MutableCohortGroup | undefined = groups.get(groupKey);

      if (!group) {
        if (groups.size >= FEATURE_FLAG_MAX_COHORT_GROUPS) {
          truncatedFlags = true;
          return null;
        }
        group = {
          serviceId: normalizedServiceId,
          flagKey: evaluation.flagKey,
          ...(evaluation.providerName
            ? { providerName: evaluation.providerName }
            : {}),
          variants: new Map<string, MutableVariantAccumulator>(),
        };
        groups.set(groupKey, group);
      } else if (!group.providerName && evaluation.providerName) {
        group.providerName = evaluation.providerName;
      }

      let acc: MutableVariantAccumulator | undefined = group.variants.get(
        evaluation.variant,
      );
      if (!acc) {
        if (group.variants.size >= FEATURE_FLAG_MAX_VARIANTS_PER_FLAG) {
          return null;
        }
        acc = {
          variant: evaluation.variant,
          spanCount: 0,
          errorSpanCount: 0,
          durationsMs: [],
          durationSumMs: 0,
          exceptionCount: 0,
          attributedExceptionSpanIds: new Set<string>(),
          rumSessionCount: 0,
          rumErrorSessionCount: 0,
          ...(evaluation.providerName
            ? { providerName: evaluation.providerName }
            : {}),
        };
        group.variants.set(evaluation.variant, acc);
      } else if (!acc.providerName && evaluation.providerName) {
        acc.providerName = evaluation.providerName;
      }

      return acc;
    };

    // 1. Ingest exception rows first so we know which spanIds already have attributed exceptions.
    for (const row of exceptions) {
      const evals: Array<FeatureFlagEvaluation> =
        extractFeatureFlagsFromAttributes(row.attributes, "attribute");

      for (const evaluation of evals) {
        const acc: MutableVariantAccumulator | null = getOrCreateVariant(
          row.primaryEntityId || "",
          evaluation,
        );
        if (!acc) {
          continue;
        }
        acc.exceptionCount++;
        if (row.spanId) {
          acc.attributedExceptionSpanIds.add(row.spanId);
        }
        if (!acc.sampleTraceId && row.traceId) {
          acc.sampleTraceId = row.traceId;
        }
      }
    }

    // 2. Ingest spans (attributes + span events).
    for (const row of dedupedSpans) {
      const evals: Array<FeatureFlagEvaluation> = extractFeatureFlagsFromSpan({
        attributes: row.attributes,
        events: row.events,
      });

      if (evals.length === 0) {
        continue;
      }

      const isError: boolean = Number(row.statusCode) === SpanStatus.Error;
      const durationMs: number = Math.max(
        0,
        toSafeNumber(row.durationUnixNano) / 1_000_000,
      );
      const spanExceptionEventCount: number = row.hasException
        ? Math.max(1, countSpanExceptionEvents(row.events))
        : 0;

      for (const evaluation of evals) {
        const acc: MutableVariantAccumulator | null = getOrCreateVariant(
          row.primaryEntityId || "",
          evaluation,
        );
        if (!acc) {
          continue;
        }

        acc.spanCount++;
        if (isError) {
          acc.errorSpanCount++;
          if (row.traceId) {
            // Prefer an errored trace as the sample trace for triage.
            acc.sampleTraceId = row.traceId;
          }
        } else if (!acc.sampleTraceId && row.traceId) {
          acc.sampleTraceId = row.traceId;
        }

        acc.durationsMs.push(durationMs);
        acc.durationSumMs += durationMs;

        if (
          spanExceptionEventCount > 0 &&
          (!row.spanId || !acc.attributedExceptionSpanIds.has(row.spanId))
        ) {
          acc.exceptionCount += spanExceptionEventCount;
        }
      }
    }

    // 3. Ingest RUM sessions (attributes).
    for (const row of rumSessions) {
      const evals: Array<FeatureFlagEvaluation> =
        extractFeatureFlagsFromRumSession({
          attributes: row.attributes,
        });

      const hasError: boolean = toSafeNumber(row.errorCount) > 0;

      for (const evaluation of evals) {
        const acc: MutableVariantAccumulator | null = getOrCreateVariant(
          row.primaryEntityId || "",
          evaluation,
        );
        if (!acc) {
          continue;
        }
        acc.rumSessionCount++;
        if (hasError) {
          acc.rumErrorSessionCount++;
        }
      }
    }

    // Resolve service names for observed entities.
    const serviceIdsToResolve: Array<string> = Array.from(
      new Set(
        Array.from(groups.values())
          .map((g: MutableCohortGroup): string => {
            return g.serviceId;
          })
          .filter((id: string): boolean => {
            return id !== "project" && id !== "unknown";
          }),
      ),
    );

    const readServiceNamesFn: (
      projectId: ObjectID,
      serviceIds: Array<string>,
    ) => Promise<Dictionary<string>> =
      request.readers?.readServiceNames ||
      FeatureFlagCohortAnalyzer.readDefaultServiceNames;

    const serviceNames: Dictionary<string> =
      serviceIdsToResolve.length > 0
        ? await readServiceNamesFn(
            request.projectId,
            serviceIdsToResolve,
          ).catch((): Dictionary<string> => {
            return {};
          })
        : {};

    const comparisons: Array<FeatureFlagCohortComparison> = [];

    for (const group of groups.values()) {
      const resolvedServiceName: string | undefined =
        serviceNames[group.serviceId];
      const variantMetrics: Array<FeatureFlagVariantMetrics> = [];

      for (const acc of group.variants.values()) {
        const sortedDurations: Array<number> = [...acc.durationsMs].sort(
          (a: number, b: number): number => {
            return a - b;
          },
        );

        const p99LatencyMs: number = computeLatencyPercentileMs(
          sortedDurations,
          0.99,
        );
        const p50LatencyMs: number = computeLatencyPercentileMs(
          sortedDurations,
          0.5,
        );
        const avgLatencyMs: number =
          acc.spanCount > 0
            ? Math.round((acc.durationSumMs / acc.spanCount) * 100) / 100
            : 0;

        variantMetrics.push({
          variant: acc.variant,
          spanCount: acc.spanCount,
          errorSpanCount: acc.errorSpanCount,
          p99LatencyMs,
          p50LatencyMs,
          avgLatencyMs,
          exceptionCount: acc.exceptionCount,
          ...(acc.rumSessionCount > 0
            ? {
                rumSessionCount: acc.rumSessionCount,
                rumErrorSessionCount: acc.rumErrorSessionCount,
              }
            : {}),
          ...(acc.sampleTraceId ? { sampleTraceId: acc.sampleTraceId } : {}),
          ...(acc.providerName ? { providerName: acc.providerName } : {}),
          ...(groupByService ? { serviceId: group.serviceId } : {}),
          ...(resolvedServiceName ? { serviceName: resolvedServiceName } : {}),
        });
      }

      const compareInput: CompareFeatureFlagVariantsInput = {
        flagKey: group.flagKey,
        variants: variantMetrics,
        ...(group.providerName ? { providerName: group.providerName } : {}),
        ...(groupByService ? { serviceId: group.serviceId } : {}),
        ...(resolvedServiceName ? { serviceName: resolvedServiceName } : {}),
        ...(request.sensitivityMultiplier !== undefined
          ? { sensitivityMultiplier: request.sensitivityMultiplier }
          : {}),
        ...(request.thresholds ? { thresholds: request.thresholds } : {}),
      };

      comparisons.push(compareFeatureFlagVariants(compareInput));
    }

    // Deterministic ordering: regressions first (highest severityScore), then by traffic volume, then flagKey/serviceId.
    comparisons.sort(
      (
        a: FeatureFlagCohortComparison,
        b: FeatureFlagCohortComparison,
      ): number => {
        const aIsReg: number =
          a.verdict === FeatureFlagComparisonVerdict.Regression ? 0 : 1;
        const bIsReg: number =
          b.verdict === FeatureFlagComparisonVerdict.Regression ? 0 : 1;
        if (aIsReg !== bIsReg) {
          return aIsReg - bIsReg;
        }

        const aScore: number = a.regressions[0]?.severityScore || 0;
        const bScore: number = b.regressions[0]?.severityScore || 0;
        if (aScore !== bScore) {
          return bScore - aScore;
        }

        const aVolume: number = a.variants.reduce(
          (sum: number, v: FeatureFlagVariantMetrics): number => {
            return sum + v.spanCount + (v.rumSessionCount || 0);
          },
          0,
        );
        const bVolume: number = b.variants.reduce(
          (sum: number, v: FeatureFlagVariantMetrics): number => {
            return sum + v.spanCount + (v.rumSessionCount || 0);
          },
          0,
        );
        if (aVolume !== bVolume) {
          return bVolume - aVolume;
        }

        const flagCmp: number = compareAscii(a.flagKey, b.flagKey);
        if (flagCmp !== 0) {
          return flagCmp;
        }
        return compareAscii(a.serviceId || "", b.serviceId || "");
      },
    );

    return {
      comparisons,
      spansScanned: dedupedSpans.length,
      exceptionsScanned: exceptions.length,
      rumSessionsScanned: rumSessions.length,
      truncatedFlags,
    };
  }
}
