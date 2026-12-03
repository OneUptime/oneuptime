import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import MonitorLog from "Common/Models/AnalyticsModels/MonitorLog";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import AnalyticsTableName, {
  FORMER_MONITOR_LOG_TABLE_NAME,
} from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "Common/Types/BaseDatabase/AggregationInterval";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * MONITOR LOGS IN MonitorLogV4, AND MonitorLogV3'S UNTIL THEY EXPIRE
 * (#12229), against a real ClickHouse.
 *
 * MonitorLogV3 is sorted by (projectId, time, monitorId); MonitorLogV4,
 * where monitor logs are written now, by (projectId, monitorId, time). The
 * rows written before the upgrade stay in MonitorLogV3 until the monitor
 * log retention ends, and MonitorLogService reads them beside
 * MonitorLogV4's meanwhile. Here both tables hold a project's logs - the
 * older in MonitorLogV3, the newer written to MonitorLogV4 by the service -
 * and the suite shows:
 *
 *   1. The Logs tab pages through both tables' rows with no gap and no
 *      repeat, newest and oldest first, at several page sizes, ties across
 *      the two tables included; never another project's rows, nor expired
 *      ones. A monitor whose logs are all in MonitorLogV3 (paused since the
 *      upgrade) shows them; one row, a count, exists and a Count by hour
 *      take both tables' rows.
 *   2. The Logs tab's read is narrowed to the monitor in MonitorLogV4:
 *      EXPLAIN indexes = 1 shows the primary key on (projectId, monitorId)
 *      picking a granule or two, and system.query_log counts the rows the
 *      service's own statements read - a few granules where MonitorLogV3
 *      reads every row of the project for a monitor with less than a page
 *      of logs.
 *   3. Once MonitorLogV3 has no rows to show, reads leave it alone.
 *   4. Before the migrate Job has made MonitorLogV4, a check's log goes to
 *      MonitorLogV3 and reads read MonitorLogV3: the INSERT's and the
 *      SELECT's UNKNOWN_TABLE, as this server words them, are told apart.
 *      Once MonitorLogV4 is there, logs go to it.
 *   5. The same rows' logBody takes a fraction of the room in MonitorLogV4,
 *      where a monitor's checks lie side by side.
 *
 * Granules are 128 rows (index_granularity = 128, adaptive granularity
 * off), so a fixture of thousands of rows spans dozens of them.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server
 * (from packages/App):
 *
 *   docker run -d --rm --name monitor-log-v4-ch -p 18125:8123 \
 *     -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18125 \
 *     npx jest Tests/Telemetry/MonitorLogV4Clickhouse.test.ts
 *
 * The App Test workflow provides it; the guard at the bottom fails the run
 * there if it ever goes missing.
 * ------------------------------------------------------------------
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import logger from "Common/Server/Utils/Logger";
import type { InsertJsonRowsOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import {
  FormerMonitorLog,
  Service as MonitorLogService,
} from "Common/Server/Services/MonitorLogService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `monitor_log_v4_test_${process.pid}_${Date.now()}`;

const GRANULE_ROWS: number = 128;

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;

/*
 * Whole seconds, as MonitorLogUtil writes a log's time; every row in the
 * past. Monitors are checked every minute: MonitorLogV3 holds the 90
 * minutes before the upgrade, MonitorLogV4 the 90 after it.
 */
const NOW: number = Math.floor(Date.now() / MINUTE) * MINUTE - 5 * MINUTE;
const UPGRADE: number = NOW - 90 * MINUTE;
const MONITORS: number = 100;
const CHECKS: number = 90;

const PROJECT_ID: string = "aaaaaaaa-0000-4000-8000-000000012229";
const OTHER_PROJECT_ID: string = "bbbbbbbb-0000-4000-8000-000000012229";

function monitorIdOf(monitor: number): string {
  return `11111111-0000-4000-8000-${String(monitor).padStart(12, "0")}`;
}

// The monitor the Logs tab is opened for, and one paused since before the upgrade.
const MONITOR: number = 7;
const MONITOR_ID: string = monitorIdOf(MONITOR);
const PAUSED_MONITOR_ID: string = "11111111-0000-4000-8000-999999999999";

function idOf(prefix: string, monitor: number, check: number): string {
  return `${prefix}-0000-4000-8000-${String(monitor * 1000 + check).padStart(12, "0")}`;
}

// A check's time: its minute, and a second for its monitor.
function formerTimeOf(monitor: number, check: number): number {
  return UPGRADE - (CHECKS - check) * MINUTE + monitor * SECOND;
}

function currentTimeOf(monitor: number, check: number): number {
  return UPGRADE + check * MINUTE + monitor * SECOND;
}

// A row of the same moment in each table, at the upgrade: their order is their _id's.
const TIE_TIME: number = UPGRADE - 30 * SECOND;
const FORMER_TIE_ID: string = "33333333-0000-4000-8000-000000077700";
const CURRENT_TIE_ID: string = "44444444-0000-4000-8000-000000077700";

// MonitorLogV3's paused monitor: three checks long before the upgrade.
const PAUSED_TIMES: Array<number> = [
  UPGRADE - 80 * MINUTE,
  UPGRADE - 70 * MINUTE,
  UPGRADE - 60 * MINUTE,
];

/*
 * Five of the monitor's checks past their retention, between its others:
 * in their partitions, which the TTL then keeps (ttl_only_drop_parts).
 */
const EXPIRED_COUNT: number = 5;

function expiredTimeOf(index: number): number {
  return UPGRADE - (30 + index * 10) * MINUTE + 30 * SECOND;
}

interface OracleRow {
  id: string;
  time: number;
}

// What the Logs tab must show for MONITOR, in its order: both tables' rows, never an expired one.
function oracle(order: SortOrder): Array<string> {
  const found: Array<OracleRow> = [];

  for (let check: number = 0; check < CHECKS; check++) {
    found.push({
      id: idOf("33333333", MONITOR, check),
      time: formerTimeOf(MONITOR, check),
    });
    found.push({
      id: idOf("44444444", MONITOR, check),
      time: currentTimeOf(MONITOR, check),
    });
  }

  found.push({ id: FORMER_TIE_ID, time: TIE_TIME });
  found.push({ id: CURRENT_TIE_ID, time: TIE_TIME });

  const sign: number = order === SortOrder.Ascending ? 1 : -1;

  return found
    .sort((a: OracleRow, b: OracleRow): number => {
      return (
        sign * (a.time - b.time) ||
        sign * (a.id < b.id ? -1 : a.id > b.id ? 1 : 0)
      );
    })
    .map((row: OracleRow): string => {
      return row.id;
    });
}

interface Connection {
  clickhouse: ClickhouseDatabase;
  client: ClickhouseClient;
}

async function connect(databaseName: string): Promise<Connection> {
  const url: URL = new URL(endpoint!);

  if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
    throw new Error(
      "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
    );
  }

  const options: ClickHouseClientConfigOptions = {
    url: `${url.protocol}//${url.host}`,
    username: decodeURIComponent(url.username) || "default",
    password: decodeURIComponent(url.password),
    database: databaseName,
    request_timeout: 60000,
    // As the App's pools send them.
    compression: { request: true, response: true },
  };

  // connect() creates the database.
  const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(options);
  const client: ClickhouseClient = await clickhouse.connect(options);

  return { clickhouse: clickhouse, client: client };
}

async function command(connection: Connection, query: string): Promise<void> {
  await connection.client.command({ query: query });
}

async function rowsOf(
  connection: Connection,
  query: string,
): Promise<Array<JSONObject>> {
  const result: { json: () => Promise<Array<JSONObject>> } =
    (await connection.client.query({
      query: query,
      format: "JSONEachRow",
    })) as unknown as { json: () => Promise<Array<JSONObject>> };

  return await result.json();
}

async function textOf(connection: Connection, query: string): Promise<string> {
  const result: { text: () => Promise<string> } =
    (await connection.client.query({
      query: query,
      format: "TabSeparatedRaw",
    })) as unknown as { text: () => Promise<string> };

  return await result.text();
}

/*
 * A model's table as the migrate Job makes it - its columns, partitions,
 * keys, expiry and settings - on one node, with small granules.
 */
async function createTable(
  connection: Connection,
  databaseName: string,
  model: AnalyticsBaseModel,
  modelType: { new (): AnalyticsBaseModel },
): Promise<void> {
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: connection.clickhouse,
    });
  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await connection.client.command({
    query: `CREATE TABLE ${databaseName}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")}) TTL ${model.ttlExpression} SETTINGS ${model.tableSettings}, index_granularity = ${GRANULE_ROWS}, index_granularity_bytes = 0`,
    query_params: columns.query_params,
  });
}

