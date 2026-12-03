import LogAggregationService from "../../../Server/Services/LogAggregationService";
import LogDatabaseService from "../../../Server/Services/LogService";
import MetricBaselineService from "../../../Server/Services/MetricBaselineService";
import SpanService from "../../../Server/Services/SpanService";
import TraceAggregationService from "../../../Server/Services/TraceAggregationService";
import {
  getGuardrailTierLimits,
  QueryGuardrailLimits,
} from "../../../Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * THE READS THAT STOP AT THEIR LIMIT CARRY NO ROW CAP (issue #12263).
 *
 * Under read_overflow_mode 'throw', ClickHouse checks max_rows_to_read
 * against every row of the ranges a read opens, not the rows it reads. A
 * read that walks the sort key newest-first and stops at its LIMIT opens the
 * whole window, so a guardrail tier's row cap refused it as soon as the
 * window held more rows than the cap, however few it read. Measured on
 * ClickHouse 26.7 with 520 million spans of one project over 7 days: the
 * Traces explorer's facet sample read 125,000 rows in 15 ms and was refused
 * under the interactive tier's 500 million (the route caught the refusal, so
 * the sidebar showed no facets).
 *
 * These reads keep the tier's byte cap, which ClickHouse checks against the
 * bytes read, and its result cap. The reads that group or count the whole
 * window keep the row cap: ClickHouse's estimate is what they read.
 * ReadLimitsClickhouseIntegration sends both kinds to a server.
 */

type ExecuteQuery = (statement: Statement | string) => Promise<unknown>;

const PROJECT_ID: ObjectID = ObjectID.generate();
const START_TIME: Date = new Date("2026-11-26T00:00:00.000Z");
const END_TIME: Date = new Date("2026-12-03T00:00:00.000Z");

let captured: Array<string> = [];

function capture(service: { executeQuery: ExecuteQuery }): void {
  jest
    .spyOn(service, "executeQuery")
    .mockImplementation(
      async (statement: Statement | string): Promise<never> => {
        captured.push(
          typeof statement === "string" ? statement : statement.query,
        );

        return {
          json: async (): Promise<unknown> => {
            return { data: [] };
          },
        } as never;
      },
    );
}

function expectNoRowCap(query: string, tier: QueryGuardrailLimits): void {
  expect(query).not.toContain("max_rows_to_read");
  expect(query).toContain(`max_bytes_to_read = ${tier.maxBytesToRead}`);
  expect(query).toContain(`max_result_rows = ${tier.maxResultRows}`);
  expect(query).toContain("timeout_overflow_mode = 'throw'");
}

beforeEach(() => {
  captured = [];
  capture(LogDatabaseService as unknown as { executeQuery: ExecuteQuery });
  capture(SpanService as unknown as { executeQuery: ExecuteQuery });
  capture(MetricBaselineService as unknown as { executeQuery: ExecuteQuery });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a read that stops at its LIMIT carries no row cap", () => {
  test("the Traces explorer's facet sample: its newest spans", async () => {
    await TraceAggregationService.getFacetValuesFromSample({
      projectId: PROJECT_ID,
      startTime: START_TIME,
      endTime: END_TIME,
      facetKeys: ["kind", "statusCode"],
    });

    expect(captured).toHaveLength(1);
    expect(captured[0]).toMatch(/ORDER BY startTime DESC LIMIT \{p\d+:Int32\}/);
    expect(captured[0]).not.toContain("GROUP BY");
    expectNoRowCap(captured[0]!, getGuardrailTierLimits("interactive"));
  });

  test("the Logs explorer's export: its newest lines, under the export tier", async () => {
    await LogAggregationService.getExportLogs({
      projectId: PROJECT_ID,
      startTime: START_TIME,
      endTime: END_TIME,
      limit: 10000,
    });

    expect(captured).toHaveLength(1);
    expect(captured[0]).toMatch(/ORDER BY time DESC LIMIT \{p\d+:Int32\}/);
    expectNoRowCap(captured[0]!, getGuardrailTierLimits("export"));
  });

  test("a log line's context: the lines either side of it, in each band", async () => {
    await LogAggregationService.getLogContext({
      projectId: PROJECT_ID,
      primaryEntityId: ObjectID.generate(),
      time: END_TIME,
      logId: "log-1",
      count: 5,
    });

    // Nothing found: every band, both sides.
    expect(captured).toHaveLength(
      LogAggregationService.LOG_CONTEXT_WINDOW_MINUTES.length * 2,
    );

    for (const query of captured) {
      expect(query).toMatch(/ORDER BY time (DESC|ASC) LIMIT \{p\d+:Int32\}/);
      expectNoRowCap(query, getGuardrailTierLimits("interactive"));
    }
  });

  test("whether a metric is a distribution: one row of the hour", async () => {
    await (
      MetricBaselineService as unknown as {
        isDistributionMetric: (data: {
          projectIdStr: string;
          metricNameStr: string;
          hourOfWeek: number;
          judgedDay: string;
        }) => Promise<boolean>;
      }
    ).isDistributionMetric({
      projectIdStr: PROJECT_ID.toString(),
      metricNameStr: "http.server.duration",
      hourOfWeek: 10,
      judgedDay: "2026-12-02",
    });

    expect(captured).toHaveLength(1);
    expect(captured[0]).toMatch(/LIMIT 1\s+SETTINGS/);
    expectNoRowCap(captured[0]!, getGuardrailTierLimits("interactive"));
  });
});

describe("a read of the whole window keeps the tier's row cap", () => {
  test("the Traces explorer's histogram", async () => {
    await TraceAggregationService.getHistogram({
      projectId: PROJECT_ID,
      startTime: START_TIME,
      endTime: END_TIME,
      bucketSizeInMinutes: 60,
    });

    expect(captured).toHaveLength(1);
    expect(captured[0]).toContain("GROUP BY");
    expect(captured[0]).toContain(
      `max_rows_to_read = ${getGuardrailTierLimits("interactive").maxRowsToRead}`,
    );
  });

  test("the Traces explorer's count of root spans", async () => {
    await TraceAggregationService.getRootSpanCounts({
      projectId: PROJECT_ID,
      startTime: START_TIME,
      endTime: END_TIME,
      facetKeys: ["isRootSpan"],
    });

    expect(captured).toHaveLength(1);
    expect(captured[0]).toContain("GROUP BY isRootSpan");
    expect(captured[0]).toContain(
      `max_rows_to_read = ${getGuardrailTierLimits("interactive").maxRowsToRead}`,
    );
  });
});
