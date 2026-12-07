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
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ExceptionInstance from "../../../Models/AnalyticsModels/ExceptionInstance";
import Log from "../../../Models/AnalyticsModels/Log";
import Metric from "../../../Models/AnalyticsModels/Metric";
import Span from "../../../Models/AnalyticsModels/Span";
import ClickhouseDatabase from "../../../Server/Infrastructure/ClickhouseDatabase";
import ExceptionAggregationService from "../../../Server/Services/ExceptionAggregationService";
import LogAggregationService from "../../../Server/Services/LogAggregationService";
import MetricAggregationService from "../../../Server/Services/MetricAggregationService";
import TraceAggregationService from "../../../Server/Services/TraceAggregationService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * AN ATTRIBUTE'S FACET AND GROUP BY READ ITS KEY'S GRANULES BY THE INDEX
 * ALONE, IN A REAL CLICKHOUSE (#12510).
 *
 * A facet of an attribute (traces, logs, metrics, exceptions) and a group
 * by one (the trace and log analytics) count the rows that hold it. They
 * read them as has(attributeKeys, key) AND mapContains(attributes, key):
 * has() let the bloom filter over the rows' keys (idx_attribute_keys) skip
 * the granules without the key, and tested every row of the rest too,
 * reading its whole key array beside its map. Now the key's granules are
 * kept by the index alone (rowsWithAttribute, indexHint) and mapContains
 * picks the rows. Here, against tables built as the models build them and
 * rows that carry a route in every granule and a queue only in a burst:
 *
 *  - each read finds exactly what it found before;
 *  - where the key is in every granule, it decompresses far less than it
 *    did (ClickHouse 25.3 on: before, indexHint read the key arrays too);
 *  - where the key is in a few granules, the index keeps the same ones,
 *    and the read decompresses less of them.
 *
 * What a read costs is the bytes it decompressed (CompressedReadBufferBytes):
 * read_bytes counts attributes['x'] as the value it took out of the map,
 * though the whole map was decompressed for it.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * FACET_READS_COST_REPORT=1 writes what each read read. The suite creates
 * and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `facet_reads_${process.pid}_${Date.now()}`;
const report: boolean = process.env["FACET_READS_COST_REPORT"] === "1";

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012510",
);
// The rows run for two hours from 10:00; a facet reads them all.
const ROWS_SINCE: string = "2026-11-04 10:00:00";
const WINDOW: { startTime: Date; endTime: Date } = {
  startTime: new Date("2026-11-04T10:00:00.000Z"),
  endTime: new Date("2026-11-04T12:00:00.000Z"),
};
// In every other row, so in every granule.
const DENSE_KEY: string = "http.route";
// Only in a burst of three minutes, from 10:50.
const SPARSE_KEY: string = "messaging.system";

// The index hint as rowsWithAttribute writes it, and the prefilter it replaced.
const HINT: RegExp =
  /indexHint\(hasAny\(attributeKeys, \{p\d+:Array\(String\)\}\)\)/g;
// Either index over the rows' attribute keys (#12623 added the map's own).
const ATTRIBUTE_KEYS_INDEX_LINE: RegExp = /Name: idx_attribute_(map_)?keys\s*$/;

interface Read {
  query: string;
  query_params: Record<string, unknown>;
}

interface ReadCost {
  decompressedBytes: number;
  marks: number;
}

interface Granules {
  kept: number;
  of: number;
}

// A read of the rows that hold an attribute, as a service builds it.
interface AttributeRead {
  name: string;
  table: string;
  build: (key: string) => Statement;
}

let admin: ClickHouseClient;
let client: ClickHouseClient;
let querySettings: Record<string, number> = {};
let readCount: number = 0;
// The server's version, as [major, minor].
let serverVersion: [number, number] = [0, 0];

// A service's private statement builder, called as the service calls it.
type Builder = (request: Record<string, unknown>) => Statement;

function builderOf(service: unknown, name: string): Builder {
  return (service as Record<string, Builder>)[name]!.bind(service);
}