function serviceOn(connection: Connection): MonitorLogService {
  const service: MonitorLogService = new MonitorLogService(
    connection.clickhouse,
  );
  service.ingestDatabase = connection.clickhouse;
  service.ingestDatabaseClient = connection.client;
  return service;
}

// A check's log as MonitorLogUtil writes it.
function logRow(data: {
  id: string;
  projectId: string;
  monitorId: string;
  time: number;
  body: JSONObject;
}): JSONObject {
  const at: string = OneUptimeDate.toClickhouseDateTime(new Date(data.time));

  return {
    _id: data.id,
    createdAt: at,
    projectId: data.projectId,
    monitorId: data.monitorId,
    time: at,
    logBody: data.body,
    retentionDate: OneUptimeDate.toClickhouseDateTime(
      new Date(Date.now() + 24 * 60 * MINUTE),
    ),
  };
}

// Synchronous to the caller: the rows are there when the insert returns.
const WAITS: InsertJsonRowsOptions = {
  clickhouseSettings: { wait_for_async_insert: 1 },
};

function sqlTime(epochMs: string): string {
  return `fromUnixTimestamp64Milli(toInt64(${epochMs}))`;
}

const FORMER: string = FORMER_MONITOR_LOG_TABLE_NAME;
const CURRENT: string = AnalyticsTableName.MonitorLog;

