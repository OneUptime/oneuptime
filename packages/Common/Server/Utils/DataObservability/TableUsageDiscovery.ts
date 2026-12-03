import DataAsset from "../../../Models/DatabaseModels/DataAsset";
import DataAssetUsage from "../../../Models/DatabaseModels/DataAssetUsage";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import Service from "../../../Models/DatabaseModels/Service";
import { SpanKind } from "../../../Models/AnalyticsModels/Span";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../Types/BaseDatabase/Includes";
import OneUptimeDate from "../../../Types/Date";
import {
  DataAssetAccessKind,
  MAX_OPERATIONS_PER_USAGE,
} from "../../../Types/DataObservability/DataAssetUsage";
import {
  DataAssetReadTracking,
  noteObservedRead,
} from "../../../Types/DataObservability/DataAssetReads";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import DataAssetService from "../../Services/DataAssetService";
import DataAssetUsageService from "../../Services/DataAssetUsageService";
import DataStoreService from "../../Services/DataStoreService";
import ServiceService from "../../Services/ServiceService";
import SpanService from "../../Services/SpanService";
import { Results } from "../../Services/AnalyticsDatabaseService";
import QueryHelper from "../../Types/Database/QueryHelper";
import GlobalCache from "../../Infrastructure/GlobalCache";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import { granulesWithAnyAttributeKey } from "../AnalyticsDatabase/AttributeKeyPrefilter";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../AnalyticsDatabase/QuerySettingsHelper";
import { DATABASE_SYSTEM_ATTRIBUTES } from "../../../Types/DatabaseServer/DatabaseTelemetryResolver";
import { getClickhouseDatabaseName } from "../AnalyticsDatabase/ClusterConfig";
import logger from "../Logger";
import { primaryEntityTypeIs } from "../Telemetry/PrimaryEntityTypeCondition";
import { readTableHealthTarget, TableHealthTarget } from "./TableHealthTarget";
import { DATA_OBSERVABILITY_KINDS } from "./DataObservabilityEngines";
import {
  matchSpanTableUsage,
  SpanTableUsageRow,
  TableUsageMatch,
  UsageAsset,
  UsageStore,
} from "./TableUsageMatching";
import { ResponseJSON } from "@clickhouse/client";

/*
 * WHICH SERVICES READ AND WRITE EACH TABLE, FROM THEIR DATABASE SPANS.
 *
 * Every fifteen minutes, for each project whose databases Data Observability
 * reads, the last hour of client spans to a database is grouped by service,
 * database, table and operation, each group is tied to a table
 * (TableUsageMatching), and the result is kept as DataAssetUsage rows: one
 * per table, service and way. A row not seen for USAGE_RETENTION_IN_DAYS
 * days is dropped.
 *
 * The hour is read a quarter at a time, each quarter once (#12348): a run
 * reads the quarter that ended last, and takes the three before it as the
 * runs before kept them (readSpanRows). Reading the whole hour on every run
 * read each span four times. And only the granules holding a span that
 * names a database system are read: the index over the spans' attribute
 * keys skips the rest (granulesWithAnyAttributeKey), whose attribute maps
 * are never decoded.
 *
 * The rows are written USAGE_WRITE_BATCH_SIZE a statement, and a row a run
 * finds as it was is not written again (#12364, USAGE_UPSERT_SQL): a run of
 * 20,000 usages is ten statements, where it was 20,000.
 */

export const TABLE_USAGE_WINDOW_IN_MINUTES: number = 60;
export const USAGE_RETENTION_IN_DAYS: number = 30;

// The part of the hour one read covers: the cron's interval.
export const TABLE_USAGE_SLICE_IN_MINUTES: number = 15;

/*
 * How long after a quarter ends it is read. A span is written when it ends,
 * through the ingest queue, and a quarter is read once: its spans must have
 * come in by then.
 */
export const TABLE_USAGE_SLICE_LAG_IN_MINUTES: number = 5;

/*
 * Where a quarter's span groups are kept, and for how long. A quarter is
 * first read by a run at least TABLE_USAGE_SLICE_LAG_IN_MINUTES after it
 * ends, and counts in no run's hour 80 minutes after it starts: at most an
 * hour after it was read. The rest is room for a late run.
 */
const SLICE_CACHE_NAMESPACE: string = "table-usage-slice";
export const TABLE_USAGE_SLICE_KEPT_FOR_SECONDS: number = 75 * 60;

/*
 * The most a kept quarter may take, as text: about 4,000 span groups. The
 * cache refuses writes once full (noeviction), and holds the queues: a
 * project with more groups than this reads its quarters every run, as it
 * read the hour.
 */
export const MAX_KEPT_SLICE_LENGTH: number = 1024 * 1024;

// The server span's attribute that names the endpoint (buildTableUsageEndpointsStatement).
const ENDPOINT_ROUTE_ATTRIBUTE: string = "http.route";

// One quarter of the hour: [since, until).
export interface TableUsageSlice {
  since: Date;
  until: Date;
}

// The hour a run's counts cover, as the quarters it is read in.
export interface TableUsageWindow {
  since: Date;
  until: Date;
  slices: Array<TableUsageSlice>;
}

