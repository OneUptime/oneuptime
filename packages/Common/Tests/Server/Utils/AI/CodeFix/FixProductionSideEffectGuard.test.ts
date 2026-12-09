import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { SpanStatus } from "../../../../../Models/AnalyticsModels/Span";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import AlertFeedService from "../../../../../Server/Services/AlertFeedService";
import AlertService from "../../../../../Server/Services/AlertService";
import AlertStateService from "../../../../../Server/Services/AlertStateService";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import ExceptionInstanceService from "../../../../../Server/Services/ExceptionInstanceService";
import IncidentFeedService from "../../../../../Server/Services/IncidentFeedService";
import IncidentService from "../../../../../Server/Services/IncidentService";
import IncidentStateService from "../../../../../Server/Services/IncidentStateService";
import MetricAggregationService from "../../../../../Server/Services/MetricAggregationService";
import ServiceLevelObjectiveService from "../../../../../Server/Services/ServiceLevelObjectiveService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import SloHistoryService from "../../../../../Server/Services/SloHistoryService";
import TelemetryExceptionService from "../../../../../Server/Services/TelemetryExceptionService";
import TraceAggregationService from "../../../../../Server/Services/TraceAggregationService";
import FixProductionSideEffectGuard, {
  GuardedFixProductionVerdict,
  SIDE_EFFECT_GUARD_THRESHOLDS,
  SideEffectGuardAssessment,
  SideEffectGuardSignals,
  SideEffectGuardWindows,
  SloBurnComparison,
  applySideEffectAssessment,
  assessSideEffects,
  computeGuardWindows,
  formatBurnRate,
  isSloBurnSpike,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionSideEffectGuard";
import FixProductionTelemetry, {
  FIX_TELEMETRY_READ_SECONDS,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionTelemetry";
import {
  FixProductionVerdict,
  MAX_PRODUCTION_SUMMARY_LENGTH,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerdict";
import FixProductionVerifier, {
  VerifierRun,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import ProfileFixWatch from "../../../../../Server/Utils/AI/CodeFix/ProfileFixWatch";
import { TelemetryArrivalKind } from "../../../../../Server/Utils/AI/CodeFix/TelemetryFixVerdict";
import {
  CHANGE_IMPACT_THRESHOLDS,
  ChangeImpactVerdict,
  ChangeWindowStats,
  NewExceptionType,
} from "../../../../../Server/Utils/AI/SRE/ChangeImpact";
import { NEW_EXCEPTION_LEAD_MINUTES } from "../../../../../Server/Utils/AI/SRE/RecentChangesContext";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import logger from "../../../../../Server/Utils/Logger";
import AIInsightStatus from "../../../../../Types/AI/AIInsightStatus";
import FixProductionBaseline, {
  LogPatternFixKind,
  MetricHealthFixKind,
  TelemetryFixSignal,
} from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import URL from "../../../../../Types/API/URL";
import AnalyticsTableName from "../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { Red500 } from "../../../../../Types/BrandColors";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../../Types/Date";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import PositiveNumber from "../../../../../Types/PositiveNumber";
import SloHistoryMetricName from "../../../../../Types/ServiceLevelObjective/SloHistoryMetricName";

/*
 * Global side-effect regression guardrails for FixProductionVerifier (#13178).
 *
 * Covers:
 * - Pure threshold, windowing, SLO burn-rate spike, ChangeImpact reuse,
 *   untrusted-text sanitization, and verdict downgrade decisions;
 * - ClickHouse SQL statement builders (tenant scoping, ReplacingMergeTree
 *   dedupe, half-open windows, rollout-grace exclusion);
 * - Server readers (partial-latency protection, fingerprint exclusion,
 *   SLO deduplication/caps, independent fail-open behavior on errors);
 * - End-to-end watch integration across Exception, OperationFailure,
 *   MissingStackTrace, Performance, Recurrence, Telemetry, Profile, Log,
 *   and Metric watches.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "4d2c0f50-0000-4000-8000-000000000001",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "4d2c0f50-0000-4000-8000-000000000002",
);
const RUN_ID: ObjectID = new ObjectID("4d2c0f50-0000-4000-8000-000000000003");
const FIX_ID: ObjectID = new ObjectID("4d2c0f50-0000-4000-8000-000000000004");
const INSIGHT_ID: ObjectID = new ObjectID(
  "4d2c0f50-0000-4000-8000-000000000005",
);
const EXCEPTION_ID: ObjectID = new ObjectID(
  "4d2c0f50-0000-4000-8000-000000000006",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "4d2c0f50-0000-4000-8000-000000000007",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "4d2c0f50-0000-4000-8000-000000000008",
);
const SLO_ID_1: ObjectID = new ObjectID("4d2c0f50-0000-4000-8000-000000000009");
const SLO_ID_2: ObjectID = new ObjectID("4d2c0f50-0000-4000-8000-000000000010");
const SLO_ID_3: ObjectID = new ObjectID("4d2c0f50-0000-4000-8000-000000000011");

const FIX_SHA: string = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";
const FINGERPRINT: string = "fp-checkout-original";
const MERGED_AT: Date = new Date("2026-11-10T10:00:00.000Z");
const HOUR: number = 60 * 60 * 1000;
const MINUTE: number = 60 * 1000;
const GRACE: number = 10 * MINUTE;
const DEPLOYED_AT: Date = new Date(MERGED_AT.getTime() + 2 * HOUR);
const NOW_24H: Date = new Date(DEPLOYED_AT.getTime() + GRACE + 24 * HOUR);

function stats(overrides: Partial<ChangeWindowStats> = {}): ChangeWindowStats {
  return {
    durationMinutes: 1440,
    spanCount: 2000,
    errorSpanCount: 4,
    p99Ms: 200,
    exceptionCount: 5,
    ...overrides,
  };
}

function healthySignals(
  overrides: Partial<SideEffectGuardSignals> = {},
): SideEffectGuardSignals {
  return {
    before: stats(),
    after: stats(),
    newExceptionTypes: [],
    version: "2.3.2",
    sloBurns: [
      {
        sloId: SLO_ID_1.toString(),
        sloName: "Checkout Availability",
        burnRateBefore: 0.2,
        burnRateAfter: 0.3,
        samplesBefore: 100,
        samplesAfter: 100,
      },
    ],
    ...overrides,
  };
}

function verifiedVerdict(
  summary: string = "No occurrence in the 24 hours since version 2.3.2 shipped the fix; before the fix it happened 21 times in 7 days.",
): FixProductionVerdict {
  return {
    status: FixProductionStatus.Verified,
    summary,
  };
}

function clickhouseAnswer(rows: Array<JSONObject>): never {
  return {
    json: () => {
      return Promise.resolve({ data: rows });
    },
  } as never;
}

function valuesOf(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("thresholds and formatting", () => {
  test("thresholds are pinned and reuse ChangeImpact thresholds directly", () => {
    expect(SIDE_EFFECT_GUARD_THRESHOLDS.changeImpact).toBe(
      CHANGE_IMPACT_THRESHOLDS,
    );
    expect(SIDE_EFFECT_GUARD_THRESHOLDS).toEqual({
      changeImpact: CHANGE_IMPACT_THRESHOLDS,
      minSloBurnRateAfter: 2,
      sloBurnRateRatio: 2,
      sloBurnRateMinIncrease: 1,
      maxComparisonWindowHours: 24,
      maxSlosChecked: 10,
      maxSloReasonsCited: 2,
      maxNewExceptionsRead: 10,
    });
  });

  test("formatBurnRate formats zero, sub-1x, fractional, and integer burn rates cleanly", () => {
    expect(formatBurnRate(0)).toBe("0x");
    expect(formatBurnRate(-3)).toBe("0x");
    expect(formatBurnRate(Number.NaN)).toBe("0x");
    expect(formatBurnRate(Number.POSITIVE_INFINITY)).toBe("0x");
    expect(formatBurnRate(0.2)).toBe("0.2x");
    expect(formatBurnRate(0.25)).toBe("0.25x");
    expect(formatBurnRate(1)).toBe("1x");
    expect(formatBurnRate(2)).toBe("2x");
    expect(formatBurnRate(3.5)).toBe("3.5x");
    expect(formatBurnRate(14.4)).toBe("14.4x");
    expect(formatBurnRate(15.0)).toBe("15x");
  });
});

describe("computeGuardWindows", () => {
  test("computes symmetric 24h windows right after rollout grace", () => {
    const windows: SideEffectGuardWindows = computeGuardWindows({
      shipped: { deployedAt: DEPLOYED_AT, deployedVersion: "2.3.2" },
      now: NOW_24H,
    });

    expect(windows.beforeStart).toEqual(
      new Date(DEPLOYED_AT.getTime() - 24 * HOUR),
    );
    expect(windows.beforeEnd).toEqual(DEPLOYED_AT);
    expect(windows.afterStart).toEqual(new Date(DEPLOYED_AT.getTime() + GRACE));
    expect(windows.afterEnd).toEqual(NOW_24H);
    expect(windows.durationMinutes).toBe(24 * 60);
    expect(windows.newExceptionFirstSeenFrom).toEqual(
      new Date(DEPLOYED_AT.getTime() - NEW_EXCEPTION_LEAD_MINUTES * MINUTE),
    );
    expect(windows.newExceptionFirstSeenTo).toEqual(NOW_24H);
  });

  test("caps before/after windows at 24h on multi-day watches while keeping full new-exception lookahead", () => {
    const now5Days: Date = new Date(
      DEPLOYED_AT.getTime() + GRACE + 5 * 24 * HOUR,
    );
    const windows: SideEffectGuardWindows = computeGuardWindows({
      shipped: { deployedAt: DEPLOYED_AT, deployedVersion: "2.3.2" },
      now: now5Days,
    });

    expect(windows.durationMinutes).toBe(24 * 60);
    expect(windows.beforeStart).toEqual(
      new Date(DEPLOYED_AT.getTime() - 24 * HOUR),
    );
    expect(windows.afterEnd).toEqual(
      new Date(DEPLOYED_AT.getTime() + GRACE + 24 * HOUR),
    );
    expect(windows.newExceptionFirstSeenTo).toEqual(now5Days);
  });

  test("shrinks symmetrically on shorter post-grace windows and returns 0 during grace", () => {
    const now40m: Date = new Date(DEPLOYED_AT.getTime() + 40 * MINUTE);
    const shortWindows: SideEffectGuardWindows = computeGuardWindows({
      shipped: { deployedAt: DEPLOYED_AT },
      now: now40m,
    });

    expect(shortWindows.durationMinutes).toBe(30);
    expect(shortWindows.beforeStart).toEqual(
      new Date(DEPLOYED_AT.getTime() - 30 * MINUTE),
    );
    expect(shortWindows.afterEnd).toEqual(now40m);

    const duringGrace: SideEffectGuardWindows = computeGuardWindows({
      shipped: { deployedAt: DEPLOYED_AT },
      now: new Date(DEPLOYED_AT.getTime() + 5 * MINUTE),
    });

    expect(duringGrace.durationMinutes).toBe(0);
  });
});

describe("pure side-effect verdict logic", () => {
  test("clean target fix + healthy service stays Verified", () => {
    const assessment: SideEffectGuardAssessment =
      assessSideEffects(healthySignals());
    const original: FixProductionVerdict = verifiedVerdict();
    const guarded: GuardedFixProductionVerdict = applySideEffectAssessment({
      verdict: original,
      assessment,
      deployLabel: "version 2.3.2",
    });

    expect(assessment.hasRegression).toBe(false);
    expect(assessment.reasons).toEqual([]);
    expect(assessment.changeImpact.verdict).toBe(ChangeImpactVerdict.NoStep);
    expect(guarded).toEqual(original);
    expect(guarded.sideEffectRegressed).toBeUndefined();
  });

  test("clean target fix + new exception type in deployed version downgrades to Regressed", () => {
    const assessment: SideEffectGuardAssessment = assessSideEffects(
      healthySignals({
        newExceptionTypes: [
          {
            exceptionType: "TypeError",
            message: "Cannot read properties of undefined",
            occurrenceCount: 12,
          },
          {
            exceptionType: "MinorNoiseError",
            message: "below threshold",
            occurrenceCount: 2,
          },
        ],
      }),
    );

    expect(assessment.hasRegression).toBe(true);
    expect(assessment.reasons).toEqual([
      '1 exception type first seen in "2.3.2": "TypeError" (x12)',
    ]);

    const guarded: GuardedFixProductionVerdict = applySideEffectAssessment({
      verdict: verifiedVerdict(),
      assessment,
      deployLabel: "version 2.3.2",
    });

    expect(guarded.status).toBe(FixProductionStatus.Regressed);
    expect(guarded.sideEffectRegressed).toBe(true);
    expect(guarded.summary).toContain("collateral side effects");
    expect(guarded.summary).toContain("version 2.3.2");
    expect(guarded.summary).toContain('"TypeError" (x12)');
    expect(guarded.summary).toContain("Target check passed:");
  });

  test("clean target fix + service-wide span error rate spike downgrades to Regressed", () => {
    const assessment: SideEffectGuardAssessment = assessSideEffects(
      healthySignals({
        before: stats({ spanCount: 1000, errorSpanCount: 2 }),
        after: stats({ spanCount: 1000, errorSpanCount: 64 }),
      }),
    );

    expect(assessment.hasRegression).toBe(true);
    expect(assessment.reasons).toEqual(["span error rate 0.2% → 6.4%"]);

    const guarded: GuardedFixProductionVerdict = applySideEffectAssessment({
      verdict: verifiedVerdict(),
      assessment,
      deployLabel: "version 2.3.2",
    });

    expect(guarded.status).toBe(FixProductionStatus.Regressed);
    expect(guarded.sideEffectRegressed).toBe(true);
    expect(guarded.summary).toContain("span error rate 0.2% → 6.4%");
  });

  test("clean target fix + service-wide p99 latency spike downgrades to Regressed", () => {
    const assessment: SideEffectGuardAssessment = assessSideEffects(
      healthySignals({
        before: stats({ p99Ms: 210 }),
        after: stats({ p99Ms: 1900 }),
      }),
    );

    expect(assessment.hasRegression).toBe(true);
    expect(assessment.reasons).toEqual(["p99 latency 210 ms → 1.9 s"]);

    const guarded: GuardedFixProductionVerdict = applySideEffectAssessment({
      verdict: verifiedVerdict(),
      assessment,
      deployLabel: "version 2.3.2",
    });

    expect(guarded.status).toBe(FixProductionStatus.Regressed);
    expect(guarded.sideEffectRegressed).toBe(true);
    expect(guarded.summary).toContain("p99 latency 210 ms → 1.9 s");
  });

  test("clean target fix + service-wide exception rate spike downgrades to Regressed", () => {
    const assessment: SideEffectGuardAssessment = assessSideEffects(
      healthySignals({
        before: stats({ durationMinutes: 30, exceptionCount: 30 }),
        after: stats({ durationMinutes: 30, exceptionCount: 120 }),
      }),
    );

    expect(assessment.hasRegression).toBe(true);
    expect(assessment.reasons).toEqual(["exceptions 1/min → 4/min"]);
  });

  test("clean target fix + SLO error-budget burn spike downgrades to Regressed", () => {
    const assessment: SideEffectGuardAssessment = assessSideEffects(
      healthySignals({
        sloBurns: [
          {
            sloId: SLO_ID_1.toString(),
            sloName: "Checkout Availability",
            burnRateBefore: 0.2,
            burnRateAfter: 4.5,
            samplesBefore: 120,
            samplesAfter: 120,
          },
        ],
      }),
    );

    expect(assessment.hasRegression).toBe(true);
    expect(assessment.regressedSlos).toHaveLength(1);
    expect(assessment.reasons).toEqual([
      'SLO "Checkout Availability" error-budget burn 0.2x → 4.5x',
    ]);

    const guarded: GuardedFixProductionVerdict = applySideEffectAssessment({
      verdict: verifiedVerdict(),
      assessment,
      deployLabel: "version 2.3.2",
    });

    expect(guarded.status).toBe(FixProductionStatus.Regressed);
    expect(guarded.sideEffectRegressed).toBe(true);
    expect(guarded.summary).toContain(
      'SLO "Checkout Availability" error-budget burn 0.2x → 4.5x',
    );
  });

  test("SLO burn spike boundaries reject noise, pre-existing burn, and missing history", () => {
    // Exact boundary passes as spike (0x -> 2x).
    expect(
      isSloBurnSpike({
        sloId: "1",
        sloName: "API",
        burnRateBefore: 0,
        burnRateAfter: 2,
      }),
    ).toBe(true);

    // Below minSloBurnRateAfter (1.9x < 2x).
    expect(
      isSloBurnSpike({
        sloId: "1",
        sloName: "API",
        burnRateBefore: 0,
        burnRateAfter: 1.9,
      }),
    ).toBe(false);

    // Below 2x ratio (1.5x -> 2.5x).
    expect(
      isSloBurnSpike({
        sloId: "1",
        sloName: "API",
        burnRateBefore: 1.5,
        burnRateAfter: 2.5,
      }),
    ).toBe(false);

    // Already burning before deploy (4x -> 6x is 1.5x < 2x).
    expect(
      isSloBurnSpike({
        sloId: "1",
        sloName: "API",
        burnRateBefore: 4,
        burnRateAfter: 6,
      }),
    ).toBe(false);

    // Missing history on either side never false-fails.
    expect(
      isSloBurnSpike({
        sloId: "1",
        sloName: "API",
        burnRateBefore: null,
        burnRateAfter: 10,
      }),
    ).toBe(false);
    expect(
      isSloBurnSpike({
        sloId: "1",
        sloName: "API",
        burnRateBefore: 0.1,
        burnRateAfter: null,
      }),
    ).toBe(false);
    expect(
      isSloBurnSpike({
        sloId: "1",
        sloName: "API",
        burnRateBefore: 0.1,
        burnRateAfter: 10,
        samplesBefore: 0,
        samplesAfter: 50,
      }),
    ).toBe(false);
    expect(
      isSloBurnSpike({
        sloId: "1",
        sloName: "API",
        burnRateBefore: 0.1,
        burnRateAfter: 10,
        samplesBefore: 50,
        samplesAfter: 0,
      }),
    ).toBe(false);
    expect(
      isSloBurnSpike({
        sloId: "1",
        sloName: "API",
        burnRateBefore: Number.NaN,
        burnRateAfter: 5,
      }),
    ).toBe(false);
  });

  test("multiple SLO burn spikes are ordered worst-first, capped, and untrusted names stay single-line", () => {
    const assessment: SideEffectGuardAssessment = assessSideEffects({
      sloBurns: [
        {
          sloId: SLO_ID_1.toString(),
          sloName: "Small Spike",
          burnRateBefore: 0.5,
          burnRateAfter: 3,
        },
        {
          sloId: SLO_ID_2.toString(),
          sloName: 'Checkout\n\n"Injected" SLO',
          burnRateBefore: 0.1,
          burnRateAfter: 14.4,
        },
        {
          sloId: SLO_ID_3.toString(),
          sloName: "Medium Spike",
          burnRateBefore: 0.2,
          burnRateAfter: 6,
        },
      ],
    });

    expect(assessment.hasRegression).toBe(true);
    expect(
      assessment.regressedSlos.map((s: SloBurnComparison) => {
        return s.sloId;
      }),
    ).toEqual([SLO_ID_2.toString(), SLO_ID_3.toString(), SLO_ID_1.toString()]);
    expect(assessment.reasons).toEqual([
      'SLO "Checkout \\"Injected\\" SLO" error-budget burn 0.1x → 14.4x',
      'SLO "Medium Spike" error-budget burn 0.2x → 6x',
      "1 additional SLO burning faster",
    ]);
    for (const reason of assessment.reasons) {
      expect(reason).not.toContain("\n");
    }
  });

  test("insufficient service spans or missing telemetry does NOT false-fail (stays Verified)", () => {
    // Too few spans in before window.
    expect(
      assessSideEffects({
        before: stats({ spanCount: 49, errorSpanCount: 0, p99Ms: 50 }),
        after: stats({ spanCount: 1000, errorSpanCount: 500, p99Ms: 5000 }),
      }).hasRegression,
    ).toBe(false);

    // Too few spans in after window.
    expect(
      assessSideEffects({
        before: stats({ spanCount: 1000, errorSpanCount: 0, p99Ms: 50 }),
        after: stats({ spanCount: 49, errorSpanCount: 40, p99Ms: 5000 }),
      }).hasRegression,
    ).toBe(false);

    // Completely missing telemetry.
    expect(assessSideEffects({}).hasRegression).toBe(false);

    // After window shorter than minAfterWindowMinutes.
    expect(
      assessSideEffects({
        before: stats({ spanCount: 1000, errorSpanCount: 0 }),
        after: stats({
          durationMinutes: 1,
          spanCount: 1000,
          errorSpanCount: 500,
        }),
      }).hasRegression,
    ).toBe(false);
  });

  test("new exception types and SLO burn spikes still trigger even when span counts are thin", () => {
    const assessment: SideEffectGuardAssessment = assessSideEffects({
      before: stats({ spanCount: 10, errorSpanCount: 0 }),
      after: stats({ spanCount: 10, errorSpanCount: 5 }),
      version: "2.3.2",
      newExceptionTypes: [
        { exceptionType: "ReferenceError", message: "bad", occurrenceCount: 4 },
      ],
      sloBurns: [
        {
          sloId: SLO_ID_1.toString(),
          sloName: "Uptime SLO",
          burnRateBefore: 0,
          burnRateAfter: 5,
        },
      ],
    });

    expect(assessment.hasRegression).toBe(true);
    expect(assessment.reasons).toEqual([
      '1 exception type first seen in "2.3.2": "ReferenceError" (x4)',
      'SLO "Uptime SLO" error-budget burn 0x → 5x',
    ]);
  });

  test("summary stays within MAX_PRODUCTION_SUMMARY_LENGTH and prioritizes collateral reasons", () => {
    const assessment: SideEffectGuardAssessment = assessSideEffects(
      healthySignals({
        before: stats({ spanCount: 1000, errorSpanCount: 1, p99Ms: 100 }),
        after: stats({ spanCount: 1000, errorSpanCount: 80, p99Ms: 2500 }),
        newExceptionTypes: [
          { exceptionType: "TypeError", message: "boom", occurrenceCount: 25 },
        ],
      }),
    );

    const guarded: GuardedFixProductionVerdict = applySideEffectAssessment({
      verdict: verifiedVerdict("A".repeat(450)),
      assessment,
      deployLabel: "version 2.3.2",
    });

    expect(guarded.status).toBe(FixProductionStatus.Regressed);
    expect(guarded.summary.length).toBeLessThanOrEqual(
      MAX_PRODUCTION_SUMMARY_LENGTH,
    );
    expect(guarded.summary).toContain("span error rate 0.1% → 8%");
    expect(guarded.summary).toContain("p99 latency 100 ms → 2.5 s");
    expect(guarded.summary).toContain('"TypeError" (x25)');
  });

  test("never modifies Watching, Regressed, Unverifiable, or AwaitingDeploy verdicts", () => {
    const regressedAssessment: SideEffectGuardAssessment = assessSideEffects(
      healthySignals({
        before: stats({ spanCount: 1000, errorSpanCount: 1 }),
        after: stats({ spanCount: 1000, errorSpanCount: 100 }),
      }),
    );
    expect(regressedAssessment.hasRegression).toBe(true);

    for (const status of [
      FixProductionStatus.Watching,
      FixProductionStatus.Regressed,
      FixProductionStatus.Unverifiable,
      FixProductionStatus.AwaitingDeploy,
    ]) {
      const original: FixProductionVerdict = {
        status,
        summary: `original ${status}`,
      };
      const result: GuardedFixProductionVerdict = applySideEffectAssessment({
        verdict: original,
        assessment: regressedAssessment,
        deployLabel: "version 2.3.2",
      });

      expect(result).toEqual(original);
      expect(result.sideEffectRegressed).toBeUndefined();
    }
  });
});

describe("SQL statement builders and server readers", () => {
  beforeEach(() => {
    for (const level of ["debug", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined;
      });
    }
  });

  test("buildServiceExceptionCountStatement pins project, service, retention, half-open window, and throw timeout", () => {
    const start: Date = new Date("2026-11-09T12:00:00.000Z");
    const end: Date = new Date("2026-11-10T12:00:00.000Z");
    const statement: Statement =
      FixProductionSideEffectGuard.buildServiceExceptionCountStatement({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        start,
        end,
      });

    expect(statement.query).toContain("SELECT count() AS cnt FROM");
    expect(statement.query).toContain("WHERE projectId =");
    expect(statement.query).toContain("AND time >=");
    expect(statement.query).toContain("AND time <");
    expect(statement.query).toContain("AND retentionDate >= now()");
    expect(statement.query).toContain("AND primaryEntityId =");
    expect(statement.query).toContain(
      `max_execution_time = ${FIX_TELEMETRY_READ_SECONDS}`,
    );
    expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
    expect(valuesOf(statement)).toContain(AnalyticsTableName.ExceptionInstance);
    expect(JSON.stringify(valuesOf(statement))).toContain(
      PROJECT_ID.toString(),
    );
    expect(JSON.stringify(valuesOf(statement))).toContain(
      SERVICE_ID.toString(),
    );
  });

  test("buildSloBurnComparisonStatement dedupes ReplacingMergeTree rows and scopes before/after windows", () => {
    const windows: SideEffectGuardWindows = computeGuardWindows({
      shipped: { deployedAt: DEPLOYED_AT, deployedVersion: "2.3.2" },
      now: NOW_24H,
    });
    const statement: Statement =
      FixProductionSideEffectGuard.buildSloBurnComparisonStatement({
        projectId: PROJECT_ID,
        sloIds: [SLO_ID_1, SLO_ID_2],
        windows,
      });

    expect(statement.query).toContain("argMax(value, version) AS val");
    expect(statement.query).toContain("GROUP BY sloId, bucketStart");
    expect(statement.query).toContain("avgIf(val,");
    expect(statement.query).toContain("countIf(");
    expect(statement.query).toContain("WHERE projectId =");
    expect(statement.query).toContain("AND sloId IN (");
    expect(statement.query).toContain("AND metricName =");
    expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
    expect(valuesOf(statement)).toContain(AnalyticsTableName.SloHistory);
    expect(valuesOf(statement)).toContain(SloHistoryMetricName.BurnRate);
    expect(JSON.stringify(valuesOf(statement))).toContain(
      PROJECT_ID.toString(),
    );
    expect(JSON.stringify(valuesOf(statement))).toContain(SLO_ID_1.toString());
    expect(JSON.stringify(valuesOf(statement))).toContain(SLO_ID_2.toString());
  });

  test("readWindowStatsPair combines facet counts, latency profile, and exception counts; zeroes p99 if either side is partial", async () => {
    const windows: SideEffectGuardWindows = computeGuardWindows({
      shipped: { deployedAt: DEPLOYED_AT },
      now: NOW_24H,
    });

    jest
      .spyOn(TraceAggregationService, "getResourceFacetCounts")
      .mockResolvedValueOnce({
        serviceCounts: new Map([[SERVICE_ID.toString(), 500]]),
        statusCounts: new Map([
          [String(SpanStatus.Ok), 498],
          [String(SpanStatus.Error), 2],
        ]),
      })
      .mockResolvedValueOnce({
        serviceCounts: new Map([[SERVICE_ID.toString(), 600]]),
        statusCounts: new Map([
          [String(SpanStatus.Ok), 540],
          [String(SpanStatus.Error), 60],
        ]),
      });

    jest
      .spyOn(TraceAggregationService, "getServiceLatencyProfile")
      .mockResolvedValueOnce({
        isPartial: true,
        rows: [
          {
            primaryEntityId: SERVICE_ID.toString(),
            count: 500,
            p99DurationMs: 120,
          },
        ],
      })
      .mockResolvedValueOnce({
        isPartial: false,
        rows: [
          {
            primaryEntityId: SERVICE_ID.toString(),
            count: 600,
            p99DurationMs: 1800,
          },
        ],
      });

    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValueOnce(clickhouseAnswer([{ cnt: "4" }]))
      .mockResolvedValueOnce(clickhouseAnswer([{ cnt: "6" }]));

    const pair: {
      before?: ChangeWindowStats | undefined;
      after?: ChangeWindowStats | undefined;
    } = await FixProductionSideEffectGuard.readWindowStatsPair({
      projectId: PROJECT_ID,
      serviceId: SERVICE_ID,
      windows,
    });

    expect(pair.before).toEqual({
      durationMinutes: 1440,
      spanCount: 500,
      errorSpanCount: 2,
      // Zeroed on both sides because beforeLatency.isPartial was true!
      p99Ms: 0,
      exceptionCount: 4,
    });
    expect(pair.after).toEqual({
      durationMinutes: 1440,
      spanCount: 600,
      errorSpanCount: 60,
      p99Ms: 0,
      exceptionCount: 6,
    });

    // Span error rate regression is still detected, but partial p99 is not falsely blamed.
    const assessment: SideEffectGuardAssessment = assessSideEffects({
      before: pair.before,
      after: pair.after,
    });
    expect(assessment.reasons).toEqual(["span error rate 0.4% → 10%"]);
  });

  test("readWindowStatsPair preserves p99 when both latency profiles are non-partial and fails open on exception-count query error", async () => {
    const windows: SideEffectGuardWindows = computeGuardWindows({
      shipped: { deployedAt: DEPLOYED_AT },
      now: NOW_24H,
    });

    jest
      .spyOn(TraceAggregationService, "getResourceFacetCounts")
      .mockResolvedValue({
        serviceCounts: new Map([[SERVICE_ID.toString(), 500]]),
        statusCounts: new Map([
          [String(SpanStatus.Ok), 499],
          [String(SpanStatus.Error), 1],
        ]),
      });

    jest
      .spyOn(TraceAggregationService, "getServiceLatencyProfile")
      .mockResolvedValueOnce({
        isPartial: false,
        rows: [
          {
            primaryEntityId: SERVICE_ID.toString(),
            count: 500,
            p99DurationMs: 200,
          },
        ],
      })
      .mockResolvedValueOnce({
        isPartial: false,
        rows: [
          {
            primaryEntityId: SERVICE_ID.toString(),
            count: 500,
            p99DurationMs: 1200,
          },
        ],
      });

    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockRejectedValue(new Error("ExceptionInstance ClickHouse timeout"));

    const pair: {
      before?: ChangeWindowStats | undefined;
      after?: ChangeWindowStats | undefined;
    } = await FixProductionSideEffectGuard.readWindowStatsPair({
      projectId: PROJECT_ID,
      serviceId: SERVICE_ID,
      windows,
    });

    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("service-wide exception counts"),
    );
    expect(pair.before?.p99Ms).toBe(200);
    expect(pair.after?.p99Ms).toBe(1200);
    expect(pair.before?.exceptionCount).toBe(0);
    expect(pair.after?.exceptionCount).toBe(0);

    const assessment: SideEffectGuardAssessment = assessSideEffects({
      before: pair.before,
      after: pair.after,
    });
    expect(assessment.reasons).toEqual(["p99 latency 200 ms → 1.2 s"]);
  });

  test("readSloBurnComparisons skips ClickHouse when no enabled SLOs match and enforces maxSlosChecked cap", async () => {
    const windows: SideEffectGuardWindows = computeGuardWindows({
      shipped: { deployedAt: DEPLOYED_AT },
      now: NOW_24H,
    });

    const findSlosSpy: SpyInstance<typeof ServiceLevelObjectiveService.findBy> =
      jest
        .spyOn(ServiceLevelObjectiveService, "findBy")
        .mockResolvedValue([] as never);
    const sloHistorySpy: SpyInstance<typeof SloHistoryService.executeQuery> =
      jest
        .spyOn(SloHistoryService, "executeQuery")
        .mockResolvedValue(clickhouseAnswer([]));

    const empty: Array<SloBurnComparison> =
      await FixProductionSideEffectGuard.readSloBurnComparisons({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        windows,
      });

    expect(empty).toEqual([]);
    expect(sloHistorySpy).not.toHaveBeenCalled();

    // Now return 8 service SLOs + 8 distinct monitor SLOs -> capped at maxSlosChecked (10).
    const makeSlos: (prefix: string, count: number) => Array<JSONObject> = (
      prefix: string,
      count: number,
    ): Array<JSONObject> => {
      return Array.from({ length: count }, (_: unknown, idx: number) => {
        const id: ObjectID = new ObjectID(
          `4d2c0f50-0000-4000-8000-${prefix}${String(idx).padStart(10, "0")}`,
        );
        return { id, _id: id.toString(), name: `SLO ${prefix}-${idx}` };
      });
    };

    findSlosSpy
      .mockResolvedValueOnce(makeSlos("10", 8) as never)
      .mockResolvedValueOnce(makeSlos("20", 8) as never);

    const capped: Array<SloBurnComparison> =
      await FixProductionSideEffectGuard.readSloBurnComparisons({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        monitorIds: [MONITOR_ID],
        windows,
      });

    expect(capped).toHaveLength(SIDE_EFFECT_GUARD_THRESHOLDS.maxSlosChecked);
    expect(sloHistorySpy).toHaveBeenCalledTimes(1);
  });

  test("guardVerdict uses commit SHA label and skips new-exception lookup when deployedVersion is absent", async () => {
    const newExcSpy: SpyInstance<
      typeof FixProductionSideEffectGuard.readNewExceptionTypes
    > = jest.spyOn(FixProductionSideEffectGuard, "readNewExceptionTypes");

    jest
      .spyOn(FixProductionSideEffectGuard, "readWindowStatsPair")
      .mockResolvedValue({
        before: stats({ spanCount: 1000, errorSpanCount: 2 }),
        after: stats({ spanCount: 1000, errorSpanCount: 80 }),
      });
    jest
      .spyOn(FixProductionSideEffectGuard, "readSloBurnComparisons")
      .mockResolvedValue([]);

    const guarded: GuardedFixProductionVerdict =
      await FixProductionSideEffectGuard.guardVerdict({
        verdict: verifiedVerdict(),
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        shipped: { deployedAt: DEPLOYED_AT, deployedCommitSha: FIX_SHA },
        now: NOW_24H,
      });

    expect(newExcSpy).not.toHaveBeenCalled();
    expect(guarded.status).toBe(FixProductionStatus.Regressed);
    expect(guarded.summary).toContain("commit 1a2b3c4");
    expect(guarded.summary).toContain("span error rate 0.2% → 8%");
  });

  test("readNewExceptionTypes excludes the target fix fingerprints and scopes to project + service + version", async () => {
    const findSpy: SpyInstance<typeof TelemetryExceptionService.findBy> = jest
      .spyOn(TelemetryExceptionService, "findBy")
      .mockResolvedValue([
        {
          exceptionType: "OriginalError",
          message: "already target",
          occuranceCount: 9,
          fingerprint: FINGERPRINT,
        },
        {
          exceptionType: "NewNullRefError",
          message: "introduced by fix",
          occuranceCount: 7,
          fingerprint: "fp-new-side-effect",
        },
      ] as never);

    const found: Array<NewExceptionType> =
      await FixProductionSideEffectGuard.readNewExceptionTypes({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        version: "2.3.2",
        firstSeenFrom: DEPLOYED_AT,
        firstSeenTo: NOW_24H,
        excludeFingerprints: [FINGERPRINT],
      });

    expect(findSpy).toHaveBeenCalledTimes(1);
    const query: JSONObject = (
      findSpy.mock.calls[0]![0] as unknown as JSONObject
    )["query"] as JSONObject;
    expect(query["projectId"]).toBe(PROJECT_ID);
    expect(query["primaryEntityId"]).toBe(SERVICE_ID);
    expect(query["firstSeenInRelease"]).toBe("2.3.2");

    expect(found).toEqual([
      {
        exceptionType: "NewNullRefError",
        message: "introduced by fix",
        occurrenceCount: 7,
      },
    ]);
  });

  test("readSloBurnComparisons deduplicates service & monitor SLOs, caps at maxSlosChecked, and parses string/NaN ClickHouse values", async () => {
    const windows: SideEffectGuardWindows = computeGuardWindows({
      shipped: { deployedAt: DEPLOYED_AT },
      now: NOW_24H,
    });

    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockResolvedValueOnce([
        { id: SLO_ID_1, _id: SLO_ID_1.toString(), name: "Checkout SLO" },
        { id: SLO_ID_2, _id: SLO_ID_2.toString(), name: "Latency SLO" },
      ] as never)
      .mockResolvedValueOnce([
        // Duplicate of SLO_ID_1 through monitor link.
        { id: SLO_ID_1, _id: SLO_ID_1.toString(), name: "Checkout SLO" },
        { id: SLO_ID_3, _id: SLO_ID_3.toString(), name: "New Empty SLO" },
      ] as never);

    jest.spyOn(SloHistoryService, "executeQuery").mockResolvedValue(
      clickhouseAnswer([
        {
          sloId: SLO_ID_1.toString(),
          beforeBurn: "0.25",
          beforeCnt: "100",
          afterBurn: "4.5",
          afterCnt: "100",
        },
        {
          sloId: SLO_ID_2.toString(),
          beforeBurn: "nan",
          beforeCnt: "0",
          afterBurn: "3.0",
          afterCnt: "50",
        },
      ]),
    );

    const comparisons: Array<SloBurnComparison> =
      await FixProductionSideEffectGuard.readSloBurnComparisons({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        monitorIds: [MONITOR_ID],
        windows,
      });

    expect(comparisons).toEqual([
      {
        sloId: SLO_ID_1.toString(),
        sloName: "Checkout SLO",
        burnRateBefore: 0.25,
        burnRateAfter: 4.5,
        samplesBefore: 100,
        samplesAfter: 100,
      },
      {
        sloId: SLO_ID_2.toString(),
        sloName: "Latency SLO",
        burnRateBefore: null,
        burnRateAfter: 3,
        samplesBefore: 0,
        samplesAfter: 50,
      },
      {
        sloId: SLO_ID_3.toString(),
        sloName: "New Empty SLO",
        burnRateBefore: null,
        burnRateAfter: null,
        samplesBefore: 0,
        samplesAfter: 0,
      },
    ]);

    const assessment: SideEffectGuardAssessment = assessSideEffects({
      sloBurns: comparisons,
    });
    expect(assessment.hasRegression).toBe(true);
    expect(assessment.reasons).toEqual([
      'SLO "Checkout SLO" error-budget burn 0.25x → 4.5x',
    ]);
  });

  test("guardVerdict is fail-safe when readSignals throws: logs warning and preserves Verified", async () => {
    jest
      .spyOn(FixProductionSideEffectGuard, "readSignals")
      .mockRejectedValue(new Error("ClickHouse timeout"));

    const original: FixProductionVerdict = verifiedVerdict();
    const guarded: GuardedFixProductionVerdict =
      await FixProductionSideEffectGuard.guardVerdict({
        verdict: original,
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        shipped: { deployedAt: DEPLOYED_AT, deployedVersion: "2.3.2" },
        now: NOW_24H,
      });

    expect(guarded).toEqual(original);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("side-effect guardrail failed"),
    );
  });

  test("guardVerdict skips all reads when verdict is not Verified or when neither serviceId nor monitorIds is set", async () => {
    const readSpy: SpyInstance<
      typeof FixProductionSideEffectGuard.readSignals
    > = jest.spyOn(FixProductionSideEffectGuard, "readSignals");

    await FixProductionSideEffectGuard.guardVerdict({
      verdict: { status: FixProductionStatus.Watching, summary: "watching" },
      projectId: PROJECT_ID,
      serviceId: SERVICE_ID,
      shipped: { deployedAt: DEPLOYED_AT, deployedVersion: "2.3.2" },
      now: NOW_24H,
    });
    await FixProductionSideEffectGuard.guardVerdict({
      verdict: verifiedVerdict(),
      projectId: PROJECT_ID,
      shipped: { deployedAt: DEPLOYED_AT, deployedVersion: "2.3.2" },
      now: NOW_24H,
    });

    expect(readSpy).not.toHaveBeenCalled();
  });

  test("one failing telemetry store logs warning while healthy signals still catch regressions", async () => {
    // Span store throws, SLO store throws, but new-exception store detects a TypeError.
    jest
      .spyOn(TraceAggregationService, "getResourceFacetCounts")
      .mockRejectedValue(new Error("Span store down"));
    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockRejectedValue(new Error("SLO read failed"));
    jest.spyOn(TelemetryExceptionService, "findBy").mockResolvedValue([
      {
        exceptionType: "TypeError",
        message: "bad null",
        occuranceCount: 15,
        fingerprint: "fp-side-effect",
      },
    ] as never);

    const guarded: GuardedFixProductionVerdict =
      await FixProductionSideEffectGuard.guardVerdict({
        verdict: verifiedVerdict(),
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        shipped: { deployedAt: DEPLOYED_AT, deployedVersion: "2.3.2" },
        now: NOW_24H,
      });

    expect(logger.warn).toHaveBeenCalledTimes(2);
    expect(guarded.status).toBe(FixProductionStatus.Regressed);
    expect(guarded.sideEffectRegressed).toBe(true);
    expect(guarded.summary).toContain('"TypeError" (x15)');
  });
});

describe("watch integration through FixProductionVerifier", () => {
  let updates: Array<JSONObject>;
  let insightUpdates: Array<JSONObject>;
  let exceptionUpdates: Array<JSONObject>;
  let incidentFeedNotes: Array<JSONObject>;
  let runRow: JSONObject | null;
  let insightRow: JSONObject | null;
  let exceptionRow: JSONObject | null;
  let readSignalsSpy: SpyInstance<
    typeof FixProductionSideEffectGuard.readSignals
  >;

  function runAt(hours: number): VerifierRun {
    return {
      now: new Date(DEPLOYED_AT.getTime() + GRACE + hours * HOUR),
      tokens: new Map<string, string | null>(),
      failedCompares: new Set<string>(),
    };
  }

  function makeWatchingFix(
    check: FixProductionCheck,
    baseline?: FixProductionBaseline,
    overrides: JSONObject = {},
  ): AIAgentTaskPullRequest {
    return {
      id: FIX_ID,
      _id: FIX_ID.toString(),
      projectId: PROJECT_ID,
      aiRunId: RUN_ID,
      createdAt: new Date(MERGED_AT.getTime() - 5 * HOUR),
      pullRequestState: PullRequestState.Merged,
      pullRequestNumber: 99,
      pullRequestUrl: URL.fromString(
        "https://github.com/acme/checkout/pull/99",
      ),
      mergeCommitSha: FIX_SHA,
      mergedAt: MERGED_AT,
      productionCheck: check,
      productionStatus: FixProductionStatus.Watching,
      productionStatusAt: DEPLOYED_AT,
      productionSummary: "still watching",
      deployedAt: DEPLOYED_AT,
      deployedVersion: "2.3.2",
      deployedCommitSha: FIX_SHA,
      ...(baseline
        ? { productionBaseline: baseline as unknown as JSONObject }
        : {}),
      repoOrganizationName: "acme",
      repoName: "checkout",
      ...overrides,
    } as unknown as AIAgentTaskPullRequest;
  }

  function lastVerdict(): JSONObject {
    const verdicts: Array<JSONObject> = updates
      .map((u: JSONObject): JSONObject => {
        return u["data"] as JSONObject;
      })
      .filter((d: JSONObject): boolean => {
        return d["productionStatus"] !== undefined;
      });

    expect(verdicts.length).toBeGreaterThan(0);
    return verdicts[verdicts.length - 1]!;
  }

  beforeEach(() => {
    updates = [];
    insightUpdates = [];
    exceptionUpdates = [];
    incidentFeedNotes = [];
    runRow = {
      _id: RUN_ID.toString(),
      id: RUN_ID,
      projectId: PROJECT_ID,
      triggeredByTelemetryExceptionId: EXCEPTION_ID,
      triggeredByAiInsightId: INSIGHT_ID,
    };
    insightRow = {
      _id: INSIGHT_ID.toString(),
      id: INSIGHT_ID,
      status: AIInsightStatus.FixOpened,
    };
    exceptionRow = {
      _id: EXCEPTION_ID.toString(),
      id: EXCEPTION_ID,
      projectId: PROJECT_ID,
      fingerprint: FINGERPRINT,
      primaryEntityId: SERVICE_ID,
      isResolved: true,
    };

    FixProductionVerifier.forgetCompares();

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW_24H);
    for (const level of ["debug", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined;
      });
    }
    jest.spyOn(AIRunService, "findOneById").mockImplementation((async () => {
      return runRow;
    }) as never);
    jest.spyOn(AIInsightService, "findOneBy").mockImplementation((async () => {
      return insightRow;
    }) as never);
    jest.spyOn(AIInsightService, "updateOneById").mockImplementation((async (
      data: JSONObject,
    ) => {
      insightUpdates.push(data);
    }) as never);
    jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockImplementation((async (data: JSONObject) => {
        updates.push(data);
      }) as never);
    jest
      .spyOn(TelemetryExceptionService, "findOneBy")
      .mockImplementation((async () => {
        return exceptionRow;
      }) as never);
    jest
      .spyOn(TelemetryExceptionService, "getGroupFingerprintsOf")
      .mockResolvedValue([FINGERPRINT]);
    jest
      .spyOn(TelemetryExceptionService, "updateOneById")
      .mockImplementation((async (data: JSONObject) => {
        exceptionUpdates.push(data);
      }) as never);
    jest.spyOn(ServiceService, "findOneBy").mockResolvedValue({
      _id: SERVICE_ID.toString(),
      id: SERVICE_ID,
      name: "checkout",
    } as never);
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([] as never);
    jest
      .spyOn(FixProductionTelemetry, "reportsVersion")
      .mockResolvedValue(true);
    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockImplementation((async (data: JSONObject) => {
        incidentFeedNotes.push(data);
      }) as never);

    readSignalsSpy = jest
      .spyOn(FixProductionSideEffectGuard, "readSignals")
      .mockResolvedValue(healthySignals());
  });

  test("Exception watch: downgrades Verified -> Regressed on new exception type and reopens exception & insight", async () => {
    jest
      .spyOn(ExceptionInstanceService, "countBy")
      .mockImplementation((async (data: { query: JSONObject }) => {
        // 0 since deploy (with release), 21 in baseline week (without release).
        return new PositiveNumber(data.query["release"] ? 0 : 21);
      }) as never);

    readSignalsSpy.mockResolvedValue(
      healthySignals({
        newExceptionTypes: [
          {
            exceptionType: "RangeError",
            message: "Invalid array length",
            occurrenceCount: 8,
          },
        ],
      }),
    );

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Exception),
      runAt(24),
    );

    expect(readSignalsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        excludeExceptionFingerprints: [FINGERPRINT],
      }),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(lastVerdict()["productionSummary"]).toContain('"RangeError" (x8)');
    expect(exceptionUpdates).toEqual([
      {
        id: EXCEPTION_ID,
        data: { isResolved: false, regressedAt: NOW_24H },
        props: { isRoot: true },
      },
    ]);
    expect(insightUpdates).toEqual([
      {
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.ActionRequired },
        props: { isRoot: true },
      },
    ]);
  });

  test("Exception watch: stays Verified when guardrail reports healthy service and resolves exception", async () => {
    exceptionRow!["isResolved"] = false;
    jest
      .spyOn(ExceptionInstanceService, "countBy")
      .mockImplementation((async (data: { query: JSONObject }) => {
        return new PositiveNumber(data.query["release"] ? 0 : 21);
      }) as never);

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Exception),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(exceptionUpdates).toEqual([
      {
        id: EXCEPTION_ID,
        data: { isResolved: true, markedAsResolvedAt: NOW_24H },
        props: { isRoot: true },
      },
    ]);
    expect(insightUpdates).toEqual([
      {
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.Resolved },
        props: { isRoot: true },
      },
    ]);
  });

  test("Exception watch: fails open when guardrail reader throws (logs warning, settles Verified)", async () => {
    jest
      .spyOn(ExceptionInstanceService, "countBy")
      .mockImplementation((async (data: { query: JSONObject }) => {
        return new PositiveNumber(data.query["release"] ? 0 : 21);
      }) as never);
    readSignalsSpy.mockRejectedValue(new Error("Telemetry timeout"));

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Exception),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("side-effect guardrail failed"),
    );
  });

  test("OperationFailure watch (TraceFailingOperation): downgrades Verified -> Regressed on p99 latency spike and reopens insight", async () => {
    jest
      .spyOn(FixProductionTelemetry, "measureOperationFailure")
      .mockResolvedValue({ spanCount: 500, failedSpanCount: 2 });

    readSignalsSpy.mockResolvedValue(
      healthySignals({
        before: stats({ p99Ms: 250 }),
        after: stats({ p99Ms: 1400 }),
      }),
    );

    const baseline: FixProductionBaseline = {
      operationFailure: {
        serviceId: SERVICE_ID.toString(),
        spanName: "POST /checkout",
        insightId: INSIGHT_ID.toString(),
        spanCount: 1000,
        failedSpanCount: 120,
        from: new Date(MERGED_AT.getTime() - 7 * 24 * HOUR).toISOString(),
        to: MERGED_AT.toISOString(),
      },
    };

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Exception, baseline),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(lastVerdict()["productionSummary"]).toContain(
      "p99 latency 250 ms → 1.4 s",
    );
    expect(insightUpdates).toEqual([
      {
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.ActionRequired },
        props: { isRoot: true },
      },
    ]);
  });

  test("MissingStackTrace watch (ExceptionMissingStackTrace): downgrades Verified -> Regressed on span error spike and reopens insight", async () => {
    jest
      .spyOn(FixProductionTelemetry, "measureServiceStackTraces")
      .mockResolvedValue({ totalCount: 40, withStackTraceCount: 40 });

    readSignalsSpy.mockResolvedValue(
      healthySignals({
        before: stats({ spanCount: 1000, errorSpanCount: 5 }),
        after: stats({ spanCount: 1000, errorSpanCount: 70 }),
      }),
    );

    const baseline: FixProductionBaseline = {
      missingStackTrace: {
        serviceId: SERVICE_ID.toString(),
        insightId: INSIGHT_ID.toString(),
        totalCount: 50,
        withStackTraceCount: 0,
        from: new Date(MERGED_AT.getTime() - 7 * 24 * HOUR).toISOString(),
        to: MERGED_AT.toISOString(),
      },
    };

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Exception, baseline),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(lastVerdict()["productionSummary"]).toContain(
      "span error rate 0.5% → 7%",
    );
    expect(insightUpdates).toEqual([
      {
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.ActionRequired },
        props: { isRoot: true },
      },
    ]);
  });

  test("PerformanceFixWatch: downgrades Verified -> Regressed on service-wide span error spike and reopens insight", async () => {
    jest
      .spyOn(FixProductionTelemetry, "measureLatency")
      .mockResolvedValue({ spanCount: 600, p99Ms: 500 });

    readSignalsSpy.mockResolvedValue(
      healthySignals({
        before: stats({ spanCount: 1000, errorSpanCount: 2 }),
        after: stats({ spanCount: 1000, errorSpanCount: 55 }),
      }),
    );

    const baseline: FixProductionBaseline = {
      performance: {
        serviceId: SERVICE_ID.toString(),
        spanName: "GET /orders",
        insightId: INSIGHT_ID.toString(),
        spanCount: 2000,
        p99Ms: 2400,
        from: new Date(MERGED_AT.getTime() - 7 * 24 * HOUR).toISOString(),
        to: MERGED_AT.toISOString(),
      },
    };

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Performance, baseline),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(lastVerdict()["productionSummary"]).toContain(
      "span error rate 0.2% → 5.5%",
    );
    expect(insightUpdates).toEqual([
      {
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.ActionRequired },
        props: { isRoot: true },
      },
    ]);
  });

  test("RecurrenceFixWatch: downgrades Verified -> Regressed on SLO burn spike and posts collateral regression note", async () => {
    runRow = {
      _id: RUN_ID.toString(),
      id: RUN_ID,
      projectId: PROJECT_ID,
      triggeredByIncidentId: INCIDENT_ID,
    };
    jest.spyOn(IncidentService, "findOneBy").mockResolvedValue({
      id: INCIDENT_ID,
      _id: INCIDENT_ID.toString(),
      incidentNumber: 42,
      incidentNumberWithPrefix: "INC-42",
      monitors: [
        { id: MONITOR_ID, _id: MONITOR_ID.toString(), name: "API Health" },
      ],
      services: [{ id: SERVICE_ID, _id: SERVICE_ID.toString() }],
    } as never);
    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockResolvedValue([ObjectID.generate()]);
    jest
      .spyOn(IncidentService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));

    readSignalsSpy.mockResolvedValue(
      healthySignals({
        sloBurns: [
          {
            sloId: SLO_ID_1.toString(),
            sloName: "API Availability",
            burnRateBefore: 0.1,
            burnRateAfter: 6.2,
            samplesBefore: 100,
            samplesAfter: 100,
          },
        ],
      }),
    );

    const baseline: FixProductionBaseline = {
      recurrence: {
        subjectKind: "incident",
        monitorIds: [MONITOR_ID.toString()],
        // 120 in 30 days = 4/day -> 24h quiet predicts 4 >= 3 -> target check is Verified.
        count: 120,
        from: new Date(MERGED_AT.getTime() - 30 * 24 * HOUR).toISOString(),
        to: MERGED_AT.toISOString(),
      },
    };

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Recurrence, baseline),
      runAt(24),
    );

    expect(readSignalsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        monitorIds: [MONITOR_ID],
      }),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(lastVerdict()["productionSummary"]).toContain(
      'SLO "API Availability" error-budget burn 0.1x → 6.2x',
    );
    expect(incidentFeedNotes).toHaveLength(1);
    expect(incidentFeedNotes[0]!["displayColor"]).toBe(Red500);
    expect(String(incidentFeedNotes[0]!["feedInfoInMarkdown"])).toContain(
      "caused collateral regressions in production",
    );
    expect(String(incidentFeedNotes[0]!["feedInfoInMarkdown"])).toContain(
      'SLO "API Availability" error-budget burn 0.1x → 6.2x',
    );
  });

  test("TelemetryFixWatch: downgrades Verified -> Regressed on new exception type, reopens insight, and posts note", async () => {
    runRow = {
      _id: RUN_ID.toString(),
      id: RUN_ID,
      projectId: PROJECT_ID,
      triggeredByIncidentId: INCIDENT_ID,
      triggeredByAiInsightId: INSIGHT_ID,
    };
    jest
      .spyOn(FixProductionTelemetry, "findTexts")
      .mockResolvedValue([
        { text: "checkout.validate_cart", kind: TelemetryArrivalKind.SpanName },
      ]);
    jest
      .spyOn(FixProductionTelemetry, "countSignals")
      .mockResolvedValue({ spans: 500, logs: 0 });

    readSignalsSpy.mockResolvedValue(
      healthySignals({
        newExceptionTypes: [
          {
            exceptionType: "TypeError",
            message: "span attribute serialize crash",
            occurrenceCount: 11,
          },
        ],
      }),
    );

    const baseline: FixProductionBaseline = {
      telemetry: {
        serviceId: SERVICE_ID.toString(),
        signals: [TelemetryFixSignal.Spans],
        candidates: ["checkout.validate_cart"],
        spanCount: 2000,
        logCount: 0,
        insightId: INSIGHT_ID.toString(),
        from: new Date(MERGED_AT.getTime() - 7 * 24 * HOUR).toISOString(),
        to: MERGED_AT.toISOString(),
      },
    };

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Telemetry, baseline),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(lastVerdict()["productionSummary"]).toContain('"TypeError" (x11)');
    expect(insightUpdates).toEqual([
      {
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.ActionRequired },
        props: { isRoot: true },
      },
    ]);
    expect(incidentFeedNotes).toHaveLength(1);
    expect(String(incidentFeedNotes[0]!["feedInfoInMarkdown"])).toContain(
      "telemetry fix caused collateral regressions in production",
    );
  });

  test("ProfileFixWatch: downgrades Verified -> Regressed on service-wide p99 spike and reopens ProfileHotspot insight", async () => {
    jest.spyOn(ProfileFixWatch, "measureFunction").mockResolvedValue({
      ownShare: 4,
      windowSampleCount: 1000,
      functionSampleCount: 40,
    });

    readSignalsSpy.mockResolvedValue(
      healthySignals({
        before: stats({ p99Ms: 180 }),
        after: stats({ p99Ms: 900 }),
      }),
    );

    const baseline: FixProductionBaseline = {
      profile: {
        serviceId: SERVICE_ID.toString(),
        functionName: "parseJsonPayload",
        fileName: "src/parser.ts",
        profileType: "cpu",
        category: "cpu",
        insightId: INSIGHT_ID.toString(),
        ownShare: 40,
        windowSampleCount: 1000,
        functionSampleCount: 400,
        from: new Date(MERGED_AT.getTime() - 7 * 24 * HOUR).toISOString(),
        to: MERGED_AT.toISOString(),
      },
    };

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Profile, baseline),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(lastVerdict()["productionSummary"]).toContain(
      "p99 latency 180 ms → 900 ms",
    );
    expect(insightUpdates).toEqual([
      {
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.ActionRequired },
        props: { isRoot: true },
      },
    ]);
  });

  test("LogFixWatch: downgrades Verified -> Regressed on new exception type and reopens LogErrorPattern insight", async () => {
    jest
      .spyOn(FixProductionTelemetry, "measureErrorLogs")
      .mockResolvedValue({ matchedCount: 0, totalCount: 0 });

    readSignalsSpy.mockResolvedValue(
      healthySignals({
        newExceptionTypes: [
          {
            exceptionType: "SyntaxError",
            message: "JSON circular structure in logger",
            occurrenceCount: 6,
          },
        ],
      }),
    );

    const baseline: FixProductionBaseline = {
      logPattern: {
        kind: LogPatternFixKind.ErrorPattern,
        serviceId: SERVICE_ID.toString(),
        insightId: INSIGHT_ID.toString(),
        pattern: "Connection reset by peer",
        searchText: "Connection reset",
        matchedCount: 140,
        totalCount: 140,
        from: new Date(MERGED_AT.getTime() - 7 * 24 * HOUR).toISOString(),
        to: MERGED_AT.toISOString(),
      },
    };

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.LogPattern, baseline),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(lastVerdict()["productionSummary"]).toContain('"SyntaxError" (x6)');
    expect(insightUpdates).toEqual([
      {
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.ActionRequired },
        props: { isRoot: true },
      },
    ]);
  });

  test("MetricFixWatch: downgrades Verified -> Regressed on SLO burn spike and reopens MetricHighCardinality insight", async () => {
    jest.spyOn(MetricAggregationService, "getMetricShapes").mockResolvedValue([
      {
        metricName: "http.server.duration",
        serviceId: SERVICE_ID.toString(),
        dataPointCount: 800,
      } as never,
    ]);
    jest
      .spyOn(MetricAggregationService, "getMetricAttributeCardinality")
      .mockResolvedValue([
        {
          key: "user_id",
          valueCount: 5,
        } as never,
      ]);

    readSignalsSpy.mockResolvedValue(
      healthySignals({
        sloBurns: [
          {
            sloId: SLO_ID_1.toString(),
            sloName: "Checkout Latency SLO",
            burnRateBefore: 0.3,
            burnRateAfter: 5.1,
            samplesBefore: 80,
            samplesAfter: 80,
          },
        ],
      }),
    );

    const baseline: FixProductionBaseline = {
      metricHealth: {
        kind: MetricHealthFixKind.HighCardinalityAttribute,
        serviceId: SERVICE_ID.toString(),
        insightId: INSIGHT_ID.toString(),
        metricName: "http.server.duration",
        attributeKey: "user_id",
        baselineValue: 500,
        sampleCount: 1000,
        from: new Date(MERGED_AT.getTime() - 24 * HOUR).toISOString(),
        to: MERGED_AT.toISOString(),
      },
    };

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.MetricHealth, baseline),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(lastVerdict()["productionSummary"]).toContain(
      'SLO "Checkout Latency SLO" error-budget burn 0.3x → 5.1x',
    );
    expect(insightUpdates).toEqual([
      {
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.ActionRequired },
        props: { isRoot: true },
      },
    ]);
  });

  test("RecurrenceFixWatch (Alert without linked service): monitor-only SLO burn spike downgrades to Regressed and posts alert feed note", async () => {
    const alertId: ObjectID = new ObjectID(
      "4d2c0f50-0000-4000-8000-000000000099",
    );
    const alertFeedNotes: Array<JSONObject> = [];

    runRow = {
      _id: RUN_ID.toString(),
      id: RUN_ID,
      projectId: PROJECT_ID,
      triggeredByAlertId: alertId,
    };
    jest.spyOn(AlertService, "findOneBy").mockResolvedValue({
      id: alertId,
      _id: alertId.toString(),
      alertNumber: 7,
      alertNumberWithPrefix: "ALT-7",
      monitor: {
        id: MONITOR_ID,
        _id: MONITOR_ID.toString(),
        name: "Checkout Monitor",
      },
    } as never);
    jest
      .spyOn(AlertStateService, "getUnresolvedAlertStateIds")
      .mockResolvedValue([ObjectID.generate()]);
    jest
      .spyOn(AlertService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockImplementation((async (data: JSONObject) => {
        alertFeedNotes.push(data);
      }) as never);

    readSignalsSpy.mockResolvedValue({
      sloBurns: [
        {
          sloId: SLO_ID_1.toString(),
          sloName: "Monitor Uptime SLO",
          burnRateBefore: 0,
          burnRateAfter: 4,
          samplesBefore: 50,
          samplesAfter: 50,
        },
      ],
    });

    const baseline: FixProductionBaseline = {
      recurrence: {
        subjectKind: "alert",
        monitorIds: [MONITOR_ID.toString()],
        count: 120,
        from: new Date(MERGED_AT.getTime() - 30 * 24 * HOUR).toISOString(),
        to: MERGED_AT.toISOString(),
      },
    };

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Recurrence, baseline),
      runAt(24),
    );

    expect(readSignalsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        serviceId: undefined,
        monitorIds: [MONITOR_ID],
      }),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(alertFeedNotes).toHaveLength(1);
    expect(alertFeedNotes[0]!["displayColor"]).toBe(Red500);
    expect(String(alertFeedNotes[0]!["feedInfoInMarkdown"])).toContain(
      "caused collateral regressions in production",
    );
  });

  test("target verdict Watching or Regressed skips side-effect telemetry reads completely", async () => {
    jest
      .spyOn(ExceptionInstanceService, "countBy")
      .mockImplementation((async (data: { query: JSONObject }) => {
        // 1 occurrence since deploy -> already Regressed.
        return new PositiveNumber(data.query["release"] ? 1 : 21);
      }) as never);

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Exception),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(readSignalsSpy).not.toHaveBeenCalled();

    // Watching (only 2 hours after deploy -> below 24h minWatchHours).
    updates = [];
    jest
      .spyOn(ExceptionInstanceService, "countBy")
      .mockImplementation((async (data: { query: JSONObject }) => {
        return new PositiveNumber(data.query["release"] ? 0 : 21);
      }) as never);

    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Exception),
      runAt(2),
    );

    expect(readSignalsSpy).not.toHaveBeenCalled();
  });
});
