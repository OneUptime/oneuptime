import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import MonitorType from "Common/Types/Monitor/MonitorType";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import { CheckOn, FilterType } from "Common/Types/Monitor/CriteriaFilter";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "Common/Types/Monitor/MonitorStepExceptionMonitor";
import ExceptionMonitorResponse from "Common/Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import TelemetryCheckWindow from "Common/Types/Monitor/TelemetryCheckWindow";
import PositiveNumber from "Common/Types/PositiveNumber";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import Redis from "Common/Server/Infrastructure/Redis";
import { WindowCount } from "Common/Server/Services/AnalyticsDatabaseService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsQuery from "Common/Server/Types/AnalyticsDatabase/Query";
import ExceptionIncreaseBaseline, {
  EXCEPTION_INCREASE_CACHE_NAMESPACE,
  ExceptionIncreaseDay,
} from "Common/Server/Utils/Monitor/ExceptionIncreaseBaseline";
import ExceptionMonitorExclusion, {
  ExcludedExceptions,
} from "Common/Server/Utils/Monitor/ExceptionMonitorExclusion";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * Exception Increase's day before the window, kept in ten-minute buckets
 * (#12242), against a real ClickHouse server.
 *
 * The unit suite plays ClickHouse with a model of what each read sees. What
 * it cannot show is that the real reads agree with one another: that the
 * buckets and stretches counted per fingerprint, a resolved exception left
 * out of their sum (#12264), and the one read of the day the monitor
 * always made, leaving it out in the read, pick the same rows - filters,
 * left-out exceptions, repeats, the retention filter, rows on the very
 * edge of a bucket or a millisecond before it - and that the earliest
 * retentionDate a bucket reports is the one its rows hold. So this suite
 * runs monitorException, the function the telemetry monitor worker calls,
 * with the cache and without it, over rows in a table built from the real
 * ExceptionInstance model, and compares every count.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/Jobs/TelemetryMonitor/MonitorExceptionIncreaseBaselineClickhouse.test.ts
 *
 * The App Test workflow provides the server; the guard at the bottom fails
 * the run there if it ever goes missing.
 * ------------------------------------------------------------------
 */

// Keep the heavy worker module from touching Redis at import time.
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn() },
    QueueName: { Telemetry: "Telemetry" },
  };
});

/*
 * The worker transitively loads the native `isolated-vm` addon through the
 * criteria evaluator. Nothing here evaluates JavaScript expressions.
 */
jest.mock("Common/Server/Utils/VM/VMRunner", () => {
  return { __esModule: true, default: {} };
});

// The cache: each test says what it keeps (see keepInMemory).
jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: { getJSONObject: jest.fn(), setJSON: jest.fn() },
  };
});

// Postgres says which exceptions are resolved; this suite is about ClickHouse.
jest.mock("Common/Server/Services/TelemetryExceptionService", () => {
  return {
    __esModule: true,
    default: {
      getResolvedOrArchivedFingerprints: jest.fn(),
      countBy: jest.fn(),
    },
  };
});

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

import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import TelemetryExceptionService from "Common/Server/Services/TelemetryExceptionService";
import { monitorException } from "../../../../FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(180000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `exception_increase_test_${process.pid}_${Date.now()}`;

const resolvedFingerprints: jest.Mock =
  TelemetryExceptionService.getResolvedOrArchivedFingerprints as unknown as jest.Mock;

const projectId: ObjectID = new ObjectID("7800000000000000000000d1");
const otherProjectId: ObjectID = new ObjectID("7800000000000000000000d2");
const checkoutServiceId: ObjectID = new ObjectID("7800000000000000000000e1");
const searchServiceId: ObjectID = new ObjectID("7800000000000000000000e2");

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
const BUCKET: number = 10 * MINUTE;

/*
 * The checks run from 40 minutes ago, on the start of a bucket, to the
 * minutes after it; the rows cover the two days before.
 */
const anchor: number = (Math.floor(Date.now() / BUCKET) - 4) * BUCKET;

interface Occurrences {
  // The first one's time; the others follow every `everyMs`.
  at: number;
  count: number;
  everyMs?: number;
  projectId?: ObjectID;
  serviceId?: ObjectID;
  environment?: string;
  fingerprint?: string;
  exceptionType?: string;
  message?: string;
  entityKeys?: Array<string>;
  duplicateOf?: string;
  retentionDate?: Date;
}

