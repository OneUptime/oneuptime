import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import { Results } from "../../../../../Server/Services/AnalyticsDatabaseService";
import SpanService from "../../../../../Server/Services/SpanService";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import FixProductionSideEffectGuard, {
  GuardedFixProductionVerdict,
  SideEffectGuardInput,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionSideEffectGuard";
import { FixProductionVerdict } from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerdict";
import FixProductionVerifier, {
  FollowedFix,
  ShippedFix,
  VerifierRun,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import LlmQualityFixSummary from "../../../../../Server/Utils/AI/CodeFix/LlmQualityFixSummary";
import LlmQualityFixWatch from "../../../../../Server/Utils/AI/CodeFix/LlmQualityFixWatch";
import LlmConversationPrivacy from "../../../../../Server/Utils/LlmObservability/LlmConversationPrivacy";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import { LlmQualityFixTaskContext } from "../../../../../Types/AI/CodeFixTaskContext";
import FixProductionBaseline, {
  LlmQualityFixKind,
} from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaa1111-0000-4000-8000-000000000001",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "aaaa1111-0000-4000-8000-000000000002",
);
const RUN_ID: ObjectID = new ObjectID("aaaa1111-0000-4000-8000-000000000003");
const FIX_ID: ObjectID = new ObjectID("aaaa1111-0000-4000-8000-000000000004");
const INSIGHT_ID: ObjectID = new ObjectID(
  "aaaa1111-0000-4000-8000-000000000005",
);
const MERGED_AT: Date = new Date("2026-10-10T10:00:00.000Z");
const DEPLOYED_AT: Date = new Date("2026-10-10T12:00:00.000Z");
const HOUR_MS: number = 60 * 60 * 1000;
const GRACE_MS: number = 10 * 60 * 1000;

function makeRunAt(hoursAfterDeploy: number): VerifierRun {
  return {
    now: new Date(
      DEPLOYED_AT.getTime() + GRACE_MS + hoursAfterDeploy * HOUR_MS,
    ),
    tokens: new Map<string, string | null>(),
    failedCompares: new Set<string>(),
  };
}

function makeResults(rows: Array<JSONObject>): Results {
  return {
    json: async <T>(): Promise<T> => {
      return { data: rows } as unknown as T;
    },
  } as unknown as Results;
}

function makeFixPullRequest(
  overrides: Partial<AIAgentTaskPullRequest> = {},
): AIAgentTaskPullRequest {
  const pr: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
  pr.id = FIX_ID;
  pr._id = FIX_ID.toString();
  pr.projectId = PROJECT_ID;
  pr.aiRunId = RUN_ID;
  pr.productionCheck = FixProductionCheck.LlmQuality;
  pr.productionStatus = FixProductionStatus.AwaitingDeploy;
  pr.updatedAt = MERGED_AT;
  Object.assign(pr, overrides);
  return pr;
}

function makeShipped(isNew: boolean = false): ShippedFix {
  return {
    deployedAt: DEPLOYED_AT,
    deployedVersion: "v2.4.0",
    deployedCommitSha: "abc12345",
    isNew,
  };
}

function makeBadAnswerContext(): LlmQualityFixTaskContext {
  return LlmQualityFixSummary.buildSummary(
    [
      {
        insightId: INSIGHT_ID.toString(),
        projectId: PROJECT_ID.toString(),
        insightType: AIInsightType.LlmBadAnswerSpike,
        serviceId: SERVICE_ID.toString(),
        serviceName: "support-copilot",
        evidence: {
          llmBadAnswer: {
            serviceId: SERVICE_ID.toString(),
            serviceName: "support-copilot",
            model: "gpt-4o",
            operationName: "chat",
            provider: "openai",
            windowStartTime: "2026-10-10T09:00:00.000Z",
            windowEndTime: "2026-10-10T10:00:00.000Z",
            baselineStartTime: "2026-10-09T09:00:00.000Z",
            baselineEndTime: "2026-10-10T09:00:00.000Z",
            recentCallCount: 120,
            recentBadAnswerCount: 30,
            recentBadAnswerRatePercent: 25,
            baselineCallCount: 400,
            baselineBadAnswerCount: 12,
            baselineBadAnswerRatePercent: 3,
            rateMultiplier: 8.33,
            rateDeltaPercentagePoints: 22,
            issueBreakdown: {
              failed: 2,
              refused: 1,
              cutOff: 25,
              empty: 1,
              flagged: 1,
            },
            topIssue: "CutOff",
            topFinishReasons: [{ reason: "length", count: 25 }],
          },
        },
      },
    ],
    { projectId: PROJECT_ID.toString() },
  )!;
}

describe("LlmQualityFixWatch", () => {
  beforeEach(() => {
    jest.restoreAllMocks();
    jest
      .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
      .mockResolvedValue([]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("ClickHouse SQL scoping & privacy", () => {
    test("buildBadAnswerWindowStatement scopes by project, service, model, operation, version and reads zero prompt content", () => {
      const stmt: Statement = LlmQualityFixWatch.buildBadAnswerWindowStatement({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        from: new Date("2026-10-03T10:00:00.000Z"),
        to: MERGED_AT,
        model: "gpt-4o",
        operationName: "chat",
        version: "v2.4.0",
      });

      const sql: string = stmt.query;
      expect(sql).toContain("projectId =");
      expect(sql).toContain("primaryEntityId =");
      expect(sql).toContain("isLlmSpan = 1");
      expect(sql).toContain("retentionDate >= now()");
      expect(sql).toContain("quantileTDigest(0.99)(durationUnixNano)");
      expect(sql).toContain("llmOperation");
      expect(sql).toContain("attributes[");
      // Never reads raw prompt / completion / preview columns.
      expect(sql).not.toContain("llmUserMessagePreview");
      expect(sql).not.toContain("gen_ai.prompt");
      expect(sql).not.toContain("gen_ai.completion");
      expect(sql).not.toContain("gen_ai.input.messages");
      expect(sql).not.toContain("gen_ai.output.messages");
    });

    test("buildToolLoopConversationsStatement hashes arguments inside ClickHouse with cityHash64 and scopes to tenant/service", () => {
      const stmt: Statement =
        LlmQualityFixWatch.buildToolLoopConversationsStatement({
          projectId: PROJECT_ID,
          serviceId: SERVICE_ID,
          from: new Date("2026-10-03T10:00:00.000Z"),
          to: MERGED_AT,
          agentName: "billing-agent",
          version: "v2.4.0",
        });

      const sql: string = stmt.query;
      expect(sql).toContain("projectId =");
      expect(sql).toContain("primaryEntityId =");
      expect(sql).toContain("cityHash64(");
      expect(sql).toContain("llmAgentName");
      // Raw arguments are only passed to cityHash64/empty check, never selected out.
      expect(sql).not.toContain("AS rawArguments");
      expect(sql).not.toContain("llmUserMessagePreview");
    });

    test("buildCostRegressionWindowStatement deduplicates wrapper spans via LlmCountedCallsSql and captures latency + quality", () => {
      const stmt: Statement =
        LlmQualityFixWatch.buildCostRegressionWindowStatement({
          projectId: PROJECT_ID,
          serviceId: SERVICE_ID,
          from: new Date("2026-10-03T10:00:00.000Z"),
          to: MERGED_AT,
          model: "gpt-4o",
          operationName: "summarize",
          version: "v2.4.0",
        });

      const sql: string = stmt.query;
      expect(sql).toContain("projectId =");
      expect(sql).toContain("primaryEntityId =");
      expect(sql).toContain("tokensCovered");
      expect(sql).toContain("costCovered");
      expect(sql).toContain("cityHash64(traceId, spanId");
      expect(sql).toContain("badAnswerCount");
      expect(sql).toContain("p99LatencyMs");
      expect(sql).not.toContain("llmUserMessagePreview");
    });
  });

  describe("FixProductionVerifier dispatch & end-to-end watch", () => {
    test("FixProductionVerifier.verifyFix dispatches FixProductionCheck.LlmQuality to LlmQualityFixWatch.verify", async () => {
      const spy: SpyInstance<typeof LlmQualityFixWatch.verify> = jest
        .spyOn(LlmQualityFixWatch, "verify")
        .mockResolvedValue(undefined);
      const fix: AIAgentTaskPullRequest = makeFixPullRequest();
      const run: VerifierRun = makeRunAt(1);

      await FixProductionVerifier.verifyFix(fix, run);

      expect(spy).toHaveBeenCalledWith(fix, run);
    });

    test("fails closed and skips ClickHouse reads when service is restricted by LlmConversationPrivacy", async () => {
      jest
        .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
        .mockResolvedValue([SERVICE_ID.toString()]);

      const aiRun: AIRun = new AIRun();
      aiRun.id = RUN_ID;
      aiRun.projectId = PROJECT_ID;
      aiRun.codeFixTaskType = CodeFixTaskType.FixLlmQuality;
      aiRun.taskContext = { llmQualityFix: makeBadAnswerContext() };

      jest.spyOn(FixProductionVerifier, "readRun").mockResolvedValue(aiRun);
      const spanSpy: SpyInstance<typeof SpanService.executeQuery> = jest.spyOn(
        SpanService,
        "executeQuery",
      );
      const settleSpy: SpyInstance<typeof FixProductionVerifier.settle> = jest
        .spyOn(FixProductionVerifier, "settle")
        .mockResolvedValue(undefined);

      await LlmQualityFixWatch.verify(makeFixPullRequest(), makeRunAt(1));

      expect(spanSpy).not.toHaveBeenCalled();
      expect(settleSpy).toHaveBeenCalledWith(
        expect.anything(),
        expect.anything(),
        expect.objectContaining({
          status: FixProductionStatus.Unverifiable,
        }),
      );
    });

    test("captures pre-merge baseline, compares post-deploy bad-answer drop + latency, passes side-effect guard, settles Verified and resolves insight", async () => {
      const aiRun: AIRun = new AIRun();
      aiRun.id = RUN_ID;
      aiRun.projectId = PROJECT_ID;
      aiRun.codeFixTaskType = CodeFixTaskType.FixLlmQuality;
      aiRun.taskContext = { llmQualityFix: makeBadAnswerContext() };

      jest.spyOn(FixProductionVerifier, "readRun").mockResolvedValue(aiRun);
      const saveBaselineSpy: SpyInstance<
        typeof FixProductionVerifier.saveBaseline
      > = jest
        .spyOn(FixProductionVerifier, "saveBaseline")
        .mockImplementation(
          async (
            fix: FollowedFix,
            section: Partial<FixProductionBaseline>,
          ): Promise<void> => {
            fix.productionBaseline = {
              ...(fix.productionBaseline || {}),
              ...section,
            };
          },
        );
      jest
        .spyOn(FixProductionVerifier, "awaitDeploy")
        .mockResolvedValue(makeShipped(false));
      jest
        .spyOn(FixProductionVerifier, "versionToRead")
        .mockResolvedValue("v2.4.0");

      const spanSpy: SpyInstance<typeof SpanService.executeQuery> = jest
        .spyOn(SpanService, "executeQuery")
        .mockResolvedValueOnce(
          // Pre-merge baseline: 25% bad answers, 1200ms p99
          makeResults([
            {
              callCount: 200,
              badAnswerCount: 50,
              p99LatencyMs: 1200,
              latencySpanCount: 200,
            },
          ]),
        )
        .mockResolvedValueOnce(
          // Post-deploy: 3% bad answers, 1180ms p99
          makeResults([
            {
              callCount: 150,
              badAnswerCount: 5,
              p99LatencyMs: 1180,
              latencySpanCount: 150,
            },
          ]),
        );

      const guardSpy: SpyInstance<
        typeof FixProductionSideEffectGuard.guardVerdict
      > = jest
        .spyOn(FixProductionSideEffectGuard, "guardVerdict")
        .mockImplementation(
          async (
            input: SideEffectGuardInput,
          ): Promise<GuardedFixProductionVerdict> => {
            return input.verdict;
          },
        );
      const settleSpy: SpyInstance<typeof FixProductionVerifier.settle> = jest
        .spyOn(FixProductionVerifier, "settle")
        .mockResolvedValue(undefined);
      const markInsightSpy: SpyInstance<
        typeof FixProductionVerifier.markInsight
      > = jest
        .spyOn(FixProductionVerifier, "markInsight")
        .mockResolvedValue(undefined);

      await LlmQualityFixWatch.verify(makeFixPullRequest(), makeRunAt(24));

      expect(saveBaselineSpy).toHaveBeenCalledTimes(1);
      expect(spanSpy).toHaveBeenCalledTimes(2);
      expect(guardSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          projectId: PROJECT_ID,
          serviceId: SERVICE_ID,
        }),
      );
      expect(settleSpy).toHaveBeenCalledWith(
        expect.anything(),
        expect.anything(),
        expect.objectContaining({
          status: FixProductionStatus.Verified,
        }),
        undefined,
      );
      expect(markInsightSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          insightId: INSIGHT_ID,
          status: FixProductionStatus.Verified,
        }),
      );
    });

    test("downgrades Verified to Regressed and reopens insight when FixProductionSideEffectGuard flags collateral regression", async () => {
      const fix: AIAgentTaskPullRequest = makeFixPullRequest({
        productionBaseline: {
          llmQuality: {
            kind: LlmQualityFixKind.BadAnswerRate,
            serviceId: SERVICE_ID.toString(),
            serviceName: "support-copilot",
            model: "gpt-4o",
            operationName: "chat",
            insightId: INSIGHT_ID.toString(),
            callCount: 200,
            badAnswerCount: 50,
            badAnswerRatePercent: 25,
            p99LatencyMs: 1200,
            latencySpanCount: 200,
            from: "2026-10-03T10:00:00.000Z",
            to: MERGED_AT.toISOString(),
          },
        },
      });

      jest
        .spyOn(FixProductionVerifier, "awaitDeploy")
        .mockResolvedValue(makeShipped(false));
      jest
        .spyOn(FixProductionVerifier, "versionToRead")
        .mockResolvedValue("v2.4.0");
      jest.spyOn(SpanService, "executeQuery").mockResolvedValue(
        makeResults([
          {
            callCount: 150,
            badAnswerCount: 3,
            p99LatencyMs: 1150,
            latencySpanCount: 150,
          },
        ]),
      );

      jest
        .spyOn(FixProductionSideEffectGuard, "guardVerdict")
        .mockImplementation(async (): Promise<FixProductionVerdict> => {
          return {
            status: FixProductionStatus.Regressed,
            summary:
              "Bad answers dropped, but service-wide error rate spiked 4x after deploy v2.4.0.",
          };
        });
      const settleSpy: SpyInstance<typeof FixProductionVerifier.settle> = jest
        .spyOn(FixProductionVerifier, "settle")
        .mockResolvedValue(undefined);
      const markInsightSpy: SpyInstance<
        typeof FixProductionVerifier.markInsight
      > = jest
        .spyOn(FixProductionVerifier, "markInsight")
        .mockResolvedValue(undefined);

      await LlmQualityFixWatch.verify(fix, makeRunAt(24));

      expect(settleSpy).toHaveBeenCalledWith(
        fix,
        expect.anything(),
        expect.objectContaining({
          status: FixProductionStatus.Regressed,
        }),
        undefined,
      );
      expect(markInsightSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          insightId: INSIGHT_ID,
          status: FixProductionStatus.Regressed,
        }),
      );
    });

    test("resolves target from a CodeRequest linked to an LlmToolLoop AIInsight and measures ClickHouse tool loops", async () => {
      const aiRun: AIRun = new AIRun();
      aiRun.id = RUN_ID;
      aiRun.projectId = PROJECT_ID;
      aiRun.codeFixTaskType = CodeFixTaskType.CodeRequest;
      aiRun.triggeredByAiInsightId = INSIGHT_ID;

      const insight: AIInsight = new AIInsight();
      insight.id = INSIGHT_ID;
      insight.projectId = PROJECT_ID;
      insight.insightType = AIInsightType.LlmToolLoop;
      insight.telemetryServiceId = SERVICE_ID;
      insight.serviceName = "support-copilot";
      insight.evidence = {
        llmToolLoop: {
          serviceId: SERVICE_ID.toString(),
          serviceName: "support-copilot",
          agentName: "billing-agent",
          model: "claude-sonnet-4",
          detectionMode: "repeated_tool_call",
          windowStartTime: "2026-10-10T09:00:00.000Z",
          windowEndTime: "2026-10-10T10:00:00.000Z",
          loopedToolName: "lookup_invoice",
          loopedSignatureHash: "sig:deadbeef12345678",
          maxConsecutiveRepeats: 5,
          maxRepeatedCallsInConversation: 5,
          affectedConversationCount: 6,
          totalLoopToolCalls: 30,
        },
      };

      jest.spyOn(FixProductionVerifier, "readRun").mockResolvedValue(aiRun);
      jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(insight);
      jest
        .spyOn(FixProductionVerifier, "saveBaseline")
        .mockImplementation(
          async (
            fix: FollowedFix,
            section: Partial<FixProductionBaseline>,
          ): Promise<void> => {
            fix.productionBaseline = {
              ...(fix.productionBaseline || {}),
              ...section,
            };
          },
        );
      jest
        .spyOn(FixProductionVerifier, "awaitDeploy")
        .mockResolvedValue(makeShipped(false));
      jest
        .spyOn(FixProductionVerifier, "versionToRead")
        .mockResolvedValue(undefined);

      // 4 SpanService calls: baseline turns + baseline tool convs, then post-deploy turns + post-deploy tool convs.
      jest
        .spyOn(SpanService, "executeQuery")
        // Baseline turns
        .mockResolvedValueOnce(
          makeResults([
            {
              conversationCount: 20,
              callCount: 200,
              avgTurnsPerConversation: 10,
              p99LatencyMs: 1400,
              latencySpanCount: 200,
            },
          ]),
        )
        // Baseline tool convs: 4 looped conversations on lookup_invoice (20% loop rate)
        .mockResolvedValueOnce(
          makeResults([
            {
              conversationKey: "c1",
              toolNames: [
                "lookup_invoice",
                "lookup_invoice",
                "lookup_invoice",
                "lookup_invoice",
              ],
              signatureHashes: ["deadbeef", "deadbeef", "deadbeef", "deadbeef"],
              hasArgsList: [1, 1, 1, 1],
              startNanos: [1, 2, 3, 4],
            },
            {
              conversationKey: "c2",
              toolNames: [
                "lookup_invoice",
                "lookup_invoice",
                "lookup_invoice",
                "lookup_invoice",
              ],
              signatureHashes: ["deadbeef", "deadbeef", "deadbeef", "deadbeef"],
              hasArgsList: [1, 1, 1, 1],
              startNanos: [1, 2, 3, 4],
            },
          ]),
        )
        // Post-deploy turns
        .mockResolvedValueOnce(
          makeResults([
            {
              conversationCount: 25,
              callCount: 100,
              avgTurnsPerConversation: 4,
              p99LatencyMs: 1350,
              latencySpanCount: 100,
            },
          ]),
        )
        // Post-deploy tool convs: 0 loops!
        .mockResolvedValueOnce(makeResults([]));

      jest
        .spyOn(FixProductionSideEffectGuard, "guardVerdict")
        .mockImplementation(
          async (
            input: SideEffectGuardInput,
          ): Promise<GuardedFixProductionVerdict> => {
            return input.verdict;
          },
        );
      const settleSpy: SpyInstance<typeof FixProductionVerifier.settle> = jest
        .spyOn(FixProductionVerifier, "settle")
        .mockResolvedValue(undefined);
      const markInsightSpy: SpyInstance<
        typeof FixProductionVerifier.markInsight
      > = jest
        .spyOn(FixProductionVerifier, "markInsight")
        .mockResolvedValue(undefined);

      await LlmQualityFixWatch.verify(makeFixPullRequest(), makeRunAt(24));

      expect(settleSpy).toHaveBeenCalledWith(
        expect.anything(),
        expect.anything(),
        expect.objectContaining({
          status: FixProductionStatus.Verified,
        }),
        undefined,
      );
      expect(markInsightSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          insightId: INSIGHT_ID,
          status: FixProductionStatus.Verified,
        }),
      );
    });

    test("measures CostRegression post-deploy drop and rejects if latency spikes", async () => {
      const fix: AIAgentTaskPullRequest = makeFixPullRequest({
        productionBaseline: {
          llmQuality: {
            kind: LlmQualityFixKind.CostRegression,
            serviceId: SERVICE_ID.toString(),
            serviceName: "support-copilot",
            model: "gpt-4o",
            operationName: "summarize_ticket",
            regressionDriver: "cost_per_call",
            insightId: INSIGHT_ID.toString(),
            callCount: 200,
            avgCostPerCallUsd: 0.08,
            avgTokensPerCall: 4800,
            badAnswerRatePercent: 2,
            p99LatencyMs: 1000,
            latencySpanCount: 200,
            from: "2026-10-03T10:00:00.000Z",
            to: MERGED_AT.toISOString(),
          },
        },
      });

      jest
        .spyOn(FixProductionVerifier, "awaitDeploy")
        .mockResolvedValue(makeShipped(false));
      jest
        .spyOn(FixProductionVerifier, "versionToRead")
        .mockResolvedValue("v2.4.0");
      jest.spyOn(SpanService, "executeQuery").mockResolvedValue(
        makeResults([
          {
            callCount: 100,
            conversationCount: 30,
            totalCostUsd: 3, // $0.03/call (-62.5%)
            totalTokens: 180000, // 1800 tok/call
            answerCallCount: 100,
            badAnswerCount: 2,
            p99LatencyMs: 1800, // 1.8x (+800ms) -> latency guardrail failure!
            latencySpanCount: 100,
          },
        ]),
      );
      jest
        .spyOn(FixProductionSideEffectGuard, "guardVerdict")
        .mockImplementation(
          async (
            input: SideEffectGuardInput,
          ): Promise<GuardedFixProductionVerdict> => {
            return input.verdict;
          },
        );
      const settleSpy: SpyInstance<typeof FixProductionVerifier.settle> = jest
        .spyOn(FixProductionVerifier, "settle")
        .mockResolvedValue(undefined);
      const markInsightSpy: SpyInstance<
        typeof FixProductionVerifier.markInsight
      > = jest
        .spyOn(FixProductionVerifier, "markInsight")
        .mockResolvedValue(undefined);

      await LlmQualityFixWatch.verify(fix, makeRunAt(24));

      expect(settleSpy).toHaveBeenCalledWith(
        fix,
        expect.anything(),
        expect.objectContaining({
          status: FixProductionStatus.Regressed,
        }),
        undefined,
      );
      expect(markInsightSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          insightId: INSIGHT_ID,
          status: FixProductionStatus.Regressed,
        }),
      );
    });
  });
});