const READS: Array<AttributeRead> = [
  {
    name: "the trace facet",
    table: new Span().tableName,
    build: (key: string): Statement => {
      return builderOf(
        TraceAggregationService,
        "buildFacetStatement",
      )({ projectId: PROJECT_ID, ...WINDOW, facetKey: key });
    },
  },
  {
    name: "the trace analytics' top list by the attribute",
    table: new Span().tableName,
    build: (key: string): Statement => {
      return builderOf(
        TraceAggregationService,
        "buildAnalyticsTopListStatement",
      )({ projectId: PROJECT_ID, ...WINDOW, groupBy: [key], metric: "count" });
    },
  },
  {
    name: "the log facet",
    table: new Log().tableName,
    build: (key: string): Statement => {
      return builderOf(
        LogAggregationService,
        "buildFacetStatement",
      )({ projectId: PROJECT_ID, ...WINDOW, facetKey: key });
    },
  },
  {
    name: "the log analytics' top list by the attribute",
    table: new Log().tableName,
    build: (key: string): Statement => {
      return builderOf(
        LogAggregationService,
        "buildAnalyticsTopListStatement",
      )({
        projectId: PROJECT_ID,
        ...WINDOW,
        groupBy: [key],
        aggregation: "count",
      });
    },
  },
  {
    name: "the metric facet",
    table: new Metric().tableName,
    build: (key: string): Statement => {
      return builderOf(
        MetricAggregationService,
        "buildFacetStatement",
      )({ projectId: PROJECT_ID, ...WINDOW, facetKey: key });
    },
  },
  {
    name: "the exception facet",
    table: new ExceptionInstance().tableName,
    build: (key: string): Statement => {
      return builderOf(
        ExceptionAggregationService,
        "buildFacetStatement",
      )({ projectId: PROJECT_ID, ...WINDOW, facetKey: key });
    },
  },
];

// The read as it was before #12510: has() over the key arrays in the hint's place.
function asItWas(statement: Statement, key: string): Read {
  expect(statement.query.match(HINT)).toHaveLength(1);
  expect(statement.query).not.toContain("has(attributeKeys");

  return {
    query: statement.query.replace(
      HINT,
      "has(attributeKeys, {was_key:String})",
    ),
    query_params: { ...statement.query_params, was_key: key },
  };
}

async function run(read: Read): Promise<{
  rows: Array<JSONObject>;
  queryId: string;
}> {
  readCount++;
  const queryId: string = `facet_reads_${process.pid}_${readCount}_${Date.now()}`;
  const result: { json: () => Promise<unknown> } = await client.query({
    query: read.query,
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
      "SELECT query_id, ProfileEvents['CompressedReadBufferBytes'] AS decompressedBytes, ProfileEvents['SelectedMarks'] AS marks FROM system.query_log WHERE query_id IN {ids:Array(String)} AND type = 'QueryFinish'",
    query_params: { ids: queryIds },
    format: "JSON",
  });
  const costs: Map<string, ReadCost> = new Map();

  for (const row of ((await result.json()) as { data: Array<JSONObject> })
    .data) {
    costs.set(String(row["query_id"]), {
      decompressedBytes: Number(row["decompressedBytes"]),
      marks: Number(row["marks"]),
    });
  }

  expect(costs.size).toBe(new Set(queryIds).size);

  return costs;
}

// The granules the attribute keys' index kept of those it was asked about.
async function granulesOfAttributeKeys(read: Read): Promise<Granules> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: `EXPLAIN indexes = 1 ${read.query}`,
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
  /*
   * Per read: the granules handed to the first key index, and those the
   * last one keeps. idx_attribute_map_keys (#12623) prunes by the same keys
   * before idx_attribute_keys, which is then handed only what it kept.
   */
  let current: Granules | null = null;
  const addRead: () => void = (): void => {
    if (current) {
      granules.kept += current.kept;
      granules.of += current.of;
      current = null;
    }
  };

  for (const [index, line] of lines.entries()) {
    if (line.includes("ReadFromMergeTree")) {
      addRead();
      continue;
    }

    if (!ATTRIBUTE_KEYS_INDEX_LINE.test(line)) {
      continue;
    }

    for (const next of lines.slice(index + 1)) {
      const found: RegExpMatchArray | null = next.match(
        /Granules: (\d+)\/(\d+)/,
      );

      if (found) {
        const handed: number = current ? current.of : Number(found[2]);
        current = { kept: Number(found[1]), of: handed };
        break;
      }
    }
  }

  addRead();

  return granules;
}

// Rows in an order of their own: a facet orders by a count, with ties.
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

function isAtLeast(major: number, minor: number): boolean {
  return (
    serverVersion[0] > major ||
    (serverVersion[0] === major && serverVersion[1] >= minor)
  );
}

