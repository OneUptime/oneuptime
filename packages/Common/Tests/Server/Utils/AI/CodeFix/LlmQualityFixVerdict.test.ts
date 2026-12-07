import { describe, expect, test } from "@jest/globals";
import { FixProductionVerdict } from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerdict";
import {
  LLM_QUALITY_FIX_THRESHOLDS,
  LlmQualityMeasure,
  assessCostFixQualityGuardrail,
  assessLlmLatencyGuardrail,
  decideLlmQualityBaseline,
  decideLlmQualityVerdict,
  describeLlmQualityTarget,
} from "../../../../../Server/Utils/AI/CodeFix/LlmQualityFixVerdict";
import { LlmQualityFixKind } from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";

const DEPLOYED_AT: Date = new Date("2026-10-10T10:00:00.000Z");
const HOUR_MS: number = 60 * 60 * 1000;
const GRACE_MS: number =
  LLM_QUALITY_FIX_THRESHOLDS.rolloutGraceMinutes * 60 * 1000;

function afterDeployHours(hours: number): Date {
  return new Date(DEPLOYED_AT.getTime() + GRACE_MS + hours * HOUR_MS);
}

describe("LlmQualityFixVerdict", () => {
  describe("describeLlmQualityTarget", () => {
    test("formats service, model, operation, agent, and tool cleanly", () => {
      expect(
        describeLlmQualityTarget({
          serviceName: "support-copilot",
          model: "gpt-4o",
          operationName: "chat",
        }),
      ).toContain("chat / gpt-4o");

      expect(
        describeLlmQualityTarget({
          serviceName: "support-copilot",
          agentName: "billing-agent",
          loopedToolName: "lookup_invoice",
        }),
      ).toContain("tool lookup_invoice / agent billing-agent");

      expect(describeLlmQualityTarget({})).toBe("the targeted LLM calls");
    });
  });

  describe("decideLlmQualityBaseline", () => {
    test("rejects thin BadAnswerRate baseline or 0% bad-answer baseline as Unverifiable", () => {
      const thin: FixProductionVerdict | null = decideLlmQualityBaseline({
        kind: LlmQualityFixKind.BadAnswerRate,
        baseline: {
          callCount: 10,
          badAnswerCount: 5,
          badAnswerRatePercent: 50,
        },
        targetLabel: '"chat / gpt-4o"',
      });
      expect(thin?.status).toBe(FixProductionStatus.Unverifiable);

      const zeroRate: FixProductionVerdict | null = decideLlmQualityBaseline({
        kind: LlmQualityFixKind.BadAnswerRate,
        baseline: {
          callCount: 100,
          badAnswerCount: 0,
          badAnswerRatePercent: 0,
        },
        targetLabel: '"chat / gpt-4o"',
      });
      expect(zeroRate?.status).toBe(FixProductionStatus.Unverifiable);

      const valid: FixProductionVerdict | null = decideLlmQualityBaseline({
        kind: LlmQualityFixKind.BadAnswerRate,
        baseline: {
          callCount: 100,
          badAnswerCount: 20,
          badAnswerRatePercent: 20,
        },
        targetLabel: '"chat / gpt-4o"',
      });
      expect(valid).toBeNull();
    });

    test("rejects thin ToolLoop baseline or missing signal as Unverifiable", () => {
      const thinConvs: FixProductionVerdict | null = decideLlmQualityBaseline({
        kind: LlmQualityFixKind.ToolLoop,
        baseline: {
          callCount: 50,
          conversationCount: 4,
          loopedConversationCount: 2,
          toolLoopRatePercent: 50,
        },
        targetLabel: '"billing-agent"',
        toolLoopMode: "repeated_tool_call",
      });
      expect(thinConvs?.status).toBe(FixProductionStatus.Unverifiable);

      const zeroLoops: FixProductionVerdict | null = decideLlmQualityBaseline({
        kind: LlmQualityFixKind.ToolLoop,
        baseline: {
          callCount: 80,
          conversationCount: 20,
          loopedConversationCount: 0,
          toolLoopRatePercent: 0,
        },
        targetLabel: '"billing-agent"',
        toolLoopMode: "repeated_tool_call",
      });
      expect(zeroLoops?.status).toBe(FixProductionStatus.Unverifiable);

      const valid: FixProductionVerdict | null = decideLlmQualityBaseline({
        kind: LlmQualityFixKind.ToolLoop,
        baseline: {
          callCount: 120,
          conversationCount: 20,
          loopedConversationCount: 6,
          toolLoopRatePercent: 30,
          avgTurnsPerConversation: 12,
        },
        targetLabel: '"billing-agent"',
        toolLoopMode: "both",
      });
      expect(valid).toBeNull();
    });

    test("rejects thin CostRegression baseline or zero cost/tokens as Unverifiable", () => {
      const thin: FixProductionVerdict | null = decideLlmQualityBaseline({
        kind: LlmQualityFixKind.CostRegression,
        baseline: {
          callCount: 5,
          avgCostPerCallUsd: 0.1,
          avgTokensPerCall: 4000,
        },
        targetLabel: '"summarize / gpt-4o"',
      });
      expect(thin?.status).toBe(FixProductionStatus.Unverifiable);

      const zeroUsage: FixProductionVerdict | null = decideLlmQualityBaseline({
        kind: LlmQualityFixKind.CostRegression,
        baseline: { callCount: 50, avgCostPerCallUsd: 0, avgTokensPerCall: 0 },
        targetLabel: '"summarize / gpt-4o"',
      });
      expect(zeroUsage?.status).toBe(FixProductionStatus.Unverifiable);

      const valid: FixProductionVerdict | null = decideLlmQualityBaseline({
        kind: LlmQualityFixKind.CostRegression,
        baseline: {
          callCount: 100,
          avgCostPerCallUsd: 0.08,
          avgTokensPerCall: 4500,
        },
        targetLabel: '"summarize / gpt-4o"',
      });
      expect(valid).toBeNull();
    });
  });

  describe("BadAnswerRate mode", () => {
    const baseline: LlmQualityMeasure = {
      callCount: 200,
      badAnswerCount: 50,
      badAnswerRatePercent: 25,
      p99LatencyMs: 1200,
      latencySpanCount: 200,
    };

    test("stays Watching during first 24h deploy-wait window", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.BadAnswerRate,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(12),
        baseline,
        sinceDeploy: null,
        deployLabel: "deploy v2.1.0",
        targetLabel: '"chat / gpt-4o"',
      });

      expect(verdict.status).toBe(FixProductionStatus.Watching);
      expect(verdict.summary).toContain("run for a day");
    });

    test("handles insufficient post-deploy calls: Watching before maxWatchDays, Unverifiable after", () => {
      const thinAfter: LlmQualityMeasure = {
        callCount: 8,
        badAnswerCount: 0,
        badAnswerRatePercent: 0,
      };

      const day2: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.BadAnswerRate,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(48),
        baseline,
        sinceDeploy: thinAfter,
        deployLabel: "deploy v2.1.0",
        targetLabel: '"chat / gpt-4o"',
      });
      expect(day2.status).toBe(FixProductionStatus.Watching);

      const day7: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.BadAnswerRate,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(24 * 7),
        baseline,
        sinceDeploy: thinAfter,
        deployLabel: "deploy v2.1.0",
        targetLabel: '"chat / gpt-4o"',
      });
      expect(day7.status).toBe(FixProductionStatus.Unverifiable);
    });

    test("settles Verified when bad-answer rate drops sharply and latency stays within guardrail", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.BadAnswerRate,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(25),
        baseline,
        sinceDeploy: {
          callCount: 150,
          badAnswerCount: 6,
          badAnswerRatePercent: 4,
          p99LatencyMs: 1320, // 1.1x (+120ms) — within guardrail
          latencySpanCount: 150,
        },
        deployLabel: "deploy v2.1.0",
        targetLabel: '"chat / gpt-4o"',
      });

      expect(verdict.status).toBe(FixProductionStatus.Verified);
      expect(verdict.summary).toContain("25%");
      expect(verdict.summary).toContain("4%");
      expect(verdict.summary).toContain("within latency guardrail");
    });

    test("rejects Verified -> Regressed when bad-answer rate drops BUT LLM p99 latency regresses", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.BadAnswerRate,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(25),
        baseline,
        sinceDeploy: {
          callCount: 150,
          badAnswerCount: 3,
          badAnswerRatePercent: 2,
          p99LatencyMs: 2100, // 1.75x (+900ms) -> latency guardrail failure!
          latencySpanCount: 150,
        },
        deployLabel: "deploy v2.1.0",
        targetLabel: '"chat / gpt-4o"',
      });

      expect(verdict.status).toBe(FixProductionStatus.Regressed);
      expect(verdict.summary).toContain("Latency guardrail failed");
    });

    test("settles Regressed when bad-answer rate stays flat or worsens", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.BadAnswerRate,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(26),
        baseline,
        sinceDeploy: {
          callCount: 120,
          badAnswerCount: 33,
          badAnswerRatePercent: 27.5,
          p99LatencyMs: 1150,
          latencySpanCount: 120,
        },
        deployLabel: "deploy v2.1.0",
        targetLabel: '"chat / gpt-4o"',
      });

      expect(verdict.status).toBe(FixProductionStatus.Regressed);
      expect(verdict.summary).toContain("did not reduce bad answers");
    });

    test("keeps Watching on partial improvement and settles Unverifiable at maxWatchDays", () => {
      const partial: LlmQualityMeasure = {
        callCount: 100,
        badAnswerCount: 20,
        badAnswerRatePercent: 20, // 20% relative drop < 30% threshold
        p99LatencyMs: 1200,
        latencySpanCount: 100,
      };

      const day2: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.BadAnswerRate,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(48),
        baseline,
        sinceDeploy: partial,
        deployLabel: "deploy v2.1.0",
        targetLabel: '"chat / gpt-4o"',
      });
      expect(day2.status).toBe(FixProductionStatus.Watching);

      const day7: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.BadAnswerRate,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(24 * 7),
        baseline,
        sinceDeploy: partial,
        deployLabel: "deploy v2.1.0",
        targetLabel: '"chat / gpt-4o"',
      });
      expect(day7.status).toBe(FixProductionStatus.Unverifiable);
    });
  });

  describe("ToolLoop mode", () => {
    const baseline: LlmQualityMeasure = {
      callCount: 400,
      conversationCount: 40,
      loopedConversationCount: 12,
      toolLoopRatePercent: 30,
      avgTurnsPerConversation: 12.5,
      p99LatencyMs: 1500,
      latencySpanCount: 400,
    };

    test("settles Verified when repeated tool-loop rate drops to 0% and avg turns drop", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.ToolLoop,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(26),
        baseline,
        sinceDeploy: {
          callCount: 160,
          conversationCount: 35,
          loopedConversationCount: 0,
          toolLoopRatePercent: 0,
          avgTurnsPerConversation: 4.5,
          p99LatencyMs: 1450,
          latencySpanCount: 160,
        },
        deployLabel: "deploy v2.2.0",
        targetLabel: '"tool lookup_invoice / agent billing-agent"',
        toolLoopMode: "both",
      });

      expect(verdict.status).toBe(FixProductionStatus.Verified);
      expect(verdict.summary).toContain("tool-loop rate fell from 30% to 0%");
      expect(verdict.summary).toContain("avg turns fell from 12.5 to 4.5");
    });

    test("settles Regressed when tool-loop rate stays flat or avg turns worsen", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.ToolLoop,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(26),
        baseline,
        sinceDeploy: {
          callCount: 350,
          conversationCount: 30,
          loopedConversationCount: 2,
          toolLoopRatePercent: 6.7,
          avgTurnsPerConversation: 14, // worse than 12.5 baseline!
          p99LatencyMs: 1500,
          latencySpanCount: 350,
        },
        deployLabel: "deploy v2.2.0",
        targetLabel: '"billing-agent"',
        toolLoopMode: "both",
      });

      expect(verdict.status).toBe(FixProductionStatus.Regressed);
      expect(verdict.summary).toContain("avg turns stayed at 14");
    });

    test("rejects ToolLoop fix on LLM p99 latency regression", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.ToolLoop,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(26),
        baseline,
        sinceDeploy: {
          callCount: 140,
          conversationCount: 35,
          loopedConversationCount: 0,
          toolLoopRatePercent: 0,
          avgTurnsPerConversation: 4,
          p99LatencyMs: 2500, // 1.67x (+1000ms)
          latencySpanCount: 140,
        },
        deployLabel: "deploy v2.2.0",
        targetLabel: '"billing-agent"',
        toolLoopMode: "repeated_tool_call",
      });

      expect(verdict.status).toBe(FixProductionStatus.Regressed);
      expect(verdict.summary).toContain("Latency guardrail failed");
    });

    test("handles turns_spike mode independently", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.ToolLoop,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(26),
        baseline: {
          callCount: 300,
          conversationCount: 30,
          avgTurnsPerConversation: 14,
          p99LatencyMs: 1000,
          latencySpanCount: 300,
        },
        sinceDeploy: {
          callCount: 150,
          conversationCount: 30,
          avgTurnsPerConversation: 6,
          p99LatencyMs: 950,
          latencySpanCount: 150,
        },
        deployLabel: "deploy v2.2.0",
        targetLabel: '"triage-agent"',
        toolLoopMode: "turns_spike",
      });

      expect(verdict.status).toBe(FixProductionStatus.Verified);
      expect(verdict.summary).toContain("avg turns fell from 14 to 6");
    });
  });

  describe("CostRegression mode", () => {
    const baseline: LlmQualityMeasure = {
      callCount: 300,
      conversationCount: 60,
      avgCostPerCallUsd: 0.08,
      avgTokensPerCall: 4800,
      avgCostPerConversationUsd: 0.4,
      avgTokensPerConversation: 24000,
      badAnswerRatePercent: 2,
      p99LatencyMs: 1400,
      latencySpanCount: 300,
    };

    test("settles Verified when cost per call drops >= 15% with stable latency and quality", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.CostRegression,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(25),
        baseline,
        sinceDeploy: {
          callCount: 250,
          conversationCount: 50,
          avgCostPerCallUsd: 0.04,
          avgTokensPerCall: 2200,
          badAnswerRatePercent: 2.4,
          p99LatencyMs: 1100,
          latencySpanCount: 250,
        },
        deployLabel: "deploy v2.3.0",
        targetLabel: '"summarize_ticket / gpt-4o"',
        regressionDriver: "cost_per_call",
      });

      expect(verdict.status).toBe(FixProductionStatus.Verified);
      expect(verdict.summary).toContain("-50%");
    });

    test("verifies tokens_per_call and cost_per_conversation drivers", () => {
      const tokensVerdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.CostRegression,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(25),
        baseline,
        sinceDeploy: {
          callCount: 100,
          avgTokensPerCall: 2400,
          p99LatencyMs: 1300,
          latencySpanCount: 100,
        },
        deployLabel: "deploy v2.3.0",
        targetLabel: '"summarize_ticket"',
        regressionDriver: "tokens_per_call",
      });
      expect(tokensVerdict.status).toBe(FixProductionStatus.Verified);
      expect(tokensVerdict.summary).toContain("Avg tokens per call");

      const convVerdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.CostRegression,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(25),
        baseline,
        sinceDeploy: {
          callCount: 100,
          conversationCount: 25,
          avgCostPerConversationUsd: 0.2,
          p99LatencyMs: 1350,
          latencySpanCount: 100,
        },
        deployLabel: "deploy v2.3.0",
        targetLabel: '"summarize_ticket"',
        regressionDriver: "cost_per_conversation",
      });
      expect(convVerdict.status).toBe(FixProductionStatus.Verified);
      expect(convVerdict.summary).toContain("Avg cost per conversation");
    });

    test("downgrades CostRegression to Regressed if bad-answer rate spikes after cutting cost", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.CostRegression,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(25),
        baseline,
        sinceDeploy: {
          callCount: 200,
          avgCostPerCallUsd: 0.02, // 75% cheaper...
          avgTokensPerCall: 1000,
          badAnswerRatePercent: 18, // ...but broke answer quality (2% -> 18%)!
          p99LatencyMs: 900,
          latencySpanCount: 200,
        },
        deployLabel: "deploy v2.3.0",
        targetLabel: '"summarize_ticket / gpt-4o"',
        regressionDriver: "cost_per_call",
      });

      expect(verdict.status).toBe(FixProductionStatus.Regressed);
      expect(verdict.summary).toContain("Answer-quality guardrail failed");
    });

    test("downgrades CostRegression to Regressed if latency regresses", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.CostRegression,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(25),
        baseline,
        sinceDeploy: {
          callCount: 200,
          avgCostPerCallUsd: 0.03,
          avgTokensPerCall: 1800,
          badAnswerRatePercent: 2,
          p99LatencyMs: 2200, // 1.57x (+800ms)
          latencySpanCount: 200,
        },
        deployLabel: "deploy v2.3.0",
        targetLabel: '"summarize_ticket / gpt-4o"',
        regressionDriver: "cost_per_call",
      });

      expect(verdict.status).toBe(FixProductionStatus.Regressed);
      expect(verdict.summary).toContain("Latency guardrail failed");
    });

    test("settles Regressed when cost stays flat or increases", () => {
      const verdict: FixProductionVerdict = decideLlmQualityVerdict({
        kind: LlmQualityFixKind.CostRegression,
        deployedAt: DEPLOYED_AT,
        now: afterDeployHours(25),
        baseline,
        sinceDeploy: {
          callCount: 200,
          avgCostPerCallUsd: 0.09,
          avgTokensPerCall: 5200,
          badAnswerRatePercent: 2,
          p99LatencyMs: 1300,
          latencySpanCount: 200,
        },
        deployLabel: "deploy v2.3.0",
        targetLabel: '"summarize_ticket / gpt-4o"',
        regressionDriver: "cost_per_call",
      });

      expect(verdict.status).toBe(FixProductionStatus.Regressed);
      expect(verdict.summary).toContain("did not drop");
    });
  });

  describe("Guardrail boundary helpers", () => {
    test("assessLlmLatencyGuardrail requires both ratio >= 1.25x AND increase >= 250ms AND >= 20 spans", () => {
      // Sub-250ms increase on fast call does not trip.
      expect(
        assessLlmLatencyGuardrail({
          baseline: { callCount: 50, p99LatencyMs: 300, latencySpanCount: 50 },
          sinceDeploy: {
            callCount: 50,
            p99LatencyMs: 500, // 1.67x, but +200ms < 250ms
            latencySpanCount: 50,
          },
        }).hasRegression,
      ).toBe(false);

      // Too few spans does not trip.
      expect(
        assessLlmLatencyGuardrail({
          baseline: { callCount: 50, p99LatencyMs: 1000, latencySpanCount: 10 },
          sinceDeploy: {
            callCount: 50,
            p99LatencyMs: 3000,
            latencySpanCount: 50,
          },
        }).hasRegression,
      ).toBe(false);

      // Both thresholds crossed trips.
      expect(
        assessLlmLatencyGuardrail({
          baseline: { callCount: 50, p99LatencyMs: 1000, latencySpanCount: 20 },
          sinceDeploy: {
            callCount: 50,
            p99LatencyMs: 1300, // 1.3x and +300ms
            latencySpanCount: 20,
          },
        }).hasRegression,
      ).toBe(true);
    });

    test("assessCostFixQualityGuardrail ignores small normal jitter", () => {
      expect(
        assessCostFixQualityGuardrail({
          baseline: { callCount: 100, badAnswerRatePercent: 2 },
          sinceDeploy: { callCount: 100, badAnswerRatePercent: 3.5 },
        }).hasRegression,
      ).toBe(false);
    });
  });
});
