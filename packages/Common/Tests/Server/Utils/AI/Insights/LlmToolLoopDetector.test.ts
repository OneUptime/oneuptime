import { afterEach, describe, expect, test } from "@jest/globals";
import Service from "../../../../../Models/DatabaseModels/Service";
import { Results } from "../../../../../Server/Services/AnalyticsDatabaseService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import SpanService from "../../../../../Server/Services/SpanService";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import LlmToolLoopDetector, {
  ConversationToolLoopMatch,
  LLM_TOOL_LOOP_MAX_INSIGHTS,
  LLM_TOOL_LOOP_MIN_BASELINE_CONVERSATIONS,
  LLM_TOOL_LOOP_MIN_RECENT_AVG_TURNS,
  LLM_TOOL_LOOP_MIN_RECENT_CONVERSATIONS,
  LLM_TOOL_LOOP_MIN_REPEATED_CALLS,
  LlmConversationToolSequenceRow,
  LlmServiceTurnsRow,
  LlmToolCallObservation,
  LlmToolLoopFinding,
  LlmTurnsSpikeDecision,
} from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/LlmToolLoopDetector";
import { InsightCandidate } from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import LlmConversationPrivacy from "../../../../../Server/Utils/LlmObservability/LlmConversationPrivacy";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_A: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const SERVICE_B: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const RESTRICTED_SERVICE: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const NOW: Date = new Date("2026-12-07T15:00:00.000Z");
const TRACE_ID: string = "4bf92f3577b34da6a3ce929d0e0e4736";

function makeResults(rows: Array<JSONObject>): Results {
  return {
    json: async (): Promise<{ data: Array<JSONObject> }> => {
      return { data: rows };
    },
  } as unknown as Results;
}

