import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import { SpanStatus } from "../../../../Models/AnalyticsModels/Span";
import ObjectID from "../../../../Types/ObjectID";
import Dictionary from "../../../../Types/Dictionary";
import {
  FeatureFlagCohortComparison,
  FeatureFlagComparisonVerdict,
} from "../../../../Utils/Telemetry/FeatureFlagAttributes";
import { EXCEPTION_ORIGINALS_SQL } from "../../../../Server/Services/ExceptionInstanceService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import FeatureFlagCohortAnalyzer, {
  FEATURE_FLAG_MAX_COHORT_GROUPS,
  FeatureFlagCohortAnalysisResult,
  FeatureFlagExceptionRow,
  FeatureFlagRumSessionRow,
  FeatureFlagSpanRow,
  buildExceptionFeatureFlagStatement,
  buildRumSessionFeatureFlagStatement,
  buildSpanAttributeFeatureFlagStatement,
  buildSpanEventFeatureFlagStatement,
} from "../../../../Server/Utils/Telemetry/FeatureFlagCohortAnalyzer";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_A: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const SERVICE_B: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const RUM_APP_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const START: Date = new Date("2026-12-07T14:00:00.000Z");
const END: Date = new Date("2026-12-07T15:00:00.000Z");

function makeSpans(data: {
  count: number;
  serviceId: string;
  flagKey: string;
  variant: string;
  errorCount: number;
  durationMs: number;
  viaEvent?: boolean | undefined;
  hasExceptionCount?: number | undefined;
  providerName?: string | undefined;
  spanIdPrefix?: string | undefined;
}): Array<FeatureFlagSpanRow> {
  const rows: Array<FeatureFlagSpanRow> = [];
  for (let i: number = 0; i < data.count; i++) {
    const isError: boolean = i < data.errorCount;
    const hasException: boolean =
      data.hasExceptionCount !== undefined && i < data.hasExceptionCount;
    const prefix: string =
      data.spanIdPrefix || `${data.serviceId}-${data.flagKey}-${data.variant}`;

    const baseAttrs: Record<string, string> = data.viaEvent
      ? {}
      : {
          "feature_flag.key": data.flagKey,
          "feature_flag.result.variant": data.variant,
          ...(data.providerName
            ? { "feature_flag.provider.name": data.providerName }
            : {}),
        };

    const events: string = data.viaEvent
      ? JSON.stringify([
          {
            name: "feature_flag.evaluation",
            attributes: {
              "feature_flag.key": data.flagKey,
              "feature_flag.result.variant": data.variant,
              ...(data.providerName
                ? { "feature_flag.provider.name": data.providerName }
                : {}),
            },
          },
        ])
      : "[]";

    rows.push({
      traceId: `trace-${prefix}-${i}`,
      spanId: `span-${prefix}-${i}`,
      primaryEntityId: data.serviceId,
      statusCode: isError ? SpanStatus.Error : SpanStatus.Ok,
      durationUnixNano: data.durationMs * 1_000_000,
      hasException,
      attributes: baseAttrs,
      events,
    });
  }
  return rows;
}

