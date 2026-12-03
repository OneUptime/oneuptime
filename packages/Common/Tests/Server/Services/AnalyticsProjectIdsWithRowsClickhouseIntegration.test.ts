import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import LogService from "../../../Server/Services/LogService";
import MetricService from "../../../Server/Services/MetricService";
import {
  ClickhousePassword,
  ClickhouseUsername,
} from "../../../Server/EnvironmentConfig";
import { getClickhouseDatabaseName } from "../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHICH PROJECTS OF A PAGE HAVE TELEMETRY, READ BY A REAL CLICKHOUSE (#12340).
 *
 * The daily usage report visits only the projects with something to report
 * (MeteredReportVisits). For the ones Postgres knows nothing of, it asks
 * each table a telemetry product bills which of them have rows in the
 * staging window: AnalyticsDatabaseService.getProjectIdsWithRows, one read
 * for the whole page. Against tables keyed as the product keys them
 * (projectId first, partitioned by day), this suite shows:
 *
 *   - a project is found by a row anywhere in the window, both ends
 *     included, and not by rows before or after it;
 *   - a project with no rows, or only rows never billed (an excluded
 *     metric name), is not found;
 *   - the read stays within the asked projects' granules: a busy project
 *     beside them, not asked about, costs it nothing.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -d --name <a name of your own> -p 127.0.0.1:8194:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7.38.18
 * then TEST_CLICKHOUSE_URL=http://localhost:8194 CLICKHOUSE_PASSWORD=test npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `projects_with_rows_${process.pid}_${Date.now()}`;

const PROJECT_LOGS: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012340",
);
const PROJECT_AT_START: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012341",
);
const PROJECT_AT_END: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012342",
);
const PROJECT_OUTSIDE: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012343",
);
const PROJECT_EMPTY: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012344",
);
const PROJECT_METRICS: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012345",
);
const PROJECT_NEVER_BILLED: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012346",
);
const PROJECT_BUSY: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012347",
);

const NEVER_BILLED_NAME: string = "oneuptime.session_replay.budget";
const BUSY_ROWS: number = 300_000;

// The staging window: seven complete UTC days.
const WINDOW_START: Date = new Date("2026-11-26T00:00:00.000Z");
const WINDOW_END: Date = new Date("2026-12-02T23:59:59.999Z");

let client: ClickHouseClient;
const queryIds: Array<string> = [];
// The database the product's statements name, swapped for this suite's own.
const defaultDatabase: string = getClickhouseDatabaseName();

async function run(statement: Statement | string): Promise<Array<JSONObject>> {
  const id: string = `projects_with_rows_${queryIds.length}_${Date.now()}`;
  queryIds.push(id);

  const isStatement: boolean = statement instanceof Statement;
  const query: string = (
    isStatement ? (statement as Statement).query : (statement as string)
  )
    .split(`${defaultDatabase}.`)
    .join(`${database}.`);

  const queryParams: Record<string, unknown> = isStatement
    ? Object.fromEntries(
        Object.entries((statement as Statement).query_params).map(
          ([key, value]: [string, unknown]): [string, unknown] => {
            return [key, value === defaultDatabase ? database : value];
          },
        ),
      )
    : {};

  const result: { json: () => Promise<unknown> } = await client.query({
    query: query,
    query_params: queryParams,
    query_id: id,
    format: "JSON",
  });

  return ((await result.json()) as { data: Array<JSONObject> }).data;
}

async function lastReadRows(): Promise<number> {
  await client.command({ query: "SYSTEM FLUSH LOGS" });

  const rows: Array<JSONObject> = (
    (await (
      await client.query({
        query: `SELECT read_rows FROM system.query_log WHERE query_id = {id:String} AND type = 'QueryFinish'`,
        query_params: { id: queryIds[queryIds.length - 1] || "" },
        format: "JSON",
      })
    ).json()) as { data: Array<JSONObject> }
  ).data;

  return Number(rows[0]?.["read_rows"] || 0);
}

function logRow(projectId: ObjectID, at: Date): JSONObject {
  return {
    projectId: projectId.toString(),
    time: OneUptimeDate.toClickhouseDateTime(at),
    primaryEntityId: ObjectID.generate().toString(),
  };
}

function metricRow(projectId: ObjectID, name: string, at: Date): JSONObject {
  return {
    projectId: projectId.toString(),
    name: name,
    primaryEntityId: ObjectID.generate().toString(),
    time: OneUptimeDate.toClickhouseDateTime(at),
  };
}

function idsOf(set: Set<string>): Array<string> {
  return Array.from(set).sort();
}

