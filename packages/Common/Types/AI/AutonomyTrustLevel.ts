import CodeFixTaskType from "./CodeFixTaskType";
import FixProductionStatus from "./FixProductionStatus";
import FixPullRequestCiStatus from "./FixPullRequestCiStatus";
import FixVerificationStatus from "./FixVerificationStatus";
import PullRequestState from "../CodeRepository/PullRequestState";
import {
  PolicyAuditRecord,
  PolicyEvaluationDecision,
} from "../Policy/PolicyGateway";

/*
 * EARNED AUTONOMY TRUST LADDER & POLICY-GATED AUTO-MERGE TYPES (Issue #13221).
 *
 * Defines the strictly opt-in, quantitatively earned trust progression for
 * OneUptime AI code fixes scoped per (projectId, codeRepositoryId, taskType):
 *
 *   Level 0 — Manual:
 *     Human initiates fixes and reviews/merges every pull request.
 *   Level 1 — Auto-PR:
 *     OneUptime may open fix pull requests automatically for human review.
 *   Level 2 — Auto-PR + CI Self-Repair:
 *     OneUptime opens fix pull requests and automatically repairs failing CI
 *     checks up to the bounded repair cap.
 *   Level 3 — Policy-Gated Auto-Merge into Canary:
 *     Earned ONLY after a trustworthy sample corpus (>= 20 outcomes), high
 *     acceptance / CI green / production-verified rates, and an unbroken
 *     zero-regression streak — AND still requires explicit project + repository
 *     opt-in, allowlisted low-risk task type, green CI, clean ProductionReview
 *     with zero sensitive-data leaks, passing BuildVerification / Red-to-Green
 *     evidence, SLO deploymentsAllowed === true, non-private record fencing,
 *     valid commit SHA lock, and G1 PolicyGatewayService approval.
 *
 * Any production `Regressed` verdict instantly demotes trust back to Level 2.
 *
 * Pure and IO-free: safe to import from Common/Server, Workers, and UI.
 */

export enum AutonomyTrustLevel {
  Manual = 0,
  AutoPullRequest = 1,
  AutoPullRequestWithCiRepair = 2,
  AutoMergeCanary = 3,
}

export const AUTONOMY_TRUST_LEVEL_LABELS: Readonly<
  Record<AutonomyTrustLevel, string>
> = {
  [AutonomyTrustLevel.Manual]: "Level 0: Manual",
  [AutonomyTrustLevel.AutoPullRequest]: "Level 1: Auto-PR",
  [AutonomyTrustLevel.AutoPullRequestWithCiRepair]:
    "Level 2: Auto-PR + CI Self-Repair",
  [AutonomyTrustLevel.AutoMergeCanary]:
    "Level 3: Policy-Gated Auto-Merge into Canary",
};

export const AUTONOMY_TRUST_LEVEL_DESCRIPTIONS: Readonly<
  Record<AutonomyTrustLevel, string>
> = {
  [AutonomyTrustLevel.Manual]:
    "Human-initiated fixes only; every pull request requires manual review and merge.",
  [AutonomyTrustLevel.AutoPullRequest]:
    "OneUptime opens fix pull requests automatically for human review and merge.",
  [AutonomyTrustLevel.AutoPullRequestWithCiRepair]:
    "OneUptime opens fix pull requests and runs bounded automatic CI self-repair on failing checks.",
  [AutonomyTrustLevel.AutoMergeCanary]:
    "OneUptime may auto-merge allowlisted low-risk pull requests into canary when every safety, verification, SLO, and policy gate passes.",
};

/*
 * Hard floor for Level 3 graduation: aligned with
 * EvalScores.MINIMUM_TRUSTWORTHY_CORPUS_SIZE (20). Even custom threshold
 * overrides cannot lower the Level 3 minimum sample size below this floor.
 */
export const AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE: number = 20;

export const DEFAULT_AUTONOMY_LOOKBACK_WINDOW_DAYS: number = 90;

export interface AutonomyTrustThresholds {
  lookbackWindowDays: number;
  // Level 1 (Auto-PR) thresholds
  level1MinSampleSize: number;
  level1MinAcceptanceRate: number;
  level1MinCiGreenRate: number;
  // Level 2 (Auto-PR + CI Self-Repair) thresholds
  level2MinSampleSize: number;
  level2MinAcceptanceRate: number;
  level2MinCiObserved: number;
  level2MinCiGreenRate: number;
  level2MinSettledVerifications: number;
  level2MinVerifiedRate: number;
  // Level 3 (Policy-Gated Auto-Merge into Canary) thresholds
  level3MinSampleSize: number;
  level3MinAcceptanceRate: number;
  level3MinCiObserved: number;
  level3MinCiGreenRate: number;
  level3MinSettledVerifications: number;
  level3MinVerifiedRate: number;
  level3MinZeroRegressionStreak: number;
  // Optional minimum hours after a regression demotion before Level 3 can be re-earned.
  demotionCooldownHours: number;
}

