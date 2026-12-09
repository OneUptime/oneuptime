import { afterEach, describe, expect, test } from "@jest/globals";
import ChangeEvent from "../../../../../Models/AnalyticsModels/ChangeEvent";
import Service from "../../../../../Models/DatabaseModels/Service";
import { Results } from "../../../../../Server/Services/AnalyticsDatabaseService";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import SpanService from "../../../../../Server/Services/SpanService";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import LlmCostRegressionDetector, {
  LLM_COST_MAX_INSIGHTS,
  LLM_COST_MIN_RECENT_CALLS,
  LlmCostRegressionDecision,
  LlmCostRegressionFinding,
  LlmCostSliceRow,
  LlmCostWindowMetrics,
} from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/LlmCostRegressionDetector";
import { InsightCandidate } from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import LlmConversationPrivacy from "../../../../../Server/Utils/LlmObservability/LlmConversationPrivacy";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import {
  ChangeEventAttribute,
  ChangeEventSource,
} from "../../../../../Utils/Telemetry/ChangeEventFields";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_A: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const RESTRICTED_SERVICE: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const NOW: Date = new Date("2026-12-07T15:00:00.000Z");

function makeResults(rows: Array<JSONObject>): Results {
  return {
    json: async (): Promise<{ data: Array<JSONObject> }> => {
      return { data: rows };
    },
  } as unknown as Results;
}

function makeWindow(
  overrides: Partial<LlmCostWindowMetrics> = {},
): LlmCostWindowMetrics {
  return {
    callCount: 100,
    conversationCount: 40,
    totalCostUsd: 1.0,
    totalTokens: 100_000,
    inputTokens: 80_000,
    outputTokens: 20_000,
    ...overrides,
  };
}

function makeRawStage1Row(overrides: Record<string, unknown> = {}): JSONObject {
  return {
    serviceId: SERVICE_A,
    model: "gpt-4o",
    operationName: "chat",
    provider: "openai",
    recentCallCount: "100",
    recentConversationCount: "40",
    recentTotalCostUsd: "3.0",
    recentTotalTokens: "300000",
    recentInputTokens: "240000",
    recentOutputTokens: "60000",
    baselineCallCount: "1000",
    baselineConversationCount: "400",
    baselineTotalCostUsd: "10.0",
    baselineTotalTokens: "1000000",
    baselineInputTokens: "800000",
    baselineOutputTokens: "200000",
    ...overrides,
  };
}

