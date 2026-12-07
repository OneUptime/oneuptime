import {
  AiRemediationCommandPlan,
  AiRemediationCommandPlanUtil,
  AiRemediationCommandPolicyVerdict,
} from "../../../Types/AutoRemediation/AiRemediationCommandPlan";
import AutoRemediationSuggestionType from "../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import {
  ExternalMcpToolCallPlan,
  ExternalMcpToolCallPlanUtil,
  ExternalMcpToolCallStatus,
} from "../../../Types/AutoRemediation/ExternalMcpToolCallPlan";
import { getRemediationPlanFingerprint } from "../../../Types/AutoRemediation/RemediationPlanFingerprint";
import {
  MAX_TELEMETRY_VERIFICATION_SERVICES,
  MAX_TELEMETRY_VERIFICATION_SLOS,
  ServiceTelemetrySnapshot,
  SloVerificationSnapshot,
  TelemetryVerificationBaseline,
  TelemetryVerificationBaselineUtil,
} from "../../../Types/AutoRemediation/TelemetryVerificationBaseline";
import { JSONObject } from "../../../Types/JSON";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import { describe, expect, test } from "@jest/globals";

const CAPTURED_AT: string = "2026-12-07T14:00:00.000Z";
const EXECUTED_AT: string = "2026-12-07T14:00:00.000Z";
const WINDOW_START: string = "2026-12-07T13:45:00.000Z";
const WINDOW_END: string = "2026-12-07T14:00:00.000Z";

function makeServiceSnapshot(
  index: number,
  overrides: Partial<ServiceTelemetrySnapshot> = {},
): ServiceTelemetrySnapshot {
  return {
    serviceId: `11111111-1111-4111-8111-1111111111${String(index).padStart(2, "0")}`,
    serviceName: `checkout-api-${index}`,
    windowStart: WINDOW_START,
    windowEnd: WINDOW_END,
    spanCount: 250,
    errorSpanCount: 45,
    errorRate: 0.18,
    p99DurationMs: 1450,
    exceptionCount: 30,
    exceptionRatePerMinute: 2,
    ...overrides,
  };
}

function makeSloSnapshot(
  index: number,
  overrides: Partial<SloVerificationSnapshot> = {},
): SloVerificationSnapshot {
  return {
    sloId: `22222222-2222-4222-8222-2222222222${String(index).padStart(2, "0")}`,
    sloName: `Checkout Availability ${index}`,
    capturedAt: CAPTURED_AT,
    sloStatus: SloStatus.AtRisk,
    currentBurnRate: 16.4,
    currentSliPercentage: 98.2,
    errorBudgetRemainingPercentage: 12.5,
    targetPercentage: 99.9,
    burnRateThreshold: 14.4,
    hasFiringBurnRateRule: true,
    lastEvaluatedAt: "2026-12-07T13:58:00.000Z",
    ...overrides,
  };
}

function makeBaseline(
  overrides: Partial<TelemetryVerificationBaseline> = {},
): TelemetryVerificationBaseline {
  return {
    capturedAt: CAPTURED_AT,
    executedAt: EXECUTED_AT,
    preWindowMinutes: 15,
    services: [makeServiceSnapshot(1)],
    slos: [makeSloSnapshot(1)],
    ...overrides,
  };
}