/*
 * The hour a run at `now` counts: the four quarters, on the clock's quarter
 * hours, that ended at least TABLE_USAGE_SLICE_LAG_IN_MINUTES ago. Every run
 * in one quarter hour counts the same hour, so a quarter is read by the
 * first run that counts it and kept for the three after.
 */
export function getTableUsageWindow(now: Date): TableUsageWindow {
  const sliceInMs: number = TABLE_USAGE_SLICE_IN_MINUTES * 60 * 1000;
  const untilInMs: number =
    Math.floor(
      (now.getTime() - TABLE_USAGE_SLICE_LAG_IN_MINUTES * 60 * 1000) /
        sliceInMs,
    ) * sliceInMs;
  const sliceCount: number =
    TABLE_USAGE_WINDOW_IN_MINUTES / TABLE_USAGE_SLICE_IN_MINUTES;
  const slices: Array<TableUsageSlice> = [];

  for (let index: number = sliceCount; index > 0; index--) {
    slices.push({
      since: new Date(untilInMs - index * sliceInMs),
      until: new Date(untilInMs - (index - 1) * sliceInMs),
    });
  }

  return {
    since: slices[0]!.since,
    until: new Date(untilInMs),
    slices,
  };
}

// Whether a run counting this hour also reads the endpoints and the services calling a model.
export function isEndpointsRun(window: TableUsageWindow): boolean {
  return window.until.getUTCMinutes() === 0;
}

// Where one project's groups of one quarter are kept.
export function getTableUsageSliceKey(
  projectId: ObjectID,
  slice: TableUsageSlice,
): string {
  return `${projectId.toString()}-${slice.since.toISOString()}`;
}

// A quarter's groups as they were kept: null when they were not, or cannot be read.
export function readKeptTableUsageSlice(
  kept: string | null | undefined,
): Array<JSONObject> | null {
  if (!kept) {
    return null;
  }

  try {
    const rows: unknown = JSON.parse(kept);

    return Array.isArray(rows) ? (rows as Array<JSONObject>) : null;
  } catch {
    return null;
  }
}

// The most span groups one project's read hands back.
export const MAX_USAGE_ROWS_PER_PROJECT: number = 10_000;

// A usage's busiest endpoints that are kept, and how long a route may be.
export const MAX_ENDPOINTS_PER_USAGE: number = 10;
const MAX_ENDPOINT_LENGTH: number = 200;

// The most usage rows one project keeps.
export const MAX_USAGES_PER_PROJECT: number = 20_000;

// The most usage rows one statement writes (USAGE_UPSERT_SQL).
export const USAGE_WRITE_BATCH_SIZE: number = 2_000;

const MAX_ASSETS_PER_PROJECT: number = 50_000;
const MAX_SERVICE_NAME_LENGTH: number = 100;

// The statement verbs a span name may start with when no table attribute is set.
const NAMED_STATEMENT_PATTERN: string =
  "^(?i)(SELECT|INSERT|UPDATE|DELETE|MERGE|UPSERT|COPY|TRUNCATE) [^ ]+$";

// One table, service and way, from every span group that says so.
export interface UsageDraft {
  dataAssetId: string;
  dataStoreId: string;
  serviceId: string;
  accessKind: DataAssetAccessKind;
  operations: Array<string>;
  callCount: number;
  errorCount: number;
  lastSeenAt: Date;
  // Calls by endpoint, when this run read them.
  endpointCalls?: Map<string, number> | undefined;
  // The service also calls a model, when this run read that.
  isAiApp?: boolean | undefined;
}

export function getUsageKey(data: {
  serviceId: string;
  accessKind: DataAssetAccessKind;
}): string {
  return `${data.serviceId}:${data.accessKind}`;
}

// One usage row as a run writes it (USAGE_UPSERT_SQL).
export interface UsageRowWrite {
  dataAssetId: string;
  dataStoreId: string;
  serviceId: string;
  serviceName: string;
  accessKind: DataAssetAccessKind;
  usageKey: string;
  // The operations, as JSON.
  operations: string;
  callCount: number;
  errorCount: number;
  lastSeenAt: Date;
  isAiApp: boolean;
  // The busiest endpoints as JSON, or null when the run did not read them.
  endpoints: string | null;
}

/*
 * A run's usage rows, a batch in one statement (#12364). It wrote them one
 * statement a row: up to 20,000 round trips a run, every row written again
 * whether or not it changed.
 *
 * A usage the project does not keep yet is inserted, first seen when it was
 * last seen. One it keeps is updated only when something it shows changed:
 * the service's name, the operations, the hour's calls and errors, when it
 * was last seen, its endpoints and whether the service calls a model. A row
 * a run finds as it was is left as it was: no new row version, its
 * updatedAt kept. As each row's write did before:
 *
 *   - the endpoints are written by the run that read them (once an hour,
 *     isEndpointsRun); a run that did not sends none, and the row keeps its
 *     own;
 *   - a service seen calling a model stays one: a run only ever sets it;
 *   - updatedAt moves with a change, and version does not
 *     (updateColumnsByIdWithoutHooks).
 *
 * The usage's table belongs to the project, so the row it conflicts with
 * does too; the project is checked all the same.
 */