describe("LlmCostRegressionDetector — pure evaluateCostRegression", () => {
  test("flags >= 1.5x avg USD cost per call jump above meaningful cost floor", () => {
    // Baseline: $0.01/call -> Recent: $0.016/call (1.6x, +$0.006/call, $1.60 recent total).
    const decision: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: 100,
          conversationCount: 40,
          totalCostUsd: 1.6,
          totalTokens: 160_000,
        }),
        baseline24h: makeWindow({
          callCount: 1000,
          conversationCount: 400,
          totalCostUsd: 10.0,
          totalTokens: 1_000_000,
        }),
      });

    expect(decision.isRegression).toBe(true);
    expect(decision.regressionDriver).toBe("cost_per_call");
    expect(decision.baselineKind).toBe("prior_24h");
    expect(decision.costPerCallMultiplier).toBe(1.6);
    expect(decision.driverMultiplier).toBe(1.6);
    expect(decision.estimatedDailyCostIncreaseUsd).toBe(14.4);
    expect(decision.severity).toBe(AIInsightSeverity.Medium);
  });

  test("does NOT false-alarm on tiny $0.0001 -> $0.0003 USD diffs even at 3x jump", () => {
    const decision: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: 50,
          conversationCount: 25,
          totalCostUsd: 0.015, // $0.0003/call
          totalTokens: 10_000, // 200 tokens/call (below 500 token floor too)
          inputTokens: 8_000,
          outputTokens: 2_000,
        }),
        baseline24h: makeWindow({
          callCount: 500,
          conversationCount: 250,
          totalCostUsd: 0.05, // $0.0001/call
          totalTokens: 50_000, // 100 tokens/call
          inputTokens: 40_000,
          outputTokens: 10_000,
        }),
      });

    expect(decision.isRegression).toBe(false);
    expect(decision.costPerCallMultiplier).toBe(3);
  });

  test("does NOT false-alarm when total recent spend is below $0.50 floor and tokens did not cross token floor", () => {
    const decision: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: 25,
          conversationCount: 20,
          totalCostUsd: 0.25, // $0.01/call but only $0.25 total (< $0.50 floor)
          totalTokens: 10_000, // 400 tokens/call (< 500 floor)
          inputTokens: 8_000,
          outputTokens: 2_000,
        }),
        baseline24h: makeWindow({
          callCount: 250,
          conversationCount: 200,
          totalCostUsd: 1.0, // $0.004/call -> 2.5x
          totalTokens: 75_000, // 300 tokens/call -> 1.33x
          inputTokens: 60_000,
          outputTokens: 15_000,
        }),
      });

    expect(decision.isRegression).toBe(false);
  });

  test("rejects < 1.5x jump (1.4x)", () => {
    const decision: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: 100,
          conversationCount: 40,
          totalCostUsd: 1.4,
          totalTokens: 140_000,
        }),
        baseline24h: makeWindow({
          callCount: 1000,
          conversationCount: 400,
          totalCostUsd: 10.0,
          totalTokens: 1_000_000,
        }),
      });

    expect(decision.isRegression).toBe(false);
    expect(decision.costPerCallMultiplier).toBe(1.4);
  });

  test("detects unpriced/self-hosted model token-per-call regression when USD cost is 0", () => {
    // 1000 -> 1600 tokens/call (1.6x, >= 500 floor, +600 >= +250 delta).
    const decision: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: 50,
          conversationCount: 25,
          totalCostUsd: 0,
          totalTokens: 80_000,
          inputTokens: 60_000,
          outputTokens: 20_000,
        }),
        baseline24h: makeWindow({
          callCount: 500,
          conversationCount: 250,
          totalCostUsd: 0,
          totalTokens: 500_000,
          inputTokens: 350_000,
          outputTokens: 150_000,
        }),
      });

    expect(decision.isRegression).toBe(true);
    expect(decision.regressionDriver).toBe("tokens_per_call");
    expect(decision.tokensPerCallMultiplier).toBe(1.6);
  });

  test("detects per-conversation USD cost jump even when per-call cost is flat", () => {
    // $0.02/call constant, but calls/conv grew from 2 ($0.04/conv) to 4 ($0.08/conv).
    const decision: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: 60,
          conversationCount: 15,
          totalCostUsd: 1.2, // $0.02/call, $0.08/conv
          totalTokens: 60_000,
        }),
        baseline24h: makeWindow({
          callCount: 400,
          conversationCount: 200,
          totalCostUsd: 8.0, // $0.02/call, $0.04/conv
          totalTokens: 400_000,
        }),
      });

    expect(decision.isRegression).toBe(true);
    expect(decision.regressionDriver).toBe("cost_per_conversation");
    expect(decision.costPerCallMultiplier).toBe(1);
    expect(decision.costPerConversationMultiplier).toBe(2);
  });

  test("detects per-conversation token jump for unpriced models when per-call tokens are flat", () => {
    const decision: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: 60,
          conversationCount: 15,
          totalCostUsd: 0,
          totalTokens: 48_000, // 800/call, 3200/conv
          inputTokens: 36_000,
          outputTokens: 12_000,
        }),
        baseline24h: makeWindow({
          callCount: 400,
          conversationCount: 200,
          totalCostUsd: 0,
          totalTokens: 320_000, // 800/call, 1600/conv
          inputTokens: 240_000,
          outputTokens: 80_000,
        }),
      });

    expect(decision.isRegression).toBe(true);
    expect(decision.regressionDriver).toBe("tokens_per_conversation");
    expect(decision.tokensPerCallMultiplier).toBe(1);
    expect(decision.tokensPerConversationMultiplier).toBe(2);
  });

  test("falls back to prior 7d baseline when prior 24h lacks samples", () => {
    const decision: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: 40,
          conversationCount: 20,
          totalCostUsd: 2.0, // $0.05/call
          totalTokens: 120_000,
        }),
        baseline24h: makeWindow({
          callCount: 5, // below 20 floor!
          conversationCount: 3,
          totalCostUsd: 0.1,
          totalTokens: 5_000,
        }),
        baseline7d: makeWindow({
          callCount: 400,
          conversationCount: 200,
          totalCostUsd: 8.0, // $0.02/call -> 2.5x jump
          totalTokens: 400_000,
        }),
      });

    expect(decision.isRegression).toBe(true);
    expect(decision.baselineKind).toBe("prior_7d");
    expect(decision.costPerCallMultiplier).toBe(2.5);
  });

  test("enforces sample-size floors (< 20 recent calls and < 10 conversations rejected)", () => {
    const decision: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: LLM_COST_MIN_RECENT_CALLS - 1,
          conversationCount: 5,
          totalCostUsd: 5.0,
          totalTokens: 100_000,
        }),
        baseline24h: makeWindow({
          callCount: 500,
          conversationCount: 250,
          totalCostUsd: 5.0,
          totalTokens: 500_000,
        }),
      });

    expect(decision.isRegression).toBe(false);
  });

  test("scales multiplier threshold with sensitivityMultiplier and escalates High severity at >= 3x or >= $50/day", () => {
    // 2.0x jump: fires at sensitivity 1, suppressed at sensitivity 1.5 (requires 2.25x).
    const atDefault: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: 100,
          totalCostUsd: 2.0,
          totalTokens: 200_000,
        }),
        baseline24h: makeWindow({
          callCount: 1000,
          totalCostUsd: 10.0,
          totalTokens: 1_000_000,
        }),
        sensitivityMultiplier: 1,
      });
    const atHigherSensitivity: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        recent: makeWindow({
          callCount: 100,
          totalCostUsd: 2.0,
          totalTokens: 200_000,
        }),
        baseline24h: makeWindow({
          callCount: 1000,
          totalCostUsd: 10.0,
          totalTokens: 1_000_000,
        }),
        sensitivityMultiplier: 1.5,
      });
    const highSeverityByDailyUsd: LlmCostRegressionDecision =
      LlmCostRegressionDetector.evaluateCostRegression({
        // 2x jump, extra $3/hr = +$72/day (>= $50/day -> High).
        recent: makeWindow({
          callCount: 100,
          totalCostUsd: 6.0,
          totalTokens: 200_000,
        }),
        baseline24h: makeWindow({
          callCount: 1000,
          totalCostUsd: 30.0,
          totalTokens: 1_000_000,
        }),
      });

    expect(atDefault.isRegression).toBe(true);
    expect(atDefault.severity).toBe(AIInsightSeverity.Medium);
    expect(atHigherSensitivity.isRegression).toBe(false);
    expect(highSeverityByDailyUsd.isRegression).toBe(true);
    expect(highSeverityByDailyUsd.severity).toBe(AIInsightSeverity.High);
    expect(highSeverityByDailyUsd.estimatedDailyCostIncreaseUsd).toBe(72);
  });
});