describe("LlmToolLoopDetector — pure privacy-safe hashing & tool sequence analysis", () => {
  test("hashToolCallSignature is deterministic, normalizes whitespace, and never leaks raw arguments", () => {
    const rawSecretArg: string =
      '{"query": "confidential customer question for alice@example.com"}';
    const hash1: string = LlmToolLoopDetector.hashToolCallSignature(
      "search_docs",
      rawSecretArg,
    );
    const hash2: string = LlmToolLoopDetector.hashToolCallSignature(
      "SEARCH_DOCS",
      '{"query":   "confidential customer question for alice@example.com"}',
    );
    const hashDifferent: string = LlmToolLoopDetector.hashToolCallSignature(
      "search_docs",
      '{"query": "other topic"}',
    );

    expect(hash1).toMatch(/^sig:[0-9a-f]{16}$/);
    expect(hash1).toBe(hash2);
    expect(hash1).not.toBe(hashDifferent);
    expect(hash1).not.toContain("alice");
    expect(hash1).not.toContain("confidential");
  });

  test("flags >= 4 consecutive identical tool calls and ignores < 4", () => {
    const sig: string = LlmToolLoopDetector.hashToolCallSignature(
      "search_docs",
      '{"q":"pricing"}',
    );
    const threeCalls: Array<LlmToolCallObservation> = [1, 2, 3].map(
      (n: number): LlmToolCallObservation => {
        return {
          toolName: "search_docs",
          signatureHash: sig,
          hasArguments: true,
          startTimeUnixNano: n * 1000,
        };
      },
    );

    expect(
      LlmToolLoopDetector.analyzeConversationToolSequence({
        calls: threeCalls,
        minRepeats: LLM_TOOL_LOOP_MIN_REPEATED_CALLS,
      }),
    ).toEqual([]);

    const fourCalls: Array<LlmToolCallObservation> = [
      ...threeCalls,
      {
        toolName: "search_docs",
        signatureHash: sig,
        hasArguments: true,
        startTimeUnixNano: 4000,
      },
    ];

    const matches: Array<ConversationToolLoopMatch> =
      LlmToolLoopDetector.analyzeConversationToolSequence({
        calls: fourCalls,
        minRepeats: LLM_TOOL_LOOP_MIN_REPEATED_CALLS,
      });

    expect(matches).toEqual([
      {
        toolName: "search_docs",
        signatureHash: sig,
        hasArguments: true,
        maxConsecutiveRepeats: 4,
        totalRepeats: 4,
      },
    ]);
  });

  test("does NOT flag 4 calls to the same tool when arguments differ", () => {
    const calls: Array<LlmToolCallObservation> = [1, 2, 3, 4].map(
      (page: number): LlmToolCallObservation => {
        return {
          toolName: "list_tickets",
          signatureHash: LlmToolLoopDetector.hashToolCallSignature(
            "list_tickets",
            `{"page":${page}}`,
          ),
          hasArguments: true,
          startTimeUnixNano: page * 1000,
        };
      },
    );

    expect(
      LlmToolLoopDetector.analyzeConversationToolSequence({ calls }),
    ).toEqual([]);
  });

  test("flags interleaved repeated identical tool calls when arguments match, but not when arguments are unrecorded", () => {
    const sigA: string = LlmToolLoopDetector.hashToolCallSignature(
      "fetch_order",
      '{"id":42}',
    );
    const sigB: string = LlmToolLoopDetector.hashToolCallSignature(
      "format_json",
      '{"mode":"pretty"}',
    );

    const interleavedWithArgs: Array<LlmToolCallObservation> = [
      {
        toolName: "fetch_order",
        signatureHash: sigA,
        hasArguments: true,
        startTimeUnixNano: 10,
      },
      {
        toolName: "format_json",
        signatureHash: sigB,
        hasArguments: true,
        startTimeUnixNano: 20,
      },
      {
        toolName: "fetch_order",
        signatureHash: sigA,
        hasArguments: true,
        startTimeUnixNano: 30,
      },
      {
        toolName: "format_json",
        signatureHash: sigB,
        hasArguments: true,
        startTimeUnixNano: 40,
      },
      {
        toolName: "fetch_order",
        signatureHash: sigA,
        hasArguments: true,
        startTimeUnixNano: 50,
      },
      {
        toolName: "format_json",
        signatureHash: sigB,
        hasArguments: true,
        startTimeUnixNano: 60,
      },
      {
        toolName: "fetch_order",
        signatureHash: sigA,
        hasArguments: true,
        startTimeUnixNano: 70,
      },
    ];

    const matchesWithArgs: Array<ConversationToolLoopMatch> =
      LlmToolLoopDetector.analyzeConversationToolSequence({
        calls: interleavedWithArgs,
      });

    expect(matchesWithArgs).toHaveLength(1);
    expect(matchesWithArgs[0]).toEqual({
      toolName: "fetch_order",
      signatureHash: sigA,
      hasArguments: true,
      maxConsecutiveRepeats: 1,
      totalRepeats: 4,
    });

    // Without captured arguments, interleaved calls do NOT false-alarm.
    const interleavedNoArgs: Array<LlmToolCallObservation> =
      interleavedWithArgs.map(
        (call: LlmToolCallObservation): LlmToolCallObservation => {
          return { ...call, hasArguments: false };
        },
      );
    expect(
      LlmToolLoopDetector.analyzeConversationToolSequence({
        calls: interleavedNoArgs,
      }),
    ).toEqual([]);

    // Consecutive calls without captured arguments DO still flag.
    const consecutiveNoArgs: Array<LlmToolCallObservation> = [1, 2, 3, 4].map(
      (n: number): LlmToolCallObservation => {
        return {
          toolName: "fetch_order",
          hasArguments: false,
          startTimeUnixNano: n * 10,
        };
      },
    );
    expect(
      LlmToolLoopDetector.analyzeConversationToolSequence({
        calls: consecutiveNoArgs,
      }),
    ).toHaveLength(1);
  });

  test("sorts out-of-order timestamps before computing consecutive streaks", () => {
    const sig: string = LlmToolLoopDetector.hashToolCallSignature(
      "retry_api",
      '{"x":1}',
    );
    const outOfOrder: Array<LlmToolCallObservation> = [
      {
        toolName: "retry_api",
        signatureHash: sig,
        hasArguments: true,
        startTimeUnixNano: 40,
      },
      {
        toolName: "other_tool",
        signatureHash: "sig:1111222233334444",
        hasArguments: true,
        startTimeUnixNano: 50,
      },
      {
        toolName: "retry_api",
        signatureHash: sig,
        hasArguments: true,
        startTimeUnixNano: 10,
      },
      {
        toolName: "retry_api",
        signatureHash: sig,
        hasArguments: true,
        startTimeUnixNano: 30,
      },
      {
        toolName: "retry_api",
        signatureHash: sig,
        hasArguments: true,
        startTimeUnixNano: 20,
      },
    ];

    const matches: Array<ConversationToolLoopMatch> =
      LlmToolLoopDetector.analyzeConversationToolSequence({
        calls: outOfOrder,
      });

    expect(matches).toHaveLength(1);
    expect(matches[0]!.maxConsecutiveRepeats).toBe(4);
  });

  test("scales repeat threshold with sensitivityMultiplier", () => {
    expect(LlmToolLoopDetector.getEffectiveMinRepeats(1)).toBe(4);
    expect(LlmToolLoopDetector.getEffectiveMinRepeats(1.5)).toBe(6);
    expect(LlmToolLoopDetector.getEffectiveMinRepeats(2)).toBe(8);
    expect(LlmToolLoopDetector.getEffectiveMinRepeats(Number.NaN)).toBe(4);
  });
});