export const DEFAULT_AUTONOMY_TRUST_THRESHOLDS: Readonly<AutonomyTrustThresholds> =
  {
    lookbackWindowDays: DEFAULT_AUTONOMY_LOOKBACK_WINDOW_DAYS,
    level1MinSampleSize: 3,
    level1MinAcceptanceRate: 0.6,
    level1MinCiGreenRate: 0.6,
    level2MinSampleSize: 10,
    level2MinAcceptanceRate: 0.75,
    level2MinCiObserved: 5,
    level2MinCiGreenRate: 0.75,
    level2MinSettledVerifications: 5,
    level2MinVerifiedRate: 0.8,
    level3MinSampleSize: AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
    level3MinAcceptanceRate: 0.9,
    level3MinCiObserved: AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
    level3MinCiGreenRate: 0.9,
    level3MinSettledVerifications: AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
    level3MinVerifiedRate: 0.95,
    level3MinZeroRegressionStreak: 10,
    demotionCooldownHours: 0,
  };

/*
 * Proven low-risk CodeFixTaskType recipes eligible for Level 3 policy-gated
 * auto-merge into canary when explicitly opted in:
 *   - ImproveInstrumentation: adds missing OTel instrumentation
 *   - ImproveLogging: structured/parameterized logging hygiene (no behavior change)
 *   - ImproveTracing: OTel spans/attributes/cardinality hygiene (no behavior change)
 *   - FixSensitiveDataInTelemetry: scrubs PII/secret leaks in telemetry
 *   - ImproveExceptionHandling: parameterizes error messages / expected-error handling
 *   - FixException: canary-guarded exception fixes (requires VerifiedRedToGreen!)
 */
export const DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES: ReadonlyArray<CodeFixTaskType> =
  [
    CodeFixTaskType.ImproveInstrumentation,
    CodeFixTaskType.ImproveLogging,
    CodeFixTaskType.ImproveTracing,
    CodeFixTaskType.FixSensitiveDataInTelemetry,
    CodeFixTaskType.ImproveExceptionHandling,
    CodeFixTaskType.FixException,
  ];

/*
 * Recipes that MUST NEVER be eligible for Level 3 auto-merge even if listed
 * in a custom configuration: open-ended requests, infrastructure/IaC changes,
 * cost right-sizing, should-fail regression tests, revisions, and read-only
 * reviews.
 */
export const NEVER_AUTO_MERGE_TASK_TYPES: ReadonlyArray<CodeFixTaskType> = [
  CodeFixTaskType.CodeRequest,
  CodeFixTaskType.FixInfrastructureCode,
  CodeFixTaskType.FixCostOptimization,
  CodeFixTaskType.WriteRegressionTest,
  CodeFixTaskType.GitHubPullRequestReview,
  CodeFixTaskType.GitHubPullRequestProductionReview,
  CodeFixTaskType.GitHubPullRequestRevision,
];

/*
 * Low-risk recipes that modify application behavior (rather than pure
 * observability/redaction) and therefore require Red-to-Green reproduction
 * evidence (FixReproductionStatus.VerifiedRedToGreen) before auto-merge.
 */
export const RED_TO_GREEN_REQUIRED_TASK_TYPES: ReadonlyArray<CodeFixTaskType> =
  [CodeFixTaskType.FixException];

export type CodeHostMergeMethod = "squash" | "merge" | "rebase";

export const DEFAULT_AUTO_MERGE_METHOD: CodeHostMergeMethod = "squash";

/*
 * One historical AI fix pull request outcome used to score earned autonomy
 * for a (projectId, codeRepositoryId, taskType) tuple.
 */
export interface AutonomyTaskOutcomeRecord {
  pullRequestId?: string | undefined;
  pullRequestNumber?: number | undefined;
  projectId: string;
  codeRepositoryId: string;
  taskType: CodeFixTaskType;
  pullRequestState: PullRequestState;
  ciStatus?: FixPullRequestCiStatus | null | undefined;
  productionStatus?: FixProductionStatus | null | undefined;
  runnerVerificationStatus?: FixVerificationStatus | null | undefined;
  createdAt: Date | string;
  mergedAt?: Date | string | null | undefined;
  settledAt?: Date | string | null | undefined;
}

/*
 * Recorded whenever a merged AI fix pull request settles as Regressed in
 * production, instantly dropping earned autonomy back to Level 2 until a
 * fresh zero-regression verified streak is earned strictly after `demotedAt`.
 */
