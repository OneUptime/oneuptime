import { describe, expect, test } from "@jest/globals";
import {
  CompensatingRollbackOutcome,
  CompensatingRollbackStatus,
  MAX_BINDING_PATH_SEGMENTS,
  MAX_COMPENSATING_ROLLBACK_STEPS,
  McpCompensatingArgumentResolutionResult,
  McpCompensatingRollbackPlan,
  McpCompensatingRollbackSkippedCall,
  McpCompensatingRollbackStep,
  McpCompensatingRollbackStepStatus,
  McpCompensatingToolBinding,
  RunbookRollbackConfig,
  RunbookRollbackTargetValidation,
  SafeDotPathResolutionResult,
  buildMcpCompensatingRollbackPlan,
  isForbiddenPathSegment,
  isRunbookRollbackAlreadyAttempted,
  mergeRunbookRollbackIntoTrackRecord,
  parseMcpCallResultPayload,
  parseMcpCompensatingRollbackPlan,
  parseMcpCompensatingToolBinding,
  parseRunbookRollbackConfig,
  resolveMcpCompensatingArguments,
  resolveSafeDotPath,
  sanitizePlainJsonObject,
  serializeMcpCompensatingRollbackPlan,
  serializeRunbookRollbackConfig,
  summarizeMcpCompensatingRollback,
  validateRunbookRollbackTarget,
} from "../../../Types/AutoRemediation/CompensatingAction";
import AutoRemediationSuggestionType from "../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import {
  ExternalMcpToolCall,
  ExternalMcpToolCallPlan,
  ExternalMcpToolCallPlanUtil,
  ExternalMcpToolCallStatus,
} from "../../../Types/AutoRemediation/ExternalMcpToolCallPlan";
import { getRemediationPlanFingerprint } from "../../../Types/AutoRemediation/RemediationPlanFingerprint";
import {
  RemediationTrackRecordOutcome,
  parseRemediationTrackRecord,
} from "../../../Types/AutoRemediation/RemediationTrackRecord";
import {
  ExternalMcpServerTool,
  readExternalMcpServerTool,
} from "../../../Types/AI/ExternalMcpServer/ExternalMcpServerTool";
import { JSONObject } from "../../../Types/JSON";

const SERVER_A: string = "11111111-1111-4111-8111-111111111111";
const SERVER_B: string = "22222222-2222-4222-8222-222222222222";
const FORWARD_RUNBOOK_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const ROLLBACK_RUNBOOK_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const FINGERPRINT_V1: string = "a".repeat(64);
const FINGERPRINT_V2: string = "b".repeat(64);

function makeCall(
  overrides: Partial<ExternalMcpToolCall> = {},
): ExternalMcpToolCall {
  return {
    sequence: 1,
    serverId: SERVER_A,
    serverNameSnapshot: "AWS",
    toolName: "scale_service",
    arguments: { service: "checkout", desiredCount: 8 },
    status: ExternalMcpToolCallStatus.Succeeded,
    resultText: JSON.stringify({ previousCount: 4, changeId: "chg-101" }),
    ...overrides,
  };
}