// MonitorLogV3's rows, as the release before this one wrote them.
async function fillFormerTable(
  connection: Connection,
  databaseName: string,
): Promise<void> {
  const columns: string =
    "_id, createdAt, projectId, monitorId, time, logBody, retentionDate";

  // Every monitor's checks before the upgrade.
  await command(
    connection,
    `INSERT INTO ${databaseName}.${FORMER} (${columns}) SELECT concat('33333333-0000-4000-8000-', leftPad(toString(intDiv(number, ${CHECKS}) * 1000 + number % ${CHECKS}), 12, '0')), now(), '${PROJECT_ID}', concat('11111111-0000-4000-8000-', leftPad(toString(intDiv(number, ${CHECKS})), 12, '0')), ${sqlTime(`${UPGRADE} - (${CHECKS} - number % ${CHECKS}) * ${MINUTE} + intDiv(number, ${CHECKS}) * ${SECOND}`)}, concat('{"table":"${FORMER}","check":', toString(number % ${CHECKS}), '}'), now() + INTERVAL 1 DAY FROM numbers(${MONITORS * CHECKS})`,
  );

  // The tie, the paused monitor's checks, expired checks and another project's.
  const rows: Array<string> = [
    `('${FORMER_TIE_ID}', now(), '${PROJECT_ID}', '${MONITOR_ID}', ${sqlTime(String(TIE_TIME))}, '{}', now() + INTERVAL 1 DAY)`,
    ...PAUSED_TIMES.map((time: number, index: number): string => {
      return `('33333333-0000-4000-8000-99999999999${index}', now(), '${PROJECT_ID}', '${PAUSED_MONITOR_ID}', ${sqlTime(String(time))}, '{}', now() + INTERVAL 1 DAY)`;
    }),
    ...Array.from(
      { length: EXPIRED_COUNT },
      (_: unknown, index: number): string => {
        return `('33333333-0000-4000-8000-88888888888${index}', now(), '${PROJECT_ID}', '${MONITOR_ID}', ${sqlTime(String(expiredTimeOf(index)))}, '{}', now() - INTERVAL 1 DAY)`;
      },
    ),
    ...Array.from({ length: 20 }, (_: unknown, index: number): string => {
      return `('33333333-0000-4000-8001-${String(index).padStart(12, "0")}', now(), '${OTHER_PROJECT_ID}', '${MONITOR_ID}', ${sqlTime(String(UPGRADE - index * MINUTE))}, '{}', now() + INTERVAL 1 DAY)`;
    }),
  ];

  await command(
    connection,
    `INSERT INTO ${databaseName}.${FORMER} (${columns}) VALUES ${rows.join(", ")}`,
  );
}

