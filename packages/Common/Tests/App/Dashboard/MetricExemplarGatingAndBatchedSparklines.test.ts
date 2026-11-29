import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import MetricUtil from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics";
import ExemplarPoint from "../../../UI/Components/Charts/Types/ExemplarPoint";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import { MetricService } from "../../../Server/Services/MetricService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import { JSONObject } from "../../../Types/JSON";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import ObjectID from "../../../Types/ObjectID";
import getJestMockFunction, { MockFunction } from "../../MockType";

const aggregateMock: MockFunction = getJestMockFunction();
const analyticsGetListMock: MockFunction = getJestMockFunction();
const apiPostMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      aggregate: (...args: Array<unknown>) => {
        return aggregateMock(...args);
      },
      getList: (...args: Array<unknown>) => {
        return analyticsGetListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>) => {
        return apiPostMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: () => {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID("10000000-0000-4000-8000-000000000009");
      },
    },
  };
});

const START: Date = new Date("2026-10-15T10:00:00.000Z");
const END: Date = new Date("2026-10-15T11:00:00.000Z");

beforeEach(() => {
  aggregateMock.mockReset();
  analyticsGetListMock.mockReset();
  apiPostMock.mockReset();
  MetricUtil.clearExemplarCache();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("MetricUtil.fetchSparklineAggregates batching", () => {
  test("batches 25 metrics with the same aggregation into ONE grouped query and splits rows back by metric name", async () => {
    const metricNames: Array<string> = Array.from(
      { length: 25 },
      (_v: unknown, idx: number): string => {
        return `sys.metric.${idx}`;
      },
    );

    aggregateMock.mockImplementation(async () => {
      return {
        data: [
          { timestamp: START, value: 10, name: "sys.metric.0" },
          { timestamp: END, value: 20, name: "sys.metric.0" },
          { timestamp: START, value: 99, name: "sys.metric.17" },
        ],
      };
    });

    const results: Map<string, AggregatedResult> =
      await MetricUtil.fetchSparklineAggregates({
        metricNames,
        startAndEndDate: new InBetween<Date>(START, END),
      });

    expect(aggregateMock).toHaveBeenCalledTimes(1);
    const callArg: { aggregateBy: Record<string, unknown> } = aggregateMock.mock
      .calls[0]![0] as { aggregateBy: Record<string, unknown> };
    const query: Record<string, unknown> = callArg.aggregateBy[
      "query"
    ] as Record<string, unknown>;
    expect(query["name"]).toBeInstanceOf(Includes);
    expect((query["name"] as Includes).values).toHaveLength(25);
    expect(callArg.aggregateBy["groupBy"]).toEqual({ name: true });

    expect(results.size).toBe(25);
    expect(results.get("sys.metric.0")!.data).toHaveLength(2);
    expect(results.get("sys.metric.17")!.data).toHaveLength(1);
    expect(results.get("sys.metric.5")!.data).toEqual([]);
  });

  test("groups mixed aggregation types into one batched query per aggregation type", async () => {
    aggregateMock.mockImplementation(async () => {
      return { data: [] };
    });

    await MetricUtil.fetchSparklineAggregates({
      metricNames: ["sum.a", "sum.b", "avg.c"],
      startAndEndDate: new InBetween<Date>(START, END),
      getAggregationType: (name: string): MetricsAggregationType => {
        return name.startsWith("sum.")
          ? MetricsAggregationType.Sum
          : MetricsAggregationType.Avg;
      },
    });

    expect(aggregateMock).toHaveBeenCalledTimes(2);
    const calls: Array<{ aggregateBy: Record<string, unknown> }> =
      aggregateMock.mock.calls.map((c: Array<unknown>) => {
        return c[0] as { aggregateBy: Record<string, unknown> };
      });
    const sumCall: { aggregateBy: Record<string, unknown> } = calls.find(
      (c: { aggregateBy: Record<string, unknown> }): boolean => {
        return c.aggregateBy["aggregationType"] === MetricsAggregationType.Sum;
      },
    )!;
    const avgCall: { aggregateBy: Record<string, unknown> } = calls.find(
      (c: { aggregateBy: Record<string, unknown> }): boolean => {
        return c.aggregateBy["aggregationType"] === MetricsAggregationType.Avg;
      },
    )!;

    expect(
      (sumCall.aggregateBy["query"] as Record<string, unknown>)["name"],
    ).toBeInstanceOf(Includes);
    expect(sumCall.aggregateBy["groupBy"]).toEqual({ name: true });
    // Single metric in the Avg group stays ungrouped to hit single-metric cache.
    expect(
      (avgCall.aggregateBy["query"] as Record<string, unknown>)["name"],
    ).toBe("avg.c");
    expect(avgCall.aggregateBy["groupBy"]).toBeUndefined();
  });
});

describe("Exemplar negative caching and batched availability check", () => {
  test("MetricUtil.fetchExemplars negatively caches empty results across snapped 60s window jitter", async () => {
    analyticsGetListMock.mockImplementation(async () => {
      return { data: [], count: 0, skip: 0, limit: 50 };
    });

    const first: Array<ExemplarPoint> = await MetricUtil.fetchExemplars({
      metricName: "cpu.usage",
      startAndEndDate: new InBetween<Date>(
        new Date("2026-10-15T10:00:05.000Z"),
        new Date("2026-10-15T11:00:05.000Z"),
      ),
    });
    const second: Array<ExemplarPoint> = await MetricUtil.fetchExemplars({
      metricName: "cpu.usage",
      startAndEndDate: new InBetween<Date>(
        new Date("2026-10-15T10:00:35.000Z"),
        new Date("2026-10-15T11:00:35.000Z"),
      ),
    });

    expect(first).toEqual([]);
    expect(second).toEqual([]);
    expect(analyticsGetListMock).toHaveBeenCalledTimes(1);
  });

  test("MetricUtil.checkMetricsHaveExemplars caches per-metric availability for 5 minutes", async () => {
    apiPostMock.mockImplementation(async () => {
      return {
        data: {
          hasExemplars: {
            "http.server.duration": true,
            "system.cpu.utilization": false,
          },
        },
      };
    });

    const first: Record<string, boolean> | null =
      await MetricUtil.checkMetricsHaveExemplars({
        metricNames: ["http.server.duration", "system.cpu.utilization"],
        startAndEndDate: new InBetween<Date>(START, END),
      });
    const second: Record<string, boolean> | null =
      await MetricUtil.checkMetricsHaveExemplars({
        metricNames: ["system.cpu.utilization"],
        startAndEndDate: new InBetween<Date>(
          new Date(START.getTime() + 30_000),
          new Date(END.getTime() + 30_000),
        ),
      });

    expect(first).toEqual({
      "http.server.duration": true,
      "system.cpu.utilization": false,
    });
    expect(second).toEqual({ "system.cpu.utilization": false });
    expect(apiPostMock).toHaveBeenCalledTimes(1);
  });

  test("MetricService.checkMetricsHaveExemplars executes one bounded DISTINCT query and caches results in Redis", async () => {
    const store: Map<string, JSONObject> = new Map();
    jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockImplementation(async (ns: string, key: string) => {
        return store.get(`${ns}:${key}`) || null;
      });
    jest
      .spyOn(GlobalCache, "setJSON")
      .mockImplementation(
        async (ns: string, key: string, value: JSONObject) => {
          store.set(`${ns}:${key}`, value);
        },
      );

    const service: MetricService = new MetricService();
    const captured: Array<Statement> = [];
    jest
      .spyOn(
        service as unknown as {
          executeQuery: (s: Statement) => Promise<unknown>;
        },
        "executeQuery",
      )
      .mockImplementation(async (statement: Statement) => {
        captured.push(statement);
        return {
          json: async () => {
            return { data: [{ name: "http.server.duration" }] };
          },
        };
      });

    const projectId: ObjectID = ObjectID.generate();
    const first: Record<string, boolean> =
      await service.checkMetricsHaveExemplars({
        projectId,
        metricNames: ["http.server.duration", "system.cpu.utilization"],
        startTime: START,
        endTime: END,
      });
    const second: Record<string, boolean> =
      await service.checkMetricsHaveExemplars({
        projectId,
        metricNames: ["http.server.duration", "system.cpu.utilization"],
        startTime: new Date(START.getTime() + 60_000),
        endTime: new Date(END.getTime() + 60_000),
      });

    expect(captured).toHaveLength(1);
    expect(captured[0]!.query).toContain("SELECT DISTINCT name FROM");
    expect(captured[0]!.query).toContain("AND traceId != ''");
    expect(captured[0]!.query).toContain("max_execution_time = 5");
    expect(captured[0]!.query).toContain("timeout_overflow_mode = 'break'");
    expect(first).toEqual({
      "http.server.duration": true,
      "system.cpu.utilization": false,
    });
    expect(second).toEqual(first);
  });
});
