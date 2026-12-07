import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Span, { SpanKind } from "../../../../Models/AnalyticsModels/Span";
import DataAsset from "../../../../Models/DatabaseModels/DataAsset";
import DataStore from "../../../../Models/DatabaseModels/DataStore";
import Service from "../../../../Models/DatabaseModels/Service";
import ClickhouseDatabase from "../../../../Server/Infrastructure/ClickhouseDatabase";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import DataAssetService from "../../../../Server/Services/DataAssetService";
import DataAssetUsageService from "../../../../Server/Services/DataAssetUsageService";
import DataStoreService from "../../../../Server/Services/DataStoreService";
import ServiceService from "../../../../Server/Services/ServiceService";
import SpanService from "../../../../Server/Services/SpanService";
import { granulesWithAnyAttributeKey } from "../../../../Server/Utils/AnalyticsDatabase/AttributeKeyPrefilter";
import { getClickhouseDatabaseName } from "../../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import { buildColumnQueryStatement } from "../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewDataImpact";
import TableUsageDiscovery, {
  addUsageMatch,
  buildTableUsageEndpointsStatement,
  buildTableUsageStatement,
  getTableUsageWindow,
  readSpanTableUsageRow,
  TableUsageWindow,
  USAGE_UPSERT_SQL,
  UsageDraft,
} from "../../../../Server/Utils/DataObservability/TableUsageDiscovery";
import {
  matchSpanTableUsage,
  SpanTableUsageRow,
  TableUsageMatch,
  UsageAsset,
  UsageStore,
} from "../../../../Server/Utils/DataObservability/TableUsageMatching";
import {
  buildTraceJobRunsStatement,
  buildTraceJobTablesStatement,
} from "../../../../Server/Utils/DataObservability/TraceJobDiscovery";
import logger from "../../../../Server/Utils/Logger";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * DATA OBSERVABILITY'S SPAN READS, IN A REAL CLICKHOUSE (#12348).
 *
 * Every fifteen minutes each project with a watched database had its spans
 * read twice: the last half hour for the jobs that ran (TraceJobDiscovery),
 * decoding the attribute map of every span to keep the few of a job, and
 * the last hour for which services use which tables (TableUsageDiscovery),
 * so each span four times. Now each read names the attribute keys of the
 * spans it can use, and the bloom filter over them (idx_attribute_keys)
 * skips the granules holding none (granulesWithAnyAttributeKey), and the
 * table usage reads each quarter hour once and keeps it for the three runs
 * after. Here, against tables built as the model builds them and spans as
 * the ingest writes them:
 *
 *  - the reads find exactly what they found without the hint: the jobs'
 *    runs and tables, the table usage, the endpoints, the review's count;
 *  - the jobs' read of a project with no job reads no granule at all, and
 *    the reads of a project's database spans skip the granules between its
 *    bursts of database calls - in EXPLAIN and in system.query_log;
 *  - where every granule holds the attribute, the hint costs nothing;
 *  - the table usage, a quarter at a time across four runs, counts each
 *    run's hour as one read of the hour does, each quarter read once.
 *
 * What a read costs is the bytes it decompressed (CompressedReadBufferBytes):
 * read_bytes counts attributes['x'] as the value it took out of the map,
 * though the whole map was decompressed for it.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * SPAN_READS_COST_REPORT=1 writes what each read read. The suite creates
 * and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `span_reads_${process.pid}_${Date.now()}`;
const report: boolean = process.env["SPAN_READS_COST_REPORT"] === "1";

// A project of services that call their database in bursts, and run no job.
const SERVICES_PROJECT: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012348",
);
// A project whose CronJob and timer function ran in the jobs' window.
const JOBS_PROJECT: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012349",
);
const JOB_SERVICE: string = "0192f1a0-0000-7000-8000-0000000e0001";
const SERVICE_IDS: Array<string> = Array.from(
  { length: 20 },
  (_: unknown, index: number): string => {
    return `0192f1a0-0000-7000-8000-0000000d${String(index).padStart(4, "0")}`;
  },
);

// The spans run from 10:30 to 13:00; the first run is at 12:08:54, as the cron's start is staggered.
const SPANS_SINCE: string = "2026-11-04 10:30:00";
const FIRST_RUN: Date = new Date("2026-11-04T12:08:54.000Z");
const RUNS: Array<Date> = [0, 15, 30, 45].map((minutes: number): Date => {
  return new Date(FIRST_RUN.getTime() + minutes * 60_000);
});

// The watched store and its tables, as the catalog holds them.
const STORE_ID: ObjectID = new ObjectID("0192f1a0-0000-7000-8000-0000000f0001");
const ORDERS_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000000f0002",
);
const CUSTOMERS_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000000f0003",
);
const STORES: Array<UsageStore> = [
  {
    dataStoreId: STORE_ID.toString(),
    kind: DataStoreKind.PostgreSql,
    databaseName: "shop",
    serverAddress: "db",
  },
];
const ASSETS: Array<UsageAsset> = [
  {
    dataAssetId: ORDERS_ID.toString(),
    dataStoreId: STORE_ID.toString(),
    schemaName: "public",
    name: "orders",
  },
  {
    dataAssetId: CUSTOMERS_ID.toString(),
    dataStoreId: STORE_ID.toString(),
    schemaName: "public",
    name: "customers",
  },
];

