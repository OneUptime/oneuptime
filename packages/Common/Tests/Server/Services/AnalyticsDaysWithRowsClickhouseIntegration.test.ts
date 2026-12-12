import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import {
  createClient,
  ClickHouseClient,
  QueryParams,
} from "@clickhouse/client";
import ExceptionInstanceService from "../../../Server/Services/ExceptionInstanceService";
import LogService from "../../../Server/Services/LogService";
import MetricService from "../../../Server/Services/MetricService";
import {
  getBilledExceptionsFilter,
  TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES,
  TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES,
} from "../../../Server/Services/TelemetryUsageBillingService";
import {
  ClickhousePassword,
  ClickhouseUsername,
} from "../../../Server/EnvironmentConfig";
import { getClickhouseDatabaseName } from "../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ProductType from "../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../Types/ObjectID";
import {
  EXCEPTION_SOURCE_ATTRIBUTE,
  ExceptionSource,
} from "../../../Types/Telemetry/ExceptionSource";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHICH DAYS OF A PROJECT HAVE BILLED TELEMETRY, READ BY A REAL CLICKHOUSE
 * (#13448).
 *
 * Usage billing's catch-up stages each day of the last week it has yet to
 * stage, and first asks which of those days have rows worth a usage scan:
 * AnalyticsDatabaseService.getDaysWithRows. It used to group every row
 * between the first of those days and the last by its day. For a project
 * that writes a billion metric rows a day that took longer than the read is
 * allowed, every run, so the project's usage was never staged. Against
 * tables keyed as the product keys them, this suite shows:
 *
 *   - each day is asked for its first row, and the read stops there: a busy
 *     project's week costs a small part of its rows, in metrics (keyed by
 *     name before time) as in logs;
 *   - only the days asked about are answered, never a day between them;
 *   - a day is read from its UTC midnight to its last millisecond, as the
 *     usage scan reads it;
 *   - a day whose only rows billing never bills (a monitor's readings, a
 *     metric name never billed) is answered as having none, and asking
 *     costs a small part of those rows; a row of no resource type, written
 *     before types were recorded, is billed;
 *   - the exceptions are told apart by the product that found them;
 *   - many days are asked in statements ClickHouse takes.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -d --name <a name of your own> -p 127.0.0.1:8194:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7.38.18
 * then TEST_CLICKHOUSE_URL=http://localhost:8194 CLICKHOUSE_PASSWORD=test npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `days_with_rows_${process.pid}_${Date.now()}`;

function projectId(last: string): ObjectID {
  return new ObjectID(`0192f1a0-0000-7000-8000-0000000${last}`);
}

const PROJECT_BUSY: ObjectID = projectId("13448");
const PROJECT_MONITORS: ObjectID = projectId("13449");
const PROJECT_LEGACY: ObjectID = projectId("13450");
const PROJECT_MIXED: ObjectID = projectId("13451");
const PROJECT_NAMES: ObjectID = projectId("13452");
const PROJECT_EDGES: ObjectID = projectId("13453");
const PROJECT_EXCEPTIONS: ObjectID = projectId("13454");
const PROJECT_SPARSE: ObjectID = projectId("13455");
const PROJECT_EMPTY: ObjectID = projectId("13456");

/*
 * A week of a busy project's metrics and logs, and of a monitor's readings.
 * A read that stops at its first row still costs the blocks ClickHouse's
 * threads had started on (65,409 rows each, a thread a core), so a day
 * holds well more than those, as a busy project's day does.
 */
const BUSY_METRIC_ROWS: number = 7 * 3_000_000;
const BUSY_LOG_ROWS: number = 7 * 2_000_000;
const MONITOR_ROWS: number = 7 * 1_000_000;

const GRANULE_ROWS: number = 8192;
// The granules an entry of the resource type's set skip index covers.
const TYPE_INDEX_GRANULARITY: number = 4;

// The catch-up's window for a run on Oct 23: Oct 16 to Oct 22, UTC.
const WINDOW_DAY_KEYS: Array<string> = [
  "2026-10-16",
  "2026-10-17",
  "2026-10-18",
  "2026-10-19",
  "2026-10-20",
  "2026-10-21",
  "2026-10-22",
];

