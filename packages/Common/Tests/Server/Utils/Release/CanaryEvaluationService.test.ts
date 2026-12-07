import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";
import { Results } from "../../../../Server/Services/AnalyticsDatabaseService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../../../Server/Services/ExceptionInstanceService";
import MetricService from "../../../../Server/Services/MetricService";
import SpanService from "../../../../Server/Services/SpanService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import CanaryEvaluationService, {
  CANARY_QUERY_TIME_LIMIT_SECONDS,
  CanaryCohortTelemetryQuery,
  CanaryCustomMetricSpec,
  CanaryEvaluationReport,
  CanaryEvaluationRequest,
  CanaryExceptionCohortSnapshot,
  CanaryMetricCohortSnapshot,
  CanarySpanCohortSnapshot,
  CanaryTelemetryReader,
  ClickHouseCanaryTelemetryReader,
  DEFAULT_CANARY_VERSION_ATTRIBUTE,
  DefaultCanaryMetricId,
  MAX_CANARY_CUSTOM_METRICS,
} from "../../../../Server/Utils/Release/CanaryEvaluationService";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { METRIC_ROW_HAS_RECORDED_VALUE_SQL } from "../../../../Types/AnalyticsDatabase/MetricRecordedValue";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../Types/ObjectID";
import {
  CanaryMetricDirection,
  CanaryMetricEvaluation,
  CanaryMetricStatus,
  CanaryVerdict,
} from "../../../../Utils/Release/CanaryAnalyzer";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";

const PROJECT_ID: ObjectID = new ObjectID(
  "c4000000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "c4000000-0000-4000-8000-000000000099",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "c4000000-0000-4000-8000-000000000002",
);
const START_TIME: Date = new Date("2026-11-10T10:00:00.000Z");
const END_TIME: Date = new Date("2026-11-10T10:15:00.000Z");

function mockQueryResult(rows: Array<Record<string, unknown>>): Results {
  return {
    json: (): Promise<unknown> => {
      return Promise.resolve({ data: rows });
    },
  } as unknown as Results;
}

function drawStandardNormal(random: SeededRandom): number {
  const u1: number = Math.max(1e-12, random());
  const u2: number = random();

  return Math.sqrt(-2 * Math.log(u1)) * Math.cos(2 * Math.PI * u2);
}

function drawNormalSeries(
  random: SeededRandom,
  count: number,
  mean: number,
  stdDev: number,
): Array<number> {
  const out: Array<number> = new Array<number>(count);

  for (let i: number = 0; i < count; i++) {
    out[i] = mean + stdDev * drawStandardNormal(random);
  }

  return out;
}

function makeRequest(
  overrides: Partial<CanaryEvaluationRequest> = {},
): CanaryEvaluationRequest {
  return {
    projectId: PROJECT_ID,
    serviceId: SERVICE_ID,
    baselineVersion: "1.10.0",
    canaryVersion: "1.11.0-canary",
    startTime: START_TIME,
    endTime: END_TIME,
    ...overrides,
  };
}