const keptLong: Date = new Date(Date.now() + 30 * DAY);

function occurrenceRows(fixture: Occurrences): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let index: number = 0; index < fixture.count; index++) {
    const time: Date = new Date(fixture.at + index * (fixture.everyMs || 0));

    rows.push({
      _id: ObjectID.generateTimeOrdered().toString(),
      createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
      projectId: (fixture.projectId || projectId).toString(),
      primaryEntityId: (fixture.serviceId || checkoutServiceId).toString(),
      primaryEntityType: "Service",
      time: OneUptimeDate.toClickhouseDateTime64(time),
      timeUnixNano: String(time.getTime() * 1000000),
      exceptionType: fixture.exceptionType || "TypeError",
      stackTrace: "",
      message: fixture.message || "cart is undefined",
      spanStatusCode: 2,
      escaped: false,
      traceId: "",
      spanId: "",
      fingerprint: fixture.fingerprint || "cart",
      spanName: "",
      release: "",
      parsedFrames: "",
      attributes: {},
      attributeKeys: [],
      entityKeys: fixture.entityKeys || ["host:checkout"],
      environment: fixture.environment || "production",
      duplicateOf: fixture.duplicateOf || "",
      retentionDate: OneUptimeDate.toClickhouseDateTime(
        fixture.retentionDate || keptLong,
      ),
    });
  }

  return rows;
}

/*
 * Two days of what the monitors below count, every 13.37 seconds, and what
 * they must not: other services, environments, messages, entities and
 * projects, the exceptions resolved, repeats of a crash, and rows past
 * their retention. On the edges a bucket has: its first millisecond, its
 * last, and a whole burst in the ten minutes before a window.
 */
const fixtures: Array<Occurrences> = [
  { at: anchor - 2 * DAY + 4321, count: 2 * 6462, everyMs: 13370 },
  {
    at: anchor - 2 * DAY + 999,
    count: 600,
    everyMs: 5 * MINUTE + 7 * SECOND,
    serviceId: searchServiceId,
  },
  {
    at: anchor - 2 * DAY + 77,
    count: 400,
    everyMs: 7 * MINUTE + 3 * SECOND,
    environment: "staging",
  },
  {
    at: anchor - 2 * DAY + 5,
    count: 300,
    everyMs: 9 * MINUTE,
    message: "upstream timed out",
    exceptionType: "TimeoutError",
  },
  {
    at: anchor - 2 * DAY + 3,
    count: 300,
    everyMs: 9 * MINUTE + 1,
    entityKeys: ["host:other"],
  },
  {
    at: anchor - 2 * DAY + 11,
    count: 500,
    everyMs: 5 * MINUTE + 1,
    fingerprint: "resolved-1",
  },
  {
    at: anchor - 2 * DAY + 13,
    count: 500,
    everyMs: 5 * MINUTE + 3,
    projectId: otherProjectId,
  },
  {
    at: anchor - 2 * DAY + 17,
    count: 400,
    everyMs: 7 * MINUTE,
    duplicateOf: "first-report",
  },
  // Past their retention: no read sees them.
  {
    at: anchor - 20 * HOUR,
    count: 200,
    everyMs: 3 * SECOND,
    retentionDate: new Date(Date.now() - HOUR),
  },
  // On a bucket's first millisecond, and on its last.
  { at: anchor - 6 * HOUR, count: 40, everyMs: BUCKET },
  { at: anchor - 6 * HOUR - 1, count: 40, everyMs: BUCKET },
  // A burst in the ten minutes before the windows below.
  { at: anchor - 9 * MINUTE, count: 300, everyMs: 1700 },
];