// MonitorLogV4's rows, written by the service as a check's are.
function currentRows(): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let monitor: number = 0; monitor < MONITORS; monitor++) {
    for (let check: number = 0; check < CHECKS; check++) {
      rows.push(
        logRow({
          id: idOf("44444444", monitor, check),
          projectId: PROJECT_ID,
          monitorId: monitorIdOf(monitor),
          time: currentTimeOf(monitor, check),
          body: { table: CURRENT, check: check },
        }),
      );
    }
  }

  rows.push(
    logRow({
      id: CURRENT_TIE_ID,
      projectId: PROJECT_ID,
      monitorId: MONITOR_ID,
      time: TIE_TIME,
      body: {},
    }),
  );

  for (let index: number = 0; index < 20; index++) {
    rows.push(
      logRow({
        id: `44444444-0000-4000-8001-${String(index).padStart(12, "0")}`,
        projectId: OTHER_PROJECT_ID,
        monitorId: MONITOR_ID,
        time: UPGRADE + index * MINUTE,
        body: {},
      }),
    );
  }

  return rows;
}

async function logsTabPage(
  service: MonitorLogService,
  data: {
    monitorId: string;
    skip: number;
    limit: number;
    order?: SortOrder | undefined;
  },
): Promise<Array<MonitorLog>> {
  return await service.findBy({
    query: {
      projectId: new ObjectID(PROJECT_ID),
      monitorId: new ObjectID(data.monitorId),
    },
    select: { time: true, logBody: true },
    sort: { time: data.order || SortOrder.Descending },
    skip: data.skip,
    limit: data.limit,
    props: { isRoot: true },
  });
}

function idsOf(rows: Array<MonitorLog>): Array<string> {
  return rows.map((row: MonitorLog): string => {
    return row._id!.toString();
  });
}

// The rows each table's statements read, from ClickHouse's query log, while `run` runs.
async function rowsReadDuring(
  connection: Connection,
  databaseName: string,
  run: () => Promise<unknown>,
): Promise<Record<string, number>> {
  const start: string = (
    await textOf(connection, "SELECT toString(now64(6))")
  ).trim();

  await run();

  await command(connection, "SYSTEM FLUSH LOGS");

  const read: Array<JSONObject> = await rowsOf(
    connection,
    `SELECT arrayJoin(tables) AS table, sum(read_rows) AS rows FROM system.query_log WHERE type = 'QueryFinish' AND is_initial_query AND query_kind = 'Select' AND event_time_microseconds >= toDateTime64('${start}', 6) AND has(databases, '${databaseName}') AND query NOT LIKE '%system.query_log%' GROUP BY table`,
  );

  const byTable: Record<string, number> = {};

  for (const entry of read) {
    byTable[String(entry["table"]).split(".").pop()!] = Number(entry["rows"]);
  }

  return byTable;
}

const COLUMN_NAME: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;

// The primary key's part of EXPLAIN indexes = 1: the keys it used and the granules it kept.
function primaryKeyOf(explain: string): {
  keys: Array<string>;
  granules: number;
  totalGranules: number;
} {
  const lines: Array<string> = explain.split("\n");
  const start: number = lines.findIndex((line: string): boolean => {
    return line.trim() === "PrimaryKey";
  });

  expect(start).toBeGreaterThanOrEqual(0);

  const keys: Array<string> = [];
  let granules: number = -1;
  let totalGranules: number = -1;
  let inKeys: boolean = false;

  for (const line of lines.slice(start + 1)) {
    const text: string = line.trim();

    if (text === "Keys:") {
      inKeys = true;
      continue;
    }

    const granuleMatch: RegExpMatchArray | null = text.match(
      /^Granules: (\d+)\/(\d+)$/,
    );

    if (granuleMatch) {
      granules = Number(granuleMatch[1]);
      totalGranules = Number(granuleMatch[2]);
      break;
    }

    if (inKeys) {
      if (COLUMN_NAME.test(text)) {
        keys.push(text);
      } else {
        inKeys = false;
      }
    }
  }

  return { keys, granules, totalGranules };
}