// The line of EXPLAIN that names the attribute keys' index.
const ATTRIBUTE_KEYS_INDEX_LINE: RegExp = /Name: idx_attribute_keys\s*$/;

// The index hints, taken out: the reads as they were before them.
const ATTRIBUTE_KEYS_HINT: RegExp =
  / AND indexHint\(hasAny\(attributeKeys, \{p\d+:Array\(String\)\}\)\)/g;

interface Read {
  query: string;
  query_params: Record<string, unknown>;
}

interface ReadCost {
  readRows: number;
  readBytes: number;
  // What the read decompressed: the map whole, for any one of its keys.
  decompressedBytes: number;
  marks: number;
}

interface Granules {
  kept: number;
  of: number;
}

let client: ClickHouseClient;
let querySettings: Record<string, number> = {};
let readCount: number = 0;
// The server's version, as [major, minor].
let serverVersion: [number, number] = [0, 0];

function inDatabase(query: string): string {
  return query.split(`${getClickhouseDatabaseName()}.`).join(`${database}.`);
}

function withoutHint(statement: Statement): Read {
  const query: string = statement.query.replace(ATTRIBUTE_KEYS_HINT, "");

  expect(query).not.toBe(statement.query);
  expect(query).not.toContain("attributeKeys");

  return { query, query_params: statement.query_params };
}

async function run(
  read: Read,
): Promise<{ rows: Array<JSONObject>; queryId: string }> {
  readCount++;
  const queryId: string = `span_reads_${process.pid}_${readCount}_${Date.now()}`;
  const result: { json: () => Promise<unknown> } = await client.query({
    query: inDatabase(read.query),
    query_params: read.query_params,
    query_id: queryId,
    format: "JSON",
    clickhouse_settings: querySettings,
  });

  return {
    rows: ((await result.json()) as { data: Array<JSONObject> }).data,
    queryId,
  };
}

async function costsOf(
  queryIds: Array<string>,
): Promise<Map<string, ReadCost>> {
  await client.command({ query: "SYSTEM FLUSH LOGS" });

  const result: { json: () => Promise<unknown> } = await client.query({
    query:
      "SELECT query_id, read_rows, read_bytes, ProfileEvents['CompressedReadBufferBytes'] AS decompressedBytes, ProfileEvents['SelectedMarks'] AS marks FROM system.query_log WHERE query_id IN {ids:Array(String)} AND type = 'QueryFinish'",
    query_params: { ids: queryIds },
    format: "JSON",
  });
  const costs: Map<string, ReadCost> = new Map();

  for (const row of ((await result.json()) as { data: Array<JSONObject> })
    .data) {
    costs.set(String(row["query_id"]), {
      readRows: Number(row["read_rows"]),
      readBytes: Number(row["read_bytes"]),
      decompressedBytes: Number(row["decompressedBytes"]),
      marks: Number(row["marks"]),
    });
  }

  expect(costs.size).toBe(new Set(queryIds).size);

  return costs;
}

// The granules the attribute keys' index kept of those it was asked about, over every table the read reads.
async function granulesOfAttributeKeys(read: Read): Promise<Granules> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: `EXPLAIN indexes = 1 ${inDatabase(read.query)}`,
    query_params: read.query_params,
    format: "JSONEachRow",
    clickhouse_settings: querySettings,
  });
  const lines: Array<string> = (
    (await result.json()) as Array<{ explain: string }>
  ).map((row: { explain: string }): string => {
    return row.explain;
  });
  const granules: Granules = { kept: 0, of: 0 };

  for (const [index, line] of lines.entries()) {
    if (!ATTRIBUTE_KEYS_INDEX_LINE.test(line)) {
      continue;
    }

    for (const next of lines.slice(index + 1)) {
      const found: RegExpMatchArray | null = next.match(
        /Granules: (\d+)\/(\d+)/,
      );

      if (found) {
        granules.kept += Number(found[1]);
        granules.of += Number(found[2]);
        break;
      }
    }
  }

  return granules;
}

// Rows in an order of their own, for reads that order by a count with ties.
function sorted(rows: Array<JSONObject>): Array<string> {
  return rows
    .map((row: JSONObject): string => {
      return JSON.stringify(
        Object.keys(row)
          .sort()
          .map((key: string): [string, unknown] => {
            return [key, row[key]];
          }),
      );
    })
    .sort();
}

function costLine(name: string, before: ReadCost, after: ReadCost): void {
  if (report) {
    const part: (cost: ReadCost) => string = (cost: ReadCost): string => {
      return `${cost.marks} granules, ${cost.readRows} rows, ${cost.readBytes} bytes read, ${cost.decompressedBytes} decompressed`;
    };

    process.stdout.write(
      `${name}\n  before: ${part(before)}\n  now:    ${part(after)} (${(
        (100 * after.decompressedBytes) /
        Math.max(1, before.decompressedBytes)
      ).toFixed(1)}% of the bytes decompressed)\n`,
    );
  }
}

