import { describe, expect, test } from "@jest/globals";
import AIInsightEvidence, {
  AIInsightImpactPriorityEvidence,
} from "../../../Types/AI/AIInsightEvidence";
import AIInsightSeverity from "../../../Types/AI/AIInsightSeverity";
import ServiceTier from "../../../Types/Service/ServiceTier";
import ImpactPriorityScorer, {
  DEFAULT_IMPACT_PRIORITY_WEIGHTS,
  IMPACT_PRIORITY_FACTOR_KEYS,
  ImpactPriorityBand,
  ImpactPriorityEntityKind,
  ImpactPriorityFactorBreakdown,
  ImpactPriorityFactorKey,
  ImpactPriorityInput,
  ImpactPriorityResult,
  ImpactPrioritySeverity,
  ImpactPrioritySignals,
  ImpactPriorityWeights,
  InsightPriorityLike,
  RankedImpactItem,
} from "../../../Utils/AI/ImpactPriorityScorer";

describe("ImpactPriorityScorer — factor curves", () => {
  test("affected users curve is strictly monotonic from 0 to 1,000+ and caps at 100", () => {
    const counts: Array<number> = [0, 1, 5, 25, 100, 500, 1000, 50000];
    const scores: Array<number> = counts.map((count: number): number => {
      return ImpactPriorityScorer.scoreAffectedUsers(count);
    });

    expect(scores[0]).toBe(0);
    for (let i: number = 1; i < scores.length - 1; i++) {
      expect(scores[i]!).toBeGreaterThan(scores[i - 1]!);
    }
    expect(scores[counts.indexOf(1000)]).toBe(100);
    expect(scores[counts.indexOf(50000)]).toBe(100);
  });

  test("affected users share of totalActiveUsers boosts small B2B deployments", () => {
    const withoutTotal: number = ImpactPriorityScorer.scoreAffectedUsers(10);
    const withSmallTotal: number = ImpactPriorityScorer.scoreAffectedUsers(
      10,
      20,
    );

    expect(withoutTotal).toBeLessThan(50);
    expect(withSmallTotal).toBe(100);
  });

  test("SLO burn rate, remaining error budget, status floors, and multi-SLO bonus behave monotonically", () => {
    const healthy: number | null = ImpactPriorityScorer.scoreSloBurn({
      maxBurnRate: 0,
      minErrorBudgetRemainingPercent: 100,
      isAtRisk: false,
      isBudgetExhausted: false,
    });
    const steady: number | null = ImpactPriorityScorer.scoreSloBurn({
      maxBurnRate: 1,
    });
    const fastBurn: number | null = ImpactPriorityScorer.scoreSloBurn({
      maxBurnRate: 6,
    });
    const criticalBurn: number | null = ImpactPriorityScorer.scoreSloBurn({
      maxBurnRate: 14.4,
    });
    const atRisk: number | null = ImpactPriorityScorer.scoreSloBurn({
      isAtRisk: true,
    });
    const exhausted: number | null = ImpactPriorityScorer.scoreSloBurn({
      isBudgetExhausted: true,
    });
    const multiSlo: number | null = ImpactPriorityScorer.scoreSloBurn({
      maxBurnRate: 4,
      affectedSloCount: 3,
    });
    const singleSlo: number | null = ImpactPriorityScorer.scoreSloBurn({
      maxBurnRate: 4,
      affectedSloCount: 1,
    });
    const countOnly: number | null = ImpactPriorityScorer.scoreSloBurn({
      affectedSloCount: 2,
    });

    expect(healthy).toBe(0);
    expect(steady!).toBeGreaterThan(0);
    expect(fastBurn!).toBeGreaterThan(steady!);
    expect(criticalBurn).toBe(100);
    expect(atRisk!).toBeGreaterThanOrEqual(65);
    expect(exhausted!).toBeGreaterThanOrEqual(95);
    expect(multiSlo!).toBeGreaterThan(singleSlo!);
    expect(countOnly).toBe(60);
    expect(ImpactPriorityScorer.scoreSloBurn({})).toBeNull();
  });

  test("service tier orders Tier 1 > Tier 2 > Tier 3 > Tier 4 and normalizes shorthand strings", () => {
    const tierScores: Array<number> = [
      ServiceTier.Tier1,
      ServiceTier.Tier2,
      ServiceTier.Tier3,
      ServiceTier.Tier4,
    ].map((tier: ServiceTier): number => {
      return ImpactPriorityScorer.scoreServiceTier(tier);
    });

    expect(tierScores).toEqual([100, 75, 45, 15]);
    expect(ImpactPriorityScorer.normalizeServiceTier("tier1")).toBe(
      ServiceTier.Tier1,
    );
    expect(ImpactPriorityScorer.normalizeServiceTier("Tier 2")).toBe(
      ServiceTier.Tier2,
    );
    expect(ImpactPriorityScorer.normalizeServiceTier("t3")).toBe(
      ServiceTier.Tier3,
    );
    expect(ImpactPriorityScorer.normalizeServiceTier("low")).toBe(
      ServiceTier.Tier4,
    );
    expect(ImpactPriorityScorer.normalizeServiceTier("unknown")).toBeNull();
  });

  test("Service Map blast radius scores upstream dependents higher than isolated nodes", () => {
    const isolated: number | null = ImpactPriorityScorer.scoreBlastRadius({
      connectedServiceCount: 0,
      dependentServiceCount: 0,
    });
    const twoConnected: number | null = ImpactPriorityScorer.scoreBlastRadius({
      connectedServiceCount: 2,
      dependentServiceCount: 0,
    });
    const twoCallers: number | null = ImpactPriorityScorer.scoreBlastRadius({
      connectedServiceCount: 2,
      dependentServiceCount: 2,
    });
    const hub: number | null = ImpactPriorityScorer.scoreBlastRadius({
      connectedServiceCount: 15,
      dependentServiceCount: 8,
    });

    expect(isolated).toBe(0);
    expect(twoConnected!).toBeGreaterThan(0);
    expect(twoCallers!).toBeGreaterThan(twoConnected!);
    expect(hub).toBe(100);
    expect(ImpactPriorityScorer.scoreBlastRadius({})).toBeNull();
  });

  test("RUM impact takes the worst active frustration/conversion/error signal without diluting it", () => {
    const zero: number | null = ImpactPriorityScorer.scoreRumImpact({
      frustratedSessionRatePercent: 0,
      conversionDropPercent: 0,
    });
    const conversionDropOnly: number | null =
      ImpactPriorityScorer.scoreRumImpact({
        frustratedSessionRatePercent: 0,
        conversionDropPercent: 15,
      });
    const severeConversionDrop: number | null =
      ImpactPriorityScorer.scoreRumImpact({
        conversionDropPercent: 30,
      });
    const highFrustration: number | null = ImpactPriorityScorer.scoreRumImpact({
      frustratedSessionRatePercent: 50,
    });
    const countFallback: number | null = ImpactPriorityScorer.scoreRumImpact({
      frustrationCount: 120,
    });

    expect(zero).toBe(0);
    expect(conversionDropOnly!).toBeGreaterThan(65);
    expect(severeConversionDrop).toBe(100);
    expect(highFrustration).toBe(100);
    expect(countFallback!).toBeGreaterThan(70);
    expect(ImpactPriorityScorer.scoreRumImpact({})).toBeNull();
  });

  test("FinOps cost delta blends dollar and percent increases and clamps cost decreases to 0", () => {
    const decrease: number | null = ImpactPriorityScorer.scoreCostDelta({
      dailyCostIncreaseUsd: -150,
      costIncreasePercent: -40,
    });
    const tinyDollarHighPct: number | null =
      ImpactPriorityScorer.scoreCostDelta({
        dailyCostIncreaseUsd: 5,
        costIncreasePercent: 300,
      });
    const largeDollarHighPct: number | null =
      ImpactPriorityScorer.scoreCostDelta({
        dailyCostIncreaseUsd: 1000,
        costIncreasePercent: 300,
      });
    const monthlyOnly: number | null = ImpactPriorityScorer.scoreCostDelta({
      monthlyCostIncreaseUsd: 30000,
    });

    expect(decrease).toBe(0);
    expect(tinyDollarHighPct!).toBeLessThan(60);
    expect(largeDollarHighPct).toBe(100);
    expect(monthlyOnly).toBe(100);
    expect(ImpactPriorityScorer.scoreCostDelta({})).toBeNull();
  });

  test("severity normalization maps Alerts, Incidents, Exceptions, and Insights onto one scale", () => {
    expect(ImpactPriorityScorer.normalizeSeverity("Sev0")).toBe(
      ImpactPrioritySeverity.Critical,
    );
    expect(ImpactPriorityScorer.normalizeSeverity("P1")).toBe(
      ImpactPrioritySeverity.Critical,
    );
    expect(ImpactPriorityScorer.normalizeSeverity("Major")).toBe(
      ImpactPrioritySeverity.High,
    );
    expect(ImpactPriorityScorer.normalizeSeverity(AIInsightSeverity.High)).toBe(
      ImpactPrioritySeverity.High,
    );
    expect(ImpactPriorityScorer.normalizeSeverity("Warning")).toBe(
      ImpactPrioritySeverity.Medium,
    );
    expect(ImpactPriorityScorer.normalizeSeverity("Minor")).toBe(
      ImpactPrioritySeverity.Medium,
    );
    expect(ImpactPriorityScorer.normalizeSeverity("Sev4")).toBe(
      ImpactPrioritySeverity.Low,
    );
    expect(ImpactPriorityScorer.normalizeSeverity("Informational")).toBe(
      ImpactPrioritySeverity.Info,
    );
    expect(ImpactPriorityScorer.normalizeSeverity("not-a-severity")).toBeNull();
  });
});