integration(
  "monitor logs read from MonitorLogV4 and MonitorLogV3 (#12229)",
  () => {
    let connection: Connection;
    let service: MonitorLogService;

    beforeAll(async (): Promise<void> => {
      connection = await connect(database);

      await createTable(
        connection,
        database,
        new FormerMonitorLog(),
        FormerMonitorLog,
      );
      await createTable(connection, database, new MonitorLog(), MonitorLog);
      await fillFormerTable(connection, database);

      service = serviceOn(connection);
      await service.insertJsonRows(currentRows(), WAITS);

      // One part a partition, so the granules read are the same every run.
      await command(connection, `OPTIMIZE TABLE ${database}.${FORMER} FINAL`);
      await command(connection, `OPTIMIZE TABLE ${database}.${CURRENT} FINAL`);
    });

    afterAll(async (): Promise<void> => {
      if (connection) {
        await command(connection, `DROP DATABASE IF EXISTS ${database}`);
        await connection.clickhouse.disconnect();
      }
    });

    test("a check's log is written to MonitorLogV4, sorted by monitor before time", async () => {
      const tables: Array<JSONObject> = await rowsOf(
        connection,
        `SELECT name, sorting_key, primary_key FROM system.tables WHERE database = '${database}' ORDER BY name`,
      );

      expect(tables).toEqual([
        {
          name: FORMER,
          sorting_key: "projectId, time, monitorId",
          primary_key: "projectId, time, monitorId",
        },
        {
          name: CURRENT,
          sorting_key: "projectId, monitorId, time",
          primary_key: "projectId, monitorId, time",
        },
      ]);

      expect(
        Number(
          (
            await textOf(
              connection,
              `SELECT count() FROM ${database}.${CURRENT}`,
            )
          ).trim(),
        ),
      ).toBe(MONITORS * CHECKS + 1 + 20);
    });

    test("the Logs tab pages through both tables' rows with no gap and no repeat", async () => {
      for (const order of [SortOrder.Descending, SortOrder.Ascending]) {
        const expected: Array<string> = oracle(order);

        expect(expected).toHaveLength(2 * CHECKS + 2);

        for (const size of [7, 10, 25]) {
          const seen: Array<string> = [];

          for (let skip: number = 0; skip < expected.length; skip += size) {
            seen.push(
              ...idsOf(
                await logsTabPage(service, {
                  monitorId: MONITOR_ID,
                  skip: skip,
                  limit: size,
                  order: order,
                }),
              ),
            );
          }

          expect(seen).toEqual(expected);
          expect(
            await logsTabPage(service, {
              monitorId: MONITOR_ID,
              skip: expected.length,
              limit: size,
              order: order,
            }),
          ).toEqual([]);
        }
      }
    });

    test("each page's rows are MonitorLogs with the columns the tab asked for, whichever table they came from", async () => {
      const boundary: Array<MonitorLog> = await logsTabPage(service, {
        monitorId: MONITOR_ID,
        skip: CHECKS - 2,
        limit: 6,
      });

      expect(idsOf(boundary)).toEqual(
        oracle(SortOrder.Descending).slice(CHECKS - 2, CHECKS + 4),
      );

      const tables: Array<unknown> = boundary.map(
        (row: MonitorLog): unknown => {
          expect(row).toBeInstanceOf(MonitorLog);
          expect(row).not.toBeInstanceOf(FormerMonitorLog);
          expect(row.time).toBeInstanceOf(Date);
          return (row.logBody as JSONObject)["table"];
        },
      );

      // The page straddles the upgrade.
      expect(tables).toContain(CURRENT);
      expect(tables).toContain(FORMER);
    });

    test("a monitor paused since before the upgrade shows its logs, all in MonitorLogV3", async () => {
      const page: Array<MonitorLog> = await logsTabPage(service, {
        monitorId: PAUSED_MONITOR_ID,
        skip: 0,
        limit: 10,
      });

      expect(
        page.map((row: MonitorLog): number => {
          return row.time!.getTime();
        }),
      ).toEqual([...PAUSED_TIMES].reverse());
    });

    test("one row, a count and exists take both tables' rows", async () => {
      const fromFormer: MonitorLog | null = await service.findOneById({
        id: new ObjectID(idOf("33333333", MONITOR, 3)),
        select: { time: true },
        props: { isRoot: true },
      });

      expect(fromFormer!.time!.getTime()).toBe(formerTimeOf(MONITOR, 3));

      expect(
        (
          await service.countBy({
            query: {
              projectId: new ObjectID(PROJECT_ID),
              monitorId: new ObjectID(MONITOR_ID),
            },
            props: { isRoot: true },
          })
        ).toNumber(),
      ).toBe(2 * CHECKS + 2);

      expect(
        await service.existsBy({
          query: {
            projectId: new ObjectID(PROJECT_ID),
            monitorId: new ObjectID(PAUSED_MONITOR_ID),
          },
          props: { isRoot: true },
        }),
      ).toBe(true);
    });

    test("a Count by hour adds both tables' rows in each hour", async () => {
      const result: AggregatedResult = await service.aggregateBy({
        aggregateColumnName: "_id",
        aggregationType: AggregationType.Count,
        aggregationTimestampColumnName: "time",
        aggregationInterval: AggregationInterval.Hour,
        startTimestamp: new Date(UPGRADE - 4 * 60 * MINUTE),
        endTimestamp: new Date(NOW + MINUTE),
        query: {
          projectId: new ObjectID(PROJECT_ID),
          monitorId: new ObjectID(MONITOR_ID),
        },
        limit: 100,
        skip: 0,
        props: { isRoot: true },
      });

      const expected: Map<number, number> = new Map();

      for (const time of [
        ...Array.from({ length: CHECKS }, (_: unknown, check: number) => {
          return formerTimeOf(MONITOR, check);
        }),
        ...Array.from({ length: CHECKS }, (_: unknown, check: number) => {
          return currentTimeOf(MONITOR, check);
        }),
        TIE_TIME,
        TIE_TIME,
      ]) {
        const hour: number = Math.floor(time / (60 * MINUTE)) * 60 * MINUTE;
        expected.set(hour, (expected.get(hour) || 0) + 1);
      }

      expect(
        result.data.map((bucket: { timestamp: Date; value: number }) => {
          return [new Date(bucket.timestamp).getTime(), Number(bucket.value)];
        }),
      ).toEqual(
        Array.from(expected.entries()).sort(
          (a: [number, number], b: [number, number]): number => {
            return b[0] - a[0];
          },
        ),
      );
    });

    test("the Logs tab's read is narrowed to the monitor's granules in MonitorLogV4", async () => {
      // The narrow read the paged find starts with (AnalyticsDatabaseService.toSortKeyPageBound).
      const read: (table: string, monitorId: string) => string = (
        table: string,
        monitorId: string,
      ): string => {
        return `EXPLAIN indexes = 1 SELECT time FROM ${database}.${table} WHERE projectId = '${PROJECT_ID}' AND monitorId = '${monitorId}' ORDER BY time DESC LIMIT 10`;
      };

      const current: ReturnType<typeof primaryKeyOf> = primaryKeyOf(
        await textOf(connection, read(CURRENT, MONITOR_ID)),
      );
      const former: ReturnType<typeof primaryKeyOf> = primaryKeyOf(
        await textOf(connection, read(FORMER, MONITOR_ID)),
      );

      expect(current.keys).toEqual(["projectId", "monitorId"]);
      expect(current.granules).toBeLessThanOrEqual(4);
      expect(current.totalGranules).toBeGreaterThan(60);

      // MonitorLogV3's keeps nearly every granule of the project.
      expect(former.granules).toBeGreaterThan(60);
    });

    test("the service's own statements read a few granules of MonitorLogV4, where MonitorLogV3 reads the project for a paused monitor", async () => {
      // Asked once beforehand, so the question is not counted.
      expect(await service.readsFormerTable()).toBe(true);

      const active: Record<string, number> = await rowsReadDuring(
        connection,
        database,
        (): Promise<unknown> => {
          return logsTabPage(service, {
            monitorId: MONITOR_ID,
            skip: 0,
            limit: 10,
          });
        },
      );

      const paused: Record<string, number> = await rowsReadDuring(
        connection,
        database,
        (): Promise<unknown> => {
          return logsTabPage(service, {
            monitorId: PAUSED_MONITOR_ID,
            skip: 0,
            limit: 10,
          });
        },
      );

      // A page of 10 in MonitorLogV4: a granule or two, read twice at most.
      expect(active[CURRENT]).toBeGreaterThan(0);
      expect(active[CURRENT]).toBeLessThanOrEqual(4 * 2 * GRANULE_ROWS);
      expect(paused[CURRENT] || 0).toBeLessThanOrEqual(4 * 2 * GRANULE_ROWS);

      // Fewer than a page of logs: MonitorLogV3 reads every row of the project.
      expect(paused[FORMER]).toBeGreaterThanOrEqual(MONITORS * CHECKS);
    });

    test("once MonitorLogV3 has no rows to show, reads leave it alone", async () => {
      await command(connection, `TRUNCATE TABLE ${database}.${FORMER}`);
      service.forgetTableState();

      const read: Record<string, number> = await rowsReadDuring(
        connection,
        database,
        async (): Promise<void> => {
          expect(
            idsOf(
              await logsTabPage(service, {
                monitorId: MONITOR_ID,
                skip: 0,
                limit: 3,
              }),
            ),
          ).toEqual([
            idOf("44444444", MONITOR, CHECKS - 1),
            idOf("44444444", MONITOR, CHECKS - 2),
            idOf("44444444", MONITOR, CHECKS - 3),
          ]);
          await logsTabPage(service, {
            monitorId: MONITOR_ID,
            skip: 3,
            limit: 3,
          });
        },
      );

      expect(await service.readsFormerTable()).toBe(false);
      // Only the question whether it has rows, which reads none.
      expect(read[FORMER] || 0).toBe(0);
      expect(read[CURRENT]).toBeGreaterThan(0);
    });
  },
);