describe("FeatureFlagCohortAnalyzer — parameterized ClickHouse SQL builders", () => {
  test("span attribute query strictly binds projectId, service filters, flagKey, indexHint, and LIMIT without SQL injection", () => {
    const hostileFlagKey: string = "checkout' OR 1=1 --";
    const stmt: Statement = buildSpanAttributeFeatureFlagStatement({
      projectId: PROJECT_ID,
      startTime: START,
      endTime: END,
      serviceIds: [SERVICE_A],
      excludedServiceIds: [SERVICE_B],
      flagKey: hostileFlagKey,
      limit: 500,
    });

    expect(stmt.query).toContain("projectId = ");
    expect(stmt.query).toContain("primaryEntityId IN (");
    expect(stmt.query).toContain("primaryEntityId NOT IN (");
    expect(stmt.query).toContain("indexHint(hasAny(attributeKeys,");
    expect(stmt.query).toContain("LIMIT ");
    expect(stmt.query).toContain("max_execution_time");
    /*
     * Hostile flag key must NEVER be interpolated verbatim into SQL text, and
     * OneUptime's Statement automatically hex-encodes SQL-injection payloads.
     */
    expect(stmt.query).not.toContain(hostileFlagKey);
    expect(stmt.query).toContain("unhex(");
    expect(Object.values(stmt.query_params)).toContain(PROJECT_ID.toString());
    expect(Object.values(stmt.query_params)).toContain(
      Buffer.from(hostileFlagKey, "utf8").toString("hex"),
    );
  });

  test("span event query filters serialized events column with parameterized bindings", () => {
    const stmt: Statement = buildSpanEventFeatureFlagStatement({
      projectId: PROJECT_ID,
      startTime: START,
      endTime: END,
      flagKey: "checkout-v2",
      limit: 1000,
    });

    expect(stmt.query).toContain("projectId = ");
    expect(stmt.query).toContain("length(events) > 2");
    expect(stmt.query).toContain("positionCaseInsensitive(events,");
    expect(Object.values(stmt.query_params)).toContain("feature_flag");
    expect(Object.values(stmt.query_params)).toContain("checkout-v2");
  });

  test("exception query always enforces EXCEPTION_ORIGINALS_SQL and projectId", () => {
    const stmt: Statement = buildExceptionFeatureFlagStatement({
      projectId: PROJECT_ID,
      startTime: START,
      endTime: END,
      serviceIds: [SERVICE_A],
    });

    expect(stmt.query).toContain("projectId = ");
    expect(stmt.query).toContain(EXCEPTION_ORIGINALS_SQL);
    expect(stmt.query).toContain("indexHint(hasAny(attributeKeys,");
    expect(Object.values(stmt.query_params)).toContain(PROJECT_ID.toString());
  });

  test("RUM session query collapses ReplacingMergeTree versions and requires isFinalized = 1", () => {
    const stmt: Statement = buildRumSessionFeatureFlagStatement({
      projectId: PROJECT_ID,
      startTime: START,
      endTime: END,
      serviceIds: [RUM_APP_ID],
    });

    expect(stmt.query).toContain("projectId = ");
    expect(stmt.query).toContain("isFinalized = 1");
    expect(stmt.query).toContain(
      "ORDER BY version DESC LIMIT 1 BY projectId, sessionId",
    );
    expect(stmt.query).toContain("startsWith(k,");
    expect(Object.values(stmt.query_params)).toContain(PROJECT_ID.toString());
  });
});