describe("ImpactPriorityScorer — missing-signal normalization", () => {
  test("projects without RUM, SLOs, FinOps, Service Map, or user tagging are NEVER penalized", () => {
    const minimalProject: ImpactPriorityResult = ImpactPriorityScorer.score({
      entityKind: ImpactPriorityEntityKind.Insight,
      signals: {
        severity: AIInsightSeverity.High, // rawScore = 80
      },
    });

    const fullStackProject: ImpactPriorityResult = ImpactPriorityScorer.score({
      entityKind: ImpactPriorityEntityKind.Insight,
      signals: {
        severity: AIInsightSeverity.High, // 80
        affectedUsers: 1000, // 100
        serviceTier: ServiceTier.Tier1, // 100
      },
    });

    const maxWithoutRumSloFinops: ImpactPriorityResult =
      ImpactPriorityScorer.score({
        entityKind: ImpactPriorityEntityKind.Incident,
        signals: {
          severity: ImpactPrioritySeverity.Critical, // 100
          serviceTier: ServiceTier.Tier1, // 100
          affectedUsers: 1000, // 100
        },
      });

    expect(minimalProject.score).toBe(80);
    expect(minimalProject.band).toBe(ImpactPriorityBand.Critical);
    expect(minimalProject.availableFactorCount).toBe(1);
    expect(minimalProject.totalFactorCount).toBe(
      IMPACT_PRIORITY_FACTOR_KEYS.length,
    );
    expect(minimalProject.missingFactors).toHaveLength(6);

    // Full 0–100 ceiling remains reachable with zero RUM/SLO/FinOps/Service Map signals.
    expect(maxWithoutRumSloFinops.score).toBe(100);
    expect(fullStackProject.score).toBeGreaterThan(90);

    // Normalized weights across available factors always sum to 1.
    const weightSum: number = fullStackProject.factors.reduce(
      (sum: number, factor: ImpactPriorityFactorBreakdown): number => {
        return sum + factor.normalizedWeight;
      },
      0,
    );
    expect(weightSum).toBeCloseTo(1, 3);

    // Contributions sum to the final score.
    const contributionSum: number = fullStackProject.factors.reduce(
      (sum: number, factor: ImpactPriorityFactorBreakdown): number => {
        return sum + factor.contribution;
      },
      0,
    );
    expect(contributionSum).toBeCloseTo(fullStackProject.score, 0);
  });

  test("customer-blocking Tier 1 issue outranks High-severity internal Tier 4 noise", () => {
    const customerBlocking: ImpactPriorityResult = ImpactPriorityScorer.score({
      entityKind: ImpactPriorityEntityKind.Insight,
      id: "checkout-bug",
      signals: {
        severity: AIInsightSeverity.Medium,
        serviceTier: ServiceTier.Tier1,
        affectedUsers: 450,
        slo: {
          maxBurnRate: 14.4,
          minErrorBudgetRemainingPercent: 5,
          isAtRisk: true,
        },
        blastRadius: { connectedServiceCount: 6, dependentServiceCount: 4 },
        rum: { conversionDropPercent: 18, frustratedSessionRatePercent: 25 },
      },
    });

    const internalNoise: ImpactPriorityResult = ImpactPriorityScorer.score({
      entityKind: ImpactPriorityEntityKind.Insight,
      id: "internal-cron",
      signals: {
        severity: AIInsightSeverity.High,
        serviceTier: ServiceTier.Tier4,
        affectedUsers: 0,
        blastRadius: { connectedServiceCount: 0, dependentServiceCount: 0 },
      },
    });

    expect(customerBlocking.score).toBeGreaterThan(80);
    expect(customerBlocking.band).toBe(ImpactPriorityBand.Critical);
    expect(internalNoise.score).toBeLessThan(35);
    expect(internalNoise.band).toBe(ImpactPriorityBand.Low);
    expect(customerBlocking.score - internalNoise.score).toBeGreaterThan(50);
  });
});

