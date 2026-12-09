import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import DataSecurityFixTarget from "../../../../../Server/Utils/AI/CodeFix/DataSecurityFixTarget";
import FixProductionCheckPicker from "../../../../../Server/Utils/AI/CodeFix/FixProductionCheckPicker";
import logger from "../../../../../Server/Utils/Logger";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";

const PROJECT_ID: ObjectID = new ObjectID(
  "7a2b0f50-0000-4000-8000-000000000001",
);
const RUN_ID: ObjectID = new ObjectID("7a2b0f50-0000-4000-8000-000000000002");
const TASK_ID: ObjectID = new ObjectID("7a2b0f50-0000-4000-8000-000000000003");
const INSIGHT_ID: ObjectID = new ObjectID(
  "7a2b0f50-0000-4000-8000-000000000004",
);

function makeRun(overrides: Partial<AIRun> = {}): AIRun {
  return {
    id: RUN_ID,
    _id: RUN_ID.toString(),
    projectId: PROJECT_ID,
    codeFixTaskType: CodeFixTaskType.CodeRequest,
    ...overrides,
  } as unknown as AIRun;
}

describe("FixProductionCheckPicker.forRun", () => {
  beforeEach(() => {
    jest.spyOn(DataSecurityFixTarget, "read").mockResolvedValue(null);
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each<[AIInsightType, FixProductionCheck]>([
    // Profiles lane
    [AIInsightType.ProfileHotspot, FixProductionCheck.Profile],
    // Traces lane & trace latency
    [AIInsightType.TraceLatencyRegression, FixProductionCheck.Performance],
    [AIInsightType.TraceSlowOperation, FixProductionCheck.Performance],
    [AIInsightType.TraceFailingOperation, FixProductionCheck.Exception],
    [AIInsightType.TraceMissingTracing, FixProductionCheck.Telemetry],
    // Exceptions lane
    [AIInsightType.NewException, FixProductionCheck.Exception],
    [AIInsightType.ExceptionSpike, FixProductionCheck.Exception],
    [AIInsightType.ExceptionMissingStackTrace, FixProductionCheck.Exception],
    // Logs lane & error log spike
    [AIInsightType.LogErrorPattern, FixProductionCheck.LogPattern],
    [AIInsightType.LogNoisyPattern, FixProductionCheck.LogPattern],
    [AIInsightType.LogMissingLogging, FixProductionCheck.LogPattern],
    [AIInsightType.ErrorLogSpike, FixProductionCheck.LogPattern],
    // Metrics lane & metric drift
    [AIInsightType.MetricHighCardinality, FixProductionCheck.MetricHealth],
    [AIInsightType.MetricHistogramBuckets, FixProductionCheck.MetricHealth],
    [AIInsightType.MetricMissingMetrics, FixProductionCheck.MetricHealth],
    [
      AIInsightType.MetricMissingRequestMetrics,
      FixProductionCheck.MetricHealth,
    ],
    [AIInsightType.MetricDrift, FixProductionCheck.MetricHealth],
    // LLM quality, tool-loop, and cost regression insights (#13210)
    [AIInsightType.LlmBadAnswerSpike, FixProductionCheck.LlmQuality],
    [AIInsightType.LlmToolLoop, FixProductionCheck.LlmQuality],
    [AIInsightType.LlmCostRegression, FixProductionCheck.LlmQuality],
    // RUM UX regressions (#13208)
    [AIInsightType.RumFrustrationSpike, FixProductionCheck.RumUx],
    [AIInsightType.RumWebVitalsRegression, FixProductionCheck.RumUx],
    [AIInsightType.ProductFunnelDrop, FixProductionCheck.RumUx],
  ])(
    "maps CodeRequest run triggered by %s insight to %s",
    async (
      insightType: AIInsightType,
      expectedCheck: FixProductionCheck,
    ): Promise<void> => {
      jest.spyOn(AIRunService, "findOneById").mockResolvedValue(
        makeRun({
          triggeredByAiInsightId: INSIGHT_ID,
        }),
      );
      const findInsight: SpyInstance<typeof AIInsightService.findOneBy> = jest
        .spyOn(AIInsightService, "findOneBy")
        .mockResolvedValue({
          _id: INSIGHT_ID.toString(),
          id: INSIGHT_ID,
          insightType,
        } as unknown as AIInsight);

      const check: FixProductionCheck | null =
        await FixProductionCheckPicker.forRun({
          aiRunId: RUN_ID,
          taskType: CodeFixTaskType.CodeRequest,
        });

      expect(check).toBe(expectedCheck);
      // Tenant boundary: insight read must be pinned to the run's project.
      expect(
        (findInsight.mock.calls[0]![0] as unknown as { query: JSONObject })
          .query,
      ).toEqual({
        _id: INSIGHT_ID.toString(),
        projectId: PROJECT_ID,
      });
    },
  );

  test.each<[AIInsightType]>([
    [AIInsightType.DataDrift],
    [AIInsightType.DeployRegression],
  ])(
    "returns null for CodeRequest triggered by unwatched insight type %s",
    async (insightType: AIInsightType): Promise<void> => {
      jest.spyOn(AIRunService, "findOneById").mockResolvedValue(
        makeRun({
          triggeredByAiInsightId: INSIGHT_ID,
        }),
      );
      jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue({
        _id: INSIGHT_ID.toString(),
        id: INSIGHT_ID,
        insightType,
      } as unknown as AIInsight);

      expect(
        await FixProductionCheckPicker.forRun({
          aiRunId: RUN_ID,
          taskType: CodeFixTaskType.CodeRequest,
        }),
      ).toBeNull();
    },
  );

  test("inherits triggeredByAiInsightId from the Code task's first turn on a reply turn", async () => {
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(
      makeRun({
        codeTaskId: TASK_ID,
      }),
    );
    const findFirstTurn: SpyInstance<typeof AIRunService.findOneBy> = jest
      .spyOn(AIRunService, "findOneBy")
      .mockResolvedValue(
        makeRun({
          id: TASK_ID,
          _id: TASK_ID.toString(),
          triggeredByAiInsightId: INSIGHT_ID,
        }),
      );
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue({
      _id: INSIGHT_ID.toString(),
      id: INSIGHT_ID,
      insightType: AIInsightType.ProfileHotspot,
    } as unknown as AIInsight);

    const check: FixProductionCheck | null =
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.CodeRequest,
      });

    expect(check).toBe(FixProductionCheck.Profile);
    expect(
      (findFirstTurn.mock.calls[0]![0] as unknown as { query: JSONObject })
        .query,
    ).toEqual({
      _id: TASK_ID.toString(),
      projectId: PROJECT_ID,
    });
  });

  test("returns null when the insight does not exist in the run's project (tenant boundary)", async () => {
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(
      makeRun({
        triggeredByAiInsightId: INSIGHT_ID,
      }),
    );
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(null);

    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.CodeRequest,
      }),
    ).toBeNull();
  });

  test("returns null for a free-form CodeRequest with no Data Security issue and no AI insight", async () => {
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(makeRun());
    const findInsight: SpyInstance<typeof AIInsightService.findOneBy> =
      jest.spyOn(AIInsightService, "findOneBy");

    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.CodeRequest,
      }),
    ).toBeNull();
    expect(findInsight).not.toHaveBeenCalled();
  });

  test("Data Security fix target takes precedence over insight and recipe", async () => {
    jest.spyOn(DataSecurityFixTarget, "read").mockResolvedValue({
      check: FixProductionCheck.TelemetryLeak,
      issueIds: [ObjectID.generate()],
    });
    const findRun: SpyInstance<typeof AIRunService.findOneById> = jest.spyOn(
      AIRunService,
      "findOneById",
    );

    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.CodeRequest,
      }),
    ).toBe(FixProductionCheck.TelemetryLeak);
    expect(findRun).not.toHaveBeenCalled();
  });

  test("non-CodeRequest recipes use their recipe check without querying AIInsight", async () => {
    const findRun: SpyInstance<typeof AIRunService.findOneById> = jest.spyOn(
      AIRunService,
      "findOneById",
    );
    const findInsight: SpyInstance<typeof AIInsightService.findOneBy> =
      jest.spyOn(AIInsightService, "findOneBy");

    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.FixPerformance,
      }),
    ).toBe(FixProductionCheck.Performance);
    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.FixLlmQuality,
      }),
    ).toBe(FixProductionCheck.LlmQuality);
    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.FixRumUx,
      }),
    ).toBe(FixProductionCheck.RumUx);
    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.WriteRegressionTest,
      }),
    ).toBeNull();

    expect(findRun).not.toHaveBeenCalled();
    expect(findInsight).not.toHaveBeenCalled();
  });

  test("fails closed and logs when reading the insight fails for a CodeRequest", async () => {
    jest
      .spyOn(AIRunService, "findOneById")
      .mockRejectedValue(new Error("Postgres unreachable"));

    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.CodeRequest,
      }),
    ).toBeNull();
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("could not read which AI insight"),
    );
  });

  test("falls back to recipe check when DataSecurityFixTarget fails on a non-CodeRequest recipe", async () => {
    jest
      .spyOn(DataSecurityFixTarget, "read")
      .mockRejectedValue(new Error("Postgres unreachable"));

    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.FixException,
      }),
    ).toBe(FixProductionCheck.Exception);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("could not read which Data Security issues"),
    );
  });

  test("maps Round-2 CodeRequest run via regressionFollowUp.productionCheck (including reply turns)", async () => {
    const firstTurnId: ObjectID = ObjectID.generate();
    const replyRunId: ObjectID = ObjectID.generate();
    const originalPrId: ObjectID = ObjectID.generate();

    jest.spyOn(AIRunService, "findOneById").mockResolvedValueOnce(
      Object.assign(new AIRun(), {
        id: replyRunId,
        projectId: PROJECT_ID,
        codeTaskId: firstTurnId,
      }),
    );
    jest.spyOn(AIRunService, "findOneBy").mockResolvedValueOnce(
      Object.assign(new AIRun(), {
        id: firstTurnId,
        projectId: PROJECT_ID,
        taskContext: {
          regressionFollowUp: {
            originalPullRequestId: originalPrId.toString(),
            roundNumber: 2,
            trigger: "automatic",
            productionCheck: FixProductionCheck.Performance,
            regressionSummary: "Still slow after the fix.",
          },
        },
      }),
    );

    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: replyRunId,
        taskType: CodeFixTaskType.CodeRequest,
      }),
    ).toBe(FixProductionCheck.Performance);
  });

  test("maps Round-2 CodeRequest run linked to a telemetry exception to Exception check", async () => {
    jest.spyOn(AIRunService, "findOneById").mockResolvedValueOnce(
      Object.assign(new AIRun(), {
        id: RUN_ID,
        projectId: PROJECT_ID,
        triggeredByTelemetryExceptionId: ObjectID.generate(),
      }),
    );

    expect(
      await FixProductionCheckPicker.forRun({
        aiRunId: RUN_ID,
        taskType: CodeFixTaskType.CodeRequest,
      }),
    ).toBe(FixProductionCheck.Exception);
  });
});