/*
 * A project's ordinary spans, `every` ms apart from SPANS_SINCE, written
 * by ClickHouse itself: traces of ten spans - a server span (half of them
 * with a route), four client spans, five internal ones - across twenty
 * services, every span with the resource attributes of a pod in a
 * Deployment. The first client span of a trace calls the database, but
 * only in minutes 5 to 7 of each quarter hour: a batch's bursts.
 */
function ordinarySpans(data: {
  projectId: ObjectID;
  every: number;
  count: number;
}): { query: string; query_params: Record<string, unknown> } {
  return {
    query: `INSERT INTO ${database}.${new Span().tableName} (projectId, primaryEntityId, primaryEntityType, startTime, endTime, startTimeUnixNano, endTimeUnixNano, durationUnixNano, traceId, spanId, parentSpanId, name, kind, statusCode, statusMessage, isRootSpan, attributes, attributeKeys, retentionDate)
SELECT {projectId:String}, serviceId, 'OpenTelemetry', startTime, startTime + toIntervalMillisecond(5), toUnixTimestamp64Nano(startTime), toUnixTimestamp64Nano(startTime) + 5000000, 5000000,
  lower(hex(cityHash64({projectId:String}, intDiv(number, 10)))),
  lower(hex(cityHash64({projectId:String}, number))),
  if(number % 10 = 0, '', lower(hex(cityHash64({projectId:String}, number - number % 10)))),
  multiIf(isDatabase, concat(operation, ' ', collection), number % 10 = 0, 'GET /orders/{id}', number % 10 < 5, 'HTTP GET', 'render'),
  multiIf(number % 10 = 0, '${SpanKind.Server}', number % 10 < 5, '${SpanKind.Client}', '${SpanKind.Internal}'),
  if(number % 97 = 0, 2, 0), if(number % 97 = 0, 'failed', ''), number % 10 = 0,
  mapFromArrays(keys, values), keys, toDateTime('2099-01-01 00:00:00')
FROM (
  SELECT number, startTime, serviceId, isDatabase, collection, operation,
    arrayConcat(
      ['resource.service.name', 'resource.host.name', 'resource.k8s.cluster.name', 'resource.k8s.namespace.name', 'resource.k8s.deployment.name', 'resource.k8s.pod.name', 'resource.telemetry.sdk.language', 'thread.name', 'code.function', 'user_agent.original'],
      multiIf(number % 20 = 0, ['http.request.method', 'http.route', 'url.path', 'http.response.status_code'], number % 10 = 0, ['http.request.method', 'url.path', 'http.response.status_code'], isDatabase, ['db.system.name', 'db.namespace', 'server.address', 'db.collection.name', 'db.operation.name', 'db.query.text'], number % 10 < 5, ['http.request.method', 'server.address', 'url.full'], [])
    ) AS keys,
    arrayConcat(
      [concat('svc-', toString(intDiv(number, 10) % 20)), concat('node-', toString(number % 7)), 'prod', 'default', concat('svc-', toString(intDiv(number, 10) % 20)), concat('svc-', toString(intDiv(number, 10) % 20), '-7d9f8b6c5-', toString(number % 5)), 'nodejs', 'main', concat('handler', toString(number % 50)), concat('Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 build ', toString(number % 1000))],
      multiIf(number % 20 = 0, ['GET', '/orders/{id}', concat('/orders/', toString(number)), '200'], number % 10 = 0, ['GET', concat('/health/', toString(number)), '200'], isDatabase, ['postgresql', 'shop', 'db', collection, operation, concat(operation, ' total FROM ', collection, ' WHERE id = $1')], number % 10 < 5, ['POST', 'payments.internal', concat('https://payments.internal/charge/', toString(number))], [])
    ) AS values
  FROM (
    SELECT number,
      toDateTime64({since:String}, 9, 'UTC') + toIntervalMillisecond(number * {every:UInt32}) AS startTime,
      {services:Array(String)}[intDiv(number, 10) % 20 + 1] AS serviceId,
      number % 10 = 1 AND intDiv(number * {every:UInt32}, 60000) % 15 BETWEEN 5 AND 7 AS isDatabase,
      ['orders', 'customers', 'not_watched'][intDiv(number, 10) % 3 + 1] AS collection,
      ['SELECT', 'INSERT', 'UPDATE'][intDiv(number, 30) % 3 + 1] AS operation
    FROM numbers({count:UInt64})
  )
)`,
    query_params: {
      projectId: data.projectId.toString(),
      since: SPANS_SINCE,
      every: data.every,
      count: data.count,
      services: SERVICE_IDS,
    },
  };
}

function atClickhouseTime(milliseconds: number): string {
  return new Date(milliseconds)
    .toISOString()
    .replace("T", " ")
    .replace("Z", "");
}

/*
 * The jobs' spans, among the project's ordinary ones: a CronJob's
 * Kubernetes Job from 11:45 to 11:50, writing orders and reading customers,
 * one of its traces failing at the top; a function on a timer, one
 * invocation at 11:55; a function behind HTTP beside it, which is a
 * service, not a job.
 */
