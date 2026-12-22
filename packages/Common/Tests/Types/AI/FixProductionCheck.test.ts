import AIInsightType from "../../../Types/AI/AIInsightType";
import CodeFixTaskType from "../../../Types/AI/CodeFixTaskType";
import FixProductionCheck, {
  FixProductionCheckHelper,
} from "../../../Types/AI/FixProductionCheck";
import { describe, expect, test } from "@jest/globals";

/*
 * Which merged AI fixes production is watched for, and with which check.
 * A recipe whose effect production cannot show is never watched: a merged
 * regression test, a review or a request in Code is not "fixed" by running.
 * A request in Code that names a Data Security issue is told apart by its
 * task, not its recipe (FixProductionCheckPicker, #10368).
 */

describe("FixProductionCheckHelper.forTaskType", () => {
  test("every recipe that fixes or improves something production shows has its check", () => {
    expect(
      FixProductionCheckHelper.forTaskType(CodeFixTaskType.FixException),
    ).toBe(FixProductionCheck.Exception);
    expect(
      FixProductionCheckHelper.forTaskType(CodeFixTaskType.FixPerformance),
    ).toBe(FixProductionCheck.Performance);
    expect(
      FixProductionCheckHelper.forTaskType(CodeFixTaskType.FixFromIncident),
    ).toBe(FixProductionCheck.Recurrence);

    for (const taskType of [
      CodeFixTaskType.ImproveInstrumentation,
      CodeFixTaskType.ImproveLogging,
      CodeFixTaskType.ImproveTracing,
    ]) {
      expect(FixProductionCheckHelper.forTaskType(taskType)).toBe(
        FixProductionCheck.Telemetry,
      );
    }
  });

  test("a group's one pull request to the code that declares its stores is watched as a store's configuration (#10368)", () => {
    expect(
      FixProductionCheckHelper.forTaskType(
        CodeFixTaskType.FixInfrastructureCode,
      ),
    ).toBe(FixProductionCheck.StoreConfiguration);
  });

  test("a service's one pull request for its telemetry leaks is watched as a telemetry leak (#10367)", () => {
    expect(
      FixProductionCheckHelper.forTaskType(
        CodeFixTaskType.FixSensitiveDataInTelemetry,
      ),
    ).toBe(FixProductionCheck.TelemetryLeak);
  });

  test("a frontend RUM UX fix is watched as RumUx (#13208)", () => {
    expect(FixProductionCheckHelper.forTaskType(CodeFixTaskType.FixRumUx)).toBe(
      FixProductionCheck.RumUx,
    );
  });

  test("a FinOps-to-Code right-sizing pull request is watched as a cost optimization (#13211)", () => {
    expect(
      FixProductionCheckHelper.forTaskType(CodeFixTaskType.FixCostOptimization),
    ).toBe(FixProductionCheck.CostOptimization);
  });

  test("an AI app golden-eval and prompt/tool/routing fix pull request is watched as an LLM quality check (#13210)", () => {
    expect(
      FixProductionCheckHelper.forTaskType(CodeFixTaskType.FixLlmQuality),
    ).toBe(FixProductionCheck.LlmQuality);
  });

  test("the rest are not watched", () => {
    const watched: Array<CodeFixTaskType> = [
      CodeFixTaskType.FixException,
      CodeFixTaskType.FixPerformance,
      CodeFixTaskType.FixFromIncident,
      CodeFixTaskType.ImproveInstrumentation,
      CodeFixTaskType.ImproveLogging,
      CodeFixTaskType.ImproveTracing,
      CodeFixTaskType.FixInfrastructureCode,
      CodeFixTaskType.FixSensitiveDataInTelemetry,
      CodeFixTaskType.FixRumUx,
      CodeFixTaskType.FixCostOptimization,
      CodeFixTaskType.FixLlmQuality,
    ];

    for (const taskType of Object.values(CodeFixTaskType)) {
      if (!watched.includes(taskType)) {
        expect(FixProductionCheckHelper.forTaskType(taskType)).toBeNull();
      }
    }

    // A new recipe is not watched until someone says how.
    expect(
      Object.values(CodeFixTaskType)
        .filter((taskType: CodeFixTaskType) => {
          return FixProductionCheckHelper.forTaskType(taskType) !== null;
        })
        .sort(),
    ).toEqual([...watched].sort());
  });
});

