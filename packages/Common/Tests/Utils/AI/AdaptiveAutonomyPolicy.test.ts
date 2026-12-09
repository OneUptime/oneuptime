import { describe, expect, test } from "@jest/globals";
import AIInsightHumanVerdict from "../../../Types/AI/AIInsightHumanVerdict";
import AIInsightType from "../../../Types/AI/AIInsightType";
import AIRunAutoGrade from "../../../Types/AI/AIRunAutoGrade";
import FixProductionStatus from "../../../Types/AI/FixProductionStatus";
import AutoRemediationExecutionMode from "../../../Types/AutoRemediation/AutoRemediationExecutionMode";
import AutoRemediationSuggestionStatus from "../../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationVerificationStatus from "../../../Types/AutoRemediation/AutoRemediationVerificationStatus";
import AdaptiveAutonomyPolicy, {
  ADAPTIVE_AUTONOMY_MIN_CORPUS_SIZE,
  AdaptiveAutonomyController,
  AdaptiveAutonomyMode,
  AdaptiveAutonomyOwnerNotification,
  AdaptiveAutonomyPromotionRecommendation,
  AdaptiveRuleDemotionReason,
  AdaptiveRulePromotionReason,
  DEFAULT_DETECTOR_MAX_SENSITIVITY_MULTIPLIER,
  DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER,
  DetectorNoiseTuningAction,
  DetectorNoiseTuningEvaluation,
  DetectorVerdictRecord,
  InvestigationHealthEvaluation,
  RuleDemotionEvaluation,
  RulePromotionEvaluation,
  RuleRunOutcome,
} from "../../../Utils/AI/AdaptiveAutonomyPolicy";
import { MINIMUM_TRUSTWORTHY_CORPUS_SIZE } from "../../../Server/Utils/AI/Eval/EvalScores";

const HOUR_MS: number = 60 * 60 * 1000;
const DAY_MS: number = 24 * HOUR_MS;
const NOW: Date = new Date("2026-12-07T12:00:00.000Z");

function hoursAgo(hours: number, base: Date = NOW): Date {
  return new Date(base.getTime() - hours * HOUR_MS);
}

function daysAgo(days: number, base: Date = NOW): Date {
  return new Date(base.getTime() - days * DAY_MS);
}

function makeOutcome(
  overrides: Partial<RuleRunOutcome> & {
    executedAt: Date;
    status: AutoRemediationSuggestionStatus;
  },
): RuleRunOutcome {
  return {
    verificationStatus: null,
    ...overrides,
  };
}

function makeVerdict(
  verdict: AIInsightHumanVerdict,
  verdictAt: Date,
  fingerprint?: string,
): DetectorVerdictRecord {
  return {
    verdict,
    verdictAt,
    fingerprint: fingerprint ?? null,
  };
}