async function createTable<TModel extends AnalyticsBaseModel>(modelType: {
  new (): TModel;
}): Promise<string> {
  const model: TModel = new modelType();
  const columns: Statement = new StatementGenerator<TModel>({
    modelType,
    database: {
      getDatasourceOptions: (): { database: string } => {
        return { database };
      },
    } as unknown as ClickhouseDatabase,
  }).toColumnsCreateStatement(model.tableColumns);

  await admin.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });

  return model.tableName;
}

/*
 * `count` rows of the project, `every` ms apart from ROWS_SINCE, written by
 * ClickHouse itself into the table's time column, each with the resource
 * attributes of a pod and a browser's user agent. Every other row has a
 * route and a method; the rows of 10:50 to 10:53 name a queue.
 */
async function insertRows(data: {
  table: string;
  timeColumn: string;
  extraColumns?: Record<string, string> | undefined;
  every: number;
  count: number;
}): Promise<void> {
  const extra: Array<[string, string]> = Object.entries(
    data.extraColumns || {},
  );

  await admin.command({
    query: `INSERT INTO ${database}.${data.table} (projectId, ${data.timeColumn}, attributes, attributeKeys, retentionDate${extra
      .map(([column]: [string, string]): string => {
        return `, ${column}`;
      })
      .join("")})
SELECT {projectId:String}, at, mapFromArrays(keys, values), keys, toDateTime('2099-01-01 00:00:00')${extra
      .map(([, expression]: [string, string]): string => {
        return `, ${expression}`;
      })
      .join("")}
FROM (
  SELECT number, at,
    arrayConcat(
      ['resource.service.name', 'resource.host.name', 'resource.k8s.cluster.name', 'resource.k8s.namespace.name', 'resource.k8s.pod.name', 'resource.telemetry.sdk.language', 'thread.name', 'code.function', 'user_agent.original'],
      if(number % 2 = 0, ['http.request.method', '${DENSE_KEY}'], []),
      if(inBurst, ['${SPARSE_KEY}', 'messaging.destination.name'], [])
    ) AS keys,
    arrayConcat(
      [concat('svc-', toString(number % 20)), concat('node-', toString(number % 7)), 'prod', 'default', concat('svc-', toString(number % 20), '-7d9f8b6c5-', toString(number % 5)), 'nodejs', 'main', concat('handler', toString(number % 50)), concat('Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 build ', toString(number % 1000))],
      if(number % 2 = 0, [['GET', 'POST', 'PUT'][number % 3 + 1], ['/orders/{id}', '/customers/{id}', '/health', '/checkout'][intDiv(number, 2) % 4 + 1]], []),
      if(inBurst, ['kafka', concat('orders-', toString(number % 3))], [])
    ) AS values
  FROM (
    SELECT number,
      toDateTime64({since:String}, 9, 'UTC') + toIntervalMillisecond(number * {every:UInt32}) AS at,
      intDiv(number * {every:UInt32}, 60000) BETWEEN 50 AND 52 AS inBurst
    FROM numbers({count:UInt64})
  )
)`,
    query_params: {
      projectId: PROJECT_ID.toString(),
      since: ROWS_SINCE,
      every: data.every,
      count: data.count,
    },
  });

  // One part, as merges leave a day.
  await admin.command({
    query: `OPTIMIZE TABLE ${database}.${data.table} FINAL`,
  });
}

function costLine(name: string, was: ReadCost, now: ReadCost): void {
  if (report) {
    process.stdout.write(
      `${name}\n  was: ${was.marks} granules, ${was.decompressedBytes} bytes decompressed\n  now: ${now.marks} granules, ${now.decompressedBytes} bytes decompressed (${(
        (100 * now.decompressedBytes) /
        Math.max(1, was.decompressedBytes)
      ).toFixed(1)}%)\n`,
    );
  }
}

