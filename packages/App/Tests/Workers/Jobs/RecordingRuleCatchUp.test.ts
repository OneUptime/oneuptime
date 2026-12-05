import JobDeadline from "Common/Server/Utils/JobDeadline";
import MetricRecordingRule from "Common/Models/DatabaseModels/MetricRecordingRule";
import TraceRecordingRule from "Common/Models/DatabaseModels/TraceRecordingRule";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import TraceAggregationType from "Common/Types/Trace/TraceAggregationType";
import {
  LOG_RECORDING_RULE_MAX_CATCH_UP_IN_MINUTES,
  LOG_RECORDING_RULE_MAX_MINUTES_PER_RUN,
} from "Common/Utils/Telemetry/LogRecordingRuleWindow";

/*
 * #12159: the metric and trace recording rules keep the log recording rules'
 * watermark. Before, each run computed only the minute that had just ended,
 * so every run that did not happen - the previous run still going (the
 * CronLock skips the tick), a run stopped at its deadline, a restart or a
 * deploy - was a minute of the derived metric nobody ever computed, and the
 * alerts and dashboards built on it had a hole there.
 *
 * Both jobs, driven tick by tick against a fake ClickHouse that answers each
 * query from the minutes inside the query's own window, and a rule service
 * whose compare-and-set keeps each rule's watermark as Postgres would:
 *
 *   - a run computes every minute since the rule's watermark, reading each
 *     source once for all of them, so skipped and stopped runs leave no gap;
 *   - it claims the window before it queries, so overlapping runs never
 *     write a minute twice, and hands it back when the query or the write
 *     fails;
 *   - the catch-up is bounded: at most LOG_RECORDING_RULE_MAX_MINUTES_PER_RUN
 *     minutes a run, nothing older than the catch-up bound, the loss logged;
 *   - a rule with no group-by binds 0 for an empty minute only when the
 *     source sums or counts. An average of an empty minute has no value,
 *     so nothing is written for it, as for any minute of a grouped rule,
 *     and a value ClickHouse answers as null is no value either (#12648).
 *
 * The SQL itself runs against a real server in
 * RecordingRuleCatchUpClickhouse.test.ts.
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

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

jest.mock("Common/Server/Services/MetricService", () => {
  return {
    __esModule: true,
    default: {
      executeQuery: jest.fn(),
      insertJsonRows: jest.fn(),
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

import MetricRecordingRuleService from "Common/Server/Services/MetricRecordingRuleService";
import TraceRecordingRuleService from "Common/Server/Services/TraceRecordingRuleService";
import MetricService from "Common/Server/Services/MetricService";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import logger from "Common/Server/Utils/Logger";

// Imported for their side effect: RunCron (mocked above) records the handlers.
import "../../../FeatureSet/Workers/Jobs/Metrics/ComputeRecordingRules";
import "../../../FeatureSet/Workers/Jobs/Traces/ComputeTraceRecordingRules";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const RULE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OTHER_RULE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);

// A minute of 7 October 2026, UTC: at("10:04").
function at(hourAndMinute: string): Date {
  return new Date(`2026-10-07T${hourAndMinute}:00.000Z`);
}

// 40 seconds into a minute: with the 30 second lag, the minute before it has elapsed.
function fortySecondsInto(hourAndMinute: string): Date {
  return new Date(at(hourAndMinute).getTime() + 40 * 1000);
}

// A time as a written row carries it.
function rowTime(hourAndMinute: string): string {
  return `2026-10-07 ${hourAndMinute}:00`;
}

interface RuleServiceMock {
  findBy: jest.Mock;
  compareAndSetColumnsByIdWithoutHooks: jest.Mock;
}

interface LoggerMock {
  debug: jest.Mock;
  warn: jest.Mock;
  error: jest.Mock;
}

interface RuleData {
  id: ObjectID;
  // Without a group-by: one series for the whole project.
  ungrouped?: boolean;
  expression?: string;
  // Its sources average (a duration, for spans) rather than sum or count.
  averaged?: boolean;
}

type AnyRule = MetricRecordingRule | TraceRecordingRule;

interface Kind {
  title: string;
  jobName: string;
  service: RuleServiceMock;
  table: string;
  timeColumn: string;
  ruleIdAttribute: string;
  logPrefix: string;
  // Whether a source query is the error source (A), not the request source (B).
  isErrorSource: (sql: string) => boolean;
  makeRule: (data: RuleData, computedUntil: Date | null) => AnyRule;
}

const KINDS: Array<Kind> = [
  {
    title: "Metrics:ComputeRecordingRules",
    jobName: "Metrics:ComputeRecordingRules",
    service: MetricRecordingRuleService as unknown as RuleServiceMock,
    table: "MetricItemV3",
    timeColumn: "time",
    ruleIdAttribute: "oneuptime.derived.rule_id",
    logPrefix: "Recording rule",
    isErrorSource: (sql: string): boolean => {
      return sql.includes("name = 'http.server.errors'");
    },
    makeRule: (data: RuleData, computedUntil: Date | null): AnyRule => {
      return Object.assign(new MetricRecordingRule(), {
        _id: data.id.toString(),
        projectId: PROJECT_ID,
        name: "Checkout error rate",
        outputMetricName: `checkout.error.rate.${data.id.toString().slice(0, 2)}`,
        computedUntil: computedUntil || undefined,
        definition: {
          sources: [
            {
              alias: "A",
              metricName: "http.server.errors",
              aggregationType: data.averaged
                ? AggregationType.Avg
                : AggregationType.Sum,
            },
            {
              alias: "B",
              metricName: "http.server.requests",
              aggregationType: data.averaged
                ? AggregationType.Avg
                : AggregationType.Sum,
            },
          ],
          expression: data.expression || "A / B * 100",
          ...(data.ungrouped ? {} : { groupByAttribute: "service.name" }),
        },
      });
    },
  },
  {
    title: "Traces:ComputeRecordingRules",
    jobName: "Traces:ComputeRecordingRules",
    service: TraceRecordingRuleService as unknown as RuleServiceMock,
    table: "SpanItemV3",
    timeColumn: "startTime",
    ruleIdAttribute: "oneuptime.derived.trace_rule_id",
    logPrefix: "Trace recording rule",
    // Errors counted, or the errors only of an averaged rule.
    isErrorSource: (sql: string): boolean => {
      return sql.includes("statusCode = 2");
    },
    makeRule: (data: RuleData, computedUntil: Date | null): AnyRule => {
      return Object.assign(new TraceRecordingRule(), {
        _id: data.id.toString(),
        projectId: PROJECT_ID,
        name: "Checkout span error rate",
        outputMetricName: `checkout.span.error.rate.${data.id.toString().slice(0, 2)}`,
        computedUntil: computedUntil || undefined,
        definition: {
          sources: [
            {
              alias: "A",
              aggregationType: data.averaged
                ? TraceAggregationType.AvgDurationSeconds
                : TraceAggregationType.ErrorCount,
              spanNameRegex: "^POST /checkout",
              ...(data.averaged ? { onlyErrors: true } : {}),
            },
            {
              alias: "B",
              aggregationType: data.averaged
                ? TraceAggregationType.AvgDurationSeconds
                : TraceAggregationType.Count,
              spanNameRegex: "^POST /checkout",
            },
          ],
          expression: data.expression || "A / B * 100",
          ...(data.ungrouped ? {} : { groupByAttribute: "service.name" }),
        },
      });
    },
  },
];

const executeQuery: jest.Mock = (
  MetricService as unknown as { executeQuery: jest.Mock }
).executeQuery;
const insertJsonRows: jest.Mock = (
  MetricService as unknown as { insertJsonRows: jest.Mock }
).insertJsonRows;
const indexMetricTypes: jest.Mock = (
  TelemetryUtil as unknown as { indexMetricNameServiceNameMap: jest.Mock }
).indexMetricNameServiceNameMap;
const mockedLogger: LoggerMock = logger as unknown as LoggerMock;

// One minute of one service's traffic: its errors and its requests.
interface Traffic {
  minute: Date;
  service: string;
  errors: number;
  requests: number;
}

interface WrittenPoint {
  time: string;
  service: string | undefined;
  value: number;
  ruleId: string;
}

let clock: Date = fortySecondsInto("10:05");

// The minute bounds a source query asks for, read back from its SQL.
function windowOf(sql: string, timeColumn: string): { start: Date; end: Date } {
  const read: (operator: string) => Date = (operator: string): Date => {
    const match: RegExpMatchArray | null = sql.match(
      new RegExp(
        `${timeColumn} ${operator} toDateTime64\\('(\\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}:\\d{2})\\.0+', 9\\)`,
      ),
    );
    if (!match) {
      throw new Error(`No ${timeColumn} ${operator} bound in: ${sql}`);
    }
    return new Date(`${match[1]!.replace(" ", "T")}.000Z`);
  };
  return { start: read(">="), end: read("<") };
}

type QueryAnswer = (sql: string) => Promise<{
  json: () => Promise<{ data: Array<JSONObject> }>;
}>;

/*
 * ClickHouse, as far as these rules go: each source query answers the
 * minutes of traffic inside its own window - per minute and service for a
 * grouped rule, per minute for one with no group-by - and nothing for a
 * minute with no traffic, as GROUP BY bucket does.
 */