describe("CompensatingAction — safe dot-path resolution & prototype-pollution blocking", () => {
  test("resolves nested input.* and result.* paths preserving exact JSON types", () => {
    const input: JSONObject = {
      service: "payments",
      target: { namespace: "prod", flags: { dryRun: false } },
      items: [{ id: "item-0" }, { id: "item-1" }],
    };
    const result: JSONObject = {
      previousReplicas: 3,
      restored: true,
      meta: { revision: 42 },
    };

    expect(
      resolveSafeDotPath({ path: "input.service", input, result }),
    ).toEqual({ ok: true, found: true, value: "payments" });

    expect(
      resolveSafeDotPath({
        path: "input.target.flags.dryRun",
        input,
        result,
      }),
    ).toEqual({ ok: true, found: true, value: false });

    expect(
      resolveSafeDotPath({ path: "input.items.1.id", input, result }),
    ).toEqual({ ok: true, found: true, value: "item-1" });

    expect(
      resolveSafeDotPath({ path: "result.previousReplicas", input, result }),
    ).toEqual({ ok: true, found: true, value: 3 });

    expect(
      resolveSafeDotPath({ path: "result.meta.revision", input, result }),
    ).toEqual({ ok: true, found: true, value: 42 });
  });

  test("rejects __proto__, constructor, prototype, and magic getter/setter segments at any depth", () => {
    const input: JSONObject = { nested: { safe: "ok" } };
    const result: JSONObject = { data: { id: "1" } };

    const forbiddenPaths: Array<string> = [
      "input.__proto__",
      "input.__proto__.polluted",
      "input.nested.__proto__.toString",
      "result.constructor",
      "result.constructor.prototype",
      "result.data.prototype.x",
      "input.__defineGetter__",
      "result.__defineSetter__",
      "input.__lookupGetter__",
      "result.__lookupSetter__",
    ];

    for (const path of forbiddenPaths) {
      const outcome: SafeDotPathResolutionResult = resolveSafeDotPath({
        path,
        input,
        result,
      });
      expect(outcome.ok).toBe(false);
      if (!outcome.ok) {
        expect(outcome.error).toContain("forbidden segment");
      }
    }

    expect(isForbiddenPathSegment("__proto__")).toBe(true);
    expect(isForbiddenPathSegment("constructor")).toBe(true);
    expect(isForbiddenPathSegment("prototype")).toBe(true);
    expect(isForbiddenPathSegment("serviceName")).toBe(false);
  });

  test("never leaks inherited Object.prototype properties via hasOwnProperty checks", () => {
    const input: JSONObject = { service: "api" };
    const result: JSONObject = { ok: true };

    for (const path of [
      "input.toString",
      "input.valueOf",
      "result.hasOwnProperty",
      "result.isPrototypeOf",
    ]) {
      expect(resolveSafeDotPath({ path, input, result })).toEqual({
        ok: true,
        found: false,
        value: undefined,
      });
    }
  });

  test("rejects non-input/non-result roots, malformed paths, and excessive depth", () => {
    const input: JSONObject = { service: "api" };
    const result: JSONObject = { id: "1" };

    for (const invalidPath of [
      "",
      "service",
      "env.SECRET_KEY",
      "process.env.TOKEN",
      "global.anything",
      "input.",
      "input..service",
      "result.a.",
      `input.${Array.from({ length: MAX_BINDING_PATH_SEGMENTS + 1 }, () => {
        return "a";
      }).join(".")}`,
    ]) {
      expect(resolveSafeDotPath({ path: invalidPath, input, result }).ok).toBe(
        false,
      );
    }
  });

  test("resolves parameter mappings with direct paths, exact & mixed templates, literals, defaults, and optional fields", () => {
    const binding: McpCompensatingToolBinding = {
      writeToolName: "scale_service",
      undoToolName: "scale_service",
      parameterMappings: {
        service: "input.service",
        desiredCount: "{{result.previousCount}}",
        reason: "revert-{{input.service}}-from-{{input.desiredCount}}",
        force: { literal: false },
        auditTag: {
          from: "result.missingTag",
          defaultValue: "auto-rollback",
        },
        optionalNote: {
          from: "result.nonExistent",
          required: false,
        },
      },
    };

    const resolved: McpCompensatingArgumentResolutionResult =
      resolveMcpCompensatingArguments({
        binding,
        input: { service: "checkout", desiredCount: 10 },
        resultText: JSON.stringify({ previousCount: 4 }),
      });

    expect(resolved).toEqual({
      ok: true,
      arguments: {
        service: "checkout",
        desiredCount: 4,
        reason: "revert-checkout-from-10",
        force: false,
        auditTag: "auto-rollback",
      },
    });
  });

  test("fails closed when a required result.* binding cannot resolve or resultText is not JSON", () => {
    const binding: McpCompensatingToolBinding = {
      writeToolName: "scale_service",
      undoToolName: "scale_service",
      parameterMappings: {
        service: "input.service",
        desiredCount: "result.previousCount",
      },
    };

    const missingField: McpCompensatingArgumentResolutionResult =
      resolveMcpCompensatingArguments({
        binding,
        input: { service: "api" },
        resultText: JSON.stringify({ status: "ok" }),
      });
    expect(missingField.ok).toBe(false);

    const nonJson: McpCompensatingArgumentResolutionResult =
      resolveMcpCompensatingArguments({
        binding,
        input: { service: "api" },
        resultText: "Scaled api successfully",
      });
    expect(nonJson.ok).toBe(false);
    if (!nonJson.ok) {
      expect(nonJson.error).toContain("not a JSON object");
    }

    // Input-only binding still works when resultText is plain text.
    const inputOnly: McpCompensatingArgumentResolutionResult =
      resolveMcpCompensatingArguments({
        binding: {
          writeToolName: "cordon_node",
          undoToolName: "uncordon_node",
          parameterMappings: { node: "input.node" },
        },
        input: { node: "node-1" },
        resultText: "node/node-1 cordoned",
      });
    expect(inputOnly).toEqual({ ok: true, arguments: { node: "node-1" } });
  });

  test("rejects forbidden target parameter names like __proto__ / constructor / prototype", () => {
    const poisonedMappings: Record<string, string> = Object.create(null);
    poisonedMappings["constructor"] = "input.service";

    const resolved: McpCompensatingArgumentResolutionResult =
      resolveMcpCompensatingArguments({
        binding: {
          writeToolName: "x",
          undoToolName: "undo_x",
          parameterMappings: poisonedMappings,
        },
        input: { service: "api" },
      });

    expect(resolved.ok).toBe(false);
    if (!resolved.ok) {
      expect(resolved.error).toContain("forbidden parameter name");
    }

    // parseMcpCompensatingToolBinding also rejects bindings with forbidden target keys.
    const rawPoisoned: Record<string, unknown> = Object.create(null);
    rawPoisoned["prototype"] = "input.service";

    expect(
      parseMcpCompensatingToolBinding({
        writeToolName: "x",
        undoToolName: "undo_x",
        parameterMappings: rawPoisoned,
      }),
    ).toBeNull();
  });

  test("parseMcpCallResultPayload strips prototype-pollution keys from untrusted JSON", () => {
    const payload: JSONObject | null = parseMcpCallResultPayload(
      '{"id":"r1","__proto__":{"polluted":true},"nested":{"constructor":"bad","ok":1}}',
    );

    expect(payload).toEqual({ id: "r1", nested: { ok: 1 } });
    expect(({} as Record<string, unknown>)["polluted"]).toBeUndefined();
  });
});