describe("ImpactPriorityScorer — configurable weights", () => {
  test("custom weights override defaults and shift rankings accordingly", () => {
    const costAnomaly: ImpactPriorityInput = {
      id: "cost-spike",
      signals: {
        severity: AIInsightSeverity.Low,
        costDelta: { dailyCostIncreaseUsd: 1000, costIncreasePercent: 300 },
      },
    };
    const highSeverityLowCost: ImpactPriorityInput = {
      id: "sev-issue",
      signals: {
        severity: ImpactPrioritySeverity.Critical,
        costDelta: { dailyCostIncreaseUsd: 0, costIncreasePercent: 0 },
      },
    };

    const defaultRanked: Array<RankedImpactItem<ImpactPriorityInput>> =
      ImpactPriorityScorer.rank(
        [costAnomaly, highSeverityLowCost],
        (item: ImpactPriorityInput): ImpactPriorityInput => {
          return item;
        },
      );
    expect(defaultRanked[0]!.item.id).toBe("sev-issue");

    const finopsWeighted: Array<RankedImpactItem<ImpactPriorityInput>> =
      ImpactPriorityScorer.rank(
        [costAnomaly, highSeverityLowCost],
        (item: ImpactPriorityInput): ImpactPriorityInput => {
          return item;
        },
        {
          weights: {
            [ImpactPriorityFactorKey.CostDelta]: 90,
            [ImpactPriorityFactorKey.Severity]: 10,
          },
        },
      );
    expect(finopsWeighted[0]!.item.id).toBe("cost-spike");
  });

  test("invalid or zero weights are sanitized safely without producing NaN", () => {
    const resolved: ImpactPriorityWeights = ImpactPriorityScorer.resolveWeights(
      {
        affectedUsers: -10,
        sloBurn: Number.NaN,
        costDelta: Number.POSITIVE_INFINITY,
      },
    );

    expect(resolved.affectedUsers).toBe(0);
    expect(resolved.sloBurn).toBe(0);
    expect(resolved.costDelta).toBe(0);
    expect(resolved.severity).toBe(DEFAULT_IMPACT_PRIORITY_WEIGHTS.severity);

    const allZero: ImpactPriorityResult = ImpactPriorityScorer.score(
      {
        signals: {
          severity: AIInsightSeverity.High,
          affectedUsers: 500,
        },
      },
      {
        weights: {
          affectedUsers: 0,
          sloBurn: 0,
          serviceTier: 0,
          blastRadius: 0,
          rumImpact: 0,
          costDelta: 0,
          severity: 0,
        },
      },
    );

    expect(allZero.score).toBe(0);
    expect(Number.isNaN(allZero.score)).toBe(false);
    expect(allZero.band).toBe(ImpactPriorityBand.Low);
  });
});