function makeQuery(
  overrides: Partial<CanaryCohortTelemetryQuery> = {},
): CanaryCohortTelemetryQuery {
  return {
    projectId: PROJECT_ID,
    serviceId: SERVICE_ID,
    baselineVersion: "1.10.0",
    canaryVersion: "1.11.0-canary",
    startTime: START_TIME,
    endTime: END_TIME,
    versionAttributeKey: DEFAULT_CANARY_VERSION_ATTRIBUTE,
    bucketSizeInSeconds: 30,
    ...overrides,
  };
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("CanaryEvaluationService - validation and adaptive bucketing", () => {
  test("resolves sensible adaptive bucket widths across short and long windows", () => {
    expect(
      CanaryEvaluationService.resolveBucketSizeInSeconds(
        new Date("2026-11-10T10:00:00.000Z"),
        new Date("2026-11-10T10:01:00.000Z"),
      ),
    ).toBe(5); // 1 min -> min 5s (12 buckets)

    expect(
      CanaryEvaluationService.resolveBucketSizeInSeconds(
        new Date("2026-11-10T10:00:00.000Z"),
        new Date("2026-11-10T10:15:00.000Z"),
      ),
    ).toBe(30); // 15 min -> 30s (30 buckets)

    expect(
      CanaryEvaluationService.resolveBucketSizeInSeconds(
        new Date("2026-11-10T10:00:00.000Z"),
        new Date("2026-11-10T16:00:00.000Z"),
      ),
    ).toBe(300); // 6h -> capped at 300s

    expect(
      CanaryEvaluationService.resolveBucketSizeInSeconds(
        START_TIME,
        END_TIME,
        60,
      ),
    ).toBe(60);
  });

  test("rejects invalid versions, windows, bucket sizes, attribute keys, and duplicate/excess custom metrics", () => {
    expect(() => {
      CanaryEvaluationService.validateRequest(
        makeRequest({ baselineVersion: "   " }),
      );
    }).toThrow(BadDataException);

    expect(() => {
      CanaryEvaluationService.validateRequest(
        makeRequest({ baselineVersion: "1.0.0", canaryVersion: "1.0.0" }),
      );
    }).toThrow("The baseline and the canary are the same version.");

    expect(() => {
      CanaryEvaluationService.validateRequest(
        makeRequest({ startTime: END_TIME, endTime: START_TIME }),
      );
    }).toThrow("The evaluation window ends before it starts.");

    expect(() => {
      CanaryEvaluationService.validateRequest(
        makeRequest({
          startTime: new Date("2026-11-10T00:00:00.000Z"),
          endTime: new Date("2026-11-12T00:00:00.000Z"),
        }),
      );
    }).toThrow("cannot exceed 24 hours");

    expect(() => {
      CanaryEvaluationService.validateRequest(
        makeRequest({ bucketSizeInSeconds: 2 }),
      );
    }).toThrow(BadDataException);

    expect(() => {
      CanaryEvaluationService.validateRequest(
        makeRequest({ versionAttributeKey: "bad key; DROP TABLE" }),
      );
    }).toThrow("versionAttributeKey");

    expect(() => {
      CanaryEvaluationService.validateRequest(
        makeRequest({
          customMetrics: [
            {
              id: DefaultCanaryMetricId.ErrorRate,
              name: "Conflict",
              metricName: "custom.metric",
              direction: CanaryMetricDirection.HigherIsWorse,
            },
          ],
        }),
      );
    }).toThrow("Duplicate canary metric id");

    const tooMany: Array<CanaryCustomMetricSpec> = Array.from(
      { length: MAX_CANARY_CUSTOM_METRICS + 1 },
      (_unused: unknown, i: number): CanaryCustomMetricSpec => {
        return {
          id: `custom_${i}`,
          name: `Custom ${i}`,
          metricName: `custom.metric.${i}`,
          direction: CanaryMetricDirection.HigherIsWorse,
        };
      },
    );

    expect(() => {
      CanaryEvaluationService.validateRequest(
        makeRequest({ customMetrics: tooMany }),
      );
    }).toThrow(`At most ${MAX_CANARY_CUSTOM_METRICS}`);

    expect(() => {
      CanaryEvaluationService.validateRequest(
        makeRequest({
          customMetrics: [
            {
              id: "bad_attr",
              name: "Bad Attr",
              metricName: "custom.sli",
              direction: CanaryMetricDirection.HigherIsWorse,
              attributeFilters: { "bad key; --": "value" },
            },
          ],
        }),
      );
    }).toThrow("Invalid attribute filter key");
  });
});

describe("ClickHouseCanaryTelemetryReader - SQL parameterization & tenant isolation", () => {
  test("span cohort query is strictly tenant/service scoped, parameterized, and bounded", () => {
    const injectedVersion: string = "1.11.0' OR 1=1 --";
    const statement: Statement =
      ClickHouseCanaryTelemetryReader.buildSpanCohortStatement(
        makeQuery({ canaryVersion: injectedVersion }),
      );

    const sql: string = statement.query;
    const params: Record<string, unknown> = statement.query_params;
    const paramValues: Array<unknown> = Object.values(params);

    // Table identifier is bound without database prefix.
    expect(paramValues).toContain(AnalyticsTableName.Span);
    expect(paramValues).toContain(PROJECT_ID.toString());
    expect(paramValues).toContain(SERVICE_ID.toString());
    expect(paramValues).not.toContain(OTHER_PROJECT_ID.toString());

    // Malicious version never interpolated directly into SQL text.
    expect(sql).not.toContain("OR 1=1");
    expect(sql).toContain("projectId =");
    expect(sql).toContain("primaryEntityId =");
    expect(sql).toContain("isEntrySpan = 1");
    expect(sql).toContain("retentionDate >= now()");
    expect(sql).toContain(
      `max_execution_time = ${CANARY_QUERY_TIME_LIMIT_SECONDS}`,
    );
    expect(sql).toContain("quantile(0.50)");
    expect(sql).toContain("quantile(0.95)");
    expect(sql).toContain("quantile(0.99)");
  });

  test("exception cohort query enforces original occurrences (EXCEPTION_ORIGINALS_SQL), retention, and tenant scope", () => {
    const defaultStmt: Statement =
      ClickHouseCanaryTelemetryReader.buildExceptionCohortStatement(
        makeQuery(),
      );
    expect(defaultStmt.query).toContain(EXCEPTION_ORIGINALS_SQL);
    expect(defaultStmt.query).toContain("retentionDate >= now()");
    expect(defaultStmt.query).toContain("ifNull(release, '')");
    expect(Object.values(defaultStmt.query_params)).toContain(
      AnalyticsTableName.ExceptionInstance,
    );
    expect(Object.values(defaultStmt.query_params)).toContain(
      PROJECT_ID.toString(),
    );
    expect(Object.values(defaultStmt.query_params)).toContain(
      SERVICE_ID.toString(),
    );

    // Custom cohort attribute does not fall back to the release column.
    const customAttrStmt: Statement =
      ClickHouseCanaryTelemetryReader.buildExceptionCohortStatement(
        makeQuery({ versionAttributeKey: "k8s.pod.labels.track" }),
      );
    expect(customAttrStmt.query).toContain(EXCEPTION_ORIGINALS_SQL);
    expect(customAttrStmt.query).not.toContain("ifNull(release, '')");
    expect(Object.values(customAttrStmt.query_params)).toContain(
      "k8s.pod.labels.track",
    );
  });

  test("metric cohort query enforces METRIC_ROW_HAS_RECORDED_VALUE_SQL, parameterizes filters, and supports aggregations", () => {
    const metricSpec: CanaryCustomMetricSpec = {
      id: "db_pool_wait",
      name: "DB Pool Wait",
      metricName: "db.client.connections.wait_time",
      direction: CanaryMetricDirection.HigherIsWorse,
      aggregation: "p95",
      attributeFilters: {
        "db.system": "postgresql",
        "pool.name": "primary' OR '1'='1",
      },
    };

    const statement: Statement =
      ClickHouseCanaryTelemetryReader.buildMetricCohortStatement({
        ...makeQuery(),
        metricSpec,
      });

    const sql: string = statement.query;
    const paramValues: Array<unknown> = Object.values(statement.query_params);

    expect(sql).toContain(METRIC_ROW_HAS_RECORDED_VALUE_SQL);
    expect(sql).toContain("retentionDate >= now()");
    expect(sql).toContain("quantile(0.95)");
    expect(sql).not.toContain("OR '1'='1");
    expect(paramValues).toContain(AnalyticsTableName.Metric);
    expect(paramValues).toContain(PROJECT_ID.toString());
    expect(paramValues).toContain(SERVICE_ID.toString());
    expect(paramValues).toContain("db.client.connections.wait_time");
    expect(paramValues).toContain("db.system");
    expect(paramValues).toContain("postgresql");
  });

  test("parses ClickHouse rows from SpanService, ExceptionInstanceService, and MetricService into cohort snapshots", async () => {
    const spanSpy: SpyInstance<typeof SpanService.executeQuery> = jest
      .spyOn(SpanService, "executeQuery")
      .mockResolvedValue(
        mockQueryResult([
          {
            cohortVersion: "1.10.0",
            bucketEpoch: 1000,
            spanCount: "100",
            errorSpanCount: "2",
            p50Ms: 20,
            p95Ms: 75,
            p99Ms: 140,
          },
          {
            cohortVersion: "1.11.0-canary",
            bucketEpoch: 1000,
            spanCount: "80",
            errorSpanCount: "120", // exceeds spanCount -> capped at 80
            p50Ms: 25,
            p95Ms: 90,
            p99Ms: 180,
          },
          {
            cohortVersion: "1.9.0-old", // unrelated version ignored
            bucketEpoch: 1000,
            spanCount: "500",
            errorSpanCount: "500",
            p50Ms: 999,
            p95Ms: 999,
            p99Ms: 999,
          },
        ]),
      );

    const exceptionSpy: SpyInstance<
      typeof ExceptionInstanceService.executeQuery
    > = jest.spyOn(ExceptionInstanceService, "executeQuery").mockResolvedValue(
      mockQueryResult([
        { cohortVersion: "1.10.0", exceptionCount: "3" },
        { cohortVersion: "1.11.0-canary", exceptionCount: "17" },
      ]),
    );

    const metricSpy: SpyInstance<typeof MetricService.executeQuery> = jest
      .spyOn(MetricService, "executeQuery")
      .mockResolvedValue(
        mockQueryResult([
          {
            cohortVersion: "1.10.0",
            bucketEpoch: 1000,
            metricPointValue: 0.42,
          },
          {
            cohortVersion: "1.10.0",
            bucketEpoch: 1030,
            metricPointValue: null, // ignored cleanly
          },
          {
            cohortVersion: "1.11.0-canary",
            bucketEpoch: 1000,
            metricPointValue: "0.78",
          },
        ]),
      );

    const reader: ClickHouseCanaryTelemetryReader =
      new ClickHouseCanaryTelemetryReader();
    const query: CanaryCohortTelemetryQuery = makeQuery();

    const spans: CanarySpanCohortSnapshot =
      await reader.readSpanCohortTelemetry(query);
    expect(spans).toEqual({
      baselineTotalSpans: 100,
      baselineErrorSpans: 2,
      canaryTotalSpans: 80,
      canaryErrorSpans: 80,
      baselineP50Ms: [20],
      canaryP50Ms: [25],
      baselineP95Ms: [75],
      canaryP95Ms: [90],
      baselineP99Ms: [140],
      canaryP99Ms: [180],
    });

    const exceptions: CanaryExceptionCohortSnapshot =
      await reader.readExceptionCohortTelemetry(query);
    expect(exceptions).toEqual({
      baselineExceptionCount: 3,
      canaryExceptionCount: 17,
    });

    const metricSnap: CanaryMetricCohortSnapshot =
      await reader.readMetricCohortTelemetry({
        ...query,
        metricSpec: {
          id: "cpu",
          name: "CPU",
          metricName: "process.cpu.utilization",
          direction: CanaryMetricDirection.HigherIsWorse,
        },
      });
    expect(metricSnap).toEqual({
      baselineValues: [0.42],
      canaryValues: [0.78],
    });

    expect(spanSpy).toHaveBeenCalledTimes(1);
    expect(exceptionSpy).toHaveBeenCalledTimes(1);
    expect(metricSpy).toHaveBeenCalledTimes(1);
  });
});

describe("CanaryEvaluationService.evaluate - end-to-end with injectable reader", () => {
  test("passes healthy simultaneous cohorts with saturation & custom SLIs", async () => {
    const random: SeededRandom = seededRandom(1321530);

    const reader: CanaryTelemetryReader = {
      readSpanCohortTelemetry: async (): Promise<CanarySpanCohortSnapshot> => {
        return {
          baselineTotalSpans: 2000,
          baselineErrorSpans: 10,
          canaryTotalSpans: 1800,
          canaryErrorSpans: 9,
          baselineP50Ms: drawNormalSeries(random, 30, 25, 2),
          canaryP50Ms: drawNormalSeries(random, 30, 25, 2),
          baselineP95Ms: drawNormalSeries(random, 30, 80, 5),
          canaryP95Ms: drawNormalSeries(random, 30, 80, 5),
          baselineP99Ms: drawNormalSeries(random, 30, 150, 10),
          canaryP99Ms: drawNormalSeries(random, 30, 150, 10),
        };
      },
      readExceptionCohortTelemetry:
        async (): Promise<CanaryExceptionCohortSnapshot> => {
          return {
            baselineExceptionCount: 4,
            canaryExceptionCount: 4,
          };
        },
      readMetricCohortTelemetry: async (query: {
        metricSpec: CanaryCustomMetricSpec;
      }): Promise<CanaryMetricCohortSnapshot> => {
        if (query.metricSpec.id === "checkout_conversion") {
          return {
            baselineValues: drawNormalSeries(random, 30, 0.85, 0.02),
            canaryValues: drawNormalSeries(random, 30, 0.85, 0.02),
          };
        }

        return {
          baselineValues: drawNormalSeries(random, 30, 0.45, 0.03),
          canaryValues: drawNormalSeries(random, 30, 0.45, 0.03),
        };
      },
    };

    const report: CanaryEvaluationReport =
      await CanaryEvaluationService.evaluate(
        makeRequest({
          includeDefaultSaturationMetrics: true,
          customMetrics: [
            {
              id: "checkout_conversion",
              name: "Checkout Conversion",
              metricName: "checkout.conversion.ratio",
              direction: CanaryMetricDirection.LowerIsWorse,
              weight: 15,
              critical: true,
            },
          ],
        }),
        reader,
      );

    expect(report.projectId).toBe(PROJECT_ID.toString());
    expect(report.serviceId).toBe(SERVICE_ID.toString());
    expect(report.baselineVersion).toBe("1.10.0");
    expect(report.canaryVersion).toBe("1.11.0-canary");
    expect(report.bucketSizeInSeconds).toBe(30);
    expect(report.cohortTraffic).toEqual({
      baselineSpanCount: 2000,
      canarySpanCount: 1800,
      baselineErrorSpanCount: 10,
      canaryErrorSpanCount: 9,
      baselineExceptionCount: 4,
      canaryExceptionCount: 4,
    });
    expect(report.analysis.verdict).toBe(CanaryVerdict.Pass);
    expect(report.analysis.score).toBeGreaterThanOrEqual(75);
    // 5 core + 2 default saturation + 1 custom SLI = 8 metrics
    expect(report.analysis.metrics).toHaveLength(8);
  });

  test("fails fast on critical error rate or exception rate spike in canary cohort", async () => {
    const random: SeededRandom = seededRandom(1321531);

    const errorSpikeReader: CanaryTelemetryReader = {
      readSpanCohortTelemetry: async (): Promise<CanarySpanCohortSnapshot> => {
        return {
          baselineTotalSpans: 1500,
          baselineErrorSpans: 5,
          canaryTotalSpans: 1500,
          canaryErrorSpans: 65,
          baselineP50Ms: drawNormalSeries(random, 30, 25, 2),
          canaryP50Ms: drawNormalSeries(random, 30, 25, 2),
          baselineP95Ms: drawNormalSeries(random, 30, 80, 5),
          canaryP95Ms: drawNormalSeries(random, 30, 80, 5),
          baselineP99Ms: drawNormalSeries(random, 30, 150, 10),
          canaryP99Ms: drawNormalSeries(random, 30, 150, 10),
        };
      },
      readExceptionCohortTelemetry:
        async (): Promise<CanaryExceptionCohortSnapshot> => {
          return {
            baselineExceptionCount: 3,
            canaryExceptionCount: 3,
          };
        },
      readMetricCohortTelemetry:
        async (): Promise<CanaryMetricCohortSnapshot> => {
          return { baselineValues: [], canaryValues: [] };
        },
    };

    const report: CanaryEvaluationReport =
      await CanaryEvaluationService.evaluate(makeRequest(), errorSpikeReader);

    expect(report.analysis.verdict).toBe(CanaryVerdict.Fail);
    expect(report.analysis.score).toBe(0);
    expect(report.analysis.criticalFailures).toEqual([
      DefaultCanaryMetricId.ErrorRate,
    ]);
  });

  test("produces Marginal verdict when non-critical p95 and p99 latencies degrade while error & exception rates pass", async () => {
    const random: SeededRandom = seededRandom(1321532);

    const latencyRegressionReader: CanaryTelemetryReader = {
      readSpanCohortTelemetry: async (): Promise<CanarySpanCohortSnapshot> => {
        return {
          baselineTotalSpans: 1500,
          baselineErrorSpans: 5,
          canaryTotalSpans: 1500,
          canaryErrorSpans: 5,
          baselineP50Ms: drawNormalSeries(random, 30, 25, 2),
          canaryP50Ms: drawNormalSeries(random, 30, 25, 2),
          baselineP95Ms: drawNormalSeries(random, 30, 80, 5),
          canaryP95Ms: drawNormalSeries(random, 30, 160, 8),
          baselineP99Ms: drawNormalSeries(random, 30, 150, 10),
          canaryP99Ms: drawNormalSeries(random, 30, 320, 15),
        };
      },
      readExceptionCohortTelemetry:
        async (): Promise<CanaryExceptionCohortSnapshot> => {
          return {
            baselineExceptionCount: 2,
            canaryExceptionCount: 2,
          };
        },
      readMetricCohortTelemetry:
        async (): Promise<CanaryMetricCohortSnapshot> => {
          return { baselineValues: [], canaryValues: [] };
        },
    };

    const report: CanaryEvaluationReport =
      await CanaryEvaluationService.evaluate(
        makeRequest(),
        latencyRegressionReader,
      );

    // Core weights: error(30) + exception(20) + p50(10) pass = 60; p95(15) + p99(25) degrade = 40.
    expect(report.analysis.score).toBe(60);
    expect(report.analysis.verdict).toBe(CanaryVerdict.Marginal);

    const p99Eval: CanaryMetricEvaluation | undefined =
      report.analysis.metrics.find((m: CanaryMetricEvaluation): boolean => {
        return m.id === DefaultCanaryMetricId.LatencyP99;
      });
    expect(p99Eval?.status).toBe(CanaryMetricStatus.Degraded);
  });

  test("returns InsufficientData on low-traffic canary cohort and honors metricOverrides", async () => {
    let exceptionReads: number = 0;

    const lowTrafficReader: CanaryTelemetryReader = {
      readSpanCohortTelemetry: async (): Promise<CanarySpanCohortSnapshot> => {
        return {
          baselineTotalSpans: 500,
          baselineErrorSpans: 2,
          canaryTotalSpans: 8, // below minSampleSize=30
          canaryErrorSpans: 0,
          baselineP50Ms: [20, 21, 19, 20, 22, 21, 20, 19, 21, 20],
          canaryP50Ms: [20, 21],
          baselineP95Ms: [70, 71, 69, 70, 72, 71, 70, 69, 71, 70],
          canaryP95Ms: [70, 71],
          baselineP99Ms: [120, 121, 119, 120, 122, 121, 120, 119, 121, 120],
          canaryP99Ms: [120, 121],
        };
      },
      readExceptionCohortTelemetry:
        async (): Promise<CanaryExceptionCohortSnapshot> => {
          exceptionReads++;
          return {
            baselineExceptionCount: 0,
            canaryExceptionCount: 0,
          };
        },
      readMetricCohortTelemetry:
        async (): Promise<CanaryMetricCohortSnapshot> => {
          return { baselineValues: [], canaryValues: [] };
        },
    };

    const report: CanaryEvaluationReport =
      await CanaryEvaluationService.evaluate(
        makeRequest({
          metricOverrides: {
            [DefaultCanaryMetricId.ExceptionRate]: { enabled: false },
          },
        }),
        lowTrafficReader,
      );

    expect(exceptionReads).toBe(0);
    expect(report.analysis.verdict).toBe(CanaryVerdict.InsufficientData);
    expect(report.analysis.metrics).toHaveLength(4);
  });

  test("fails closed when telemetry reader throws (never silently passes on ClickHouse outage)", async () => {
    const failingReader: CanaryTelemetryReader = {
      readSpanCohortTelemetry: async (): Promise<CanarySpanCohortSnapshot> => {
        throw new Error("ClickHouse query timed out");
      },
      readExceptionCohortTelemetry:
        async (): Promise<CanaryExceptionCohortSnapshot> => {
          return { baselineExceptionCount: 0, canaryExceptionCount: 0 };
        },
      readMetricCohortTelemetry:
        async (): Promise<CanaryMetricCohortSnapshot> => {
          return { baselineValues: [], canaryValues: [] };
        },
    };

    await expect(
      CanaryEvaluationService.evaluate(makeRequest(), failingReader),
    ).rejects.toThrow("ClickHouse query timed out");
  });
});