export const USAGE_UPSERT_SQL: string = `INSERT INTO "DataAssetUsage" AS "usage" ("projectId", "dataAssetId", "dataStoreId", "serviceId", "serviceName", "accessKind", "usageKey", "operations", "callCount", "errorCount", "firstSeenAt", "lastSeenAt", "isAiApp", "endpoints", "version")
SELECT $1::uuid, "draft"."dataAssetId", "draft"."dataStoreId", "draft"."serviceId", "draft"."serviceName", "draft"."accessKind", "draft"."usageKey", "draft"."operations"::jsonb, "draft"."callCount", "draft"."errorCount", "draft"."lastSeenAt", "draft"."lastSeenAt", "draft"."isAiApp", "draft"."endpoints"::jsonb, 1
FROM unnest($2::uuid[], $3::uuid[], $4::uuid[], $5::text[], $6::text[], $7::text[], $8::text[], $9::integer[], $10::integer[], $11::timestamptz[], $12::boolean[], $13::text[])
  AS "draft"("dataAssetId", "dataStoreId", "serviceId", "serviceName", "accessKind", "usageKey", "operations", "callCount", "errorCount", "lastSeenAt", "isAiApp", "endpoints")
ON CONFLICT ("dataAssetId", "usageKey") DO UPDATE SET
  "serviceName" = excluded."serviceName",
  "operations" = excluded."operations",
  "callCount" = excluded."callCount",
  "errorCount" = excluded."errorCount",
  "lastSeenAt" = excluded."lastSeenAt",
  "endpoints" = COALESCE(excluded."endpoints", "usage"."endpoints"),
  "isAiApp" = "usage"."isAiApp" OR excluded."isAiApp",
  "updatedAt" = now()
WHERE "usage"."projectId" = excluded."projectId"
  AND ("usage"."serviceName", "usage"."operations", "usage"."callCount", "usage"."errorCount", "usage"."lastSeenAt", "usage"."endpoints", "usage"."isAiApp")
    IS DISTINCT FROM (excluded."serviceName", excluded."operations", excluded."callCount", excluded."errorCount", excluded."lastSeenAt", COALESCE(excluded."endpoints", "usage"."endpoints"), "usage"."isAiApp" OR excluded."isAiApp")`;

// USAGE_UPSERT_SQL's parameters for these rows: the project, then a list a column.
export function getUsageUpsertParameters(
  projectId: ObjectID,
  rows: Array<UsageRowWrite>,
): Array<unknown> {
  return [
    projectId.toString(),
    rows.map((row: UsageRowWrite): string => {
      return row.dataAssetId;
    }),
    rows.map((row: UsageRowWrite): string => {
      return row.dataStoreId;
    }),
    rows.map((row: UsageRowWrite): string => {
      return row.serviceId;
    }),
    rows.map((row: UsageRowWrite): string => {
      return row.serviceName;
    }),
    rows.map((row: UsageRowWrite): string => {
      return row.accessKind;
    }),
    rows.map((row: UsageRowWrite): string => {
      return row.usageKey;
    }),
    rows.map((row: UsageRowWrite): string => {
      return row.operations;
    }),
    rows.map((row: UsageRowWrite): number => {
      return row.callCount;
    }),
    rows.map((row: UsageRowWrite): number => {
      return row.errorCount;
    }),
    rows.map((row: UsageRowWrite): string => {
      return row.lastSeenAt.toISOString();
    }),
    rows.map((row: UsageRowWrite): boolean => {
      return row.isAiApp;
    }),
    rows.map((row: UsageRowWrite): string | null => {
      return row.endpoints;
    }),
  ];
}

// The most tables a run's read notes read, and write, in one statement (NOTE_READS_SQL).
export const NOTE_READS_PAGE_SIZE: number = 500;

// One table's last read as a run notes it: what noteObservedRead worked out.
export interface NotedRead {
  dataAssetId: string;
  lastReadAt: Date | null;
  unreadSince: Date | null;
}

/*
 * The last reads a run saw of a page of tables, written in one statement
 * (#12578). Each table's lastReadAt and unreadSince are as noteObservedRead
 * worked them out, and only the tables whose values it changed are sent.
 * One UPDATE a table made the run that noted 2,000 tables' reads, once an
 * hour, 2,000 statements; this makes it four. As each table's write did
 * (updateColumnsByIdWithoutHooks), updatedAt moves and version does not.
 * The tables belong to the project; it is checked all the same.
 */
export const NOTE_READS_SQL: string = `UPDATE "DataAsset" AS "asset"
SET "lastReadAt" = "noted"."lastReadAt",
  "unreadSince" = "noted"."unreadSince",
  "updatedAt" = CURRENT_TIMESTAMP
FROM unnest($2::uuid[], $3::timestamptz[], $4::timestamptz[])
  AS "noted"("dataAssetId", "lastReadAt", "unreadSince")
WHERE "asset"."_id" = "noted"."dataAssetId"
  AND "asset"."projectId" = $1
  AND "asset"."deletedAt" IS NULL`;

// NOTE_READS_SQL's parameters for these reads: the project, then a list a column.
export function getNoteReadsParameters(
  projectId: ObjectID,
  reads: Array<NotedRead>,
): Array<unknown> {
  return [
    projectId.toString(),
    reads.map((read: NotedRead): string => {
      return read.dataAssetId;
    }),
    reads.map((read: NotedRead): string | null => {
      return read.lastReadAt ? read.lastReadAt.toISOString() : null;
    }),
    reads.map((read: NotedRead): string | null => {
      return read.unreadSince ? read.unreadSince.toISOString() : null;
    }),
  ];
}