function jobSpans(): Array<JSONObject> {
  const rows: Array<JSONObject> = [];
  const span: (data: {
    at: number;
    index: number;
    trace: string;
    isRoot: boolean;
    kind: SpanKind;
    attributes: Record<string, string>;
    failed?: boolean;
  }) => void = (data: {
    at: number;
    index: number;
    trace: string;
    isRoot: boolean;
    kind: SpanKind;
    attributes: Record<string, string>;
    failed?: boolean;
  }): void => {
    rows.push({
      projectId: JOBS_PROJECT.toString(),
      primaryEntityId: JOB_SERVICE,
      primaryEntityType: "OpenTelemetry",
      startTime: atClickhouseTime(data.at),
      endTime: atClickhouseTime(data.at + 40),
      startTimeUnixNano: String(BigInt(data.at) * BigInt(1_000_000)),
      endTimeUnixNano: String(BigInt(data.at + 40) * BigInt(1_000_000)),
      durationUnixNano: 40_000_000,
      traceId: data.trace,
      spanId: `${data.trace}-${data.index}`,
      parentSpanId: data.isRoot ? "" : `${data.trace}-root`,
      name: data.kind === SpanKind.Client ? "INSERT orders" : "export",
      kind: data.kind,
      statusCode: data.failed ? 2 : 0,
      statusMessage: data.failed ? "out of memory" : "",
      isRootSpan: data.isRoot,
      attributes: data.attributes,
      attributeKeys: Object.keys(data.attributes),
      retentionDate: "2099-01-01 00:00:00",
    });
  };
  const cronJob: Record<string, string> = {
    "resource.service.name": "nightly-export",
    "resource.k8s.cluster.name": "prod",
    "resource.k8s.namespace.name": "default",
    "resource.k8s.cronjob.name": "nightly-export",
    "resource.k8s.job.name": "nightly-export-28394110",
    "resource.k8s.pod.name": "nightly-export-28394110-x7k2p",
  };
  const jobStart: number = Date.UTC(2026, 10, 4, 11, 45, 0);

  for (let index: number = 0; index < 2000; index++) {
    const isRoot: boolean = index % 100 === 0;
    const isDatabase: boolean = index % 4 === 1;
    const writes: boolean = index % 8 === 1;

    span({
      at: jobStart + index * 150,
      index,
      trace: `job-trace-${Math.floor(index / 100)}`,
      isRoot,
      kind: isDatabase ? SpanKind.Client : SpanKind.Internal,
      failed: isRoot && index === 300,
      attributes: isDatabase
        ? {
            ...cronJob,
            "db.system.name": "postgresql",
            "db.namespace": "shop",
            "server.address": "db",
            "db.collection.name": writes ? "orders" : "customers",
            "db.operation.name": writes ? "INSERT" : "SELECT",
            "db.query.text": writes
              ? "INSERT INTO orders (total) VALUES ($1)"
              : "SELECT name FROM customers",
          }
        : cronJob,
    });
  }

  const functionStart: number = Date.UTC(2026, 10, 4, 11, 55, 0);

  for (let index: number = 0; index < 100; index++) {
    for (const trigger of ["timer", "http"]) {
      span({
        at: functionStart + index * 300,
        index,
        trace: `function-${trigger}`,
        isRoot: index === 0,
        kind: SpanKind.Internal,
        attributes: {
          "resource.service.name": trigger === "timer" ? "cleanup" : "api",
          "resource.cloud.provider": "aws",
          "resource.faas.name": trigger === "timer" ? "cleanup" : "api",
          "faas.trigger": trigger,
          "faas.invocation_id": `invocation-${trigger}`,
        },
      });
    }
  }

  return rows;
}

// One hour's span groups folded as discovery folds them: what one read of the hour counted.
function foldedHour(groups: Array<JSONObject>): Map<string, UsageDraft> {
  const drafts: Map<string, UsageDraft> = new Map();

  for (const group of groups) {
    const row: SpanTableUsageRow | null = readSpanTableUsageRow(group);
    const match: TableUsageMatch | null = row
      ? matchSpanTableUsage({ row, stores: STORES, assets: ASSETS })
      : null;

    if (row && match) {
      addUsageMatch({ drafts, row, match });
    }
  }

  return drafts;
}

function usageKeyOf(data: {
  dataAssetId: string;
  serviceId: string;
  accessKind: string;
}): string {
  return `${data.dataAssetId}:${data.serviceId}:${data.accessKind}`;
}

// One usage a run wrote, as its statement carried it.
interface WrittenUsage {
  dataAssetId: string;
  serviceId: string;
  accessKind: string;
  operations: Array<string>;
  callCount: number;
  errorCount: number;
  lastSeenAt: string;
}

/*
 * The usages one statement of a run writes (#12364): USAGE_UPSERT_SQL's
 * parameters are the project, then a list a column, a usage at the same
 * place in each (getUsageUpsertParameters).
 */