// A day as staging hands it over: its UTC midnight.
function utcDay(day: string): Date {
  return new Date(`${day}T00:00:00.000Z`);
}

const WINDOW_DAYS: Array<Date> = WINDOW_DAY_KEYS.map(utcDay);

const NEVER_BILLED_NAME: string = TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES[0]!;

let client: ClickHouseClient;
const queryIds: Array<string> = [];
// The database the product's statements name, swapped for this suite's own.
const defaultDatabase: string = getClickhouseDatabaseName();

/*
 * The ClickHouse client the services read through (getDatabaseClient): this
 * suite's server, the product's database swapped for this suite's own, and
 * each read under a query id to find it by in the query log. Everything
 * else - the settings a read is sent with, how its answer and its errors are
 * read - is the product's own executeQuery.
 */
const suiteClient: { query: (params: QueryParams) => Promise<unknown> } = {
  query: (params: QueryParams): Promise<unknown> => {
    const id: string = `days_with_rows_${queryIds.length}_${Date.now()}`;
    queryIds.push(id);

    const queryParams: Record<string, unknown> = Object.fromEntries(
      Object.entries(params.query_params || {}).map(
        ([key, value]: [string, unknown]): [string, unknown] => {
          return [key, value === defaultDatabase ? database : value];
        },
      ),
    );

    return client.query({
      ...params,
      query: params.query.split(`${defaultDatabase}.`).join(`${database}.`),
      query_params: queryParams,
      query_id: id,
    });
  },
};

/*
 * A read of the suite's own, through the same client, its answer read to the
 * end as the product reads its own: client.query() returns once the answer
 * starts, which can be before the server has logged the read as finished.
 */
async function run(query: string): Promise<void> {
  const result: { json: () => Promise<unknown> } = (await suiteClient.query({
    query: query,
    format: "JSON",
  })) as { json: () => Promise<unknown> };

  await result.json();
}

interface Read {
  rows: number;
  // The parts it opened: a day's, once its parts are merged.
  parts: number;
}

// How long the query log is given to hold a read that has been answered.
const QUERY_LOG_WAIT_IN_MS: number = 10000;

// The query log's finished entries for a read, after a flush.
async function finishedEntriesOf(id: string): Promise<Array<JSONObject>> {
  await client.command({ query: "SYSTEM FLUSH LOGS" });

  return (
    (await (
      await client.query({
        query: `SELECT read_rows, ProfileEvents['SelectedParts'] AS parts FROM system.query_log WHERE query_id = {id:String} AND type = 'QueryFinish'`,
        query_params: { id: id },
        format: "JSON",
      })
    ).json()) as { data: Array<JSONObject> }
  ).data;
}

/*
 * What the last statement read, as ClickHouse's query log has it. SYSTEM
 * FLUSH LOGS writes only what the server has logged by then, and it logs a
 * read as finished only as it ends the answer: a flush that came first missed
 * the read (the ClickHouse versions job, on 25.3). run() reads each answer to
 * its end, and the log is flushed and asked again until the read is in it,
 * for QUERY_LOG_WAIT_IN_MS at most.
 */
async function lastRead(): Promise<Read> {
  const id: string = queryIds[queryIds.length - 1] || "";
  const deadline: number = Date.now() + QUERY_LOG_WAIT_IN_MS;
  let rows: Array<JSONObject> = await finishedEntriesOf(id);

  while (rows.length === 0 && Date.now() <= deadline) {
    await new Promise<void>((resolve: () => void) => {
      nodeSetTimeout(resolve, 100);
    });

    rows = await finishedEntriesOf(id);
  }

  expect(rows).toHaveLength(1);

  return {
    rows: Number(rows[0]!["read_rows"]),
    parts: Number(rows[0]!["parts"]),
  };
}

async function insert(table: string, values: Array<JSONObject>): Promise<void> {
  await client.insert({
    table: `${database}.${table}`,
    values: values,
    format: "JSONEachRow",
  });
}

function metricRow(data: {
  projectId: ObjectID;
  at: Date;
  type: string | null;
  name?: string | undefined;
}): JSONObject {
  return {
    projectId: data.projectId.toString(),
    primaryEntityId: ObjectID.generate().toString(),
    primaryEntityType: data.type,
    name: data.name || "http.server.duration",
    time: OneUptimeDate.toClickhouseDateTime64(data.at),
  };
}

