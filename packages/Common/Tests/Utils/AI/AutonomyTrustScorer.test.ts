import { describe, expect, test } from "@jest/globals";
import {
  AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
  AutonomyDemotionRecord,
  AutonomyTaskOutcomeRecord,
  AutonomyTrustBlockingReasonCode,
  AutonomyTrustEvaluation,
  AutonomyTrustLevel,
  AutonomyTrustLevelHelper,
  AutonomyTrustThresholds,
  DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES,
  NEVER_AUTO_MERGE_TASK_TYPES,
} from "../../../Types/AI/AutonomyTrustLevel";
import CodeFixTaskType from "../../../Types/AI/CodeFixTaskType";
import FixProductionStatus from "../../../Types/AI/FixProductionStatus";
import FixPullRequestCiStatus from "../../../Types/AI/FixPullRequestCiStatus";
import PullRequestState from "../../../Types/CodeRepository/PullRequestState";
import AutonomyTrustScorer from "../../../Utils/AI/AutonomyTrustScorer";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const REPO_ID: string = "33333333-3333-4333-8333-333333333333";
const OTHER_REPO_ID: string = "44444444-4444-4444-8444-444444444444";

const NOW: Date = new Date("2026-12-01T12:00:00.000Z");
const HOUR_MS: number = 60 * 60 * 1000;
const DAY_MS: number = 24 * HOUR_MS;

function daysAgo(days: number, extraHours: number = 0): Date {
  return new Date(NOW.getTime() - days * DAY_MS + extraHours * HOUR_MS);
}

function makeOutcome(
  index: number,
  overrides: Partial<AutonomyTaskOutcomeRecord> = {},
): AutonomyTaskOutcomeRecord {
  const createdAt: Date = daysAgo(60 - index * 0.5);

  return {
    pullRequestId: `pr-${index}`,
    pullRequestNumber: index + 1,
    projectId: PROJECT_ID,
    codeRepositoryId: REPO_ID,
    taskType: CodeFixTaskType.ImproveInstrumentation,
    pullRequestState: PullRequestState.Merged,
    ciStatus: FixPullRequestCiStatus.Green,
    productionStatus: FixProductionStatus.Verified,
    createdAt,
    mergedAt: new Date(createdAt.getTime() + HOUR_MS),
    settledAt: new Date(createdAt.getTime() + 2 * HOUR_MS),
    ...overrides,
  };
}

function makeVerifiedHistory(
  count: number,
  overrides: Partial<AutonomyTaskOutcomeRecord> = {},
  startDaysAgo: number = 60,
): Array<AutonomyTaskOutcomeRecord> {
  const list: Array<AutonomyTaskOutcomeRecord> = [];

  for (let i: number = 0; i < count; i++) {
    const createdAt: Date = new Date(
      NOW.getTime() - startDaysAgo * DAY_MS + i * 12 * HOUR_MS,
    );
    list.push(
      makeOutcome(i, {
        createdAt,
        mergedAt: new Date(createdAt.getTime() + HOUR_MS),
        settledAt: new Date(createdAt.getTime() + 2 * HOUR_MS),
        ...overrides,
      }),
    );
  }

  return list;
}