describe("LlmCostRegressionDetector — fingerprints, caps, privacy & detect()", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("buildFingerprint is stable across ticks and distinct across models/operations", () => {
    const fp1: string = LlmCostRegressionDetector.buildFingerprint({
      serviceId: SERVICE_A.toUpperCase(),
      model: "gpt-4o",
      operationName: "chat",
    });
    const fp2: string = LlmCostRegressionDetector.buildFingerprint({
      serviceId: SERVICE_A,
      model: "gpt-4o",
      operationName: "chat",
    });
    const fpOther: string = LlmCostRegressionDetector.buildFingerprint({
      serviceId: SERVICE_A,
      model: "gpt-4o-mini",
      operationName: "chat",
    });

    expect(fp1).toBe(fp2);
    expect(fp1).toBe(`llm-cost-regression:${SERVICE_A}:gpt-4o:chat`);
    expect(fp1).not.toBe(fpOther);
  });

  test("caps findings at LLM_COST_MAX_INSIGHTS and excludes restricted services", () => {
    const rows: Array<LlmCostSliceRow> = [
      {
        serviceId: RESTRICTED_SERVICE.toUpperCase(),
        model: "claude-opus-4-1",
        operationName: "chat",
        provider: "anthropic",
        recent: makeWindow({
          callCount: 100,
          totalCostUsd: 20.0,
          totalTokens: 500_000,
        }),
        baseline24h: makeWindow({
          callCount: 1000,
          totalCostUsd: 20.0,
          totalTokens: 500_000,
        }),
      },
    ];

    for (let i: number = 0; i < LLM_COST_MAX_INSIGHTS + 3; i++) {
      rows.push({
        serviceId: SERVICE_A,
        model: `model-${i}`,
        operationName: "chat",
        provider: "openai",
        recent: makeWindow({
          callCount: 100,
          totalCostUsd: 2.0 + i,
          totalTokens: 200_000 + i * 50_000,
        }),
        baseline24h: makeWindow({
          callCount: 1000,
          totalCostUsd: 10.0,
          totalTokens: 1_000_000,
        }),
      });
    }

    const findings: Array<LlmCostRegressionFinding> =
      LlmCostRegressionDetector.evaluateRows({
        rows,
        restrictedServiceIds: new Set<string>([RESTRICTED_SERVICE]),
      });

    expect(findings).toHaveLength(LLM_COST_MAX_INSIGHTS);
    expect(
      findings.some((finding: LlmCostRegressionFinding): boolean => {
        return finding.row.serviceId.toLowerCase() === RESTRICTED_SERVICE;
      }),
    ).toBe(false);
    // Highest estimated daily cost increase first.
    expect(findings[0]!.row.model).toBe(`model-${LLM_COST_MAX_INSIGHTS + 2}`);
  });

  test("returns [] gracefully when no gen_ai.* spans exist (single query, no downstream reads)", async () => {
    jest
      .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
      .mockResolvedValue([]);
    const execSpy: jest.SpyInstance = jest
      .spyOn(SpanService, "executeQuery")
      .mockResolvedValue(makeResults([]));
    const serviceSpy: jest.SpyInstance = jest.spyOn(ServiceService, "findBy");
    const changeSpy: jest.SpyInstance = jest.spyOn(
      ChangeEventService,
      "findBy",
    );

    const candidates: Array<InsightCandidate> =
      await new LlmCostRegressionDetector().detect({
        projectId: PROJECT_ID,
        now: NOW,
      });

    expect(candidates).toEqual([]);
    expect(execSpy).toHaveBeenCalledTimes(1);
    expect(serviceSpy).not.toHaveBeenCalled();
    expect(changeSpy).not.toHaveBeenCalled();

    const statement: Statement = execSpy.mock.calls[0]![0] as Statement;
    expect(statement.query).toContain("isLlmSpan = 1");
    expect(statement.query).toContain("tokensCovered");
    expect(statement.query).toContain("costCovered");
    expect(statement.query).toContain("projectId =");
    expect(statement.query).not.toContain("llmUserMessagePreview");
    expect(statement.query).not.toContain("llmUserEmail");
    expect(statement.query).not.toContain("llmUserId");
    expect(statement.query).not.toContain("gen_ai.prompt");
    expect(statement.query).not.toContain("gen_ai.completion");
  });

  test("fails closed when LlmConversationPrivacy lookup throws (never reads ClickHouse)", async () => {
    jest
      .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
      .mockRejectedValue(new Error("privacy db unavailable"));
    const execSpy: jest.SpyInstance = jest.spyOn(SpanService, "executeQuery");

    await expect(
      new LlmCostRegressionDetector().detect({
        projectId: PROJECT_ID,
        now: NOW,
      }),
    ).rejects.toThrow("privacy db unavailable");

    expect(execSpy).not.toHaveBeenCalled();
  });

  test("correlates post-deploy cost regression, skips OneUptime-authored changes, and enforces LlmConversationPrivacy", async () => {
    jest
      .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
      .mockResolvedValue([RESTRICTED_SERVICE]);

    const execSpy: jest.SpyInstance = jest
      .spyOn(SpanService, "executeQuery")
      .mockResolvedValueOnce(
        makeResults([
          makeRawStage1Row({
            serviceId: RESTRICTED_SERVICE,
            recentTotalCostUsd: "50.0",
          }),
          makeRawStage1Row({
            serviceId: SERVICE_A,
            model: "gpt-4o",
            operationName: "chat",
            provider: "openai",
            recentCallCount: "100",
            recentConversationCount: "40",
            recentTotalCostUsd: "3.6",
            recentTotalTokens: "360000",
            recentInputTokens: "300000",
            recentOutputTokens: "60000",
            baselineCallCount: "1000",
            baselineConversationCount: "400",
            baselineTotalCostUsd: "12.0",
            baselineTotalTokens: "1200000",
            baselineInputTokens: "900000",
            baselineOutputTokens: "300000",
          }),
        ]),
      );

    jest.spyOn(ServiceService, "findBy").mockResolvedValue([
      {
        _id: new ObjectID(SERVICE_A),
        name: "support-copilot",
      } as unknown as Service,
    ]);

    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([
      // OneUptime-authored change should be ignored.
      {
        _id: new ObjectID("dddddddd-dddd-4ddd-8ddd-dddddddddddd"),
        time: new Date("2026-12-07T14:50:00.000Z"),
        eventType: "deployment",
        title: "OneUptime AI remediation",
        primaryEntityId: new ObjectID(SERVICE_A),
        attributes: {
          [ChangeEventAttribute.Source]: ChangeEventSource.OneUptimeAi,
          [ChangeEventAttribute.ServiceVersion]: "9.9.9",
        },
      } as unknown as ChangeEvent,
      // Real service deploy right before the regression window.
      {
        _id: new ObjectID("eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"),
        time: new Date("2026-12-07T14:05:00.000Z"),
        eventType: "deployment",
        title: "Deploy support-copilot 2.4.0",
        primaryEntityId: new ObjectID(SERVICE_A),
        attributes: {
          [ChangeEventAttribute.ServiceVersion]: "2.4.0",
          [ChangeEventAttribute.CommitSha]:
            "9f8e7d6c5b4a32109876543210fedcba98765432",
        },
      } as unknown as ChangeEvent,
    ]);

    const candidates: Array<InsightCandidate> =
      await new LlmCostRegressionDetector().detect({
        projectId: PROJECT_ID,
        now: NOW,
      });

    expect(candidates).toHaveLength(1);
    const candidate: InsightCandidate = candidates[0]!;
    expect(candidate.insightType).toBe(AIInsightType.LlmCostRegression);
    expect(candidate.serviceName).toBe("support-copilot");
    expect(candidate.severity).toBe(AIInsightSeverity.High);
    expect(candidate.title).toContain("after deploy 2.4.0");
    expect(candidate.evidence.llmCostRegression).toEqual(
      expect.objectContaining({
        serviceId: SERVICE_A,
        serviceName: "support-copilot",
        model: "gpt-4o",
        operationName: "chat",
        provider: "openai",
        regressionDriver: "cost_per_call",
        baselineKind: "post_deploy",
        costPerCallMultiplier: 3,
        estimatedDailyCostIncreaseUsd: 57.6,
        costIncreasePercent: 200,
        deployChangeId: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
        deployVersion: "2.4.0",
        deployCommitSha: "9f8e7d6",
      }),
    );

    // Stage 1 SQL excluded restricted service and skipped Stage 1b 7d fallback (since 24h had 1000 calls).
    expect(execSpy).toHaveBeenCalledTimes(1);
    const stage1Statement: Statement = execSpy.mock.calls[0]![0] as Statement;
    expect(stage1Statement.query).toContain("primaryEntityId NOT IN");
    expect(JSON.stringify(stage1Statement.query_params)).toContain(
      RESTRICTED_SERVICE,
    );
  });

  test("runs Stage 1b 7-day baseline fallback only when prior 24h lacks samples and degrades gracefully if ChangeEvent lookup fails", async () => {
    jest
      .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
      .mockResolvedValue([]);

    const execSpy: jest.SpyInstance = jest
      .spyOn(SpanService, "executeQuery")
      // Stage 1: sparse prior 24h (only 4 calls).
      .mockResolvedValueOnce(
        makeResults([
          makeRawStage1Row({
            serviceId: SERVICE_A,
            recentCallCount: "40",
            recentConversationCount: "20",
            recentTotalCostUsd: "2.0",
            recentTotalTokens: "120000",
            baselineCallCount: "4",
            baselineConversationCount: "2",
            baselineTotalCostUsd: "0.08",
            baselineTotalTokens: "4000",
          }),
        ]),
      )
      // Stage 1b: 7-day baseline has 400 calls @ $0.02/call.
      .mockResolvedValueOnce(
        makeResults([
          {
            serviceId: SERVICE_A,
            model: "gpt-4o",
            operationName: "chat",
            baselineCallCount: "400",
            baselineConversationCount: "200",
            baselineTotalCostUsd: "8.0",
            baselineTotalTokens: "400000",
            baselineInputTokens: "300000",
            baselineOutputTokens: "100000",
          },
        ]),
      );

    jest.spyOn(ServiceService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(ChangeEventService, "findBy")
      .mockRejectedValue(new Error("change event read timeout"));

    const candidates: Array<InsightCandidate> =
      await new LlmCostRegressionDetector().detect({
        projectId: PROJECT_ID,
        now: NOW,
      });

    expect(execSpy).toHaveBeenCalledTimes(2);
    expect(candidates).toHaveLength(1);
    expect(candidates[0]!.evidence.llmCostRegression?.baselineKind).toBe(
      "prior_7d",
    );
    expect(
      candidates[0]!.evidence.llmCostRegression?.costPerCallMultiplier,
    ).toBe(2.5);
    expect(
      candidates[0]!.evidence.llmCostRegression?.deployChangeId,
    ).toBeUndefined();
  });
});
