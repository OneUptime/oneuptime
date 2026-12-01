import EvaluateOverTime, {
  OverTimeCriteriaValue,
  OverTimeEvaluation,
  OverTimeEvaluationStatus,
} from "../../../../../Server/Utils/Monitor/Criteria/EvaluateOverTime";
import MetricService, {
  MonitorWindowAggregate,
} from "../../../../../Server/Services/MetricService";
import { JSONObject } from "../../../../../Types/JSON";
import Metric from "../../../../../Models/AnalyticsModels/Metric";
import { aggregateSamplesInMemory } from "./MonitorWindowAggregateTestHelper";
import MonitorMetricType from "../../../../../Types/Monitor/MonitorMetricType";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
} from "../../../../../Types/Monitor/CriteriaFilter";
import ObjectID from "../../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Everything here is anchored to a fixed "now" so the window arithmetic -
 * which is the whole point of these tests - never depends on the wall clock.
 */
const NOW: Date = new Date("2026-08-20T12:00:00.000Z");

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);

/** A Metric row as the analytics layer hands it back. */
function sample(input: { value: number; minutesAgo: number }): Metric {
  const metric: Metric = new Metric();
  metric.value = input.value;
  metric.time = new Date(NOW.getTime() - input.minutesAgo * 60 * 1000);
  return metric;
}

/**
 * A run of samples one per minute ending at `now`, oldest first.
 * `values[0]` is the oldest.
 */
function everyMinute(values: Array<number>): Array<Metric> {
  return values.map((value: number, index: number) => {
    return sample({
      value: value,
      minutesAgo: values.length - 1 - index,
    });
  });
}

function criteria(overrides: Partial<CriteriaFilter> = {}): CriteriaFilter {
  return {
    checkOn: CheckOn.ResponseStatusCode,
    filterType: FilterType.NotEqualTo,
    value: 200,
    evaluateOverTime: true,
    evaluateOverTimeOptions: {
      timeValueInMinutes: 5,
      evaluateOverTimeType: EvaluateOverTimeType.AllValues,
    },
    ...overrides,
  };
}

/*
 * Probe CheckOns that write into the shared 1 / 0 online series instead of a
 * series of their own.
 */
const SHARED_ONLINE_SERIES_CHECK_ONS: Array<CheckOn> = [
  CheckOn.DnsIsOnline,
  CheckOn.SnmpIsOnline,
  CheckOn.ExternalStatusPageIsOnline,
  CheckOn.DatabaseIsOnline,
];

/*
 * Every CheckOn that evaluates over time against a 1 / 0 series.
 * CompareCriteria.isTrue / isFalse match only real booleans, so the window
 * and the Treat As Zero substitute must both come back as booleans for
 * each of these.
 */
const BOOLEAN_SERIES_CHECK_ONS: Array<CheckOn> = [
  CheckOn.IsOnline,
  ...SHARED_ONLINE_SERIES_CHECK_ONS,
];

/*
 * The window aggregate read (MetricService.aggregateMonitorWindow) is stubbed
 * in memory rather than through a typed spy so every read it is asked for can
 * be asserted on directly.
 */
type WindowRead = Parameters<typeof MetricService.aggregateMonitorWindow>[0];

let findByCalls: Array<WindowRead> = [];
let findByResult: Array<Metric> = [];
let findByError: Error | null = null;

function mockSamples(metrics: Array<Metric>): void {
  findByResult = metrics;
}

function lastRead(): WindowRead {
  return findByCalls[0]!;
}

function evaluate(input: {
  criteriaFilter: CriteriaFilter;
  monitoringInterval?: string | undefined;
  miscData?: JSONObject | undefined;
}): Promise<OverTimeEvaluation> {
  return EvaluateOverTime.evaluateOverTime({
    projectId: PROJECT_ID,
    monitorId: MONITOR_ID,
    criteriaFilter: input.criteriaFilter,
    monitoringInterval: input.monitoringInterval,
    miscData: input.miscData,
  });
}

