import Alert from "../../../../Models/DatabaseModels/Alert";
import AutoRemediationSuggestion from "../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import Incident from "../../../../Models/DatabaseModels/Incident";
import RunbookExecution from "../../../../Models/DatabaseModels/RunbookExecution";
import ServiceLevelObjective from "../../../../Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveBurnRateRule from "../../../../Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import AlertService from "../../../../Server/Services/AlertService";
import ExceptionInstanceService from "../../../../Server/Services/ExceptionInstanceService";
import IncidentService from "../../../../Server/Services/IncidentService";
import ServiceLevelObjectiveBurnRateRuleService from "../../../../Server/Services/ServiceLevelObjectiveBurnRateRuleService";
import ServiceLevelObjectiveService from "../../../../Server/Services/ServiceLevelObjectiveService";
import SloHistoryService from "../../../../Server/Services/SloHistoryService";
import TraceAggregationService, {
  TraceAnalyticsTableRow,
} from "../../../../Server/Services/TraceAggregationService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import TelemetryRemediationVerifier, {
  DEFAULT_TELEMETRY_VERIFICATION_THRESHOLDS,
  TelemetryVerificationEvaluation,
  TelemetryVerificationVerdictStatus,
  combineVerificationEvaluations,
  evaluateServiceTelemetryRecovery,
  evaluateSloRecovery,
  resolveRemediationTimeAnchors,
} from "../../../../Server/Utils/AutoRemediation/TelemetryRemediationVerifier";
import logger from "../../../../Server/Utils/Logger";
import {
  AiRemediationCommandPlan,
  AiRemediationCommandPolicyVerdict,
} from "../../../../Types/AutoRemediation/AiRemediationCommandPlan";
import {
  MAX_TELEMETRY_VERIFICATION_SERVICES,
  MAX_TELEMETRY_VERIFICATION_SLOS,
  ServiceTelemetrySnapshot,
  SloVerificationSnapshot,
  TelemetryVerificationBaseline,
  TelemetryVerificationSignalKind,
} from "../../../../Types/AutoRemediation/TelemetryVerificationBaseline";
import ObjectID from "../../../../Types/ObjectID";
import RunbookStepType from "../../../../Types/Runbook/RunbookStepType";
import SloHistoryMetricName from "../../../../Types/ServiceLevelObjective/SloHistoryMetricName";
import SloStatus from "../../../../Types/ServiceLevelObjective/SloStatus";
import { afterEach, describe, expect, it } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-999999999999",
);
const SUGGESTION_ID: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const ALERT_ID: ObjectID = new ObjectID("dddddddd-dddd-4ddd-8ddd-dddddddddddd");
const SERVICE_A_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111101",
);
const SERVICE_B_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111102",
);
const SLO_A_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333301");
const SLO_B_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333302");

const PRE_START: string = "2026-12-07T13:45:00.000Z";
const EXECUTED_AT: Date = new Date("2026-12-07T14:00:00.000Z");
const POST_START: string = "2026-12-07T14:00:00.000Z";
const POST_END_5M: string = "2026-12-07T14:05:00.000Z";
const POST_END_1M: string = "2026-12-07T14:01:00.000Z";

function serviceSnap(
  overrides: Partial<ServiceTelemetrySnapshot> = {},
): ServiceTelemetrySnapshot {
  return {
    serviceId: SERVICE_A_ID.toString(),
    serviceName: "payments-api",
    windowStart: PRE_START,
    windowEnd: POST_START,
    spanCount: 200,
    errorSpanCount: 0,
    errorRate: 0,
    p99DurationMs: 120,
    exceptionCount: 0,
    exceptionRatePerMinute: 0,
    ...overrides,
  };
}

function sloSnap(
  overrides: Partial<SloVerificationSnapshot> = {},
): SloVerificationSnapshot {
  return {
    sloId: SLO_A_ID.toString(),
    sloName: "Payments Availability",
    capturedAt: POST_START,
    sloStatus: SloStatus.Healthy,
    currentBurnRate: 0.4,
    burnRateThreshold: 14.4,
    hasFiringBurnRateRule: false,
    lastEvaluatedAt: "2026-12-07T13:58:00.000Z",
    ...overrides,
  };
}