// Adds one span group's match to the drafts, one per table, service and way.
export function addUsageMatch(data: {
  drafts: Map<string, UsageDraft>;
  row: SpanTableUsageRow;
  match: TableUsageMatch;
}): void {
  const key: string = `${data.match.asset.dataAssetId}:${getUsageKey({
    serviceId: data.row.serviceId,
    accessKind: data.match.accessKind,
  })}`;
  const existing: UsageDraft | undefined = data.drafts.get(key);

  if (!existing) {
    data.drafts.set(key, {
      dataAssetId: data.match.asset.dataAssetId,
      dataStoreId: data.match.asset.dataStoreId,
      serviceId: data.row.serviceId,
      accessKind: data.match.accessKind,
      operations: [data.match.operation],
      callCount: data.row.callCount,
      errorCount: data.row.errorCount,
      lastSeenAt: data.row.lastSeenAt,
    });
    return;
  }

  if (
    !existing.operations.includes(data.match.operation) &&
    existing.operations.length < MAX_OPERATIONS_PER_USAGE
  ) {
    existing.operations.push(data.match.operation);
  }

  existing.callCount += data.row.callCount;
  existing.errorCount += data.row.errorCount;

  if (data.row.lastSeenAt > existing.lastSeenAt) {
    existing.lastSeenAt = data.row.lastSeenAt;
  }
}

/*
 * The services that call a model: one reading a table is an AI app that depends
 * on it, whether it retrieves from it or not. Read once an hour, with the endpoints.
 */
export function buildAiServicesStatement(data: {
  projectId: ObjectID;
  since: Date;
  until: Date;
}): Statement {
  const statement: Statement = SQL`SELECT DISTINCT primaryEntityId AS serviceId FROM `;

  statement.append(`${getClickhouseDatabaseName()}.${AnalyticsTableName.Span}`);
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND isLlmSpan = 1 AND startTime >= ${{
      type: TableColumnType.Date,
      value: data.since,
    }} AND startTime < ${{
      type: TableColumnType.Date,
      value: data.until,
    }} LIMIT ${{
      type: TableColumnType.Number,
      value: MAX_USAGE_ROWS_PER_PROJECT,
    }}`,
  );
  statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

  return statement;
}

// ClickHouse hands DateTime64 back as "YYYY-MM-DD hh:mm:ss.ffffff", in UTC.
export function readClickhouseDate(value: unknown): Date | null {
  if (typeof value !== "string" || !value.trim()) {
    return null;
  }

  const date: Date = new Date(`${value.trim().replace(" ", "T")}Z`);

  return Number.isNaN(date.getTime()) ? null : date;
}

export function readSpanTableUsageRow(
  row: JSONObject,
): SpanTableUsageRow | null {
  const serviceId: string = String(row["serviceId"] || "");
  const lastSeenAt: Date | null = readClickhouseDate(row["lastSeenAt"]);

  if (!ObjectID.isValidUUID(serviceId) || !lastSeenAt) {
    return null;
  }

  return {
    serviceId,
    dbSystem: String(row["dbSystem"] || ""),
    dbNamespace: String(row["dbNamespace"] || ""),
    serverAddress: String(row["serverAddress"] || ""),
    collection: String(row["collection"] || ""),
    operation: String(row["operation"] || ""),
    callCount: Math.max(0, Math.round(Number(row["callCount"]) || 0)),
    errorCount: Math.max(0, Math.round(Number(row["errorCount"]) || 0)),
    lastSeenAt,
  };
}

/*
 * What a client span says about one call, as the reads below group it.
 * The span's name is Nullable(String), and ClickHouse before 26.7 refuses
 * splitByChar over one (an array cannot be nullable): read as text, the
 * reads run on every version a self-hosted install may.
 */
export function usageColumns(): Statement {
  return SQL`primaryEntityId AS serviceId, lower(multiIf(attributes['db.system.name'] != '', attributes['db.system.name'], attributes['db.system'])) AS dbSystem, multiIf(attributes['db.namespace'] != '', attributes['db.namespace'], attributes['db.name']) AS dbNamespace, multiIf(attributes['server.address'] != '', attributes['server.address'], attributes['net.peer.name']) AS serverAddress, multiIf(attributes['db.collection.name'] != '', attributes['db.collection.name'], attributes['db.sql.table'] != '', attributes['db.sql.table'], attributes['db.mongodb.collection'] != '', attributes['db.mongodb.collection'], match(ifNull(name, ''), ${{
    type: TableColumnType.Text,
    value: NAMED_STATEMENT_PATTERN,
  }}), splitByChar(' ', ifNull(name, ''))[2], '') AS collection, multiIf(attributes['db.operation.name'] != '', attributes['db.operation.name'], attributes['db.operation'] != '', attributes['db.operation'], splitByChar(' ', ifNull(name, ''))[1]) AS operation`;
}

// The read: a project's client spans to a database in the window, grouped.
export function buildTableUsageStatement(data: {
  projectId: ObjectID;
  since: Date;
  until: Date;
}): Statement {
  const statement: Statement = SQL`SELECT serviceId, dbSystem, dbNamespace, serverAddress, collection, operation, count() AS callCount, countIf(statusCode = 2) AS errorCount, max(startTime) AS lastSeenAt FROM (SELECT `;

  statement.append(usageColumns());
  statement.append(`, statusCode, startTime FROM `);

  statement.append(`${getClickhouseDatabaseName()}.${AnalyticsTableName.Span}`);
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND `,
  );
  // Written so idx_service_type skips the granules of other types (#12641).
  statement.append(primaryEntityTypeIs(ServiceType.OpenTelemetry));
  statement.append(
    SQL` AND kind = ${{
      type: TableColumnType.Text,
      value: SpanKind.Client,
    }} AND startTime >= ${{
      type: TableColumnType.Date,
      value: data.since,
    }} AND startTime < ${{
      type: TableColumnType.Date,
      value: data.until,
    }} AND `,
  );
  // A span that names no database system is no call to a database (dbSystem).
  statement.append(granulesWithAnyAttributeKey(DATABASE_SYSTEM_ATTRIBUTES));
  statement.append(
    SQL`) WHERE dbSystem != '' AND collection != '' GROUP BY serviceId, dbSystem, dbNamespace, serverAddress, collection, operation ORDER BY callCount DESC LIMIT ${{
      type: TableColumnType.Number,
      value: MAX_USAGE_ROWS_PER_PROJECT,
    }}`,
  );
  statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

  return statement;
}