describe("TelemetryVerificationBaselineUtil", () => {
  test("round-trips a well-formed baseline with services and SLOs", () => {
    const baseline: TelemetryVerificationBaseline = makeBaseline();
    const json: JSONObject = TelemetryVerificationBaselineUtil.toJSON(baseline);
    const parsed: TelemetryVerificationBaseline | undefined =
      TelemetryVerificationBaselineUtil.parse(json);

    expect(parsed).toEqual(baseline);
    expect(TelemetryVerificationBaselineUtil.hasSignals(parsed)).toBe(true);
  });

  test("rejects malformed root shapes, invalid dates, and non-positive preWindowMinutes", () => {
    expect(TelemetryVerificationBaselineUtil.parse(null)).toBeUndefined();
    expect(TelemetryVerificationBaselineUtil.parse(undefined)).toBeUndefined();
    expect(TelemetryVerificationBaselineUtil.parse("bad")).toBeUndefined();
    expect(TelemetryVerificationBaselineUtil.parse([])).toBeUndefined();
    expect(
      TelemetryVerificationBaselineUtil.parse({
        capturedAt: "not-a-date",
        executedAt: EXECUTED_AT,
        preWindowMinutes: 15,
      }),
    ).toBeUndefined();
    expect(
      TelemetryVerificationBaselineUtil.parse({
        capturedAt: CAPTURED_AT,
        executedAt: EXECUTED_AT,
        preWindowMinutes: 0,
      }),
    ).toBeUndefined();
    expect(
      TelemetryVerificationBaselineUtil.parse({
        capturedAt: CAPTURED_AT,
        executedAt: EXECUTED_AT,
        preWindowMinutes: -5,
      }),
    ).toBeUndefined();
  });

  test("deduplicates by case-insensitive ID and enforces service and SLO caps", () => {
    const manyServices: Array<ServiceTelemetrySnapshot> = [];

    for (let i: number = 0; i < MAX_TELEMETRY_VERIFICATION_SERVICES + 5; i++) {
      manyServices.push(makeServiceSnapshot(i));
    }

    // Duplicate of first service with uppercase characters.
    manyServices.unshift(
      makeServiceSnapshot(0, {
        serviceId: makeServiceSnapshot(0).serviceId.toUpperCase(),
      }),
    );

    const manySlos: Array<SloVerificationSnapshot> = [];

    for (let i: number = 0; i < MAX_TELEMETRY_VERIFICATION_SLOS + 4; i++) {
      manySlos.push(makeSloSnapshot(i));
    }

    manySlos.unshift(
      makeSloSnapshot(0, {
        sloId: makeSloSnapshot(0).sloId.toUpperCase(),
      }),
    );

    const parsed: TelemetryVerificationBaseline | undefined =
      TelemetryVerificationBaselineUtil.parse({
        capturedAt: CAPTURED_AT,
        executedAt: EXECUTED_AT,
        preWindowMinutes: 15,
        services: manyServices,
        slos: manySlos,
      });

    expect(parsed).toBeDefined();
    expect(parsed?.services).toHaveLength(MAX_TELEMETRY_VERIFICATION_SERVICES);
    expect(parsed?.slos).toHaveLength(MAX_TELEMETRY_VERIFICATION_SLOS);
    expect(parsed?.services?.[0]?.serviceId).toBe(
      makeServiceSnapshot(0).serviceId.toUpperCase(),
    );
    expect(parsed?.services?.[1]?.serviceId).toBe(
      makeServiceSnapshot(1).serviceId,
    );
  });

  test("drops invalid service/SLO entries and clamps errorRate to [0, 1]", () => {
    const parsed: TelemetryVerificationBaseline | undefined =
      TelemetryVerificationBaselineUtil.parse({
        capturedAt: CAPTURED_AT,
        executedAt: EXECUTED_AT,
        preWindowMinutes: 15,
        services: [
          { serviceId: "", spanCount: 10 },
          makeServiceSnapshot(1, { spanCount: -1 }),
          makeServiceSnapshot(2, { errorRate: 2.5 }),
        ],
        slos: [
          { sloId: "", capturedAt: CAPTURED_AT },
          makeSloSnapshot(1, {
            sloStatus: "UnknownStatus" as unknown as SloStatus,
            burnRateThreshold: -2,
          }),
        ],
      });

    expect(parsed?.services).toHaveLength(1);
    expect(parsed?.services?.[0]?.serviceId).toBe(
      makeServiceSnapshot(2).serviceId,
    );
    expect(parsed?.services?.[0]?.errorRate).toBe(1);
    expect(parsed?.slos).toHaveLength(1);
    expect(parsed?.slos?.[0]?.sloStatus).toBeUndefined();
    expect(parsed?.slos?.[0]?.burnRateThreshold).toBeUndefined();
  });

  test("hasSignals returns false when neither services nor SLOs exist", () => {
    const empty: TelemetryVerificationBaseline | undefined =
      TelemetryVerificationBaselineUtil.parse({
        capturedAt: CAPTURED_AT,
        executedAt: EXECUTED_AT,
        preWindowMinutes: 15,
      });

    expect(empty).toBeDefined();
    expect(TelemetryVerificationBaselineUtil.hasSignals(empty)).toBe(false);
    expect(TelemetryVerificationBaselineUtil.hasSignals(undefined)).toBe(false);
  });
});

