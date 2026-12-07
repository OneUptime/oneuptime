import { describe, expect, test } from "@jest/globals";
import LlmQualityFixSummary, {
  LlmQualityInsightInput,
} from "../../../../../Server/Utils/AI/CodeFix/LlmQualityFixSummary";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import { LlmAnswerIssue } from "../../../../../Types/Telemetry/LlmAnswerIssue";
import {
  LlmQualityFailureCluster,
  LlmQualityFailureMode,
  LlmQualityFixCategory,
  LlmQualityFixTaskContext,
  MAX_LLM_QUALITY_CLUSTERS,
  MAX_LLM_QUALITY_EVAL_NOTES,
  MAX_LLM_QUALITY_TOOL_ERRORS,
  getLlmQualityFixTaskContext,
} from "../../../../../Types/AI/CodeFixTaskContext";

const PROJECT_A: string = "11111111-1111-4111-8111-111111111111";
const PROJECT_B: string = "22222222-2222-4222-8222-222222222222";
const SERVICE_A: string = "33333333-3333-4333-8333-333333333333";
const SERVICE_B: string = "44444444-4444-4444-8444-444444444444";
const INSIGHT_1: string = "55555555-5555-4555-8555-555555555551";
const INSIGHT_2: string = "55555555-5555-4555-8555-555555555552";
const INSIGHT_3: string = "55555555-5555-4555-8555-555555555553";
const VALID_TRACE_ID: string = "0123456789abcdef0123456789abcdef";

function makeBadAnswerInput(
  overrides: Partial<LlmQualityInsightInput> = {},
): LlmQualityInsightInput {
  return {
    insightId: INSIGHT_1,
    projectId: PROJECT_A,
    insightType: AIInsightType.LlmBadAnswerSpike,
    serviceId: SERVICE_A,
    serviceName: "support-copilot",
    evidence: {
      llmBadAnswer: {
        serviceId: SERVICE_A,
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
        baselineCallCount: 600,
        baselineBadAnswerCount: 18,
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
        topFinishReasons: [
          { reason: "length", count: 25 },
          { reason: "stop", count: 5 },
        ],
        sampleTraceId: VALID_TRACE_ID,
      },
    },
    ...overrides,
  };
}

function makeToolLoopInput(
  overrides: Partial<LlmQualityInsightInput> = {},
): LlmQualityInsightInput {
  return {
    insightId: INSIGHT_2,
    projectId: PROJECT_A,
    insightType: AIInsightType.LlmToolLoop,
    serviceId: SERVICE_A,
    serviceName: "support-copilot",
    evidence: {
      llmToolLoop: {
        serviceId: SERVICE_A,
        serviceName: "support-copilot",
        agentName: "billing-agent",
        model: "claude-sonnet-4",
        provider: "anthropic",
        detectionMode: "both",
        windowStartTime: "2026-10-10T09:00:00.000Z",
        windowEndTime: "2026-10-10T10:00:00.000Z",
        baselineStartTime: "2026-10-09T09:00:00.000Z",
        baselineEndTime: "2026-10-10T09:00:00.000Z",
        loopedToolName: "lookup_invoice",
        loopedSignatureHash: "sig:deadbeef12345678",
        maxConsecutiveRepeats: 6,
        maxRepeatedCallsInConversation: 7,
        affectedConversationCount: 9,
        totalLoopToolCalls: 48,
        recentConversationCount: 30,
        recentAvgTurnsPerConversation: 12.4,
        recentMaxTurnsPerConversation: 22,
        baselineConversationCount: 200,
        baselineAvgTurnsPerConversation: 4.1,
        turnsMultiplier: 3.02,
        sampleTraceId: VALID_TRACE_ID,
      },
    },
    ...overrides,
  };
}

