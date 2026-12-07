import {
  COST_OPTIMIZATION_FIX_THRESHOLDS,
  CostOptimizationMeasure,
  CostReductionAssessment,
  ReliabilityGuardrailAssessment,
  computeCostReduction,
  computeRequiredReductionPercent,
  decideCostOptimizationBaseline,
  decideCostOptimizationVerdict,
  describeCostTarget,
  evaluateReliabilityGuardrails,
  minCostSamplesForKind,
} from "../../../../../Server/Utils/AI/CodeFix/CostOptimizationFixVerdict";
import {
  FixProductionVerdict,
  MAX_PRODUCTION_SUMMARY_LENGTH,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerdict";
import { CostOptimizationBaselineKind } from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import { describe, expect, test } from "@jest/globals";

const DEPLOYED_AT: Date = new Date("2026-10-10T10:00:00.000Z");
const HOUR_MS: number = 60 * 60 * 1000;
const GRACE_MS: number =
  COST_OPTIMIZATION_FIX_THRESHOLDS.rolloutGraceMinutes * 60 * 1000;

function afterDeployHours(hours: number): Date {
  return new Date(DEPLOYED_AT.getTime() + GRACE_MS + hours * HOUR_MS);
}

const GIB: number = 1024 * 1024 * 1024;

function k8sBaseline(
  overrides: Partial<CostOptimizationMeasure> = {},
): CostOptimizationMeasure {
  return {
    monthlyCostUsd: 400,
    cpuRequestCores: 2,
    memoryRequestBytes: 4 * GIB,
    costSampleCount: 48,
    oomKillCount: 0,
    cpuThrottlingPercent: 2,
    cpuThrottlingSamples: 100,
    p99LatencyMs: 120,
    latencySpanCount: 500,
    ...overrides,
  };
}

function k8sAfter(
  overrides: Partial<CostOptimizationMeasure> = {},
): CostOptimizationMeasure {
  return {
    monthlyCostUsd: 240, // 40% reduction
    cpuRequestCores: 1,
    memoryRequestBytes: 2 * GIB,
    costSampleCount: 24,
    oomKillCount: 0,
    cpuThrottlingPercent: 3,
    cpuThrottlingSamples: 80,
    p99LatencyMs: 125,
    latencySpanCount: 400,
    ...overrides,
  };
}

describe("computeRequiredReductionPercent", () => {
  test("defaults to 10% when expected savings is unknown or zero", () => {
    expect(computeRequiredReductionPercent(0)).toBe(10);
    expect(computeRequiredReductionPercent(-5)).toBe(10);
    expect(computeRequiredReductionPercent(Number.NaN)).toBe(10);
  });

  test("requires >=50% of expected savings above a 5% noise floor, capped at 10%", () => {
    // 6% expected -> half is 3%, clamped up to 5% noise floor.
    expect(computeRequiredReductionPercent(6)).toBe(5);
    // 14% expected -> half is 7%.
    expect(computeRequiredReductionPercent(14)).toBe(7);
    // 20% expected -> half is 10%.
    expect(computeRequiredReductionPercent(20)).toBe(10);
    // 50% expected -> 10% absolute reduction satisfies threshold.
    expect(computeRequiredReductionPercent(50)).toBe(10);
  });
});

describe("computeCostReduction", () => {
  test("prefers monthly USD cost basis when priced on both sides", () => {
    const res: CostReductionAssessment = computeCostReduction({
      baseline: k8sBaseline({ monthlyCostUsd: 500 }),
      sinceDeploy: k8sAfter({ monthlyCostUsd: 325 }),
      expectedSavingsPercent: 40,
    });

    expect(res.basis).toBe("cost");
    expect(res.reductionPercent).toBeCloseTo(35, 5);
    expect(res.isAchieved).toBe(true);
    expect(res.isUnchangedOrHigher).toBe(false);
    expect(res.detail).toContain("35%");
    expect(res.detail).toContain("$500/mo -> $325/mo");
  });

  test("falls back to Kubernetes request allocation when USD spend is unpriced", () => {
    const res: CostReductionAssessment = computeCostReduction({
      baseline: k8sBaseline({
        monthlyCostUsd: undefined,
        cpuRequestCores: 2,
        memoryRequestBytes: 4 * GIB,
      }),
      sinceDeploy: k8sAfter({
        monthlyCostUsd: undefined,
        cpuRequestCores: 1,
        memoryRequestBytes: 2 * GIB,
      }),
      expectedSavingsPercent: 50,
    });

    expect(res.basis).toBe("allocation");
    expect(res.reductionPercent).toBeCloseTo(50, 5);
    expect(res.isAchieved).toBe(true);
    expect(res.detail).toContain("CPU request 2 -> 1");
    expect(res.detail).toContain("memory request 4Gi -> 2Gi");
  });

  test("judges single-dimension right-sizing on the dimension that moved", () => {
    const res: CostReductionAssessment = computeCostReduction({
      baseline: k8sBaseline({
        monthlyCostUsd: undefined,
        cpuRequestCores: 2,
        memoryRequestBytes: 2 * GIB,
      }),
      sinceDeploy: k8sAfter({
        monthlyCostUsd: undefined,
        cpuRequestCores: 1,
        memoryRequestBytes: 2 * GIB, // untouched
      }),
      expectedSavingsPercent: 50,
    });

    expect(res.basis).toBe("allocation");
    expect(res.reductionPercent).toBeCloseTo(50, 5);
    expect(res.isAchieved).toBe(true);
  });

  test("detects flat or increased cost", () => {
    const flat: CostReductionAssessment = computeCostReduction({
      baseline: k8sBaseline({ monthlyCostUsd: 400 }),
      sinceDeploy: k8sAfter({ monthlyCostUsd: 400 }),
      expectedSavingsPercent: 30,
    });
    expect(flat.isAchieved).toBe(false);
    expect(flat.isUnchangedOrHigher).toBe(true);
    expect(flat.detail).toContain("stayed at $400/mo");

    const higher: CostReductionAssessment = computeCostReduction({
      baseline: k8sBaseline({ monthlyCostUsd: 400 }),
      sinceDeploy: k8sAfter({ monthlyCostUsd: 460 }),
      expectedSavingsPercent: 30,
    });
    expect(higher.isAchieved).toBe(false);
    expect(higher.isUnchangedOrHigher).toBe(true);
    expect(higher.reductionPercent).toBeCloseTo(-15, 5);
    expect(higher.detail).toContain("rose 15%");
  });

  test("returns basis=none when no comparable figures exist", () => {
    const res: CostReductionAssessment = computeCostReduction({
      baseline: { costSampleCount: 10, oomKillCount: 0 },
      sinceDeploy: { costSampleCount: 10, oomKillCount: 0 },
      expectedSavingsPercent: 25,
    });

    expect(res.basis).toBe("none");
    expect(res.isAchieved).toBe(false);
  });
});

describe("evaluateReliabilityGuardrails", () => {
  test("passes cleanly when OOMKills are 0 and throttling/p99 are stable", () => {
    const g: ReliabilityGuardrailAssessment = evaluateReliabilityGuardrails({
      baseline: k8sBaseline(),
      sinceDeploy: k8sAfter(),
    });

    expect(g.hasRegression).toBe(false);
    expect(g.oomKillRegressed).toBe(false);
    expect(g.cpuThrottlingRegressed).toBe(false);
    expect(g.p99LatencyRegressed).toBe(false);
    expect(g.reasons).toEqual([]);
  });

  test("flags any OOMKill when pre-merge baseline had 0", () => {
    const g: ReliabilityGuardrailAssessment = evaluateReliabilityGuardrails({
      baseline: k8sBaseline({ oomKillCount: 0 }),
      sinceDeploy: k8sAfter({ oomKillCount: 2 }),
    });

    expect(g.hasRegression).toBe(true);
    expect(g.oomKillRegressed).toBe(true);
    expect(g.reasons[0]).toContain("2 OOMKills observed after deploy");
  });

  test("flags OOMKill daily rate spike when baseline already had occasional OOMKills", () => {
    // Baseline: 1 OOMKill over 7 days (~0.14/day). Post-deploy: 1 OOMKill in 1 day (1/day -> 7x rate).
    const spiked: ReliabilityGuardrailAssessment =
      evaluateReliabilityGuardrails({
        baseline: k8sBaseline({ oomKillCount: 1 }),
        sinceDeploy: k8sAfter({ oomKillCount: 1 }),
        baselineWindowDays: 7,
        watchedMs: 24 * HOUR_MS,
      });
    expect(spiked.oomKillRegressed).toBe(true);

    // Baseline: 7 OOMKills over 7 days (1/day). Post-deploy: 1 OOMKill in 2 days (0.5/day -> improved).
    const lowerRate: ReliabilityGuardrailAssessment =
      evaluateReliabilityGuardrails({
        baseline: k8sBaseline({ oomKillCount: 7 }),
        sinceDeploy: k8sAfter({ oomKillCount: 1 }),
        baselineWindowDays: 7,
        watchedMs: 48 * HOUR_MS,
      });
    expect(lowerRate.oomKillRegressed).toBe(false);
  });

  test("flags CPU throttling spike above absolute, delta, and ratio floors", () => {
    const spiked: ReliabilityGuardrailAssessment =
      evaluateReliabilityGuardrails({
        baseline: k8sBaseline({ cpuThrottlingPercent: 4 }),
        sinceDeploy: k8sAfter({
          cpuThrottlingPercent: 18,
          cpuThrottlingSamples: 40,
        }),
      });

    expect(spiked.hasRegression).toBe(true);
    expect(spiked.cpuThrottlingRegressed).toBe(true);
    expect(spiked.reasons[0]).toContain("CPU throttling spiked from 4% to 18%");
  });

  test("flags severe CPU throttling even without a baseline reading", () => {
    const severe: ReliabilityGuardrailAssessment =
      evaluateReliabilityGuardrails({
        baseline: k8sBaseline({ cpuThrottlingPercent: undefined }),
        sinceDeploy: k8sAfter({
          cpuThrottlingPercent: 32,
          cpuThrottlingSamples: 20,
        }),
      });

    expect(severe.cpuThrottlingRegressed).toBe(true);
    expect(severe.reasons[0]).toContain("CPU throttling reached 32%");
  });

  test("does not false-fail on low throttling noise or too few throttling samples", () => {
    const lowNoise: ReliabilityGuardrailAssessment =
      evaluateReliabilityGuardrails({
        baseline: k8sBaseline({ cpuThrottlingPercent: 2 }),
        sinceDeploy: k8sAfter({
          cpuThrottlingPercent: 8, // < 10% floor
          cpuThrottlingSamples: 50,
        }),
      });
    expect(lowNoise.cpuThrottlingRegressed).toBe(false);

    const thinSamples: ReliabilityGuardrailAssessment =
      evaluateReliabilityGuardrails({
        baseline: k8sBaseline({ cpuThrottlingPercent: 2 }),
        sinceDeploy: k8sAfter({
          cpuThrottlingPercent: 40,
          cpuThrottlingSamples: 5, // < 10 samples
        }),
      });
    expect(thinSamples.cpuThrottlingRegressed).toBe(false);
  });

  test("flags p99 latency regression when ratio >= 1.25x and delta >= 50ms with >= 50 spans", () => {
    const regressed: ReliabilityGuardrailAssessment =
      evaluateReliabilityGuardrails({
        baseline: k8sBaseline({ p99LatencyMs: 200, latencySpanCount: 300 }),
        sinceDeploy: k8sAfter({ p99LatencyMs: 280, latencySpanCount: 150 }),
      });

    expect(regressed.hasRegression).toBe(true);
    expect(regressed.p99LatencyRegressed).toBe(true);
    expect(regressed.reasons[0]).toContain("p99 latency regressed");
    expect(regressed.reasons[0]).toContain("+40%");
  });

  test("does not false-fail on tiny millisecond latency jitter or thin span counts", () => {
    // 10ms -> 30ms is 3x, but only +20ms (< 50ms floor).
    const smallJitter: ReliabilityGuardrailAssessment =
      evaluateReliabilityGuardrails({
        baseline: k8sBaseline({ p99LatencyMs: 10, latencySpanCount: 300 }),
        sinceDeploy: k8sAfter({ p99LatencyMs: 30, latencySpanCount: 300 }),
      });
    expect(smallJitter.p99LatencyRegressed).toBe(false);

    // Too few post-deploy spans.
    const thinSpans: ReliabilityGuardrailAssessment =
      evaluateReliabilityGuardrails({
        baseline: k8sBaseline({ p99LatencyMs: 200, latencySpanCount: 300 }),
        sinceDeploy: k8sAfter({ p99LatencyMs: 500, latencySpanCount: 20 }),
      });
    expect(thinSpans.p99LatencyRegressed).toBe(false);
  });
});

describe("decideCostOptimizationBaseline", () => {
  test("accepts baselines with enough samples and positive cost or requests", () => {
    expect(
      decideCostOptimizationBaseline({
        kind: CostOptimizationBaselineKind.KubernetesWorkload,
        baseline: k8sBaseline(),
        targetLabel: describeCostTarget({
          targetName: "checkout-api",
          namespace: "production",
          containerName: "api",
        }),
      }),
    ).toBeNull();

    expect(
      decideCostOptimizationBaseline({
        kind: CostOptimizationBaselineKind.CloudResource,
        baseline: { monthlyCostUsd: 250, costSampleCount: 1, oomKillCount: 0 },
        targetLabel: describeCostTarget({ targetName: "i-0abc123" }),
      }),
    ).toBeNull();
  });

  test("rejects thin baselines or zero-cost/zero-request baselines as Unverifiable", () => {
    expect(
      minCostSamplesForKind(CostOptimizationBaselineKind.KubernetesWorkload),
    ).toBe(4);
    expect(
      minCostSamplesForKind(CostOptimizationBaselineKind.CloudResource),
    ).toBe(1);

    const thinK8s: FixProductionVerdict | null = decideCostOptimizationBaseline(
      {
        kind: CostOptimizationBaselineKind.KubernetesWorkload,
        baseline: k8sBaseline({ costSampleCount: 2 }),
        targetLabel: '"production/checkout-api"',
      },
    );
    expect(thinK8s?.status).toBe(FixProductionStatus.Unverifiable);
    expect(thinK8s?.summary).toContain("too few to establish a cost baseline");

    const zeroValues: FixProductionVerdict | null =
      decideCostOptimizationBaseline({
        kind: CostOptimizationBaselineKind.KubernetesWorkload,
        baseline: {
          monthlyCostUsd: 0,
          cpuRequestCores: 0,
          memoryRequestBytes: 0,
          costSampleCount: 24,
          oomKillCount: 0,
        },
        targetLabel: '"production/checkout-api"',
      });
    expect(zeroValues?.status).toBe(FixProductionStatus.Unverifiable);
    expect(zeroValues?.summary).toContain("no positive baseline cost");
  });
});

describe("decideCostOptimizationVerdict", () => {
  const TARGET_LABEL: string = describeCostTarget({
    targetName: "checkout-api",
    namespace: "production",
    containerName: "api",
  });

  test("cost down + clean reliability guardrails -> Verified", () => {
    const verdict: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(25),
      baseline: k8sBaseline(),
      sinceDeploy: k8sAfter(),
      expectedSavingsPercent: 40,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });

    expect(verdict.status).toBe(FixProductionStatus.Verified);
    expect(verdict.summary).toContain("Verified savings");
    expect(verdict.summary).toContain("40%");
    expect(verdict.summary).toContain("zero OOMKills");
  });

  test("request-allocation-only reduction + clean guardrails -> Verified", () => {
    const verdict: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(30),
      baseline: k8sBaseline({
        monthlyCostUsd: undefined,
        cpuRequestCores: 2,
        memoryRequestBytes: 4 * GIB,
      }),
      sinceDeploy: k8sAfter({
        monthlyCostUsd: undefined,
        cpuRequestCores: 1,
        memoryRequestBytes: 2 * GIB,
      }),
      expectedSavingsPercent: 50,
      deployLabel: "commit abc1234",
      targetLabel: TARGET_LABEL,
    });

    expect(verdict.status).toBe(FixProductionStatus.Verified);
    expect(verdict.summary).toContain("50% lower");
  });

  test("cost down + OOMKill spike after 24h -> Regressed with explicit OOMKill reason", () => {
    const verdict: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(26),
      baseline: k8sBaseline({ oomKillCount: 0 }),
      sinceDeploy: k8sAfter({ monthlyCostUsd: 200, oomKillCount: 3 }),
      expectedSavingsPercent: 50,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });

    expect(verdict.status).toBe(FixProductionStatus.Regressed);
    expect(verdict.summary).toContain("Reliability guardrail regressed");
    expect(verdict.summary).toContain("3 OOMKills observed after deploy");
    expect(verdict.summary).toContain("50%");
  });

  test("OOMKill spike fails fast to Regressed even before the 24h watch window", () => {
    const verdict: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(2),
      baseline: k8sBaseline({ oomKillCount: 0 }),
      sinceDeploy: { costSampleCount: 0, oomKillCount: 1 },
      expectedSavingsPercent: 40,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });

    expect(verdict.status).toBe(FixProductionStatus.Regressed);
    expect(verdict.summary).toContain("1 OOMKill observed after deploy");
  });

  test("cost down + CPU throttling spike -> Regressed with throttling explanation", () => {
    const verdict: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(26),
      baseline: k8sBaseline({ cpuThrottlingPercent: 3 }),
      sinceDeploy: k8sAfter({
        monthlyCostUsd: 220,
        cpuThrottlingPercent: 24,
        cpuThrottlingSamples: 60,
      }),
      expectedSavingsPercent: 45,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });

    expect(verdict.status).toBe(FixProductionStatus.Regressed);
    expect(verdict.summary).toContain("Reliability guardrail regressed");
    expect(verdict.summary).toContain("CPU throttling spiked from 3% to 24%");
  });

  test("cost down + p99 latency regression -> Regressed with latency explanation", () => {
    const verdict: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(26),
      baseline: k8sBaseline({ p99LatencyMs: 160, latencySpanCount: 400 }),
      sinceDeploy: k8sAfter({
        monthlyCostUsd: 220,
        p99LatencyMs: 320,
        latencySpanCount: 300,
      }),
      expectedSavingsPercent: 45,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });

    expect(verdict.status).toBe(FixProductionStatus.Regressed);
    expect(verdict.summary).toContain("Reliability guardrail regressed");
    expect(verdict.summary).toContain("p99 latency regressed");
    expect(verdict.summary).toContain("+100%");
  });

  test("multiple simultaneous guardrail regressions are all reported and fit MAX_SUMMARY_LENGTH", () => {
    const verdict: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(26),
      baseline: k8sBaseline({
        oomKillCount: 0,
        cpuThrottlingPercent: 2,
        p99LatencyMs: 120,
        latencySpanCount: 400,
      }),
      sinceDeploy: k8sAfter({
        monthlyCostUsd: 200,
        oomKillCount: 4,
        cpuThrottlingPercent: 35,
        cpuThrottlingSamples: 60,
        p99LatencyMs: 360,
        latencySpanCount: 300,
      }),
      expectedSavingsPercent: 50,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });

    expect(verdict.status).toBe(FixProductionStatus.Regressed);
    expect(verdict.summary.length).toBeLessThanOrEqual(
      MAX_PRODUCTION_SUMMARY_LENGTH,
    );
    expect(verdict.summary).toContain("OOMKills");
    expect(verdict.summary).toContain("CPU throttling");
    expect(verdict.summary).toContain("p99 latency");
  });

  test("savings not realized (cost flat or increased) -> Regressed", () => {
    const flat: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(26),
      baseline: k8sBaseline({ monthlyCostUsd: 400 }),
      sinceDeploy: k8sAfter({ monthlyCostUsd: 400 }),
      expectedSavingsPercent: 40,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });

    expect(flat.status).toBe(FixProductionStatus.Regressed);
    expect(flat.summary).toContain("Cost savings were not realized");
    expect(flat.summary).toContain("drifted back");

    const higher: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.CloudResource,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(26),
      baseline: { monthlyCostUsd: 300, costSampleCount: 7, oomKillCount: 0 },
      sinceDeploy: { monthlyCostUsd: 330, costSampleCount: 2, oomKillCount: 0 },
      expectedSavingsPercent: 35,
      deployLabel: "commit def5678",
      targetLabel: '"prod-db-01"',
    });

    expect(higher.status).toBe(FixProductionStatus.Regressed);
    expect(higher.summary).toContain("rose 10%");
  });

  test("insufficient watch window or samples -> Watching before 7d, Unverifiable at 7d", () => {
    // Before 24h without post-deploy reading -> Watching.
    const early: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(6),
      baseline: k8sBaseline(),
      sinceDeploy: null,
      expectedSavingsPercent: 40,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });
    expect(early.status).toBe(FixProductionStatus.Watching);

    // Past 24h, too few samples (< 4 for K8s) -> Watching.
    const thinWatching: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(30),
      baseline: k8sBaseline(),
      sinceDeploy: k8sAfter({ costSampleCount: 2 }),
      expectedSavingsPercent: 40,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });
    expect(thinWatching.status).toBe(FixProductionStatus.Watching);
    expect(thinWatching.summary).toContain(
      "not enough post-deploy cost allocation samples",
    );

    // Past 7 days, still too few samples -> Unverifiable.
    const thinExpired: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(7 * 24 + 1),
      baseline: k8sBaseline(),
      sinceDeploy: k8sAfter({ costSampleCount: 2 }),
      expectedSavingsPercent: 40,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });
    expect(thinExpired.status).toBe(FixProductionStatus.Unverifiable);
    expect(thinExpired.summary).toContain("too few to verify realized savings");
  });

  test("marginal reduction below required threshold -> Watching then Unverifiable at 7d", () => {
    // 4% reduction vs 10% required threshold.
    const watching: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(30),
      baseline: k8sBaseline({ monthlyCostUsd: 400 }),
      sinceDeploy: k8sAfter({ monthlyCostUsd: 384 }),
      expectedSavingsPercent: 40,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });
    expect(watching.status).toBe(FixProductionStatus.Watching);
    expect(watching.summary).toContain("below the 10% reduction threshold");

    const expired: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      deployedAt: DEPLOYED_AT,
      now: afterDeployHours(7 * 24 + 1),
      baseline: k8sBaseline({ monthlyCostUsd: 400 }),
      sinceDeploy: k8sAfter({ monthlyCostUsd: 384 }),
      expectedSavingsPercent: 40,
      deployLabel: "version 2.1.0",
      targetLabel: TARGET_LABEL,
    });
    expect(expired.status).toBe(FixProductionStatus.Unverifiable);
    expect(expired.summary).toContain("below the 10% threshold");
  });
});