/*
 * Which endpoints make those calls: a client span tied to the server span of
 * the same service and trace, for its route. Costlier than the read above,
 * and extra to it, so it runs once an hour.
 */
export function buildTableUsageEndpointsStatement(data: {
  projectId: ObjectID;
  since: Date;
  until: Date;
}): Statement {
  const table: string = `${getClickhouseDatabaseName()}.${AnalyticsTableName.Span}`;
  const statement: Statement = SQL`SELECT c.serviceId AS serviceId, c.dbSystem AS dbSystem, c.dbNamespace AS dbNamespace, c.serverAddress AS serverAddress, c.collection AS collection, c.operation AS operation, s.route AS route, count() AS callCount, 0 AS errorCount, max(c.startTime) AS lastSeenAt FROM (SELECT traceId, startTime, `;

  statement.append(usageColumns());
  statement.append(` FROM ${table}`);
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND kind = ${{
      type: TableColumnType.Text,
      value: SpanKind.Client,
    }} AND startTime >= ${{
      type: TableColumnType.Date,
      value: data.since,
    }} AND startTime < ${{
      type: TableColumnType.Date,
      value: data.until,
    }} AND `,
  );
  statement.append(granulesWithAnyAttributeKey(DATABASE_SYSTEM_ATTRIBUTES));
  statement.append(
    `) c ANY INNER JOIN (SELECT traceId, primaryEntityId AS serviceId, any(attributes['http.route']) AS route FROM `,
  );
  statement.append(table);
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND kind = ${{
      type: TableColumnType.Text,
      value: SpanKind.Server,
    }} AND startTime >= ${{
      type: TableColumnType.Date,
      value: data.since,
    }} AND startTime < ${{
      type: TableColumnType.Date,
      value: data.until,
    }} AND `,
  );
  // Only a server span with a route says which endpoint made the call.
  statement.append(granulesWithAnyAttributeKey([ENDPOINT_ROUTE_ATTRIBUTE]));
  statement.append(
    SQL` AND attributes['http.route'] != '' GROUP BY traceId, serviceId) s ON c.traceId = s.traceId AND c.serviceId = s.serviceId WHERE c.dbSystem != '' AND c.collection != '' GROUP BY serviceId, dbSystem, dbNamespace, serverAddress, collection, operation, route ORDER BY callCount DESC LIMIT ${{
      type: TableColumnType.Number,
      value: MAX_USAGE_ROWS_PER_PROJECT,
    }}`,
  );
  statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

  return statement;
}

// Adds one endpoint's calls to the draft of the table, service and way they belong to.
export function addUsageEndpoint(data: {
  drafts: Map<string, UsageDraft>;
  row: SpanTableUsageRow;
  match: TableUsageMatch;
  route: string;
}): void {
  const draft: UsageDraft | undefined = data.drafts.get(
    `${data.match.asset.dataAssetId}:${getUsageKey({
      serviceId: data.row.serviceId,
      accessKind: data.match.accessKind,
    })}`,
  );

  if (draft) {
    const calls: Map<string, number> = draft.endpointCalls || new Map();

    calls.set(data.route, (calls.get(data.route) || 0) + data.row.callCount);
    draft.endpointCalls = calls;
  }
}

// A usage's busiest endpoints, most calls first.
export function getTopEndpoints(
  calls: Map<string, number> | undefined,
): Array<string> {
  return Array.from((calls || new Map<string, number>()).entries())
    .sort((a: [string, number], b: [string, number]): number => {
      return b[1] - a[1] || (a[0] < b[0] ? -1 : 1);
    })
    .slice(0, MAX_ENDPOINTS_PER_USAGE)
    .map((entry: [string, number]): string => {
      return entry[0].slice(0, MAX_ENDPOINT_LENGTH);
    });
}