describe("CompensatingAction — reverse-order MCP rollback plan builder", () => {
  test("builds steps in strict reverse order of succeeded write calls, skipping failed, unexecuted, and read-only calls", () => {
    const plan: ExternalMcpToolCallPlan = {
      calls: [
        // Deliberately out of sequence order to prove sorting by sequence descending.
        makeCall({
          sequence: 3,
          serverId: SERVER_A,
          toolName: "set_flag",
          arguments: { flag: "v2", enabled: false },
          status: ExternalMcpToolCallStatus.Succeeded,
          resultText: JSON.stringify({ previousEnabled: true }),
        }),
        makeCall({
          sequence: 1,
          serverId: SERVER_A,
          toolName: "scale_service",
          arguments: { service: "web", desiredCount: 10 },
          status: ExternalMcpToolCallStatus.Succeeded,
          resultText: JSON.stringify({ previousCount: 4 }),
        }),
        makeCall({
          sequence: 2,
          serverId: SERVER_A,
          toolName: "describe_service",
          arguments: { service: "web" },
          status: ExternalMcpToolCallStatus.Succeeded,
          wasReadOnly: true,
        }),
        makeCall({
          sequence: 4,
          serverId: SERVER_B,
          toolName: "read_metrics",
          arguments: { metric: "errors" },
          status: ExternalMcpToolCallStatus.Succeeded,
        }),
        makeCall({
          sequence: 5,
          serverId: SERVER_A,
          toolName: "update_route",
          arguments: { weight: 100 },
          status: ExternalMcpToolCallStatus.Failed,
        }),
        makeCall({
          sequence: 6,
          serverId: SERVER_A,
          toolName: "flush_cache",
          arguments: { region: "us-east-1" },
          status: ExternalMcpToolCallStatus.Skipped,
        }),
        makeCall({
          sequence: 7,
          serverId: SERVER_A,
          toolName: "restart_pool",
          arguments: { pool: "main" },
          status: ExternalMcpToolCallStatus.Running,
        }),
        makeCall({
          sequence: 8,
          serverId: SERVER_A,
          toolName: "drain_zone",
          arguments: { zone: "a" },
          status: ExternalMcpToolCallStatus.Proposed,
        }),
      ],
    };

    const rollbackPlan: McpCompensatingRollbackPlan =
      buildMcpCompensatingRollbackPlan({
        plan,
        bindingsByServerId: {
          [SERVER_A]: [
            {
              writeToolName: "scale_service",
              undoToolName: "scale_service",
              parameterMappings: {
                service: "input.service",
                desiredCount: "result.previousCount",
              },
            },
            {
              writeToolName: "set_flag",
              undoToolName: "set_flag",
              parameterMappings: {
                flag: "input.flag",
                enabled: "result.previousEnabled",
              },
              undoToolFingerprint: FINGERPRINT_V1,
            },
            {
              writeToolName: "update_route",
              undoToolName: "revert_route",
              parameterMappings: { weight: { literal: 0 } },
            },
          ],
          [SERVER_B]: [
            {
              // Even if a binding existed for a read-only tool, read-only check skips it.
              writeToolName: "read_metrics",
              undoToolName: "noop",
              parameterMappings: {},
            },
          ],
        },
        readOnlyToolsByServerId: {
          [SERVER_B]: new Set<string>(["read_metrics"]),
        },
        undoToolFingerprintsByServerId: {
          [SERVER_A]: {
            scale_service: FINGERPRINT_V2,
          },
        },
      });

    expect(rollbackPlan.status).toBe(CompensatingRollbackStatus.NotAttempted);
    expect(rollbackPlan.steps).toHaveLength(2);

    // Reverse order: call #3 undone first, then call #1.
    expect(rollbackPlan.steps[0]).toMatchObject({
      rollbackSequence: 1,
      forwardSequence: 3,
      forwardToolName: "set_flag",
      undoToolName: "set_flag",
      undoArguments: { flag: "v2", enabled: true },
      expectedUndoToolFingerprint: FINGERPRINT_V1,
      status: McpCompensatingRollbackStepStatus.Pending,
    });
    expect(rollbackPlan.steps[1]).toMatchObject({
      rollbackSequence: 2,
      forwardSequence: 1,
      forwardToolName: "scale_service",
      undoToolName: "scale_service",
      undoArguments: { service: "web", desiredCount: 4 },
      expectedUndoToolFingerprint: FINGERPRINT_V2,
      status: McpCompensatingRollbackStepStatus.Pending,
    });

    // All 6 non-undoable calls (8, 7, 6, 5, 4, 2) are recorded as skipped.
    expect(
      rollbackPlan.skippedCalls?.map(
        (s: McpCompensatingRollbackSkippedCall): number => {
          return s.forwardSequence;
        },
      ),
    ).toEqual([8, 7, 6, 5, 4, 2]);
  });

  test("marks a step with broken binding Failed while still planning remaining reverse-order steps", () => {
    const plan: ExternalMcpToolCallPlan = {
      calls: [
        makeCall({
          sequence: 1,
          toolName: "scale_service",
          arguments: { service: "api", desiredCount: 8 },
          resultText: JSON.stringify({ previousCount: 2 }),
        }),
        makeCall({
          sequence: 2,
          toolName: "create_rule",
          arguments: { rule: "block-bad-ip" },
          resultText: "plain-text-without-rule-id",
        }),
      ],
    };

    const rollbackPlan: McpCompensatingRollbackPlan =
      buildMcpCompensatingRollbackPlan({
        plan,
        bindingsByServerId: {
          [SERVER_A]: [
            {
              writeToolName: "scale_service",
              undoToolName: "scale_service",
              parameterMappings: {
                service: "input.service",
                desiredCount: "result.previousCount",
              },
            },
            {
              writeToolName: "create_rule",
              undoToolName: "delete_rule",
              parameterMappings: {
                ruleId: "result.createdRuleId",
              },
            },
          ],
        },
      });

    expect(rollbackPlan.steps).toHaveLength(2);
    expect(rollbackPlan.steps[0]!.forwardSequence).toBe(2);
    expect(rollbackPlan.steps[0]!.status).toBe(
      McpCompensatingRollbackStepStatus.Failed,
    );
    expect(rollbackPlan.steps[0]!.errorMessage).toContain("createdRuleId");

    expect(rollbackPlan.steps[1]!.forwardSequence).toBe(1);
    expect(rollbackPlan.steps[1]!.status).toBe(
      McpCompensatingRollbackStepStatus.Pending,
    );
    expect(rollbackPlan.steps[1]!.undoArguments).toEqual({
      service: "api",
      desiredCount: 2,
    });
  });

  test("enforces MAX_COMPENSATING_ROLLBACK_STEPS cap", () => {
    const calls: Array<ExternalMcpToolCall> = Array.from(
      { length: MAX_COMPENSATING_ROLLBACK_STEPS + 5 },
      (_unused: unknown, index: number): ExternalMcpToolCall => {
        return makeCall({
          sequence: index + 1,
          toolName: "set_flag",
          arguments: { flag: `f-${index}`, enabled: false },
          resultText: JSON.stringify({ previousEnabled: true }),
        });
      },
    );

    const rollbackPlan: McpCompensatingRollbackPlan =
      buildMcpCompensatingRollbackPlan({
        plan: { calls },
        bindingsByServerId: {
          [SERVER_A]: [
            {
              writeToolName: "set_flag",
              undoToolName: "set_flag",
              parameterMappings: {
                flag: "input.flag",
                enabled: "result.previousEnabled",
              },
            },
          ],
        },
      });

    expect(rollbackPlan.steps).toHaveLength(MAX_COMPENSATING_ROLLBACK_STEPS);
    expect(rollbackPlan.skippedCalls).toHaveLength(5);
  });

  test("summarizes Succeeded, PartialFailure, Failed, and NoRollbackConfigured outcomes accurately", () => {
    expect(
      summarizeMcpCompensatingRollback({
        status: CompensatingRollbackStatus.NotAttempted,
        steps: [],
      }).outcome,
    ).toBe(CompensatingRollbackOutcome.NoRollbackConfigured);

    const baseStep: Omit<McpCompensatingRollbackStep, "status"> = {
      rollbackSequence: 1,
      forwardSequence: 1,
      serverId: SERVER_A,
      serverNameSnapshot: "AWS",
      forwardToolName: "scale",
      undoToolName: "scale",
      undoArguments: {},
    };

    expect(
      summarizeMcpCompensatingRollback({
        status: CompensatingRollbackStatus.Running,
        steps: [
          { ...baseStep, status: McpCompensatingRollbackStepStatus.Succeeded },
        ],
      }).outcome,
    ).toBe(CompensatingRollbackOutcome.Succeeded);

    expect(
      summarizeMcpCompensatingRollback({
        status: CompensatingRollbackStatus.Running,
        steps: [
          { ...baseStep, status: McpCompensatingRollbackStepStatus.Succeeded },
          {
            ...baseStep,
            rollbackSequence: 2,
            status: McpCompensatingRollbackStepStatus.Failed,
          },
        ],
      }).outcome,
    ).toBe(CompensatingRollbackOutcome.PartialFailure);

    expect(
      summarizeMcpCompensatingRollback({
        status: CompensatingRollbackStatus.Running,
        steps: [
          { ...baseStep, status: McpCompensatingRollbackStepStatus.Failed },
        ],
      }).outcome,
    ).toBe(CompensatingRollbackOutcome.Failed);
  });
});

