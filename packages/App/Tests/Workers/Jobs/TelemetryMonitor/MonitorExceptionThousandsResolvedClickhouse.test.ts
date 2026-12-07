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
import TelemetryRulePreviewUtil, {
  TelemetryRulePreviewAnswer,
  TelemetryRulePreviewRange,
} from "Common/Types/Monitor/TelemetryRulePreview";
import TelemetryCheckWindow from "Common/Types/Monitor/TelemetryCheckWindow";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Includes from "Common/Types/BaseDatabase/Includes";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import PositiveNumber from "Common/Types/PositiveNumber";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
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
  ExceptionIncreaseDay,
} from "Common/Server/Utils/Monitor/ExceptionIncreaseBaseline";
import ExceptionMonitorExclusion, {
  ExcludedExceptions,
  WINDOW_FINGERPRINT_LIST_LIMIT,
} from "Common/Server/Utils/Monitor/ExceptionMonitorExclusion";
import { TelemetryReadScope } from "Common/Server/Utils/Telemetry/TelemetryReadScope";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import crypto from "crypto";

/*
 * ------------------------------------------------------------------
 * #12264: an Exceptions monitor of a project with thousands of resolved
 * exceptions, against a real ClickHouse server.
 *
 * Exception groups are never deleted, so a project's resolved and archived
 * ones only grow. Every read of a check used to leave them out with a
 * `fingerprint NOT IN [...]` list of up to 5,000 hashes, sent as one query
 * parameter - and ClickHouse takes at most 128 KiB of one parameter
 * (http_max_field_value_size). Past ~1,790 hashes every check failed with
 * "Field value too long", its rule preview and its baselines with it. Now
 * the reads count per fingerprint and the resolved are left out of the sum,
 * so nothing they read names them.
 *
 * Here a project holds 6,000 resolved exceptions - 2,500 of them in the
 * check's window, more than one read may name - beside two open ones. The
 * check, the day before it, its windows over a range and the rule preview
 * each count exactly what a read of the open ones alone counts; the window's
 * new exceptions and distinct sessions are those of the open ones; the
 * monitor form's list of matching exceptions loads and lists the open ones
 * alone (#12661); and no statement any of them sends carries a resolved
 * fingerprint.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/Jobs/TelemetryMonitor/MonitorExceptionThousandsResolvedClickhouse.test.ts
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

// The day before's buckets: kept in memory (see beforeEach).
jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: { getJSONObject: jest.fn(), setJSON: jest.fn() },
  };
});

/*
 * Postgres says which exceptions are resolved, and counts the groups new
 * exceptions are counted among; this suite is about ClickHouse.
 */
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
import TelemetryRulePreviewService from "Common/Server/Services/TelemetryRulePreviewService";
import { monitorException } from "../../../../FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `exception_resolved_test_${process.pid}_${Date.now()}`;

const resolvedFingerprints: jest.Mock =
  TelemetryExceptionService.getResolvedOrArchivedFingerprints as unknown as jest.Mock;
const groupCount: jest.Mock =
  TelemetryExceptionService.countBy as unknown as jest.Mock;

const projectId: ObjectID = new ObjectID("12264000000000000000d001");
const serviceId: ObjectID = new ObjectID("12264000000000000000e001");

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
const BUCKET: number = 10 * MINUTE;
const WINDOW_SECONDS: number = 300;

// A fingerprint as ingest makes one: a sha256, in hex.
function sha(text: string): string {
  return crypto.createHash("sha256").update(text).digest("hex");
}

// The project's resolved exceptions: more than were ever sent with a read.
const RESOLVED: Array<string> = Array.from(
  { length: 6000 },
  (_: unknown, index: number): string => {
    return sha(`resolved-${index}`);
  },
);
// How many of them happen again in the check's window: more than one read names.
const RESOLVED_IN_WINDOW: number = 2500;

// The open ones: one all through the two days, one in the window only.
const OPEN_STEADY: string = sha("open-steady");
const OPEN_NEW: string = sha("open-new");
const OPEN: Array<string> = [OPEN_STEADY, OPEN_NEW];

// The checks end on a bucket's start, 40 minutes ago; the rows cover the two days before.
const anchor: number = (Math.floor(Date.now() / BUCKET) - 4) * BUCKET;
const windowStart: number = anchor - WINDOW_SECONDS * SECOND;

interface Row {
  fingerprint: string;
  at: number;
  host: string;
  sessionId: string;
}