describe("ImpactPriorityScorer — plain-English explanation sentences", () => {
  test("produces clear, deterministic lead and per-factor sentences", () => {
    const result: ImpactPriorityResult = ImpactPriorityScorer.score({
      entityKind: ImpactPriorityEntityKind.Incident,
      signals: {
        affectedUsers: 1250,
        slo: {
          maxBurnRate: 12,
          minErrorBudgetRemainingPercent: 8,
        },
        serviceTier: ServiceTier.Tier1,
        blastRadius: {
          connectedServiceCount: 6,
          dependentServiceCount: 4,
        },
        rum: {
          conversionDropPercent: 18,
          frustratedSessionRatePercent: 24,
        },
        costDelta: {
          dailyCostIncreaseUsd: 450,
          costIncreasePercent: 180,
        },
        severity: ImpactPrioritySeverity.Critical,
      },
    });

    expect(result.explanation).toContain("Critical impact priority");
    expect(result.explanation).toContain("/100): driven by ");
    expect(result.explanationSentences[0]).toBe(result.explanation);
    expect(result.explanationSentences).toEqual(
      expect.arrayContaining([
        "Affects 1,250 unique users.",
        "Burning SLO error budget at 12x with 8% remaining.",
        "Impacts a Tier 1 (Critical) service.",
        "Service Map blast radius spans 6 connected services (4 upstream callers).",
        "RUM telemetry shows 18% conversion drop and 24% frustrated sessions.",
        "Cloud spend increased by $450/day (+180% vs baseline).",
        "Reported with Critical severity.",
      ]),
    );
  });

  test("handles singular grammar and zero-signal inputs cleanly", () => {
    const singular: ImpactPriorityResult = ImpactPriorityScorer.score({
      signals: {
        affectedUsers: 1,
        blastRadius: { connectedServiceCount: 1, dependentServiceCount: 1 },
      },
    });

    expect(singular.explanationSentences).toContain("Affects 1 unique user.");
    expect(singular.explanationSentences).toContain(
      "Service Map blast radius spans 1 connected service (1 upstream caller).",
    );

    const noSignals: ImpactPriorityResult = ImpactPriorityScorer.score({
      signals: {},
    });

    expect(noSignals.score).toBe(0);
    expect(noSignals.availableFactorCount).toBe(0);
    expect(noSignals.explanation).toBe(
      "Low impact priority (0/100): no impact signals were available to score.",
    );
  });
});