function logRow(projectId: ObjectID, at: Date): JSONObject {
  return {
    projectId: projectId.toString(),
    primaryEntityId: ObjectID.generate().toString(),
    primaryEntityType: ServiceType.OpenTelemetry,
    time: OneUptimeDate.toClickhouseDateTime64(at),
  };
}

function exceptionRow(data: {
  projectId: ObjectID;
  at: Date;
  type: string | null;
  source: ExceptionSource | null;
}): JSONObject {
  return {
    projectId: data.projectId.toString(),
    primaryEntityId: ObjectID.generate().toString(),
    primaryEntityType: data.type,
    time: OneUptimeDate.toClickhouseDateTime64(data.at),
    fingerprint: ObjectID.generate().toString(),
    attributes: data.source
      ? { [EXCEPTION_SOURCE_ATTRIBUTE]: data.source }
      : {},
  };
}

// Rows spread evenly over the window's seven days.
function spreadOverWindow(total: number): string {
  return `toDateTime64('2026-10-16 00:00:00', 9, 'UTC') + toIntervalMillisecond(intDiv(number * ${7 * 24 * 60 * 60 * 1000}, ${total}))`;
}

const billed: {
  excludeEntityTypes: Array<string>;
} = {
  excludeEntityTypes: [...TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES],
};