function stepWith(config: Partial<MonitorStepExceptionMonitor>): MonitorStep {
  const step: MonitorStep = MonitorStep.getDefaultMonitorStep({
    monitorType: MonitorType.Exceptions,
    monitorName: "Checkout",
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
  });
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data = {
    ...instance.data!,
    filters: [
      {
        checkOn: CheckOn.ExceptionCountIncreasePercent,
        filterType: FilterType.GreaterThan,
        value: 100,
      },
    ],
  };
  const criteria: MonitorCriteria = new MonitorCriteria();
  criteria.data = { monitorCriteriaInstanceArray: [instance] };
  step.setMonitorCriteria(criteria);
  step.setExceptionMonitor({
    ...MonitorStepExceptionMonitorUtil.getDefault(),
    telemetryServiceIds: [checkoutServiceId],
    lastXSecondsOfExceptions: 60,
    ...config,
  });
  return step;
}

const monitors: Array<{
  name: string;
  config: Partial<MonitorStepExceptionMonitor>;
}> = [
  { name: "a service", config: {} },
  {
    name: "a service, narrowed",
    config: {
      environments: ["production"],
      exceptionTypes: ["TypeError"],
      message: "cart",
      entityKeys: ["host:checkout"],
      lastXSecondsOfExceptions: 300,
    },
  },
  {
    name: "two services, fifteen minutes",
    config: {
      telemetryServiceIds: [checkoutServiceId, searchServiceId],
      lastXSecondsOfExceptions: 900,
    },
  },
];

/*
 * The count query monitorException reads, for a direct look at the day: the
 * monitor's filters. The resolved exception it leaves out is left out as
 * each read is added up, never sent (#12264).
 */
function countQueryOf(
  config: Partial<MonitorStepExceptionMonitor>,
  evaluateUntil: Date,
): AnalyticsQuery<ExceptionInstance> {
  const query: AnalyticsQuery<ExceptionInstance> =
    MonitorStepExceptionMonitorUtil.toAnalyticsQuery(
      { ...stepWith(config).data!.exceptionMonitor! },
      evaluateUntil,
    );

  query.projectId = projectId;

  return query;
}

const excluded: ExcludedExceptions = ExceptionMonitorExclusion.of([
  "resolved-1",
]);

// The stretch's rows the monitor counts, read the way it always read them.
async function countLeavingOut(
  query: AnalyticsQuery<ExceptionInstance>,
  from: Date,
  to: Date,
): Promise<number> {
  const count: PositiveNumber = await ExceptionInstanceService.countBy({
    query: {
      ...query,
      fingerprint: new IncludesNone(excluded.values()),
      time: TelemetryCheckWindow.from(from, to),
    },
    props: { isRoot: true },
  });

  return count.toNumber();
}

// What the one read of the day the monitor always made counts.
async function wholeDay(
  query: AnalyticsQuery<ExceptionInstance>,
  windowStart: Date,
): Promise<number> {
  const day: ExceptionIncreaseDay =
    ExceptionIncreaseBaseline.getDay(windowStart);

  return await countLeavingOut(query, day.start, day.end);
}

// What GlobalCache keeps: the JSON it writes, until it expires.
let cache: Map<string, { value: string; expiresAtMs: number }>;

function keepInMemory(): void {
  cache = new Map<string, { value: string; expiresAtMs: number }>();

  (GlobalCache.getJSONObject as jest.Mock).mockImplementation((async (
    namespace: string,
    key: string,
  ): Promise<JSONObject | null> => {
    const entry: { value: string; expiresAtMs: number } | undefined = cache.get(
      `${namespace}:${key}`,
    );

    if (!entry || entry.expiresAtMs <= Date.now()) {
      return null;
    }

    return JSONFunctions.deserialize(
      JSONFunctions.parse(entry.value) as JSONObject,
    );
  }) as never);

  (GlobalCache.setJSON as jest.Mock).mockImplementation((async (
    namespace: string,
    key: string,
    value: JSONObject,
    options: { expiresInSeconds: number },
  ): Promise<void> => {
    cache.set(`${namespace}:${key}`, {
      value: JSON.stringify(JSONFunctions.serialize(value)),
      expiresAtMs: Date.now() + options.expiresInSeconds * 1000,
    });
  }) as never);
}

async function check(
  config: Partial<MonitorStepExceptionMonitor>,
  evaluateUntil: Date,
): Promise<ExceptionMonitorResponse> {
  return monitorException({
    monitorStep: stepWith(config),
    monitorId: ObjectID.generate(),
    projectId: projectId,
    evaluateUntil: evaluateUntil,
  });
}

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
}