function answerFrom(kind: Kind, traffic: Array<Traffic>): QueryAnswer {
  return async (sql: string) => {
    const { start, end } = windowOf(sql, kind.timeColumn);
    const grouped: boolean = sql.includes("GROUP BY bucket, groupKey");
    const isErrors: boolean = kind.isErrorSource(sql);
    const rows: Map<string, JSONObject> = new Map();

    for (const item of traffic) {
      if (item.minute < start || item.minute >= end) {
        continue;
      }
      const groupKey: string = grouped ? item.service : "";
      const key: string = `${item.minute.getTime()}|${groupKey}`;
      const row: JSONObject = rows.get(key) || {
        bucket: item.minute.getTime() / 1000,
        groupKey,
        value: 0,
      };
      row["value"] =
        (row["value"] as number) + (isErrors ? item.errors : item.requests);
      rows.set(key, row);
    }

    return {
      json: async (): Promise<{ data: Array<JSONObject> }> => {
        return { data: Array.from(rows.values()) };
      },
    };
  };
}

function serveTraffic(kind: Kind, traffic: Array<Traffic>): void {
  executeQuery.mockImplementation(answerFrom(kind, traffic));
}

// Every minute from `from` up to (not including) `to`, with the same traffic.
function everyMinute(
  from: string,
  to: string,
  traffic: (minute: Date, index: number) => Omit<Traffic, "minute">,
): Array<Traffic> {
  const out: Array<Traffic> = [];
  let index: number = 0;
  for (
    let time: number = at(from).getTime();
    time < at(to).getTime();
    time += 60 * 1000
  ) {
    out.push({ minute: new Date(time), ...traffic(new Date(time), index) });
    index++;
  }
  return out;
}

