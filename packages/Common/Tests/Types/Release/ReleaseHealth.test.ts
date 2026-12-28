import { describe, expect, test } from "@jest/globals";
import {
  ActiveVersionState,
  DEFAULT_DEGRADED_CRASH_FREE_REQUEST_RATE_THRESHOLD,
  DEFAULT_DEGRADED_CRASH_FREE_SESSION_RATE_THRESHOLD,
  DEFAULT_DEGRADED_NEW_EXCEPTION_THRESHOLD,
  DEFAULT_DEGRADED_UNHANDLED_EXCEPTION_THRESHOLD,
  DEFAULT_HEALTHY_ADOPTION_MIN_PERCENTAGE,
  RecentVersionEntry,
  ReleaseCrashFreeMetrics,
  ReleaseStatus,
  ReleaseStatusDerivation,
  VersionTransitionKind,
  VersionTransitionResult,
  computeAdoptionPercentage,
  computeCrashFreeRate,
  deriveReleaseStatus,
  detectRollbackTransition,
  parsePullRequestNumbersFromAttribute,
} from "../../../Types/Release/ReleaseHealth";

const MINUTE: number = 60 * 1000;
const DAY: number = 24 * 60 * 60 * 1000;
const T0: number = new Date("2026-10-19T10:00:00.000Z").getTime();

function healthyMetrics(
  overrides: Partial<ReleaseCrashFreeMetrics> = {},
): ReleaseCrashFreeMetrics {
  return {
    totalSessions: 500,
    crashedSessions: 1,
    crashFreeSessionRate: 99.8,
    totalRequests: 1000,
    errorRequests: 2,
    crashFreeRequestRate: 99.8,
    unhandledExceptionCount: 0,
    newExceptionCount: 0,
    ...overrides,
  };
}

describe("computeAdoptionPercentage", () => {
  test("computes rounded percentages across valid counts", () => {
    expect(computeAdoptionPercentage(0, 100)).toBe(0);
    expect(computeAdoptionPercentage(50, 100)).toBe(50);
    expect(computeAdoptionPercentage(100, 100)).toBe(100);
    expect(computeAdoptionPercentage(1, 3)).toBe(33.33);
    expect(computeAdoptionPercentage(2, 3)).toBe(66.67);
  });

  test("returns null when totalCount is zero, negative, or non-finite", () => {
    expect(computeAdoptionPercentage(0, 0)).toBeNull();
    expect(computeAdoptionPercentage(10, 0)).toBeNull();
    expect(computeAdoptionPercentage(5, -10)).toBeNull();
    expect(computeAdoptionPercentage(5, Number.NaN)).toBeNull();
    expect(computeAdoptionPercentage(Number.NaN, 10)).toBeNull();
    expect(computeAdoptionPercentage(5, Number.POSITIVE_INFINITY)).toBeNull();
  });

  test("clamps out-of-range release counts to [0, 100]", () => {
    expect(computeAdoptionPercentage(120, 100)).toBe(100);
    expect(computeAdoptionPercentage(-5, 100)).toBe(0);
  });
});

describe("computeCrashFreeRate", () => {
  test("computes crash-free rates accurately", () => {
    expect(computeCrashFreeRate(1000, 0)).toBe(100);
    expect(computeCrashFreeRate(1000, 5)).toBe(99.5);
    expect(computeCrashFreeRate(1000, 1000)).toBe(0);
    expect(computeCrashFreeRate(3, 1)).toBe(66.67);
  });

  test("returns null for zero-sample or non-finite inputs", () => {
    expect(computeCrashFreeRate(0, 0)).toBeNull();
    expect(computeCrashFreeRate(0, 3)).toBeNull();
    expect(computeCrashFreeRate(-1, 0)).toBeNull();
    expect(computeCrashFreeRate(Number.NaN, 0)).toBeNull();
    expect(computeCrashFreeRate(100, Number.NaN)).toBeNull();
  });

  test("clamps failedCount to [0, totalCount]", () => {
    expect(computeCrashFreeRate(100, 150)).toBe(0);
    expect(computeCrashFreeRate(100, -10)).toBe(100);
  });
});