describe("AdaptiveAutonomyPolicy — constants and mode helpers", () => {
  test("corpus floor matches EvalScores.MINIMUM_TRUSTWORTHY_CORPUS_SIZE", () => {
    expect(ADAPTIVE_AUTONOMY_MIN_CORPUS_SIZE).toBe(
      MINIMUM_TRUSTWORTHY_CORPUS_SIZE,
    );
    expect(AdaptiveAutonomyController).toBe(AdaptiveAutonomyPolicy);
  });

  test("classifies autonomous vs approval-gated modes accurately", () => {
    expect(
      AdaptiveAutonomyPolicy.isAutonomousMode(
        AutoRemediationExecutionMode.FullAuto,
      ),
    ).toBe(true);
    expect(
      AdaptiveAutonomyPolicy.isAutonomousMode(
        AdaptiveAutonomyMode.BypassApproval,
      ),
    ).toBe(true);
    expect(
      AdaptiveAutonomyPolicy.isAutonomousMode(AdaptiveAutonomyMode.Automatic),
    ).toBe(true);
    expect(
      AdaptiveAutonomyPolicy.isAutonomousMode(
        AdaptiveAutonomyMode.WithoutAsking,
      ),
    ).toBe(true);

    expect(
      AdaptiveAutonomyPolicy.isAutonomousMode(
        AutoRemediationExecutionMode.Suggest,
      ),
    ).toBe(false);
    expect(
      AdaptiveAutonomyPolicy.isAutonomousMode(
        AdaptiveAutonomyMode.AskForApproval,
      ),
    ).toBe(false);
    expect(
      AdaptiveAutonomyPolicy.isAutonomousMode(
        AdaptiveAutonomyMode.RequireApproval,
      ),
    ).toBe(false);
    // Unknown modes fail safe to approval-gated.
    expect(AdaptiveAutonomyPolicy.isAutonomousMode("UnknownMode")).toBe(false);
    expect(AdaptiveAutonomyPolicy.isApprovalGatedMode(undefined)).toBe(true);
  });

  test("maps demotion and promotion target modes cleanly per mode family", () => {
    expect(
      AdaptiveAutonomyPolicy.getDemotedMode(
        AutoRemediationExecutionMode.FullAuto,
      ),
    ).toBe(AdaptiveAutonomyMode.Suggest);
    expect(
      AdaptiveAutonomyPolicy.getDemotedMode(
        AdaptiveAutonomyMode.BypassApproval,
      ),
    ).toBe(AdaptiveAutonomyMode.AskForApproval);
    expect(
      AdaptiveAutonomyPolicy.getDemotedMode(AdaptiveAutonomyMode.Automatic),
    ).toBe(AdaptiveAutonomyMode.RequireApproval);
    expect(
      AdaptiveAutonomyPolicy.getDemotedMode(AdaptiveAutonomyMode.WithoutAsking),
    ).toBe(AdaptiveAutonomyMode.Suggest);
    expect(AdaptiveAutonomyPolicy.getDemotedExecutionMode()).toBe(
      AutoRemediationExecutionMode.Suggest,
    );

    expect(
      AdaptiveAutonomyPolicy.getPromotedMode(
        AutoRemediationExecutionMode.Suggest,
      ),
    ).toBe(AdaptiveAutonomyMode.FullAuto);
    expect(
      AdaptiveAutonomyPolicy.getPromotedMode(
        AdaptiveAutonomyMode.AskForApproval,
      ),
    ).toBe(AdaptiveAutonomyMode.BypassApproval);
    expect(
      AdaptiveAutonomyPolicy.getPromotedMode(
        AdaptiveAutonomyMode.RequireApproval,
      ),
    ).toBe(AdaptiveAutonomyMode.Automatic);
  });

  test("clamps sensitivity multipliers defensively", () => {
    expect(AdaptiveAutonomyPolicy.clampSensitivityMultiplier(0.2)).toBe(
      DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER,
    );
    expect(AdaptiveAutonomyPolicy.clampSensitivityMultiplier(9.5)).toBe(
      DEFAULT_DETECTOR_MAX_SENSITIVITY_MULTIPLIER,
    );
    expect(AdaptiveAutonomyPolicy.clampSensitivityMultiplier(Number.NaN)).toBe(
      DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER,
    );
    expect(
      AdaptiveAutonomyPolicy.clampSensitivityMultiplier(
        Number.POSITIVE_INFINITY,
      ),
    ).toBe(DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER);
    expect(AdaptiveAutonomyPolicy.clampSensitivityMultiplier(1.666)).toBe(1.67);
  });
});

