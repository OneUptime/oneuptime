import {
  AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
  AutonomyDemotionRecord,
  AutonomyPromotionProgress,
  AutonomyRequirementCheck,
  AutonomyTaskOutcomeRecord,
  AutonomyTrustBlockingReasonCode,
  AutonomyTrustEvaluation,
  AutonomyTrustLevel,
  AutonomyTrustLevelHelper,
  AutonomyTrustMetrics,
  AutonomyTrustThresholds,
  DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES,
  DEFAULT_AUTONOMY_TRUST_THRESHOLDS,
} from "../../Types/AI/AutonomyTrustLevel";
import CodeFixTaskType from "../../Types/AI/CodeFixTaskType";
import FixProductionStatus from "../../Types/AI/FixProductionStatus";
import FixPullRequestCiStatus from "../../Types/AI/FixPullRequestCiStatus";
import PullRequestState from "../../Types/CodeRepository/PullRequestState";

/*
 * EARNED AUTONOMY TRUST SCORER (Issue #13221).
 *
 * Pure, deterministic scorer computing per-(projectId, codeRepositoryId,
 * taskType) autonomy trust levels (Level 0..3) from real AI Results pull
 * request outcomes:
 *   - Acceptance rate: merged / (merged + closed unmerged)
 *   - CI green rate: Green / (Green + Red), excluding NoCiConfigured & Pending
 *   - Production verified rate: Verified / (Verified + Regressed)
 *   - Zero-regression streak: consecutive trailing Verified outcomes
 *   - Minimum sample size >= 20 hard floor for Level 3
 *   - Instant demotion back to Level 2 on any Regressed verdict, requiring a
 *     clean post-demotion Verified streak to re-earn Level 3
 *
 * HONESTY RULE (G9): every rate is null when its denominator is 0; small or
 * unverified samples never fabricate 100% or graduate prematurely.
 *
 * Pure and IO-free: safe to import from Common/Server, Workers, and UI.
 */

const HOUR_IN_MS: number = 60 * 60 * 1000;
const DAY_IN_MS: number = 24 * HOUR_IN_MS;

export interface AutonomyTrustScoreInput {
  projectId: string;
  codeRepositoryId: string;
  taskType: CodeFixTaskType;
  outcomes: ReadonlyArray<AutonomyTaskOutcomeRecord>;
  activeDemotion?: AutonomyDemotionRecord | null | undefined;
  /*
   * Optional allowlist override(s) from project/repository opt-in. Always
   * intersected with DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES so custom
   * configuration can only narrow (never expand into high-risk recipes).
   */
  allowedTaskTypes?: ReadonlyArray<CodeFixTaskType> | undefined;
  thresholds?: Partial<AutonomyTrustThresholds> | undefined;
  now?: Date | undefined;
}

interface NormalizedSettledOutcome {
  status: FixProductionStatus.Verified | FixProductionStatus.Regressed;
  timestampMs: number;
  pullRequestNumber: number;
  pullRequestId: string;
  originalIndex: number;
}

function normalizeId(value: string | null | undefined): string {
  if (typeof value !== "string") {
    return "";
  }

  return value.trim().toLowerCase();
}

function toTimestampMs(value: Date | string | null | undefined): number | null {
  if (value === null || value === undefined) {
    return null;
  }

  const time: number =
    value instanceof Date ? value.getTime() : Date.parse(value);

  return Number.isFinite(time) ? time : null;
}

function clampRate(value: number, fallback: number): number {
  if (!Number.isFinite(value)) {
    return fallback;
  }

  return Math.min(1, Math.max(0, value));
}

function clampPositiveInt(
  value: number,
  fallback: number,
  minValue: number = 1,
): number {
  if (!Number.isFinite(value) || value < minValue) {
    return Math.max(minValue, fallback);
  }

  return Math.max(minValue, Math.floor(value));
}

function clampNonNegative(value: number, fallback: number): number {
  if (!Number.isFinite(value) || value < 0) {
    return fallback;
  }

  return value;
}

function formatPercent(rate: number | null): string {
  if (rate === null || !Number.isFinite(rate)) {
    return "N/A";
  }

  return `${Math.round(rate * 100)}%`;
}

function formatThresholdPercent(rate: number): string {
  return `${Math.round(rate * 100)}%`;
}

function compareSettledOutcomes(
  a: NormalizedSettledOutcome,
  b: NormalizedSettledOutcome,
): number {
  if (a.timestampMs !== b.timestampMs) {
    return a.timestampMs - b.timestampMs;
  }

  if (a.pullRequestNumber !== b.pullRequestNumber) {
    return a.pullRequestNumber - b.pullRequestNumber;
  }

  if (a.pullRequestId !== b.pullRequestId) {
    return a.pullRequestId.localeCompare(b.pullRequestId);
  }

  return a.originalIndex - b.originalIndex;
}