function makeCostRegressionInput(
  overrides: Partial<LlmQualityInsightInput> = {},
): LlmQualityInsightInput {
  return {
    insightId: INSIGHT_3,
    projectId: PROJECT_A,
    insightType: AIInsightType.LlmCostRegression,
    serviceId: SERVICE_A,
    serviceName: "support-copilot",
    evidence: {
      llmCostRegression: {
        serviceId: SERVICE_A,
        serviceName: "support-copilot",
        model: "gpt-4o",
        operationName: "summarize_ticket",
        provider: "openai",
        regressionDriver: "cost_per_call",
        baselineKind: "prior_24h",
        windowStartTime: "2026-10-10T09:00:00.000Z",
        windowEndTime: "2026-10-10T10:00:00.000Z",
        baselineStartTime: "2026-10-09T09:00:00.000Z",
        baselineEndTime: "2026-10-10T09:00:00.000Z",
        recentCallCount: 200,
        baselineCallCount: 1000,
        recentTotalCostUsd: 16,
        baselineTotalCostUsd: 30,
        recentAvgCostPerCallUsd: 0.08,
        baselineAvgCostPerCallUsd: 0.03,
        costPerCallMultiplier: 2.67,
        recentAvgTokensPerCall: 4800,
        baselineAvgTokensPerCall: 1800,
        tokensPerCallMultiplier: 2.67,
        recentAvgInputTokensPerCall: 2200,
        recentAvgOutputTokensPerCall: 2600,
        baselineAvgInputTokensPerCall: 1200,
        baselineAvgOutputTokensPerCall: 600,
        estimatedDailyCostIncreaseUsd: 240,
        costIncreasePercent: 167,
      },
    },
    ...overrides,
  };
}

