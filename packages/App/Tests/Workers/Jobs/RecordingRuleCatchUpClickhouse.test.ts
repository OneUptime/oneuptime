import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Metric from "Common/Models/AnalyticsModels/Metric";
import Span from "Common/Models/AnalyticsModels/Span";
import MetricRecordingRule from "Common/Models/DatabaseModels/MetricRecordingRule";
import TraceRecordingRule from "Common/Models/DatabaseModels/TraceRecordingRule";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import TraceAggregationType from "Common/Types/Trace/TraceAggregationType";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * ------------------------------------------------------------------
 * Metric and trace recording rules against a real ClickHouse server
 * (#12159).
 *
 * A rule's source used to read the one minute that had just ended; it now
 * reads every minute since the rule's watermark in one statement, grouped
 * by minute. RecordingRuleCatchUp.test.ts drives the watermark against a
 * fake ClickHouse. What it cannot show is what ClickHouse makes of the
 * statement: that each point lands in its own minute - the last
 * millisecond of a minute included, the window's end left to the next
 * run - and what a minute with no data writes. So this suite loads five
 * minutes of metrics and spans, two of them empty, into tables built from
 * the real models, and runs one tick of each real job as it runs after
 * four skipped ticks:
 *
 *   - the tick writes the error rate of every minute since the watermark,
 *     and the next tick the minute after;
 *   - for every aggregation, with and without a group-by, the tick writes
 *     what the statement the jobs ran before wrote for each minute with
 *     data;
 *   - for a minute with no data, it writes 0 only for a sum or a count with
 *     no group-by. Any other aggregation of nothing has no value, so
 *     nothing is written, where the statement before wrote 0 (#12648);
 *   - an aggregation over NaN, which ClickHouse's JSON writes as null, has
 *     no value either.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/Jobs/RecordingRuleCatchUpClickhouse.test.ts
 *
 * The App Test workflow provides the server; the guard at the bottom fails
 * the run there if it ever goes missing.
 * ------------------------------------------------------------------
 */

type CronHandler = () => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock("../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, _options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
      },
    ),
  };
});

// Keep anything the services load from touching Redis at import time.
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn() },
    QueueName: { Worker: "Worker", Telemetry: "Telemetry" },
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

// The rules live in Postgres; the ClickHouse side is what this suite is about.
jest.mock("Common/Server/Services/MetricRecordingRuleService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/TraceRecordingRuleService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Telemetry/Telemetry", () => {
  return {
    __esModule: true,
    default: {
      indexMetricNameServiceNameMap: jest.fn(),
    },
  };
});