describe("LlmToolLoopDetector — pure turns-per-conversation spike evaluation", () => {
  test("flags >= 2x baseline AND >= 8 avg turns with sufficient conversations", () => {
    const decision: LlmTurnsSpikeDecision =
      LlmToolLoopDetector.evaluateTurnsSpike({
        recentConversationCount: LLM_TOOL_LOOP_MIN_RECENT_CONVERSATIONS,
        recentAvgTurns: 10,
        baselineConversationCount: LLM_TOOL_LOOP_MIN_BASELINE_CONVERSATIONS,
        baselineAvgTurns: 4,
      });

    expect(decision.isSpike).toBe(true);
    expect(decision.turnsMultiplier).toBe(2.5);
  });

  test("rejects avg turns below 8 even with > 2x jump", () => {
    const decision: LlmTurnsSpikeDecision =
      LlmToolLoopDetector.evaluateTurnsSpike({
        recentConversationCount: 20,
        recentAvgTurns: LLM_TOOL_LOOP_MIN_RECENT_AVG_TURNS - 0.1,
        baselineConversationCount: 100,
        baselineAvgTurns: 2,
      });

    expect(decision.isSpike).toBe(false);
  });

  test("rejects < 2x jump even when avg turns >= 8", () => {
    const decision: LlmTurnsSpikeDecision =
      LlmToolLoopDetector.evaluateTurnsSpike({
        recentConversationCount: 20,
        recentAvgTurns: 12,
        baselineConversationCount: 100,
        baselineAvgTurns: 7, // 1.71x
      });

    expect(decision.isSpike).toBe(false);
  });

  test("enforces minimum recent and baseline conversation floors", () => {
    expect(
      LlmToolLoopDetector.evaluateTurnsSpike({
        recentConversationCount: LLM_TOOL_LOOP_MIN_RECENT_CONVERSATIONS - 1,
        recentAvgTurns: 12,
        baselineConversationCount: 50,
        baselineAvgTurns: 3,
      }).isSpike,
    ).toBe(false);

    expect(
      LlmToolLoopDetector.evaluateTurnsSpike({
        recentConversationCount: 10,
        recentAvgTurns: 12,
        baselineConversationCount: LLM_TOOL_LOOP_MIN_BASELINE_CONVERSATIONS - 1,
        baselineAvgTurns: 3,
      }).isSpike,
    ).toBe(false);

    expect(
      LlmToolLoopDetector.evaluateTurnsSpike({
        recentConversationCount: 10,
        recentAvgTurns: 12,
        baselineConversationCount: 50,
        baselineAvgTurns: 0,
      }).isSpike,
    ).toBe(false);
  });

  test("respects sensitivityMultiplier on turns spike multiplier", () => {
    expect(
      LlmToolLoopDetector.evaluateTurnsSpike({
        recentConversationCount: 10,
        recentAvgTurns: 10,
        baselineConversationCount: 50,
        baselineAvgTurns: 4, // 2.5x
        sensitivityMultiplier: 1.5, // requires 3.0x
      }).isSpike,
    ).toBe(false);

    expect(
      LlmToolLoopDetector.evaluateTurnsSpike({
        recentConversationCount: 10,
        recentAvgTurns: 12.4,
        baselineConversationCount: 50,
        baselineAvgTurns: 4, // 3.1x
        sensitivityMultiplier: 1.5,
      }).isSpike,
    ).toBe(true);
  });
});