const keptLong: Date = new Date(Date.now() + 30 * DAY);

function rows(): Array<Row> {
  const all: Array<Row> = [];

  // Every 61 seconds over the two days before, and into the window.
  for (
    let at: number = anchor - 2 * DAY + 777;
    at < anchor;
    at += 61 * SECOND
  ) {
    all.push({
      fingerprint: OPEN_STEADY,
      at,
      host: "host:checkout",
      sessionId: `steady-${Math.floor(at / HOUR) % 40}`,
    });
  }

  // Seven in the window, on another host.
  for (let index: number = 0; index < 7; index++) {
    all.push({
      fingerprint: OPEN_NEW,
      at: windowStart + 11 * SECOND + index * 37 * SECOND,
      host: "host:other",
      sessionId: `new-${index}`,
    });
  }

  // Resolved, and happening again in the window: one each.
  for (let index: number = 0; index < RESOLVED_IN_WINDOW; index++) {
    all.push({
      fingerprint: RESOLVED[index]!,
      at: windowStart + 1 + index * 100,
      host: "host:checkout",
      sessionId: `resolved-${index}`,
    });
  }

  // The others over the day before, one each.
  for (
    let index: number = RESOLVED_IN_WINDOW;
    index < RESOLVED.length;
    index++
  ) {
    all.push({
      fingerprint: RESOLVED[index]!,
      at: anchor - 25 * HOUR + index * 13 * SECOND,
      host: "host:checkout",
      sessionId: `resolved-${index}`,
    });
  }

  return all;
}

const fixture: Array<Row> = rows();

function toRow(row: Row): JSONObject {
  const time: Date = new Date(row.at);

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: projectId.toString(),
    primaryEntityId: serviceId.toString(),
    primaryEntityType: "Service",
    time: OneUptimeDate.toClickhouseDateTime64(time),
    timeUnixNano: String(row.at * 1000000),
    exceptionType: "TypeError",
    stackTrace: "",
    message: "cart is undefined",
    spanStatusCode: 2,
    escaped: false,
    traceId: "",
    spanId: "",
    sessionId: row.sessionId,
    fingerprint: row.fingerprint,
    spanName: "",
    release: "",
    parsedFrames: "",
    attributes: {},
    attributeKeys: [],
    entityKeys: [row.host],
    environment: "production",
    duplicateOf: "",
    retentionDate: OneUptimeDate.toClickhouseDateTime(keptLong),
  };
}

function configOf(
  overrides: Partial<MonitorStepExceptionMonitor> = {},
): MonitorStepExceptionMonitor {
  return {
    ...MonitorStepExceptionMonitorUtil.getDefault(),
    telemetryServiceIds: [serviceId],
    lastXSecondsOfExceptions: WINDOW_SECONDS,
    ...overrides,
  };
}

function stepWith(
  checkOns: Array<CheckOn>,
  overrides: Partial<MonitorStepExceptionMonitor> = {},
): MonitorStep {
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
    filters: checkOns.map((checkOn: CheckOn) => {
      return { checkOn, filterType: FilterType.GreaterThan, value: 0 };
    }),
  };
  const criteria: MonitorCriteria = new MonitorCriteria();
  criteria.data = { monitorCriteriaInstanceArray: [instance] };
  step.setMonitorCriteria(criteria);
  step.setExceptionMonitor(configOf(overrides));
  return step;
}

// The query a check counts with: the monitor's filters, nothing left out.
function countQueryOf(
  overrides: Partial<MonitorStepExceptionMonitor> = {},
): AnalyticsQuery<ExceptionInstance> {
  const query: AnalyticsQuery<ExceptionInstance> =
    MonitorStepExceptionMonitorUtil.toAnalyticsQuery(
      configOf(overrides),
      new Date(anchor),
    );

  query.projectId = projectId;

  return query;
}

// The same query keeping to the open exceptions: what a check must count.
function openOnly(
  query: AnalyticsQuery<ExceptionInstance>,
): AnalyticsQuery<ExceptionInstance> {
  return { ...query, fingerprint: new Includes(OPEN) };
}

const excluded: ExcludedExceptions = ExceptionMonitorExclusion.of(RESOLVED);

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
}