export default class TableUsageDiscovery {
  // The projects with a database whose collection named its database.
  public static async getProjectIds(): Promise<Array<ObjectID>> {
    const stores: Array<DataStore> = await DataStoreService.findBy({
      query: {
        isArchived: false,
        isTableHealthEnabled: true,
        tableHealthTarget: QueryHelper.notNull(),
      },
      select: { projectId: true },
      skip: 0,
      limit: 5000,
      props: { isRoot: true },
    });
    const ids: Map<string, ObjectID> = new Map();

    for (const store of stores) {
      if (store.projectId) {
        ids.set(store.projectId.toString(), store.projectId);
      }
    }

    return Array.from(ids.values());
  }

  public static async discoverProject(data: {
    projectId: ObjectID;
    now: Date;
  }): Promise<number> {
    const stores: Array<UsageStore> = await this.readStores(data.projectId);

    if (stores.length === 0) {
      return 0;
    }

    const assets: Array<UsageAsset> = await this.readAssets(data.projectId);
    const window: TableUsageWindow = getTableUsageWindow(data.now);
    const rows: Array<SpanTableUsageRow> = await this.readSpanRows(
      data.projectId,
      window,
    );
    const drafts: Map<string, UsageDraft> = new Map();

    for (const row of rows) {
      const match: TableUsageMatch | null = matchSpanTableUsage({
        row,
        stores,
        assets,
      });

      if (match) {
        addUsageMatch({ drafts, row, match });
      }
    }

    /*
     * The endpoints are extra, and read once an hour: by the run whose hour
     * ends on the hour (isEndpointsRun). "A run in the first ten minutes of
     * the hour" missed the hour whenever the run started late: the cron's
     * start is staggered into the quarter hour (staggerCronSchedule), to :08
     * for this one.
     */
    if (isEndpointsRun(window)) {
      try {
        const aiServices: Results = await SpanService.executeQuery(
          buildAiServicesStatement({
            projectId: data.projectId,
            since: window.since,
            until: window.until,
          }),
        );
        const answer: ResponseJSON<JSONObject> =
          await aiServices.json<JSONObject>();
        const callsModels: Set<string> = new Set(
          ((answer.data || []) as Array<JSONObject>).map(
            (row: JSONObject): string => {
              return String(row["serviceId"] || "");
            },
          ),
        );

        for (const draft of drafts.values()) {
          if (callsModels.has(draft.serviceId)) {
            draft.isAiApp = true;
          }
        }
      } catch (error) {
        logger.error(
          `Data Observability: could not read which services of project ${data.projectId.toString()} call a model.`,
        );
        logger.error(error);
      }

      try {
        const result: Results = await SpanService.executeQuery(
          buildTableUsageEndpointsStatement({
            projectId: data.projectId,
            since: window.since,
            until: window.until,
          }),
        );
        const response: ResponseJSON<JSONObject> =
          await result.json<JSONObject>();

        for (const raw of (response.data || []) as Array<JSONObject>) {
          const row: SpanTableUsageRow | null = readSpanTableUsageRow(raw);
          const route: string = String(raw["route"] || "").trim();
          const match: TableUsageMatch | null = row
            ? matchSpanTableUsage({ row, stores, assets })
            : null;

          if (row && match && route) {
            addUsageEndpoint({ drafts, row, match, route });
          }
        }
      } catch (error) {
        logger.error(
          `Data Observability: could not read which endpoints use the tables of project ${data.projectId.toString()}`,
        );
        logger.error(error);
      }
    }

    await this.write({
      projectId: data.projectId,
      drafts: Array.from(drafts.values()),
      now: data.now,
    });

    return drafts.size;
  }

  private static async readStores(
    projectId: ObjectID,
  ): Promise<Array<UsageStore>> {
    const stores: Array<DataStore> = await DataStoreService.findBy({
      query: {
        projectId,
        isArchived: false,
        isTableHealthEnabled: true,
        kind: new Includes([...DATA_OBSERVABILITY_KINDS]),
      },
      select: { _id: true, kind: true, tableHealthTarget: true },
      skip: 0,
      limit: 1000,
      props: { isRoot: true },
    });

    const result: Array<UsageStore> = [];

    for (const store of stores) {
      const target: TableHealthTarget | null = readTableHealthTarget(
        store.tableHealthTarget,
      );

      if (store.id && store.kind && target) {
        result.push({
          dataStoreId: store.id.toString(),
          kind: store.kind,
          databaseName: target.databaseName,
          serverAddress: target.host,
        });
      }
    }

    return result;
  }

  private static async readAssets(
    projectId: ObjectID,
  ): Promise<Array<UsageAsset>> {
    const assets: Array<DataAsset> = await DataAssetService.findBy({
      query: { projectId, isDropped: false },
      select: { _id: true, dataStoreId: true, schemaName: true, name: true },
      skip: 0,
      limit: MAX_ASSETS_PER_PROJECT,
      props: { isRoot: true },
    });

    return assets
      .filter((asset: DataAsset) => {
        return Boolean(asset.id && asset.dataStoreId && asset.name);
      })
      .map((asset: DataAsset): UsageAsset => {
        return {
          dataAssetId: asset.id!.toString(),
          dataStoreId: asset.dataStoreId!.toString(),
          schemaName: asset.schemaName || "",
          name: asset.name!,
        };
      });
  }