describe("deriveReleaseStatus", () => {
  test("returns Healthy when adoption and crash-free rates meet thresholds", () => {
    const result: ReleaseStatusDerivation = deriveReleaseStatus({
      adoptionPercentage: DEFAULT_HEALTHY_ADOPTION_MIN_PERCENTAGE,
      crashFreeMetrics: healthyMetrics(),
      isRolledBack: false,
    });

    expect(result.status).toBe(ReleaseStatus.Healthy);
    expect(result.reasons).toHaveLength(1);
    expect(result.reasons[0]).toContain("90%");
  });

  test("returns RollingOut when no live telemetry traffic exists yet", () => {
    const result: ReleaseStatusDerivation = deriveReleaseStatus({
      adoptionPercentage: null,
      crashFreeMetrics: healthyMetrics({
        totalSessions: 0,
        crashedSessions: 0,
        crashFreeSessionRate: null,
        totalRequests: 0,
        errorRequests: 0,
        crashFreeRequestRate: null,
      }),
      isRolledBack: false,
    });

    expect(result.status).toBe(ReleaseStatus.RollingOut);
    expect(result.reasons[0]).toContain("No live telemetry traffic");
  });

  test("returns RollingOut when adoption is below threshold and health is good", () => {
    const result: ReleaseStatusDerivation = deriveReleaseStatus({
      adoptionPercentage: 42.5,
      crashFreeMetrics: healthyMetrics(),
      isRolledBack: false,
    });

    expect(result.status).toBe(ReleaseStatus.RollingOut);
    expect(result.reasons[0]).toContain("42.5%");
  });

  test("returns Degraded when crash-free session rate breaches threshold with enough samples", () => {
    const result: ReleaseStatusDerivation = deriveReleaseStatus({
      adoptionPercentage: 100,
      crashFreeMetrics: healthyMetrics({
        totalSessions: 100,
        crashedSessions: 5,
        crashFreeSessionRate: 95,
      }),
      isRolledBack: false,
    });

    expect(result.status).toBe(ReleaseStatus.Degraded);
    expect(result.reasons[0]).toContain("Crash-free session rate is 95%");
    expect(result.reasons[0]).toContain(
      String(DEFAULT_DEGRADED_CRASH_FREE_SESSION_RATE_THRESHOLD),
    );
  });

  test("does not degrade on tiny session/request sample counts below minimums", () => {
    const result: ReleaseStatusDerivation = deriveReleaseStatus({
      adoptionPercentage: 95,
      crashFreeMetrics: healthyMetrics({
        totalSessions: 2,
        crashedSessions: 1,
        crashFreeSessionRate: 50,
        totalRequests: 5,
        errorRequests: 2,
        crashFreeRequestRate: 60,
      }),
      isRolledBack: false,
    });

    expect(result.status).toBe(ReleaseStatus.Healthy);
  });

  test("marks a canary Degraded even when adoption is still low", () => {
    const result: ReleaseStatusDerivation = deriveReleaseStatus({
      adoptionPercentage: 10,
      crashFreeMetrics: healthyMetrics({
        totalRequests: 200,
        errorRequests: 15,
        crashFreeRequestRate: 92.5,
      }),
      isRolledBack: false,
    });

    expect(result.status).toBe(ReleaseStatus.Degraded);
    expect(result.reasons[0]).toContain("Crash-free request rate is 92.5%");
    expect(result.reasons[0]).toContain(
      String(DEFAULT_DEGRADED_CRASH_FREE_REQUEST_RATE_THRESHOLD),
    );
  });

  test("marks Degraded on unhandled exception and new exception thresholds and combines reasons", () => {
    const result: ReleaseStatusDerivation = deriveReleaseStatus({
      adoptionPercentage: 100,
      crashFreeMetrics: healthyMetrics({
        unhandledExceptionCount: DEFAULT_DEGRADED_UNHANDLED_EXCEPTION_THRESHOLD,
        newExceptionCount: DEFAULT_DEGRADED_NEW_EXCEPTION_THRESHOLD,
      }),
      isRolledBack: false,
    });

    expect(result.status).toBe(ReleaseStatus.Degraded);
    expect(result.reasons).toHaveLength(2);
    expect(result.reasons[0]).toContain("unhandled exception");
    expect(result.reasons[1]).toContain("new exception group");
  });

  test("RolledBack takes precedence over Degraded and Healthy", () => {
    const result: ReleaseStatusDerivation = deriveReleaseStatus({
      adoptionPercentage: 5,
      crashFreeMetrics: healthyMetrics({
        totalRequests: 500,
        errorRequests: 100,
        crashFreeRequestRate: 80,
      }),
      isRolledBack: true,
      rolledBackToVersion: "1.9.0",
    });

    expect(result.status).toBe(ReleaseStatus.RolledBack);
    expect(result.reasons[0]).toContain("rolled back to version 1.9.0");
    expect(result.reasons.length).toBeGreaterThanOrEqual(2);
  });

  test("respects custom threshold overrides", () => {
    const result: ReleaseStatusDerivation = deriveReleaseStatus({
      adoptionPercentage: 65,
      crashFreeMetrics: healthyMetrics({
        totalRequests: 100,
        errorRequests: 3,
        crashFreeRequestRate: 97,
      }),
      isRolledBack: false,
      thresholds: {
        healthyAdoptionMinPercentage: 60,
        degradedCrashFreeRequestRateThreshold: 95,
      },
    });

    expect(result.status).toBe(ReleaseStatus.Healthy);
  });
});