function mockJsonResult(rows: Array<Record<string, unknown>>): never {
  return {
    json: async (): Promise<{ data: Array<Record<string, unknown>> }> => {
      return { data: rows };
    },
  } as unknown as never;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("evaluateServiceTelemetryRecovery (pure)", () => {
  it("marks Recovered when elevated span error rate drops by >= 50% and <= maxRecoveredErrorRate", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 200,
            errorSpanCount: 40,
            errorRate: 0.2,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 150,
            errorSpanCount: 1,
            errorRate: 1 / 150,
          }),
        ],
      });

    expect(result.status).toBe(TelemetryVerificationVerdictStatus.Recovered);
    expect(result.signalKind).toBe(
      TelemetryVerificationSignalKind.ServiceTelemetry,
    );
    expect(result.summary).toContain("span error rate dropped");
  });

  it("marks StillDegraded when span error rate dropped partially but remains above maxRecoveredErrorRate", () => {
    // 60% -> 15% dropped >50% relatively, but 15% error rate is still broken!
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 200,
            errorSpanCount: 120,
            errorRate: 0.6,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 100,
            errorSpanCount: 15,
            errorRate: 0.15,
          }),
        ],
      });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.StillDegraded,
    );
    expect(result.summary).toContain("span error rate remains");
  });

  it("marks Recovered when exception rate drops on a traced service with sufficient post span volume", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 300,
            exceptionCount: 45,
            exceptionRatePerMinute: 3.0,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 100,
            exceptionCount: 1,
            exceptionRatePerMinute: 0.2,
          }),
        ],
      });

    expect(result.status).toBe(TelemetryVerificationVerdictStatus.Recovered);
    expect(result.summary).toContain("exception rate dropped");
  });

  it("marks Recovered for an exception-only service (no spans in baseline) when exception rate drops after minPostWindowMinutes", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 0,
            exceptionCount: 30,
            exceptionRatePerMinute: 2.0,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 0,
            exceptionCount: 0,
            exceptionRatePerMinute: 0,
          }),
        ],
      });

    expect(result.status).toBe(TelemetryVerificationVerdictStatus.Recovered);
  });

  it("waits (InsufficientSignal, canWait=true) when a traced service's exceptions drop to 0 because traffic vanished", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 300,
            exceptionCount: 30,
            exceptionRatePerMinute: 2.0,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 0,
            exceptionCount: 0,
            exceptionRatePerMinute: 0,
          }),
        ],
      });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.InsufficientSignal,
    );
    expect(result.canWait).toBe(true);
  });

  it("waits (InsufficientSignal, canWait=true) when post window is shorter than minPostWindowMinutes for quiet exceptions", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 0,
            exceptionCount: 30,
            exceptionRatePerMinute: 2.0,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_1M,
            spanCount: 0,
            exceptionCount: 0,
            exceptionRatePerMinute: 0,
          }),
        ],
      });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.InsufficientSignal,
    );
    expect(result.canWait).toBe(true);
  });

  it("marks StillDegraded when exceptions remain elevated after remediation", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 200,
            exceptionCount: 30,
            exceptionRatePerMinute: 2.0,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 100,
            exceptionCount: 10,
            exceptionRatePerMinute: 2.0,
          }),
        ],
      });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.StillDegraded,
    );
  });

  it("marks Recovered when p99 latency drops by >= 30% on a latency-degraded service", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 250,
            p99DurationMs: 2200,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 100,
            p99DurationMs: 420,
          }),
        ],
      });

    expect(result.status).toBe(TelemetryVerificationVerdictStatus.Recovered);
    expect(result.summary).toContain("p99 latency dropped");
  });

  it("marks StillDegraded when p99 latency barely improved (< 30% drop)", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 250,
            p99DurationMs: 2000,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 100,
            p99DurationMs: 1750,
          }),
        ],
      });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.StillDegraded,
    );
  });

  it("catches cross-signal regression when a fix lowers p99 latency by fast-failing with 500 errors", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 200,
            errorSpanCount: 0,
            errorRate: 0,
            p99DurationMs: 2500,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 100,
            errorSpanCount: 25,
            errorRate: 0.25,
            p99DurationMs: 45,
          }),
        ],
      });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.StillDegraded,
    );
    expect(result.summary).toContain("span error rate rose");
  });

  it("does not fail an error-rate recovery just because normal baseline p99 (>= 500ms) stayed steady", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 200,
            errorSpanCount: 50,
            errorRate: 0.25,
            p99DurationMs: 650,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 120,
            errorSpanCount: 1,
            errorRate: 1 / 120,
            p99DurationMs: 640,
          }),
        ],
      });

    expect(result.status).toBe(TelemetryVerificationVerdictStatus.Recovered);
  });

  it("returns InsufficientSignal (canWait=true) when post-remediation span volume is below minSpanCount", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 200,
            errorSpanCount: 40,
            errorRate: 0.2,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount:
              DEFAULT_TELEMETRY_VERIFICATION_THRESHOLDS.minSpanCount - 1,
            errorSpanCount: 0,
            errorRate: 0,
          }),
        ],
      });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.InsufficientSignal,
    );
    expect(result.canWait).toBe(true);
  });

  it("fails closed (InsufficientSignal, canWait=false) when baseline itself showed no degradation", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            spanCount: 200,
            errorSpanCount: 0,
            errorRate: 0,
            p99DurationMs: 85,
            exceptionCount: 0,
            exceptionRatePerMinute: 0,
          }),
        ],
        current: [
          serviceSnap({
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 200,
            errorSpanCount: 0,
            errorRate: 0,
            p99DurationMs: 80,
          }),
        ],
      });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.InsufficientSignal,
    );
    expect(result.canWait).toBe(false);
  });

  it("requires ALL degraded linked services to recover", () => {
    const result: TelemetryVerificationEvaluation =
      evaluateServiceTelemetryRecovery({
        baseline: [
          serviceSnap({
            serviceId: SERVICE_A_ID.toString(),
            serviceName: "payments",
            spanCount: 200,
            errorSpanCount: 40,
            errorRate: 0.2,
          }),
          serviceSnap({
            serviceId: SERVICE_B_ID.toString(),
            serviceName: "ledger",
            spanCount: 200,
            errorSpanCount: 30,
            errorRate: 0.15,
          }),
        ],
        current: [
          serviceSnap({
            serviceId: SERVICE_A_ID.toString(),
            serviceName: "payments",
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 100,
            errorSpanCount: 0,
            errorRate: 0,
          }),
          serviceSnap({
            serviceId: SERVICE_B_ID.toString(),
            serviceName: "ledger",
            windowStart: POST_START,
            windowEnd: POST_END_5M,
            spanCount: 100,
            errorSpanCount: 14,
            errorRate: 0.14,
          }),
        ],
      });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.StillDegraded,
    );
    expect(result.summary).toContain("ledger");
  });
});