describe("AdaptiveAutonomyPolicy.evaluateRuleDemotion", () => {
  test("never demotes below minimum sample floor (minRuns = 5) even with 0% verified rate", () => {
    const outcomes: Array<RuleRunOutcome> = [
      makeOutcome({
        executedAt: hoursAgo(1),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
      makeOutcome({
        executedAt: hoursAgo(2),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
      makeOutcome({
        executedAt: hoursAgo(3),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
      makeOutcome({
        executedAt: hoursAgo(4),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
      // Pending and Skipped do not count as settled runs.
      makeOutcome({
        executedAt: hoursAgo(5),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Pending,
      }),
      makeOutcome({
        executedAt: hoursAgo(6),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Skipped,
      }),
    ];

    const result: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-1",
        ruleName: "Restart payments pods",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.FullAuto,
        outcomes,
        now: NOW,
      });

    expect(result.shouldDemote).toBe(false);
    expect(result.sampleTooSmall).toBe(true);
    expect(result.reason).toBe(AdaptiveRuleDemotionReason.InsufficientSample);
    expect(result.settledRuns).toBe(4);
    expect(result.pendingCount).toBe(1);
    expect(result.skippedCount).toBe(1);
    expect(result.verifiedFixedRate).toBe(0);
    expect(result.consecutiveRecentFailures).toBe(4);
  });

  test("honesty rule: zero settled runs yields null verifiedFixedRate", () => {
    const result: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-empty",
        ruleName: "Empty rule",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.FullAuto,
        outcomes: [],
        now: NOW,
      });

    expect(result.shouldDemote).toBe(false);
    expect(result.sampleTooSmall).toBe(true);
    expect(result.verifiedFixedRate).toBeNull();
  });

  test("demotes FullAuto rule when verified rate is strictly below 60% over >= 5 runs", () => {
    const outcomes: Array<RuleRunOutcome> = [
      makeOutcome({
        executedAt: hoursAgo(1),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
      makeOutcome({
        executedAt: hoursAgo(2),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
      makeOutcome({
        executedAt: hoursAgo(3),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
      makeOutcome({
        executedAt: hoursAgo(4),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Verified,
      }),
      makeOutcome({
        executedAt: hoursAgo(5),
        status: AutoRemediationSuggestionStatus.Approved,
        verificationStatus: AutoRemediationVerificationStatus.Verified,
      }),
    ];

    const result: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-demote",
        ruleName: "Flush Redis",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.FullAuto,
        outcomes,
        now: NOW,
      });

    expect(result.shouldDemote).toBe(true);
    expect(result.reason).toBe(
      AdaptiveRuleDemotionReason.DemoteBelowSafetyFloor,
    );
    expect(result.targetMode).toBe(AdaptiveAutonomyMode.Suggest);
    expect(result.targetExecutionMode).toBe(
      AutoRemediationExecutionMode.Suggest,
    );
    expect(result.verifiedCount).toBe(2);
    expect(result.failedCount).toBe(3);
    expect(result.settledRuns).toBe(5);
    expect(result.verifiedFixedRate).toBeCloseTo(0.4, 5);
    expect(result.consecutiveRecentFailures).toBe(3);
  });

  test("demotes BypassApproval rule back to AskForApproval", () => {
    const outcomes: Array<RuleRunOutcome> = Array.from(
      { length: 5 },
      (_: unknown, idx: number): RuleRunOutcome => {
        return makeOutcome({
          executedAt: hoursAgo(idx + 1),
          status: AutoRemediationSuggestionStatus.AutoExecuted,
          verificationStatus:
            idx < 3
              ? AutoRemediationVerificationStatus.Failed
              : AutoRemediationVerificationStatus.Verified,
        });
      },
    );

    const result: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-bypass",
        ruleName: "Bypass rule",
        projectId: "proj-1",
        currentMode: AdaptiveAutonomyMode.BypassApproval,
        outcomes,
        now: NOW,
      });

    expect(result.shouldDemote).toBe(true);
    expect(result.targetMode).toBe(AdaptiveAutonomyMode.AskForApproval);
  });

  test("does NOT demote when verified rate equals exact safety floor (3/5 = 60%)", () => {
    const outcomes: Array<RuleRunOutcome> = [
      makeOutcome({
        executedAt: hoursAgo(1),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Verified,
      }),
      makeOutcome({
        executedAt: hoursAgo(2),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Verified,
      }),
      makeOutcome({
        executedAt: hoursAgo(3),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Verified,
      }),
      makeOutcome({
        executedAt: hoursAgo(4),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
      makeOutcome({
        executedAt: hoursAgo(5),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
    ];

    const result: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-boundary",
        ruleName: "Boundary rule",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.FullAuto,
        outcomes,
        now: NOW,
      });

    expect(result.shouldDemote).toBe(false);
    expect(result.reason).toBe(AdaptiveRuleDemotionReason.HealthyVerifiedRate);
    expect(result.verifiedFixedRate).toBeCloseTo(0.6, 5);
    expect(result.consecutiveRecentFailures).toBe(0);
  });

  test("respects hysteresis cooldown window to prevent flapping", () => {
    const outcomes: Array<RuleRunOutcome> = Array.from(
      { length: 6 },
      (_: unknown, idx: number): RuleRunOutcome => {
        return makeOutcome({
          executedAt: hoursAgo(idx + 1),
          status: AutoRemediationSuggestionStatus.AutoExecuted,
          verificationStatus: AutoRemediationVerificationStatus.Failed,
        });
      },
    );

    const result: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-cooldown",
        ruleName: "Flapping rule",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.FullAuto,
        outcomes,
        previousState: {
          lastDemotedAt: hoursAgo(12), // Within 24h cooldown.
        },
        now: NOW,
      });

    expect(result.shouldDemote).toBe(false);
    expect(result.inCooldown).toBe(true);
    expect(result.reason).toBe(AdaptiveRuleDemotionReason.CooldownActive);
    expect(result.cooldownEndsAt).not.toBeNull();
  });

  test("post-change run isolation prevents stale pre-demotion failures from re-demoting a re-enabled rule", () => {
    const reEnabledAt: Date = daysAgo(3); // Past 24h cooldown.
    const outcomes: Array<RuleRunOutcome> = [
      // 5 stale failures BEFORE the admin fixed the runbook and re-enabled FullAuto.
      ...Array.from(
        { length: 5 },
        (_: unknown, idx: number): RuleRunOutcome => {
          return makeOutcome({
            executedAt: daysAgo(5 + idx),
            status: AutoRemediationSuggestionStatus.AutoExecuted,
            verificationStatus: AutoRemediationVerificationStatus.Failed,
          });
        },
      ),
      // Only 2 runs AFTER re-enable (below minRuns = 5).
      makeOutcome({
        executedAt: daysAgo(2),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
      makeOutcome({
        executedAt: daysAgo(1),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Verified,
      }),
    ];

    const result: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-reenabled",
        ruleName: "Re-enabled rule",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.FullAuto,
        outcomes,
        previousState: {
          lastDemotedAt: daysAgo(4),
          lastModeChangedAt: reEnabledAt,
        },
        now: NOW,
      });

    expect(result.inCooldown).toBe(false);
    expect(result.settledRuns).toBe(2);
    expect(result.sampleTooSmall).toBe(true);
    expect(result.shouldDemote).toBe(false);
    expect(result.reason).toBe(AdaptiveRuleDemotionReason.InsufficientSample);
  });

  test("ignores already approval-gated rules and outcomes outside the lookback window", () => {
    const outcomes: Array<RuleRunOutcome> = Array.from(
      { length: 6 },
      (_: unknown, idx: number): RuleRunOutcome => {
        return makeOutcome({
          executedAt: daysAgo(31 + idx), // Outside 30d window.
          status: AutoRemediationSuggestionStatus.AutoExecuted,
          verificationStatus: AutoRemediationVerificationStatus.Failed,
        });
      },
    );

    const agedOut: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-old",
        ruleName: "Old failures",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.FullAuto,
        outcomes,
        now: NOW,
      });

    expect(agedOut.settledRuns).toBe(0);
    expect(agedOut.shouldDemote).toBe(false);

    const suggestRule: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-suggest",
        ruleName: "Suggest rule",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.Suggest,
        outcomes: Array.from(
          { length: 6 },
          (_: unknown, idx: number): RuleRunOutcome => {
            return makeOutcome({
              executedAt: hoursAgo(idx + 1),
              status: AutoRemediationSuggestionStatus.Approved,
              verificationStatus: AutoRemediationVerificationStatus.Failed,
            });
          },
        ),
        now: NOW,
      });

    expect(suggestRule.shouldDemote).toBe(false);
    expect(suggestRule.reason).toBe(
      AdaptiveRuleDemotionReason.AlreadyApprovalGated,
    );
  });

  test("supports FixProductionStatus outcomes when verificationStatus is absent", () => {
    const outcomes: Array<RuleRunOutcome> = [
      makeOutcome({
        executedAt: hoursAgo(1),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        fixProductionStatus: FixProductionStatus.Regressed,
      }),
      makeOutcome({
        executedAt: hoursAgo(2),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        fixProductionStatus: FixProductionStatus.Regressed,
      }),
      makeOutcome({
        executedAt: hoursAgo(3),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        fixProductionStatus: FixProductionStatus.Regressed,
      }),
      makeOutcome({
        executedAt: hoursAgo(4),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        fixProductionStatus: FixProductionStatus.Verified,
      }),
      makeOutcome({
        executedAt: hoursAgo(5),
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        fixProductionStatus: FixProductionStatus.Verified,
      }),
    ];

    const result: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-pr",
        ruleName: "PR fix rule",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.FullAuto,
        outcomes,
        now: NOW,
      });

    expect(result.shouldDemote).toBe(true);
    expect(result.verifiedCount).toBe(2);
    expect(result.failedCount).toBe(3);
  });
});