/*
 * Postgres, as far as the watermark goes: each rule's computedUntil, read by
 * findBy and moved only by a compare-and-set that still finds what it
 * expects. The await inside lets another run's claim interleave, as two
 * workers' round trips would.
 */
class Watermarks {
  private readonly values: Map<string, Date | null> = new Map();
  private readonly rules: Array<RuleData> = [];

  public constructor(kind: Kind) {
    kind.service.findBy.mockImplementation(
      async (args: { skip: number }): Promise<Array<AnyRule>> => {
        if (args.skip > 0) {
          return [];
        }
        return this.rules.map((data: RuleData): AnyRule => {
          return kind.makeRule(data, this.get(data.id));
        });
      },
    );

    kind.service.compareAndSetColumnsByIdWithoutHooks.mockImplementation(
      async (input: {
        id: ObjectID;
        data: { computedUntil: Date | null };
        expectedData: { computedUntil: Date | null };
      }): Promise<boolean> => {
        await Promise.resolve();
        const current: Date | null = this.get(input.id);
        const expected: Date | null = input.expectedData.computedUntil ?? null;
        if (
          (current === null) !== (expected === null) ||
          (current && expected && current.getTime() !== expected.getTime())
        ) {
          return false;
        }
        this.values.set(input.id.toString(), input.data.computedUntil ?? null);
        return true;
      },
    );
  }