describe("Plan integration and fingerprint invariance", () => {
  test("AiRemediationCommandPlan preserves baseline, drops corrupt baseline without failing the plan, and keeps fingerprint unchanged", () => {
    const baseCommandPlan: JSONObject = {
      commands: [
        {
          sequence: 1,
          stepType: RunbookStepType.Bash,
          runnerId: "33333333-3333-4333-8333-333333333333",
          runnerNameSnapshot: "prod-runner",
          command: "systemctl restart checkout",
          timeoutInMs: 30000,
          rationale: "Restart checkout service",
          expectedEffect: "Clears wedged worker pool",
          policyVerdict: AiRemediationCommandPolicyVerdict.AutoApproved,
        },
      ],
      executionStatus: "Completed",
    };

    const baseline: TelemetryVerificationBaseline = makeBaseline();
    const withBaseline: JSONObject = {
      ...baseCommandPlan,
      telemetryVerificationBaseline:
        TelemetryVerificationBaselineUtil.toJSON(baseline),
    };

    const parsed: AiRemediationCommandPlan | null =
      AiRemediationCommandPlanUtil.parse(withBaseline);

    expect(parsed?.telemetryVerificationBaseline).toEqual(baseline);

    // Fingerprint MUST depend only on executable commands, never verification baseline.
    expect(
      getRemediationPlanFingerprint({
        suggestionType: AutoRemediationSuggestionType.CommandPlan,
        commandPlan: withBaseline,
      }),
    ).toBe(
      getRemediationPlanFingerprint({
        suggestionType: AutoRemediationSuggestionType.CommandPlan,
        commandPlan: baseCommandPlan,
      }),
    );

    // Malformed baseline is silently dropped without rejecting the plan.
    const withCorruptBaseline: AiRemediationCommandPlan | null =
      AiRemediationCommandPlanUtil.parse({
        ...baseCommandPlan,
        telemetryVerificationBaseline: { bad: true },
      });

    expect(withCorruptBaseline).not.toBeNull();
    expect(withCorruptBaseline?.telemetryVerificationBaseline).toBeUndefined();
  });

  test("ExternalMcpToolCallPlan preserves baseline and keeps fingerprint unchanged", () => {
    const basePlan: ExternalMcpToolCallPlan = {
      calls: [
        {
          sequence: 1,
          serverId: "44444444-4444-4444-8444-444444444444",
          serverNameSnapshot: "AWS",
          toolName: "restart_ecs_service",
          arguments: { service: "checkout" },
          status: ExternalMcpToolCallStatus.Proposed,
        },
      ],
    };

    const baseline: TelemetryVerificationBaseline = makeBaseline();
    const withBaselineJson: JSONObject = ExternalMcpToolCallPlanUtil.toJSON({
      ...basePlan,
      telemetryVerificationBaseline: baseline,
    });
    const baseJson: JSONObject = ExternalMcpToolCallPlanUtil.toJSON(basePlan);

    expect(baseJson["telemetryVerificationBaseline"]).toBeUndefined();
    expect(
      ExternalMcpToolCallPlanUtil.parse(withBaselineJson)
        ?.telemetryVerificationBaseline,
    ).toEqual(baseline);

    expect(
      getRemediationPlanFingerprint({
        suggestionType: AutoRemediationSuggestionType.McpToolCalls,
        mcpToolCallPlan: withBaselineJson,
      }),
    ).toBe(
      getRemediationPlanFingerprint({
        suggestionType: AutoRemediationSuggestionType.McpToolCalls,
        mcpToolCallPlan: baseJson,
      }),
    );
  });
});