  /*
   * The hour's span groups, a quarter at a time (#12348). A quarter a run
   * before read is taken as that run kept it; the rest are read, and kept
   * for the runs after. In the steady state a run reads one quarter, so
   * each span is read once; with nothing kept (the first run, or the cache
   * gone) it reads all four, as the whole hour was read before.
   *
   * The groups of the four quarters are the hour's groups split by when
   * they ran: each one's calls and errors add up to the hour's, and its
   * last call is the latest of them (addUsageMatch). A quarter that cannot
   * be kept is read again by the next run; one that cannot be read fails
   * the run, as the hour's read did.
   */
  private static async readSpanRows(
    projectId: ObjectID,
    window: TableUsageWindow,
  ): Promise<Array<SpanTableUsageRow>> {
    const keys: Array<string> = window.slices.map(
      (slice: TableUsageSlice): string => {
        return getTableUsageSliceKey(projectId, slice);
      },
    );
    const kept: Array<string | null> = await this.readKeptSlices(keys);
    const rows: Array<SpanTableUsageRow> = [];

    for (const [index, slice] of window.slices.entries()) {
      let groups: Array<JSONObject> | null = readKeptTableUsageSlice(
        kept[index],
      );

      if (!groups) {
        groups = await this.readSlice(projectId, slice);
        await this.keepSlice(keys[index]!, groups);
      }

      for (const group of groups) {
        const usage: SpanTableUsageRow | null = readSpanTableUsageRow(group);

        if (usage) {
          rows.push(usage);
        }
      }
    }

    return rows;
  }

  // One quarter's span groups, as ClickHouse hands them back.
  private static async readSlice(
    projectId: ObjectID,
    slice: TableUsageSlice,
  ): Promise<Array<JSONObject>> {
    const result: Results = await SpanService.executeQuery(
      buildTableUsageStatement({
        projectId,
        since: slice.since,
        until: slice.until,
      }),
    );
    const response: ResponseJSON<JSONObject> = await result.json<JSONObject>();

    return (response.data || []) as Array<JSONObject>;
  }

  // What the runs before kept of these quarters: nothing, if the cache cannot be read.
  private static async readKeptSlices(
    keys: Array<string>,
  ): Promise<Array<string | null>> {
    try {
      return await GlobalCache.getStrings(SLICE_CACHE_NAMESPACE, keys);
    } catch (error) {
      logger.debug(
        `Data Observability: the table usage kept from earlier runs could not be read; the hour is read again. ${error}`,
      );

      return keys.map((): null => {
        return null;
      });
    }
  }

  // A quarter's groups, kept for the runs after: best effort, as they can be read again.
  private static async keepSlice(
    key: string,
    groups: Array<JSONObject>,
  ): Promise<void> {
    const kept: string = JSON.stringify(groups);

    if (kept.length > MAX_KEPT_SLICE_LENGTH) {
      return;
    }

    try {
      await GlobalCache.setString(SLICE_CACHE_NAMESPACE, key, kept, {
        expiresInSeconds: TABLE_USAGE_SLICE_KEPT_FOR_SECONDS,
      });
    } catch (error) {
      logger.debug(
        `Data Observability: a quarter of table usage could not be kept; the next run reads it again. ${error}`,
      );
    }
  }

  private static async readServiceNames(
    serviceIds: Array<string>,
  ): Promise<Map<string, string>> {
    const names: Map<string, string> = new Map();

    if (serviceIds.length === 0) {
      return names;
    }

    const services: Array<Service> = await ServiceService.findBy({
      query: { _id: QueryHelper.any(serviceIds) },
      select: { _id: true, name: true },
      skip: 0,
      limit: serviceIds.length,
      props: { isRoot: true },
    });

    for (const service of services) {
      if (service.id) {
        names.set(
          service.id.toString(),
          (service.name || "").slice(0, MAX_SERVICE_NAME_LENGTH),
        );
      }
    }

    return names;
  }