import MetricService from "Common/Server/Services/MetricService";
import SpanService from "Common/Server/Services/SpanService";
import MetricRecordingRuleService from "Common/Server/Services/MetricRecordingRuleService";
import TraceRecordingRuleService from "Common/Server/Services/TraceRecordingRuleService";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import type DatabaseService from "Common/Server/Services/DatabaseService";
import logger from "Common/Server/Utils/Logger";
import "../../../FeatureSet/Workers/Jobs/Metrics/ComputeRecordingRules";
import "../../../FeatureSet/Workers/Jobs/Traces/ComputeTraceRecordingRules";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(120000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `recording_rule_catch_up_test_${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;

// Five whole minutes, twenty minutes ago, so nothing is near "now".
const FIRST_MINUTE: Date = new Date(
  Math.floor(Date.now() / MINUTE) * MINUTE - 20 * MINUTE,
);
const WINDOW_MINUTES: number = 5;
const WINDOW_END: Date = new Date(
  FIRST_MINUTE.getTime() + WINDOW_MINUTES * MINUTE,
);

// A time `millisecondsIn` into the window's minute `index`.
function at(index: number, millisecondsIn: number = 0): Date {
  return new Date(FIRST_MINUTE.getTime() + index * MINUTE + millisecondsIn);
}

// 40 seconds into the minute after `end`: with the 30 second lag, `end` has elapsed.
function tickAfter(end: Date): Date {
  return new Date(end.getTime() + 40 * 1000);
}

const BEFORE_WINDOW: Date = new Date(FIRST_MINUTE.getTime() - 1);
const LAST_MILLISECOND: number = MINUTE - 1;

// Postgres ids, as service ids always are.
const projectId: ObjectID = new ObjectID(
  "99000000-0000-4000-8000-00000000000a",
);
const otherProjectId: ObjectID = new ObjectID(
  "99000000-0000-4000-8000-00000000000b",
);
const telemetryServiceId: ObjectID = new ObjectID(
  "99000000-0000-4000-8000-00000000000c",
);

const retentionDate: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
);

const LATENCY: string = "checkout.latency";
const ERRORS: string = "http.server.errors";
const REQUESTS: string = "http.server.requests";
const CHECKOUT_SPANS: string = "^POST /checkout";

// The window's minutes with no latency points and no checkout spans.
const EMPTY_MINUTES: Array<number> = [2, 4];

// An aggregation over no points or spans that is 0: a sum or a count (#12648).
const METRIC_ZERO_OVER_NOTHING: Array<AggregationType> = [
  AggregationType.Sum,
  AggregationType.Count,
];
const TRACE_ZERO_OVER_NOTHING: Array<TraceAggregationType> = [
  TraceAggregationType.Count,
  TraceAggregationType.ErrorCount,
];

interface MetricFixture {
  name: string;
  at: Date;
  value: number;
  service: string;
  projectId?: ObjectID;
}

const METRICS: Array<MetricFixture> = [
  // Minute 0: checkout 10, 20 and, in the minute's last millisecond, 30; search 100.
  { name: LATENCY, at: at(0, 5000), value: 10, service: "checkout" },
  { name: LATENCY, at: at(0, 25000), value: 20, service: "checkout" },
  {
    name: LATENCY,
    at: at(0, LAST_MILLISECOND),
    value: 30,
    service: "checkout",
  },
  { name: LATENCY, at: at(0, 30000), value: 100, service: "search" },
  // Minute 1: checkout 5, at the minute's first instant; search 50 and 70.
  { name: LATENCY, at: at(1), value: 5, service: "checkout" },
  { name: LATENCY, at: at(1, 10000), value: 50, service: "search" },
  { name: LATENCY, at: at(1, 50000), value: 70, service: "search" },
  // Minute 2: nothing. Minute 3: checkout 1, 2, 3 and 4. Minute 4: nothing.
  { name: LATENCY, at: at(3, 1000), value: 1, service: "checkout" },
  { name: LATENCY, at: at(3, 2000), value: 2, service: "checkout" },
  { name: LATENCY, at: at(3, 3000), value: 3, service: "checkout" },
  { name: LATENCY, at: at(3, 4000), value: 4, service: "checkout" },
  // Outside the window: the millisecond before it, and its end.
  { name: LATENCY, at: BEFORE_WINDOW, value: 999, service: "checkout" },
  { name: LATENCY, at: WINDOW_END, value: 888, service: "checkout" },
  // Another project's, and another metric's: never read.
  {
    name: LATENCY,
    at: at(0, 30000),
    value: 5000,
    service: "checkout",
    projectId: otherProjectId,
  },
  {
    name: `${LATENCY}.other`,
    at: at(2, 30000),
    value: 4000,
    service: "checkout",
  },

  // Errors and requests, for an error rate. Minute 2 has none.
  { name: ERRORS, at: at(0, 10000), value: 1, service: "checkout" },
  { name: REQUESTS, at: at(0, 10000), value: 4, service: "checkout" },
  { name: ERRORS, at: at(0, 20000), value: 1, service: "search" },
  { name: REQUESTS, at: at(0, 20000), value: 2, service: "search" },
  { name: ERRORS, at: at(1, 10000), value: 1, service: "checkout" },
  { name: REQUESTS, at: at(1, 10000), value: 8, service: "checkout" },
  { name: ERRORS, at: at(3, 10000), value: 1, service: "checkout" },
  { name: ERRORS, at: at(3, 40000), value: 2, service: "checkout" },
  { name: REQUESTS, at: at(3, 10000), value: 3, service: "checkout" },
  { name: REQUESTS, at: at(3, 40000), value: 1, service: "checkout" },
  { name: ERRORS, at: at(4, 10000), value: 1, service: "checkout" },
  { name: REQUESTS, at: at(4, 10000), value: 16, service: "checkout" },
  { name: ERRORS, at: at(4, 20000), value: 3, service: "search" },
  { name: REQUESTS, at: at(4, 20000), value: 4, service: "search" },
  // The minute after the window: the next tick's.
  { name: ERRORS, at: at(5, 10000), value: 1, service: "checkout" },
  { name: REQUESTS, at: at(5, 10000), value: 1, service: "checkout" },
];

interface SpanFixture {
  at: Date;
  durationMs: number;
  service: string;
  isError?: boolean;
  name?: string;
  projectId?: ObjectID;
}

const SPANS: Array<SpanFixture> = [
  // Minute 0: checkout 100, 200 (an error), 300 and, in the last millisecond, 400 ms; search 1 s (an error).
  { at: at(0, 5000), durationMs: 100, service: "checkout" },
  { at: at(0, 15000), durationMs: 200, service: "checkout", isError: true },
  { at: at(0, 25000), durationMs: 300, service: "checkout" },
  { at: at(0, LAST_MILLISECOND), durationMs: 400, service: "checkout" },
  { at: at(0, 30000), durationMs: 1000, service: "search", isError: true },
  // Minute 1: checkout 50 ms, at the minute's first instant; search 400 and 600 ms (an error).
  { at: at(1), durationMs: 50, service: "checkout" },
  { at: at(1, 10000), durationMs: 400, service: "search" },
  { at: at(1, 50000), durationMs: 600, service: "search", isError: true },
  // Minute 2: only health checks, which the rules' span name leaves out.
  { at: at(2, 30000), durationMs: 2, service: "checkout", name: "GET /health" },
  // Minute 3: checkout 10, 20, 30 (an error) and 40 ms. Minute 4: nothing.
  { at: at(3, 1000), durationMs: 10, service: "checkout" },
  { at: at(3, 2000), durationMs: 20, service: "checkout" },
  { at: at(3, 3000), durationMs: 30, service: "checkout", isError: true },
  { at: at(3, 4000), durationMs: 40, service: "checkout" },
  // Outside the window: the millisecond before it, and its end (the next tick's).
  {
    at: BEFORE_WINDOW,
    durationMs: 999,
    service: "checkout",
    isError: true,
  },
  { at: WINDOW_END, durationMs: 70, service: "checkout", isError: true },
  // Another project's: never read.
  {
    at: at(0, 30000),
    durationMs: 5000,
    service: "checkout",
    isError: true,
    projectId: otherProjectId,
  },
];

function metricRow(fixture: MetricFixture): JSONObject {
  const attributes: Record<string, string> = {
    "service.name": fixture.service,
  };

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: (fixture.projectId || projectId).toString(),
    primaryEntityId: telemetryServiceId.toString(),
    primaryEntityType: "Service",
    name: fixture.name,
    time: OneUptimeDate.toClickhouseDateTime64(fixture.at),
    timeUnixNano: String(fixture.at.getTime() * 1000000),
    metricPointType: "Sum",
    aggregationTemporality: "Delta",
    isMonotonic: true,
    attributes: attributes,
    attributeKeys: Object.keys(attributes),
    value: fixture.value,
    retentionDate: retentionDate,
  };
}

function spanRow(fixture: SpanFixture, index: number): JSONObject {
  const start: Date = fixture.at;
  const end: Date = new Date(start.getTime() + fixture.durationMs);
  const attributes: Record<string, string> = {
    "service.name": fixture.service,
  };

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: (fixture.projectId || projectId).toString(),
    primaryEntityId: telemetryServiceId.toString(),
    primaryEntityType: "Service",
    startTime: OneUptimeDate.toClickhouseDateTime64(start),
    endTime: OneUptimeDate.toClickhouseDateTime64(end),
    startTimeUnixNano: String(start.getTime() * 1000000),
    endTimeUnixNano: String(end.getTime() * 1000000),
    durationUnixNano: String(fixture.durationMs * 1000000),
    traceId: String(index).padStart(32, "a"),
    spanId: String(index).padStart(16, "b"),
    parentSpanId: "",
    name: fixture.name || "POST /checkout",
    kind: "SPAN_KIND_SERVER",
    statusCode: fixture.isError ? 2 : 1,
    statusMessage: "",
    attributes: attributes,
    attributeKeys: Object.keys(attributes),
    events: "[]",
    retentionDate: retentionDate,
  };
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
): Promise<void> {
  const model: AnalyticsBaseModel = new modelType();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: clickhouse,
    });

  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
}

type ConnectedService = typeof MetricService | typeof SpanService;

function connectionOf(service: ConnectedService): ServiceConnection {
  return {
    database: service.database,
    databaseClient: service.databaseClient,
    ingestDatabase: service.ingestDatabase,
    ingestDatabaseClient: service.ingestDatabaseClient,
  };
}

// A recording rule service of either kind, as the jobs call it.
type RuleService = DatabaseService<MetricRecordingRule | TraceRecordingRule>;

interface RuleServiceMock {
  findBy: jest.MockedFunction<RuleService["findBy"]>;
  compareAndSetColumnsByIdWithoutHooks: jest.MockedFunction<
    RuleService["compareAndSetColumnsByIdWithoutHooks"]
  >;
}

interface Kind {
  title: string;
  jobName: string;
  service: RuleServiceMock;
  timeColumn: string;
}

const METRIC_KIND: Kind = {
  title: "metric",
  jobName: "Metrics:ComputeRecordingRules",
  service: MetricRecordingRuleService as unknown as RuleServiceMock,
  timeColumn: "time",
};

const TRACE_KIND: Kind = {
  title: "trace",
  jobName: "Traces:ComputeRecordingRules",
  service: TraceRecordingRuleService as unknown as RuleServiceMock,
  timeColumn: "startTime",
};

const mockedLogger: { error: jest.Mock; warn: jest.Mock } =
  logger as unknown as { error: jest.Mock; warn: jest.Mock };

let ruleCount: number = 0;

// A rule id of its own for each rule, so the rows it writes are its own.
function nextRuleId(): ObjectID {
  ruleCount++;
  return new ObjectID(
    `99000000-0000-4000-8000-${String(ruleCount).padStart(12, "0")}`,
  );
}

// A written point, or a point the statement before wrote: [minute index, service, value].
type Point = [number, string, number];

function sortPoints(points: Array<Point>): Array<Point> {
  return points.sort((a: Point, b: Point): number => {
    return a[0] - b[0] || (a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0);
  });
}

integration(
  "Metric and trace recording rule catch-up against ClickHouse",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    let originalMetric: ServiceConnection | undefined;
    let originalSpan: ServiceConnection | undefined;

    /*
     * One tick of a job over `rules`, at `now`, as after the ticks it missed:
     * every rule's watermark is what the rule carries, and its claim wins.
     * Returns the statements its sources ran.
     */
    async function runTick(
      kind: Kind,
      rules: Array<MetricRecordingRule | TraceRecordingRule>,
      now: Date,
    ): Promise<Array<string>> {
      kind.service.findBy.mockResolvedValueOnce(rules);
      kind.service.compareAndSetColumnsByIdWithoutHooks.mockResolvedValue(true);

      const clock: SpyInstance<typeof OneUptimeDate.getCurrentDate> = jest
        .spyOn(OneUptimeDate, "getCurrentDate")
        .mockReturnValue(now);
      const reads: SpyInstance<typeof MetricService.executeQuery> = jest.spyOn(
        MetricService,
        "executeQuery",
      );

      let statements: Array<string> = [];

      try {
        await mockCapturedJobs[kind.jobName]!();
        statements = reads.mock.calls.map((call: Array<unknown>): string => {
          return call[0] as string;
        });
      } finally {
        reads.mockRestore();
        clock.mockRestore();
      }

      // A failed rule is logged, not thrown: say why here rather than as missing rows.
      expect(mockedLogger.error.mock.calls).toEqual([]);

      await client.command({ query: `SYSTEM FLUSH ASYNC INSERT QUEUE` });

      return statements;
    }

    // The points a rule has written into the Metric table, oldest first.
    async function writtenBy(outputMetricName: string): Promise<Array<Point>> {
      const result: { data: Array<JSONObject> } = (await (
        await client.query({
          query: `SELECT toUnixTimestamp(time) AS minute, attributes['service.name'] AS service, value FROM ${database}.MetricItemV3 WHERE projectId = {projectId:String} AND name = {name:String}`,
          query_params: {
            projectId: projectId.toString(),
            name: outputMetricName,
          },
          format: "JSON",
        })
      ).json()) as { data: Array<JSONObject> };

      return sortPoints(
        result.data.map((row: JSONObject): Point => {
          return [
            (Number(row["minute"]) * 1000 - FIRST_MINUTE.getTime()) / MINUTE,
            row["service"] as string,
            Number(row["value"]),
          ];
        }),
      );
    }

    /*
     * What a rule whose expression is its one source, A, wrote before #12159:
     * each minute, its source's statement over that minute alone - the same
     * statement, without the minute column - read as the job read it, a value
     * that is not a finite number left out.
     */
    async function writtenBefore(
      kind: Kind,
      statement: string,
    ): Promise<Array<Point>> {
      const points: Array<Point> = [];

      for (let index: number = 0; index < WINDOW_MINUTES; index++) {
        const singleMinute: string = statement
          .replace(
            `toUnixTimestamp(toStartOfMinute(${kind.timeColumn})) AS bucket, `,
            "",
          )
          .replace("GROUP BY bucket, groupKey", "GROUP BY groupKey")
          .replace(/GROUP BY bucket\s/, "\n")
          .replace(
            new RegExp(`${kind.timeColumn} >= toDateTime64\\('[^']+', 9\\)`),
            `${kind.timeColumn} >= toDateTime64('${OneUptimeDate.toClickhouseDateTime64(at(index))}', 9)`,
          )
          .replace(
            new RegExp(`${kind.timeColumn} < toDateTime64\\('[^']+', 9\\)`),
            `${kind.timeColumn} < toDateTime64('${OneUptimeDate.toClickhouseDateTime64(at(index + 1))}', 9)`,
          );

        expect(singleMinute).not.toContain("bucket");

        const result: { json: () => Promise<{ data: Array<JSONObject> }> } =
          (await MetricService.executeQuery(singleMinute)) as unknown as {
            json: () => Promise<{ data: Array<JSONObject> }>;
          };

        for (const row of (await result.json()).data) {
          const value: number =
            typeof row["value"] === "number"
              ? row["value"]
              : Number(row["value"]);

          if (!Number.isFinite(value)) {
            continue;
          }

          points.push([index, (row["groupKey"] as string) || "", value]);
        }
      }

      return sortPoints(points);
    }

    function minutesOf(points: Array<Point>): Array<number> {
      return Array.from(
        new Set(
          points.map((point: Point): number => {
            return point[0];
          }),
        ),
      );
    }

    /*
     * What the single-minute statement wrote, but for an empty minute: its
     * 0 is kept only for a sum or a count with no group-by. An average or a
     * percentile of nothing read as 0 there (ClickHouse answers nan, which
     * its JSON writes as null), and a minimum or a maximum of nothing is 0
     * outright: neither is a value (#12648).
     */
    function withoutMadeUpZeros(
      points: Array<Point>,
      zeroWhenEmpty: boolean,
    ): Array<Point> {
      return points.filter((point: Point): boolean => {
        return zeroWhenEmpty || !EMPTY_MINUTES.includes(point[0]);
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

      await createTable(client, clickhouse, Metric);
      await createTable(client, clickhouse, Span);

      originalMetric = connectionOf(MetricService);
      originalSpan = connectionOf(SpanService);

      for (const service of [
        MetricService,
        SpanService,
      ] as Array<ConnectedService>) {
        service.database = clickhouse;
        service.databaseClient = client;
        service.ingestDatabase = clickhouse;
        service.ingestDatabaseClient = client;
      }

      await MetricService.insertJsonRows(METRICS.map(metricRow), {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });
      await SpanService.insertJsonRows(SPANS.map(spanRow), {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });
    });

    beforeEach(() => {
      mockedLogger.error.mockClear();
      mockedLogger.warn.mockClear();
      jest
        .mocked(TelemetryUtil.indexMetricNameServiceNameMap)
        .mockResolvedValue(undefined);
    });

    afterAll(async (): Promise<void> => {
      if (originalMetric) {
        Object.assign(MetricService, originalMetric);
      }

      if (originalSpan) {
        Object.assign(SpanService, originalSpan);
      }

      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      }

      if (clickhouse) {
        await clickhouse.disconnect();
      }
    });

    test("a metric rule's tick after four skipped ticks writes the error rate of every minute since the watermark, and the next tick the minute after", async () => {
      const ruleId: ObjectID = nextRuleId();
      const rule: MetricRecordingRule = Object.assign(
        new MetricRecordingRule(),
        {
          _id: ruleId.toString(),
          projectId: projectId,
          name: "Error rate",
          outputMetricName: "catchup.metric.error.rate",
          computedUntil: FIRST_MINUTE,
          definition: {
            sources: [
              {
                alias: "A",
                metricName: ERRORS,
                aggregationType: AggregationType.Sum,
              },
              {
                alias: "B",
                metricName: REQUESTS,
                aggregationType: AggregationType.Sum,
              },
            ],
            expression: "A / B * 100",
            groupByAttribute: "service.name",
          },
        },
      );

      const statements: Array<string> = await runTick(
        METRIC_KIND,
        [rule],
        tickAfter(WINDOW_END),
      );

      // One statement a source, for all five minutes.
      expect(statements).toHaveLength(2);
      for (const statement of statements) {
        expect(statement).toContain(
          `time >= toDateTime64('${OneUptimeDate.toClickhouseDateTime64(FIRST_MINUTE)}', 9)`,
        );
        expect(statement).toContain(
          `time < toDateTime64('${OneUptimeDate.toClickhouseDateTime64(WINDOW_END)}', 9)`,
        );
      }
      expect(
        METRIC_KIND.service.compareAndSetColumnsByIdWithoutHooks,
      ).toHaveBeenCalledWith({
        id: ruleId,
        data: { computedUntil: WINDOW_END },
        expectedData: { computedUntil: FIRST_MINUTE },
        skipUpdateDateColumn: true,
      });

      // Minute 2 had no errors and no requests: nothing, rather than a guess.
      const firstTick: Array<Point> = [
        [0, "checkout", 25],
        [0, "search", 50],
        [1, "checkout", 12.5],
        [3, "checkout", 75],
        [4, "checkout", 6.25],
        [4, "search", 75],
      ];
      expect(await writtenBy("catchup.metric.error.rate")).toEqual(firstTick);

      rule.computedUntil = WINDOW_END;
      await runTick(METRIC_KIND, [rule], tickAfter(at(WINDOW_MINUTES + 1)));

      expect(await writtenBy("catchup.metric.error.rate")).toEqual([
        ...firstTick,
        [5, "checkout", 100],
      ]);
    });

    test("a trace rule's tick after four skipped ticks writes the error rate of every minute since the watermark, and the next tick the minute after", async () => {
      const ruleId: ObjectID = nextRuleId();
      const rule: TraceRecordingRule = Object.assign(new TraceRecordingRule(), {
        _id: ruleId.toString(),
        projectId: projectId,
        name: "Checkout error rate",
        outputMetricName: "catchup.trace.error.rate",
        computedUntil: FIRST_MINUTE,
        definition: {
          sources: [
            {
              alias: "A",
              aggregationType: TraceAggregationType.ErrorCount,
              spanNameRegex: CHECKOUT_SPANS,
            },
            {
              alias: "B",
              aggregationType: TraceAggregationType.Count,
              spanNameRegex: CHECKOUT_SPANS,
            },
          ],
          expression: "A / B * 100",
          groupByAttribute: "service.name",
        },
      });

      const statements: Array<string> = await runTick(
        TRACE_KIND,
        [rule],
        tickAfter(WINDOW_END),
      );

      expect(statements).toHaveLength(2);
      for (const statement of statements) {
        expect(statement).toContain(
          `startTime >= toDateTime64('${OneUptimeDate.toClickhouseDateTime64(FIRST_MINUTE)}', 9)`,
        );
        expect(statement).toContain(
          `startTime < toDateTime64('${OneUptimeDate.toClickhouseDateTime64(WINDOW_END)}', 9)`,
        );
      }
      expect(
        TRACE_KIND.service.compareAndSetColumnsByIdWithoutHooks,
      ).toHaveBeenCalledWith({
        id: ruleId,
        data: { computedUntil: WINDOW_END },
        expectedData: { computedUntil: FIRST_MINUTE },
        skipUpdateDateColumn: true,
      });

      // Minute 1's checkout span did not fail: an error rate of 0, not a gap.
      const firstTick: Array<Point> = [
        [0, "checkout", 25],
        [0, "search", 100],
        [1, "checkout", 0],
        [1, "search", 50],
        [3, "checkout", 25],
      ];
      expect(await writtenBy("catchup.trace.error.rate")).toEqual(firstTick);

      rule.computedUntil = WINDOW_END;
      await runTick(TRACE_KIND, [rule], tickAfter(at(WINDOW_MINUTES + 1)));

      expect(await writtenBy("catchup.trace.error.rate")).toEqual([
        ...firstTick,
        [5, "checkout", 100],
      ]);
    });

    test("a point in a minute's last millisecond counts in that minute; one before the window, at its end or in another project is not read", async () => {
      const rule: MetricRecordingRule = Object.assign(
        new MetricRecordingRule(),
        {
          _id: nextRuleId().toString(),
          projectId: projectId,
          name: "Checkout latency, summed",
          outputMetricName: "catchup.metric.latency.sum",
          computedUntil: FIRST_MINUTE,
          definition: {
            sources: [
              {
                alias: "A",
                metricName: LATENCY,
                aggregationType: AggregationType.Sum,
              },
            ],
            expression: "A",
            groupByAttribute: "service.name",
          },
        },
      );

      await runTick(METRIC_KIND, [rule], tickAfter(WINDOW_END));

      expect(await writtenBy("catchup.metric.latency.sum")).toEqual([
        [0, "checkout", 60],
        [0, "search", 100],
        [1, "checkout", 5],
        [1, "search", 120],
        [3, "checkout", 10],
      ]);
    });

    interface MetricCase {
      aggregationType: AggregationType;
      grouped: boolean;
    }

    test.each(
      Object.values(AggregationType).flatMap(
        (aggregationType: AggregationType): Array<MetricCase> => {
          return [
            { aggregationType, grouped: true },
            { aggregationType, grouped: false },
          ];
        },
      ),
    )(
      "a metric rule over $aggregationType (grouped: $grouped) writes what the single-minute statement wrote for each minute with points, and 0 for an empty one only if it sums or counts with no group-by",
      async ({ aggregationType, grouped }: MetricCase) => {
        const outputMetricName: string = `catchup.metric.${aggregationType}.${grouped ? "grouped" : "all"}`;
        const rule: MetricRecordingRule = Object.assign(
          new MetricRecordingRule(),
          {
            _id: nextRuleId().toString(),
            projectId: projectId,
            name: outputMetricName,
            outputMetricName: outputMetricName,
            computedUntil: FIRST_MINUTE,
            definition: {
              sources: [{ alias: "A", metricName: LATENCY, aggregationType }],
              expression: "A",
              ...(grouped ? { groupByAttribute: "service.name" } : {}),
            },
          },
        );

        const statements: Array<string> = await runTick(
          METRIC_KIND,
          [rule],
          tickAfter(WINDOW_END),
        );
        expect(statements).toHaveLength(1);

        const written: Array<Point> = await writtenBy(outputMetricName);
        const zeroWhenEmpty: boolean =
          !grouped && METRIC_ZERO_OVER_NOTHING.includes(aggregationType);

        expect(written).toEqual(
          withoutMadeUpZeros(
            await writtenBefore(METRIC_KIND, statements[0]!),
            zeroWhenEmpty,
          ),
        );

        // An empty minute: 0 for a sum or a count with no group-by, nothing otherwise.
        expect(
          written.filter((point: Point): boolean => {
            return EMPTY_MINUTES.includes(point[0]);
          }),
        ).toEqual(
          zeroWhenEmpty
            ? [
                [2, "", 0],
                [4, "", 0],
              ]
            : [],
        );
        expect(minutesOf(written)).toEqual(
          zeroWhenEmpty ? [0, 1, 2, 3, 4] : [0, 1, 3],
        );
      },
    );

    test("a minute whose points are all NaN has no value, whatever the aggregation: ClickHouse answers null, never read as 0 (#12648)", async () => {
      const stale: string = "checkout.stale";

      // Minute 1: two NaN points (stale markers, say). Minute 3: one of 42.
      await client.insert({
        table: `${database}.MetricItemV3`,
        values: [
          {
            ...metricRow({
              name: stale,
              at: at(1, 5000),
              value: 0,
              service: "checkout",
            }),
            value: "nan",
          },
          {
            ...metricRow({
              name: stale,
              at: at(1, 6000),
              value: 0,
              service: "checkout",
            }),
            value: "nan",
          },
          metricRow({
            name: stale,
            at: at(3, 5000),
            value: 42,
            service: "checkout",
          }),
        ],
        format: "JSONEachRow",
      });
      await client.command({ query: `SYSTEM FLUSH ASYNC INSERT QUEUE` });

      const writtenOver: (
        aggregationType: AggregationType,
      ) => Promise<Array<Point>> = async (
        aggregationType: AggregationType,
      ): Promise<Array<Point>> => {
        const outputMetricName: string = `catchup.metric.stale.${aggregationType}`;
        const rule: MetricRecordingRule = Object.assign(
          new MetricRecordingRule(),
          {
            _id: nextRuleId().toString(),
            projectId: projectId,
            name: outputMetricName,
            outputMetricName: outputMetricName,
            computedUntil: FIRST_MINUTE,
            definition: {
              sources: [{ alias: "A", metricName: stale, aggregationType }],
              expression: "A",
            },
          },
        );

        await runTick(METRIC_KIND, [rule], tickAfter(WINDOW_END));

        return writtenBy(outputMetricName);
      };

      for (const aggregationType of [
        AggregationType.Avg,
        AggregationType.Max,
        AggregationType.P99,
      ]) {
        expect(await writtenOver(aggregationType)).toEqual([[3, "", 42]]);
      }

      // A sum: minute 1 has no value; the minutes with no point at all are 0.
      expect(await writtenOver(AggregationType.Sum)).toEqual([
        [0, "", 0],
        [2, "", 0],
        [3, "", 42],
        [4, "", 0],
      ]);
    });

    interface TraceCase {
      aggregationType: TraceAggregationType;
      grouped: boolean;
    }

    test.each(
      Object.values(TraceAggregationType).flatMap(
        (aggregationType: TraceAggregationType): Array<TraceCase> => {
          return [
            { aggregationType, grouped: true },
            { aggregationType, grouped: false },
          ];
        },
      ),
    )(
      "a trace rule over $aggregationType (grouped: $grouped) writes what the single-minute statement wrote for each minute with spans, and 0 for an empty one only if it counts with no group-by",
      async ({ aggregationType, grouped }: TraceCase) => {
        const outputMetricName: string = `catchup.trace.${aggregationType}.${grouped ? "grouped" : "all"}`;
        const rule: TraceRecordingRule = Object.assign(
          new TraceRecordingRule(),
          {
            _id: nextRuleId().toString(),
            projectId: projectId,
            name: outputMetricName,
            outputMetricName: outputMetricName,
            computedUntil: FIRST_MINUTE,
            definition: {
              sources: [
                { alias: "A", aggregationType, spanNameRegex: CHECKOUT_SPANS },
              ],
              expression: "A",
              ...(grouped ? { groupByAttribute: "service.name" } : {}),
            },
          },
        );

        const statements: Array<string> = await runTick(
          TRACE_KIND,
          [rule],
          tickAfter(WINDOW_END),
        );
        expect(statements).toHaveLength(1);

        const written: Array<Point> = await writtenBy(outputMetricName);
        const zeroWhenEmpty: boolean =
          !grouped && TRACE_ZERO_OVER_NOTHING.includes(aggregationType);

        expect(written).toEqual(
          withoutMadeUpZeros(
            await writtenBefore(TRACE_KIND, statements[0]!),
            zeroWhenEmpty,
          ),
        );

        expect(
          written.filter((point: Point): boolean => {
            return EMPTY_MINUTES.includes(point[0]);
          }),
        ).toEqual(
          zeroWhenEmpty
            ? [
                [2, "", 0],
                [4, "", 0],
              ]
            : [],
        );
        expect(minutesOf(written)).toEqual(
          zeroWhenEmpty ? [0, 1, 2, 3, 4] : [0, 1, 3],
        );
      },
    );
  },
);

describe("Metric and trace recording rule ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
