import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AnalyticsBaseModel from "../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "../../../../Models/AnalyticsModels/Log";
import Metric from "../../../../Models/AnalyticsModels/Metric";
import { ClickHouseClientConfigOptions } from "../../../../Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "../../../../Server/Infrastructure/ClickhouseDatabase";
import LogAggregationService from "../../../../Server/Services/LogAggregationService";
import LogService from "../../../../Server/Services/LogService";
import MetricAggregationService from "../../../../Server/Services/MetricAggregationService";
import MetricService from "../../../../Server/Services/MetricService";
import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  primaryEntityTypeIs,
  primaryEntityTypeIsService,
  primaryEntityTypeIsServiceOrUntyped,
} from "../../../../Server/Utils/Telemetry/PrimaryEntityTypeCondition";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import ServiceType from "../../../../Types/Telemetry/ServiceType";

/*
 * A READ OF ONE OWNER TYPE, AND THE SKIP INDEX OVER IT, IN A REAL CLICKHOUSE
 * (issue #12641).
 *
 * The Log and Metric tables are built from their models, with
 * idx_service_type over primaryEntityType, a LowCardinality(Nullable(String)).
 * The index reads no condition written on the column itself, and reads one
 * written on assumeNotNull(primaryEntityType), with the same rows - NULL and
 * '' rows among them.
 *
 * The logs of the window: a service's line every 25 ms for 100 minutes,
 * and in its first minute, a Host's 2,000 lines, so they lie in a few
 * granules of their own. Some lines have no type (NULL) and some an empty
 * one. Another project's Host writes in the window too; its project sorts
 * first, so its lines lie in the same first granules. The metrics: 90 series
 * of a service's and 10 of a Host's, a point every 5 seconds - the table is
 * keyed by name first, so a Host's series lie together. The window ends at
 * 18:00 UTC of the day before, so it lies in one day's partition whenever
 * the suite runs.
 *
 * Older versions read the index otherwise (INDEX_READS_IS_NULL_RIGHT_FROM,
 * INDEX_READS_PLAIN_COMPARISON_UNTIL): what each version reads is held to
 * that version, so the suite passes on every version a self-hosted install
 * may run (#12724).
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `entity_type_${process.pid}_${Date.now()}`;

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012641",
);
// Sorts before PROJECT_ID, so its rows lie in the part's first granules.
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012640",
);
const CHECKOUT: string = "0192f1a0-0000-7000-8000-00000001264a";
const HOST: string = "0192f1a0-0000-7000-8000-00000001264b";

const SERVICE_LINES: number = 240000;
const LINE_SPACING_IN_MS: number = 25;
const HOST_LINES: number = 2000;
// Of the service's lines: every 1,000th has no type, and every 1,000th from the 500th an empty one.
const UNTYPED_LINES: number = SERVICE_LINES / 1000;
const EMPTY_TYPED_LINES: number = SERVICE_LINES / 1000;

const SERVICE_SERIES: number = 90;
const HOST_SERIES: number = 10;
const POINT_SPACING_IN_SECONDS: number = 5;
const POINTS_PER_SERIES: number = 1200;

/*
 * The fewest rows a read the index skips for can read: idx_service_type
 * keeps or skips 4 granules (its GRANULARITY) of up to 8,192 rows at once.
 */
const INDEX_BLOCK_ROWS: number = 4 * 8192;

/*
 * Where the versions a self-hosted install may run read the index apart,
 * as major * 1000 + minor (#12724), measured on 24.8.14.39, 25.3.14.14,
 * 25.8.33.6, 26.3.74.3 and 26.7.38.18:
 *
 *   - before 25.8, a set index over a Nullable column keeps no NULL, and
 *     takes `IS NULL` as held by no granule: it skips every one, and the
 *     read counts none (24.8 and 25.3 counted 0 of 240). No read of the
 *     product asks IS NULL of primaryEntityType: they read a NULL through
 *     ifNull(primaryEntityType, '') = '', which every version counts right;
 *   - before 26.3, the index reads a comparison on the column itself as it
 *     reads one on assumeNotNull(primaryEntityType), and skips granules for
 *     both (24.8 to 25.8). From 26.3 on it reads only the latter, which is
 *     why every read writes assumeNotNull (#12641).
 */
const INDEX_READS_IS_NULL_RIGHT_FROM: number = 25008;
const INDEX_READS_PLAIN_COMPARISON_UNTIL: number = 26003;