integration(
  "Exception Increase's day before the window, kept in buckets, against ClickHouse",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    let original: ServiceConnection | undefined;
    let redisConnected: boolean = true;

    async function insert(rows: Array<JSONObject>): Promise<void> {
      await ExceptionInstanceService.insertJsonRows(rows, {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });
    }

    beforeAll(async (): Promise<void> => {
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
        database: database,
        request_timeout: 60000,
      };

      clickhouse = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);

      const model: AnalyticsBaseModel = new ExceptionInstance();
      const generator: StatementGenerator<AnalyticsBaseModel> =
        new StatementGenerator<AnalyticsBaseModel>({
          modelType: ExceptionInstance as unknown as {
            new (): AnalyticsBaseModel;
          },
          database: clickhouse,
        });
      const columns: Statement = generator.toColumnsCreateStatement(
        model.tableColumns,
      );

      // Small granules, so what a read skips shows in the rows it reads.
      await client.command({
        query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")}) SETTINGS index_granularity = 32`,
        query_params: columns.query_params,
      });

      original = {
        database: ExceptionInstanceService.database,
        databaseClient: ExceptionInstanceService.databaseClient,
        ingestDatabase: ExceptionInstanceService.ingestDatabase,
        ingestDatabaseClient: ExceptionInstanceService.ingestDatabaseClient,
      };

      ExceptionInstanceService.database = clickhouse;
      ExceptionInstanceService.databaseClient = client;
      ExceptionInstanceService.ingestDatabase = clickhouse;
      ExceptionInstanceService.ingestDatabaseClient = client;

      await insert(fixtures.flatMap(occurrenceRows));

      jest.spyOn(Redis, "isConnected").mockImplementation(() => {
        return redisConnected;
      });
    });

    afterAll(async (): Promise<void> => {
      jest.restoreAllMocks();

      if (original) {
        Object.assign(ExceptionInstanceService, original);
      }

      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      }

      if (clickhouse) {
        await clickhouse.disconnect();
      }
    });

    beforeEach(() => {
      redisConnected = true;
      keepInMemory();
      resolvedFingerprints.mockResolvedValue(["resolved-1"] as never);
    });

    test("each bucket the day is kept in holds the rows a count of its stretch holds, and the earliest retentionDate among them", async () => {
      const query: AnalyticsQuery<ExceptionInstance> = countQueryOf(
        {},
        new Date(anchor),
      );
      const from: number = anchor - 7 * HOUR;
      const to: number = anchor - 5 * HOUR;

      // Read per bucket and fingerprint, the resolved one left out of the sum.
      const windows: Array<WindowCount> =
        await ExceptionMonitorExclusion.countKeptPerWindow({
          countQuery: {
            ...query,
            time: TelemetryCheckWindow.from(new Date(from), new Date(to)),
          },
          excluded,
          windowInSeconds: 600,
          windowsStartAt: new Date(from),
          withVisibleUntil: true,
        });

      expect(windows).toHaveLength(12);

      for (const window of windows) {
        expect(window.count).toBe(
          await countLeavingOut(
            query,
            window.time,
            new Date(window.time.getTime() + BUCKET),
          ),
        );
        // Every row here is kept 30 days; to the second, as the column holds it.
        expect(window.visibleUntil!.getTime()).toBe(
          Math.floor(keptLong.getTime() / 1000) * 1000,
        );
      }

      // The same windows as one count per window that leaves it out itself.
      const leavingOut: Array<WindowCount> =
        await ExceptionInstanceService.countPerWindow({
          query: {
            ...query,
            fingerprint: new IncludesNone(excluded.values()),
            time: TelemetryCheckWindow.from(new Date(from), new Date(to)),
          },
          timeColumnName: "time",
          windowInSeconds: 600,
          windowsStartAt: new Date(from),
          withVisibleUntil: true,
          props: { isRoot: true },
        });

      expect(windows).toEqual(leavingOut);

      // Without asking, as every other caller reads it.
      const plain: Array<WindowCount> =
        await ExceptionMonitorExclusion.countKeptPerWindow({
          countQuery: {
            ...query,
            time: TelemetryCheckWindow.from(new Date(from), new Date(to)),
          },
          excluded,
          windowInSeconds: 600,
          windowsStartAt: new Date(from),
        });

      expect(plain).toEqual(
        windows.map((window: WindowCount) => {
          return { time: window.time, count: window.count };
        }),
      );
    });

    test("minute after minute, every monitor's usual count is the one a read of the whole day makes", async () => {
      // A check's bucket reads: per bucket and fingerprint (#12264).
      const bucketReads: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ExceptionInstanceService,
        "countPerWindowAndValue",
      );

      for (let minute: number = 0; minute <= 25; minute++) {
        const evaluateUntil: Date = new Date(anchor + minute * MINUTE + 17250);

        for (const monitor of monitors) {
          redisConnected = true;
          const cached: ExceptionMonitorResponse = await check(
            monitor.config,
            evaluateUntil,
          );

          redisConnected = false;
          const plain: ExceptionMonitorResponse = await check(
            monitor.config,
            evaluateUntil,
          );

          expect({
            monitor: monitor.name,
            minute,
            baseline: cached.exceptionCountBaseline,
            increase: cached.exceptionCountIncreasePercent,
          }).toEqual({
            monitor: monitor.name,
            minute,
            baseline: plain.exceptionCountBaseline,
            increase: plain.exceptionCountIncreasePercent,
          });

          // And the day itself, before it is spread over windows.
          const windowStart: Date = new Date(
            evaluateUntil.getTime() -
              (monitor.config.lastXSecondsOfExceptions || 60) * 1000,
          );
          const query: AnalyticsQuery<ExceptionInstance> = countQueryOf(
            monitor.config,
            evaluateUntil,
          );

          redisConnected = true;
          expect(
            await ExceptionIncreaseBaseline.countDayBefore({
              projectId,
              countQuery: query,
              excluded,
              windowStart,
            }),
          ).toBe(await wholeDay(query, windowStart));
        }
      }

      /*
       * Each monitor's day read whole once, and then a bucket as it settled:
       * every ten minutes, not every check.
       */
      const wholeDays: number = bucketReads.mock.calls.filter(
        (call: Array<unknown>): boolean => {
          const time: { startValue: Date; endValue: Date } = (
            call[0] as { query: { time: { startValue: Date; endValue: Date } } }
          ).query.time;

          return (
            new Date(time.endValue).getTime() -
              new Date(time.startValue).getTime() >
            HOUR
          );
        },
      ).length;

      expect(wholeDays).toBe(monitors.length);
      expect(bucketReads.mock.calls.length).toBeLessThanOrEqual(
        monitors.length * 6,
      );

      bucketReads.mockRestore();
    });

    test("a check whose buckets are kept reads a few per cent of the rows a read of the day does", async () => {
      const query: AnalyticsQuery<ExceptionInstance> = countQueryOf(
        {},
        new Date(anchor),
      );
      const windowStarts: Array<Date> = [];

      for (let minute: number = 0; minute < 20; minute++) {
        windowStarts.push(new Date(anchor + minute * MINUTE + 4250));
      }

      // Kept first, so what follows is what a check reads.
      await ExceptionIncreaseBaseline.countDayBefore({
        projectId,
        countQuery: query,
        excluded,
        windowStart: windowStarts[0]!,
      });

      async function rowsRead(run: () => Promise<void>): Promise<number> {
        await client.command({ query: "SYSTEM FLUSH LOGS" });
        const since: string = (
          (await (
            await client.query({ query: "SELECT now64(6) AS at" })
          ).json()) as { data: Array<{ at: string }> }
        ).data[0]!.at;

        await run();
        await client.command({ query: "SYSTEM FLUSH LOGS" });

        const result: { data: Array<{ rows: string | number }> } = (await (
          await client.query({
            query: `SELECT sum(read_rows) AS rows FROM system.query_log WHERE type = 'QueryFinish' AND event_time_microseconds >= {since:DateTime64(6)} AND has(databases, {db:String}) AND query_kind = 'Select'`,
            query_params: { since, db: database },
          })
        ).json()) as { data: Array<{ rows: string | number }> };

        return Number(result.data[0]!.rows);
      }

      const cachedRows: number = await rowsRead(async () => {
        for (const windowStart of windowStarts) {
          await ExceptionIncreaseBaseline.countDayBefore({
            projectId,
            countQuery: query,
            excluded,
            windowStart,
          });
        }
      });

      const wholeDayRows: number = await rowsRead(async () => {
        for (const windowStart of windowStarts) {
          await wholeDay(query, windowStart);
        }
      });

      expect(wholeDayRows).toBeGreaterThan(0);
      expect(cachedRows / wholeDayRows).toBeLessThan(0.05);
    });

    test("a bucket holding a row whose retention ends is read live, and the row leaves both counts together", async () => {
      const query: AnalyticsQuery<ExceptionInstance> = countQueryOf(
        {},
        new Date(anchor),
      );
      const windowStart: Date = new Date(anchor + 2 * MINUTE);

      await insert(
        occurrenceRows({
          at: anchor - 11 * HOUR + 1234,
          count: 25,
          everyMs: 2 * SECOND,
          retentionDate: new Date(Date.now() + 3 * SECOND),
        }),
      );

      const before: number = await wholeDay(query, windowStart);

      expect(
        await ExceptionIncreaseBaseline.countDayBefore({
          projectId,
          countQuery: query,
          excluded,
          windowStart,
        }),
      ).toBe(before);

      // Past its retention, to the second the column holds.
      await new Promise((resolve: (value: unknown) => void) => {
        setTimeout(resolve, 4500);
      });

      const after: number = await wholeDay(query, windowStart);
      const bucketReads: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ExceptionInstanceService,
        "countPerWindowAndValue",
      );

      expect(after).toBe(before - 25);
      expect(
        await ExceptionIncreaseBaseline.countDayBefore({
          projectId,
          countQuery: query,
          excluded,
          windowStart,
        }),
      ).toBe(after);

      // The bucket it was in was read again, and nothing else.
      expect(bucketReads.mock.calls).toHaveLength(1);
      const time: { startValue: Date; endValue: Date } = (
        bucketReads.mock.calls[0]![0] as {
          query: { time: { startValue: Date; endValue: Date } };
        }
      ).query.time;

      expect(new Date(time.startValue).getTime()).toBe(anchor - 11 * HOUR);
      expect(new Date(time.endValue).getTime()).toBe(
        anchor - 11 * HOUR + BUCKET,
      );

      bucketReads.mockRestore();
    });

    test("a row that arrives late into a kept bucket counts once the day is read again, within the hour", async () => {
      const query: AnalyticsQuery<ExceptionInstance> = countQueryOf(
        { message: "late" },
        new Date(anchor),
      );
      const windowStart: Date = new Date(anchor + 3 * MINUTE);

      await insert(
        occurrenceRows({
          at: anchor - 4 * HOUR,
          count: 3,
          everyMs: MINUTE,
          message: "late crash",
        }),
      );

      const kept: number = await ExceptionIncreaseBaseline.countDayBefore({
        projectId,
        countQuery: query,
        excluded,
        windowStart,
      });

      expect(kept).toBe(await wholeDay(query, windowStart));

      await insert(
        occurrenceRows({
          at: anchor - 4 * HOUR + 30 * SECOND,
          count: 2,
          everyMs: MINUTE,
          message: "late crash",
        }),
      );

      expect(await wholeDay(query, windowStart)).toBe(kept + 2);
      // Missed until the day is read again...
      expect(
        await ExceptionIncreaseBaseline.countDayBefore({
          projectId,
          countQuery: query,
          excluded,
          windowStart,
        }),
      ).toBe(kept);
      // ...an hour after it was first read.
      expect(
        await ExceptionIncreaseBaseline.countDayBefore({
          projectId,
          countQuery: query,
          excluded,
          windowStart,
          now: new Date(Date.now() + HOUR),
        }),
      ).toBe(kept + 2);
    });

    test("the counts are kept under the cache's own namespace", async () => {
      await check({}, new Date(anchor + 17250));

      expect(
        Array.from(cache.keys()).every((key: string): boolean => {
          return key.startsWith(`${EXCEPTION_INCREASE_CACHE_NAMESPACE}:`);
        }),
      ).toBe(true);
      expect(cache.size).toBe(1);
    });
  },
);

describe("Exception Increase ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