describe("CompensatingAction — Runbook rollback config & cycle guard", () => {
  test("parses direct and nested configs, preserves track record, and rejects self-rollback cycles", () => {
    const config: RunbookRollbackConfig = {
      rollbackRunbookId: ROLLBACK_RUNBOOK_ID,
      rollbackInputOverrides: { reason: "verification_failed", retries: 0 },
      rollbackStatus: CompensatingRollbackStatus.NotAttempted,
    };

    const serialized: JSONObject = serializeRunbookRollbackConfig(config);
    expect(parseRunbookRollbackConfig(serialized)).toEqual(config);
    expect(isRunbookRollbackAlreadyAttempted(config)).toBe(false);
    expect(
      isRunbookRollbackAlreadyAttempted({
        ...config,
        rollbackStatus: CompensatingRollbackStatus.Running,
      }),
    ).toBe(true);

    // Merging into existing track record preserves track record parsing cleanly.
    const existingTrackRecord: JSONObject = {
      workedCount: 2,
      didNotWorkCount: 1,
      runs: [
        {
          subjectKind: "incident",
          subjectId: "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
          ranAt: "2026-10-01T00:00:00.000Z",
          outcome: RemediationTrackRecordOutcome.Worked,
        },
      ],
    };

    const merged: JSONObject = mergeRunbookRollbackIntoTrackRecord(
      existingTrackRecord,
      config,
    );

    expect(parseRunbookRollbackConfig(merged)).toEqual(config);
    expect(parseRemediationTrackRecord(merged)).toEqual(
      parseRemediationTrackRecord(existingTrackRecord),
    );

    // Merging into empty track record does NOT fabricate a RemediationTrackRecord.
    const mergedEmpty: JSONObject = mergeRunbookRollbackIntoTrackRecord(
      undefined,
      config,
    );
    expect(parseRunbookRollbackConfig(mergedEmpty)).toEqual(config);
    expect(parseRemediationTrackRecord(mergedEmpty)).toBeUndefined();

    // Validation accepts distinct valid UUID and rejects self-rollback cycle (case-insensitive) & invalid UUIDs.
    expect(
      validateRunbookRollbackTarget({
        forwardRunbookId: FORWARD_RUNBOOK_ID,
        rollbackRunbookId: ROLLBACK_RUNBOOK_ID.toUpperCase(),
      }),
    ).toEqual({
      valid: true,
      rollbackRunbookId: ROLLBACK_RUNBOOK_ID,
    });

    const selfCycle: RunbookRollbackTargetValidation =
      validateRunbookRollbackTarget({
        forwardRunbookId: FORWARD_RUNBOOK_ID,
        rollbackRunbookId: FORWARD_RUNBOOK_ID.toUpperCase(),
      });
    expect(selfCycle.valid).toBe(false);
    if (!selfCycle.valid) {
      expect(selfCycle.reason).toContain("cycle");
    }

    const badUuid: RunbookRollbackTargetValidation =
      validateRunbookRollbackTarget({
        forwardRunbookId: FORWARD_RUNBOOK_ID,
        rollbackRunbookId: "not-a-valid-uuid",
      });
    expect(badUuid.valid).toBe(false);
  });

  test("sanitizePlainJsonObject strips prototype-pollution keys from rollbackInputOverrides", () => {
    const raw: Record<string, unknown> = JSON.parse(
      '{"safe":"value","__proto__":{"evil":1},"constructor":"bad","nested":{"prototype":"bad","ok":true}}',
    );
    const sanitized: JSONObject | undefined = sanitizePlainJsonObject(raw);

    expect(sanitized).toEqual({ safe: "value", nested: { ok: true } });
    expect(({} as Record<string, unknown>)["evil"]).toBeUndefined();
  });
});