  private static async write(data: {
    projectId: ObjectID;
    drafts: Array<UsageDraft>;
    now: Date;
  }): Promise<void> {
    const existing: Array<DataAssetUsage> = await DataAssetUsageService.findBy({
      query: { projectId: data.projectId },
      select: { _id: true, dataAssetId: true, usageKey: true },
      skip: 0,
      limit: MAX_USAGES_PER_PROJECT,
      props: { isRoot: true },
    });
    const kept: Set<string> = new Set();

    for (const usage of existing) {
      if (usage.dataAssetId && usage.usageKey) {
        kept.add(`${usage.dataAssetId.toString()}:${usage.usageKey}`);
      }
    }

    // Services that no longer exist make no row.
    const names: Map<string, string> = await this.readServiceNames(
      Array.from(
        new Set(
          data.drafts.map((draft: UsageDraft) => {
            return draft.serviceId;
          }),
        ),
      ),
    );

    /*
     * Every usage the project keeps, and a new one while it keeps fewer than
     * MAX_USAGES_PER_PROJECT. One row per table, service and way, as the
     * drafts are.
     */
    const rows: Map<string, UsageRowWrite> = new Map();
    let keptCount: number = kept.size;

    for (const draft of data.drafts) {
      const serviceName: string | undefined = names.get(draft.serviceId);

      if (serviceName === undefined) {
        continue;
      }

      const usageKey: string = getUsageKey(draft);
      const key: string = `${draft.dataAssetId}:${usageKey}`;

      if (!kept.has(key) && !rows.has(key)) {
        if (keptCount >= MAX_USAGES_PER_PROJECT) {
          continue;
        }

        keptCount++;
      }

      rows.set(key, {
        dataAssetId: draft.dataAssetId,
        dataStoreId: draft.dataStoreId,
        serviceId: draft.serviceId,
        serviceName: serviceName || "Service",
        accessKind: draft.accessKind,
        usageKey,
        operations: JSON.stringify(draft.operations),
        callCount: draft.callCount,
        errorCount: draft.errorCount,
        lastSeenAt: draft.lastSeenAt,
        isAiApp: Boolean(draft.isAiApp),
        endpoints: draft.endpointCalls
          ? JSON.stringify(getTopEndpoints(draft.endpointCalls))
          : null,
      });
    }

    await this.writeUsageRows(data.projectId, Array.from(rows.values()));

    await this.noteReads(data.projectId, data.drafts);

    await DataAssetUsageService.deleteBy({
      query: {
        projectId: data.projectId,
        lastSeenAt: QueryHelper.lessThan(
          OneUptimeDate.addRemoveDurationInDays(
            data.now,
            -USAGE_RETENTION_IN_DAYS,
          ),
        ),
      },
      limit: MAX_USAGES_PER_PROJECT,
      skip: 0,
      props: { isRoot: true },
    });
  }

  /*
   * The rows, USAGE_WRITE_BATCH_SIZE a statement. A statement fails whole,
   * so one row Postgres cannot take - its table, store or service deleted
   * since the run read them - would take every row of its batch with it: a
   * batch that fails is written again a row at a time, and only the row
   * that cannot be written is lost, as when each row was written alone.
   */
  private static async writeUsageRows(
    projectId: ObjectID,
    rows: Array<UsageRowWrite>,
  ): Promise<void> {
    for (
      let start: number = 0;
      start < rows.length;
      start += USAGE_WRITE_BATCH_SIZE
    ) {
      const batch: Array<UsageRowWrite> = rows.slice(
        start,
        start + USAGE_WRITE_BATCH_SIZE,
      );

      try {
        await this.upsertUsageRows(projectId, batch);
        continue;
      } catch (error) {
        logger.error(
          `Data Observability: could not write ${batch.length} table usage(s) of project ${projectId.toString()} at once; writing them one at a time.`,
        );
        logger.error(error);
      }

      for (const row of batch) {
        try {
          await this.upsertUsageRows(projectId, [row]);
        } catch (error) {
          logger.error(
            `Data Observability: could not record a table usage in project ${projectId.toString()}`,
          );
          logger.error(error);
        }
      }
    }
  }

  private static async upsertUsageRows(
    projectId: ObjectID,
    rows: Array<UsageRowWrite>,
  ): Promise<void> {
    await DataAssetUsageService.getRepository().manager.query(
      USAGE_UPSERT_SQL,
      getUsageUpsertParameters(projectId, rows),
    );
  }

  /*
   * A table a service was seen reading was read then: its last read moves
   * up, so a table only spans read is never called unused (DataAssetReads).
   * A page of tables is read, and the ones whose last read moved are
   * written, in one statement each (NOTE_READS_SQL).
   */
  private static async noteReads(
    projectId: ObjectID,
    drafts: Array<UsageDraft>,
  ): Promise<void> {
    const lastReads: Map<string, Date> = new Map();

    for (const draft of drafts) {
      if (draft.accessKind !== DataAssetAccessKind.Read) {
        continue;
      }

      const known: Date | undefined = lastReads.get(draft.dataAssetId);

      if (!known || draft.lastSeenAt > known) {
        lastReads.set(draft.dataAssetId, draft.lastSeenAt);
      }
    }

    const ids: Array<string> = Array.from(lastReads.keys());

    for (
      let start: number = 0;
      start < ids.length;
      start += NOTE_READS_PAGE_SIZE
    ) {
      const assets: Array<DataAsset> = await DataAssetService.findBy({
        query: {
          projectId,
          _id: QueryHelper.any(ids.slice(start, start + NOTE_READS_PAGE_SIZE)),
        },
        select: { _id: true, lastReadAt: true, unreadSince: true },
        limit: NOTE_READS_PAGE_SIZE,
        skip: 0,
        props: { isRoot: true },
      });

      const noted: Array<NotedRead> = [];

      for (const asset of assets) {
        const tracking: DataAssetReadTracking = noteObservedRead(
          {
            readCount: null,
            lastReadAt: asset.lastReadAt
              ? OneUptimeDate.fromString(asset.lastReadAt)
              : null,
            unreadSince: asset.unreadSince
              ? OneUptimeDate.fromString(asset.unreadSince)
              : null,
          },
          lastReads.get(asset.id!.toString())!,
        );

        if (tracking.isChanged) {
          noted.push({
            dataAssetId: asset.id!.toString(),
            lastReadAt: tracking.state.lastReadAt,
            unreadSince: tracking.state.unreadSince,
          });
        }
      }

      if (noted.length > 0) {
        await DataAssetService.getRepository().manager.query(
          NOTE_READS_SQL,
          getNoteReadsParameters(projectId, noted),
        );
      }
    }
  }
}