integration(
  "which projects of a page have telemetry, in a real ClickHouse",
  () => {
    beforeAll(async (): Promise<void> => {
      // The real ClickHouse HTTP client needs Node timers with unref().
      jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
      jest
        .spyOn(globalThis, "clearTimeout")
        .mockImplementation(nodeClearTimeout);

      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "This integration suite requires a local ClickHouse server.",
        );
      }

      client = createClient({
        url: endpoint!,
        username: ClickhouseUsername,
        password: ClickhousePassword,
        request_timeout: 300000,
      });

      /*
       * The columns the read touches, keyed as the models key them: Log by
       * (projectId, time, primaryEntityId), Metric by (projectId, name,
       * primaryEntityId, time), both partitioned by day. The product writes
       * its DDL ON CLUSTER, behind a Distributed table, which needs a Keeper
       * this container does not run.
       */
      for (const query of [
        `CREATE DATABASE ${database}`,
        `CREATE TABLE ${database}.LogItemV3 (projectId String, time DateTime64(9), primaryEntityId String) ENGINE = MergeTree PARTITION BY toYYYYMMDD(time) PRIMARY KEY (projectId, time, primaryEntityId) ORDER BY (projectId, time, primaryEntityId)`,
        `CREATE TABLE ${database}.MetricItemV3 (projectId String, name String, primaryEntityId String, time DateTime64(9)) ENGINE = MergeTree PARTITION BY toYYYYMMDD(time) PRIMARY KEY (projectId, name, primaryEntityId, time) ORDER BY (projectId, name, primaryEntityId, time)`,
      ]) {
        await client.command({ query: query });
      }

      await client.insert({
        table: `${database}.LogItemV3`,
        values: [
          logRow(PROJECT_LOGS, new Date("2026-11-29T13:45:00.000Z")),
          // The window's first and last moments.
          logRow(PROJECT_AT_START, WINDOW_START),
          logRow(PROJECT_AT_END, WINDOW_END),
          // A moment before the window, and today, after it.
          logRow(PROJECT_OUTSIDE, new Date("2026-11-25T23:59:59.999Z")),
          logRow(PROJECT_OUTSIDE, new Date("2026-12-03T00:00:00.000Z")),
        ],
        format: "JSONEachRow",
      });

      await client.insert({
        table: `${database}.MetricItemV3`,
        values: [
          metricRow(
            PROJECT_METRICS,
            "http.server.duration",
            new Date("2026-11-30T08:00:00.000Z"),
          ),
          metricRow(
            PROJECT_NEVER_BILLED,
            NEVER_BILLED_NAME,
            new Date("2026-11-30T08:00:00.000Z"),
          ),
        ],
        format: "JSONEachRow",
      });

      // A busy project beside them: rows all through the window.
      await client.command({
        query: `INSERT INTO ${database}.LogItemV3 SELECT '${PROJECT_BUSY.toString()}', toDateTime64('2026-11-26 00:00:00', 9, 'UTC') + toIntervalMillisecond(number * 2016), generateUUIDv4() FROM numbers(${BUSY_ROWS})`,
      });

      for (const service of [LogService, MetricService]) {
        jest.spyOn(service, "executeQuery").mockImplementation((async (
          statement: Statement | string,
        ): Promise<unknown> => {
          const data: Array<JSONObject> = await run(statement);

          return {
            json: (): Promise<unknown> => {
              return Promise.resolve({ data });
            },
          };
        }) as never);
      }
    });

    afterAll(async (): Promise<void> => {
      // Closed while the client still has Node's timers to close with.
      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
        await client.close();
      }

      jest.restoreAllMocks();
    });

    test("finds a project by a row anywhere in the window, both ends included, and not by rows outside it", async () => {
      const found: Set<string> = await LogService.getProjectIdsWithRows({
        projectIds: [
          PROJECT_LOGS,
          PROJECT_AT_START,
          PROJECT_AT_END,
          PROJECT_OUTSIDE,
          PROJECT_EMPTY,
        ],
        timestampColumnName: "time",
        startDate: WINDOW_START,
        endDate: WINDOW_END,
      });

      expect(idsOf(found)).toEqual(
        [
          PROJECT_LOGS.toString(),
          PROJECT_AT_START.toString(),
          PROJECT_AT_END.toString(),
        ].sort(),
      );
    });

    test("a project with only rows never billed is not found while they are left out", async () => {
      const asked: Array<ObjectID> = [
        PROJECT_METRICS,
        PROJECT_NEVER_BILLED,
        PROJECT_EMPTY,
      ];

      expect(
        idsOf(
          await MetricService.getProjectIdsWithRows({
            projectIds: asked,
            timestampColumnName: "time",
            startDate: WINDOW_START,
            endDate: WINDOW_END,
            excludeNames: [NEVER_BILLED_NAME],
          }),
        ),
      ).toEqual([PROJECT_METRICS.toString()]);

      expect(
        idsOf(
          await MetricService.getProjectIdsWithRows({
            projectIds: asked,
            timestampColumnName: "time",
            startDate: WINDOW_START,
            endDate: WINDOW_END,
          }),
        ),
      ).toEqual(
        [PROJECT_METRICS.toString(), PROJECT_NEVER_BILLED.toString()].sort(),
      );
    });

    test("reads only the asked projects' granules: a busy project beside them costs the read nothing", async () => {
      const found: Set<string> = await LogService.getProjectIdsWithRows({
        projectIds: [PROJECT_EMPTY, PROJECT_OUTSIDE, PROJECT_LOGS],
        timestampColumnName: "time",
        startDate: WINDOW_START,
        endDate: WINDOW_END,
      });

      expect(idsOf(found)).toEqual([PROJECT_LOGS.toString()]);

      const readRows: number = await lastReadRows();

      // A granule (8,192 rows) or so a day, never the busy project's 300,000.
      expect(readRows).toBeLessThan(10 * 8192);
      expect(readRows).toBeLessThan(BUSY_ROWS / 4);
    });

    test("a busy project asked about is found, reading only its own rows", async () => {
      const found: Set<string> = await LogService.getProjectIdsWithRows({
        projectIds: [PROJECT_BUSY, PROJECT_EMPTY],
        timestampColumnName: "time",
        startDate: WINDOW_START,
        endDate: WINDOW_END,
      });

      expect(idsOf(found)).toEqual([PROJECT_BUSY.toString()]);
      expect(await lastReadRows()).toBeLessThanOrEqual(BUSY_ROWS + 10 * 8192);
    });
  },
);