integration(
  "monitor logs before the migrate Job has made MonitorLogV4 (#12229)",
  () => {
    const upgradeDatabase: string = `${database}_upgrade`;
    let connection: Connection;
    let service: MonitorLogService;

    beforeAll(async (): Promise<void> => {
      connection = await connect(upgradeDatabase);

      // An upgraded install: MonitorLogV3 and its rows, and no MonitorLogV4 yet.
      await createTable(
        connection,
        upgradeDatabase,
        new FormerMonitorLog(),
        FormerMonitorLog,
      );
      await fillFormerTable(connection, upgradeDatabase);

      service = serviceOn(connection);
    });

    afterAll(async (): Promise<void> => {
      if (connection) {
        await command(connection, `DROP DATABASE IF EXISTS ${upgradeDatabase}`);
        await connection.clickhouse.disconnect();
      }
    });

    function newChecks(prefix: string): Array<JSONObject> {
      return Array.from({ length: 3 }, (_: unknown, index: number) => {
        return logRow({
          id: `${prefix}-0000-4000-8000-00000000000${index}`,
          projectId: PROJECT_ID,
          monitorId: MONITOR_ID,
          time: NOW + index * SECOND,
          body: { prefix: prefix },
        });
      });
    }

    async function countIn(table: string): Promise<number> {
      return Number(
        (
          await textOf(
            connection,
            `SELECT count() FROM ${upgradeDatabase}.${table}`,
          )
        ).trim(),
      );
    }

    test("a check's log goes to MonitorLogV3, and reads read it, until MonitorLogV4 is there; then logs go to MonitorLogV4", async () => {
      const before: number = await countIn(FORMER);

      // The INSERT's UNKNOWN_TABLE: the logs go to MonitorLogV3.
      await service.insertJsonRows(newChecks("55555555"), WAITS);

      expect(await countIn(FORMER)).toBe(before + 3);
      expect(logger.warn).toHaveBeenCalledWith(
        expect.stringContaining(`${CURRENT} is not there yet`),
      );

      // Within the minute, a read reads MonitorLogV3 alone.
      expect(
        idsOf(
          await logsTabPage(service, {
            monitorId: MONITOR_ID,
            skip: 0,
            limit: 3,
          }),
        ),
      ).toEqual([
        "55555555-0000-4000-8000-000000000002",
        "55555555-0000-4000-8000-000000000001",
        "55555555-0000-4000-8000-000000000000",
      ]);

      // A fresh read meets the SELECT's UNKNOWN_TABLE, and reads MonitorLogV3 too.
      service.forgetTableState();
      expect(
        await logsTabPage(service, {
          monitorId: MONITOR_ID,
          skip: 0,
          limit: 200,
        }),
      ).toHaveLength(3 + CHECKS + 1);

      // The migrate Job makes MonitorLogV4; the next minute's logs go to it.
      await createTable(
        connection,
        upgradeDatabase,
        new MonitorLog(),
        MonitorLog,
      );
      service.forgetTableState();

      await service.insertJsonRows(newChecks("66666666"), WAITS);

      expect(await countIn(CURRENT)).toBe(3);
      expect(await countIn(FORMER)).toBe(before + 3);

      // And a read takes both: the logs written either way, newest first.
      expect(
        idsOf(
          await logsTabPage(service, {
            monitorId: MONITOR_ID,
            skip: 0,
            limit: 6,
          }),
        ),
      ).toEqual([
        "66666666-0000-4000-8000-000000000002",
        "55555555-0000-4000-8000-000000000002",
        "66666666-0000-4000-8000-000000000001",
        "55555555-0000-4000-8000-000000000001",
        "66666666-0000-4000-8000-000000000000",
        "55555555-0000-4000-8000-000000000000",
      ]);
    });
  },
);