// A version as these constants write it: 24.8.14.39 is 24008.
function versionNumberOf(version: string): number {
  const [major, minor] = version.split(".").map((part: string): number => {
    return Number(part);
  });

  return major! * 1000 + minor!;
}

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const NOW: Date = new Date(
  Math.floor(Date.now() / DAY_IN_MS) * DAY_IN_MS - 6 * 60 * 60 * 1000,
);
const WINDOW_START: Date = new Date(
  NOW.getTime() - SERVICE_LINES * LINE_SPACING_IN_MS - 60 * 1000,
);

type WiredService = {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
};

function at(time: Date): string {
  return time.toISOString().replace("T", " ").replace("Z", "");
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
): Promise<void> {
  const model: AnalyticsBaseModel = new modelType();
  const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
    modelType,
    database: clickhouse,
  }).toColumnsCreateStatement(model.tableColumns);

  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

integration("a read of one owner type, in a real ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  // The server's version (versionNumberOf).
  let serverVersion: number;
  const saved: Array<{ service: WiredService; was: WiredService }> = [];

  const logTable: string = new Log().tableName;
  const metricTable: string = new Metric().tableName;

  // The window's lines of the project, and a condition on their type.
  function logsWhere(condition: Statement | string): Statement {
    const statement: Statement = SQL`FROM ${logTable} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: PROJECT_ID,
    }}`;

    statement.append(" AND ");
    statement.append(condition);

    return statement;
  }

  // The rows a read counts; with the skip indexes left out, the rows there are.
  async function countOf(
    from: Statement,
    options: { withoutSkipIndexes?: boolean | undefined } = {},
  ): Promise<number> {
    const statement: Statement = SQL`SELECT count() AS rows `;

    statement.append(from);

    if (options.withoutSkipIndexes) {
      statement.append(" SETTINGS use_skip_indexes = 0");
    }

    const result: { json: () => Promise<unknown> } = await client.query({
      query: statement.query,
      query_params: statement.query_params,
      format: "JSON",
    });

    return Number(
      ((await result.json()) as { data: Array<JSONObject> }).data[0]!["rows"],
    );
  }

  /*
   * The granules idx_service_type leaves a read of, and the granules it
   * was handed: EXPLAIN indexes = 1's "Granules: kept/handed" under the
   * index's name.
   */
  async function granulesOf(
    from: Statement,
  ): Promise<{ kept: number; handed: number }> {
    const statement: Statement = SQL`EXPLAIN indexes = 1 SELECT count() `;

    statement.append(from);

    const result: { text: () => Promise<string> } = await client.query({
      query: statement.query,
      query_params: statement.query_params,
      format: "TabSeparatedRaw",
    });
    const plan: string = await result.text();
    const afterIndex: string = plan.substring(
      plan.indexOf("Name: idx_service_type"),
    );
    const granules: RegExpMatchArray | null = afterIndex.match(
      /Granules: (\d+)\/(\d+)/,
    );

    expect(plan).toContain("Name: idx_service_type");
    expect(granules).not.toBeNull();

    return { kept: Number(granules![1]), handed: Number(granules![2]) };
  }

  type FinishedRead = { query: string; rowsRead: number };

  // A finished read of this database, as system.query_log holds it.
  async function finishedRead(
    condition: string,
    params: Record<string, string>,
  ): Promise<FinishedRead> {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const result: { json: () => Promise<unknown> } = await client.query({
      query: `SELECT query, read_rows FROM system.query_log WHERE type = 'QueryFinish' AND current_database = {database:String} AND ${condition} ORDER BY event_time_microseconds DESC LIMIT 1`,
      query_params: { database, ...params },
      format: "JSON",
    });
    const data: Array<JSONObject> = (
      (await result.json()) as { data: Array<JSONObject> }
    ).data;

    expect(data).toHaveLength(1);

    return {
      query: String(data[0]!["query"]),
      rowsRead: Number(data[0]!["read_rows"]),
    };
  }

  // The last facet read of a table: the explorers' resource facets select this.
  async function lastFacetRead(table: string): Promise<FinishedRead> {
    return await finishedRead(
      "position(query, 'toString(primaryEntityId) AS val') > 0 AND position(query, {table:String}) > 0 AND position(query, 'EXPLAIN') = 0 AND NOT startsWith(query_id, 'plain_')",
      { table: `FROM ${table} ` },
    );
  }

  /*
   * The rows the same read reads with its owner type compared on the column
   * itself, as every read wrote it before: the logged read, run again.
   */
  async function rowsReadWrittenPlainly(read: FinishedRead): Promise<number> {
    const plain: string = read.query
      .replace(/\s+FORMAT\s+JSON\s*$/, "")
      .replace("assumeNotNull(primaryEntityType)", "primaryEntityType");

    expect(plain).toContain("primaryEntityType = 'Host'");
    expect(plain).not.toContain("assumeNotNull");

    const queryId: string = `plain_${database}_${Date.now()}`;
    const result: { json: () => Promise<unknown> } = await client.query({
      query: plain,
      query_id: queryId,
      format: "JSON",
    });

    await result.json();

    return (await finishedRead("query_id = {queryId:String}", { queryId }))
      .rowsRead;
  }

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

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username:
        decodeURIComponent(url.username) ||
        process.env["CLICKHOUSE_USER"] ||
        "default",
      password: url.username
        ? decodeURIComponent(url.password)
        : process.env["CLICKHOUSE_PASSWORD"] || "",
      request_timeout: 120000,
    };
    const admin: ClickhouseDatabase = new ClickhouseDatabase(options);
    const adminClient: ClickhouseClient = await admin.connect(options);

    await adminClient.command({ query: `CREATE DATABASE ${database}` });
    await adminClient.close();

    const testOptions: ClickHouseClientConfigOptions = { ...options, database };

    clickhouse = new ClickhouseDatabase(testOptions);
    client = await clickhouse.connect(testOptions);

    const versionResult: { json: () => Promise<unknown> } = await client.query({
      query: "SELECT version() AS version",
      format: "JSON",
    });
    serverVersion = versionNumberOf(
      String(
        ((await versionResult.json()) as { data: Array<JSONObject> }).data[0]![
          "version"
        ],
      ),
    );

    await createTable(client, clickhouse, Log);
    await createTable(client, clickhouse, Metric);

    for (const service of [
      LogService,
      MetricService,
    ] as unknown as Array<WiredService>) {
      saved.push({
        service,
        was: {
          database: service.database,
          databaseClient: service.databaseClient,
        },
      });
      service.database = clickhouse;
      service.databaseClient = client;
    }

    // A service's lines, newest first by number, some untyped or typed ''.
    await client.command({
      query: `INSERT INTO ${database}.${logTable} (_id, projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, severityNumber, body, retentionDate) SELECT toString(generateUUIDv4()), {projectId:String}, {service:String}, multiIf(number % 1000 = 0, NULL, number % 1000 = 500, '', 'OpenTelemetry'), toDateTime64({now:String}, 9) - toIntervalMillisecond(number * ${LINE_SPACING_IN_MS}), 0, 'Info', 9, concat('Handled request ', toString(number)), now() + INTERVAL 30 DAY FROM numbers({rows:UInt32})`,
      query_params: {
        projectId: PROJECT_ID.toString(),
        service: CHECKOUT,
        now: at(NOW),
        rows: SERVICE_LINES,
      },
    });
    // A Host's lines, all in the window's first minute.
    await client.command({
      query: `INSERT INTO ${database}.${logTable} (_id, projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, severityNumber, body, retentionDate) SELECT toString(generateUUIDv4()), {projectId:String}, {host:String}, 'Host', toDateTime64({start:String}, 9) + toIntervalMillisecond(number * 30), 0, 'Info', 9, 'disk at 91%', now() + INTERVAL 30 DAY FROM numbers({rows:UInt32})`,
      query_params: {
        projectId: PROJECT_ID.toString(),
        host: HOST,
        start: at(new Date(WINDOW_START.getTime() + 1000)),
        rows: HOST_LINES,
      },
    });
    // Another project's Host, which no read here may count.
    await client.command({
      query: `INSERT INTO ${database}.${logTable} (_id, projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, severityNumber, body, retentionDate) SELECT toString(generateUUIDv4()), {projectId:String}, {host:String}, 'Host', toDateTime64({now:String}, 9) - toIntervalSecond(number), 0, 'Info', 9, 'disk at 12%', now() + INTERVAL 30 DAY FROM numbers(100)`,
      query_params: {
        projectId: OTHER_PROJECT_ID.toString(),
        host: HOST,
        now: at(NOW),
      },
    });
    // A service's series and a Host's, a point every 5 seconds.
    await client.command({
      query: `INSERT INTO ${database}.${metricTable} (_id, projectId, primaryEntityId, primaryEntityType, name, time, timeUnixNano, metricPointType, value, retentionDate) SELECT toString(generateUUIDv4()), {projectId:String}, if(series < ${SERVICE_SERIES}, {service:String}, {host:String}), if(series < ${SERVICE_SERIES}, 'OpenTelemetry', 'Host'), if(series < ${SERVICE_SERIES}, concat('http.server.duration.', toString(series)), concat('system.cpu.utilization.', toString(series))), toDateTime64({now:String}, 9) - toIntervalSecond(point * ${POINT_SPACING_IN_SECONDS}), 0, 'Gauge', point, now() + INTERVAL 30 DAY FROM (SELECT number % ${SERVICE_SERIES + HOST_SERIES} AS series, intDiv(number, ${SERVICE_SERIES + HOST_SERIES}) AS point FROM numbers({rows:UInt32}))`,
      query_params: {
        projectId: PROJECT_ID.toString(),
        service: CHECKOUT,
        host: HOST,
        now: at(NOW),
        rows: (SERVICE_SERIES + HOST_SERIES) * POINTS_PER_SERIES,
      },
    });

    // One part each, so granules hold what the fixture says they hold.
    await client.command({
      query: `OPTIMIZE TABLE ${database}.${logTable} FINAL`,
    });
    await client.command({
      query: `OPTIMIZE TABLE ${database}.${metricTable} FINAL`,
    });
  });

  afterAll(async (): Promise<void> => {
    for (const entry of saved) {
      entry.service.database = entry.was.database;
      entry.service.databaseClient = entry.was.databaseClient;
    }

    if (client) {
      try {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      } finally {
        await client.close();
      }
    }

    jest.restoreAllMocks();
  });

  test("the fixture: the columns are as the models make them", async () => {
    const result: { json: () => Promise<unknown> } = await client.query({
      query: `SELECT table, type FROM system.columns WHERE database = {database:String} AND name = 'primaryEntityType' ORDER BY table`,
      query_params: { database },
      format: "JSON",
    });
    const rows: Array<JSONObject> = (
      (await result.json()) as { data: Array<JSONObject> }
    ).data;

    expect(
      rows.map((row: JSONObject): string => {
        return String(row["type"]);
      }),
    ).toEqual([
      "LowCardinality(Nullable(String))",
      "LowCardinality(Nullable(String))",
    ]);
    // The rows there are, whatever the index makes of IS NULL.
    expect(
      await countOf(logsWhere("primaryEntityType IS NULL"), {
        withoutSkipIndexes: true,
      }),
    ).toBe(UNTYPED_LINES);
    expect(await countOf(logsWhere("primaryEntityType = ''"))).toBe(
      EMPTY_TYPED_LINES,
    );
  });

  test("IS NULL through the index counts the untyped lines from 25.8 on, and none before it: the product reads them through ifNull", async () => {
    expect(await countOf(logsWhere("primaryEntityType IS NULL"))).toBe(
      serverVersion >= INDEX_READS_IS_NULL_RIGHT_FROM ? UNTYPED_LINES : 0,
    );
    // As primaryEntityTypeIsServiceOrUntyped reads them, on every version.
    expect(await countOf(logsWhere("ifNull(primaryEntityType, '') = ''"))).toBe(
      UNTYPED_LINES + EMPTY_TYPED_LINES,
    );
  });

  describe("the index", () => {
    test("reads no plain comparison from 26.3 on, where every granule it is handed is read; before, it reads it as it reads assumeNotNull", async () => {
      const granules: { kept: number; handed: number } = await granulesOf(
        logsWhere(
          SQL`primaryEntityType = ${{
            type: TableColumnType.Text,
            value: ServiceType.Host,
          }}`,
        ),
      );

      expect(granules.handed).toBeGreaterThan(20);

      if (serverVersion >= INDEX_READS_PLAIN_COMPARISON_UNTIL) {
        expect(granules.kept).toBe(granules.handed);
      } else {
        // The Host's minute alone, as for primaryEntityTypeIs below.
        expect(granules.kept).toBeGreaterThan(0);
        expect(granules.kept).toBeLessThanOrEqual(4);
      }
    });

    test("reads primaryEntityTypeIs: the granules of the Host's minute are read, no others", async () => {
      const granules: { kept: number; handed: number } = await granulesOf(
        logsWhere(primaryEntityTypeIs(ServiceType.Host)),
      );

      // One block of the index's 4 granules holds the Host's minute.
      expect(granules.kept).toBeGreaterThan(0);
      expect(granules.kept).toBeLessThanOrEqual(4);
      expect(granules.handed).toBeGreaterThan(20);
    });

    test("a type no row has reads no granule", async () => {
      expect(
        await granulesOf(
          logsWhere(primaryEntityTypeIs(ServiceType.KubernetesCluster)),
        ),
      ).toEqual({ kept: 0, handed: expect.any(Number) });
    });
  });

  describe("the same rows as the plain comparison, NULL and '' among them", () => {
    test.each([
      [ServiceType.Host, HOST_LINES],
      [
        ServiceType.OpenTelemetry,
        SERVICE_LINES - UNTYPED_LINES - EMPTY_TYPED_LINES,
      ],
      [ServiceType.KubernetesCluster, 0],
    ])("of one type: %s", async (type: ServiceType, rows: number) => {
      const plain: number = await countOf(
        logsWhere(
          SQL`primaryEntityType = ${{ type: TableColumnType.Text, value: type }}`,
        ),
      );

      expect(plain).toBe(rows);
      expect(await countOf(logsWhere(primaryEntityTypeIs(type)))).toBe(rows);
    });

    test("a Service's: OpenTelemetry or '', and no NULL, as `= '' OR = 'OpenTelemetry'` read them", async () => {
      const plain: number = await countOf(
        logsWhere(
          "(primaryEntityType = '' OR primaryEntityType = 'OpenTelemetry')",
        ),
      );

      expect(plain).toBe(SERVICE_LINES - UNTYPED_LINES);
      expect(await countOf(logsWhere(primaryEntityTypeIsService()))).toBe(
        plain,
      );
    });

    test("a Service's or untyped: NULL too, as `ifNull(...) = '' OR = 'OpenTelemetry'` read them", async () => {
      const plain: number = await countOf(
        logsWhere(
          "(ifNull(primaryEntityType, '') = '' OR primaryEntityType = 'OpenTelemetry')",
        ),
      );

      expect(plain).toBe(SERVICE_LINES);
      expect(
        await countOf(logsWhere(primaryEntityTypeIsServiceOrUntyped())),
      ).toBe(plain);
    });
  });

  describe("the explorers' Hosts facets", () => {
    test("the Logs facet counts the Host's lines, reading its minute's granules", async () => {
      const facets: Array<{ value: string; count: number }> =
        await LogAggregationService.getFacetValues({
          projectId: PROJECT_ID,
          startTime: WINDOW_START,
          endTime: NOW,
          facetKey: "hostId",
        });

      expect(facets).toEqual([{ value: HOST, count: HOST_LINES }]);

      const read: FinishedRead = await lastFacetRead(logTable);

      expect(read.query).toContain("assumeNotNull(primaryEntityType) = 'Host'");
      expect(read.rowsRead).toBeGreaterThanOrEqual(HOST_LINES);
      expect(read.rowsRead).toBeLessThanOrEqual(INDEX_BLOCK_ROWS);

      // Written plainly, the same read reads every line of the window from 26.3 on.
      const plain: number = await rowsReadWrittenPlainly(read);

      if (serverVersion >= INDEX_READS_PLAIN_COMPARISON_UNTIL) {
        expect(plain).toBeGreaterThanOrEqual(SERVICE_LINES + HOST_LINES);
      } else {
        expect(plain).toBeLessThanOrEqual(INDEX_BLOCK_ROWS);
      }
    });

    test("the Metrics facet counts the Host's points, reading its series' granules", async () => {
      const facets: Array<{ value: string; count: number }> =
        await MetricAggregationService.getFacetValues({
          projectId: PROJECT_ID,
          startTime: new Date(
            NOW.getTime() - POINTS_PER_SERIES * POINT_SPACING_IN_SECONDS * 1000,
          ),
          endTime: NOW,
          facetKey: "hostId",
        });

      expect(facets).toEqual([
        { value: HOST, count: HOST_SERIES * POINTS_PER_SERIES },
      ]);

      const read: FinishedRead = await lastFacetRead(metricTable);

      expect(read.query).toContain("assumeNotNull(primaryEntityType) = 'Host'");
      expect(read.rowsRead).toBeGreaterThanOrEqual(
        HOST_SERIES * POINTS_PER_SERIES,
      );
      expect(read.rowsRead).toBeLessThanOrEqual(INDEX_BLOCK_ROWS);

      // Written plainly, the same read reads every point of the window from 26.3 on.
      const plain: number = await rowsReadWrittenPlainly(read);

      if (serverVersion >= INDEX_READS_PLAIN_COMPARISON_UNTIL) {
        expect(plain).toBe((SERVICE_SERIES + HOST_SERIES) * POINTS_PER_SERIES);
      } else {
        expect(plain).toBeLessThanOrEqual(INDEX_BLOCK_ROWS);
      }
    });
  });
});