function readUpsertedUsages(parameters: Array<unknown>): Array<WrittenUsage> {
  const column: (index: number) => Array<unknown> = (
    index: number,
  ): Array<unknown> => {
    return parameters[index] as Array<unknown>;
  };
  const dataAssetIds: Array<unknown> = column(1);

  return dataAssetIds.map((dataAssetId: unknown, row: number): WrittenUsage => {
    return {
      dataAssetId: String(dataAssetId),
      serviceId: String(column(3)[row]),
      accessKind: String(column(5)[row]),
      operations: JSON.parse(String(column(7)[row])) as Array<string>,
      callCount: column(8)[row] as number,
      errorCount: column(9)[row] as number,
      lastSeenAt: String(column(10)[row]),
    };
  });
}

integration("Data Observability's span reads, in a real ClickHouse", () => {
  beforeAll(async (): Promise<void> => {
    // The real ClickHouse HTTP client needs Node timers with unref().
    jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
    jest.spyOn(globalThis, "clearTimeout").mockImplementation(nodeClearTimeout);

    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    // The credentials the URL names, as CI writes it; else config.env's.
    const options: {
      url: string;
      username: string;
      password: string;
      request_timeout: number;
    } = {
      url: `${url.protocol}//${url.host}`,
      username:
        decodeURIComponent(url.username) ||
        process.env["CLICKHOUSE_USER"] ||
        "default",
      password: url.username
        ? decodeURIComponent(url.password)
        : process.env["CLICKHOUSE_PASSWORD"] || "",
      request_timeout: 300000,
    };

    client = createClient(options);
    await client.command({ query: `CREATE DATABASE ${database}` });

    // Each read is measured as it reads: no cache of conditions from the read before.
    const known: { json: () => Promise<unknown> } = await client.query({
      query:
        "SELECT name FROM system.settings WHERE name = 'use_query_condition_cache'",
      format: "JSON",
    });

    if (((await known.json()) as { data: Array<JSONObject> }).data.length) {
      querySettings = { use_query_condition_cache: 0 };
    }

    const version: { json: () => Promise<unknown> } = await client.query({
      query: "SELECT version() AS version",
      format: "JSON",
    });
    const [major, minor] = String(
      ((await version.json()) as { data: Array<JSONObject> }).data[0]![
        "version"
      ],
    )
      .split(".")
      .map(Number) as [number, number];

    serverVersion = [major, minor];

    // The span table with the model's own columns, skip indexes, projections and keys.
    const model: Span = new Span();
    const columns: Statement = new StatementGenerator<Span>({
      modelType: Span,
      database: {
        getDatasourceOptions: (): { database: string } => {
          return { database };
        },
      } as unknown as ClickhouseDatabase,
    }).toColumnsCreateStatement(model.tableColumns);

    await client.command({
      query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
      query_params: columns.query_params,
    });

    // 450,000 spans of a busy project, 90,000 of a quieter one, then the jobs among them.
    for (const spans of [
      ordinarySpans({ projectId: SERVICES_PROJECT, every: 20, count: 450_000 }),
      ordinarySpans({ projectId: JOBS_PROJECT, every: 100, count: 90_000 }),
    ]) {
      await client.command(spans);
    }

    await client.insert({
      table: `${database}.${model.tableName}`,
      values: jobSpans(),
      format: "JSONEachRow",
    });

    // One part, as merges leave a day: the jobs' spans lie in granules beside the others'.
    await client.command({
      query: `OPTIMIZE TABLE ${database}.${model.tableName} FINAL`,
    });
  });

  afterAll(async (): Promise<void> => {
    if (client) {
      try {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      } finally {
        await client.close();
      }
    }

    jest.restoreAllMocks();
  });

  test("the jobs' reads find the runs and tables they found without the hint", async () => {
    const window: { projectId: ObjectID; since: Date; until: Date } = {
      projectId: JOBS_PROJECT,
      since: new Date(FIRST_RUN.getTime() - 30 * 60_000),
      until: FIRST_RUN,
    };
    const runs: Statement = buildTraceJobRunsStatement(window);
    const tables: Statement = buildTraceJobTablesStatement(window);
    const found: Array<JSONObject> = (await run(runs)).rows;

    expect(
      found
        .map((row: JSONObject): string => {
          return `${row["jobNamespace"]} ${row["jobName"]} ${row["runKey"]} ${row["failedRootCount"]}`;
        })
        .sort(),
    ).toEqual([
      "function://aws cleanup invocation-timer 0",
      "kubernetes://prod/default nightly-export nightly-export-28394110 1",
    ]);
    expect(sorted(found)).toEqual(sorted((await run(withoutHint(runs))).rows));

    const tablesFound: Array<JSONObject> = (await run(tables)).rows;

    expect(
      tablesFound
        .map((row: JSONObject): string => {
          return `${row["jobName"]} ${row["operation"]} ${row["collection"]} ${row["callCount"]}`;
        })
        .sort(),
    ).toEqual([
      "nightly-export INSERT orders 250",
      "nightly-export SELECT customers 250",
    ]);
    expect(sorted(tablesFound)).toEqual(
      sorted((await run(withoutHint(tables))).rows),
    );
  });

  test("the jobs' read of a project with no job reads no granule: over 90% fewer bytes", async () => {
    const runs: Statement = buildTraceJobRunsStatement({
      projectId: SERVICES_PROJECT,
      since: new Date(FIRST_RUN.getTime() - 30 * 60_000),
      until: FIRST_RUN,
    });
    const before: { rows: Array<JSONObject>; queryId: string } = await run(
      withoutHint(runs),
    );
    const after: { rows: Array<JSONObject>; queryId: string } = await run(runs);

    expect(before.rows).toEqual([]);
    expect(after.rows).toEqual([]);

    const costs: Map<string, ReadCost> = await costsOf([
      before.queryId,
      after.queryId,
    ]);
    const beforeCost: ReadCost = costs.get(before.queryId)!;
    const afterCost: ReadCost = costs.get(after.queryId)!;

    costLine("jobs' runs, a project with no job", beforeCost, afterCost);

    // Half an hour of a span every 20 ms, every attribute map decompressed before.
    expect(beforeCost.readRows).toBeGreaterThanOrEqual(90_000);
    expect(beforeCost.decompressedBytes).toBeGreaterThan(
      beforeCost.readRows * 100,
    );
    expect(afterCost.readRows).toBe(0);
    expect(afterCost.readBytes).toBeLessThanOrEqual(beforeCost.readBytes * 0.1);
    expect(afterCost.decompressedBytes).toBeLessThan(
      beforeCost.decompressedBytes * 0.1,
    );

    // The index over the attribute keys drops every granule the key's range left.
    const granules: Granules = await granulesOfAttributeKeys(runs);

    expect(granules.of).toBeGreaterThan(0);
    expect(granules.kept).toBe(0);
  });

  test("the jobs' reads of a project with a job keep only the granules its spans lie in", async () => {
    const window: { projectId: ObjectID; since: Date; until: Date } = {
      projectId: JOBS_PROJECT,
      since: new Date(FIRST_RUN.getTime() - 30 * 60_000),
      until: FIRST_RUN,
    };

    for (const statement of [
      buildTraceJobRunsStatement(window),
      buildTraceJobTablesStatement(window),
    ]) {
      const granules: Granules = await granulesOfAttributeKeys(statement);

      expect(granules.kept).toBeGreaterThan(0);
      expect(granules.kept).toBeLessThan(granules.of);
    }
  });

  test("the table usage read finds what it found without the hint, skipping the granules between the bursts of database calls", async () => {
    const window: { projectId: ObjectID; since: Date; until: Date } = {
      projectId: SERVICES_PROJECT,
      since: new Date("2026-11-04T11:00:00.000Z"),
      until: new Date("2026-11-04T12:00:00.000Z"),
    };
    const statement: Statement = buildTableUsageStatement(window);
    const before: { rows: Array<JSONObject>; queryId: string } = await run(
      withoutHint(statement),
    );
    const after: { rows: Array<JSONObject>; queryId: string } =
      await run(statement);

    expect(after.rows.length).toBeGreaterThan(0);
    expect(sorted(after.rows)).toEqual(sorted(before.rows));

    const costs: Map<string, ReadCost> = await costsOf([
      before.queryId,
      after.queryId,
    ]);
    const beforeCost: ReadCost = costs.get(before.queryId)!;
    const afterCost: ReadCost = costs.get(after.queryId)!;

    costLine("table usage, an hour", beforeCost, afterCost);
    expect(afterCost.readRows).toBeLessThan(beforeCost.readRows / 2);
    expect(afterCost.decompressedBytes).toBeLessThan(
      beforeCost.decompressedBytes * 0.75,
    );

    const granules: Granules = await granulesOfAttributeKeys(statement);

    expect(granules.kept).toBeGreaterThan(0);
    expect(granules.kept).toBeLessThan(granules.of);
  });

  test("the endpoints read finds what it found without the hints, and reads less", async () => {
    const statement: Statement = buildTableUsageEndpointsStatement({
      projectId: SERVICES_PROJECT,
      since: new Date("2026-11-04T11:00:00.000Z"),
      until: new Date("2026-11-04T12:00:00.000Z"),
    });
    const before: { rows: Array<JSONObject>; queryId: string } = await run(
      withoutHint(statement),
    );
    const after: { rows: Array<JSONObject>; queryId: string } =
      await run(statement);

    expect(
      new Set(
        after.rows.map((row: JSONObject): unknown => {
          return row["route"];
        }),
      ),
    ).toEqual(new Set(["/orders/{id}"]));
    expect(sorted(after.rows)).toEqual(sorted(before.rows));

    const costs: Map<string, ReadCost> = await costsOf([
      before.queryId,
      after.queryId,
    ]);

    costLine(
      "endpoints, an hour",
      costs.get(before.queryId)!,
      costs.get(after.queryId)!,
    );
    expect(costs.get(after.queryId)!.decompressedBytes).toBeLessThan(
      costs.get(before.queryId)!.decompressedBytes,
    );
  });

  /*
   * A route is on every granule's server spans: the index keeps them all.
   * The hint then costs nothing, where hasAny(attributeKeys, ...) as a
   * filter would decompress every kept row's key array beside its map.
   */
  test("where every granule holds the attribute, the hint reads no more than the read without it", async () => {
    const read: (filter: Statement | string) => Statement = (
      filter: Statement | string,
    ): Statement => {
      const statement: Statement = SQL`SELECT traceId, primaryEntityId AS serviceId, any(attributes['http.route']) AS route FROM `;

      statement.append(
        `${getClickhouseDatabaseName()}.${new Span().tableName}`,
      );
      statement.append(
        SQL` WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: SERVICES_PROJECT,
        }} AND kind = ${{
          type: TableColumnType.Text,
          value: SpanKind.Server,
        }} AND startTime >= ${{
          type: TableColumnType.Date,
          value: new Date("2026-11-04T11:00:00.000Z"),
        }} AND startTime < ${{
          type: TableColumnType.Date,
          value: new Date("2026-11-04T12:00:00.000Z"),
        }}`,
      );
      statement.append(filter);
      statement.append(
        ` AND attributes['http.route'] != '' GROUP BY traceId, serviceId`,
      );

      return statement;
    };
    const hintFilter: Statement = SQL` AND `;

    hintFilter.append(granulesWithAnyAttributeKey(["http.route"]));

    const none: { rows: Array<JSONObject>; queryId: string } = await run(
      read(""),
    );
    const hint: { rows: Array<JSONObject>; queryId: string } = await run(
      read(hintFilter),
    );
    const filtered: { rows: Array<JSONObject>; queryId: string } = await run(
      read(" AND hasAny(attributeKeys, ['http.route'])"),
    );

    expect(none.rows.length).toBeGreaterThan(0);
    expect(sorted(hint.rows)).toEqual(sorted(none.rows));
    expect(sorted(filtered.rows)).toEqual(sorted(none.rows));

    const costs: Map<string, ReadCost> = await costsOf([
      none.queryId,
      hint.queryId,
      filtered.queryId,
    ]);

    costLine(
      "server spans with a route, the hint",
      costs.get(none.queryId)!,
      costs.get(hint.queryId)!,
    );
    costLine(
      "server spans with a route, hasAny as a filter",
      costs.get(none.queryId)!,
      costs.get(filtered.queryId)!,
    );
    expect(costs.get(hint.queryId)!.marks).toBeLessThanOrEqual(
      costs.get(none.queryId)!.marks,
    );
    /*
     * ClickHouse 24.8 reads the key arrays for the hint as for a filter: no
     * worse than one there. From 25.3 it reads the index alone.
     */
    const readsTheIndexAlone: boolean =
      serverVersion[0] > 25 ||
      (serverVersion[0] === 25 && serverVersion[1] >= 3);

    expect(costs.get(hint.queryId)!.decompressedBytes).toBeLessThanOrEqual(
      costs.get(readsTheIndexAlone ? none.queryId : filtered.queryId)!
        .decompressedBytes * 1.02,
    );
  });

  test("the review's count of a column's queries is what it was without the hint", async () => {
    const statement: Statement = buildColumnQueryStatement({
      projectId: SERVICES_PROJECT,
      serviceIds: SERVICE_IDS,
      table: "orders",
      column: "total",
      since: new Date("2026-11-04T10:30:00.000Z"),
    });
    const before: { rows: Array<JSONObject>; queryId: string } = await run(
      withoutHint(statement),
    );
    const after: { rows: Array<JSONObject>; queryId: string } =
      await run(statement);

    expect(after.rows.length).toBeGreaterThan(0);
    expect(sorted(after.rows)).toEqual(sorted(before.rows));

    const costs: Map<string, ReadCost> = await costsOf([
      before.queryId,
      after.queryId,
    ]);
    const beforeCost: ReadCost = costs.get(before.queryId)!;
    const afterCost: ReadCost = costs.get(after.queryId)!;

    costLine(
      "review's column queries, the spans' 150 minutes",
      beforeCost,
      afterCost,
    );
    expect(afterCost.readRows).toBeLessThan(beforeCost.readRows / 2);
    expect(afterCost.decompressedBytes).toBeLessThan(
      beforeCost.decompressedBytes * 0.75,
    );
  });

  test("four runs of the table usage count each hour as one read of it, each quarter read once", async () => {
    const kept: Map<string, string> = new Map();
    const usageReads: Array<{ runIndex: number; queryId: string }> = [];
    let runIndex: number = 0;
    let written: Array<WrittenUsage> = [];

    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(DataStoreService, "findBy").mockImplementation((async () => {
      const store: DataStore = new DataStore(STORE_ID);
      store.kind = DataStoreKind.PostgreSql;
      store.tableHealthTarget = { databaseName: "shop", host: "db" };

      return [store];
    }) as never);
    jest.spyOn(DataAssetService, "findBy").mockImplementation((async (data: {
      query: JSONObject;
    }) => {
      if (data.query["_id"]) {
        return [];
      }

      return ASSETS.map((known: UsageAsset): DataAsset => {
        const asset: DataAsset = new DataAsset(new ObjectID(known.dataAssetId));
        asset.dataStoreId = STORE_ID;
        asset.schemaName = known.schemaName;
        asset.name = known.name;

        return asset;
      });
    }) as never);
    jest.spyOn(ServiceService, "findBy").mockImplementation((async () => {
      return SERVICE_IDS.map((id: string, index: number): Service => {
        const service: Service = new Service(new ObjectID(id));
        service.name = `svc-${index}`;

        return service;
      });
    }) as never);
    jest
      .spyOn(DataAssetUsageService, "findBy")
      .mockImplementation((async () => {
        return [];
      }) as never);
    /*
     * What a run writes, as it writes it since #12364: its usages in a
     * statement a batch (USAGE_UPSERT_SQL), read back from the lists it
     * sends. Any other statement fails the run.
     */
    jest.spyOn(DataAssetUsageService, "getRepository").mockReturnValue({
      manager: {
        query: async (
          query: string,
          parameters: Array<unknown>,
        ): Promise<Array<JSONObject>> => {
          if (query !== USAGE_UPSERT_SQL) {
            throw new Error(`An unexpected statement: ${query}`);
          }

          written.push(...readUpsertedUsages(parameters));

          return [];
        },
      },
    } as never);
    jest
      .spyOn(DataAssetUsageService, "deleteBy")
      .mockImplementation((async () => {
        return 0;
      }) as never);
    jest.spyOn(SpanService, "executeQuery").mockImplementation((async (
      statement: Statement,
    ) => {
      const read: { rows: Array<JSONObject>; queryId: string } =
        await run(statement);

      if (
        !statement.query.includes("isLlmSpan") &&
        !statement.query.includes("ANY INNER JOIN")
      ) {
        usageReads.push({ runIndex, queryId: read.queryId });
      }

      return {
        json: async () => {
          return { data: read.rows };
        },
      };
    }) as never);
    jest
      .spyOn(GlobalCache, "getStrings")
      .mockImplementation(async (_namespace: string, keys: Array<string>) => {
        return keys.map((key: string): string | null => {
          return kept.get(key) ?? null;
        });
      });
    jest
      .spyOn(GlobalCache, "setString")
      .mockImplementation(
        async (_namespace: string, key: string, value: string) => {
          kept.set(key, value);
        },
      );

    for (const [index, now] of RUNS.entries()) {
      runIndex = index;
      written = [];

      await TableUsageDiscovery.discoverProject({
        projectId: SERVICES_PROJECT,
        now,
      });

      // What one read of this run's hour counts, folded as discovery folds it.
      const window: TableUsageWindow = getTableUsageWindow(now);
      const hour: Map<string, UsageDraft> = foldedHour(
        (
          await run(
            withoutHint(
              buildTableUsageStatement({
                projectId: SERVICES_PROJECT,
                since: window.since,
                until: window.until,
              }),
            ),
          )
        ).rows,
      );
      const counted: Map<string, JSONObject> = new Map();

      for (const usage of written) {
        counted.set(usageKeyOf(usage), {
          callCount: usage.callCount,
          errorCount: usage.errorCount,
          lastSeenAt: usage.lastSeenAt,
          operations: [...usage.operations].sort(),
        });
      }

      // Each usage written once a run.
      expect(written).toHaveLength(counted.size);

      const expected: Map<string, JSONObject> = new Map();

      for (const draft of hour.values()) {
        expected.set(usageKeyOf(draft), {
          callCount: draft.callCount,
          errorCount: draft.errorCount,
          lastSeenAt: draft.lastSeenAt.toISOString(),
          operations: [...draft.operations].sort(),
        });
      }

      expect(expected.size).toBeGreaterThan(0);
      expect(counted).toEqual(expected);
    }

    // The first run read its hour's four quarters; each run after, one.
    expect(
      usageReads.map((read: { runIndex: number }): number => {
        return read.runIndex;
      }),
    ).toEqual([0, 0, 0, 0, 1, 2, 3]);

    // A run after the first reads a quarter of what a read of its hour reads.
    const lastWindow: TableUsageWindow = getTableUsageWindow(RUNS[3]!);
    const hourRead: { rows: Array<JSONObject>; queryId: string } = await run(
      buildTableUsageStatement({
        projectId: SERVICES_PROJECT,
        since: lastWindow.since,
        until: lastWindow.until,
      }),
    );
    const costs: Map<string, ReadCost> = await costsOf([
      hourRead.queryId,
      ...usageReads.map((read: { queryId: string }): string => {
        return read.queryId;
      }),
    ]);
    const lastRun: ReadCost = costs.get(usageReads[6]!.queryId)!;
    const hourCost: ReadCost = costs.get(hourRead.queryId)!;

    costLine(
      "table usage, a read of the hour against a run's read of its quarter",
      hourCost,
      lastRun,
    );
    expect(lastRun.readRows).toBeGreaterThan(0);
    expect(lastRun.readRows).toBeLessThanOrEqual(hourCost.readRows / 2);
    expect(lastRun.decompressedBytes).toBeLessThanOrEqual(
      hourCost.decompressedBytes / 2,
    );
  });
});