  public add(data: RuleData, computedUntil: Date | null): this {
    this.rules.push(data);
    this.values.set(data.id.toString(), computedUntil);
    return this;
  }

  public get(id: ObjectID): Date | null {
    return this.values.get(id.toString()) ?? null;
  }
}

function written(kind: Kind): Array<WrittenPoint> {
  return insertJsonRows.mock.calls
    .flatMap((call: Array<unknown>): Array<JSONObject> => {
      return call[0] as Array<JSONObject>;
    })
    .map((row: JSONObject): WrittenPoint => {
      const attributes: JSONObject = row["attributes"] as JSONObject;
      return {
        time: row["time"] as string,
        service: attributes["service.name"] as string | undefined,
        value: row["value"] as number,
        ruleId: attributes[kind.ruleIdAttribute] as string,
      };
    });
}

function writtenTimes(kind: Kind): Array<string> {
  return written(kind).map((point: WrittenPoint): string => {
    return point.time;
  });
}

function sourceQueries(): Array<string> {
  return executeQuery.mock.calls.map((call: Array<unknown>): string => {
    return call[0] as string;
  });
}

async function runTick(kind: Kind, deadline?: JobDeadline): Promise<void> {
  const handler: CronHandler | undefined = mockCapturedJobs[kind.jobName];
  if (!handler) {
    throw new Error(`${kind.jobName} was not registered with RunCron.`);
  }
  await handler(deadline);
}

beforeEach(() => {
  jest.resetAllMocks();
  clock = fortySecondsInto("10:05");
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(clock);
  });
  executeQuery.mockResolvedValue({
    json: async (): Promise<{ data: Array<JSONObject> }> => {
      return { data: [] };
    },
  });
  insertJsonRows.mockResolvedValue(undefined);
  indexMetricTypes.mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
  delete process.env["RECORDING_RULE_CONCURRENCY"];
});