integration("a monitor's checks side by side compress better (#12229)", () => {
  const bytesDatabase: string = `${database}_bytes`;
  let connection: Connection;

  beforeAll(async (): Promise<void> => {
    connection = await connect(bytesDatabase);
  });

  afterAll(async (): Promise<void> => {
    if (connection) {
      await command(connection, `DROP DATABASE IF EXISTS ${bytesDatabase}`);
      await connection.clickhouse.disconnect();
    }
  });

  test("the same rows' logBody takes a fraction of the room in MonitorLogV4", async () => {
    await createTable(
      connection,
      bytesDatabase,
      new FormerMonitorLog(),
      FormerMonitorLog,
    );
    await createTable(connection, bytesDatabase, new MonitorLog(), MonitorLog);

    // A website monitor's check, as MonitorLogUtil keeps one without its response: 300 monitors, 40 checks each.
    const monitor: string = "intDiv(number, 40)";
    const monitorId: string = `UUIDNumToString(MD5(toString(${monitor})))`;
    const online: string = "(cityHash64(number) % 97) != 0";
    const time: string = sqlTime(
      `${NOW} - (40 - number % 40) * ${MINUTE} + ${monitor} * 100`,
    );
    const body: string = `concat('{"monitorId":"', ${monitorId}, '","probeId":"', UUIDNumToString(MD5(toString(number % 3))), '","isOnline":', if(${online}, 'true', 'false'), ',"responseTimeInMs":', toString(80 + cityHash64(number, 1) % 400), '.', toString(cityHash64(number, 2) % 1000), ',"responseCode":', if(${online}, '200', '503'), ',"failureCause":"', if(${online}, '', 'Monitor is offline: response code 503'), '","monitorStepId":"', lower(substring(hex(MD5(${monitorId})), 1, 24)), '","requestReceivedAt":"', formatDateTime(${time}, '%Y-%m-%dT%H:%i:%S'), '","destination":"https://service-', toString(cityHash64(${monitor}) % 100000), '.example.com/health","isTimeout":false,"isResponseContentOmitted":true,"evaluationSummary":{"result":"', if(${online}, 'No criteria met', 'Offline criteria met'), '","events":[{"type":"info","title":"Response code","message":"Response code is ', if(${online}, '200', '503'), '"}]}}')`;

    for (const table of [FORMER, CURRENT]) {
      await command(
        connection,
        `INSERT INTO ${bytesDatabase}.${table} (_id, createdAt, projectId, monitorId, time, logBody, retentionDate) SELECT generateUUIDv4(), now(), '${PROJECT_ID}', ${monitorId}, ${time}, ${body}, now() + INTERVAL 1 DAY FROM numbers(12000)`,
      );
      await command(
        connection,
        `OPTIMIZE TABLE ${bytesDatabase}.${table} FINAL`,
      );
    }

    const sizes: Array<JSONObject> = await rowsOf(
      connection,
      `SELECT table, sum(data_compressed_bytes) AS compressed, sum(data_uncompressed_bytes) AS uncompressed FROM system.columns WHERE database = '${bytesDatabase}' AND name = 'logBody' GROUP BY table ORDER BY table`,
    );

    const bytesOf: (table: string) => number = (table: string): number => {
      return Number(
        sizes.find((entry: JSONObject): boolean => {
          return entry["table"] === table;
        })!["compressed"],
      );
    };

    // The same bytes went in.
    expect(sizes[0]!["uncompressed"]).toBe(sizes[1]!["uncompressed"]);
    expect(bytesOf(CURRENT)).toBeLessThan(bytesOf(FORMER) / 2);
  });
});

describe("MonitorLogV4Clickhouse needs its server in CI", () => {
  test("TEST_CLICKHOUSE_URL is set wherever CI runs this suite", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