describe("ImpactPriorityScorer — deterministic cross-entity tie-breaking", () => {
  test("breaks exact score ties by severity, then entity kind (Incident > Alert > Exception > Insight), then volume/recency/id", () => {
    const sharedSignals: ImpactPrioritySignals = {
      serviceTier: ServiceTier.Tier1,
    };

    const insight: ImpactPriorityInput = {
      entityKind: ImpactPriorityEntityKind.Insight,
      id: "aaa",
      signals: sharedSignals,
    };
    const exception: ImpactPriorityInput = {
      entityKind: ImpactPriorityEntityKind.Exception,
      id: "bbb",
      signals: sharedSignals,
    };
    const alert: ImpactPriorityInput = {
      entityKind: ImpactPriorityEntityKind.Alert,
      id: "ccc",
      signals: sharedSignals,
    };
    const incident: ImpactPriorityInput = {
      entityKind: ImpactPriorityEntityKind.Incident,
      id: "ddd",
      signals: sharedSignals,
    };

    const forward: Array<string | undefined> = ImpactPriorityScorer.rank(
      [insight, exception, alert, incident],
      (item: ImpactPriorityInput): ImpactPriorityInput => {
        return item;
      },
    ).map((entry: RankedImpactItem<ImpactPriorityInput>) => {
      return entry.item.id;
    });

    const reversed: Array<string | undefined> = ImpactPriorityScorer.rank(
      [incident, alert, exception, insight],
      (item: ImpactPriorityInput): ImpactPriorityInput => {
        return item;
      },
    ).map((entry: RankedImpactItem<ImpactPriorityInput>) => {
      return entry.item.id;
    });

    expect(forward).toEqual(["ddd", "ccc", "bbb", "aaa"]);
    expect(reversed).toEqual(forward);
  });

  test("breaks ties on identical score & entity kind by occurrenceCount, recency, and lexical id", () => {
    const baseSignals: ImpactPrioritySignals = {
      severity: AIInsightSeverity.Medium,
    };

    const older: ImpactPriorityInput = {
      entityKind: ImpactPriorityEntityKind.Insight,
      id: "insight-a",
      occurrenceCount: 10,
      detectedAt: new Date("2026-12-07T10:00:00.000Z"),
      signals: baseSignals,
    };
    const newer: ImpactPriorityInput = {
      entityKind: ImpactPriorityEntityKind.Insight,
      id: "insight-b",
      occurrenceCount: 10,
      detectedAt: new Date("2026-12-07T12:00:00.000Z"),
      signals: baseSignals,
    };
    const louder: ImpactPriorityInput = {
      entityKind: ImpactPriorityEntityKind.Insight,
      id: "insight-c",
      occurrenceCount: 50,
      detectedAt: new Date("2026-12-07T08:00:00.000Z"),
      signals: baseSignals,
    };
    const sameAsNewerEarlierId: ImpactPriorityInput = {
      entityKind: ImpactPriorityEntityKind.Insight,
      id: "insight-0",
      occurrenceCount: 10,
      detectedAt: new Date("2026-12-07T12:00:00.000Z"),
      signals: baseSignals,
    };

    const ranked: Array<string | undefined> = ImpactPriorityScorer.rank(
      [older, newer, louder, sameAsNewerEarlierId],
      (item: ImpactPriorityInput): ImpactPriorityInput => {
        return item;
      },
    ).map((entry: RankedImpactItem<ImpactPriorityInput>) => {
      return entry.item.id;
    });

    expect(ranked).toEqual([
      "insight-c",
      "insight-0",
      "insight-b",
      "insight-a",
    ]);
  });
});