describe("FixProductionCheckHelper.fromDatabaseValue", () => {
  test("a stored check reads as itself", () => {
    for (const check of Object.values(FixProductionCheck)) {
      expect(FixProductionCheckHelper.fromDatabaseValue(check)).toBe(check);
    }
  });

  test("none is an exception fix, watched before the column existed", () => {
    expect(FixProductionCheckHelper.fromDatabaseValue(null)).toBe(
      FixProductionCheck.Exception,
    );
    expect(FixProductionCheckHelper.fromDatabaseValue(undefined)).toBe(
      FixProductionCheck.Exception,
    );
    expect(FixProductionCheckHelper.fromDatabaseValue("")).toBe(
      FixProductionCheck.Exception,
    );
  });

  test("one this server does not know is not read as one it does", () => {
    expect(
      FixProductionCheckHelper.fromDatabaseValue("FasterQueries"),
    ).toBeUndefined();
    expect(FixProductionCheckHelper.fromDatabaseValue(7)).toBeUndefined();
  });

  test("the stored values are a wire contract", () => {
    expect(Object.values(FixProductionCheck)).toEqual([
      "Exception",
      "Performance",
      "Recurrence",
      "Telemetry",
      "TelemetryLeak",
      "StoreConfiguration",
      "Profile",
      "LogPattern",
      "MetricHealth",
      "RumUx",
      "CostOptimization",
      "LlmQuality",
    ]);
  });
});

describe("FixProductionCheckHelper.forInsightType", () => {
  test("maps every Telemetry AI lane and verifiable insight type to its production check", () => {
    expect(
      FixProductionCheckHelper.forInsightType(AIInsightType.ProfileHotspot),
    ).toBe(FixProductionCheck.Profile);

    expect(
      FixProductionCheckHelper.forInsightType(
        AIInsightType.TraceLatencyRegression,
      ),
    ).toBe(FixProductionCheck.Performance);
    expect(
      FixProductionCheckHelper.forInsightType(AIInsightType.TraceSlowOperation),
    ).toBe(FixProductionCheck.Performance);

    expect(
      FixProductionCheckHelper.forInsightType(
        AIInsightType.TraceFailingOperation,
      ),
    ).toBe(FixProductionCheck.Exception);
    expect(
      FixProductionCheckHelper.forInsightType(AIInsightType.NewException),
    ).toBe(FixProductionCheck.Exception);
    expect(
      FixProductionCheckHelper.forInsightType(AIInsightType.ExceptionSpike),
    ).toBe(FixProductionCheck.Exception);
    expect(
      FixProductionCheckHelper.forInsightType(
        AIInsightType.ExceptionMissingStackTrace,
      ),
    ).toBe(FixProductionCheck.Exception);

    expect(
      FixProductionCheckHelper.forInsightType(
        AIInsightType.TraceMissingTracing,
      ),
    ).toBe(FixProductionCheck.Telemetry);

    for (const logType of [
      AIInsightType.LogErrorPattern,
      AIInsightType.LogNoisyPattern,
      AIInsightType.LogMissingLogging,
      AIInsightType.ErrorLogSpike,
    ]) {
      expect(FixProductionCheckHelper.forInsightType(logType)).toBe(
        FixProductionCheck.LogPattern,
      );
    }

    for (const metricType of [
      AIInsightType.MetricHighCardinality,
      AIInsightType.MetricHistogramBuckets,
      AIInsightType.MetricMissingMetrics,
      AIInsightType.MetricMissingRequestMetrics,
      AIInsightType.MetricDrift,
    ]) {
      expect(FixProductionCheckHelper.forInsightType(metricType)).toBe(
        FixProductionCheck.MetricHealth,
      );
    }

    for (const llmType of [
      AIInsightType.LlmBadAnswerSpike,
      AIInsightType.LlmToolLoop,
      AIInsightType.LlmCostRegression,
    ]) {
      expect(FixProductionCheckHelper.forInsightType(llmType)).toBe(
        FixProductionCheck.LlmQuality,
      );
    }

    for (const rumUxType of [
      AIInsightType.RumFrustrationSpike,
      AIInsightType.RumWebVitalsRegression,
      AIInsightType.ProductFunnelDrop,
    ]) {
      expect(FixProductionCheckHelper.forInsightType(rumUxType)).toBe(
        FixProductionCheck.RumUx,
      );
    }
  });

  test("returns null for insight types without a code-deploy production check or unknown values", () => {
    expect(
      FixProductionCheckHelper.forInsightType(AIInsightType.DataDrift),
    ).toBeNull();
    expect(
      FixProductionCheckHelper.forInsightType(AIInsightType.DeployRegression),
    ).toBeNull();
    expect(FixProductionCheckHelper.forInsightType(undefined)).toBeNull();
    expect(FixProductionCheckHelper.forInsightType("UnknownType")).toBeNull();
  });
});

describe("FixProductionCheckHelper.isDataSecurityCheck", () => {
  test("only the two checks of a Data Security fix are Data Security's", () => {
    expect(
      Object.values(FixProductionCheck).filter(
        (check: FixProductionCheck): boolean => {
          return FixProductionCheckHelper.isDataSecurityCheck(check);
        },
      ),
    ).toEqual([
      FixProductionCheck.TelemetryLeak,
      FixProductionCheck.StoreConfiguration,
    ]);
    expect(FixProductionCheckHelper.isDataSecurityCheck(undefined)).toBe(false);
  });
});