integration("an attribute's facet and group by, in a real ClickHouse", () => {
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

    admin = createClient(options);
    await admin.command({ query: `CREATE DATABASE ${database}` });
    // The services name their tables alone: the reads run in the suite's database.
    client = createClient({ ...options, database });

    // Each read is measured as it reads: no cache of conditions from the read before.
    const known: { json: () => Promise<unknown> } = await admin.query({
      query:
        "SELECT name FROM system.settings WHERE name = 'use_query_condition_cache'",
      format: "JSON",
    });

    if (((await known.json()) as { data: Array<JSONObject> }).data.length) {
      querySettings = { use_query_condition_cache: 0 };
    }

    const version: { json: () => Promise<unknown> } = await admin.query({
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

    // Each table with the model's own columns, skip indexes, projections and keys.
    await insertRows({
      table: await createTable(Span),
      timeColumn: "startTime",
      extraColumns: { traceId: "lower(hex(cityHash64(number)))" },
      every: 18,
      count: 400_000,
    });
    await insertRows({
      table: await createTable(Log),
      timeColumn: "time",
      extraColumns: {
        body: "concat('request handled in ', toString(number % 900), ' ms')",
      },
      every: 18,
      count: 400_000,
    });
    await insertRows({
      table: await createTable(Metric),
      timeColumn: "time",
      extraColumns: {
        name: "'http.server.request.duration'",
        value: "number % 900",
      },
      every: 36,
      count: 200_000,
    });
    await insertRows({
      table: await createTable(ExceptionInstance),
      timeColumn: "time",
      every: 72,
      count: 100_000,
    });
  });

  afterAll(async (): Promise<void> => {
    if (admin) {
      try {
        await admin.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      } finally {
        await admin.close();
        await client?.close();
      }
    }

    jest.restoreAllMocks();
  });

  test.each(READS)(
    "$name finds what it found with has(), for a key in every granule and one in a few",
    async (read: AttributeRead) => {
      for (const key of [DENSE_KEY, SPARSE_KEY]) {
        const now: Statement = read.build(key);
        const found: Array<JSONObject> = (await run(now)).rows;

        expect(found.length).toBeGreaterThan(0);
        expect(sorted(found)).toEqual(
          sorted((await run(asItWas(now, key))).rows),
        );
      }
    },
  );

  test.each(READS)(
    "$name of a key in every granule decompresses far less than it did",
    async (read: AttributeRead) => {
      const now: Statement = read.build(DENSE_KEY);
      const was: Read = asItWas(now, DENSE_KEY);
      const nowRun: { queryId: string } = await run(now);
      const wasRun: { queryId: string } = await run(was);
      const costs: Map<string, ReadCost> = await costsOf([
        nowRun.queryId,
        wasRun.queryId,
      ]);
      const nowCost: ReadCost = costs.get(nowRun.queryId)!;
      const wasCost: ReadCost = costs.get(wasRun.queryId)!;

      costLine(`${read.name} of ${DENSE_KEY}`, wasCost, nowCost);

      // Every granule holds the key: the index keeps them all, either way.
      expect(nowCost.marks).toBe(wasCost.marks);

      if (isAtLeast(25, 3)) {
        /*
         * The map alone, where it was the map and every row's key array:
         * 67.5% of it for a span or a log, 75.5% for a metric or an
         * exception (26.7.38).
         */
        expect(nowCost.decompressedBytes).toBeLessThan(
          wasCost.decompressedBytes * 0.8,
        );
      } else {
        // 24.8 reads the key arrays for the hint too: the same bytes.
        expect(nowCost.decompressedBytes).toBeLessThanOrEqual(
          wasCost.decompressedBytes * 1.02,
        );
      }
    },
  );

  test.each(READS)(
    "$name of a key in a few granules keeps the same granules, and decompresses less",
    async (read: AttributeRead) => {
      const now: Statement = read.build(SPARSE_KEY);
      const was: Read = asItWas(now, SPARSE_KEY);
      const nowGranules: Granules = await granulesOfAttributeKeys(now);
      const wasGranules: Granules = await granulesOfAttributeKeys(was);

      expect(nowGranules).toEqual(wasGranules);
      // The burst is a few minutes of two hours: most granules are skipped.
      expect(nowGranules.of).toBeGreaterThan(0);
      expect(nowGranules.kept * 4).toBeLessThan(nowGranules.of);

      const nowRun: { queryId: string } = await run(now);
      const wasRun: { queryId: string } = await run(was);
      const costs: Map<string, ReadCost> = await costsOf([
        nowRun.queryId,
        wasRun.queryId,
      ]);

      costLine(
        `${read.name} of ${SPARSE_KEY}`,
        costs.get(wasRun.queryId)!,
        costs.get(nowRun.queryId)!,
      );

      /*
       * The granules kept, without their key arrays. 24.8, which OneUptime
       * no longer ships, reads the key arrays for the hint too, and here
       * up to 12% more than has() did: no claim is made for it.
       */
      if (isAtLeast(25, 3)) {
        expect(costs.get(nowRun.queryId)!.decompressedBytes).toBeLessThan(
          costs.get(wasRun.queryId)!.decompressedBytes,
        );
      }
    },
  );
});