describe("FeatureFlagCohortAnalyzer — cohort aggregation & regression detection", () => {
  test("analyzes spans (attributes + events), deduplicates overlapping spans, and pinpoints regressed variant", async () => {
    const baselineSpans: Array<FeatureFlagSpanRow> = makeSpans({
      count: 100,
      serviceId: SERVICE_A.toString(),
      flagKey: "checkout-v2",
      variant: "false",
      errorCount: 1, // 1%
      durationMs: 120,
      providerName: "launchdarkly",
    });
    const suspectSpans: Array<FeatureFlagSpanRow> = makeSpans({
      count: 100,
      serviceId: SERVICE_A.toString(),
      flagKey: "checkout-v2",
      variant: "true",
      errorCount: 18, // 18%
      durationMs: 480, // 4x p99
      viaEvent: true,
      providerName: "launchdarkly",
    });

    // Duplicate one suspect span row to verify spanId deduplication.
    const duplicateRow: FeatureFlagSpanRow = { ...suspectSpans[0]! };

    const result: FeatureFlagCohortAnalysisResult =
      await FeatureFlagCohortAnalyzer.analyze({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        includeRum: false,
        readers: {
          readSpans: async (): Promise<Array<FeatureFlagSpanRow>> => {
            return [...baselineSpans, ...suspectSpans, duplicateRow];
          },
          readExceptions: async (): Promise<Array<FeatureFlagExceptionRow>> => {
            return [];
          },
          readServiceNames: async (): Promise<Dictionary<string>> => {
            return { [SERVICE_A.toString()]: "checkout-api" };
          },
        },
      });

    expect(result.spansScanned).toBe(200);
    expect(result.comparisons).toHaveLength(1);

    const cmp: FeatureFlagCohortComparison = result.comparisons[0]!;
    expect(cmp.flagKey).toBe("checkout-v2");
    expect(cmp.serviceName).toBe("checkout-api");
    expect(cmp.providerName).toBe("launchdarkly");
    expect(cmp.verdict).toBe(FeatureFlagComparisonVerdict.Regression);
    expect(cmp.baselineVariant).toBe("false");
    expect(cmp.regressions).toHaveLength(1);
    expect(cmp.regressions[0]!.suspectVariant).toBe("true");
    expect(cmp.regressions[0]!.signals).toEqual(["error_rate", "p99_latency"]);
    expect(cmp.regressions[0]!.suspectMetrics.spanCount).toBe(100);
    expect(cmp.regressions[0]!.suspectMetrics.errorSpanCount).toBe(18);
    expect(cmp.regressions[0]!.p99BaselineMs).toBe(120);
    expect(cmp.regressions[0]!.p99SuspectMs).toBe(480);
  });

  test("counts exceptions from ExceptionInstance and span.hasException without double-counting shared spanIds", async () => {
    const baselineSpans: Array<FeatureFlagSpanRow> = makeSpans({
      count: 100,
      serviceId: SERVICE_A.toString(),
      flagKey: "strict-validation",
      variant: "off",
      errorCount: 0,
      durationMs: 80,
      hasExceptionCount: 0,
    });
    const suspectSpans: Array<FeatureFlagSpanRow> = makeSpans({
      count: 100,
      serviceId: SERVICE_A.toString(),
      flagKey: "strict-validation",
      variant: "on",
      errorCount: 0,
      durationMs: 85,
      hasExceptionCount: 15, // spans 0..14 have hasException=true
      spanIdPrefix: "strict-on",
    });

    // First 10 of those spans ALSO have ExceptionInstance rows with feature_flag.* attrs.
    const exceptionRows: Array<FeatureFlagExceptionRow> = Array.from(
      { length: 10 },
      (_v: unknown, i: number): FeatureFlagExceptionRow => {
        return {
          primaryEntityId: SERVICE_A.toString(),
          traceId: `trace-strict-on-${i}`,
          spanId: `span-strict-on-${i}`,
          exceptionType: "ValidationError",
          attributes: {
            "feature_flag.key": "strict-validation",
            "feature_flag.variant": "on",
          },
        };
      },
    );

    const result: FeatureFlagCohortAnalysisResult =
      await FeatureFlagCohortAnalyzer.analyze({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        includeRum: false,
        readers: {
          readSpans: async (): Promise<Array<FeatureFlagSpanRow>> => {
            return [...baselineSpans, ...suspectSpans];
          },
          readExceptions: async (): Promise<Array<FeatureFlagExceptionRow>> => {
            return exceptionRows;
          },
          readServiceNames: async (): Promise<Dictionary<string>> => {
            return { [SERVICE_A.toString()]: "orders-api" };
          },
        },
      });

    expect(result.comparisons).toHaveLength(1);
    const cmp: FeatureFlagCohortComparison = result.comparisons[0]!;
    expect(cmp.verdict).toBe(FeatureFlagComparisonVerdict.Regression);
    expect(cmp.regressions[0]!.signals).toEqual(["exception_rate"]);
    // 10 from ExceptionInstance + 5 remaining hasException spans = 15 (NOT 25!).
    expect(cmp.regressions[0]!.suspectMetrics.exceptionCount).toBe(15);
  });

  test("extracts RUM session cohorts and detects RUM error-session rate regressions", async () => {
    const rumRows: Array<FeatureFlagRumSessionRow> = [
      ...Array.from(
        { length: 40 },
        (_v: unknown, i: number): FeatureFlagRumSessionRow => {
          return {
            sessionId: `sess-ctrl-${i}`,
            primaryEntityId: RUM_APP_ID.toString(),
            errorCount: i < 1 ? 1 : 0, // 2.5%
            attributes: { "feature_flags.new_cart": "control" },
          };
        },
      ),
      ...Array.from(
        { length: 40 },
        (_v: unknown, i: number): FeatureFlagRumSessionRow => {
          return {
            sessionId: `sess-exp-${i}`,
            primaryEntityId: RUM_APP_ID.toString(),
            errorCount: i < 10 ? 2 : 0, // 25%
            attributes: { "feature_flags.new_cart": "beta" },
          };
        },
      ),
    ];

    const result: FeatureFlagCohortAnalysisResult =
      await FeatureFlagCohortAnalyzer.analyze({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        includeRum: true,
        readers: {
          readSpans: async (): Promise<Array<FeatureFlagSpanRow>> => {
            return [];
          },
          readExceptions: async (): Promise<Array<FeatureFlagExceptionRow>> => {
            return [];
          },
          readRumSessions: async (): Promise<
            Array<FeatureFlagRumSessionRow>
          > => {
            return rumRows;
          },
          readServiceNames: async (): Promise<Dictionary<string>> => {
            return { [RUM_APP_ID.toString()]: "web-storefront" };
          },
        },
      });

    expect(result.rumSessionsScanned).toBe(80);
    expect(result.comparisons).toHaveLength(1);
    expect(result.comparisons[0]!.flagKey).toBe("new_cart");
    expect(result.comparisons[0]!.verdict).toBe(
      FeatureFlagComparisonVerdict.Regression,
    );
    expect(result.comparisons[0]!.regressions[0]!.signals).toEqual([
      "rum_error_rate",
    ]);
  });

  test("isolates cohorts per service and filters strictly by flagKey when specified", async () => {
    const spans: Array<FeatureFlagSpanRow> = [
      // Service A: regressed on shared-flag
      ...makeSpans({
        count: 80,
        serviceId: SERVICE_A.toString(),
        flagKey: "shared-flag",
        variant: "false",
        errorCount: 0,
        durationMs: 100,
      }),
      ...makeSpans({
        count: 80,
        serviceId: SERVICE_A.toString(),
        flagKey: "shared-flag",
        variant: "true",
        errorCount: 20,
        durationMs: 100,
      }),
      // Service B: healthy on shared-flag
      ...makeSpans({
        count: 80,
        serviceId: SERVICE_B.toString(),
        flagKey: "shared-flag",
        variant: "false",
        errorCount: 1,
        durationMs: 100,
      }),
      ...makeSpans({
        count: 80,
        serviceId: SERVICE_B.toString(),
        flagKey: "shared-flag",
        variant: "true",
        errorCount: 1,
        durationMs: 100,
      }),
      // Unrelated flag that should be filtered out when flagKey is specified.
      ...makeSpans({
        count: 80,
        serviceId: SERVICE_A.toString(),
        flagKey: "other-flag",
        variant: "false",
        errorCount: 0,
        durationMs: 100,
      }),
      ...makeSpans({
        count: 80,
        serviceId: SERVICE_A.toString(),
        flagKey: "other-flag",
        variant: "true",
        errorCount: 25,
        durationMs: 100,
      }),
    ];

    const result: FeatureFlagCohortAnalysisResult =
      await FeatureFlagCohortAnalyzer.analyze({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        flagKey: "shared-flag",
        includeRum: false,
        readers: {
          readSpans: async (): Promise<Array<FeatureFlagSpanRow>> => {
            return spans;
          },
          readExceptions: async (): Promise<Array<FeatureFlagExceptionRow>> => {
            return [];
          },
          readServiceNames: async (): Promise<Dictionary<string>> => {
            return {
              [SERVICE_A.toString()]: "svc-a",
              [SERVICE_B.toString()]: "svc-b",
            };
          },
        },
      });

    expect(result.comparisons).toHaveLength(2);
    // Regression sorted first.
    expect(result.comparisons[0]!.serviceName).toBe("svc-a");
    expect(result.comparisons[0]!.verdict).toBe(
      FeatureFlagComparisonVerdict.Regression,
    );
    expect(result.comparisons[1]!.serviceName).toBe("svc-b");
    expect(result.comparisons[1]!.verdict).toBe(
      FeatureFlagComparisonVerdict.Healthy,
    );
  });

  test("fails closed on empty explicit serviceIds and degrades softly when exception/RUM readers fail", async () => {
    const readSpansSpy: Mock<() => Promise<Array<FeatureFlagSpanRow>>> =
      jest.fn(async (): Promise<Array<FeatureFlagSpanRow>> => {
        return [];
      });

    const emptyScopeResult: FeatureFlagCohortAnalysisResult =
      await FeatureFlagCohortAnalyzer.analyze({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        serviceIds: [],
        includeRum: false,
        readers: {
          readSpans: readSpansSpy,
        },
      });

    expect(readSpansSpy).not.toHaveBeenCalled();
    expect(emptyScopeResult.comparisons).toEqual([]);

    const partialResult: FeatureFlagCohortAnalysisResult =
      await FeatureFlagCohortAnalyzer.analyze({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        includeRum: true,
        readers: {
          readSpans: async (): Promise<Array<FeatureFlagSpanRow>> => {
            return [
              ...makeSpans({
                count: 60,
                serviceId: SERVICE_A.toString(),
                flagKey: "resilient-flag",
                variant: "false",
                errorCount: 0,
                durationMs: 100,
              }),
              ...makeSpans({
                count: 60,
                serviceId: SERVICE_A.toString(),
                flagKey: "resilient-flag",
                variant: "true",
                errorCount: 15,
                durationMs: 100,
              }),
            ];
          },
          readExceptions: async (): Promise<Array<FeatureFlagExceptionRow>> => {
            throw new Error("clickhouse exceptions timeout");
          },
          readRumSessions: async (): Promise<
            Array<FeatureFlagRumSessionRow>
          > => {
            throw new Error("rum unavailable");
          },
          readServiceNames: async (): Promise<Dictionary<string>> => {
            return {};
          },
        },
      });

    expect(partialResult.comparisons).toHaveLength(1);
    expect(partialResult.comparisons[0]!.verdict).toBe(
      FeatureFlagComparisonVerdict.Regression,
    );
  });

  test("caps tracked cohort groups at FEATURE_FLAG_MAX_COHORT_GROUPS and reports truncatedFlags", async () => {
    const spans: Array<FeatureFlagSpanRow> = [];
    for (let i: number = 0; i < FEATURE_FLAG_MAX_COHORT_GROUPS + 10; i++) {
      spans.push({
        traceId: `t-${i}`,
        spanId: `s-${i}`,
        primaryEntityId: SERVICE_A.toString(),
        statusCode: SpanStatus.Ok,
        durationUnixNano: 50_000_000,
        attributes: {
          "feature_flag.key": `flag-${i}`,
          "feature_flag.variant": "on",
        },
      });
    }

    const result: FeatureFlagCohortAnalysisResult =
      await FeatureFlagCohortAnalyzer.analyze({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        includeRum: false,
        readers: {
          readSpans: async (): Promise<Array<FeatureFlagSpanRow>> => {
            return spans;
          },
          readExceptions: async (): Promise<Array<FeatureFlagExceptionRow>> => {
            return [];
          },
          readServiceNames: async (): Promise<Dictionary<string>> => {
            return {};
          },
        },
      });

    expect(result.truncatedFlags).toBe(true);
    expect(result.comparisons).toHaveLength(FEATURE_FLAG_MAX_COHORT_GROUPS);
  });
});