describe("detectRollbackTransition", () => {
  test("treats the first observation as baseline and does not emit an event", () => {
    const result: VersionTransitionResult = detectRollbackTransition({
      state: null,
      observedVersion: "v1.0.0",
      observedAtMs: T0,
    });

    expect(result.kind).toBe(VersionTransitionKind.Baseline);
    expect(result.shouldEmitEvent).toBe(false);
    expect(result.isRollback).toBe(false);
    expect(result.previousVersion).toBeNull();
    expect(result.nextState.activeVersion).toBe("v1.0.0");
    expect(result.nextState.sequence).toBe(1);
    expect(result.nextState.recentVersions).toHaveLength(1);
  });

  test("immediately emits Deploy for a brand-new version", () => {
    const baseline: ActiveVersionState = detectRollbackTransition({
      state: null,
      observedVersion: "v1.0.0",
      observedAtMs: T0,
    }).nextState;

    const deploy: VersionTransitionResult = detectRollbackTransition({
      state: baseline,
      observedVersion: "v2.0.0",
      observedAtMs: T0 + MINUTE,
    });

    expect(deploy.kind).toBe(VersionTransitionKind.Deploy);
    expect(deploy.shouldEmitEvent).toBe(true);
    expect(deploy.isRollback).toBe(false);
    expect(deploy.version).toBe("v2.0.0");
    expect(deploy.previousVersion).toBe("v1.0.0");
    expect(deploy.nextState.activeVersion).toBe("v2.0.0");
    expect(deploy.nextState.sequence).toBe(2);
  });

  test("suppresses rolling-deploy stragglers while active version is within silence window", () => {
    let state: ActiveVersionState = detectRollbackTransition({
      state: null,
      observedVersion: "v1.0.0",
      observedAtMs: T0,
    }).nextState;

    state = detectRollbackTransition({
      state,
      observedVersion: "v2.0.0",
      observedAtMs: T0 + MINUTE,
    }).nextState;

    // 10 straggler v1 sightings inside the 5-minute active silence window.
    for (let i: number = 1; i <= 10; i++) {
      const res: VersionTransitionResult = detectRollbackTransition({
        state,
        observedVersion: "v1.0.0",
        observedAtMs: T0 + MINUTE + i * 20_000,
      });

      expect(res.kind).toBe(VersionTransitionKind.None);
      expect(res.shouldEmitEvent).toBe(false);
      expect(res.isRollback).toBe(false);
      expect(res.nextState.activeVersion).toBe("v2.0.0");
      expect(res.nextState.candidate).toBeUndefined();
      state = res.nextState;
    }
  });

  test("detects rollback v1 -> v2 -> v1 after active silence window and consecutive observations", () => {
    let state: ActiveVersionState = detectRollbackTransition({
      state: null,
      observedVersion: "v1.0.0",
      observedAtMs: T0,
    }).nextState;

    state = detectRollbackTransition({
      state,
      observedVersion: "v2.0.0",
      observedAtMs: T0 + MINUTE,
    }).nextState;

    // v2 goes silent for 6 minutes (>= 5m silence window).
    const rollbackStart: number = T0 + 7 * MINUTE;

    const first: VersionTransitionResult = detectRollbackTransition({
      state,
      observedVersion: "v1.0.0",
      observedAtMs: rollbackStart,
    });
    expect(first.kind).toBe(VersionTransitionKind.PendingRollback);
    expect(first.shouldEmitEvent).toBe(false);
    expect(first.nextState.candidate?.observationCount).toBe(1);
    state = first.nextState;

    const second: VersionTransitionResult = detectRollbackTransition({
      state,
      observedVersion: "v1.0.0",
      observedAtMs: rollbackStart + 10_000,
    });
    expect(second.kind).toBe(VersionTransitionKind.PendingRollback);
    expect(second.shouldEmitEvent).toBe(false);
    expect(second.nextState.candidate?.observationCount).toBe(2);
    state = second.nextState;

    const third: VersionTransitionResult = detectRollbackTransition({
      state,
      observedVersion: "v1.0.0",
      observedAtMs: rollbackStart + 20_000,
    });
    expect(third.kind).toBe(VersionTransitionKind.Rollback);
    expect(third.shouldEmitEvent).toBe(true);
    expect(third.isRollback).toBe(true);
    expect(third.version).toBe("v1.0.0");
    expect(third.previousVersion).toBe("v2.0.0");
    expect(third.nextState.activeVersion).toBe("v1.0.0");
    expect(third.nextState.sequence).toBe(3);
    expect(third.nextState.candidate).toBeUndefined();
  });

  test("an active-version sighting cancels a pending rollback candidate", () => {
    let state: ActiveVersionState = detectRollbackTransition({
      state: null,
      observedVersion: "v1.0.0",
      observedAtMs: T0,
    }).nextState;

    state = detectRollbackTransition({
      state,
      observedVersion: "v2.0.0",
      observedAtMs: T0 + MINUTE,
    }).nextState;

    // Two v1 sightings after silence -> pending.
    state = detectRollbackTransition({
      state,
      observedVersion: "v1.0.0",
      observedAtMs: T0 + 8 * MINUTE,
    }).nextState;
    state = detectRollbackTransition({
      state,
      observedVersion: "v1.0.0",
      observedAtMs: T0 + 8 * MINUTE + 10_000,
    }).nextState;
    expect(state.candidate?.observationCount).toBe(2);

    // Active v2 reports again -> clears candidate and refreshes activeLastSeenAtMs.
    const heartbeat: VersionTransitionResult = detectRollbackTransition({
      state,
      observedVersion: "v2.0.0",
      observedAtMs: T0 + 8 * MINUTE + 20_000,
    });
    expect(heartbeat.kind).toBe(VersionTransitionKind.None);
    expect(heartbeat.nextState.candidate).toBeUndefined();
    expect(heartbeat.nextState.activeLastSeenAtMs).toBe(
      T0 + 8 * MINUTE + 20_000,
    );
  });

  test("treats returning to a newer version after a rollback as a roll-forward Deploy", () => {
    let state: ActiveVersionState = detectRollbackTransition({
      state: null,
      observedVersion: "v1.0.0",
      observedAtMs: T0,
    }).nextState;

    state = detectRollbackTransition({
      state,
      observedVersion: "v2.0.0",
      observedAtMs: T0 + MINUTE,
    }).nextState;

    // Roll back v2 -> v1.
    for (let i: number = 0; i < 3; i++) {
      state = detectRollbackTransition({
        state,
        observedVersion: "v1.0.0",
        observedAtMs: T0 + 7 * MINUTE + i * 10_000,
      }).nextState;
    }
    expect(state.activeVersion).toBe("v1.0.0");

    // Later roll forward v1 -> v2 (v2 has higher firstSequence than v1).
    let lastResult: VersionTransitionResult | null = null;
    for (let i: number = 0; i < 3; i++) {
      lastResult = detectRollbackTransition({
        state,
        observedVersion: "v2.0.0",
        observedAtMs: T0 + 20 * MINUTE + i * 10_000,
      });
      state = lastResult.nextState;
    }

    expect(lastResult?.kind).toBe(VersionTransitionKind.Deploy);
    expect(lastResult?.shouldEmitEvent).toBe(true);
    expect(lastResult?.isRollback).toBe(false);
    expect(lastResult?.version).toBe("v2.0.0");
    expect(lastResult?.previousVersion).toBe("v1.0.0");
  });

  test("enforces optional minConfirmationWindowMs before confirming rollback", () => {
    let state: ActiveVersionState = detectRollbackTransition({
      state: null,
      observedVersion: "v1",
      observedAtMs: T0,
    }).nextState;
    state = detectRollbackTransition({
      state,
      observedVersion: "v2",
      observedAtMs: T0 + MINUTE,
    }).nextState;

    const config: {
      minConfirmationWindowMs: number;
      minConsecutiveObservations: number;
    } = {
      minConfirmationWindowMs: 60_000,
      minConsecutiveObservations: 2,
    };

    const r1: VersionTransitionResult = detectRollbackTransition({
      state,
      observedVersion: "v1",
      observedAtMs: T0 + 10 * MINUTE,
      config,
    });
    expect(r1.kind).toBe(VersionTransitionKind.PendingRollback);
    state = r1.nextState;

    // 2nd sighting after 10s (< 60s confirmation span): still pending.
    const r2: VersionTransitionResult = detectRollbackTransition({
      state,
      observedVersion: "v1",
      observedAtMs: T0 + 10 * MINUTE + 10_000,
      config,
    });
    expect(r2.kind).toBe(VersionTransitionKind.PendingRollback);
    state = r2.nextState;

    // 3rd sighting at +65s (>= 60s confirmation span): confirms rollback.
    const r3: VersionTransitionResult = detectRollbackTransition({
      state,
      observedVersion: "v1",
      observedAtMs: T0 + 10 * MINUTE + 65_000,
      config,
    });
    expect(r3.kind).toBe(VersionTransitionKind.Rollback);
    expect(r3.isRollback).toBe(true);
  });

  test("forgets non-active versions past versionRetentionMs and bounds recentVersions", () => {
    let state: ActiveVersionState = detectRollbackTransition({
      state: null,
      observedVersion: "v1",
      observedAtMs: T0,
    }).nextState;

    state = detectRollbackTransition({
      state,
      observedVersion: "v2",
      observedAtMs: T0 + DAY,
    }).nextState;

    // 35 days later (> 30 day retention): v1 was forgotten, so it deploys immediately.
    const res: VersionTransitionResult = detectRollbackTransition({
      state,
      observedVersion: "v1",
      observedAtMs: T0 + 35 * DAY,
    });

    expect(res.kind).toBe(VersionTransitionKind.Deploy);
    expect(res.isRollback).toBe(false);
    expect(res.previousVersion).toBe("v2");

    // Cap recentVersions at maxRecentVersions while always keeping activeVersion.
    let boundedState: ActiveVersionState = res.nextState;
    for (let i: number = 3; i <= 15; i++) {
      boundedState = detectRollbackTransition({
        state: boundedState,
        observedVersion: `v${i}`,
        observedAtMs: T0 + 35 * DAY + i * 1000,
        config: { maxRecentVersions: 5 },
      }).nextState;
    }

    expect(boundedState.recentVersions.length).toBeLessThanOrEqual(5);
    expect(
      boundedState.recentVersions.some((entry: RecentVersionEntry) => {
        return entry.version === boundedState.activeVersion;
      }),
    ).toBe(true);
  });
});

describe("parsePullRequestNumbersFromAttribute", () => {
  test("parses single, comma-separated, and #-prefixed PR numbers deduplicated", () => {
    expect(parsePullRequestNumbersFromAttribute("42")).toEqual([42]);
    expect(parsePullRequestNumbersFromAttribute("42, 43, #44, 42")).toEqual([
      42, 43, 44,
    ]);
    expect(parsePullRequestNumbersFromAttribute("0, -5, abc")).toEqual([5]);
    expect(parsePullRequestNumbersFromAttribute(undefined)).toEqual([]);
    expect(parsePullRequestNumbersFromAttribute("")).toEqual([]);
  });

  test("caps parsed PR numbers", () => {
    const many: string = Array.from(
      { length: 30 },
      (_v: unknown, idx: number) => {
        return String(idx + 1);
      },
    ).join(",");

    expect(parsePullRequestNumbersFromAttribute(many, 5)).toEqual([
      1, 2, 3, 4, 5,
    ]);
  });
});