describe("LlmToolLoopDetector — combining modes, privacy, fingerprints & caps", () => {
  test("merges co-occurring tool loop and turns spike on the same (service, agent) into ONE High severity 'both' finding", () => {
    const sig: string = LlmToolLoopDetector.hashToolCallSignature(
      "search_kb",
      '{"q":"refund"}',
    );
    const conversationRows: Array<LlmConversationToolSequenceRow> = [
      {
        serviceId: SERVICE_A,
        conversationKey: "c:private-conv-alice@example.com",
        agentName: "support-agent",
        model: "claude-sonnet-4-5",
        provider: "anthropic",
        sampleTraceId: TRACE_ID,
        calls: [1, 2, 3, 4, 5].map((n: number): LlmToolCallObservation => {
          return {
            toolName: "search_kb",
            signatureHash: sig,
            hasArguments: true,
            startTimeUnixNano: n * 100,
          };
        }),
      },
    ];
    const turnsRows: Array<LlmServiceTurnsRow> = [
      {
        serviceId: SERVICE_A,
        agentName: "support-agent",
        model: "claude-sonnet-4-5",
        provider: "anthropic",
        recentConversationCount: 12,
        recentAvgTurns: 11.5,
        recentMaxTurns: 18,
        baselineConversationCount: 120,
        baselineAvgTurns: 3.5,
        sampleTraceId: TRACE_ID,
      },
    ];

    const findings: Array<LlmToolLoopFinding> =
      LlmToolLoopDetector.evaluateDetectorData({
        conversationRows,
        turnsRows,
      });

    expect(findings).toHaveLength(1);
    expect(findings[0]!.detectionMode).toBe("both");
    expect(findings[0]!.severity).toBe(AIInsightSeverity.High);

    const candidate: InsightCandidate = LlmToolLoopDetector.buildCandidate({
      finding: findings[0]!,
      serviceName: "agent-runtime",
      windowStart: new Date("2026-12-07T14:00:00.000Z"),
      windowEnd: NOW,
      baselineStart: new Date("2026-12-06T14:00:00.000Z"),
      baselineEnd: new Date("2026-12-07T14:00:00.000Z"),
    });

    // Conversation ID (with email!) must NEVER appear anywhere in candidate.
    const serialized: string = JSON.stringify(candidate);
    expect(serialized).not.toContain("private-conv");
    expect(serialized).not.toContain("alice@example.com");
    expect(candidate.fingerprint).toBe(
      `llm-tool-loop:${SERVICE_A}:support-agent:tool:search_kb`,
    );
    expect(candidate.evidence.llmToolLoop?.detectionMode).toBe("both");
    expect(candidate.evidence.llmToolLoop?.loopedSignatureHash).toBe(sig);
    expect(candidate.evidence.llmToolLoop?.recentAvgTurnsPerConversation).toBe(
      11.5,
    );
  });

  test("caps emitted findings at LLM_TOOL_LOOP_MAX_INSIGHTS and excludes restricted services", () => {
    const turnsRows: Array<LlmServiceTurnsRow> = [
      {
        serviceId: RESTRICTED_SERVICE.toUpperCase(),
        agentName: "copilot",
        model: "gpt-4o",
        provider: "openai",
        recentConversationCount: 50,
        recentAvgTurns: 25,
        recentMaxTurns: 40,
        baselineConversationCount: 200,
        baselineAvgTurns: 3,
        sampleTraceId: TRACE_ID,
      },
    ];

    for (let i: number = 0; i < LLM_TOOL_LOOP_MAX_INSIGHTS + 3; i++) {
      turnsRows.push({
        serviceId: SERVICE_A,
        agentName: `agent-${i}`,
        model: "gpt-4o",
        provider: "openai",
        recentConversationCount: 10 + i,
        recentAvgTurns: 9 + i,
        recentMaxTurns: 20 + i,
        baselineConversationCount: 100,
        baselineAvgTurns: 3,
        sampleTraceId: TRACE_ID,
      });
    }

    const findings: Array<LlmToolLoopFinding> =
      LlmToolLoopDetector.evaluateDetectorData({
        conversationRows: [],
        turnsRows,
        restrictedServiceIds: new Set<string>([RESTRICTED_SERVICE]),
      });

    expect(findings).toHaveLength(LLM_TOOL_LOOP_MAX_INSIGHTS);
    expect(
      findings.some((finding: LlmToolLoopFinding): boolean => {
        return finding.serviceId.toLowerCase() === RESTRICTED_SERVICE;
      }),
    ).toBe(false);
  });
});