describe("AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness", () => {
  function makeHealthySuggestHistory(count: number): Array<RuleRunOutcome> {
    return Array.from({ length: count }, (_: unknown, idx: number) => {
      return makeOutcome({
        executedAt: hoursAgo(idx + 1),
        status: AutoRemediationSuggestionStatus.Approved,
        verificationStatus: AutoRemediationVerificationStatus.Verified,
      });
    });
  }

  test("recommends promotion for Suggest rule meeting corpus floor, approval/verified rates, and zero recent regression streak", () => {
    const outcomes: Array<RuleRunOutcome> = [
      // 19 approved + verified, 1 dismissed -> 95% approval, 100% verified, 20 decided.
      ...makeHealthySuggestHistory(19),
      makeOutcome({
        executedAt: daysAgo(15),
        status: AutoRemediationSuggestionStatus.Dismissed,
      }),
    ];

    const result: RulePromotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness({
        ruleId: "rule-promote",
        ruleName: "Restart worker",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.Suggest,
        outcomes,
        now: NOW,
      });

    expect(result.isReadyForPromotion).toBe(true);
    expect(result.reason).toBe(AdaptiveRulePromotionReason.ReadyForPromotion);
    expect(result.recommendedMode).toBe(AdaptiveAutonomyMode.FullAuto);
    expect(result.decidedCount).toBe(20);
    expect(result.settledRuns).toBe(19);
    expect(result.approvalRate).toBeCloseTo(0.95, 5);
    expect(result.verifiedFixedRate).toBe(1);
    expect(result.recentVerifiedStreak).toBe(19);
    expect(result.confidenceScore).toBeGreaterThanOrEqual(0.9);
  });

  test("blocks promotion below trustworthy corpus floor (19 < 20)", () => {
    const result: RulePromotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness({
        ruleId: "rule-small",
        ruleName: "Small corpus",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.Suggest,
        outcomes: makeHealthySuggestHistory(19),
        now: NOW,
      });

    expect(result.isReadyForPromotion).toBe(false);
    expect(result.sampleTooSmall).toBe(true);
    expect(result.reason).toBe(AdaptiveRulePromotionReason.InsufficientSample);
  });

  test("blocks promotion when recent regression occurs inside zero-failure streak window even if overall verified rate is >= 85%", () => {
    const outcomes: Array<RuleRunOutcome> = [
      // 19 old verified runs + 1 brand-new failure -> 95% verified overall, but 1 recent failure!
      makeOutcome({
        executedAt: hoursAgo(1),
        status: AutoRemediationSuggestionStatus.Approved,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
      }),
      ...Array.from({ length: 19 }, (_: unknown, idx: number) => {
        return makeOutcome({
          executedAt: hoursAgo(idx + 2),
          status: AutoRemediationSuggestionStatus.Approved,
          verificationStatus: AutoRemediationVerificationStatus.Verified,
        });
      }),
    ];

    const result: RulePromotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness({
        ruleId: "rule-regression",
        ruleName: "Recent failure",
        projectId: "proj-1",
        currentMode: AdaptiveAutonomyMode.AskForApproval,
        outcomes,
        now: NOW,
      });

    expect(result.isReadyForPromotion).toBe(false);
    expect(result.reason).toBe(
      AdaptiveRulePromotionReason.RecentRegressionStreak,
    );
    expect(result.verifiedFixedRate).toBeCloseTo(0.95, 5);
    expect(result.recentFailuresInStreakWindow).toBe(1);
    expect(result.recentVerifiedStreak).toBe(0);
  });

  test("blocks promotion when approval rate or verified rate falls below thresholds", () => {
    // 17 approved + 3 dismissed = 85% approval (< 90%).
    const lowApproval: RulePromotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness({
        ruleId: "rule-low-approval",
        ruleName: "Low approval",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.Suggest,
        outcomes: [
          ...makeHealthySuggestHistory(17),
          makeOutcome({
            executedAt: daysAgo(10),
            status: AutoRemediationSuggestionStatus.Dismissed,
          }),
          makeOutcome({
            executedAt: daysAgo(11),
            status: AutoRemediationSuggestionStatus.Dismissed,
          }),
          makeOutcome({
            executedAt: daysAgo(12),
            status: AutoRemediationSuggestionStatus.Dismissed,
          }),
        ],
        now: NOW,
      });

    expect(lowApproval.isReadyForPromotion).toBe(false);
    expect(lowApproval.reason).toBe(
      AdaptiveRulePromotionReason.ApprovalRateBelowThreshold,
    );

    // 20 approved, newest 5 verified, older 4 failed -> 16/20 = 80% verified (< 85%).
    const lowVerified: RulePromotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness({
        ruleId: "rule-low-verified",
        ruleName: "Low verified",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.Suggest,
        outcomes: [
          ...makeHealthySuggestHistory(16),
          ...Array.from({ length: 4 }, (_: unknown, idx: number) => {
            return makeOutcome({
              executedAt: daysAgo(10 + idx),
              status: AutoRemediationSuggestionStatus.Approved,
              verificationStatus: AutoRemediationVerificationStatus.Failed,
            });
          }),
        ],
        now: NOW,
      });

    expect(lowVerified.isReadyForPromotion).toBe(false);
    expect(lowVerified.reason).toBe(
      AdaptiveRulePromotionReason.VerifiedRateBelowThreshold,
    );
  });

  test("blocks promotion during post-demotion cooldown and ignores pre-demotion runs", () => {
    const duringCooldown: RulePromotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness({
        ruleId: "rule-post-demotion",
        ruleName: "Recently demoted",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.Suggest,
        outcomes: makeHealthySuggestHistory(25),
        previousState: {
          lastDemotedAt: hoursAgo(48), // Within 72h post-demotion cooldown.
        },
        now: NOW,
      });

    expect(duringCooldown.isReadyForPromotion).toBe(false);
    expect(duringCooldown.inPostDemotionCooldown).toBe(true);
    expect(duringCooldown.reason).toBe(
      AdaptiveRulePromotionReason.PostDemotionCooldown,
    );

    // Already FullAuto -> already_autonomous.
    const alreadyAuto: RulePromotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness({
        ruleId: "rule-auto",
        ruleName: "Already FullAuto",
        projectId: "proj-1",
        currentMode: AutoRemediationExecutionMode.FullAuto,
        outcomes: makeHealthySuggestHistory(25),
        now: NOW,
      });

    expect(alreadyAuto.isReadyForPromotion).toBe(false);
    expect(alreadyAuto.reason).toBe(
      AdaptiveRulePromotionReason.AlreadyAutonomous,
    );
  });
});