integration(
  "which days of a project have billed telemetry, in a real ClickHouse",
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
        /*
         * A read that stops at its first row still costs the block each of
         * ClickHouse's threads had started on, and it has one a core. Held to
         * eight, what the reads cost is the same on any machine running the
         * suite.
         */
        clickhouse_settings: { max_threads: 8 },
      });

      /*
       * The columns the reads touch, keyed, partitioned and indexed as the
       * models have them: Metric by (projectId, name, primaryEntityId, time),
       * Log by (projectId, time, primaryEntityId), ExceptionInstance by
       * (projectId, time, primaryEntityId, fingerprint), each a day a
       * partition, with the set skip index on the resource's type. The
       * product writes its DDL ON CLUSTER, behind a Distributed table, which
       * needs a Keeper this container does not run.
       */
      for (const query of [
        `CREATE DATABASE ${database}`,
        `CREATE TABLE ${database}.MetricItemV3 (projectId String, primaryEntityId String, primaryEntityType LowCardinality(Nullable(String)), name String, time DateTime64(9), INDEX idx_service_type primaryEntityType TYPE set(5) GRANULARITY 4) ENGINE = MergeTree PARTITION BY toYYYYMMDD(time) PRIMARY KEY (projectId, name, primaryEntityId, time) ORDER BY (projectId, name, primaryEntityId, time)`,
        `CREATE TABLE ${database}.LogItemV3 (projectId String, primaryEntityId String, primaryEntityType LowCardinality(Nullable(String)), time DateTime64(9), INDEX idx_service_type primaryEntityType TYPE set(10) GRANULARITY 4) ENGINE = MergeTree PARTITION BY toYYYYMMDD(time) PRIMARY KEY (projectId, time, primaryEntityId) ORDER BY (projectId, time, primaryEntityId)`,
        `CREATE TABLE ${database}.ExceptionItemV3 (projectId String, primaryEntityId String, primaryEntityType LowCardinality(Nullable(String)), time DateTime64(9), fingerprint String, attributes Map(String, String), INDEX idx_service_type primaryEntityType TYPE set(10) GRANULARITY 4) ENGINE = MergeTree PARTITION BY toYYYYMMDD(time) PRIMARY KEY (projectId, time, primaryEntityId, fingerprint) ORDER BY (projectId, time, primaryEntityId, fingerprint)`,
      ]) {
        await client.command({ query: query });
      }

      /*
       * A busy project: a week of metrics, across many series and resources,
       * so each day's rows lie all through its partition, as a real one's do.
       */
      await client.command({
        query: `INSERT INTO ${database}.MetricItemV3 SELECT '${PROJECT_BUSY.toString()}', toString(number % 997), '${ServiceType.OpenTelemetry}', concat('metric.', toString(number % 61)), ${spreadOverWindow(BUSY_METRIC_ROWS)} FROM numbers(${BUSY_METRIC_ROWS})`,
      });

      await client.command({
        query: `INSERT INTO ${database}.LogItemV3 SELECT '${PROJECT_BUSY.toString()}', toString(number % 997), '${ServiceType.OpenTelemetry}', ${spreadOverWindow(BUSY_LOG_ROWS)} FROM numbers(${BUSY_LOG_ROWS})`,
      });

      // A week of a monitor's and an incident's readings, and nothing else.
      await client.command({
        query: `INSERT INTO ${database}.MetricItemV3 SELECT '${PROJECT_MONITORS.toString()}', toString(number % 97), if(number % 10 = 0, '${ServiceType.Incident}', '${ServiceType.Monitor}'), concat('oneuptime.monitor.', toString(number % 7)), ${spreadOverWindow(MONITOR_ROWS)} FROM numbers(${MONITOR_ROWS})`,
      });

      await insert("MetricItemV3", [
        // Rows written before a row's resource type was recorded, and billed.
        metricRow({
          projectId: PROJECT_LEGACY,
          at: new Date("2026-10-17T09:00:00.000Z"),
          type: null,
        }),
        metricRow({
          projectId: PROJECT_LEGACY,
          at: new Date("2026-10-18T09:00:00.000Z"),
          type: "",
        }),
        metricRow({
          projectId: PROJECT_LEGACY,
          at: new Date("2026-10-19T09:00:00.000Z"),
          type: ServiceType.Monitor,
        }),
        // A monitor's readings every day, and a service's on one.
        ...WINDOW_DAYS.map((day: Date): JSONObject => {
          return metricRow({
            projectId: PROJECT_MIXED,
            at: OneUptimeDate.addRemoveHours(day, 6),
            type: ServiceType.Monitor,
          });
        }),
        metricRow({
          projectId: PROJECT_MIXED,
          at: new Date("2026-10-20T18:30:00.000Z"),
          type: ServiceType.OpenTelemetry,
        }),
        // A series never billed on one day, and a billed one on the next.
        metricRow({
          projectId: PROJECT_NAMES,
          at: new Date("2026-10-17T12:00:00.000Z"),
          type: ServiceType.OpenTelemetry,
          name: NEVER_BILLED_NAME,
        }),
        metricRow({
          projectId: PROJECT_NAMES,
          at: new Date("2026-10-18T12:00:00.000Z"),
          type: ServiceType.OpenTelemetry,
        }),
      ]);

      // A day's first moment, and another day's last.
      await insert("LogItemV3", [
        logRow(PROJECT_EDGES, new Date("2026-10-17T00:00:00.000Z")),
        logRow(PROJECT_EDGES, new Date("2026-10-18T23:59:59.999Z")),
      ]);

      await insert("ExceptionItemV3", [
        // Found in a log, billed with logs.
        exceptionRow({
          projectId: PROJECT_EXCEPTIONS,
          at: new Date("2026-10-17T10:00:00.000Z"),
          type: ServiceType.OpenTelemetry,
          source: ExceptionSource.Log,
        }),
        // Found in a span, billed with traces.
        exceptionRow({
          projectId: PROJECT_EXCEPTIONS,
          at: new Date("2026-10-18T10:00:00.000Z"),
          type: ServiceType.OpenTelemetry,
          source: ExceptionSource.Span,
        }),
        // Written before a source was recorded: all came from spans then.
        exceptionRow({
          projectId: PROJECT_EXCEPTIONS,
          at: new Date("2026-10-19T10:00:00.000Z"),
          type: null,
          source: null,
        }),
        // A monitor's, never billed.
        exceptionRow({
          projectId: PROJECT_EXCEPTIONS,
          at: new Date("2026-10-20T10:00:00.000Z"),
          type: ServiceType.Monitor,
          source: ExceptionSource.Log,
        }),
        // Three days of a long stretch.
        ...["2026-01-01", "2026-02-20", "2026-04-30"].map(
          (day: string): JSONObject => {
            return exceptionRow({
              projectId: PROJECT_SPARSE,
              at: new Date(`${day}T15:00:00.000Z`),
              type: null,
              source: ExceptionSource.Span,
            });
          },
        ),
      ]);

      /*
       * Each day's parts merged into one, as a day's are once it is written:
       * what a read of it costs is then the same from one run to the next.
       */
      for (const table of ["MetricItemV3", "LogItemV3"]) {
        await client.command({
          query: `OPTIMIZE TABLE ${database}.${table} FINAL`,
        });
      }

      for (const service of [
        MetricService,
        LogService,
        ExceptionInstanceService,
      ]) {
        // getDatabaseClient is private, and jest.spyOn names public methods only.
        jest
          .spyOn(
            service as unknown as {
              getDatabaseClient: (typeof service)["getDatabaseClient"];
            },
            "getDatabaseClient",
          )
          .mockReturnValue(suiteClient as never);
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

    test.each([
      ["metrics", "MetricItemV3", BUSY_METRIC_ROWS],
      ["logs", "LogItemV3", BUSY_LOG_ROWS],
    ])(
      "a busy project's week of %s: every day found, reading a small part of what grouping the week by its days read",
      async (_product: string, table: string, rows: number) => {
        const service: typeof MetricService | typeof LogService =
          table === "MetricItemV3" ? MetricService : LogService;

        const days: Array<string> = await service.getDaysWithRows({
          projectId: PROJECT_BUSY,
          timestampColumnName: "time",
          days: WINDOW_DAYS,
          ...(table === "MetricItemV3"
            ? { excludeNames: [...TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES] }
            : {}),
          ...billed,
        });

        expect(days).toEqual(WINDOW_DAY_KEYS);

        const probesRead: Read = await lastRead();

        // The read it replaced (#13448): every row of the week, by its day.
        await run(
          `SELECT toString(toDate(time, 'UTC')) AS day FROM ${defaultDatabase}.${table} WHERE projectId = '${PROJECT_BUSY.toString()}' AND time >= '2026-10-16 00:00:00' AND time <= '2026-10-22 23:59:59.999' GROUP BY day ORDER BY day`,
        );

        const groupedRead: Read = await lastRead();

        // Every one of them, and the neighbours' rows in the granules shared.
        expect(groupedRead.rows).toBeGreaterThanOrEqual(rows);

        /*
         * Each day's read stops at its first row: what it costs is the blocks
         * ClickHouse's threads had started on, however many rows the day
         * holds.
         */
        expect(probesRead.parts).toBe(WINDOW_DAYS.length);
        expect(probesRead.rows).toBeLessThan(groupedRead.rows / 4);
      },
    );

    test("answers only the days asked about, never a day between them", async () => {
      const days: Array<string> = await MetricService.getDaysWithRows({
        projectId: PROJECT_BUSY,
        timestampColumnName: "time",
        days: [utcDay("2026-10-22"), utcDay("2026-10-16")],
        ...billed,
      });

      expect(days).toEqual(["2026-10-16", "2026-10-22"]);

      // The two days' parts, and none of the five between them.
      expect((await lastRead()).parts).toBe(2);
    });

    test("a day is read from its UTC midnight to its last millisecond, as the usage scan reads it", async () => {
      expect(
        await LogService.getDaysWithRows({
          projectId: PROJECT_EDGES,
          timestampColumnName: "time",
          days: WINDOW_DAYS.slice(0, 4),
          ...billed,
        }),
      ).toEqual(["2026-10-17", "2026-10-18"]);

      // One day asked: a statement of one read.
      expect(
        await LogService.getDaysWithRows({
          projectId: PROJECT_EDGES,
          timestampColumnName: "time",
          days: [utcDay("2026-10-18")],
        }),
      ).toEqual(["2026-10-18"]);
      expect(
        await LogService.getDaysWithRows({
          projectId: PROJECT_EDGES,
          timestampColumnName: "time",
          days: [utcDay("2026-10-19")],
        }),
      ).toEqual([]);
    });

    test("a project of only a monitor's readings has no day to scan, and asking reads a small part of them", async () => {
      expect(
        await MetricService.getDaysWithRows({
          projectId: PROJECT_MONITORS,
          timestampColumnName: "time",
          days: WINDOW_DAYS,
          excludeNames: [...TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES],
          ...billed,
        }),
      ).toEqual([]);

      /*
       * Finding no row means reading every granule the type's set skip index
       * cannot pass over, which `ifNull(primaryEntityType, '') NOT IN (...)`
       * lets it do for the granules of left-out types only: a day's are the
       * ones the project shares with its neighbours in the sort, at either
       * end of its rows, one index entry each. Written
       * `primaryEntityType IS NULL OR ... NOT IN (...)`, the index is not
       * used, and every one of the project's rows is read.
       */
      const readRows: number = (await lastRead()).rows;

      expect(readRows).toBeLessThanOrEqual(
        WINDOW_DAYS.length * 2 * TYPE_INDEX_GRANULARITY * GRANULE_ROWS,
      );
      expect(readRows).toBeLessThan(MONITOR_ROWS / 4);

      // Every day has rows, all the same, when nothing is left out.
      expect(
        await MetricService.getDaysWithRows({
          projectId: PROJECT_MONITORS,
          timestampColumnName: "time",
          days: WINDOW_DAYS,
        }),
      ).toEqual(WINDOW_DAY_KEYS);
    });

    test("a row of no resource type is billed, as the usage scan bills it", async () => {
      expect(
        await MetricService.getDaysWithRows({
          projectId: PROJECT_LEGACY,
          timestampColumnName: "time",
          days: WINDOW_DAYS,
          ...billed,
        }),
      ).toEqual(["2026-10-17", "2026-10-18"]);
    });

    test("of a monitor's readings every day, only the day a service wrote on is found", async () => {
      expect(
        await MetricService.getDaysWithRows({
          projectId: PROJECT_MIXED,
          timestampColumnName: "time",
          days: WINDOW_DAYS,
          ...billed,
        }),
      ).toEqual(["2026-10-20"]);
    });

    test("a day of only a metric series never billed is not found while it is left out", async () => {
      expect(
        await MetricService.getDaysWithRows({
          projectId: PROJECT_NAMES,
          timestampColumnName: "time",
          days: WINDOW_DAYS,
          excludeNames: [...TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES],
          ...billed,
        }),
      ).toEqual(["2026-10-18"]);
      expect(
        await MetricService.getDaysWithRows({
          projectId: PROJECT_NAMES,
          timestampColumnName: "time",
          days: WINDOW_DAYS,
          ...billed,
        }),
      ).toEqual(["2026-10-17", "2026-10-18"]);
    });

    test("an exception's day is found by the product that bills it", async () => {
      expect(
        await ExceptionInstanceService.getDaysWithRows({
          projectId: PROJECT_EXCEPTIONS,
          timestampColumnName: "time",
          days: WINDOW_DAYS,
          attributeFilter: getBilledExceptionsFilter(ProductType.Traces),
          ...billed,
        }),
      ).toEqual(["2026-10-18", "2026-10-19"]);
      expect(
        await ExceptionInstanceService.getDaysWithRows({
          projectId: PROJECT_EXCEPTIONS,
          timestampColumnName: "time",
          days: WINDOW_DAYS,
          attributeFilter: getBilledExceptionsFilter(ProductType.Logs),
          ...billed,
        }),
      ).toEqual(["2026-10-17"]);
    });

    test("many days are asked in statements ClickHouse takes, with every filter in each read", async () => {
      const days: Array<Date> = [];

      for (let index: number = 0; index < 120; index++) {
        days.push(new Date(Date.UTC(2026, 0, 1 + index)));
      }

      const statementsBefore: number = queryIds.length;

      expect(
        await ExceptionInstanceService.getDaysWithRows({
          projectId: PROJECT_SPARSE,
          timestampColumnName: "time",
          days: days,
          attributeFilter: getBilledExceptionsFilter(ProductType.Traces),
          ...billed,
        }),
      ).toEqual(["2026-01-01", "2026-02-20", "2026-04-30"]);
      expect(queryIds.length - statementsBefore).toBe(3);
    });

    test("a project with no rows has no day, and costs next to nothing", async () => {
      expect(
        await MetricService.getDaysWithRows({
          projectId: PROJECT_EMPTY,
          timestampColumnName: "time",
          days: WINDOW_DAYS,
          excludeNames: [...TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES],
          ...billed,
        }),
      ).toEqual([]);
      expect((await lastRead()).rows).toBeLessThan(
        WINDOW_DAYS.length * GRANULE_ROWS,
      );
    });
  },
);