describe("EvaluateOverTime", () => {
  beforeEach(() => {
    jest.useFakeTimers();
    jest.setSystemTime(NOW);

    findByCalls = [];
    findByResult = [];
    findByError = null;

    jest
      .spyOn(MetricService, "aggregateMonitorWindow")
      .mockImplementation(
        (read: WindowRead): Promise<MonitorWindowAggregate> => {
          findByCalls.push(read);

          if (findByError) {
            return Promise.reject(findByError);
          }

          return Promise.resolve(aggregateSamplesInMemory(findByResult, read));
        },
      );
  });

  afterEach(() => {
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  describe("when the filter does not evaluate over time", () => {
    test("reports NotConfigured when evaluateOverTime is false", async () => {
      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({ evaluateOverTime: false }),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.NotConfigured);
      expect(findByCalls).toHaveLength(0);
    });

    test("reports NotConfigured when the options are missing", async () => {
      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({ evaluateOverTimeOptions: undefined }),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.NotConfigured);
      expect(findByCalls).toHaveLength(0);
    });
  });

  describe("query shape", () => {
    test("scopes the window, the project, the monitor and the series", async () => {
      mockSamples(everyMinute([200, 200, 200, 200, 200]));

      await evaluate({ criteriaFilter: criteria() });

      expect(findByCalls).toHaveLength(1);

      const read: WindowRead = lastRead();

      expect(read.projectId).toBe(PROJECT_ID);
      expect(read.monitorId).toBe(MONITOR_ID);
      expect(read.metricName).toBe(MonitorMetricType.ResponseStatusCode);
      expect(read.windowStart.toISOString()).toBe("2026-08-20T11:55:00.000Z");
      expect(read.windowEnd.toISOString()).toBe(NOW.toISOString());
    });

    /*
     * Aggregated in ClickHouse SQL (MetricService.aggregateMonitorWindow) so
     * no raw rows are transferred into Node.js (#10823, #11746).
     */
    test("pushes window aggregation into ClickHouse with equality condition", async () => {
      mockSamples(everyMinute([200]));

      await evaluate({ criteriaFilter: criteria() });

      const read: WindowRead = lastRead();

      expect(read.condition).toEqual({ comparison: "ne", threshold: 200 });
      expect(read.includeWidestGap).toBe(true);
    });

    test("passes misc data through as an attribute filter", async () => {
      mockSamples(everyMinute([10]));

      await evaluate({
        criteriaFilter: criteria({ checkOn: CheckOn.DiskUsagePercent }),
        miscData: { diskPath: "/var" },
      });

      expect(lastRead().attributes).toEqual({ diskPath: "/var" });
    });

    test("reads misc data's numbers and yes-or-no values as their text", async () => {
      mockSamples(everyMinute([10]));

      await evaluate({
        criteriaFilter: criteria({ checkOn: CheckOn.DiskUsagePercent }),
        miscData: { diskPath: "/var", partition: 2, mounted: true },
      });

      expect(lastRead().attributes).toEqual({
        diskPath: "/var",
        partition: "2",
        mounted: "true",
      });
    });

    test("a misc data value of none filters nothing", async () => {
      mockSamples(everyMinute([10]));

      await evaluate({
        criteriaFilter: criteria({ checkOn: CheckOn.DiskUsagePercent }),
        miscData: { diskPath: null, other: undefined } as unknown as JSONObject,
      });

      expect(lastRead().attributes).toEqual({});
    });

    /*
     * A value the read cannot filter by - an object - is refused, never
     * read as its text ("[object Object]"), which would match no row and
     * silence the filter.
     */
    test("a misc data value that is no attribute value is a read error", async () => {
      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({ checkOn: CheckOn.DiskUsagePercent }),
        miscData: { diskPath: { nested: "/var" } } as unknown as JSONObject,
      });

      expect(findByCalls).toHaveLength(0);
      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
      expect(result.isReadError).toBe(true);
    });
  });

  describe("CheckOns that no series records", () => {
    /*
     * These used to throw inside a try/catch that reset the value to
     * undefined, which sent the evaluator down its instantaneous fallback -
     * an over-time filter that quietly was not one.
     */
    test("reports Unsupported instead of throwing", async () => {
      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({ checkOn: CheckOn.ResponseBody }),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Unsupported);
      expect(findByCalls).toHaveLength(0);
    });

    test("neither do incoming requests or SNMP OID existence", async () => {
      for (const checkOn of [CheckOn.IncomingRequest, CheckOn.SnmpOidExists]) {
        const result: OverTimeEvaluation = await evaluate({
          criteriaFilter: criteria({ checkOn: checkOn }),
        });

        expect(result.status).toBe(OverTimeEvaluationStatus.Unsupported);
      }

      expect(findByCalls).toHaveLength(0);
    });

    test("Is Request Timeout has no series of its own", async () => {
      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({ checkOn: CheckOn.IsRequestTimeout }),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Unsupported);
    });
  });

  describe("CheckOns that share the generic probe series", () => {
    /*
     * DNS / SNMP / External Status Page probes write into the shared online
     * and response-time series. Their CheckOns had no entry in the metric
     * map at all, so "evaluate over time" was a no-op for every one of them.
     *
     * Database Is Online reads the same online series. It was mapped to it,
     * but its samples came back as raw 0 / 1, which no True / False filter
     * ever matches.
     */
    for (const checkOn of SHARED_ONLINE_SERIES_CHECK_ONS) {
      test(`${checkOn} reads the online series`, async () => {
        mockSamples(everyMinute([0, 0, 0, 0, 0]));

        const result: OverTimeEvaluation = await evaluate({
          criteriaFilter: criteria({
            checkOn: checkOn,
            filterType: FilterType.False,
            value: undefined,
          }),
        });

        expect(lastRead().metricName).toBe(MonitorMetricType.IsOnline);
        expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
        // 0 maps to false for online-style series (compact representative array).
        expect(result.value).toEqual([false]);
        expect(result.sampleCount).toBe(5);
      });
    }

    const responseTimeCheckOns: Array<CheckOn> = [
      CheckOn.DnsResponseTime,
      CheckOn.SnmpResponseTime,
      CheckOn.ExternalStatusPageResponseTime,
    ];

    for (const checkOn of responseTimeCheckOns) {
      test(`${checkOn} reads the response time series`, async () => {
        mockSamples(everyMinute([10, 20, 30, 40, 50]));

        const result: OverTimeEvaluation = await evaluate({
          criteriaFilter: criteria({ checkOn: checkOn }),
        });

        expect(lastRead().metricName).toBe(MonitorMetricType.ResponseTime);
        expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
        expect(result.value).toEqual([10, 50]);
        expect(result.sampleCount).toBe(5);
      });
    }
  });

  describe("empty and unreadable windows", () => {
    test("an empty window is InsufficientData, not an empty array", async () => {
      mockSamples([]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
      expect(result.sampleCount).toBe(0);
      expect(result.isReadError).toBe(false);
      expect(result.noDataReason).toContain("No data was recorded");
    });

    test("a failed read is InsufficientData and is flagged as an error", async () => {
      findByError = new Error("clickhouse unavailable");

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
      expect(result.isReadError).toBe(true);
    });

    /*
     * The dashboard persists the window dropdown's STRING value while
     * Terraform and the API send a number - both must behave the same.
     */
    test("accepts a window length that arrives as a string", async () => {
      mockSamples(everyMinute([404, 404, 404, 404, 404]));

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          evaluateOverTimeOptions: {
            timeValueInMinutes: "5" as unknown as number,
            evaluateOverTimeType: EvaluateOverTimeType.AllValues,
          },
        }),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);

      expect(lastRead().windowStart.toISOString()).toBe(
        "2026-08-20T11:55:00.000Z",
      );
    });

    test("an unparseable window length cannot be evaluated", async () => {
      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          evaluateOverTimeOptions: {
            timeValueInMinutes: "not-a-number" as unknown as number,
            evaluateOverTimeType: EvaluateOverTimeType.AllValues,
          },
        }),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
      expect(findByCalls).toHaveLength(0);
    });

    test("a window of zero minutes cannot be evaluated", async () => {
      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          evaluateOverTimeOptions: {
            timeValueInMinutes: 0,
            evaluateOverTimeType: EvaluateOverTimeType.AllValues,
          },
        }),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
      expect(findByCalls).toHaveLength(0);
    });

    test("rows with no value are dropped", async () => {
      const withoutValue: Metric = new Metric();
      withoutValue.time = NOW;

      mockSamples([...everyMinute([200, 200, 200, 200, 200]), withoutValue]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
      });

      expect(result.sampleCount).toBe(5);
    });
  });

  describe("All Values needs the window to actually be covered", () => {
    /*
     * This is the bug from #2321. Array.every() is trivially true on a
     * single element, so one bad probe satisfied "all values over the last
     * five minutes" - on a brand new monitor, or any time the window had not
     * filled up.
     */
    test("a single sample cannot satisfy a five minute window", async () => {
      mockSamples([sample({ value: 404, minutesAgo: 0 })]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
      expect(result.sampleCount).toBe(1);
      expect(result.noDataReason).toContain("not enough to cover");
    });

    test("a partially filled window cannot satisfy it either", async () => {
      mockSamples([
        sample({ value: 404, minutesAgo: 1 }),
        sample({ value: 404, minutesAgo: 0 }),
      ]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
    });

    test("a fully covered window evaluates", async () => {
      mockSamples(everyMinute([404, 404, 404, 404, 404]));

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
      expect(result.value).toEqual([404]);
      expect(result.sampleCount).toBe(5);
    });

    /*
     * A monitor polled once every five minutes can only ever put one sample
     * in a five minute window, so that one sample IS the whole window.
     */
    test("one sample covers the window when the monitor polls that slowly", async () => {
      mockSamples([sample({ value: 404, minutesAgo: 0 })]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "*/5 * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
    });

    test("tolerates a probe skipping a beat at the start of the window", async () => {
      /*
       * Oldest sample sits 1.5 intervals into the window, which is the
       * documented jitter allowance - still covered.
       */
      mockSamples([
        sample({ value: 404, minutesAgo: 3.5 }),
        sample({ value: 404, minutesAgo: 2 }),
        sample({ value: 404, minutesAgo: 1 }),
        sample({ value: 404, minutesAgo: 0 }),
      ]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
    });

    test("rejects a gap wider than the jitter allowance", async () => {
      mockSamples([
        sample({ value: 404, minutesAgo: 3.4 }),
        sample({ value: 404, minutesAgo: 2 }),
        sample({ value: 404, minutesAgo: 1 }),
        sample({ value: 404, minutesAgo: 0 }),
      ]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
    });

    /*
     * Coverage has two edges. Samples that stop part way through the window
     * say nothing about the minutes since, so they must not satisfy
     * "all values over the last N minutes" either.
     */
    test("rejects a window whose samples stopped part way through", async () => {
      mockSamples([
        sample({ value: 404, minutesAgo: 4 }),
        sample({ value: 404, minutesAgo: 3 }),
        sample({ value: 404, minutesAgo: 2 }),
      ]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
    });

    /*
     * Metric writes are not synchronous, so the newest sample can lag the
     * check that produced it. One interval of lag must not stall the filter.
     */
    test("tolerates the newest sample lagging by one interval", async () => {
      mockSamples([
        sample({ value: 404, minutesAgo: 4 }),
        sample({ value: 404, minutesAgo: 3 }),
        sample({ value: 404, minutesAgo: 2 }),
        sample({ value: 404, minutesAgo: 1 }),
      ]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
    });

    test("the trailing tolerance is exactly one and a half intervals", async () => {
      mockSamples([
        sample({ value: 404, minutesAgo: 4 }),
        sample({ value: 404, minutesAgo: 3 }),
        sample({ value: 404, minutesAgo: 1.5 }),
      ]);

      const onTheBoundary: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(onTheBoundary.status).toBe(OverTimeEvaluationStatus.Evaluated);

      mockSamples([
        sample({ value: 404, minutesAgo: 4 }),
        sample({ value: 404, minutesAgo: 3 }),
        sample({ value: 404, minutesAgo: 1.6 }),
      ]);

      const pastTheBoundary: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(pastTheBoundary.status).toBe(
        OverTimeEvaluationStatus.InsufficientData,
      );
    });

    /*
     * A probe's clock running slightly ahead of ours dates a sample in the
     * future. That is still fresh data, not a gap.
     */
    test("a sample dated slightly in the future does not break coverage", async () => {
      mockSamples([
        sample({ value: 404, minutesAgo: 4 }),
        sample({ value: 404, minutesAgo: 3 }),
        sample({ value: 404, minutesAgo: 2 }),
        sample({ value: 404, minutesAgo: 1 }),
        sample({ value: 404, minutesAgo: -0.5 }),
      ]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
    });

    /*
     * A cadence LABEL is not a cron, but it is not unreadable either: "Every
     * 5 minutes" is what this repo's own Terraform examples used to write, and
     * 1fd4dc1542 taught the evaluator to read it through
     * MonitoringIntervalUtil rather than shrugging and guessing from the data.
     * A monitor that says five minutes is covered by one sample in a
     * five-minute window, so this evaluates instead of reporting a gap.
     */
    test("a cadence label is read as a schedule, not treated as unknown", async () => {
      mockSamples([sample({ value: 404, minutesAgo: 0 })]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "Every 5 minutes",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
    });

    /*
     * The original point of the case above, which still stands for a value
     * NOTHING can read: neither the label grammar nor cron-parser makes sense
     * of it, so it must not be trusted as a cadence - the samples themselves
     * are the only evidence left, and one of them does not cover the window.
     */
    test("a schedule nothing can read falls back to the sampled cadence", async () => {
      mockSamples([sample({ value: 404, minutesAgo: 0 })]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "whenever it feels like it",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
    });

    test("infers the cadence from the samples when no schedule is configured", async () => {
      mockSamples(everyMinute([404, 404, 404, 404, 404]));

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
    });

    test("a lone sample with no schedule cannot cover the window", async () => {
      mockSamples([sample({ value: 404, minutesAgo: 0 })]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
    });

    /*
     * Several probes write into the same series, so samples interleave and
     * the window holds many more rows than one per interval. That must not
     * be mistaken for a gap.
     */
    test("handles several probes writing into the same series", async () => {
      const metrics: Array<Metric> = [];

      for (let minutesAgo: number = 4; minutesAgo >= 0; minutesAgo--) {
        metrics.push(sample({ value: 404, minutesAgo: minutesAgo }));
        metrics.push(sample({ value: 404, minutesAgo: minutesAgo - 0.1 }));
        metrics.push(sample({ value: 404, minutesAgo: minutesAgo - 0.2 }));
      }

      mockSamples(metrics);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
      expect(result.sampleCount).toBe(15);
    });

    test("rows arriving out of order are still judged correctly", async () => {
      mockSamples([
        sample({ value: 404, minutesAgo: 0 }),
        sample({ value: 404, minutesAgo: 4 }),
        sample({ value: 404, minutesAgo: 2 }),
        sample({ value: 404, minutesAgo: 1 }),
        sample({ value: 404, minutesAgo: 3 }),
      ]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
    });
  });

  describe("evaluation types other than All Values", () => {
    /*
     * "Any Value" is documented to fire on a single breaching sample, so the
     * coverage guard must not touch it.
     */
    test("Any Value evaluates off a single sample", async () => {
      mockSamples([sample({ value: 404, minutesAgo: 0 })]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.AnyValue,
          },
        }),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
      expect(result.value).toEqual([404]);
    });

    test("Any Value is not gated on coverage at all", async () => {
      // Samples cover only the first minute of a five minute window.
      mockSamples([
        sample({ value: 404, minutesAgo: 5 }),
        sample({ value: 404, minutesAgo: 4.5 }),
      ]);

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.AnyValue,
          },
        }),
        monitoringInterval: "* * * * *",
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
    });

    test("Average aggregates the window", async () => {
      mockSamples(everyMinute([10, 20, 30]));

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          checkOn: CheckOn.ResponseTime,
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.Average,
          },
        }),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
      expect(result.value).toBe(20);
    });

    test("Sum aggregates the window", async () => {
      mockSamples(everyMinute([10, 20, 30]));

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          checkOn: CheckOn.ResponseTime,
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.Sum,
          },
        }),
      });

      expect(result.value).toBe(60);
    });

    test("Maximum Value aggregates the window", async () => {
      mockSamples(everyMinute([10, 90, 30]));

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          checkOn: CheckOn.ResponseTime,
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.MaximumValue,
          },
        }),
      });

      expect(result.value).toBe(90);
    });

    test("Minimum Value aggregates the window", async () => {
      mockSamples(everyMinute([10, 90, 30]));

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          checkOn: CheckOn.ResponseTime,
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.MunimumValue,
          },
        }),
      });

      expect(result.value).toBe(10);
    });

    /*
     * Math.min/max/average over an empty array produce Infinity, -Infinity
     * and NaN. None of those are arrays, so the old empty-window guard never
     * saw them and "Minimum Value greater than <anything>" was a guaranteed
     * false alarm on a monitor with no data. An empty window is now reported
     * before any aggregate is computed.
     */
    test("an empty window never reaches the aggregates", async () => {
      const aggregateTypes: Array<EvaluateOverTimeType> = [
        EvaluateOverTimeType.Average,
        EvaluateOverTimeType.Sum,
        EvaluateOverTimeType.MaximumValue,
        EvaluateOverTimeType.MunimumValue,
      ];

      for (const evaluateOverTimeType of aggregateTypes) {
        mockSamples([]);

        const result: OverTimeEvaluation = await evaluate({
          criteriaFilter: criteria({
            checkOn: CheckOn.ResponseTime,
            evaluateOverTimeOptions: {
              timeValueInMinutes: 5,
              evaluateOverTimeType: evaluateOverTimeType,
            },
          }),
        });

        expect(result.status).toBe(OverTimeEvaluationStatus.InsufficientData);
        expect(result.value).toBeUndefined();
      }
    });

    test("an aggregate of exactly zero is still a real value", async () => {
      mockSamples(everyMinute([0, 0, 0]));

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          checkOn: CheckOn.CPUUsagePercent,
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.Average,
          },
        }),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
      expect(result.value).toBe(0);
    });
  });

  describe("boolean series", () => {
    for (const checkOn of BOOLEAN_SERIES_CHECK_ONS) {
      test(`${checkOn}: 1 becomes true and everything else becomes false`, async () => {
        mockSamples(everyMinute([1, 0, 1, 1, 0]));

        const result: OverTimeEvaluation = await evaluate({
          criteriaFilter: criteria({
            checkOn: checkOn,
            filterType: FilterType.False,
            value: undefined,
          }),
          monitoringInterval: "* * * * *",
        });

        expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
        expect(result.value).toEqual([false, true]);
        expect(result.sampleCount).toBe(5);
      });
    }

    const aggregateTypes: Array<EvaluateOverTimeType> = [
      EvaluateOverTimeType.Average,
      EvaluateOverTimeType.Sum,
      EvaluateOverTimeType.MaximumValue,
      EvaluateOverTimeType.MunimumValue,
    ];

    function booleanCriteria(input: {
      checkOn: CheckOn;
      evaluateOverTimeType: EvaluateOverTimeType;
    }): CriteriaFilter {
      return criteria({
        checkOn: input.checkOn,
        filterType: FilterType.False,
        value: undefined,
        evaluateOverTimeOptions: {
          timeValueInMinutes: 5,
          evaluateOverTimeType: input.evaluateOverTimeType,
        },
      });
    }

    /*
     * An aggregate of a 1/0 window is a number such as 0.6, which neither
     * True nor False matches. Such a filter is judged as All Values instead,
     * so the window comes back as the samples themselves.
     */
    describe.each(BOOLEAN_SERIES_CHECK_ONS)(
      "%s saved with an aggregate",
      (checkOn: CheckOn) => {
        test.each(aggregateTypes)(
          "%s returns the samples rather than a number",
          async (evaluateOverTimeType: EvaluateOverTimeType) => {
            mockSamples(everyMinute([1, 0, 1, 1, 0]));

            const result: OverTimeEvaluation = await evaluate({
              criteriaFilter: booleanCriteria({
                checkOn: checkOn,
                evaluateOverTimeType: evaluateOverTimeType,
              }),
              monitoringInterval: "* * * * *",
            });

            expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
            expect(result.value).toEqual([false, true]);
            expect(result.sampleCount).toBe(5);
          },
        );

        test.each(aggregateTypes)(
          "%s waits for the window to be covered, like All Values",
          async (evaluateOverTimeType: EvaluateOverTimeType) => {
            mockSamples([sample({ value: 0, minutesAgo: 0 })]);

            const result: OverTimeEvaluation = await evaluate({
              criteriaFilter: booleanCriteria({
                checkOn: checkOn,
                evaluateOverTimeType: evaluateOverTimeType,
              }),
              monitoringInterval: "* * * * *",
            });

            expect(result.status).toBe(
              OverTimeEvaluationStatus.InsufficientData,
            );
            expect(result.value).toBeUndefined();
            expect(result.sampleCount).toBe(1);
          },
        );
      },
    );

    test("an aggregate on a numeric series on the same monitor still reduces", async () => {
      mockSamples(everyMinute([10, 20, 30]));

      const result: OverTimeEvaluation = await evaluate({
        criteriaFilter: criteria({
          checkOn: CheckOn.DnsResponseTime,
          filterType: FilterType.GreaterThan,
          value: 15,
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.Average,
          },
        }),
      });

      expect(result.status).toBe(OverTimeEvaluationStatus.Evaluated);
      expect(result.value).toBe(20);
    });
  });

  describe("getOverTimeValueForCriteriaFilter", () => {
    function resolve(input: {
      criteriaFilter: CriteriaFilter;
      monitoringInterval?: string | undefined;
    }): Promise<OverTimeCriteriaValue> {
      return EvaluateOverTime.getOverTimeValueForCriteriaFilter({
        projectId: PROJECT_ID,
        monitorId: MONITOR_ID,
        criteriaFilter: input.criteriaFilter,
        monitoringInterval: input.monitoringInterval,
        // No step: every row of the series, as before #10906.
        stepScope: undefined,
      });
    }

    test("hands back the window when it is usable", async () => {
      mockSamples(everyMinute([404, 404, 404, 404, 404]));

      const result: OverTimeCriteriaValue = await resolve({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.earlyReturn).toBeNull();
      expect(result.value).toEqual([404]);
    });

    test("lets a filter that does not evaluate over time carry on", async () => {
      const result: OverTimeCriteriaValue = await resolve({
        criteriaFilter: criteria({ evaluateOverTime: false }),
      });

      expect(result.earlyReturn).toBeNull();
      expect(result.value).toBeUndefined();
    });

    test("lets a CheckOn with no series carry on with its live value", async () => {
      const result: OverTimeCriteriaValue = await resolve({
        criteriaFilter: criteria({ checkOn: CheckOn.ResponseBody }),
      });

      expect(result.earlyReturn).toBeNull();
      expect(result.value).toBeUndefined();
    });

    test("does not fire by default while the window is still filling", async () => {
      mockSamples([sample({ value: 404, minutesAgo: 0 })]);

      const result: OverTimeCriteriaValue = await resolve({
        criteriaFilter: criteria(),
        monitoringInterval: "* * * * *",
      });

      expect(result.earlyReturn).toEqual({ result: null });
      expect(result.value).toBeUndefined();
    });

    test("Ignore is the default even when nothing was ever recorded", async () => {
      mockSamples([]);

      const result: OverTimeCriteriaValue = await resolve({
        criteriaFilter: criteria(),
      });

      expect(result.earlyReturn).toEqual({ result: null });
    });

    test("Trigger fires with a no-data root cause", async () => {
      mockSamples([]);

      const result: OverTimeCriteriaValue = await resolve({
        criteriaFilter: criteria({
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.AllValues,
            onNoDataPolicy: NoDataPolicy.Trigger,
          },
        }),
      });

      expect(result.earlyReturn?.result).toContain(
        CheckOn.ResponseStatusCode as string,
      );
      expect(result.earlyReturn?.result).toContain("no data");
    });

    test("Treat As Zero substitutes zero for a numeric series", async () => {
      mockSamples([]);

      const result: OverTimeCriteriaValue = await resolve({
        criteriaFilter: criteria({
          checkOn: CheckOn.ResponseTime,
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.AllValues,
            onNoDataPolicy: NoDataPolicy.TreatAsZero,
          },
        }),
      });

      expect(result.earlyReturn).toBeNull();
      expect(result.value).toEqual([0]);
    });

    for (const checkOn of BOOLEAN_SERIES_CHECK_ONS) {
      test(`Treat As Zero substitutes false for ${checkOn}`, async () => {
        mockSamples([]);

        const result: OverTimeCriteriaValue = await resolve({
          criteriaFilter: criteria({
            checkOn: checkOn,
            filterType: FilterType.False,
            value: undefined,
            evaluateOverTimeOptions: {
              timeValueInMinutes: 5,
              evaluateOverTimeType: EvaluateOverTimeType.AllValues,
              onNoDataPolicy: NoDataPolicy.TreatAsZero,
            },
          }),
        });

        expect(result.earlyReturn).toBeNull();
        expect(result.value).toEqual([false]);
      });
    }

    /*
     * A metric store we could not read tells us nothing about the monitor.
     * Reporting that as a breach would turn every ClickHouse hiccup into an
     * incident, so Trigger is deliberately not honoured here.
     */
    test("a read failure is not substituted with zero either", async () => {
      findByError = new Error("clickhouse unavailable");

      const result: OverTimeCriteriaValue = await resolve({
        criteriaFilter: criteria({
          checkOn: CheckOn.ResponseTime,
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.AllValues,
            onNoDataPolicy: NoDataPolicy.TreatAsZero,
          },
        }),
      });

      expect(result.earlyReturn).toEqual({ result: null });
      expect(result.value).toBeUndefined();
    });

    test("a read failure never fires, even under the Trigger policy", async () => {
      findByError = new Error("clickhouse unavailable");

      const result: OverTimeCriteriaValue = await resolve({
        criteriaFilter: criteria({
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.AllValues,
            onNoDataPolicy: NoDataPolicy.Trigger,
          },
        }),
      });

      expect(result.earlyReturn).toEqual({ result: null });
    });
  });
});