describe("evaluateSloRecovery (pure)", () => {
  it("marks Recovered when burn rate drops below threshold on a fresh post-remediation evaluation", () => {
    const result: TelemetryVerificationEvaluation = evaluateSloRecovery({
      baseline: [
        sloSnap({
          currentBurnRate: 18.0,
          burnRateThreshold: 14.4,
          sloStatus: SloStatus.AtRisk,
          hasFiringBurnRateRule: true,
        }),
      ],
      current: [
        sloSnap({
          currentBurnRate: 0.4,
          burnRateThreshold: 14.4,
          sloStatus: SloStatus.AtRisk,
          hasFiringBurnRateRule: false,
          lastEvaluatedAt: "2026-12-07T14:04:00.000Z",
        }),
      ],
      postWindowStart: EXECUTED_AT,
    });

    expect(result.status).toBe(TelemetryVerificationVerdictStatus.Recovered);
    expect(result.signalKind).toBe(
      TelemetryVerificationSignalKind.ServiceLevelObjective,
    );
    expect(result.summary).toContain("burn rate dropped");
  });

  it("marks Recovered when active burn stops even if 30-day rolling error budget remains BudgetExhausted", () => {
    const result: TelemetryVerificationEvaluation = evaluateSloRecovery({
      baseline: [
        sloSnap({
          currentBurnRate: 20.0,
          burnRateThreshold: 14.4,
          sloStatus: SloStatus.BudgetExhausted,
          hasFiringBurnRateRule: true,
        }),
      ],
      current: [
        sloSnap({
          currentBurnRate: 0.2,
          burnRateThreshold: 14.4,
          sloStatus: SloStatus.BudgetExhausted,
          hasFiringBurnRateRule: false,
          lastEvaluatedAt: "2026-12-07T14:05:00.000Z",
        }),
      ],
      postWindowStart: EXECUTED_AT,
    });

    expect(result.status).toBe(TelemetryVerificationVerdictStatus.Recovered);
  });

  it("marks StillDegraded when burn rate remains above threshold or a burn-rate rule is still firing", () => {
    const stillBurning: TelemetryVerificationEvaluation = evaluateSloRecovery({
      baseline: [
        sloSnap({
          currentBurnRate: 18.0,
          burnRateThreshold: 14.4,
          sloStatus: SloStatus.AtRisk,
        }),
      ],
      current: [
        sloSnap({
          currentBurnRate: 16.5,
          burnRateThreshold: 14.4,
          sloStatus: SloStatus.AtRisk,
          hasFiringBurnRateRule: false,
          lastEvaluatedAt: "2026-12-07T14:05:00.000Z",
        }),
      ],
      postWindowStart: EXECUTED_AT,
    });

    expect(stillBurning.status).toBe(
      TelemetryVerificationVerdictStatus.StillDegraded,
    );

    const ruleStillFiring: TelemetryVerificationEvaluation =
      evaluateSloRecovery({
        baseline: [
          sloSnap({
            currentBurnRate: 18.0,
            burnRateThreshold: 14.4,
            hasFiringBurnRateRule: true,
          }),
        ],
        current: [
          sloSnap({
            currentBurnRate: 0.5,
            burnRateThreshold: 14.4,
            hasFiringBurnRateRule: true,
            lastEvaluatedAt: "2026-12-07T14:05:00.000Z",
          }),
        ],
        postWindowStart: EXECUTED_AT,
      });

    expect(ruleStillFiring.status).toBe(
      TelemetryVerificationVerdictStatus.StillDegraded,
    );
  });

  it("waits (InsufficientSignal, canWait=true) when lastEvaluatedAt is stale (<= postWindowStart)", () => {
    const result: TelemetryVerificationEvaluation = evaluateSloRecovery({
      baseline: [
        sloSnap({
          currentBurnRate: 18.0,
          burnRateThreshold: 14.4,
        }),
      ],
      current: [
        sloSnap({
          currentBurnRate: 0.1,
          burnRateThreshold: 14.4,
          lastEvaluatedAt: "2026-12-07T13:59:00.000Z",
        }),
      ],
      postWindowStart: EXECUTED_AT,
    });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.InsufficientSignal,
    );
    expect(result.canWait).toBe(true);
  });

  it("verifies status-only AtRisk recovery when SLO returns to Healthy", () => {
    const recovered: TelemetryVerificationEvaluation = evaluateSloRecovery({
      baseline: [
        sloSnap({
          sloStatus: SloStatus.AtRisk,
          currentBurnRate: 0.5,
          burnRateThreshold: 1.0,
        }),
      ],
      current: [
        sloSnap({
          sloStatus: SloStatus.Healthy,
          currentBurnRate: 0.3,
          burnRateThreshold: 1.0,
          lastEvaluatedAt: "2026-12-07T14:05:00.000Z",
        }),
      ],
      postWindowStart: EXECUTED_AT,
    });

    expect(recovered.status).toBe(TelemetryVerificationVerdictStatus.Recovered);

    const stillAtRisk: TelemetryVerificationEvaluation = evaluateSloRecovery({
      baseline: [
        sloSnap({
          sloStatus: SloStatus.AtRisk,
          currentBurnRate: 0.5,
          burnRateThreshold: 1.0,
        }),
      ],
      current: [
        sloSnap({
          sloStatus: SloStatus.AtRisk,
          currentBurnRate: 0.5,
          burnRateThreshold: 1.0,
          lastEvaluatedAt: "2026-12-07T14:05:00.000Z",
        }),
      ],
      postWindowStart: EXECUTED_AT,
    });

    expect(stillAtRisk.status).toBe(
      TelemetryVerificationVerdictStatus.StillDegraded,
    );
  });

  it("verifies via ruleResolvedAfterRemediation when no SloHistory baseline existed", () => {
    const result: TelemetryVerificationEvaluation = evaluateSloRecovery({
      baseline: [
        {
          sloId: SLO_A_ID.toString(),
          sloName: "Checkout SLO",
          capturedAt: POST_START,
          burnRateThreshold: 14.4,
        },
      ],
      current: [
        sloSnap({
          sloName: "Checkout SLO",
          currentBurnRate: 0.4,
          burnRateThreshold: 14.4,
          hasFiringBurnRateRule: false,
          ruleResolvedAfterRemediation: true,
          lastEvaluatedAt: "2026-12-07T14:05:00.000Z",
        }),
      ],
      postWindowStart: EXECUTED_AT,
    });

    expect(result.status).toBe(TelemetryVerificationVerdictStatus.Recovered);
  });

  it("ignores unmeasured SLOs (Paused / Misconfigured / Waiting) and fails closed", () => {
    for (const status of [
      SloStatus.Paused,
      SloStatus.Misconfigured,
      SloStatus.Waiting,
    ]) {
      const result: TelemetryVerificationEvaluation = evaluateSloRecovery({
        baseline: [sloSnap({ sloStatus: status, currentBurnRate: 18.0 })],
        current: [
          sloSnap({
            sloStatus: status,
            currentBurnRate: 0,
            lastEvaluatedAt: "2026-12-07T14:05:00.000Z",
          }),
        ],
        postWindowStart: EXECUTED_AT,
      });

      expect(result.status).toBe(
        TelemetryVerificationVerdictStatus.InsufficientSignal,
      );
      expect(result.canWait).toBe(false);
    }
  });

  it("requires ALL degraded linked SLOs to recover", () => {
    const result: TelemetryVerificationEvaluation = evaluateSloRecovery({
      baseline: [
        sloSnap({
          sloId: SLO_A_ID.toString(),
          sloName: "SLO A",
          currentBurnRate: 18,
          burnRateThreshold: 14.4,
        }),
        sloSnap({
          sloId: SLO_B_ID.toString(),
          sloName: "SLO B",
          currentBurnRate: 16,
          burnRateThreshold: 14.4,
        }),
      ],
      current: [
        sloSnap({
          sloId: SLO_A_ID.toString(),
          sloName: "SLO A",
          currentBurnRate: 0.2,
          burnRateThreshold: 14.4,
          lastEvaluatedAt: "2026-12-07T14:05:00.000Z",
        }),
        sloSnap({
          sloId: SLO_B_ID.toString(),
          sloName: "SLO B",
          currentBurnRate: 15.0,
          burnRateThreshold: 14.4,
          lastEvaluatedAt: "2026-12-07T14:05:00.000Z",
        }),
      ],
      postWindowStart: EXECUTED_AT,
    });

    expect(result.status).toBe(
      TelemetryVerificationVerdictStatus.StillDegraded,
    );
    expect(result.summary).toContain("SLO B");
  });
});