export interface AutonomyDemotionRecord {
  projectId: string;
  codeRepositoryId: string;
  taskType: CodeFixTaskType;
  previousLevel: AutonomyTrustLevel;
  demotedToLevel: AutonomyTrustLevel;
  demotedAt: string;
  reason: string;
  regressedPullRequestId?: string | undefined;
  regressedPullRequestNumber?: number | undefined;
  productionSummary?: string | undefined;
}

export interface AutonomyTrustMetrics {
  totalPullRequests: number;
  mergedCount: number;
  closedUnmergedCount: number;
  openCount: number;
  decidedPullRequests: number;
  // Null when decidedPullRequests === 0 (G9 honesty rule).
  acceptanceRate: number | null;
  ciGreenCount: number;
  ciFailedCount: number;
  ciObservedCount: number;
  // Null when ciObservedCount === 0 (NoCiConfigured/Pending excluded).
  ciGreenRate: number | null;
  verifiedCount: number;
  regressedCount: number;
  unverifiableCount: number;
  pendingVerificationCount: number;
  settledVerificationCount: number;
  // Null when settledVerificationCount === 0.
  verifiedRate: number | null;
  zeroRegressionStreak: number;
  postDemotionVerifiedStreak: number;
  lastRegressedAt: string | null;
}

export enum AutonomyTrustBlockingReasonCode {
  TaskTypeNotAllowlisted = "task_type_not_allowlisted",
  InsufficientSampleSize = "insufficient_sample_size",
  AcceptanceRateBelowThreshold = "acceptance_rate_below_threshold",
  InsufficientCiObservations = "insufficient_ci_observations",
  CiGreenRateBelowThreshold = "ci_green_rate_below_threshold",
  InsufficientVerifiedObservations = "insufficient_verified_observations",
  VerifiedRateBelowThreshold = "verified_rate_below_threshold",
  ZeroRegressionStreakInsufficient = "zero_regression_streak_insufficient",
  ActiveRegressionDemotion = "active_regression_demotion",
  DemotionCooldownActive = "demotion_cooldown_active",
}

export interface AutonomyRequirementCheck {
  code: AutonomyTrustBlockingReasonCode;
  met: boolean;
  message: string;
  currentValue?: number | null | undefined;
  requiredValue?: number | undefined;
}

export interface AutonomyPromotionProgress {
  targetLevel: AutonomyTrustLevel;
  targetLevelLabel: string;
  requirementsMet: number;
  requirementsTotal: number;
  checks: Array<AutonomyRequirementCheck>;
}

export interface AutonomyTrustEvaluation {
  projectId: string;
  codeRepositoryId: string;
  taskType: CodeFixTaskType;
  earnedLevel: AutonomyTrustLevel;
  earnedLevelLabel: string;
  rawLevelBeforeDemotion: AutonomyTrustLevel;
  isDemoted: boolean;
  activeDemotion: AutonomyDemotionRecord | null;
  isAllowlistedTaskType: boolean;
  metrics: AutonomyTrustMetrics;
  nextLevel: AutonomyTrustLevel | null;
  promotionProgress: AutonomyPromotionProgress | null;
  blockingReasonCodes: Array<AutonomyTrustBlockingReasonCode>;
  blockingReasons: Array<string>;
  evaluatedAt: string;
  lookbackWindowDays: number;
}

// Explicit project-level opt-in for Level 3 auto-merge (default: off).
export interface AutonomyProjectOptInConfig {
  projectId: string;
  enabled: boolean;
  // Optional subset of DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES.
  allowedTaskTypes?: Array<CodeFixTaskType> | undefined;
  updatedAt?: string | undefined;
  updatedByUserId?: string | undefined;
}

// Explicit repository-level opt-in for Level 3 auto-merge (default: off).
export interface AutonomyRepositoryOptInConfig {
  projectId: string;
  codeRepositoryId: string;
  enabled: boolean;
  // Optional subset of DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES.
  allowedTaskTypes?: Array<CodeFixTaskType> | undefined;
  // Optional explicit allowlist of target base branches (e.g. ["canary"]).
  allowedBaseBranches?: Array<string> | undefined;
  /*
   * When false (default), merges targeting default/protected branches (main,
   * master, release/*, production, prod) are denied by PolicyGatewayService.
   * Set true only when the repository explicitly deploys merges on its default
   * branch through an automated progressive canary pipeline.
   */
  allowMergeIntoDefaultBranchWithCanaryPipeline?: boolean | undefined;
  mergeMethod?: CodeHostMergeMethod | undefined;
  deleteSourceBranch?: boolean | undefined;
  updatedAt?: string | undefined;
  updatedByUserId?: string | undefined;
}