describe("LlmToolLoopDetector — detect() SQL, privacy, tenant scoping & fail-safe", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("returns [] gracefully when no gen_ai.* spans exist", async () => {
    jest
      .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
      .mockResolvedValue([]);
    const execSpy: jest.SpyInstance = jest
      .spyOn(SpanService, "executeQuery")
      .mockResolvedValue(makeResults([]));
    const serviceSpy: jest.SpyInstance = jest.spyOn(ServiceService, "findBy");

    const candidates: Array<InsightCandidate> =
      await new LlmToolLoopDetector().detect({
        projectId: PROJECT_ID,
        now: NOW,
      });

    expect(candidates).toEqual([]);
    expect(execSpy).toHaveBeenCalledTimes(2);
    expect(serviceSpy).not.toHaveBeenCalled();

    const toolSql: string = (execSpy.mock.calls[0]![0] as Statement).query;
    const turnsSql: string = (execSpy.mock.calls[1]![0] as Statement).query;

    // Tool SQL hashes arguments inside ClickHouse and never selects prompts/completions/emails.
    expect(toolSql).toContain("cityHash64");
    expect(toolSql).toContain("isLlmSpan = 1");
    expect(toolSql).not.toContain("llmUserMessagePreview");
    expect(toolSql).not.toContain("llmUserEmail");
    expect(toolSql).not.toContain("llmUserId");
    expect(toolSql).not.toContain("gen_ai.prompt");
    expect(toolSql).not.toContain("gen_ai.completion");

    // Turns SQL never touches attributes or user content.
    expect(turnsSql).toContain("isLlmSpan = 1");
    expect(turnsSql).not.toContain("attributes");
    expect(turnsSql).not.toContain("llmUserMessagePreview");
    expect(turnsSql).not.toContain("llmUserEmail");
  });

  test("fails closed if LlmConversationPrivacy lookup rejects (never queries ClickHouse)", async () => {
    jest
      .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
      .mockRejectedValue(new Error("privacy lookup failed"));
    const execSpy: jest.SpyInstance = jest.spyOn(SpanService, "executeQuery");

    await expect(
      new LlmToolLoopDetector().detect({
        projectId: PROJECT_ID,
        now: NOW,
      }),
    ).rejects.toThrow("privacy lookup failed");

    expect(execSpy).not.toHaveBeenCalled();
  });

  test("detects repeated tool loops and standalone turns spikes while excluding restricted services", async () => {
    jest
      .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
      .mockResolvedValue([RESTRICTED_SERVICE]);

    const execSpy: jest.SpyInstance = jest
      .spyOn(SpanService, "executeQuery")
      // Tool sequence rows
      .mockResolvedValueOnce(
        makeResults([
          {
            serviceId: RESTRICTED_SERVICE,
            conversationKey: "c:secret-chat-1",
            agentName: "copilot",
            model: "gpt-4o",
            provider: "openai",
            sampleTraceId: TRACE_ID,
            toolNames: ["search", "search", "search", "search", "search"],
            signatureHashes: [
              "abcdef0123456789",
              "abcdef0123456789",
              "abcdef0123456789",
              "abcdef0123456789",
              "abcdef0123456789",
            ],
            hasArgsList: [1, 1, 1, 1, 1],
            startNanos: [10, 20, 30, 40, 50],
          },
          {
            serviceId: SERVICE_A,
            conversationKey: "c:conv-with-user-email-bob@example.com",
            agentName: "billing-agent",
            model: "gpt-4o",
            provider: "openai",
            sampleTraceId: TRACE_ID,
            toolNames: [
              "query_invoice",
              "query_invoice",
              "query_invoice",
              "query_invoice",
            ],
            signatureHashes: [
              "1234567890abcdef",
              "1234567890abcdef",
              "1234567890abcdef",
              "1234567890abcdef",
            ],
            hasArgsList: [1, 1, 1, 1],
            startNanos: [100, 200, 300, 400],
          },
        ]),
      )
      // Turns spike rows (different service SERVICE_B)
      .mockResolvedValueOnce(
        makeResults([
          {
            serviceId: SERVICE_B,
            agentName: "planner",
            model: "claude-sonnet-4-5",
            provider: "anthropic",
            recentConversationCount: "14",
            recentAvgTurns: "12.5",
            recentMaxTurns: "24",
            baselineConversationCount: "140",
            baselineAvgTurns: "4.0",
            sampleTraceId: TRACE_ID,
          },
        ]),
      );

    jest.spyOn(ServiceService, "findBy").mockResolvedValue([
      {
        _id: new ObjectID(SERVICE_A),
        name: "billing-copilot",
      } as unknown as Service,
      {
        _id: new ObjectID(SERVICE_B),
        name: "research-agent",
      } as unknown as Service,
    ]);

    const candidates: Array<InsightCandidate> =
      await new LlmToolLoopDetector().detect({
        projectId: PROJECT_ID,
        now: NOW,
      });

    expect(candidates).toHaveLength(2);

    // Both SQL queries excluded RESTRICTED_SERVICE and scoped to PROJECT_ID.
    for (const call of execSpy.mock.calls) {
      const statement: Statement = call[0] as Statement;
      expect(statement.query).toContain("primaryEntityId NOT IN");
      expect(JSON.stringify(statement.query_params)).toContain(
        RESTRICTED_SERVICE,
      );
      expect(JSON.stringify(statement.query_params)).toContain(
        PROJECT_ID.toString(),
      );
    }

    const toolCandidate: InsightCandidate | undefined = candidates.find(
      (c: InsightCandidate): boolean => {
        return c.evidence.llmToolLoop?.detectionMode === "repeated_tool_call";
      },
    );
    const turnsCandidate: InsightCandidate | undefined = candidates.find(
      (c: InsightCandidate): boolean => {
        return c.evidence.llmToolLoop?.detectionMode === "turns_spike";
      },
    );

    expect(toolCandidate).toBeDefined();
    expect(toolCandidate!.serviceName).toBe("billing-copilot");
    expect(toolCandidate!.evidence.llmToolLoop?.loopedToolName).toBe(
      "query_invoice",
    );
    expect(toolCandidate!.evidence.llmToolLoop?.loopedSignatureHash).toBe(
      "sig:1234567890abcdef",
    );
    expect(toolCandidate!.evidence.llmToolLoop?.maxConsecutiveRepeats).toBe(4);
    expect(JSON.stringify(toolCandidate)).not.toContain("bob@example.com");

    expect(turnsCandidate).toBeDefined();
    expect(turnsCandidate!.serviceName).toBe("research-agent");
    expect(turnsCandidate!.fingerprint).toBe(
      `llm-tool-loop:${SERVICE_B}:planner:turns-spike`,
    );
    expect(
      turnsCandidate!.evidence.llmToolLoop?.recentAvgTurnsPerConversation,
    ).toBe(12.5);
    expect(turnsCandidate!.evidence.llmToolLoop?.turnsMultiplier).toBe(3.13);
  });
});