describe("combineVerificationEvaluations and resolveRemediationTimeAnchors (pure)", () => {
  const recoveredSlo: TelemetryVerificationEvaluation = {
    status: TelemetryVerificationVerdictStatus.Recovered,
    signalKind: TelemetryVerificationSignalKind.ServiceLevelObjective,
    canWait: false,
    summary: "SLO recovered.",
  };
  const recoveredSvc: TelemetryVerificationEvaluation = {
    status: TelemetryVerificationVerdictStatus.Recovered,
    signalKind: TelemetryVerificationSignalKind.ServiceTelemetry,
    canWait: false,
    summary: "Service recovered.",
  };
  const degradedSvc: TelemetryVerificationEvaluation = {
    status: TelemetryVerificationVerdictStatus.StillDegraded,
    signalKind: TelemetryVerificationSignalKind.ServiceTelemetry,
    canWait: false,
    summary: "Service degraded.",
  };
  const waitingSvc: TelemetryVerificationEvaluation = {
    status: TelemetryVerificationVerdictStatus.InsufficientSignal,
    signalKind: TelemetryVerificationSignalKind.ServiceTelemetry,
    canWait: true,
    summary: "Waiting for spans.",
  };
  const nonWaitingSvc: TelemetryVerificationEvaluation = {
    status: TelemetryVerificationVerdictStatus.InsufficientSignal,
    signalKind: TelemetryVerificationSignalKind.ServiceTelemetry,
    canWait: false,
    summary: "No service degradation.",
  };

  it("enforces fail-closed combination rules across SLO and service signals", () => {
    expect(combineVerificationEvaluations(null, null)).toBeNull();
    expect(
      combineVerificationEvaluations(recoveredSlo, degradedSvc)?.status,
    ).toBe(TelemetryVerificationVerdictStatus.StillDegraded);
    expect(
      combineVerificationEvaluations(recoveredSlo, waitingSvc),
    ).toMatchObject({
      status: TelemetryVerificationVerdictStatus.InsufficientSignal,
      canWait: true,
    });
    expect(
      combineVerificationEvaluations(recoveredSlo, nonWaitingSvc)?.status,
    ).toBe(TelemetryVerificationVerdictStatus.Recovered);
    expect(
      combineVerificationEvaluations(recoveredSlo, recoveredSvc)?.status,
    ).toBe(TelemetryVerificationVerdictStatus.Recovered);
  });

  it("anchors pre-remediation to executionStartedAt and post-remediation to executionCompletedAt", () => {
    const plan: AiRemediationCommandPlan = {
      commands: [
        {
          sequence: 1,
          stepType: RunbookStepType.Bash,
          runnerId: "runner-1",
          runnerNameSnapshot: "prod",
          command: "systemctl restart api",
          timeoutInMs: 5000,
          rationale: "restart",
          expectedEffect: "recovers",
          policyVerdict: AiRemediationCommandPolicyVerdict.AutoApproved,
        },
      ],
      executionStartedAt: "2026-12-07T14:00:00.000Z",
      executionCompletedAt: "2026-12-07T14:01:30.000Z",
    };

    const anchors: { executedAt: Date; postWindowStart: Date } =
      resolveRemediationTimeAnchors({
        suggestion: {} as AutoRemediationSuggestion,
        commandPlan: plan,
        now: new Date("2026-12-07T14:06:00.000Z"),
      });

    expect(anchors.executedAt.toISOString()).toBe("2026-12-07T14:00:00.000Z");
    expect(anchors.postWindowStart.toISOString()).toBe(
      "2026-12-07T14:01:30.000Z",
    );

    const runbookAnchors: { executedAt: Date; postWindowStart: Date } =
      resolveRemediationTimeAnchors({
        suggestion: {} as AutoRemediationSuggestion,
        runbookExecution: {
          startedAt: new Date("2026-12-07T14:02:00.000Z"),
          completedAt: new Date("2026-12-07T14:03:00.000Z"),
        } as unknown as RunbookExecution,
        now: new Date("2026-12-07T14:08:00.000Z"),
      });

    expect(runbookAnchors.executedAt.toISOString()).toBe(
      "2026-12-07T14:02:00.000Z",
    );
    expect(runbookAnchors.postWindowStart.toISOString()).toBe(
      "2026-12-07T14:03:00.000Z",
    );
  });
});