function computeTrailingVerifiedStreak(
  sortedSettled: ReadonlyArray<NormalizedSettledOutcome>,
): number {
  let streak: number = 0;

  for (let i: number = sortedSettled.length - 1; i >= 0; i--) {
    const entry: NormalizedSettledOutcome = sortedSettled[i]!;

    if (entry.status === FixProductionStatus.Verified) {
      streak++;
    } else {
      break;
    }
  }

  return streak;
}

export default class AutonomyTrustScorer {
  public static getDefaultThresholds(): AutonomyTrustThresholds {
    return { ...DEFAULT_AUTONOMY_TRUST_THRESHOLDS };
  }

  /*
   * Resolves caller threshold overrides while enforcing safety floors:
   * Level 3 minimum sample size can NEVER drop below
   * AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE (20).
   */
  public static resolveThresholds(
    overrides?: Partial<AutonomyTrustThresholds> | undefined,
  ): AutonomyTrustThresholds {
    const defaults: AutonomyTrustThresholds = this.getDefaultThresholds();

    if (!overrides) {
      return defaults;
    }

    const level1MinSampleSize: number =
      overrides.level1MinSampleSize !== undefined
        ? clampPositiveInt(
            overrides.level1MinSampleSize,
            defaults.level1MinSampleSize,
          )
        : defaults.level1MinSampleSize;

    const level2MinSampleSize: number =
      overrides.level2MinSampleSize !== undefined
        ? clampPositiveInt(
            overrides.level2MinSampleSize,
            defaults.level2MinSampleSize,
            level1MinSampleSize,
          )
        : Math.max(level1MinSampleSize, defaults.level2MinSampleSize);

    const level3MinSampleSize: number =
      overrides.level3MinSampleSize !== undefined
        ? clampPositiveInt(
            overrides.level3MinSampleSize,
            defaults.level3MinSampleSize,
            Math.max(AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE, level2MinSampleSize),
          )
        : Math.max(
            AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
            level2MinSampleSize,
            defaults.level3MinSampleSize,
          );

    const level3MinCiObserved: number =
      overrides.level3MinCiObserved !== undefined
        ? clampPositiveInt(
            overrides.level3MinCiObserved,
            defaults.level3MinCiObserved,
            AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
          )
        : Math.max(
            AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
            defaults.level3MinCiObserved,
          );

    const level3MinSettledVerifications: number =
      overrides.level3MinSettledVerifications !== undefined
        ? clampPositiveInt(
            overrides.level3MinSettledVerifications,
            defaults.level3MinSettledVerifications,
            AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
          )
        : Math.max(
            AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
            defaults.level3MinSettledVerifications,
          );

    return {
      lookbackWindowDays:
        overrides.lookbackWindowDays !== undefined
          ? clampPositiveInt(
              overrides.lookbackWindowDays,
              defaults.lookbackWindowDays,
            )
          : defaults.lookbackWindowDays,
      level1MinSampleSize,
      level1MinAcceptanceRate:
        overrides.level1MinAcceptanceRate !== undefined
          ? clampRate(
              overrides.level1MinAcceptanceRate,
              defaults.level1MinAcceptanceRate,
            )
          : defaults.level1MinAcceptanceRate,
      level1MinCiGreenRate:
        overrides.level1MinCiGreenRate !== undefined
          ? clampRate(
              overrides.level1MinCiGreenRate,
              defaults.level1MinCiGreenRate,
            )
          : defaults.level1MinCiGreenRate,
      level2MinSampleSize,
      level2MinAcceptanceRate:
        overrides.level2MinAcceptanceRate !== undefined
          ? clampRate(
              overrides.level2MinAcceptanceRate,
              defaults.level2MinAcceptanceRate,
            )
          : defaults.level2MinAcceptanceRate,
      level2MinCiObserved:
        overrides.level2MinCiObserved !== undefined
          ? clampPositiveInt(
              overrides.level2MinCiObserved,
              defaults.level2MinCiObserved,
            )
          : defaults.level2MinCiObserved,
      level2MinCiGreenRate:
        overrides.level2MinCiGreenRate !== undefined
          ? clampRate(
              overrides.level2MinCiGreenRate,
              defaults.level2MinCiGreenRate,
            )
          : defaults.level2MinCiGreenRate,
      level2MinSettledVerifications:
        overrides.level2MinSettledVerifications !== undefined
          ? clampPositiveInt(
              overrides.level2MinSettledVerifications,
              defaults.level2MinSettledVerifications,
            )
          : defaults.level2MinSettledVerifications,
      level2MinVerifiedRate:
        overrides.level2MinVerifiedRate !== undefined
          ? clampRate(
              overrides.level2MinVerifiedRate,
              defaults.level2MinVerifiedRate,
            )
          : defaults.level2MinVerifiedRate,
      level3MinSampleSize,
      level3MinAcceptanceRate:
        overrides.level3MinAcceptanceRate !== undefined
          ? clampRate(
              overrides.level3MinAcceptanceRate,
              defaults.level3MinAcceptanceRate,
            )
          : defaults.level3MinAcceptanceRate,
      level3MinCiObserved,
      level3MinCiGreenRate:
        overrides.level3MinCiGreenRate !== undefined
          ? clampRate(
              overrides.level3MinCiGreenRate,
              defaults.level3MinCiGreenRate,
            )
          : defaults.level3MinCiGreenRate,
      level3MinSettledVerifications,
      level3MinVerifiedRate:
        overrides.level3MinVerifiedRate !== undefined
          ? clampRate(
              overrides.level3MinVerifiedRate,
              defaults.level3MinVerifiedRate,
            )
          : defaults.level3MinVerifiedRate,
      level3MinZeroRegressionStreak:
        overrides.level3MinZeroRegressionStreak !== undefined
          ? clampPositiveInt(
              overrides.level3MinZeroRegressionStreak,
              defaults.level3MinZeroRegressionStreak,
            )
          : defaults.level3MinZeroRegressionStreak,
      demotionCooldownHours:
        overrides.demotionCooldownHours !== undefined
          ? clampNonNegative(
              overrides.demotionCooldownHours,
              defaults.demotionCooldownHours,
            )
          : defaults.demotionCooldownHours,
    };
  }