describe("AutonomyTrustScorer", () => {
  describe("Level 0 -> Level 1 -> Level 2 -> Level 3 progression boundaries", () => {
    test("returns Level 0 (Manual) with null rates on empty history (G9 honesty rule)", () => {
      const result: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: [],
        now: NOW,
      });

      expect(result.earnedLevel).toBe(AutonomyTrustLevel.Manual);
      expect(result.earnedLevelLabel).toBe("Level 0: Manual");
      expect(result.isDemoted).toBe(false);
      expect(result.metrics.totalPullRequests).toBe(0);
      expect(result.metrics.decidedPullRequests).toBe(0);
      expect(result.metrics.acceptanceRate).toBeNull();
      expect(result.metrics.ciGreenRate).toBeNull();
      expect(result.metrics.verifiedRate).toBeNull();
      expect(result.metrics.zeroRegressionStreak).toBe(0);
      expect(result.nextLevel).toBe(AutonomyTrustLevel.AutoPullRequest);
      expect(result.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.InsufficientSampleSize,
      );
      expect(result.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.AcceptanceRateBelowThreshold,
      );
      expect(result.blockingReasons.length).toBeGreaterThan(0);
    });

    test("ignores open PRs when counting decided pull requests for Level 1", () => {
      const outcomes: Array<AutonomyTaskOutcomeRecord> = [
        makeOutcome(0, { pullRequestState: PullRequestState.Open }),
        makeOutcome(1, { pullRequestState: PullRequestState.Open }),
        makeOutcome(2, { pullRequestState: PullRequestState.Open }),
        makeOutcome(3, { pullRequestState: PullRequestState.Open }),
      ];

      const result: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes,
        now: NOW,
      });

      expect(result.earnedLevel).toBe(AutonomyTrustLevel.Manual);
      expect(result.metrics.openCount).toBe(4);
      expect(result.metrics.decidedPullRequests).toBe(0);
      expect(result.metrics.acceptanceRate).toBeNull();
    });

    test("earns Level 1 (Auto-PR) at exact boundary of 3 decided PRs with >= 60% acceptance and >= 60% CI green", () => {
      const twoPrs: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: makeVerifiedHistory(2),
        now: NOW,
      });
      expect(twoPrs.earnedLevel).toBe(AutonomyTrustLevel.Manual);

      // 3 merged + 2 closed = 60% acceptance, 2 green + 1 red = 66.7% CI green.
      const atBoundary: Array<AutonomyTaskOutcomeRecord> = [
        makeOutcome(0, {
          pullRequestState: PullRequestState.Merged,
          ciStatus: FixPullRequestCiStatus.Green,
          productionStatus: null,
        }),
        makeOutcome(1, {
          pullRequestState: PullRequestState.Merged,
          ciStatus: FixPullRequestCiStatus.Green,
          productionStatus: null,
        }),
        makeOutcome(2, {
          pullRequestState: PullRequestState.Merged,
          ciStatus: FixPullRequestCiStatus.Red,
          productionStatus: null,
        }),
        makeOutcome(3, {
          pullRequestState: PullRequestState.Closed,
          ciStatus: FixPullRequestCiStatus.NoCiConfigured,
          productionStatus: null,
        }),
        makeOutcome(4, {
          pullRequestState: PullRequestState.Closed,
          ciStatus: FixPullRequestCiStatus.Pending,
          productionStatus: null,
        }),
      ];

      const earned: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: atBoundary,
        now: NOW,
      });

      expect(earned.earnedLevel).toBe(AutonomyTrustLevel.AutoPullRequest);
      expect(earned.earnedLevelLabel).toBe("Level 1: Auto-PR");
      expect(earned.metrics.acceptanceRate).toBeCloseTo(0.6, 5);
      expect(earned.metrics.ciObservedCount).toBe(3);
      expect(earned.metrics.ciGreenRate).toBeCloseTo(2 / 3, 5);
      expect(earned.nextLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
    });

    test("blocks Level 1 when acceptance rate or CI green rate falls below 60%", () => {
      const lowAcceptance: Array<AutonomyTaskOutcomeRecord> = [
        makeOutcome(0, { pullRequestState: PullRequestState.Merged }),
        makeOutcome(1, { pullRequestState: PullRequestState.Closed }),
        makeOutcome(2, { pullRequestState: PullRequestState.Closed }),
      ];

      const res1: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: lowAcceptance,
        now: NOW,
      });
      expect(res1.earnedLevel).toBe(AutonomyTrustLevel.Manual);
      expect(res1.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.AcceptanceRateBelowThreshold,
      );

      const lowCi: Array<AutonomyTaskOutcomeRecord> = [
        makeOutcome(0, { ciStatus: FixPullRequestCiStatus.Green }),
        makeOutcome(1, { ciStatus: FixPullRequestCiStatus.Red }),
        makeOutcome(2, { ciStatus: FixPullRequestCiStatus.Red }),
      ];

      const res2: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: lowCi,
        now: NOW,
      });
      expect(res2.earnedLevel).toBe(AutonomyTrustLevel.Manual);
      expect(res2.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.CiGreenRateBelowThreshold,
      );
    });

    test("earns Level 2 (Auto-PR + CI Self-Repair) at 10 decided PRs with >= 75% acceptance, >= 75% CI green, and >= 80% verified", () => {
      // 9 verified PRs -> still Level 1.
      const nine: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: makeVerifiedHistory(9),
        now: NOW,
      });
      expect(nine.earnedLevel).toBe(AutonomyTrustLevel.AutoPullRequest);
      expect(nine.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.InsufficientSampleSize,
      );

      // 10 decided: 8 merged (80%), 2 closed; 5 green CI (83.3% of 6 observed); 4 verified + 1 regressed (80%).
      const tenBoundary: Array<AutonomyTaskOutcomeRecord> = [
        ...makeVerifiedHistory(4, {}, 40),
        makeOutcome(4, {
          createdAt: daysAgo(30),
          settledAt: daysAgo(29),
          productionStatus: FixProductionStatus.Regressed,
        }),
        makeOutcome(5, {
          createdAt: daysAgo(25),
          settledAt: daysAgo(24),
          ciStatus: FixPullRequestCiStatus.Red,
          productionStatus: FixProductionStatus.Unverifiable,
        }),
        makeOutcome(6, {
          createdAt: daysAgo(20),
          ciStatus: FixPullRequestCiStatus.NoCiConfigured,
          productionStatus: FixProductionStatus.Watching,
        }),
        makeOutcome(7, {
          createdAt: daysAgo(15),
          ciStatus: FixPullRequestCiStatus.Pending,
          productionStatus: FixProductionStatus.AwaitingDeploy,
        }),
        makeOutcome(8, {
          createdAt: daysAgo(10),
          pullRequestState: PullRequestState.Closed,
          ciStatus: FixPullRequestCiStatus.NoCiConfigured,
          productionStatus: null,
        }),
        makeOutcome(9, {
          createdAt: daysAgo(8),
          pullRequestState: PullRequestState.Closed,
          ciStatus: FixPullRequestCiStatus.NoCiConfigured,
          productionStatus: null,
        }),
      ];

      const earned: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: tenBoundary,
        now: NOW,
      });

      expect(earned.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(earned.earnedLevelLabel).toBe("Level 2: Auto-PR + CI Self-Repair");
      expect(earned.metrics.decidedPullRequests).toBe(10);
      expect(earned.metrics.acceptanceRate).toBeCloseTo(0.8, 5);
      expect(earned.metrics.ciObservedCount).toBe(6);
      expect(earned.metrics.ciGreenRate).toBeCloseTo(5 / 6, 5);
      expect(earned.metrics.settledVerificationCount).toBe(5);
      expect(earned.metrics.verifiedRate).toBeCloseTo(0.8, 5);
      expect(earned.nextLevel).toBe(AutonomyTrustLevel.AutoMergeCanary);
    });

    test("enforces hard minimum sample size >= 20 for Level 3 even when caller attempts lower override", () => {
      const nineteen: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: makeVerifiedHistory(19),
        thresholds: {
          level3MinSampleSize: 5,
          level3MinCiObserved: 5,
          level3MinSettledVerifications: 5,
        },
        now: NOW,
      });

      expect(nineteen.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(nineteen.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.InsufficientSampleSize,
      );

      const resolved: AutonomyTrustThresholds =
        AutonomyTrustScorer.resolveThresholds({
          level3MinSampleSize: 3,
          level3MinCiObserved: 2,
          level3MinSettledVerifications: 1,
        });
      expect(resolved.level3MinSampleSize).toBe(
        AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
      );
      expect(resolved.level3MinCiObserved).toBe(
        AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
      );
      expect(resolved.level3MinSettledVerifications).toBe(
        AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
      );
    });

    test("earns Level 3 (Policy-Gated Auto-Merge into Canary) at 20 verified outcomes for every default allowlisted task type", () => {
      for (const taskType of DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES) {
        const result: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          taskType,
          outcomes: makeVerifiedHistory(20, { taskType }),
          now: NOW,
        });

        expect(result.earnedLevel).toBe(AutonomyTrustLevel.AutoMergeCanary);
        expect(result.earnedLevelLabel).toBe(
          "Level 3: Policy-Gated Auto-Merge into Canary",
        );
        expect(result.isDemoted).toBe(false);
        expect(result.isAllowlistedTaskType).toBe(true);
        expect(result.nextLevel).toBeNull();
        expect(result.promotionProgress).toBeNull();
        expect(result.blockingReasons).toEqual([]);
        expect(result.metrics.zeroRegressionStreak).toBe(20);
      }
    });
  });

  describe("Level 3 rate and observation boundaries", () => {
    test("blocks Level 3 when acceptance rate drops below 90%", () => {
      // 20 merged verified + 3 closed unmerged => 20/23 = 86.96% < 90%.
      const outcomes: Array<AutonomyTaskOutcomeRecord> = [
        ...makeVerifiedHistory(20),
        makeOutcome(21, {
          createdAt: daysAgo(5),
          pullRequestState: PullRequestState.Closed,
          productionStatus: null,
        }),
        makeOutcome(22, {
          createdAt: daysAgo(4),
          pullRequestState: PullRequestState.Closed,
          productionStatus: null,
        }),
        makeOutcome(23, {
          createdAt: daysAgo(3),
          pullRequestState: PullRequestState.Closed,
          productionStatus: null,
        }),
      ];

      const result: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveTracing,
        outcomes: outcomes.map((o: AutonomyTaskOutcomeRecord) => {
          return { ...o, taskType: CodeFixTaskType.ImproveTracing };
        }),
        now: NOW,
      });

      expect(result.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(result.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.AcceptanceRateBelowThreshold,
      );
    });

    test("blocks Level 3 when CI green rate is below 90% or CI observations are below 20 (NoCiConfigured does not count)", () => {
      // 20 merged verified, but 19 Green + 1 NoCiConfigured => only 19 CI observations (< 20).
      const missingCi: Array<AutonomyTaskOutcomeRecord> =
        makeVerifiedHistory(20);
      missingCi[0]!.ciStatus = FixPullRequestCiStatus.NoCiConfigured;

      const resMissingCi: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: missingCi,
        now: NOW,
      });

      expect(resMissingCi.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(resMissingCi.metrics.ciObservedCount).toBe(19);
      expect(resMissingCi.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.InsufficientCiObservations,
      );

      // 20 merged verified, 17 Green + 3 Red => 85% CI green (< 90%).
      const lowCiRate: Array<AutonomyTaskOutcomeRecord> =
        makeVerifiedHistory(20);
      lowCiRate[0]!.ciStatus = FixPullRequestCiStatus.Red;
      lowCiRate[1]!.ciStatus = FixPullRequestCiStatus.Red;
      lowCiRate[2]!.ciStatus = FixPullRequestCiStatus.Red;

      const resLowCi: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: lowCiRate,
        now: NOW,
      });

      expect(resLowCi.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(resLowCi.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.CiGreenRateBelowThreshold,
      );
    });

    test("blocks Level 3 when verified rate drops below 95% or Unverifiable lowers settled count below 20", () => {
      const unverifiable: Array<AutonomyTaskOutcomeRecord> =
        makeVerifiedHistory(20);
      unverifiable[0]!.productionStatus = FixProductionStatus.Unverifiable;

      const resUnverifiable: AutonomyTrustEvaluation =
        AutonomyTrustScorer.score({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          taskType: CodeFixTaskType.ImproveInstrumentation,
          outcomes: unverifiable,
          now: NOW,
        });

      expect(resUnverifiable.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(resUnverifiable.metrics.settledVerificationCount).toBe(19);
      expect(resUnverifiable.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.InsufficientVerifiedObservations,
      );

      // 20 settled: 2 early Regressed + 18 trailing Verified => streak=18 (>=10) but rate=18/20=90% (<95%).
      const lowVerifiedRate: Array<AutonomyTaskOutcomeRecord> =
        makeVerifiedHistory(20);
      lowVerifiedRate[0]!.productionStatus = FixProductionStatus.Regressed;
      lowVerifiedRate[1]!.productionStatus = FixProductionStatus.Regressed;

      const resLowRate: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: lowVerifiedRate,
        now: NOW,
      });

      expect(resLowRate.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(resLowRate.metrics.zeroRegressionStreak).toBe(18);
      expect(resLowRate.metrics.verifiedRate).toBeCloseTo(0.9, 5);
      expect(resLowRate.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.VerifiedRateBelowThreshold,
      );
    });
  });

  describe("instant regression demotion and streak-based re-earning", () => {
    test("instantly drops trust from Level 3 back to Level 2 when latest outcome settles as Regressed", () => {
      const outcomes: Array<AutonomyTaskOutcomeRecord> =
        makeVerifiedHistory(25);
      const beforeRegression: AutonomyTrustEvaluation =
        AutonomyTrustScorer.score({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          taskType: CodeFixTaskType.ImproveInstrumentation,
          outcomes,
          now: NOW,
        });
      expect(beforeRegression.earnedLevel).toBe(
        AutonomyTrustLevel.AutoMergeCanary,
      );

      // 26th outcome regresses -> verified rate is still 25/26 = 96.15%, but streak is 0!
      const withRegression: Array<AutonomyTaskOutcomeRecord> = [
        ...outcomes,
        makeOutcome(25, {
          createdAt: daysAgo(2),
          mergedAt: daysAgo(2, 1),
          settledAt: daysAgo(1),
          productionStatus: FixProductionStatus.Regressed,
        }),
      ];

      const afterRegression: AutonomyTrustEvaluation =
        AutonomyTrustScorer.score({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          taskType: CodeFixTaskType.ImproveInstrumentation,
          outcomes: withRegression,
          now: NOW,
        });

      expect(afterRegression.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(afterRegression.metrics.verifiedRate).toBeGreaterThan(0.95);
      expect(afterRegression.metrics.zeroRegressionStreak).toBe(0);
      expect(afterRegression.metrics.lastRegressedAt).not.toBeNull();
      expect(afterRegression.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.ZeroRegressionStreakInsufficient,
      );
    });

    test("honors activeDemotion record immediately and re-earns Level 3 only after 10 consecutive verified fixes strictly after demotedAt", () => {
      const demotedAt: Date = daysAgo(20);
      const preDemotionHistory: Array<AutonomyTaskOutcomeRecord> =
        makeVerifiedHistory(25, {}, 60);

      const activeDemotion: AutonomyDemotionRecord = {
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.FixSensitiveDataInTelemetry,
        previousLevel: AutonomyTrustLevel.AutoMergeCanary,
        demotedToLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
        demotedAt: demotedAt.toISOString(),
        reason: "PR #26 regressed in production.",
        regressedPullRequestNumber: 26,
      };

      const preHistoryTyped: Array<AutonomyTaskOutcomeRecord> =
        preDemotionHistory.map((o: AutonomyTaskOutcomeRecord) => {
          return {
            ...o,
            taskType: CodeFixTaskType.FixSensitiveDataInTelemetry,
          };
        });

      // Immediately after demotion (0 post-demotion verified fixes) -> Level 2.
      const immediatelyDemoted: AutonomyTrustEvaluation =
        AutonomyTrustScorer.score({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          taskType: CodeFixTaskType.FixSensitiveDataInTelemetry,
          outcomes: preHistoryTyped,
          activeDemotion,
          now: NOW,
        });

      expect(immediatelyDemoted.rawLevelBeforeDemotion).toBe(
        AutonomyTrustLevel.AutoMergeCanary,
      );
      expect(immediatelyDemoted.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(immediatelyDemoted.isDemoted).toBe(true);
      expect(immediatelyDemoted.metrics.postDemotionVerifiedStreak).toBe(0);
      expect(immediatelyDemoted.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.ActiveRegressionDemotion,
      );

      // Add 9 verified outcomes strictly after demotedAt -> STILL Level 2.
      const nineAfter: Array<AutonomyTaskOutcomeRecord> = [];
      for (let i: number = 0; i < 9; i++) {
        const ts: Date = new Date(demotedAt.getTime() + (i + 1) * DAY_MS);
        nineAfter.push(
          makeOutcome(100 + i, {
            taskType: CodeFixTaskType.FixSensitiveDataInTelemetry,
            createdAt: ts,
            mergedAt: ts,
            settledAt: ts,
          }),
        );
      }

      const afterNine: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.FixSensitiveDataInTelemetry,
        outcomes: [...preHistoryTyped, ...nineAfter],
        activeDemotion,
        now: NOW,
      });

      expect(afterNine.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(afterNine.isDemoted).toBe(true);
      expect(afterNine.metrics.postDemotionVerifiedStreak).toBe(9);

      // Add 10th verified outcome strictly after demotedAt -> Level 3 RE-EARNED!
      const tenthTs: Date = new Date(demotedAt.getTime() + 10 * DAY_MS);
      const tenthAfter: AutonomyTaskOutcomeRecord = makeOutcome(110, {
        taskType: CodeFixTaskType.FixSensitiveDataInTelemetry,
        createdAt: tenthTs,
        mergedAt: tenthTs,
        settledAt: tenthTs,
      });

      const reEarned: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.FixSensitiveDataInTelemetry,
        outcomes: [...preHistoryTyped, ...nineAfter, tenthAfter],
        activeDemotion,
        now: NOW,
      });

      expect(reEarned.earnedLevel).toBe(AutonomyTrustLevel.AutoMergeCanary);
      expect(reEarned.isDemoted).toBe(false);
      expect(reEarned.activeDemotion).toBeNull();
      expect(reEarned.metrics.postDemotionVerifiedStreak).toBe(10);
    });

    test("enforces optional demotionCooldownHours even after streak is rebuilt, and fails closed on invalid demotedAt", () => {
      const demotedAt: Date = new Date(NOW.getTime() - 24 * HOUR_MS);
      const preHistory: Array<AutonomyTaskOutcomeRecord> = makeVerifiedHistory(
        20,
        {},
        50,
      );
      const postStreak: Array<AutonomyTaskOutcomeRecord> = [];

      for (let i: number = 0; i < 10; i++) {
        const ts: Date = new Date(demotedAt.getTime() + (i + 1) * HOUR_MS);
        postStreak.push(
          makeOutcome(200 + i, {
            createdAt: ts,
            mergedAt: ts,
            settledAt: ts,
          }),
        );
      }

      const activeDemotion: AutonomyDemotionRecord = {
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        previousLevel: AutonomyTrustLevel.AutoMergeCanary,
        demotedToLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
        demotedAt: demotedAt.toISOString(),
        reason: "Regressed.",
      };

      const inCooldown: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: [...preHistory, ...postStreak],
        activeDemotion,
        thresholds: { demotionCooldownHours: 72 },
        now: NOW,
      });

      expect(inCooldown.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(inCooldown.isDemoted).toBe(true);
      expect(inCooldown.blockingReasonCodes).toContain(
        AutonomyTrustBlockingReasonCode.DemotionCooldownActive,
      );

      const corruptedDemotion: AutonomyTrustEvaluation =
        AutonomyTrustScorer.score({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          taskType: CodeFixTaskType.ImproveInstrumentation,
          outcomes: [...preHistory, ...postStreak],
          activeDemotion: { ...activeDemotion, demotedAt: "not-a-date" },
          now: NOW,
        });
      expect(corruptedDemotion.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(corruptedDemotion.isDemoted).toBe(true);
    });
  });

  describe("allowlist, tenant isolation, and lookback window boundaries", () => {
    test("never graduates high-risk or forbidden task types to Level 3 even with 30 verified outcomes", () => {
      const blockedTypes: Array<CodeFixTaskType> = [
        ...NEVER_AUTO_MERGE_TASK_TYPES,
        CodeFixTaskType.FixFromIncident,
        CodeFixTaskType.FixPerformance,
        CodeFixTaskType.GitHubIssueFix,
      ];

      for (const taskType of blockedTypes) {
        const result: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          taskType,
          outcomes: makeVerifiedHistory(30, { taskType }),
          allowedTaskTypes: [taskType], // Even if misconfigured into custom allowlist!
          now: NOW,
        });

        expect(result.isAllowlistedTaskType).toBe(false);
        expect(result.earnedLevel).toBe(
          AutonomyTrustLevel.AutoPullRequestWithCiRepair,
        );
        expect(result.blockingReasonCodes).toContain(
          AutonomyTrustBlockingReasonCode.TaskTypeNotAllowlisted,
        );
      }
    });

    test("custom allowedTaskTypes narrows but never expands the default allowlist", () => {
      expect(
        AutonomyTrustScorer.isAllowlistedTaskType(
          CodeFixTaskType.ImproveTracing,
          [CodeFixTaskType.ImproveTracing],
        ),
      ).toBe(true);
      expect(
        AutonomyTrustScorer.isAllowlistedTaskType(
          CodeFixTaskType.ImproveLogging,
          [CodeFixTaskType.ImproveTracing],
        ),
      ).toBe(false);
      expect(
        AutonomyTrustScorer.isAllowlistedTaskType(
          CodeFixTaskType.FixInfrastructureCode,
          [CodeFixTaskType.FixInfrastructureCode],
        ),
      ).toBe(false);
    });

    test("isolates outcomes and demotions strictly by (projectId, codeRepositoryId, taskType) and lookback window", () => {
      const foreignOutcomes: Array<AutonomyTaskOutcomeRecord> = [
        ...makeVerifiedHistory(25, { projectId: OTHER_PROJECT_ID }),
        ...makeVerifiedHistory(25, { codeRepositoryId: OTHER_REPO_ID }),
        ...makeVerifiedHistory(25, {
          taskType: CodeFixTaskType.ImproveLogging,
        }),
        // Outside default 90-day lookback window
        ...makeVerifiedHistory(25, {}, 120),
        // Future-dated beyond now
        makeOutcome(999, {
          createdAt: new Date(NOW.getTime() + DAY_MS),
          mergedAt: new Date(NOW.getTime() + DAY_MS),
          settledAt: new Date(NOW.getTime() + DAY_MS),
        }),
      ];

      const isolated: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: foreignOutcomes,
        now: NOW,
      });

      expect(isolated.metrics.totalPullRequests).toBe(0);
      expect(isolated.earnedLevel).toBe(AutonomyTrustLevel.Manual);

      // Foreign demotion must NOT demote target tuple.
      const foreignDemotion: AutonomyDemotionRecord = {
        projectId: OTHER_PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        previousLevel: AutonomyTrustLevel.AutoMergeCanary,
        demotedToLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
        demotedAt: NOW.toISOString(),
        reason: "Foreign tenant regression.",
      };

      const unaffected: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        outcomes: makeVerifiedHistory(20),
        activeDemotion: foreignDemotion,
        now: NOW,
      });

      expect(unaffected.earnedLevel).toBe(AutonomyTrustLevel.AutoMergeCanary);
      expect(unaffected.isDemoted).toBe(false);
    });

    test("AutonomyTrustLevelHelper validates full SHA-1 and SHA-256 commit hashes and rejects short/malformed ones", () => {
      expect(AutonomyTrustLevelHelper.isValidCommitSha("a".repeat(40))).toBe(
        true,
      );
      expect(
        AutonomyTrustLevelHelper.isValidCommitSha("0123456789abcdef".repeat(4)),
      ).toBe(true);
      expect(AutonomyTrustLevelHelper.isValidCommitSha("abc1234")).toBe(false);
      expect(AutonomyTrustLevelHelper.isValidCommitSha("z".repeat(40))).toBe(
        false,
      );
      expect(AutonomyTrustLevelHelper.isValidCommitSha("")).toBe(false);
      expect(AutonomyTrustLevelHelper.normalizeCommitSha("A".repeat(40))).toBe(
        "a".repeat(40),
      );
    });
  });
});