describe("TelemetryRemediationVerifier server readers, tenant boundaries, and fail-closed errors", () => {
  it("enforces strict tenant isolation when incident or alert belongs to a different project", async () => {
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue({
      id: INCIDENT_ID,
      projectId: OTHER_PROJECT_ID,
      services: [{ id: SERVICE_A_ID, name: "payments" }],
      serviceLevelObjectives: [{ id: SLO_A_ID, name: "Payments SLO" }],
    } as unknown as Incident);

    const incidentSignals: {
      services: Array<{ id: ObjectID }>;
      slos: Array<{ id: ObjectID }>;
    } = await TelemetryRemediationVerifier.readSubjectLinkedSignals({
      id: SUGGESTION_ID,
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
    } as unknown as AutoRemediationSuggestion);

    expect(incidentSignals).toEqual({ services: [], slos: [] });

    jest.spyOn(AlertService, "findOneById").mockResolvedValue({
      id: ALERT_ID,
      projectId: OTHER_PROJECT_ID,
      services: [{ id: SERVICE_A_ID, name: "payments" }],
    } as unknown as Alert);

    const alertSignals: {
      services: Array<{ id: ObjectID }>;
      slos: Array<{ id: ObjectID }>;
    } = await TelemetryRemediationVerifier.readSubjectLinkedSignals({
      id: SUGGESTION_ID,
      projectId: PROJECT_ID,
      alertId: ALERT_ID,
    } as unknown as AutoRemediationSuggestion);

    expect(alertSignals).toEqual({ services: [], slos: [] });
  });

  it("deduplicates and caps linked services and SLOs to prevent unbounded fan-out", async () => {
    const services: Array<{ id: ObjectID; name: string }> = [];

    for (let i: number = 0; i < MAX_TELEMETRY_VERIFICATION_SERVICES + 5; i++) {
      services.push({
        id: new ObjectID(
          `11111111-1111-4111-8111-1111111111${String(i).padStart(2, "0")}`,
        ),
        name: `svc-${i}`,
      });
    }
    services.unshift({ id: services[0]!.id, name: "svc-0-dup" });

    const slos: Array<{ id: ObjectID; name: string }> = [];

    for (let i: number = 0; i < MAX_TELEMETRY_VERIFICATION_SLOS + 3; i++) {
      slos.push({
        id: new ObjectID(
          `33333333-3333-4333-8333-3333333333${String(i).padStart(2, "0")}`,
        ),
        name: `slo-${i}`,
      });
    }

    jest.spyOn(IncidentService, "findOneById").mockResolvedValue({
      id: INCIDENT_ID,
      projectId: PROJECT_ID,
      services,
      serviceLevelObjectives: slos,
    } as unknown as Incident);

    const linked: {
      services: Array<{ id: ObjectID }>;
      slos: Array<{ id: ObjectID }>;
    } = await TelemetryRemediationVerifier.readSubjectLinkedSignals({
      id: SUGGESTION_ID,
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
    } as unknown as AutoRemediationSuggestion);

    expect(linked.services).toHaveLength(MAX_TELEMETRY_VERIFICATION_SERVICES);
    expect(linked.slos).toHaveLength(MAX_TELEMETRY_VERIFICATION_SLOS);
  });

  it("builds parameterized ClickHouse queries pinned to projectId for exceptions and SLO history", () => {
    const excStmt: Statement =
      TelemetryRemediationVerifier.buildServiceExceptionCountStatement({
        projectId: PROJECT_ID,
        serviceIds: [SERVICE_A_ID],
        from: new Date(PRE_START),
        to: EXECUTED_AT,
      });

    expect(excStmt.query).toContain("projectId = ");
    expect(excStmt.query).toContain("retentionDate >= now()");
    expect(excStmt.query).toContain("GROUP BY primaryEntityId");
    expect(excStmt.query).toContain("timeout_overflow_mode = 'throw'");

    const sloStmt: Statement =
      TelemetryRemediationVerifier.buildSloHistoryBaselineStatement({
        projectId: PROJECT_ID,
        sloIds: [SLO_A_ID],
        from: new Date(PRE_START),
        to: EXECUTED_AT,
      });

    expect(sloStmt.query).toContain("projectId = ");
    expect(sloStmt.query).toContain(
      "argMax(value, tuple(bucketStart, version))",
    );
    expect(sloStmt.query).not.toContain("retentionDate");
    expect(sloStmt.query).toContain("GROUP BY sloId, metricName");
  });

  it("fails closed (InsufficientSignal, canWait=true) when ClickHouse throws during live telemetry read", async () => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue({
      id: INCIDENT_ID,
      projectId: PROJECT_ID,
      services: [{ id: SERVICE_A_ID, name: "payments" }],
      serviceLevelObjectives: [],
    } as unknown as Incident);
    jest
      .spyOn(TraceAggregationService, "getAnalyticsTable")
      .mockRejectedValue(new Error("ClickHouse timeout") as never);

    const evaluation: TelemetryVerificationEvaluation | null =
      await TelemetryRemediationVerifier.evaluateForSuggestion({
        suggestion: {
          id: SUGGESTION_ID,
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
          verificationDeadlineAt: new Date("2026-12-07T14:15:00.000Z"),
        } as unknown as AutoRemediationSuggestion,
        now: new Date("2026-12-07T14:05:00.000Z"),
      });

    expect(evaluation).not.toBeNull();
    expect(evaluation?.status).toBe(
      TelemetryVerificationVerdictStatus.InsufficientSignal,
    );
    expect(evaluation?.canWait).toBe(true);
  });

  it("reads on-demand SloHistory baseline and verifies recovery when SLO burn rate drops", async () => {
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue({
      id: INCIDENT_ID,
      projectId: PROJECT_ID,
      services: [],
      serviceLevelObjectives: [{ id: SLO_A_ID, name: "Checkout SLO" }],
    } as unknown as Incident);

    jest.spyOn(ServiceLevelObjectiveService, "findBy").mockResolvedValue([
      {
        id: SLO_A_ID,
        name: "Checkout SLO",
        isEnabled: true,
        isArchived: false,
        sloStatus: SloStatus.Healthy,
        currentBurnRate: 0.4,
        lastEvaluatedAt: new Date("2026-12-07T14:05:00.000Z"),
      } as unknown as ServiceLevelObjective,
    ]);

    jest
      .spyOn(ServiceLevelObjectiveBurnRateRuleService, "findBy")
      .mockResolvedValue([
        {
          id: new ObjectID("44444444-4444-4444-8444-444444444401"),
          serviceLevelObjectiveId: SLO_A_ID,
          burnRateThreshold: 14.4,
          longWindowInMinutes: 60,
        } as unknown as ServiceLevelObjectiveBurnRateRule,
      ]);

    jest.spyOn(SloHistoryService, "executeQuery").mockResolvedValue(
      mockJsonResult([
        {
          sloId: SLO_A_ID.toString(),
          metricName: SloHistoryMetricName.BurnRate,
          latestValue: 18.2,
        },
      ]),
    );

    const evaluation: TelemetryVerificationEvaluation | null =
      await TelemetryRemediationVerifier.evaluateForSuggestion({
        suggestion: {
          id: SUGGESTION_ID,
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
          approvedAt: EXECUTED_AT,
        } as unknown as AutoRemediationSuggestion,
        now: new Date("2026-12-07T14:06:00.000Z"),
      });

    expect(evaluation?.status).toBe(
      TelemetryVerificationVerdictStatus.Recovered,
    );
    expect(evaluation?.signalKind).toBe(
      TelemetryVerificationSignalKind.ServiceLevelObjective,
    );
    expect(evaluation?.capturedBaseline?.slos?.[0]?.currentBurnRate).toBe(18.2);
  });

  it("reads service spans and exceptions over pre and post windows when no stored baseline exists", async () => {
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue({
      id: INCIDENT_ID,
      projectId: PROJECT_ID,
      services: [{ id: SERVICE_A_ID, name: "payments" }],
      serviceLevelObjectives: [],
    } as unknown as Incident);

    jest
      .spyOn(TraceAggregationService, "getAnalyticsTable")
      .mockResolvedValueOnce([
        {
          groupValues: { primaryEntityId: SERVICE_A_ID.toString() },
          count: 250,
          errorCount: 60,
          avgDurationMs: 120,
          p50DurationMs: 90,
          p90DurationMs: 180,
          p95DurationMs: 210,
          p99DurationMs: 240,
          minDurationMs: 10,
          maxDurationMs: 400,
        } as TraceAnalyticsTableRow,
      ])
      .mockResolvedValueOnce([
        {
          groupValues: { primaryEntityId: SERVICE_A_ID.toString() },
          count: 100,
          errorCount: 1,
          avgDurationMs: 95,
          p50DurationMs: 80,
          p90DurationMs: 140,
          p95DurationMs: 160,
          p99DurationMs: 190,
          minDurationMs: 10,
          maxDurationMs: 260,
        } as TraceAnalyticsTableRow,
      ]);

    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValueOnce(
        mockJsonResult([{ primaryEntityId: SERVICE_A_ID.toString(), cnt: 0 }]),
      )
      .mockResolvedValueOnce(
        mockJsonResult([{ primaryEntityId: SERVICE_A_ID.toString(), cnt: 0 }]),
      );

    const evaluation: TelemetryVerificationEvaluation | null =
      await TelemetryRemediationVerifier.evaluateForSuggestion({
        suggestion: {
          id: SUGGESTION_ID,
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
          approvedAt: EXECUTED_AT,
        } as unknown as AutoRemediationSuggestion,
        now: new Date("2026-12-07T14:05:00.000Z"),
      });

    expect(evaluation?.status).toBe(
      TelemetryVerificationVerdictStatus.Recovered,
    );
    expect(evaluation?.capturedBaseline?.services?.[0]?.errorRate).toBeCloseTo(
      60 / 250,
    );
  });

  it("reuses stored baseline on commandPlan without re-querying pre-window ClickHouse", async () => {
    const storedBaseline: TelemetryVerificationBaseline = {
      capturedAt: POST_START,
      executedAt: POST_START,
      preWindowMinutes: 15,
      services: [
        serviceSnap({
          spanCount: 300,
          errorSpanCount: 90,
          errorRate: 0.3,
        }),
      ],
    };

    const incidentSpy: jest.SpyInstance = jest.spyOn(
      IncidentService,
      "findOneById",
    );
    const traceSpy: jest.SpyInstance = jest
      .spyOn(TraceAggregationService, "getAnalyticsTable")
      .mockResolvedValueOnce([
        {
          groupValues: { primaryEntityId: SERVICE_A_ID.toString() },
          count: 100,
          errorCount: 0,
          avgDurationMs: 80,
          p50DurationMs: 70,
          p90DurationMs: 110,
          p95DurationMs: 120,
          p99DurationMs: 140,
          minDurationMs: 10,
          maxDurationMs: 200,
        } as TraceAnalyticsTableRow,
      ]);

    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValueOnce(mockJsonResult([]));

    const evaluation: TelemetryVerificationEvaluation | null =
      await TelemetryRemediationVerifier.evaluateForSuggestion({
        suggestion: {
          id: SUGGESTION_ID,
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
        } as unknown as AutoRemediationSuggestion,
        commandPlan: {
          commands: [],
          telemetryVerificationBaseline: storedBaseline,
        },
        now: new Date("2026-12-07T14:05:00.000Z"),
      });

    expect(evaluation?.status).toBe(
      TelemetryVerificationVerdictStatus.Recovered,
    );
    expect(evaluation?.capturedBaseline).toBeUndefined();
    expect(incidentSpy).not.toHaveBeenCalled();
    expect(traceSpy).toHaveBeenCalledTimes(1);
  });
});