  /*
   * Whether a task type is allowlisted for Level 3 auto-merge.
   * Never-auto-merge task types are rejected unconditionally; custom allowlists
   * can only narrow DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES.
   */
  public static isAllowlistedTaskType(
    taskType: CodeFixTaskType,
    customAllowlist?: ReadonlyArray<CodeFixTaskType> | undefined,
  ): boolean {
    if (AutonomyTrustLevelHelper.isNeverAutoMergeTaskType(taskType)) {
      return false;
    }

    if (!DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES.includes(taskType)) {
      return false;
    }

    if (customAllowlist !== undefined) {
      return customAllowlist.includes(taskType);
    }

    return true;
  }

  /*
   * Computes the earned AutonomyTrustLevel (0..3) and full metric breakdown
   * for a single (projectId, codeRepositoryId, taskType) tuple.
   */
  public static score(input: AutonomyTrustScoreInput): AutonomyTrustEvaluation {
    const now: Date = input.now || new Date();
    const nowMs: number = now.getTime();
    const evaluatedAt: string = now.toISOString();
    const thresholds: AutonomyTrustThresholds = this.resolveThresholds(
      input.thresholds,
    );
    const windowStartMs: number =
      nowMs - thresholds.lookbackWindowDays * DAY_IN_MS;

    const targetProjectId: string = normalizeId(input.projectId);
    const targetRepoId: string = normalizeId(input.codeRepositoryId);
    const targetTaskType: CodeFixTaskType = input.taskType;

    let totalPullRequests: number = 0;
    let mergedCount: number = 0;
    let closedUnmergedCount: number = 0;
    let openCount: number = 0;
    let ciGreenCount: number = 0;
    let ciFailedCount: number = 0;
    let verifiedCount: number = 0;
    let regressedCount: number = 0;
    let unverifiableCount: number = 0;
    let pendingVerificationCount: number = 0;

    const settledOutcomes: Array<NormalizedSettledOutcome> = [];

    const outcomes: ReadonlyArray<AutonomyTaskOutcomeRecord> = Array.isArray(
      input.outcomes,
    )
      ? input.outcomes
      : [];

    for (let index: number = 0; index < outcomes.length; index++) {
      const outcome: AutonomyTaskOutcomeRecord | undefined = outcomes[index];

      if (!outcome) {
        continue;
      }

      // Strict tenant, repository, and taskType scoping.
      if (
        normalizeId(outcome.projectId) !== targetProjectId ||
        normalizeId(outcome.codeRepositoryId) !== targetRepoId ||
        outcome.taskType !== targetTaskType
      ) {
        continue;
      }

      const effectiveTimestampMs: number | null =
        toTimestampMs(outcome.settledAt) ??
        toTimestampMs(outcome.mergedAt) ??
        toTimestampMs(outcome.createdAt);

      if (
        effectiveTimestampMs === null ||
        effectiveTimestampMs < windowStartMs ||
        effectiveTimestampMs > nowMs
      ) {
        continue;
      }

      totalPullRequests++;

      if (outcome.pullRequestState === PullRequestState.Merged) {
        mergedCount++;
      } else if (outcome.pullRequestState === PullRequestState.Closed) {
        closedUnmergedCount++;
      } else if (outcome.pullRequestState === PullRequestState.Open) {
        openCount++;
      }

      // G9 honesty rule: only Green and Red count as observed CI outcomes.
      if (outcome.ciStatus === FixPullRequestCiStatus.Green) {
        ciGreenCount++;
      } else if (outcome.ciStatus === FixPullRequestCiStatus.Red) {
        ciFailedCount++;
      }

      // Production verification outcomes only apply to merged pull requests.
      if (outcome.pullRequestState === PullRequestState.Merged) {
        if (outcome.productionStatus === FixProductionStatus.Verified) {
          verifiedCount++;
          settledOutcomes.push({
            status: FixProductionStatus.Verified,
            timestampMs: effectiveTimestampMs,
            pullRequestNumber: outcome.pullRequestNumber ?? 0,
            pullRequestId: outcome.pullRequestId || "",
            originalIndex: index,
          });
        } else if (outcome.productionStatus === FixProductionStatus.Regressed) {
          regressedCount++;
          settledOutcomes.push({
            status: FixProductionStatus.Regressed,
            timestampMs: effectiveTimestampMs,
            pullRequestNumber: outcome.pullRequestNumber ?? 0,
            pullRequestId: outcome.pullRequestId || "",
            originalIndex: index,
          });
        } else if (
          outcome.productionStatus === FixProductionStatus.Unverifiable
        ) {
          unverifiableCount++;
        } else if (
          outcome.productionStatus === FixProductionStatus.AwaitingDeploy ||
          outcome.productionStatus === FixProductionStatus.Watching
        ) {
          pendingVerificationCount++;
        }
      }
    }

    settledOutcomes.sort(compareSettledOutcomes);

    const decidedPullRequests: number = mergedCount + closedUnmergedCount;
    const acceptanceRate: number | null =
      decidedPullRequests > 0 ? mergedCount / decidedPullRequests : null;

    const ciObservedCount: number = ciGreenCount + ciFailedCount;
    const ciGreenRate: number | null =
      ciObservedCount > 0 ? ciGreenCount / ciObservedCount : null;

    const settledVerificationCount: number = verifiedCount + regressedCount;
    const verifiedRate: number | null =
      settledVerificationCount > 0
        ? verifiedCount / settledVerificationCount
        : null;

    const zeroRegressionStreak: number =
      computeTrailingVerifiedStreak(settledOutcomes);

    let lastRegressedAtMs: number | null = null;
    for (let i: number = settledOutcomes.length - 1; i >= 0; i--) {
      if (settledOutcomes[i]!.status === FixProductionStatus.Regressed) {
        lastRegressedAtMs = settledOutcomes[i]!.timestampMs;
        break;
      }
    }

    // Validate optional demotion record against the target tuple.
    const matchedDemotion: AutonomyDemotionRecord | null =
      input.activeDemotion &&
      normalizeId(input.activeDemotion.projectId) === targetProjectId &&
      normalizeId(input.activeDemotion.codeRepositoryId) === targetRepoId &&
      input.activeDemotion.taskType === targetTaskType
        ? input.activeDemotion
        : null;

    let postDemotionVerifiedStreak: number = zeroRegressionStreak;
    let isDemotionActive: boolean = false;
    let isDemotionCooldownActive: boolean = false;
    let demotionCooldownEndsAtIso: string | null = null;

    if (matchedDemotion) {
      const demotedAtMs: number | null = toTimestampMs(
        matchedDemotion.demotedAt,
      );

      if (demotedAtMs === null) {
        // Fail closed on unparseable demotion timestamp.
        postDemotionVerifiedStreak = 0;
        isDemotionActive = true;
      } else {
        const postDemotionSettled: Array<NormalizedSettledOutcome> =
          settledOutcomes.filter((entry: NormalizedSettledOutcome): boolean => {
            return entry.timestampMs > demotedAtMs;
          });

        postDemotionVerifiedStreak =
          computeTrailingVerifiedStreak(postDemotionSettled);

        const cooldownMs: number =
          thresholds.demotionCooldownHours * HOUR_IN_MS;

        if (cooldownMs > 0 && nowMs - demotedAtMs < cooldownMs) {
          isDemotionCooldownActive = true;
          demotionCooldownEndsAtIso = new Date(
            demotedAtMs + cooldownMs,
          ).toISOString();
        }

        if (
          postDemotionVerifiedStreak <
            thresholds.level3MinZeroRegressionStreak ||
          isDemotionCooldownActive
        ) {
          isDemotionActive = true;
        }
      }
    }

    const metrics: AutonomyTrustMetrics = {
      totalPullRequests,
      mergedCount,
      closedUnmergedCount,
      openCount,
      decidedPullRequests,
      acceptanceRate,
      ciGreenCount,
      ciFailedCount,
      ciObservedCount,
      ciGreenRate,
      verifiedCount,
      regressedCount,
      unverifiableCount,
      pendingVerificationCount,
      settledVerificationCount,
      verifiedRate,
      zeroRegressionStreak,
      postDemotionVerifiedStreak,
      lastRegressedAt:
        lastRegressedAtMs !== null
          ? new Date(lastRegressedAtMs).toISOString()
          : null,
    };

    const isAllowlistedTaskType: boolean = this.isAllowlistedTaskType(
      targetTaskType,
      input.allowedTaskTypes,
    );

    // Evaluate progressive level checks (0 -> 1 -> 2 -> 3).
    const level1Checks: Array<AutonomyRequirementCheck> =
      this.evaluateLevel1Checks(metrics, thresholds);
    const passesLevel1: boolean = level1Checks.every(
      (check: AutonomyRequirementCheck): boolean => {
        return check.met;
      },
    );

    const level2Checks: Array<AutonomyRequirementCheck> =
      this.evaluateLevel2Checks(metrics, thresholds);
    const passesLevel2: boolean =
      passesLevel1 &&
      level2Checks.every((check: AutonomyRequirementCheck): boolean => {
        return check.met;
      });

    const level3BaseChecks: Array<AutonomyRequirementCheck> =
      this.evaluateLevel3Checks({
        metrics,
        thresholds,
        isAllowlistedTaskType,
        taskType: targetTaskType,
      });
    const passesLevel3Base: boolean =
      passesLevel2 &&
      level3BaseChecks.every((check: AutonomyRequirementCheck): boolean => {
        return check.met;
      });

    const rawLevelBeforeDemotion: AutonomyTrustLevel = passesLevel3Base
      ? AutonomyTrustLevel.AutoMergeCanary
      : passesLevel2
        ? AutonomyTrustLevel.AutoPullRequestWithCiRepair
        : passesLevel1
          ? AutonomyTrustLevel.AutoPullRequest
          : AutonomyTrustLevel.Manual;

    // Instant demotion cap back to Level 2 when an active regression demotion holds.
    const earnedLevel: AutonomyTrustLevel = isDemotionActive
      ? (Math.min(
          rawLevelBeforeDemotion,
          AutonomyTrustLevel.AutoPullRequestWithCiRepair,
        ) as AutonomyTrustLevel)
      : rawLevelBeforeDemotion;

    const effectiveActiveDemotion: AutonomyDemotionRecord | null =
      isDemotionActive ? matchedDemotion : null;

    // Build promotion progress and blocking reasons for the next target level.
    let nextLevel: AutonomyTrustLevel | null = null;
    let promotionProgress: AutonomyPromotionProgress | null = null;
    const blockingReasonCodes: Array<AutonomyTrustBlockingReasonCode> = [];
    const blockingReasons: Array<string> = [];

    if (earnedLevel < AutonomyTrustLevel.AutoMergeCanary) {
      nextLevel = (earnedLevel + 1) as AutonomyTrustLevel;
      let targetChecks: Array<AutonomyRequirementCheck>;

      if (nextLevel === AutonomyTrustLevel.AutoPullRequest) {
        targetChecks = level1Checks;
      } else if (nextLevel === AutonomyTrustLevel.AutoPullRequestWithCiRepair) {
        targetChecks = level2Checks;
      } else {
        targetChecks = [...level3BaseChecks];

        if (isDemotionActive && matchedDemotion) {
          targetChecks.push({
            code: AutonomyTrustBlockingReasonCode.ActiveRegressionDemotion,
            met: false,
            currentValue: postDemotionVerifiedStreak,
            requiredValue: thresholds.level3MinZeroRegressionStreak,
            message: `Demoted to Level 2 after production regression${
              matchedDemotion.regressedPullRequestNumber
                ? ` on PR #${matchedDemotion.regressedPullRequestNumber}`
                : ""
            }; need ${thresholds.level3MinZeroRegressionStreak} consecutive verified fixes after demotion to re-earn Level 3 (currently ${postDemotionVerifiedStreak}/${thresholds.level3MinZeroRegressionStreak}).`,
          });

          if (isDemotionCooldownActive && demotionCooldownEndsAtIso) {
            targetChecks.push({
              code: AutonomyTrustBlockingReasonCode.DemotionCooldownActive,
              met: false,
              message: `Post-regression demotion cooldown is active until ${demotionCooldownEndsAtIso}.`,
            });
          }
        }
      }

      const metCount: number = targetChecks.filter(
        (check: AutonomyRequirementCheck): boolean => {
          return check.met;
        },
      ).length;

      promotionProgress = {
        targetLevel: nextLevel,
        targetLevelLabel: AutonomyTrustLevelHelper.getLabel(nextLevel),
        requirementsMet: metCount,
        requirementsTotal: targetChecks.length,
        checks: targetChecks,
      };

      for (const check of targetChecks) {
        if (!check.met) {
          if (!blockingReasonCodes.includes(check.code)) {
            blockingReasonCodes.push(check.code);
          }
          blockingReasons.push(check.message);
        }
      }
    }

    return {
      projectId: input.projectId,
      codeRepositoryId: input.codeRepositoryId,
      taskType: targetTaskType,
      earnedLevel,
      earnedLevelLabel: AutonomyTrustLevelHelper.getLabel(earnedLevel),
      rawLevelBeforeDemotion,
      isDemoted: isDemotionActive,
      activeDemotion: effectiveActiveDemotion,
      isAllowlistedTaskType,
      metrics,
      nextLevel,
      promotionProgress,
      blockingReasonCodes,
      blockingReasons,
      evaluatedAt,
      lookbackWindowDays: thresholds.lookbackWindowDays,
    };
  }

  private static evaluateLevel1Checks(
    metrics: AutonomyTrustMetrics,
    thresholds: AutonomyTrustThresholds,
  ): Array<AutonomyRequirementCheck> {
    const checks: Array<AutonomyRequirementCheck> = [];

    const sampleMet: boolean =
      metrics.decidedPullRequests >= thresholds.level1MinSampleSize;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.InsufficientSampleSize,
      met: sampleMet,
      currentValue: metrics.decidedPullRequests,
      requiredValue: thresholds.level1MinSampleSize,
      message: sampleMet
        ? `Decided pull requests (${metrics.decidedPullRequests}) meet the Level 1 minimum (${thresholds.level1MinSampleSize}).`
        : `Need at least ${thresholds.level1MinSampleSize} decided pull requests for Level 1 (currently ${metrics.decidedPullRequests}/${thresholds.level1MinSampleSize}).`,
    });

    const acceptanceMet: boolean =
      metrics.acceptanceRate !== null &&
      metrics.acceptanceRate >= thresholds.level1MinAcceptanceRate;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.AcceptanceRateBelowThreshold,
      met: acceptanceMet,
      currentValue: metrics.acceptanceRate,
      requiredValue: thresholds.level1MinAcceptanceRate,
      message: acceptanceMet
        ? `Acceptance rate (${formatPercent(metrics.acceptanceRate)}) meets the Level 1 floor (${formatThresholdPercent(thresholds.level1MinAcceptanceRate)}).`
        : `Acceptance rate (${formatPercent(metrics.acceptanceRate)}) is below the ${formatThresholdPercent(thresholds.level1MinAcceptanceRate)} Level 1 threshold.`,
    });

    // For Level 1, if CI observations exist they must meet the floor.
    const ciMet: boolean =
      metrics.ciObservedCount === 0 ||
      (metrics.ciGreenRate !== null &&
        metrics.ciGreenRate >= thresholds.level1MinCiGreenRate);
    checks.push({
      code: AutonomyTrustBlockingReasonCode.CiGreenRateBelowThreshold,
      met: ciMet,
      currentValue: metrics.ciGreenRate,
      requiredValue: thresholds.level1MinCiGreenRate,
      message: ciMet
        ? metrics.ciObservedCount === 0
          ? "No CI failures observed for Level 1."
          : `CI green rate (${formatPercent(metrics.ciGreenRate)}) meets the Level 1 floor (${formatThresholdPercent(thresholds.level1MinCiGreenRate)}).`
        : `CI green rate (${formatPercent(metrics.ciGreenRate)}) is below the ${formatThresholdPercent(thresholds.level1MinCiGreenRate)} Level 1 threshold.`,
    });

    return checks;
  }

  private static evaluateLevel2Checks(
    metrics: AutonomyTrustMetrics,
    thresholds: AutonomyTrustThresholds,
  ): Array<AutonomyRequirementCheck> {
    const checks: Array<AutonomyRequirementCheck> = [];

    const sampleMet: boolean =
      metrics.decidedPullRequests >= thresholds.level2MinSampleSize;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.InsufficientSampleSize,
      met: sampleMet,
      currentValue: metrics.decidedPullRequests,
      requiredValue: thresholds.level2MinSampleSize,
      message: sampleMet
        ? `Decided pull requests (${metrics.decidedPullRequests}) meet the Level 2 minimum (${thresholds.level2MinSampleSize}).`
        : `Need at least ${thresholds.level2MinSampleSize} decided pull requests for Level 2 (currently ${metrics.decidedPullRequests}/${thresholds.level2MinSampleSize}).`,
    });

    const acceptanceMet: boolean =
      metrics.acceptanceRate !== null &&
      metrics.acceptanceRate >= thresholds.level2MinAcceptanceRate;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.AcceptanceRateBelowThreshold,
      met: acceptanceMet,
      currentValue: metrics.acceptanceRate,
      requiredValue: thresholds.level2MinAcceptanceRate,
      message: acceptanceMet
        ? `Acceptance rate (${formatPercent(metrics.acceptanceRate)}) meets the Level 2 floor (${formatThresholdPercent(thresholds.level2MinAcceptanceRate)}).`
        : `Acceptance rate (${formatPercent(metrics.acceptanceRate)}) is below the ${formatThresholdPercent(thresholds.level2MinAcceptanceRate)} Level 2 threshold.`,
    });

    const ciCountMet: boolean =
      metrics.ciObservedCount >= thresholds.level2MinCiObserved;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.InsufficientCiObservations,
      met: ciCountMet,
      currentValue: metrics.ciObservedCount,
      requiredValue: thresholds.level2MinCiObserved,
      message: ciCountMet
        ? `Observed CI runs (${metrics.ciObservedCount}) meet the Level 2 minimum (${thresholds.level2MinCiObserved}).`
        : `Need at least ${thresholds.level2MinCiObserved} pull requests with observed CI results for Level 2 (currently ${metrics.ciObservedCount}/${thresholds.level2MinCiObserved}).`,
    });

    const ciRateMet: boolean =
      metrics.ciGreenRate !== null &&
      metrics.ciGreenRate >= thresholds.level2MinCiGreenRate;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.CiGreenRateBelowThreshold,
      met: ciRateMet,
      currentValue: metrics.ciGreenRate,
      requiredValue: thresholds.level2MinCiGreenRate,
      message: ciRateMet
        ? `CI green rate (${formatPercent(metrics.ciGreenRate)}) meets the Level 2 floor (${formatThresholdPercent(thresholds.level2MinCiGreenRate)}).`
        : `CI green rate (${formatPercent(metrics.ciGreenRate)}) is below the ${formatThresholdPercent(thresholds.level2MinCiGreenRate)} Level 2 threshold.`,
    });

    const verifiedCountMet: boolean =
      metrics.settledVerificationCount >=
      thresholds.level2MinSettledVerifications;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.InsufficientVerifiedObservations,
      met: verifiedCountMet,
      currentValue: metrics.settledVerificationCount,
      requiredValue: thresholds.level2MinSettledVerifications,
      message: verifiedCountMet
        ? `Settled production verifications (${metrics.settledVerificationCount}) meet the Level 2 minimum (${thresholds.level2MinSettledVerifications}).`
        : `Need at least ${thresholds.level2MinSettledVerifications} settled production verifications for Level 2 (currently ${metrics.settledVerificationCount}/${thresholds.level2MinSettledVerifications}).`,
    });

    const verifiedRateMet: boolean =
      metrics.verifiedRate !== null &&
      metrics.verifiedRate >= thresholds.level2MinVerifiedRate;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.VerifiedRateBelowThreshold,
      met: verifiedRateMet,
      currentValue: metrics.verifiedRate,
      requiredValue: thresholds.level2MinVerifiedRate,
      message: verifiedRateMet
        ? `Production verified rate (${formatPercent(metrics.verifiedRate)}) meets the Level 2 floor (${formatThresholdPercent(thresholds.level2MinVerifiedRate)}).`
        : `Production verified rate (${formatPercent(metrics.verifiedRate)}) is below the ${formatThresholdPercent(thresholds.level2MinVerifiedRate)} Level 2 threshold.`,
    });

    return checks;
  }

  private static evaluateLevel3Checks(data: {
    metrics: AutonomyTrustMetrics;
    thresholds: AutonomyTrustThresholds;
    isAllowlistedTaskType: boolean;
    taskType: CodeFixTaskType;
  }): Array<AutonomyRequirementCheck> {
    const { metrics, thresholds, isAllowlistedTaskType, taskType } = data;
    const checks: Array<AutonomyRequirementCheck> = [];

    checks.push({
      code: AutonomyTrustBlockingReasonCode.TaskTypeNotAllowlisted,
      met: isAllowlistedTaskType,
      message: isAllowlistedTaskType
        ? `Task type ${taskType} is allowlisted for Level 3 auto-merge.`
        : `Task type ${taskType} is not allowlisted for Level 3 policy-gated auto-merge.`,
    });

    const sampleMet: boolean =
      metrics.decidedPullRequests >= thresholds.level3MinSampleSize;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.InsufficientSampleSize,
      met: sampleMet,
      currentValue: metrics.decidedPullRequests,
      requiredValue: thresholds.level3MinSampleSize,
      message: sampleMet
        ? `Decided pull requests (${metrics.decidedPullRequests}) meet the Level 3 minimum (${thresholds.level3MinSampleSize}).`
        : `Need at least ${thresholds.level3MinSampleSize} decided pull requests for Level 3 (currently ${metrics.decidedPullRequests}/${thresholds.level3MinSampleSize}).`,
    });

    const acceptanceMet: boolean =
      metrics.acceptanceRate !== null &&
      metrics.acceptanceRate >= thresholds.level3MinAcceptanceRate;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.AcceptanceRateBelowThreshold,
      met: acceptanceMet,
      currentValue: metrics.acceptanceRate,
      requiredValue: thresholds.level3MinAcceptanceRate,
      message: acceptanceMet
        ? `Acceptance rate (${formatPercent(metrics.acceptanceRate)}) meets the Level 3 floor (${formatThresholdPercent(thresholds.level3MinAcceptanceRate)}).`
        : `Acceptance rate (${formatPercent(metrics.acceptanceRate)}) is below the ${formatThresholdPercent(thresholds.level3MinAcceptanceRate)} Level 3 threshold.`,
    });

    const ciCountMet: boolean =
      metrics.ciObservedCount >= thresholds.level3MinCiObserved;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.InsufficientCiObservations,
      met: ciCountMet,
      currentValue: metrics.ciObservedCount,
      requiredValue: thresholds.level3MinCiObserved,
      message: ciCountMet
        ? `Observed CI runs (${metrics.ciObservedCount}) meet the Level 3 minimum (${thresholds.level3MinCiObserved}).`
        : `Need at least ${thresholds.level3MinCiObserved} pull requests with observed CI results for Level 3 (currently ${metrics.ciObservedCount}/${thresholds.level3MinCiObserved}).`,
    });

    const ciRateMet: boolean =
      metrics.ciGreenRate !== null &&
      metrics.ciGreenRate >= thresholds.level3MinCiGreenRate;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.CiGreenRateBelowThreshold,
      met: ciRateMet,
      currentValue: metrics.ciGreenRate,
      requiredValue: thresholds.level3MinCiGreenRate,
      message: ciRateMet
        ? `CI green rate (${formatPercent(metrics.ciGreenRate)}) meets the Level 3 floor (${formatThresholdPercent(thresholds.level3MinCiGreenRate)}).`
        : `CI green rate (${formatPercent(metrics.ciGreenRate)}) is below the ${formatThresholdPercent(thresholds.level3MinCiGreenRate)} Level 3 threshold.`,
    });

    const verifiedCountMet: boolean =
      metrics.settledVerificationCount >=
      thresholds.level3MinSettledVerifications;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.InsufficientVerifiedObservations,
      met: verifiedCountMet,
      currentValue: metrics.settledVerificationCount,
      requiredValue: thresholds.level3MinSettledVerifications,
      message: verifiedCountMet
        ? `Settled production verifications (${metrics.settledVerificationCount}) meet the Level 3 minimum (${thresholds.level3MinSettledVerifications}).`
        : `Need at least ${thresholds.level3MinSettledVerifications} settled production verifications for Level 3 (currently ${metrics.settledVerificationCount}/${thresholds.level3MinSettledVerifications}).`,
    });

    const verifiedRateMet: boolean =
      metrics.verifiedRate !== null &&
      metrics.verifiedRate >= thresholds.level3MinVerifiedRate;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.VerifiedRateBelowThreshold,
      met: verifiedRateMet,
      currentValue: metrics.verifiedRate,
      requiredValue: thresholds.level3MinVerifiedRate,
      message: verifiedRateMet
        ? `Production verified rate (${formatPercent(metrics.verifiedRate)}) meets the Level 3 floor (${formatThresholdPercent(thresholds.level3MinVerifiedRate)}).`
        : `Production verified rate (${formatPercent(metrics.verifiedRate)}) is below the ${formatThresholdPercent(thresholds.level3MinVerifiedRate)} Level 3 threshold.`,
    });

    const streakMet: boolean =
      metrics.zeroRegressionStreak >= thresholds.level3MinZeroRegressionStreak;
    checks.push({
      code: AutonomyTrustBlockingReasonCode.ZeroRegressionStreakInsufficient,
      met: streakMet,
      currentValue: metrics.zeroRegressionStreak,
      requiredValue: thresholds.level3MinZeroRegressionStreak,
      message: streakMet
        ? `Zero-regression streak (${metrics.zeroRegressionStreak}) meets the Level 3 minimum (${thresholds.level3MinZeroRegressionStreak}).`
        : `Zero-regression streak is ${metrics.zeroRegressionStreak}/${thresholds.level3MinZeroRegressionStreak} consecutive verified fixes${
            metrics.lastRegressedAt
              ? ` since last regression (${metrics.lastRegressedAt})`
              : ""
          }.`,
    });

    return checks;
  }
}