describe("AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning", () => {
  test("gates on minimum verdict corpus size (< 20 verdicts keeps baseline 1.0x)", () => {
    const verdicts: Array<DetectorVerdictRecord> = Array.from(
      { length: MINIMUM_TRUSTWORTHY_CORPUS_SIZE - 1 },
      (_: unknown, idx: number) => {
        return makeVerdict(AIInsightHumanVerdict.Dismissed, hoursAgo(idx + 1));
      },
    );

    const result: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.ErrorLogSpike,
        verdicts,
        now: NOW,
      });

    expect(result.sampleTooSmall).toBe(true);
    expect(result.action).toBe(DetectorNoiseTuningAction.InsufficientData);
    expect(result.sensitivityMultiplier).toBe(1.0);
    expect(result.suppressed).toBe(false);
    expect(result.changed).toBe(false);
  });

  test("tightens sensitivity multiplier monotonically across [50%, 85%) dismiss rate and caps at 3.0x", () => {
    const verdicts50: Array<DetectorVerdictRecord> = [
      ...Array.from({ length: 10 }, (_: unknown, i: number) => {
        return makeVerdict(AIInsightHumanVerdict.Dismissed, hoursAgo(i + 1));
      }),
      ...Array.from({ length: 10 }, (_: unknown, i: number) => {
        return makeVerdict(AIInsightHumanVerdict.Confirmed, hoursAgo(i + 11));
      }),
    ];

    const at50: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.ErrorLogSpike,
        verdicts: verdicts50,
        now: NOW,
      });

    expect(at50.action).toBe(DetectorNoiseTuningAction.Tighten);
    expect(at50.suppressed).toBe(false);
    expect(at50.sensitivityMultiplier).toBe(1.25);
    expect(at50.changed).toBe(true);

    // 70% dismissed -> higher multiplier, still below suppression.
    const verdicts70: Array<DetectorVerdictRecord> = [
      ...Array.from({ length: 14 }, (_: unknown, i: number) => {
        return makeVerdict(AIInsightHumanVerdict.Dismissed, hoursAgo(i + 1));
      }),
      ...Array.from({ length: 6 }, (_: unknown, i: number) => {
        return makeVerdict(AIInsightHumanVerdict.Confirmed, hoursAgo(i + 15));
      }),
    ];

    const at70: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.ErrorLogSpike,
        verdicts: verdicts70,
        now: NOW,
      });

    expect(at70.action).toBe(DetectorNoiseTuningAction.Tighten);
    expect(at70.suppressed).toBe(false);
    expect(at70.sensitivityMultiplier).toBeGreaterThan(
      at50.sensitivityMultiplier,
    );
    expect(at70.sensitivityMultiplier).toBeLessThanOrEqual(
      DEFAULT_DETECTOR_MAX_SENSITIVITY_MULTIPLIER,
    );

    // Idempotent when re-evaluated at the same timestamp with the computed state.
    const repeat: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.ErrorLogSpike,
        verdicts: verdicts70,
        previousTuning: {
          sensitivityMultiplier: at70.sensitivityMultiplier,
          suppressed: at70.suppressed,
          suppressedFingerprints: at70.suppressedFingerprints,
          lastEvaluatedAt: NOW,
          lastTightenedAt: at70.lastTightenedAt,
        },
        now: NOW,
      });

    expect(repeat.sensitivityMultiplier).toBe(at70.sensitivityMultiplier);
    expect(repeat.changed).toBe(false);
  });

  test("suppresses detector at >= 85% dismiss rate with bounded 3.0x multiplier", () => {
    const verdicts: Array<DetectorVerdictRecord> = [
      ...Array.from({ length: 17 }, (_: unknown, i: number) => {
        return makeVerdict(AIInsightHumanVerdict.Dismissed, hoursAgo(i + 1));
      }),
      ...Array.from({ length: 3 }, (_: unknown, i: number) => {
        return makeVerdict(AIInsightHumanVerdict.Confirmed, hoursAgo(i + 18));
      }),
    ];

    const result: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.MetricDrift,
        verdicts,
        now: NOW,
      });

    expect(result.action).toBe(DetectorNoiseTuningAction.Suppress);
    expect(result.suppressed).toBe(true);
    expect(result.sensitivityMultiplier).toBe(
      DEFAULT_DETECTOR_MAX_SENSITIVITY_MULTIPLIER,
    );
    expect(result.dismissRate).toBeCloseTo(0.85, 5);
  });

  test("holds hysteresis deadband between 25% and 50% dismiss rate without flapping", () => {
    const verdicts: Array<DetectorVerdictRecord> = [
      ...Array.from({ length: 8 }, (_: unknown, i: number) => {
        return makeVerdict(AIInsightHumanVerdict.Dismissed, hoursAgo(i + 1));
      }),
      ...Array.from({ length: 12 }, (_: unknown, i: number) => {
        return makeVerdict(AIInsightHumanVerdict.Confirmed, hoursAgo(i + 9));
      }),
    ];

    const result: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.ExceptionSpike,
        verdicts,
        previousTuning: {
          sensitivityMultiplier: 1.75,
          suppressed: false,
          suppressedFingerprints: [],
          lastEvaluatedAt: daysAgo(1),
        },
        now: NOW,
      });

    expect(result.dismissRate).toBeCloseTo(0.4, 5);
    expect(result.action).toBe(DetectorNoiseTuningAction.HoldHysteresis);
    expect(result.sensitivityMultiplier).toBe(1.75);
    expect(result.changed).toBe(false);
  });

  test("applies time-based recovery decay back to 1.0x when dismiss rate drops <= 25%", () => {
    const healthyVerdicts: Array<DetectorVerdictRecord> = [
      ...Array.from({ length: 4 }, (_: unknown, i: number) => {
        return makeVerdict(AIInsightHumanVerdict.Dismissed, hoursAgo(i + 1));
      }),
      ...Array.from({ length: 16 }, (_: unknown, i: number) => {
        return makeVerdict(AIInsightHumanVerdict.Confirmed, hoursAgo(i + 5));
      }),
    ];

    // 10 days elapsed * 0.05/day = 0.50 recovery from 2.0 -> 1.50.
    const partialRecovery: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.ErrorLogSpike,
        verdicts: healthyVerdicts,
        previousTuning: {
          sensitivityMultiplier: 2.0,
          suppressed: false,
          suppressedFingerprints: [],
          lastEvaluatedAt: daysAgo(10),
        },
        now: NOW,
      });

    expect(partialRecovery.action).toBe(DetectorNoiseTuningAction.Recover);
    expect(partialRecovery.sensitivityMultiplier).toBe(1.5);
    expect(partialRecovery.changed).toBe(true);

    // 60 days elapsed clamps cleanly at 1.0 (never loosens below baseline).
    const fullRecovery: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.ErrorLogSpike,
        verdicts: healthyVerdicts,
        previousTuning: {
          sensitivityMultiplier: 2.0,
          suppressed: false,
          suppressedFingerprints: [],
          lastEvaluatedAt: daysAgo(60),
        },
        now: NOW,
      });

    expect(fullRecovery.sensitivityMultiplier).toBe(1.0);
    expect(fullRecovery.suppressed).toBe(false);
  });

  test("holds suppressed detector until auto-release window passes, then releases and decays", () => {
    const stillSuppressed: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.MetricDrift,
        verdicts: [],
        previousTuning: {
          sensitivityMultiplier: 3.0,
          suppressed: true,
          suppressedFingerprints: [],
          lastEvaluatedAt: daysAgo(1),
          lastTightenedAt: daysAgo(7), // < 14 days
        },
        now: NOW,
      });

    expect(stillSuppressed.suppressed).toBe(true);
    expect(stillSuppressed.action).toBe(
      DetectorNoiseTuningAction.HoldSuppressed,
    );
    expect(stillSuppressed.sensitivityMultiplier).toBe(3.0);

    const released: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.MetricDrift,
        verdicts: [],
        previousTuning: {
          sensitivityMultiplier: 3.0,
          suppressed: true,
          suppressedFingerprints: [],
          lastEvaluatedAt: daysAgo(1),
          lastTightenedAt: daysAgo(15), // >= 14 days
        },
        now: NOW,
      });

    expect(released.suppressed).toBe(false);
    expect(released.action).toBe(DetectorNoiseTuningAction.ReleaseSuppression);
    expect(released.sensitivityMultiplier).toBeLessThan(3.0);
    expect(released.changed).toBe(true);
  });

  test("extracts chronically dismissed fingerprint patterns deterministically with cap", () => {
    const verdicts: Array<DetectorVerdictRecord> = [];

    for (let p: number = 0; p < 55; p++) {
      const fp: string = `metric-drift:noisy-${String(p).padStart(2, "0")}`;

      for (let d: number = 0; d < 5; d++) {
        verdicts.push(
          makeVerdict(AIInsightHumanVerdict.Dismissed, hoursAgo(d + 1), fp),
        );
      }
    }

    // One noisy fingerprint with 4 dismissals (< 5 threshold) should NOT be suppressed.
    for (let d: number = 0; d < 4; d++) {
      verdicts.push(
        makeVerdict(
          AIInsightHumanVerdict.Dismissed,
          hoursAgo(d + 1),
          "metric-drift:below-floor",
        ),
      );
    }

    // One mostly confirmed fingerprint should NOT be suppressed.
    for (let d: number = 0; d < 5; d++) {
      verdicts.push(
        makeVerdict(
          AIInsightHumanVerdict.Dismissed,
          hoursAgo(d + 1),
          "metric-drift:mixed",
        ),
      );
      verdicts.push(
        makeVerdict(
          AIInsightHumanVerdict.Confirmed,
          hoursAgo(d + 10),
          "metric-drift:mixed",
        ),
      );
    }

    const result: DetectorNoiseTuningEvaluation =
      AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
        projectId: "proj-1",
        insightType: AIInsightType.MetricDrift,
        verdicts,
        now: NOW,
      });

    expect(result.suppressedFingerprints).toHaveLength(50);
    expect(result.suppressedFingerprints).not.toContain(
      "metric-drift:below-floor",
    );
    expect(result.suppressedFingerprints).not.toContain("metric-drift:mixed");
    expect(result.suppressedFingerprints[0]).toBe("metric-drift:noisy-00");
  });
});