describe("ExternalMcpToolCallPlan & ExternalMcpServerTool integration + fingerprint invariance", () => {
  test("ExternalMcpToolCallPlan round-trips compensatingRollback & compensatingBindings without mutating RemediationPlanFingerprint", () => {
    const basePlan: ExternalMcpToolCallPlan = {
      calls: [
        makeCall({
          status: ExternalMcpToolCallStatus.Proposed,
          resultText: undefined,
        }),
      ],
    };

    const rollbackPlan: McpCompensatingRollbackPlan = {
      status: CompensatingRollbackStatus.Succeeded,
      outcome: CompensatingRollbackOutcome.Succeeded,
      startedAt: "2026-12-01T10:00:00.000Z",
      completedAt: "2026-12-01T10:00:05.000Z",
      summary:
        "Compensating rollback succeeded: 1 of 1 MCP undo call completed.",
      steps: [
        {
          rollbackSequence: 1,
          forwardSequence: 1,
          serverId: SERVER_A,
          serverNameSnapshot: "AWS",
          forwardToolName: "scale_service",
          undoToolName: "scale_service",
          undoArguments: { service: "checkout", desiredCount: 4 },
          expectedUndoToolFingerprint: FINGERPRINT_V1,
          status: McpCompensatingRollbackStepStatus.Succeeded,
          resultText: "scaled back to 4",
        },
      ],
    };

    const enrichedPlan: ExternalMcpToolCallPlan = {
      calls: [
        makeCall({
          status: ExternalMcpToolCallStatus.Proposed,
          resultText: undefined,
          compensatingAction: {
            writeToolName: "scale_service",
            undoToolName: "scale_service",
            parameterMappings: {
              service: "input.service",
              desiredCount: "result.previousCount",
            },
          },
        }),
      ],
      compensatingBindings: [
        {
          serverId: SERVER_A,
          writeToolName: "scale_service",
          undoToolName: "scale_service",
          parameterMappings: {
            service: "input.service",
            desiredCount: "result.previousCount",
          },
        },
      ],
      compensatingRollback: rollbackPlan,
    };

    const baseJson: JSONObject = ExternalMcpToolCallPlanUtil.toJSON(basePlan);
    const enrichedJson: JSONObject =
      ExternalMcpToolCallPlanUtil.toJSON(enrichedPlan);

    // Base JSON stays clean without empty compensating keys.
    expect(baseJson["compensatingRollback"]).toBeUndefined();
    expect(baseJson["compensatingBindings"]).toBeUndefined();

    // Round-trip preserves compensating state cleanly.
    const parsed: ExternalMcpToolCallPlan | null =
      ExternalMcpToolCallPlanUtil.parse(enrichedJson);
    expect(parsed?.compensatingRollback).toEqual(rollbackPlan);
    expect(parsed?.compensatingBindings).toEqual(
      enrichedPlan.compensatingBindings,
    );
    expect(parsed?.calls[0]?.compensatingAction).toEqual(
      enrichedPlan.calls[0]?.compensatingAction,
    );

    // RemediationPlanFingerprint MUST be 100% unchanged!
    expect(
      getRemediationPlanFingerprint({
        suggestionType: AutoRemediationSuggestionType.McpToolCalls,
        mcpToolCallPlan: enrichedJson,
      }),
    ).toBe(
      getRemediationPlanFingerprint({
        suggestionType: AutoRemediationSuggestionType.McpToolCalls,
        mcpToolCallPlan: baseJson,
      }),
    );

    // Malformed compensatingRollback is silently dropped without rejecting the plan.
    const withCorruptRollback: ExternalMcpToolCallPlan | null =
      ExternalMcpToolCallPlanUtil.parse({
        ...baseJson,
        compensatingRollback: { status: "Bogus", steps: "not-an-array" },
      });
    expect(withCorruptRollback).not.toBeNull();
    expect(withCorruptRollback?.compensatingRollback).toBeUndefined();

    // Direct serialize/parse round-trip.
    expect(
      parseMcpCompensatingRollbackPlan(
        serializeMcpCompensatingRollbackPlan(rollbackPlan),
      ),
    ).toEqual(rollbackPlan);
  });

  test("ExternalMcpServerTool reads optional compensatingAction defensively", () => {
    const tool: ExternalMcpServerTool | null = readExternalMcpServerTool({
      name: "scale_service",
      readsOnly: false,
      fingerprint: FINGERPRINT_V1,
      compensatingAction: {
        undoToolName: "scale_service",
        parameterMappings: {
          service: "input.service",
          desiredCount: "result.previousCount",
        },
        undoToolFingerprint: FINGERPRINT_V1,
      },
    });

    expect(tool?.compensatingAction).toEqual({
      writeToolName: "scale_service",
      undoToolName: "scale_service",
      parameterMappings: {
        service: "input.service",
        desiredCount: "result.previousCount",
      },
      undoToolFingerprint: FINGERPRINT_V1,
    });

    // Malformed compensatingAction is dropped without dropping the tool.
    const toolWithBadBinding: ExternalMcpServerTool | null =
      readExternalMcpServerTool({
        name: "scale_service",
        readsOnly: false,
        compensatingAction: { undoToolName: "" },
      });

    expect(toolWithBadBinding).toEqual({
      name: "scale_service",
      readsOnly: false,
    });
  });
});