export enum AutoMergeGateReasonCode {
  Approved = "approved",
  InvalidInput = "invalid_input",
  TenantMismatch = "tenant_mismatch",
  ProjectAiDisabled = "project_ai_disabled",
  ProjectNotOptedIn = "project_not_opted_in",
  RepositoryDisabled = "repository_disabled",
  RepositoryNotOptedIn = "repository_not_opted_in",
  TaskTypeNotAllowlisted = "task_type_not_allowlisted",
  PullRequestNotOpen = "pull_request_not_open",
  PullRequestIsDraft = "pull_request_is_draft",
  PullRequestFromFork = "pull_request_from_fork",
  NotOneUptimeAuthored = "not_oneuptime_authored",
  MissingOrInvalidHeadSha = "missing_or_invalid_head_sha",
  BaseBranchNotAllowed = "base_branch_not_allowed",
  PrivateRecordFenced = "private_record_fenced",
  ActiveRegressionDemotion = "active_regression_demotion",
  InsufficientTrustLevel = "insufficient_trust_level",
  CiNotGreen = "ci_not_green",
  ProductionReviewMissing = "production_review_missing",
  ProductionReviewStaleSha = "production_review_stale_sha",
  ProductionReviewSensitiveDataLeak = "production_review_sensitive_data_leak",
  ProductionReviewIncomplete = "production_review_incomplete",
  ProductionReviewSloFrozen = "production_review_slo_frozen",
  BuildVerificationFailed = "build_verification_failed",
  RedToGreenVerificationFailed = "red_to_green_verification_failed",
  VerificationMissing = "verification_missing",
  SloDeploymentsNotAllowed = "slo_deployments_not_allowed",
  SloCheckUnavailable = "slo_check_unavailable",
  PolicyGatewayDenied = "policy_gateway_denied",
  PolicyGatewayUnavailable = "policy_gateway_unavailable",
  GateEvaluationError = "gate_evaluation_error",
}

export interface AutoMergeCheckResult {
  name: string;
  passed: boolean;
  code: AutoMergeGateReasonCode;
  message: string;
}

/*
 * Signed, short-lived, SHA-locked approval token minted exclusively by
 * AutoMergeEligibilityGate when every single prerequisite passes.
 * CodeHostMerger requires and verifies this token before merging.
 */
export interface AutoMergeApprovalToken {
  tokenId: string;
  projectId: string;
  codeRepositoryId: string;
  pullRequestNumber: number;
  expectedHeadSha: string;
  baseBranchName: string;
  taskType: CodeFixTaskType;
  earnedTrustLevel: AutonomyTrustLevel;
  policyAuditRecordId: string;
  policyAuditDigest: string;
  issuedAt: string;
  expiresAt: string;
  signature: string;
}

export interface AutoMergeGateDecision {
  allowed: boolean;
  failClosed: boolean;
  reasonCode: AutoMergeGateReasonCode;
  reasonCodes: Array<AutoMergeGateReasonCode>;
  summary: string;
  checks: Array<AutoMergeCheckResult>;
  trustEvaluation: AutonomyTrustEvaluation | null;
  sloDeploymentsAllowed: boolean | null;
  policyDecision: PolicyEvaluationDecision | null;
  policyAuditRecord: PolicyAuditRecord | null;
  approvalToken: AutoMergeApprovalToken | null;
  evaluatedAt: string;
}

const FULL_COMMIT_SHA_PATTERN: RegExp = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i;

export class AutonomyTrustLevelHelper {
  public static getLabel(level: AutonomyTrustLevel): string {
    return (
      AUTONOMY_TRUST_LEVEL_LABELS[level] ||
      AUTONOMY_TRUST_LEVEL_LABELS[AutonomyTrustLevel.Manual]
    );
  }

  public static getDescription(level: AutonomyTrustLevel): string {
    return (
      AUTONOMY_TRUST_LEVEL_DESCRIPTIONS[level] ||
      AUTONOMY_TRUST_LEVEL_DESCRIPTIONS[AutonomyTrustLevel.Manual]
    );
  }

  public static isValidCommitSha(value: string | null | undefined): boolean {
    if (typeof value !== "string") {
      return false;
    }

    return FULL_COMMIT_SHA_PATTERN.test(value.trim());
  }

  public static normalizeCommitSha(
    value: string | null | undefined,
  ): string | null {
    if (typeof value !== "string") {
      return null;
    }

    const trimmed: string = value.trim().toLowerCase();

    return FULL_COMMIT_SHA_PATTERN.test(trimmed) ? trimmed : null;
  }

  public static isNeverAutoMergeTaskType(taskType: CodeFixTaskType): boolean {
    return NEVER_AUTO_MERGE_TASK_TYPES.includes(taskType);
  }

  public static requiresRedToGreenForAutoMerge(
    taskType: CodeFixTaskType,
  ): boolean {
    return RED_TO_GREEN_REQUIRED_TASK_TYPES.includes(taskType);
  }
}