describe("AdaptiveAutonomyPolicy — investigation health and notification builders", () => {
  test("computes investigation precision health respecting corpus floor", () => {
    const small: InvestigationHealthEvaluation =
      AdaptiveAutonomyPolicy.evaluateProjectInvestigationHealth({
        projectId: "proj-1",
        grades: Array.from({ length: 10 }, (_: unknown, idx: number) => {
          return {
            autoGrade: AIRunAutoGrade.Mismatch,
            gradedAt: hoursAgo(idx + 1),
          };
        }),
        now: NOW,
      });

    expect(small.sampleTooSmall).toBe(true);
    expect(small.belowSafetyFloor).toBe(false);
    expect(small.precisionRate).toBe(0);

    const unhealthy: InvestigationHealthEvaluation =
      AdaptiveAutonomyPolicy.evaluateProjectInvestigationHealth({
        projectId: "proj-1",
        grades: [
          ...Array.from({ length: 10 }, (_: unknown, idx: number) => {
            return {
              autoGrade: AIRunAutoGrade.Match,
              gradedAt: hoursAgo(idx + 1),
            };
          }),
          ...Array.from({ length: 10 }, (_: unknown, idx: number) => {
            return {
              autoGrade: AIRunAutoGrade.Mismatch,
              gradedAt: hoursAgo(idx + 11),
            };
          }),
        ],
        now: NOW,
      });

    expect(unhealthy.sampleTooSmall).toBe(false);
    expect(unhealthy.precisionRate).toBeCloseTo(0.5, 5);
    expect(unhealthy.belowSafetyFloor).toBe(true);
  });

  test("builds structured demotion owner notification and promotion recommendation payloads", () => {
    const demotionEval: RuleDemotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRuleDemotion({
        ruleId: "rule-42",
        ruleName: "  Restart   API   Pods  ",
        projectId: "proj-99",
        currentMode: AutoRemediationExecutionMode.FullAuto,
        outcomes: Array.from({ length: 5 }, (_: unknown, idx: number) => {
          return makeOutcome({
            executedAt: hoursAgo(idx + 1),
            status: AutoRemediationSuggestionStatus.AutoExecuted,
            verificationStatus:
              idx < 3
                ? AutoRemediationVerificationStatus.Failed
                : AutoRemediationVerificationStatus.Verified,
          });
        }),
        now: NOW,
      });

    const notification: AdaptiveAutonomyOwnerNotification =
      AdaptiveAutonomyPolicy.buildDemotionOwnerNotification({
        evaluation: demotionEval,
        projectName: "Checkout Prod",
      });

    expect(notification.type).toBe("rule_auto_demoted");
    expect(notification.severity).toBe("warning");
    expect(notification.ruleName).toBe("Restart API Pods");
    expect(notification.subject).toContain("Checkout Prod");
    expect(notification.subject).toContain("40%");
    expect(notification.summaryText).toContain("FullAuto");
    expect(notification.summaryText).toContain("Suggest");
    expect(notification.summaryText).toContain("60%");
    expect(notification.auditMarkdown).toContain("rule-42");
    expect(notification.auditMarkdown).toContain(
      "Recent consecutive failures:** 3",
    );
    expect(notification.metrics.settledRuns).toBe(5);
    expect(notification.metrics.verifiedCount).toBe(2);
    expect(notification.metrics.failedCount).toBe(3);

    const promoEval: RulePromotionEvaluation =
      AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness({
        ruleId: "rule-77",
        ruleName: "Clear cache",
        projectId: "proj-99",
        currentMode: AutoRemediationExecutionMode.Suggest,
        outcomes: Array.from({ length: 20 }, (_: unknown, idx: number) => {
          return makeOutcome({
            executedAt: hoursAgo(idx + 1),
            status: AutoRemediationSuggestionStatus.Approved,
            verificationStatus: AutoRemediationVerificationStatus.Verified,
          });
        }),
        now: NOW,
      });

    const promoRec: AdaptiveAutonomyPromotionRecommendation =
      AdaptiveAutonomyPolicy.buildPromotionRecommendationSummary({
        evaluation: promoEval,
        now: NOW,
      });

    expect(promoRec.recommendedMode).toBe(AdaptiveAutonomyMode.FullAuto);
    expect(promoRec.approvalRate).toBe(1);
    expect(promoRec.verifiedFixedRate).toBe(1);
    expect(promoRec.summaryText).toContain("100% human approval");
    expect(promoRec.auditMarkdown).toContain("rule-77");
  });
});