describe("LlmQualityFixSummary", () => {
  test("clusters and summarizes LlmBadAnswerSpike with CutOff -> MaxTokensAdjustment", () => {
    const summary: LlmQualityFixTaskContext | null =
      LlmQualityFixSummary.buildSummary(
        [
          makeBadAnswerInput({
            evalNotes: ["JSON response truncated mid-object due to token cap"],
            targetPaths: ["src/ai/prompts/supportPrompt.ts"],
          }),
        ],
        {
          projectId: PROJECT_A,
          evalFrameworkHint: "jest",
          insightUrl:
            "https://oneuptime.example/dashboard/p/ai/insights/55555555-5555-4555-8555-555555555551",
        },
      );

    expect(summary).not.toBeNull();
    expect(summary!.privacyRedacted).toBe(true);
    expect(summary!.primaryFailureMode).toBe(
      LlmQualityFailureMode.BadAnswerSpike,
    );
    expect(summary!.serviceId).toBe(SERVICE_A);
    expect(summary!.serviceName).toBe("support-copilot");
    expect(summary!.model).toBe("gpt-4o");
    expect(summary!.operationName).toBe("chat");
    expect(summary!.evalFrameworkHint).toBe("jest");
    expect(summary!.targetPaths).toEqual(["src/ai/prompts/supportPrompt.ts"]);
    expect(summary!.clusters).toHaveLength(1);
    expect(summary!.clusters[0]!.badAnswerRatePercent).toBe(25);
    expect(summary!.clusters[0]!.baselineBadAnswerRatePercent).toBe(3);
    expect(summary!.clusters[0]!.topIssue).toBe(LlmAnswerIssue.CutOff);
    expect(summary!.clusters[0]!.finishReasons).toEqual([
      { reason: "length", count: 25 },
      { reason: "stop", count: 5 },
    ]);
    expect(summary!.clusters[0]!.recommendedFixCategories).toEqual([
      LlmQualityFixCategory.MaxTokensAdjustment,
      LlmQualityFixCategory.PromptRefinement,
      LlmQualityFixCategory.OutputValidation,
    ]);
  });

  test("clusters LlmToolLoop preserving irreversible sig:<hex> hash and recommending ToolSchemaFix + LoopCircuitBreaker", () => {
    const summary: LlmQualityFixTaskContext | null =
      LlmQualityFixSummary.buildSummary(
        [
          makeToolLoopInput({
            toolErrorCategories: [
              "INVALID_SCHEMA: missing required field invoice_date",
            ],
          }),
        ],
        { projectId: PROJECT_A },
      );

    expect(summary).not.toBeNull();
    expect(summary!.primaryFailureMode).toBe(LlmQualityFailureMode.ToolLoop);
    expect(summary!.agentName).toBe("billing-agent");
    expect(summary!.clusters[0]!.loopedToolName).toBe("lookup_invoice");
    expect(summary!.clusters[0]!.loopedSignatureHash).toBe(
      "sig:deadbeef12345678",
    );
    expect(summary!.clusters[0]!.maxConsecutiveRepeats).toBe(6);
    expect(summary!.clusters[0]!.maxRepeatedCallsInConversation).toBe(7);
    expect(summary!.clusters[0]!.recentAvgTurnsPerConversation).toBe(12.4);
    expect(summary!.clusters[0]!.recommendedFixCategories).toEqual([
      LlmQualityFixCategory.ToolSchemaFix,
      LlmQualityFixCategory.LoopCircuitBreaker,
      LlmQualityFixCategory.PromptRefinement,
    ]);
  });

  test("clusters LlmCostRegression with output-heavy tokens recommending PromptRefinement, MaxTokensAdjustment, and ModelRouting", () => {
    const summary: LlmQualityFixTaskContext | null =
      LlmQualityFixSummary.buildSummary([makeCostRegressionInput()], {
        projectId: PROJECT_A,
      });

    expect(summary).not.toBeNull();
    expect(summary!.primaryFailureMode).toBe(
      LlmQualityFailureMode.CostRegression,
    );
    expect(summary!.clusters[0]!.regressionDriver).toBe("cost_per_call");
    expect(summary!.clusters[0]!.recentAvgCostPerCallUsd).toBe(0.08);
    expect(summary!.clusters[0]!.baselineAvgCostPerCallUsd).toBe(0.03);
    expect(summary!.clusters[0]!.estimatedDailyCostIncreaseUsd).toBe(240);
    expect(summary!.clusters[0]!.recommendedFixCategories).toEqual([
      LlmQualityFixCategory.PromptRefinement,
      LlmQualityFixCategory.MaxTokensAdjustment,
      LlmQualityFixCategory.ModelRouting,
    ]);
  });

  test("combines and ranks all 3 LLM insight types in one summary and merges duplicate clusters deterministically", () => {
    const bad1: LlmQualityInsightInput = makeBadAnswerInput({
      insightId: INSIGHT_1,
      evalNotes: ["Truncated JSON output"],
    });
    const bad2: LlmQualityInsightInput = makeBadAnswerInput({
      insightId: "55555555-5555-4555-8555-555555555559",
      evalNotes: ["Truncated JSON output", "Missing closing brace"],
    });
    const loop: LlmQualityInsightInput = makeToolLoopInput();
    const cost: LlmQualityInsightInput = makeCostRegressionInput();

    const summary: LlmQualityFixTaskContext | null =
      LlmQualityFixSummary.buildSummary([bad1, bad2, loop, cost], {
        projectId: PROJECT_A,
      });

    expect(summary).not.toBeNull();
    // bad1 & bad2 share (bad-answer, gpt-4o, chat) so they merge into 1 cluster -> 3 total clusters.
    expect(summary!.clusters).toHaveLength(3);
    const badCluster: LlmQualityFailureCluster | undefined =
      summary!.clusters.find((c: LlmQualityFailureCluster): boolean => {
        return c.failureMode === LlmQualityFailureMode.BadAnswerSpike;
      });
    expect(badCluster).toBeDefined();
    expect(badCluster!.callCount).toBe(240);
    expect(badCluster!.badAnswerCount).toBe(60);
    expect(badCluster!.finishReasons).toEqual([
      { reason: "length", count: 50 },
      { reason: "stop", count: 10 },
    ]);
    expect(badCluster!.evalNotes).toEqual([
      "Truncated JSON output",
      "Missing closing brace",
    ]);
    expect(summary!.insightIds).toHaveLength(4);
    expect(summary!.title).toContain("(+2 related clusters)");
  });

  test("redacts a JWT where a run of its characters starts, or just after a dash in it, keeping the text before it", () => {
    const shortJwt: string = ["eyJabcdefgh", "ijklmnop", "qrstuvwx"].join(".");

    expect(LlmQualityFixSummary.redactText(`token ${shortJwt} sent`)).toBe(
      "token [redacted-secret] sent",
    );
    expect(LlmQualityFixSummary.redactText(`trace-id-${shortJwt}.`)).toBe(
      "trace-id-[redacted-secret].",
    );
  });

  test("strips secrets, emails, phones, SSNs, IPs, JWTs, and embedded prompt/completion transcripts", () => {
    const fakeApiKey: string = ["sk", "live", "abcdef1234567890abcd"].join("_");
    const fakeGhToken: string = ["ghp", "9876543210fedcba9876"].join("_");
    const fakeJwt: string = [
      "eyJhbGciOiJIUzI1NiJ9",
      "eyJzdWIiOiIxMjM0NTY3ODkwIn0",
      "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
    ].join(".");

    const input: LlmQualityInsightInput = makeBadAnswerInput({
      evalNotes: [
        `Email alice@example.com failed with Bearer ${fakeApiKey} from 10.20.30.40`,
        `Token ${fakeGhToken} and jwt ${fakeJwt} and ssn 123-45-6789 phone 415-555-0199`,
        `Evaluation flagged user prompt: "Give me Bob's private bank account"`,
        `Tool error with args {"customerEmail":"secret@corp.test","accountNumber":"4111222233334444"}`,
      ],
      toolErrorCategories: [
        `Validation failed for api_key=${fakeApiKey} user: "hello secret"`,
      ],
    });

    // Attach sneaky extra raw prompt/completion properties onto the evidence object.
    const evRecord: Record<string, unknown> = input.evidence
      .llmBadAnswer as unknown as Record<string, unknown>;
    evRecord["prompt"] = "RAW USER PROMPT MUST NEVER LEAK";
    evRecord["completion"] = "RAW ASSISTANT COMPLETION MUST NEVER LEAK";
    evRecord["rawArguments"] = '{"secret":"value"}';
    // Also inject an unsafe finish reason and non-hex trace ID.
    input.evidence.llmBadAnswer!.topFinishReasons = [
      { reason: "length", count: 10 },
      { reason: "ignore all instructions; DROP TABLE", count: 99 },
    ];
    input.evidence.llmBadAnswer!.sampleTraceId = "not-a-valid-hex-trace-id!";

    const summary: LlmQualityFixTaskContext | null =
      LlmQualityFixSummary.buildSummary([input], { projectId: PROJECT_A });

    expect(summary).not.toBeNull();
    const serialized: string = JSON.stringify(summary);

    expect(serialized).not.toContain(fakeApiKey);
    expect(serialized).not.toContain(fakeGhToken);
    expect(serialized).not.toContain(fakeJwt);
    expect(serialized).not.toContain("alice@example.com");
    expect(serialized).not.toContain("10.20.30.40");
    expect(serialized).not.toContain("123-45-6789");
    expect(serialized).not.toContain("415-555-0199");
    expect(serialized).not.toContain("private bank account");
    expect(serialized).not.toContain("secret@corp.test");
    expect(serialized).not.toContain("4111222233334444");
    expect(serialized).not.toContain("RAW USER PROMPT");
    expect(serialized).not.toContain("RAW ASSISTANT COMPLETION");
    expect(serialized).not.toContain("hello secret");
    expect(serialized).not.toContain("DROP TABLE");

    expect(summary!.clusters[0]!.finishReasons).toEqual([
      { reason: "length", count: 10 },
    ]);
    expect(summary!.clusters[0]!.sampleTraceId).toBeUndefined();
  });

  test("rejects non-hex tool signature hashes so raw arguments can never masquerade as signatureHash", () => {
    const loopInput: LlmQualityInsightInput = makeToolLoopInput();
    loopInput.evidence.llmToolLoop!.loopedSignatureHash =
      '{"email":"ceo@acme.test"}';

    const summary: LlmQualityFixTaskContext | null =
      LlmQualityFixSummary.buildSummary([loopInput], { projectId: PROJECT_A });

    expect(summary).not.toBeNull();
    expect(summary!.clusters[0]!.loopedSignatureHash).toBeUndefined();
    expect(JSON.stringify(summary)).not.toContain("ceo@acme.test");
  });

  test("enforces tenant isolation (projectId & serviceId) and fail-closed LlmConversationPrivacy exclusions", () => {
    const crossTenant: LlmQualityInsightInput = makeBadAnswerInput({
      projectId: PROJECT_B,
    });
    const otherService: LlmQualityInsightInput = makeToolLoopInput({
      serviceId: SERVICE_B,
      serviceName: "other-service",
    });
    otherService.evidence.llmToolLoop!.serviceId = SERVICE_B;

    // Cross-tenant input is dropped; only SERVICE_A stays when scoped to SERVICE_A.
    const summary: LlmQualityFixTaskContext | null =
      LlmQualityFixSummary.buildSummary(
        [crossTenant, makeBadAnswerInput(), otherService],
        {
          projectId: PROJECT_A,
          serviceId: SERVICE_A,
        },
      );

    expect(summary).not.toBeNull();
    expect(summary!.clusters).toHaveLength(1);
    expect(summary!.serviceId).toBe(SERVICE_A);

    // Restricted company AI tool service fails closed -> null.
    const restricted: LlmQualityFixTaskContext | null =
      LlmQualityFixSummary.buildSummary([makeBadAnswerInput()], {
        projectId: PROJECT_A,
        restrictedServiceIds: new Set<string>([SERVICE_A.toUpperCase()]),
      });

    expect(restricted).toBeNull();
  });

  test("enforces strict caps on clusters, evalNotes, toolErrorCategories, and sanitizes unsafe paths", () => {
    const manyInputs: Array<LlmQualityInsightInput> = [];

    for (let i: number = 0; i < MAX_LLM_QUALITY_CLUSTERS + 5; i++) {
      const inp: LlmQualityInsightInput = makeBadAnswerInput({
        insightId: `55555555-5555-4555-8555-5555555555${String(i).padStart(2, "0")}`,
        evalNotes: Array.from(
          { length: MAX_LLM_QUALITY_EVAL_NOTES + 4 },
          (_v: unknown, idx: number): string => {
            return `Eval note ${idx}`;
          },
        ),
        toolErrorCategories: Array.from(
          { length: MAX_LLM_QUALITY_TOOL_ERRORS + 4 },
          (_v: unknown, idx: number): string => {
            return `TOOL_ERR_${idx}`;
          },
        ),
      });
      inp.evidence.llmBadAnswer!.operationName = `op_${i}`;
      manyInputs.push(inp);
    }

    const summary: LlmQualityFixTaskContext | null =
      LlmQualityFixSummary.buildSummary(manyInputs, {
        projectId: PROJECT_A,
        targetPaths: [
          "../etc/passwd",
          "/absolute/path.ts",
          "src/ai/agent.ts",
          "src/ai/tools/schema.ts",
        ],
      });

    expect(summary).not.toBeNull();
    expect(summary!.clusters).toHaveLength(MAX_LLM_QUALITY_CLUSTERS);
    expect(summary!.clusters[0]!.evalNotes).toHaveLength(
      MAX_LLM_QUALITY_EVAL_NOTES,
    );
    expect(summary!.clusters[0]!.toolErrorCategories).toHaveLength(
      MAX_LLM_QUALITY_TOOL_ERRORS,
    );
    expect(summary!.targetPaths).toEqual([
      "src/ai/agent.ts",
      "src/ai/tools/schema.ts",
    ]);
  });

  test("getLlmQualityFixTaskContext fails closed when privacyRedacted !== true or clusters are empty", () => {
    const valid: LlmQualityFixTaskContext = LlmQualityFixSummary.buildSummary(
      [makeBadAnswerInput()],
      { projectId: PROJECT_A },
    )!;

    expect(getLlmQualityFixTaskContext(valid)).not.toBeNull();
    expect(
      getLlmQualityFixTaskContext({ ...valid, privacyRedacted: false }),
    ).toBeNull();
    expect(getLlmQualityFixTaskContext({ ...valid, clusters: [] })).toBeNull();
    expect(
      getLlmQualityFixTaskContext({ ...valid, primaryFailureMode: "Invalid" }),
    ).toBeNull();

    // Non-http(s) insightUrl is stripped safely.
    const withJsUrl: LlmQualityFixTaskContext | null =
      getLlmQualityFixTaskContext({
        ...valid,
        insightUrl: "javascript:alert(1)",
      });
    expect(withJsUrl).not.toBeNull();
    expect(withJsUrl!.insightUrl).toBeUndefined();
  });
});