describe("ImpactPriorityScorer — edge cases and JSONB persistence", () => {
  test("sanitizes NaN, Infinity, negative, and extreme values without ever emitting NaN or out-of-range scores", () => {
    const nanInput: ImpactPriorityResult = ImpactPriorityScorer.score({
      occurrenceCount: Number.NaN,
      detectedAt: "not-a-date",
      signals: {
        affectedUsers: Number.NaN,
        totalActiveUsers: Number.NEGATIVE_INFINITY,
        slo: {
          maxBurnRate: Number.POSITIVE_INFINITY,
          minErrorBudgetRemainingPercent: Number.NaN,
        },
        blastRadius: Number.NaN,
        rum: {
          frustratedSessionRatePercent: Number.NaN,
          conversionDropPercent: Number.POSITIVE_INFINITY,
        },
        costDelta: {
          dailyCostIncreaseUsd: Number.NaN,
        },
        severityScore: Number.NaN,
      },
    });

    expect(nanInput.score).toBe(0);
    expect(nanInput.availableFactorCount).toBe(0);
    expect(Number.isNaN(nanInput.score)).toBe(false);

    const negativeInput: ImpactPriorityResult = ImpactPriorityScorer.score({
      signals: {
        affectedUsers: -50,
        slo: { maxBurnRate: -4, minErrorBudgetRemainingPercent: 150 },
        blastRadius: { connectedServiceCount: -3, dependentServiceCount: -2 },
        rum: {
          frustratedSessionRatePercent: -10,
          conversionDropPercent: -25,
          frustrationCount: -100,
        },
        costDelta: { dailyCostIncreaseUsd: -999, costIncreasePercent: -80 },
        severityScore: -20,
      },
    });

    expect(negativeInput.score).toBe(0);
    expect(negativeInput.score).toBeGreaterThanOrEqual(0);
    expect(negativeInput.score).toBeLessThanOrEqual(100);

    const extremeInput: ImpactPriorityResult = ImpactPriorityScorer.score({
      signals: {
        affectedUsers: 1e15,
        slo: { maxBurnRate: 1e9, minErrorBudgetRemainingPercent: -50 },
        serviceTier: ServiceTier.Tier1,
        blastRadius: { connectedServiceCount: 1e6, dependentServiceCount: 1e6 },
        rum: { conversionDropPercent: 999, frustratedSessionRatePercent: 999 },
        costDelta: { dailyCostIncreaseUsd: 1e12, costIncreasePercent: 1e9 },
        severityScore: 500,
      },
    });

    expect(extremeInput.score).toBe(100);
    expect(extremeInput.band).toBe(ImpactPriorityBand.Critical);
  });

  test("toEvidence / fromEvidence / sortInsightsForInbox round-trip persisted JSONB cleanly", () => {
    const scoredAt: Date = new Date("2026-12-07T14:00:00.000Z");
    const highSignals: ImpactPrioritySignals = {
      severity: AIInsightSeverity.Medium,
      affectedUsers: 320,
      serviceTier: ServiceTier.Tier1,
      slo: { maxBurnRate: 10 },
      blastRadius: { connectedServiceCount: 5, dependentServiceCount: 3 },
    };
    const highResult: ImpactPriorityResult = ImpactPriorityScorer.score({
      entityKind: ImpactPriorityEntityKind.Insight,
      id: "high-impact",
      signals: highSignals,
    });
    const highEvidence: AIInsightImpactPriorityEvidence =
      ImpactPriorityScorer.toEvidence({
        result: highResult,
        signals: highSignals,
        scoredAt,
      });

    const lowSignals: ImpactPrioritySignals = {
      severity: AIInsightSeverity.High,
      affectedUsers: 0,
      serviceTier: ServiceTier.Tier4,
    };
    const lowResult: ImpactPriorityResult = ImpactPriorityScorer.score({
      entityKind: ImpactPriorityEntityKind.Insight,
      id: "low-impact",
      signals: lowSignals,
    });
    const lowEvidence: AIInsightImpactPriorityEvidence =
      ImpactPriorityScorer.toEvidence({
        result: lowResult,
        signals: lowSignals,
        scoredAt,
      });

    const roundTrippedHigh: AIInsightEvidence = JSON.parse(
      JSON.stringify({ impactPriority: highEvidence }),
    ) as AIInsightEvidence;
    const roundTrippedLow: AIInsightEvidence = JSON.parse(
      JSON.stringify({ impactPriority: lowEvidence }),
    ) as AIInsightEvidence;

    expect(ImpactPriorityScorer.fromEvidence(roundTrippedHigh)?.score).toBe(
      highResult.score,
    );
    expect(ImpactPriorityScorer.fromEvidence(undefined)).toBeNull();

    const inboxRows: Array<InsightPriorityLike> = [
      {
        id: "low-impact",
        severity: AIInsightSeverity.High,
        evidence: roundTrippedLow,
      },
      {
        id: "high-impact",
        severity: AIInsightSeverity.Medium,
        evidence: roundTrippedHigh,
      },
    ];

    const ordered: Array<RankedImpactItem<InsightPriorityLike>> =
      ImpactPriorityScorer.sortInsightsForInbox(inboxRows);

    expect(
      ordered.map((r: RankedImpactItem<InsightPriorityLike>) => {
        return r.item.id;
      }),
    ).toEqual(["high-impact", "low-impact"]);
  });
});