integration(
  "An Exceptions monitor of a project with thousands of resolved exceptions, against ClickHouse",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    let original: ServiceConnection | undefined;
    let redisConnected: boolean = true;
    // Every statement sent to ClickHouse, whichever way it was read.
    let sent: Array<Statement | string>;
    // The service's own reads, kept before they are watched.
    let executeQuery: (...args: Array<unknown>) => unknown;
    let readRows: (data: unknown) => unknown;

    beforeAll(async (): Promise<void> => {
      executeQuery = ExceptionInstanceService.executeQuery.bind(
        ExceptionInstanceService,
      ) as never;
      readRows = ExceptionInstanceService.readRowsAsTheyArrive.bind(
        ExceptionInstanceService,
      ) as never;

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
        request_timeout: 120000,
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

      await client.command({
        query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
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

      await ExceptionInstanceService.insertJsonRows(fixture.map(toRow), {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });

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
      resolvedFingerprints.mockReset().mockResolvedValue(RESOLVED as never);
      groupCount.mockReset().mockResolvedValue(new PositiveNumber(1) as never);

      // What GlobalCache keeps: the JSON it writes, until it expires.
      const cache: Map<string, { value: string; expiresAtMs: number }> =
        new Map();

      (GlobalCache.getJSONObject as jest.Mock).mockImplementation((async (
        namespace: string,
        key: string,
      ): Promise<JSONObject | null> => {
        const entry: { value: string; expiresAtMs: number } | undefined =
          cache.get(`${namespace}:${key}`);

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

      // Every read, whichever way it is sent, still run.
      sent = [];

      jest.spyOn(ExceptionInstanceService, "executeQuery").mockImplementation(((
        statement: Statement | string,
        ...rest: Array<unknown>
      ) => {
        sent.push(statement);
        return executeQuery(statement, ...rest);
      }) as never);
      jest
        .spyOn(ExceptionInstanceService, "readRowsAsTheyArrive")
        .mockImplementation(((data: { statement: Statement | string }) => {
          sent.push(data.statement);
          return readRows(data);
        }) as never);
    });

    // No statement names a resolved exception, nor carries a long list.
    function expectNothingResolvedSent(): void {
      expect(sent.length).toBeGreaterThan(0);

      for (const statement of sent) {
        const text: string =
          statement instanceof Statement
            ? `${statement.query} ${JSON.stringify(statement.query_params)}`
            : statement;

        expect(text.length).toBeLessThan(32 * 1024);

        for (let index: number = 0; index < RESOLVED.length; index += 499) {
          expect(text).not.toContain(RESOLVED[index]!);
        }
      }
    }

    async function count(
      query: AnalyticsQuery<ExceptionInstance>,
    ): Promise<number> {
      return (
        await ExceptionInstanceService.countBy({
          query,
          props: { isRoot: true },
        })
      ).toNumber();
    }

    test("the premise: a read naming all of them, as every check used to, is refused", async () => {
      await expect(
        ExceptionInstanceService.countBy({
          query: {
            ...countQueryOf(),
            fingerprint: new IncludesNone(RESOLVED.slice(0, 5000)),
          },
          props: { isRoot: true },
        }),
      ).rejects.toThrow(/too long/i);
    });

    test("the check counts the open exceptions alone, and sends none of the resolved", async () => {
      const response: ExceptionMonitorResponse = await monitorException({
        monitorStep: stepWith([
          CheckOn.ExceptionCount,
          CheckOn.ExceptionCountIncreasePercent,
        ]),
        monitorId: ObjectID.generate(),
        projectId,
        evaluateUntil: new Date(anchor),
      });

      const expected: number = fixture.filter((row: Row): boolean => {
        return (
          OPEN.includes(row.fingerprint) &&
          row.at >= windowStart &&
          row.at < anchor
        );
      }).length;

      expect(expected).toBeGreaterThan(7);
      expect(response.exceptionCount).toBe(expected);
      expect(response.exceptionCount).toBe(
        await count(openOnly(countQueryOf())),
      );

      // The day before: the open exceptions' occurrences alone, spread over windows.
      const day: ExceptionIncreaseDay = ExceptionIncreaseBaseline.getDay(
        new Date(windowStart),
      );
      const dayBefore: number = await count({
        ...openOnly(countQueryOf()),
        time: TelemetryCheckWindow.from(day.start, day.end),
      });

      expect(dayBefore).toBeGreaterThan(1000);
      // Spread over the day's windows, to two decimals.
      expect(response.exceptionCountBaseline).toBe(
        Math.round(((dayBefore * WINDOW_SECONDS) / DAY) * 1000 * 100) / 100,
      );

      expectNothingResolvedSent();
    });

    test("the day before counts what a read of the open ones counts, kept in buckets or read whole", async () => {
      const query: AnalyticsQuery<ExceptionInstance> = countQueryOf();

      for (const offsetMinutes of [0, 3, 11, 27]) {
        const start: Date = new Date(windowStart + offsetMinutes * MINUTE);
        const day: ExceptionIncreaseDay =
          ExceptionIncreaseBaseline.getDay(start);
        const expected: number = await count({
          ...openOnly(query),
          time: TelemetryCheckWindow.from(day.start, day.end),
        });

        for (const connected of [true, false]) {
          redisConnected = connected;

          expect({
            offsetMinutes,
            connected,
            count: await ExceptionIncreaseBaseline.countDayBefore({
              projectId,
              countQuery: query,
              excluded,
              windowStart: start,
            }),
          }).toEqual({ offsetMinutes, connected, count: expected });
        }
      }

      expectNothingResolvedSent();
    });

    test("each window of a range counts what a count per window of the open ones counts", async () => {
      const query: AnalyticsQuery<ExceptionInstance> = {
        ...countQueryOf(),
        time: new InBetween<Date>(new Date(anchor - 2 * DAY), new Date(anchor)),
      };

      for (const windowInSeconds of [300, 3600]) {
        const kept: Array<WindowCount> =
          await ExceptionMonitorExclusion.countKeptPerWindow({
            countQuery: query,
            excluded,
            windowInSeconds,
            withVisibleUntil: true,
          });
        const open: Array<WindowCount> =
          await ExceptionInstanceService.countPerWindow({
            query: openOnly(query),
            timeColumnName: "time",
            windowInSeconds,
            withVisibleUntil: true,
            props: { isRoot: true },
          });

        expect(kept.length).toBeGreaterThan(40);
        expect(kept).toEqual(open);
      }

      expectNothingResolvedSent();
    });

    test("the rule's preview counts the open ones alone", async () => {
      const now: Date = new Date(anchor);
      const scope: TelemetryReadScope = { readableIds: null, blockedIds: [] };
      const answer: TelemetryRulePreviewAnswer =
        await TelemetryRulePreviewService.previewExceptions({
          projectId,
          exceptionMonitor: configOf(),
          scope,
          now,
        });

      const range: TelemetryRulePreviewRange =
        TelemetryRulePreviewUtil.getRange({
          windowInSeconds: WINDOW_SECONDS,
          now,
        });
      const open: Array<WindowCount> =
        await ExceptionInstanceService.countPerWindow({
          query: {
            ...openOnly(countQueryOf()),
            time: new InBetween<Date>(range.startTime, range.endTime),
          },
          timeColumnName: "time",
          windowInSeconds: range.windowInSeconds,
          windowsStartAt: range.startTime,
          props: { isRoot: true },
        });

      expect(answer.buckets.length).toBeGreaterThan(100);
      expect(
        answer.buckets.map((bucket: { time: string; value: number }) => {
          return [new Date(bucket.time).getTime(), bucket.value];
        }),
      ).toEqual(
        open.map((window: WindowCount) => {
          return [window.time.getTime(), window.count];
        }),
      );

      expectNothingResolvedSent();
    });

    /*
     * #12661: the form's list sent the resolved ones' fingerprints in its
     * query itself, and past about 1,800 ClickHouse refused it. The server
     * leaves them out now, as the check does.
     */
    test("the form's list of matching exceptions loads, and lists the open ones alone", async () => {
      const scope: TelemetryReadScope = { readableIds: null, blockedIds: [] };
      const listed: Array<ExceptionInstance> =
        await TelemetryRulePreviewService.listExceptions({
          projectId,
          exceptionMonitor: configOf(),
          query: countQueryOf(),
          select: { fingerprint: true, time: true },
          sort: { time: SortOrder.Ascending },
          skip: 0,
          limit: 50,
          scope,
        });

      const open: number = fixture.filter((row: Row): boolean => {
        return (
          OPEN.includes(row.fingerprint) &&
          row.at >= windowStart &&
          row.at < anchor
        );
      }).length;

      // More resolved in the window than one read names, and older than the open ones.
      expect(RESOLVED_IN_WINDOW).toBeGreaterThan(WINDOW_FINGERPRINT_LIST_LIMIT);
      expect(open).toBeGreaterThan(7);
      expect(listed).toHaveLength(open);

      for (const row of listed) {
        expect(OPEN).toContain(row.fingerprint);
      }

      expectNothingResolvedSent();
    });

    test("with fewer resolved in the window than one read names, the form's list leaves them out by name", async () => {
      // A thousand of them resolved: the oldest of them the window holds.
      const fewer: Array<string> = RESOLVED.slice(0, 1000);

      resolvedFingerprints.mockReset().mockResolvedValue(fewer as never);

      const scope: TelemetryReadScope = { readableIds: null, blockedIds: [] };
      const listed: Array<ExceptionInstance> =
        await TelemetryRulePreviewService.listExceptions({
          projectId,
          exceptionMonitor: configOf(),
          query: countQueryOf(),
          select: { fingerprint: true, time: true },
          sort: { time: SortOrder.Ascending },
          skip: 0,
          limit: 50,
          scope,
        });

      // The oldest of what is left, the one after the thousand among them.
      expect(listed).toHaveLength(50);
      expect(
        listed.map((row: ExceptionInstance): string | undefined => {
          return row.fingerprint;
        }),
      ).toContain(RESOLVED[1000]);

      for (const row of listed) {
        expect(fewer).not.toContain(row.fingerprint);
      }

      /*
       * No parameter names more fingerprints than one read takes: the
       * 128 KiB ClickHouse takes is a parameter's. (The page's read sends
       * its list twice, in two parameters.)
       */
      for (const statement of sent) {
        const values: Array<string> =
          statement instanceof Statement
            ? Object.values(statement.query_params).map(
                (value: unknown): string => {
                  return JSON.stringify(value);
                },
              )
            : [statement];

        for (const value of values) {
          expect(
            (value.match(/[0-9a-f]{64}/g) || []).length,
          ).toBeLessThanOrEqual(WINDOW_FINGERPRINT_LIST_LIMIT);
        }
      }
    });

    test("an entity filter's new exceptions are counted among the open ones from those entities", async () => {
      await monitorException({
        monitorStep: stepWith([CheckOn.NewExceptionCount], {
          entityKeys: ["host:checkout"],
        }),
        monitorId: ObjectID.generate(),
        projectId,
        evaluateUntil: new Date(anchor),
      });

      expect(groupCount).toHaveBeenCalledTimes(1);
      expect(
        (
          (groupCount.mock.calls[0]![0] as { query: Record<string, unknown> })
            .query["fingerprint"] as Includes
        ).values,
      ).toEqual([OPEN_STEADY]);

      expectNothingResolvedSent();
    });

    test("the window's distinct sessions are the open ones', whichever way the window's query leaves the others out", async () => {
      const query: AnalyticsQuery<ExceptionInstance> = countQueryOf();
      const counts: Map<string, number> =
        await ExceptionInstanceService.countByFingerprint({
          query,
          props: { isRoot: true },
        });

      // More resolved in the window than one read names: the open ones are named.
      expect(
        ExceptionMonitorExclusion.excludedAmong(counts, excluded).length,
      ).toBeGreaterThan(WINDOW_FINGERPRINT_LIST_LIMIT);

      const sessionsOf: (
        windowQuery: AnalyticsQuery<ExceptionInstance>,
      ) => Promise<number> = async (
        windowQuery: AnalyticsQuery<ExceptionInstance>,
      ): Promise<number> => {
        return await ExceptionInstanceService.countDistinctNonEmpty({
          query: windowQuery,
          expression: "sessionId",
          props: { isRoot: true },
        });
      };

      const expected: number = await sessionsOf(openOnly(query));

      expect(expected).toBeGreaterThan(7);
      expect(
        await sessionsOf(
          ExceptionMonitorExclusion.withExcludedOf(query, counts, excluded),
        ),
      ).toBe(expected);

      expectNothingResolvedSent();

      // Fewer resolved in the window than that: they are left out by name.
      const fewer: ExcludedExceptions = ExceptionMonitorExclusion.of(
        RESOLVED.slice(0, 1000),
      );
      const fewerKept: AnalyticsQuery<ExceptionInstance> =
        ExceptionMonitorExclusion.withExcludedOf(query, counts, fewer);

      expect(fewerKept.fingerprint).toBeInstanceOf(IncludesNone);
      expect((fewerKept.fingerprint as IncludesNone).values).toHaveLength(1000);
      expect(await sessionsOf(fewerKept)).toBe(
        expected + (RESOLVED_IN_WINDOW - 1000),
      );
    });
  },
);

describe("Thousands of resolved exceptions ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