describe.each(KINDS)("$title", (kind: Kind) => {
  describe("the window a run computes", () => {
    test("a rule that never ran claims and computes the newest elapsed minute", async () => {
      const watermarks: Watermarks = new Watermarks(kind).add(
        { id: RULE_ID },
        null,
      );
      serveTraffic(kind, [
        { minute: at("10:04"), service: "checkout", errors: 5, requests: 200 },
      ]);

      await runTick(kind);

      expect(
        kind.service.compareAndSetColumnsByIdWithoutHooks,
      ).toHaveBeenCalledWith({
        id: RULE_ID,
        data: { computedUntil: at("10:05") },
        expectedData: { computedUntil: null },
        skipUpdateDateColumn: true,
      });
      expect(sourceQueries()).toHaveLength(2);
      for (const sql of sourceQueries()) {
        expect(windowOf(sql, kind.timeColumn)).toEqual({
          start: at("10:04"),
          end: at("10:05"),
        });
      }
      expect(written(kind)).toEqual([
        {
          time: rowTime("10:04"),
          service: "checkout",
          value: 2.5,
          ruleId: RULE_ID.toString(),
        },
      ]);
      expect(watermarks.get(RULE_ID)).toEqual(at("10:05"));
    });

    test("the claim comes before any query", async () => {
      new Watermarks(kind).add({ id: RULE_ID }, at("10:04"));

      await runTick(kind);

      expect(
        kind.service.compareAndSetColumnsByIdWithoutHooks.mock
          .invocationCallOrder[0],
      ).toBeLessThan(executeQuery.mock.invocationCallOrder[0]!);
    });

    test("a run that finds its minutes already written claims, queries and writes nothing", async () => {
      new Watermarks(kind).add({ id: RULE_ID }, at("10:05"));

      await runTick(kind);

      expect(
        kind.service.compareAndSetColumnsByIdWithoutHooks,
      ).not.toHaveBeenCalled();
      expect(executeQuery).not.toHaveBeenCalled();
      expect(insertJsonRows).not.toHaveBeenCalled();
    });

    test("a skipped run leaves no gap: the next run computes every minute since the watermark, reading each source once for all of them", async () => {
      const watermarks: Watermarks = new Watermarks(kind).add(
        { id: RULE_ID },
        at("10:01"),
      );
      serveTraffic(
        kind,
        everyMinute("10:01", "10:05", (_minute: Date, index: number) => {
          return { service: "checkout", errors: index + 1, requests: 100 };
        }),
      );

      await runTick(kind);

      expect(sourceQueries()).toHaveLength(2);
      for (const sql of sourceQueries()) {
        expect(windowOf(sql, kind.timeColumn)).toEqual({
          start: at("10:01"),
          end: at("10:05"),
        });
        expect(sql).toContain(`FROM ${kind.table}`);
        expect(sql).toContain("GROUP BY bucket, groupKey");
      }
      expect(
        written(kind).map((point: WrittenPoint) => {
          return [point.time, point.value];
        }),
      ).toEqual([
        [rowTime("10:01"), 1],
        [rowTime("10:02"), 2],
        [rowTime("10:03"), 3],
        [rowTime("10:04"), 4],
      ]);
      expect(watermarks.get(RULE_ID)).toEqual(at("10:05"));
    });

    test("ticks a long run held up are caught up by the next run: every minute written, none twice", async () => {
      new Watermarks(kind).add({ id: RULE_ID }, null);
      serveTraffic(
        kind,
        everyMinute("10:00", "10:20", (_minute: Date, index: number) => {
          return { service: "checkout", errors: index, requests: 100 };
        }),
      );

      for (const tick of ["10:05", "10:06", "10:10", "10:11"]) {
        // The ticks at 10:07, 10:08 and 10:09 never ran.
        clock = fortySecondsInto(tick);
        await runTick(kind);
      }

      expect(writtenTimes(kind)).toEqual([
        rowTime("10:04"),
        rowTime("10:05"),
        rowTime("10:06"),
        rowTime("10:07"),
        rowTime("10:08"),
        rowTime("10:09"),
        rowTime("10:10"),
      ]);
    });

    test("a run stopped at its deadline leaves the rules it did not reach to the next run, which computes their missed minutes", async () => {
      process.env["RECORDING_RULE_CONCURRENCY"] = "1";
      const watermarks: Watermarks = new Watermarks(kind)
        .add({ id: RULE_ID }, at("10:04"))
        .add({ id: OTHER_RULE_ID }, at("10:04"));
      const answer: QueryAnswer = answerFrom(
        kind,
        everyMinute("10:00", "10:10", () => {
          return { service: "checkout", errors: 1, requests: 100 };
        }),
      );

      // The deadline passes while the first rule is computed.
      const deadline: JobDeadline = new JobDeadline();
      executeQuery.mockImplementation(async (sql: string) => {
        deadline.end();
        return answer(sql);
      });

      await runTick(kind, deadline);

      expect(writtenTimes(kind)).toEqual([rowTime("10:04")]);

      expect(watermarks.get(RULE_ID)).toEqual(at("10:05"));
      expect(watermarks.get(OTHER_RULE_ID)).toEqual(at("10:04"));

      clock = fortySecondsInto("10:06");
      await runTick(kind);

      expect(
        written(kind)
          .filter((point: WrittenPoint) => {
            return point.ruleId === OTHER_RULE_ID.toString();
          })
          .map((point: WrittenPoint) => {
            return point.time;
          }),
      ).toEqual([rowTime("10:04"), rowTime("10:05")]);
      expect(watermarks.get(OTHER_RULE_ID)).toEqual(at("10:06"));
    });

    test("two runs that overlap never write the same minute: only the one that claims the window computes it", async () => {
      const watermarks: Watermarks = new Watermarks(kind).add(
        { id: RULE_ID },
        at("10:03"),
      );
      serveTraffic(
        kind,
        everyMinute("10:00", "10:10", () => {
          return { service: "checkout", errors: 1, requests: 100 };
        }),
      );

      await Promise.all([runTick(kind), runTick(kind)]);

      expect(writtenTimes(kind)).toEqual([rowTime("10:03"), rowTime("10:04")]);
      expect(sourceQueries()).toHaveLength(2);
      expect(watermarks.get(RULE_ID)).toEqual(at("10:05"));
    });

    test(`after a long stop it catches up at most ${LOG_RECORDING_RULE_MAX_MINUTES_PER_RUN} minutes a run, oldest first`, async () => {
      const watermarks: Watermarks = new Watermarks(kind).add(
        { id: RULE_ID },
        at("09:40"),
      );

      await runTick(kind);

      for (const sql of sourceQueries()) {
        expect(windowOf(sql, kind.timeColumn)).toEqual({
          start: at("09:40"),
          end: at("09:50"),
        });
      }
      expect(watermarks.get(RULE_ID)).toEqual(at("09:50"));

      await runTick(kind);
      await runTick(kind);
      expect(watermarks.get(RULE_ID)).toEqual(at("10:05"));

      executeQuery.mockClear();
      await runTick(kind);
      expect(executeQuery).not.toHaveBeenCalled();
    });

    test(`minutes older than the ${LOG_RECORDING_RULE_MAX_CATCH_UP_IN_MINUTES}-minute catch-up are given up, and the loss is logged`, async () => {
      new Watermarks(kind).add({ id: RULE_ID }, at("08:00"));

      await runTick(kind);

      for (const sql of sourceQueries()) {
        expect(windowOf(sql, kind.timeColumn).start).toEqual(at("09:05"));
      }
      expect(mockedLogger.warn).toHaveBeenCalledWith(
        `${kind.logPrefix} ${RULE_ID.toString()} last ran more than ${LOG_RECORDING_RULE_MAX_CATCH_UP_IN_MINUTES} minutes ago: 65 minute(s) before 2026-10-07T09:05:00.000Z were not computed.`,
      );
    });

    test("a window another run claimed first is left to it: nothing is queried or written", async () => {
      const watermarks: Watermarks = new Watermarks(kind).add(
        { id: RULE_ID },
        at("10:05"),
      );
      // This run read the rule before the other run moved its watermark.
      kind.service.findBy.mockResolvedValueOnce([
        kind.makeRule({ id: RULE_ID }, at("10:04")),
      ]);

      await runTick(kind);

      expect(
        kind.service.compareAndSetColumnsByIdWithoutHooks,
      ).toHaveBeenCalledTimes(1);
      expect(executeQuery).not.toHaveBeenCalled();
      expect(insertJsonRows).not.toHaveBeenCalled();
      expect(watermarks.get(RULE_ID)).toEqual(at("10:05"));
    });
  });

  describe("when something fails", () => {
    test("a failed query hands the window back, and the next run computes it", async () => {
      const watermarks: Watermarks = new Watermarks(kind).add(
        { id: RULE_ID },
        at("10:03"),
      );
      serveTraffic(
        kind,
        everyMinute("10:00", "10:10", () => {
          return { service: "checkout", errors: 1, requests: 100 };
        }),
      );
      executeQuery.mockRejectedValueOnce(new Error("ClickHouse timed out"));

      await expect(runTick(kind)).resolves.toBeUndefined();

      expect(watermarks.get(RULE_ID)).toEqual(at("10:03"));
      expect(insertJsonRows).not.toHaveBeenCalled();
      expect(mockedLogger.error).toHaveBeenCalledWith(
        expect.stringContaining(
          `${kind.logPrefix} ${RULE_ID.toString()} for project ${PROJECT_ID.toString()} failed: ClickHouse timed out`,
        ),
      );

      await runTick(kind);

      expect(writtenTimes(kind)).toEqual([rowTime("10:03"), rowTime("10:04")]);
      expect(watermarks.get(RULE_ID)).toEqual(at("10:05"));
    });

    test("a failed write hands the window back too, and the next run writes it", async () => {
      const watermarks: Watermarks = new Watermarks(kind).add(
        { id: RULE_ID },
        null,
      );
      serveTraffic(
        kind,
        everyMinute("10:00", "10:10", () => {
          return { service: "checkout", errors: 1, requests: 100 };
        }),
      );
      insertJsonRows.mockRejectedValueOnce(new Error("insert refused"));

      await runTick(kind);

      expect(watermarks.get(RULE_ID)).toBeNull();
      expect(indexMetricTypes).not.toHaveBeenCalled();

      await runTick(kind);

      expect(insertJsonRows).toHaveBeenCalledTimes(2);
      expect(insertJsonRows.mock.calls[1]![0]).toEqual([
        expect.objectContaining({ time: rowTime("10:04"), value: 1 }),
      ]);
      expect(watermarks.get(RULE_ID)).toEqual(at("10:05"));
    });

    test("a window that cannot be handed back is logged as lost", async () => {
      new Watermarks(kind).add({ id: RULE_ID }, at("10:04"));
      executeQuery.mockRejectedValueOnce(new Error("ClickHouse timed out"));
      kind.service.compareAndSetColumnsByIdWithoutHooks
        .mockResolvedValueOnce(true)
        .mockRejectedValueOnce(new Error("Postgres unavailable"));

      await expect(runTick(kind)).resolves.toBeUndefined();

      expect(mockedLogger.error).toHaveBeenCalledWith(
        `${kind.logPrefix} ${RULE_ID.toString()} could not hand back the window 2026-10-07T10:04:00.000Z - 2026-10-07T10:05:00.000Z; those minutes will not be computed: Postgres unavailable`,
      );
    });

    test("a rule that cannot be evaluated is not claimed, so its minutes wait within the catch-up for it to be fixed", async () => {
      const watermarks: Watermarks = new Watermarks(kind).add(
        { id: RULE_ID, expression: "A +" },
        at("10:02"),
      );

      await runTick(kind);

      expect(
        kind.service.compareAndSetColumnsByIdWithoutHooks,
      ).not.toHaveBeenCalled();
      expect(executeQuery).not.toHaveBeenCalled();
      expect(watermarks.get(RULE_ID)).toEqual(at("10:02"));
      expect(mockedLogger.warn).toHaveBeenCalledWith(
        expect.stringContaining('has invalid expression "A +"'),
      );
    });
  });

  describe("minutes with no data", () => {
    test("a sum or a count with no group-by is 0 for an empty minute", async () => {
      new Watermarks(kind).add(
        { id: RULE_ID, ungrouped: true, expression: "A" },
        at("10:01"),
      );
      serveTraffic(kind, [
        { minute: at("10:02"), service: "checkout", errors: 4, requests: 100 },
        { minute: at("10:02"), service: "search", errors: 3, requests: 100 },
      ]);

      await runTick(kind);

      for (const sql of sourceQueries()) {
        expect(sql).toContain("GROUP BY bucket");
        expect(sql).not.toContain("GROUP BY bucket, groupKey");
      }
      expect(
        written(kind).map((point: WrittenPoint) => {
          return [point.time, point.service, point.value];
        }),
      ).toEqual([
        [rowTime("10:01"), undefined, 0],
        [rowTime("10:02"), undefined, 7],
        [rowTime("10:03"), undefined, 0],
        [rowTime("10:04"), undefined, 0],
      ]);
    });

    test("so a ratio over an empty minute is 0 / 0, and is not written", async () => {
      new Watermarks(kind).add({ id: RULE_ID, ungrouped: true }, at("10:01"));
      serveTraffic(kind, [
        { minute: at("10:02"), service: "checkout", errors: 50, requests: 200 },
      ]);

      await runTick(kind);

      expect(
        written(kind).map((point: WrittenPoint) => {
          return [point.time, point.value];
        }),
      ).toEqual([[rowTime("10:02"), 25]]);
    });

    test("a grouped rule writes nothing for a minute with no data", async () => {
      new Watermarks(kind).add({ id: RULE_ID }, at("10:01"));
      serveTraffic(kind, [
        { minute: at("10:03"), service: "checkout", errors: 1, requests: 50 },
      ]);

      await runTick(kind);

      expect(
        written(kind).map((point: WrittenPoint) => {
          return [point.time, point.service, point.value];
        }),
      ).toEqual([[rowTime("10:03"), "checkout", 2]]);
    });

    test("an average with no group-by writes nothing for an empty minute, never a made-up 0 (#12648)", async () => {
      new Watermarks(kind).add(
        { id: RULE_ID, ungrouped: true, averaged: true, expression: "A" },
        at("10:01"),
      );
      serveTraffic(kind, [
        { minute: at("10:02"), service: "checkout", errors: 4, requests: 100 },
      ]);

      await runTick(kind);

      // The window was computed - minutes 10:01 to 10:04 - and only 10:02 had data.
      expect(sourceQueries()).toHaveLength(2);
      expect(
        written(kind).map((point: WrittenPoint) => {
          return [point.time, point.service, point.value];
        }),
      ).toEqual([[rowTime("10:02"), undefined, 4]]);
    });

    test("an expression over averages has no value for an empty minute either", async () => {
      new Watermarks(kind).add(
        { id: RULE_ID, ungrouped: true, averaged: true, expression: "A + B" },
        at("10:01"),
      );
      serveTraffic(kind, [
        { minute: at("10:03"), service: "checkout", errors: 1, requests: 50 },
      ]);

      await runTick(kind);

      expect(
        written(kind).map((point: WrittenPoint) => {
          return [point.time, point.value];
        }),
      ).toEqual([[rowTime("10:03"), 51]]);
    });

    test("a value ClickHouse answers as null is no value, never 0, even for a sum (#12648)", async () => {
      new Watermarks(kind).add(
        { id: RULE_ID, ungrouped: true, expression: "A" },
        at("10:01"),
      );
      const bucketOf: (hourAndMinute: string) => number = (
        hourAndMinute: string,
      ): number => {
        return at(hourAndMinute).getTime() / 1000;
      };
      // An aggregation over NaN, which ClickHouse's JSON writes as null, and a number.
      executeQuery.mockResolvedValue({
        json: async (): Promise<{ data: Array<JSONObject> }> => {
          return {
            data: [
              { bucket: bucketOf("10:02"), groupKey: "", value: null },
              { bucket: bucketOf("10:03"), groupKey: "", value: 5 },
            ],
          };
        },
      });

      await runTick(kind);

      // 10:02 answered null: no value. The minutes with no row sum to 0.
      expect(
        written(kind).map((point: WrittenPoint) => {
          return [point.time, point.value];
        }),
      ).toEqual([
        [rowTime("10:01"), 0],
        [rowTime("10:03"), 5],
        [rowTime("10:04"), 0],
      ]);
    });
  });
});
